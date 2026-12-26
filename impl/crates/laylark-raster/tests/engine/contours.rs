use super::orientation::{D4, bytes};
use super::*;
use laylark_raster::{Plane, Raster, Shape, Spec};
use laylark_record::prov::{DefaultBuilder, DefaultProvenance, Origin, OriginKind, PlaceEvent};

type Ring = Vec<[i32; 2]>;

struct Placed<'a>(Data<'a>, DefaultProvenance);
impl Inventory for Placed<'_> {
    fn segment(&self, _: u32, _: Hash) -> Option<&Segment> {
        self.0.segment
    }
    fn has_page(&self, _: Hash) -> bool {
        self.0.bytes.is_some()
    }
    fn companion(&self, _: u32, _: u32) -> Option<&[Placement]> {
        None
    }
}
impl Store for Placed<'_> {
    fn bytes(&self, _: Hash) -> Option<InputBytes<'_>> {
        self.0.bytes
    }
    fn origins(&self, _: u32) -> Option<(&DefaultProvenance, Hash)> {
        Some((&self.1, Hash::of(b"single place")))
    }
}

fn render(
    rings: &[Ring],
    matrix: [i8; 4],
    v: Viewport,
    step: u32,
    visible: usize,
) -> Result<Vec<u8>> {
    let b = budget(2_000_000);
    let mut raw = Vec::new();
    let mut builder = SegmentBuilder::new(|_, data: &[u8]| {
        raw.extend_from_slice(data);
        Ok(())
    });
    for ring in rings {
        let mut closed = ring.clone();
        closed.push(ring[0]);
        builder.push_compact(CompactElement::Boundary { layer: LAYER, points: &closed })?;
    }
    let seg = builder.finish()?;
    let mut prov = DefaultBuilder::default();
    prov.push(PlaceEvent {
        origin: Origin { position: None, stack: 0, place_seq: Some(1) },
        kind: OriginKind::Place,
        elements: rings.len() as u64,
    })?;
    let pin = b.reserve(Class::Pinned, raw.len() as u64)?;
    let mut data = Placed(
        Data { segment: Some(&seg), bytes: Some(InputBytes::pinned(&pin, &raw)?) },
        prov.finish(Vec::new())?,
    );
    let p = Page { offset: [16, 16], transform: Orientation::new(matrix)?, ..page(&seg) };
    let mut e = Engine::open(&b, v, OFFER, OFFER, Default::default())?;
    let local = finish(e.start(begin(&e, 1, PAGE), plan(&[Part::Page(p)]))?, &data)?;
    // The 96-byte frame cap allows exactly one Edge per frame.
    let edges = local
        .batch
        .frames()
        .iter()
        .filter(|f| {
            matches!(
                DisplayBlock::decode(f.bytes(), 96).unwrap().payload,
                Payload::Vectors { kind: laylark_record::display::Primitive::Edge, .. }
            )
        })
        .count();
    assert_eq!(edges, visible);
    let mut output = Vec::new();
    for (id, part) in [(2, Part::Page(p)), (3, Part::Vectors(p, &local.batch))] {
        let mut req = begin(&e, id, Target::Tiles { plane_mask: ALL_PLANES });
        req.scope.step = step;
        let got = finish(e.start(req, plan(&[part]))?, &data)?;
        assert_eq!(got.stats.hits, 0);
        assert_eq!(got.report.scope.step, step);
        if id == 2 {
            output = bytes(&got);
            data.0.bytes = None;
        } else {
            assert!(output == bytes(&got), "vector-only mismatch {matrix:?} step {step}");
        }
    }
    Ok(output)
}

