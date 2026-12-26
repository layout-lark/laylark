use super::*;
use laylark_raster::Shape;
use laylark_record::Transform;

pub(super) const D4: [[i8; 4]; 8] = [
    [1, 0, 0, 1],
    [0, -1, 1, 0],
    [-1, 0, 0, -1],
    [0, 1, -1, 0],
    [1, 0, 0, -1],
    [0, 1, 1, 0],
    [-1, 0, 0, 1],
    [0, -1, -1, 0],
];

fn geometry(triangle: bool) -> (Segment, Vec<u8>) {
    let mut bytes = vec![];
    let mut build = SegmentBuilder::new(|_, p: &[u8]| {
        bytes.extend_from_slice(p);
        Ok(())
    });
    for points in [
        [[-13, -12], [-4, -12], [-4, -8], [-13, -8], [-13, -12]],
        [[-12, 1], [-8, 1], [-8, 13], [-12, 13], [-12, 1]],
    ] {
        build.push_compact(CompactElement::Boundary { layer: LAYER, points: &points }).unwrap();
    }
    build.push_compact(CompactElement::Text { layer: LAYER, origin: [3, -9], text: b"T" }).unwrap();
    if triangle {
        build
            .push_compact(CompactElement::Boundary {
                layer: LAYER,
                points: &[[2, 1], [12, 3], [5, 12], [2, 1]],
            })
            .unwrap();
    }
    (build.finish().unwrap(), bytes)
}

fn reference(stamp: Stamp, i: usize, triangle: bool) -> Vec<Part<'static>> {
    // Independent reference: reflect Y, then perform i quarter turns.
    let map = |[mut x, mut y]: [i64; 2]| {
        if i >= 4 {
            y = -y;
        }
        for _ in 0..i % 4 {
            (x, y) = (-y, x);
        }
        [16 + x, 16 + y]
    };
    let mut parts = vec![Part::Device(stamp, Shape::Text(map([3, -9])))];
    for (lo, hi) in [([-13, -12], [-4, -8]), ([-12, 1], [-8, 13])] {
        let (a, b) = (map(lo), map(hi));
        parts.push(Part::Device(
            stamp,
            Shape::Rect([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])]),
        ));
    }
    if triangle {
        let mut ring = [[2, 1], [12, 3], [5, 12]].map(map);
        if i >= 4 {
            ring.reverse();
        }
        parts.push(Part::Device(stamp, Shape::Triangle(ring)));
        for j in 0..3 {
            parts.push(Part::Device(stamp, Shape::Edge(ring[j], ring[(j + 1) % 3])));
        }
    }
    parts
}

pub(super) fn bytes(p: &Publication<'_>) -> Vec<u8> {
    p.batch.frames().iter().flat_map(|f| f.bytes().iter().copied()).collect()
}

fn quad(v: Viewport, points: [[i32; 2]; 4], transform: Orientation) -> Result<Vec<u8>> {
    let b = budget(2_000_000);
    let mut raw = Vec::new();
    let mut builder = SegmentBuilder::new(|_, data: &[u8]| {
        raw.extend_from_slice(data);
        Ok(())
    });
    let [first, second, third, last] = points;
    builder.push_compact(CompactElement::Boundary {
        layer: LAYER,
        points: &[first, second, third, last, first],
    })?;
    let s = builder.finish()?;
    let pin = b.reserve(Class::Pinned, raw.len() as u64)?;
    let data = Data { segment: Some(&s), bytes: Some(InputBytes::pinned(&pin, &raw)?) };
    let p = Page { offset: [16, 16], transform, ..page(&s) };
    let mut e = Engine::open(&b, v, OFFER, OFFER, Default::default())?;
    let local = finish(e.start(begin(&e, 1, PAGE), plan(&[Part::Page(p)]))?, &data)?;
    let mut output = Vec::new();
    for (id, part) in [(2, Part::Page(p)), (3, Part::Vectors(p, &local.batch))] {
        let req = begin(&e, id, Target::Tiles { plane_mask: ALL_PLANES });
        let got = finish(e.start(req, plan(&[part]))?, &data)?;
        assert_eq!(got.quality, Quality::Exact);
        if id == 2 {
            output = bytes(&got);
        } else {
            assert_eq!(output, bytes(&got));
        }
    }
    Ok(output)
}

#[test]
fn snapped_quad_is_independent_of_ear_order() -> std::io::Result<()> {
    let mut trace = Vec::new();
    for (num, den) in [(3, 1), (5, 2), (7, 3)] {
        let mut v = view();
        v.grid.dbu_per_pixel = Ratio { num, den };
        for (i, m) in D4.into_iter().enumerate() {
            let orientation = Orientation::new(m).unwrap();
            let mut ring = [[3, 2], [14, 10], [0, 16], [0, 0]];
            let flat = ring.map(|[x, y]| {
                let [a, b, c, d] = m.map(i32::from);
                [a * x + b * y, c * x + d * y]
            });
            let expected = quad(v, flat, Orientation::default()).unwrap();
            // Compare the encoded interior with an independent device ring,
            // so identical errors on both decoding paths cannot pass.
            let b = budget(200_000);
            let mut device = laylark_raster::Raster::new(
                &b,
                laylark_raster::Spec {
                    revision: 1,
                    view: 1,
                    group: 0,
                    layer: LAYER,
                    origin: [0, 0],
                    width: 32,
                    height: 32,
                    planes: ALL_PLANES,
                    step: 1,
                    k: 1,
                    cross_width: 1,
                },
                100_000,
            )
            .unwrap();
            let mut snapped =
                flat.map(|xy| laylark_raster::project(v, xy.map(|n| 16 + i64::from(n))).unwrap());
            if orientation.reflected() {
                snapped.reverse();
            }
            device.paint(Shape::Polygon(&[&snapped])).unwrap();
            let mut tile = device.finish().unwrap();
            let interior = laylark_raster::Plane::Interior;
            if i == 4 && num == 3 {
                assert!(!tile.sample(interior, 18, 31 - 14).unwrap());
            }
            assert!(expected.starts_with(tile.frame(interior).unwrap().unwrap().bytes()));
            for start in 0..4 {
                let got = quad(v, ring, orientation).unwrap();
                assert!(got == expected, "D4 {i}, start {start}, scale {num}/{den}");
                ring.rotate_left(1);
            }
            trace.extend_from_slice(&expected);
        }
    }
    laylark_testkit::record_equal!("engine/narrow-quad.bin", &trace)
}

#[test]
fn every_orientation_matches_all_pretransformed_planes() -> std::io::Result<()> {
    let mut trace = Vec::new();
    for triangle in [false, true] {
        let b = budget(4_000_000);
        let mut v = view();
        v.grid.dpr.num = 2;
        v.grid.cross_width = 3;
        let mut e = Engine::open(&b, v, OFFER, OFFER, Default::default()).unwrap();
        let (seg, raw) = geometry(triangle);
        let pin = b.reserve(Class::Pinned, raw.len() as u64).unwrap();
        let data =
            Data { segment: Some(&seg), bytes: Some(InputBytes::pinned(&pin, &raw).unwrap()) };
        let mut p = page(&seg);
        p.offset = [16, 16];
        let local =
            finish(e.start(begin(&e, 1, PAGE), plan(&[Part::Page(p)])).unwrap(), &data).unwrap();
        let mut copies = Vec::new();
        let tiles = Target::Tiles { plane_mask: ALL_PLANES };
        let mut previous = None;
        for (i, matrix) in D4.into_iter().enumerate() {
            let id = 2 + 4 * i as u64;
            p.transform = Orientation::new(matrix).unwrap();
            copies.push(Part::Page(p));
            let expected = reference(e.session().stamp(), i, triangle);
            let result =
                finish(e.start(begin(&e, id, tiles), plan(&expected)).unwrap(), &data).unwrap();
            assert_eq!(result.batch.frames().len(), 9);
            let expected = bytes(&result);
            for (j, part) in [Part::Page(p), Part::Vectors(p, &local.batch)].into_iter().enumerate()
            {
                let got = finish(
                    e.start(begin(&e, id + 1 + j as u64, tiles), plan(&[part])).unwrap(),
                    &data,
                )
                .unwrap();
                assert_eq!(got.stats.hits, 0);
                assert_eq!(
                    bytes(&got),
                    expected,
                    "matrix {matrix:?}, triangle={triangle}, pass {j}"
                );
            }
            let cached = finish(
                e.start(begin(&e, id + 3, tiles), plan(&[Part::Page(p)])).unwrap(),
                &Data::default(),
            )
            .unwrap();
            assert_eq!(cached.stats.hits, 1);
            assert_eq!(bytes(&cached), expected);
            assert_ne!(previous.as_ref(), Some(&expected));
            trace.extend_from_slice(&expected);
            previous = Some(expected);
        }
        let unique =
            finish(e.start(begin(&e, 40, Target::Vectors), plan(&copies)).unwrap(), &data).unwrap();
        assert_eq!(bytes(&unique), bytes(&local));
    }
    laylark_testkit::record_equal!("engine/orientations.bin", &trace)
}

#[test]
fn nested_gds_quarter_turns_compose_in_parent_axes() -> Result<()> {
    let angles = [
        None,
        Some([0x42, 0x5a, 0, 0, 0, 0, 0, 0]),
        Some([0x42, 0xb4, 0, 0, 0, 0, 0, 0]),
        Some([0x43, 0x10, 0xe0, 0, 0, 0, 0, 0]),
    ];
    for (i, outer) in D4.into_iter().enumerate() {
        for (j, inner) in D4.into_iter().enumerate() {
            let parent = Orientation::new(outer)?;
            let child = Orientation::new(inner)?;
            let mut t = Transform {
                angle: angles[j % 4],
                mag: Some([0x41, 0x10, 0, 0, 0, 0, 0, 0]),
                flags: if j >= 4 { 0x8000 } else { 0 },
            };
            let p = [13, -31];
            assert_eq!(
                parent.child(t)?.apply([0; 2], p)?,
                parent.apply([0; 2], child.apply([0; 2], p)?)?
            );
            t.flags |= 6;
            assert_eq!(parent.child(t)?.matrix(), D4[j ^ (i & 4)]);
        }
    }
    Ok(())
}

#[test]
fn absolute_angles_and_invalid_maps() -> Result<()> {
    let parent = Orientation::new([0, 1, 1, 0])?;
    let ninety = Some([0x42, 0x5a, 0, 0, 0, 0, 0, 0]);
    let child = Transform { angle: ninety, flags: 0x8000, mag: None };
    assert_eq!(parent.child(child)?, Orientation::default());
    assert_eq!(parent.child(Transform { flags: 0x8006, ..child })?.matrix(), D4[1]);
    for t in [
        Transform { angle: Some([0x42, 0x2d, 0, 0, 0, 0, 0, 0]), ..child },
        Transform { mag: Some([0x41, 0x20, 0, 0, 0, 0, 0, 0]), ..child },
        Transform { flags: 8, ..child },
    ] {
        assert!(matches!(parent.child(t), Err(Error::Reduce)));
    }
    assert!(matches!(parent.apply([i64::MAX, 0], [0, 1]), Err(Error::Reduce)));
    Ok(())
}