fn check(
    mut rings: Vec<Ring>,
    scale: i64,
    steps: &[u32],
    visible: usize,
    area: Option<u32>,
) -> std::io::Result<()> {
    let mut trace = Vec::new();
    let mut v = view();
    v.grid.dbu_per_pixel.num = scale;
    for &step in steps {
        let stride = u16::try_from(step).unwrap();
        for m in D4 {
            let [a, b, c, d] = m.map(i32::from);
            let flat: Vec<Ring> = rings
                .iter()
                .map(|ring| ring.iter().map(|&[x, y]| [a * x + b * y, c * x + d * y]).collect())
                .collect();
            let expected = render(&flat, D4[0], v, step, visible).unwrap();
            trace.extend_from_slice(&expected);
            // Independent fill oracle. No triangulation or placement seams.
            let budget = budget(100_000);
            let mut r = Raster::new(
                &budget,
                Spec {
                    revision: 1,
                    view: 1,
                    group: 0,
                    layer: LAYER,
                    origin: [0; 2],
                    width: 32 / stride,
                    height: 32 / stride,
                    planes: ALL_PLANES,
                    step,
                    k: 1,
                    cross_width: 1,
                },
                100_000,
            )
            .unwrap();
            for ring in &flat {
                let device: Vec<_> = ring
                    .iter()
                    .map(|p| laylark_raster::project(v, p.map(|n| 16 + i64::from(n))).unwrap())
                    .collect();
                r.paint(Shape::Polygon(&[&device])).unwrap();
            }
            let mut tile = r.finish().unwrap();
            let plane = Plane::Interior;
            let count: u32 = tile.plane(plane).unwrap().iter().map(|v| v.count_ones()).sum();
            if step == 1
                && let Some(area) = area
            {
                assert_eq!(count, area);
            }
            if area == Some(0) {
                assert_eq!(count, 0);
                assert!(expected.is_empty() || expected[37] != 0);
            } else {
                if step <= 2 && rings.len() == 5 {
                    for x in 14..18 {
                        for y in 14..18 {
                            assert!(!tile.sample(plane, x / stride, y / stride).unwrap());
                        }
                    }
                }
                if step == 1 && rings.len() == 2 && m == D4[4] {
                    assert_eq!(count, 13);
                    assert!(tile.sample(plane, 17, 31 - 15).unwrap());
                }
                assert!(expected.starts_with(tile.frame(plane).unwrap().unwrap().bytes()));
            }
            for start in 0..rings[0].len() {
                let got = render(&rings, m, v, step, visible).unwrap();
                assert!(got == expected, "matrix {m:?}, step {step}, start {start}");
                rings[0].rotate_left(1);
            }
        }
    }
    laylark_testkit::record_equal!(
        &format!("engine/contours-{}-{visible}.bin", rings.len()),
        &trace
    )
}

#[test]
fn suppressed_seam_keeps_vertices_between_ears() -> std::io::Result<()> {
    check(
        vec![
            vec![[2, -3], [3, 1], [6, 2], [6, 9], [0, 9], [0, 0]],
            vec![[-5, 0], [0, 0], [0, 9], [-5, 9]],
        ],
        3,
        &[1, 2, 4],
        8,
        None,
    )
}

#[test]
fn visible_hole_does_not_replace_suppressed_exterior() -> std::io::Result<()> {
    check(
        vec![
            vec![
                [-5, -5],
                [5, -5],
                [5, 5],
                [-5, 5],
                [-5, -5],
                [-2, -2],
                [-2, 2],
                [2, 2],
                [2, -2],
                [-2, -2],
            ],
            vec![[-7, -5], [-5, -5], [-5, 5], [-7, 5]],
            vec![[5, -5], [7, -5], [7, 5], [5, 5]],
            vec![[-5, -7], [5, -7], [5, -5], [-5, -5]],
            vec![[-5, 5], [5, 5], [5, 7], [-5, 7]],
        ],
        1,
        &[1, 2, 4],
        16,
        Some(164),
    )
}

#[test]
fn snapped_collinear_triangle_has_no_interior() -> std::io::Result<()> {
    check(vec![vec![[0, 0], [6, 6], [3, 4]]], 3, &[1, 2, 4], 3, Some(0))
}

#[test]
fn point_contact_squares() -> std::io::Result<()> {
    check(
        vec![vec![[0, 0], [8, 0], [8, 8], [0, 8], [0, 0], [-4, 0], [-4, -4], [0, -4]]],
        1,
        &[1, 2, 4],
        8,
        Some(80),
    )
}

#[test]
fn retraced_exterior_spike() -> std::io::Result<()> {
    check(
        vec![vec![[0, 0], [10, 0], [10, 8], [5, 8], [5, 12], [5, 8], [0, 8]]],
        1,
        &[1, 2, 4],
        5,
        Some(80),
    )
}

#[test]
fn partial_bridge_matches_separate_lobes() -> Result<()> {
    // Non-rectangular lobes avoid the implicit cross markers of Rect.
    let mut joined =
        vec![[0, 0], [12, 0], [12, 8], [10, 10], [8, 8], [8, 0], [4, 0], [4, 8], [2, 10], [0, 8]];
    let lobes = [
        vec![[0, 0], [4, 0], [4, 8], [2, 10], [0, 8]],
        vec![[8, 0], [12, 0], [12, 8], [10, 10], [8, 8]],
    ];
    for step in [1, 4] {
        for m in D4 {
            let reference = render(&lobes, m, view(), step, 10)?;
            for _ in 0..joined.len() {
                let actual = render(std::slice::from_ref(&joined), m, view(), step, 10)?;
                assert_eq!(actual, reference);
                joined.rotate_left(1);
            }
        }
    }
    Ok(())
}
