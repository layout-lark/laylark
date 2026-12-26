mod common;
use common::*;
use laylark_record::{
    CompactElement as E, PathEnds, Point, SegmentBuilder,
    display::{DisplayBlock, Payload, Primitive},
    prov::{DefaultBuilder, DefaultProvenance, Origin, OriginKind, PlaceEvent},
};
use laylark_view::{
    Error, Result,
    budget::{Budget, Class, InputBytes, Usage},
    session::{Batch, Begin, End},
    vector::{DecodeStats, Input, Limits, PageInput, decode},
};

const LIMITS: Limits =
    Limits { unit_scale: true, frame_bytes: 88, path_scratch: 4_000_000, work: 1_000_000 };

fn budget() -> Budget<'static> {
    Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None).unwrap()
}

fn draw<'a>(
    budget: &'a Budget<'a>,
    shapes: &[E<'_>],
    raw: Option<&[u8]>,
    prov: Option<&DefaultProvenance>,
    limits: Limits,
) -> Result<(Batch<'a>, DecodeStats)> {
    let mut page = Vec::new();
    let mut builder = SegmentBuilder::new(|_, bytes: &[u8]| {
        page.try_reserve_exact(bytes.len()).unwrap();
        page.extend_from_slice(bytes);
        Ok(())
    });
    for &shape in shapes {
        builder.push_compact(shape)?;
    }
    if let Some(bytes) = raw {
        builder.push_gds_element(bytes)?;
    }
    let segment = builder.finish()?;
    assert_eq!(segment.directory().len(), 1);
    let mut session = session(budget);
    let key = key(&session, 1);
    session.begin(Begin { key, scope: SCOPE, expected: None })?;
    let tx = session.transaction(key)?;
    let pinned = budget.reserve(Class::Pinned, u64::try_from(page.len()).unwrap())?;
    let result = decode(
        tx,
        Input {
            node: 2,
            segment: &segment,
            pages: &[PageInput { index: 0, bytes: InputBytes::pinned(&pinned, &page)? }],
            provenance: prov,
            map_ordinal: None,
            external: &|_| None,
        },
        limits,
    );
    let count = tx.count();
    let batch = session.finish(key, End { count, complete: true });
    if result.is_err() {
        assert!(batch.is_err());
    }
    let stats = result?;
    Ok((batch?, stats))
}

fn polygon(points: &[Point]) -> E<'_> {
    E::Boundary { layer: LAYER, points }
}

fn primitive(bytes: &[u8]) -> (Primitive, u64, &[u8]) {
    let block = DisplayBlock::decode(bytes, 88).unwrap();
    assert_eq!((block.layer, block.group), (LAYER, 9));
    let Payload::Vectors { node: 2, page: 0, kind, count: 1, data } = block.payload else {
        panic!()
    };
    (kind, u64::from_le_bytes(data[..8].try_into().unwrap()), &data[8..])
}

fn point(bytes: &[u8]) -> [i64; 2] {
    let word = |x: &[u8]| i64::from(i32::from_le_bytes(x.try_into().unwrap()));
    [word(&bytes[..4]), word(&bytes[4..8])]
}

#[test]
fn keyhole_and_text_across_primitive_splits() -> std::io::Result<()> {
    let budget = budget();
    let rect = polygon(&[[2, 3], [2, 6], [9, 6], [9, 3], [2, 3]]);
    let hole = polygon(&[
        [0, 0],
        [10, 0],
        [10, 10],
        [0, 10],
        [0, 0],
        [3, 3],
        [3, 7],
        [7, 7],
        [7, 3],
        [3, 3],
        [0, 0],
    ]);
    // A property forces raw GDS storage. The string is not UTF-8 and the pad is not logical.
    let raw = [
        0, 4, 12, 0, 0, 6, 13, 2, 0, 1, 0, 6, 22, 2, 0, 2, 0, 12, 16, 3, 0, 0, 0, 5, 0, 0, 0, 9, 0,
        6, 25, 6, 255, 0, 0, 6, 43, 2, 0, 1, 0, 6, 44, 6, 65, 0, 0, 4, 17, 0,
    ];
    let (batch, stats) = draw(&budget, &[rect, hole], Some(&raw), None, LIMITS).unwrap();
    assert_eq!(stats.removed_edges, 2);
    let mut counts = [0; 4];
    let (mut area, mut outer, mut inner) = (0, 0, 0);
    let mut golden = Vec::new();
    golden.try_reserve_exact(batch.frames().len() * 88).unwrap();
    for frame in batch.frames() {
        golden.extend_from_slice(frame.bytes());
        let (kind, id, data) = primitive(frame.bytes());
        counts[kind as usize] += 1;
        let [x, y] = point(data);
        match kind {
            Primitive::Rect => assert_eq!((id, [x, y], point(&data[8..])), (0, [2, 3], [9, 6])),
            Primitive::Triangle => {
                assert_eq!(id, 1);
                let [a, b] = point(&data[8..]);
                let [c, d] = point(&data[16..]);
                let twice = (a - x) * (d - y) - (b - y) * (c - x);
                assert!(twice > 0);
                area += twice;
            }
            Primitive::Edge => {
                assert_eq!(id, 1);
                let [a, b] = point(&data[8..]);
                if x == 0 || y == 0 || x == 10 || y == 10 {
                    outer += x * b - y * a;
                } else {
                    inner += x * b - y * a;
                }
            }
            Primitive::Text => {
                assert_eq!((id, x, y), (2, 5, 9));
                assert_eq!(&data[8..], &[1, 255]);
            }
        }
    }
    assert_eq!(counts, [1, 8, 8, 1]);
    assert_eq!((area, outer, inner), (168, 200, -32));
    laylark_testkit::record_equal!("vectors/keyhole.bin", &golden)
}

#[test]
fn seams_require_placement_identity() -> Result<()> {
    let budget = budget();
    let shapes = [
        polygon(&[[0, 0], [0, 5], [5, 5], [5, 0], [0, 0]]),
        polygon(&[[5, 0], [10, 0], [10, 5], [5, 5], [5, 0]]),
    ];
    let (independent, stats) = draw(&budget, &shapes, None, None, LIMITS)?;
    assert!(stats.missing_seam_context);
    assert_eq!(independent.frames().len(), 2);
    for (ordinal, frame) in [0, 1].into_iter().zip(independent.frames()) {
        let (kind, id, _) = primitive(frame.bytes());
        assert_eq!((kind, id), (Primitive::Rect, ordinal));
    }
    let mut builder = DefaultBuilder::default();
    builder.push(PlaceEvent {
        origin: Origin { position: None, stack: 0, place_seq: Some(3) },
        kind: OriginKind::Place,
        elements: 2,
    })?;
    let prov = builder.finish(Vec::new())?;
    let (joined, stats) = draw(&budget, &shapes, None, Some(&prov), LIMITS)?;
    assert_eq!(stats.removed_edges, 2);
    assert_eq!(joined.frames().len(), 10);
    for f in joined.frames() {
        let (kind, _, data) = primitive(f.bytes());
        assert_ne!(kind, Primitive::Rect);
        if kind == Primitive::Edge {
            assert_ne!((point(data)[0], point(&data[8..])[0]), (5, 5));
        }
    }
    Ok(())
}

#[test]
fn shared_event_does_not_prove_a_split() -> Result<()> {
    let b = budget();
    let shapes = [
        polygon(&[[0, 0], [5, 0], [5, 5], [0, 5], [0, 0]]),
        polygon(&[[5, 0], [10, 0], [10, 5], [5, 5], [5, 0]]),
    ];
    for (kind, place_seq, missing) in [
        (OriginKind::Flatten { child: 1, first: 0 }, Some(3), true),
        (OriginKind::Unknown, Some(3), true),
        (OriginKind::External { file: 0, structure: Vec::new() }, Some(3), false),
        (OriginKind::Place, None, true),
    ] {
        let mut builder = DefaultBuilder::default();
        builder.push(PlaceEvent {
            origin: Origin { position: None, stack: 0, place_seq },
            kind,
            elements: 2,
        })?;
        let prov = builder.finish(Vec::new())?;
        let (batch, stats) = draw(&b, &shapes, None, Some(&prov), LIMITS)?;
        assert_eq!(stats.removed_edges, 0);
        assert_eq!(stats.missing_seam_context, missing);
        assert_eq!(batch.frames().len(), 2);
        assert!(batch.frames().iter().all(|f| primitive(f.bytes()).0 == Primitive::Rect));
    }
    Ok(())
}

#[test]
fn raw_text_can_precede_xy_and_charges_the_tail() -> Result<()> {
    let b = budget();
    // TEXT, LAYER, TEXTTYPE, STRING, XY, PROPATTR, PROPVALUE, ENDEL.
    let raw = [
        0, 4, 12, 0, 0, 6, 13, 2, 0, 1, 0, 6, 22, 2, 0, 2, 0, 6, 25, 6, 255, 0, 0, 12, 16, 3, 0, 0,
        0, 5, 0, 0, 0, 9, 0, 6, 43, 2, 0, 1, 0, 6, 44, 6, 65, 0, 0, 4, 17, 0,
    ];
    let work = 9 + 2 + 2 * 18 + 56; // element and records, text, assembly and staging
    let (batch, _) = draw(&b, &[], Some(&raw), None, Limits { work, ..LIMITS })?;
    assert_eq!(batch.frames().len(), 1);
    let (kind, id, data) = primitive(batch.frames()[0].bytes());
    assert_eq!((kind, id, point(data)), (Primitive::Text, 0, [5, 9]));
    assert_eq!(&data[8..], &[1, 255]);
    assert!(matches!(
        draw(&b, &[], Some(&raw), None, Limits { work: work - 1, ..LIMITS }),
        Err(Error::Reduce)
    ));
    Ok(())
}

fn path(points: &[Point], width: i32, ends: PathEnds) -> E<'_> {
    E::Path { layer: LAYER, points, width, ends }
}

#[test]
fn coincident_round_endpoints_emit_one_pad() -> Result<()> {
    let b = budget();
    let dot = |width| path(&[[5, 5], [5, 5]], width, PathEnds::Round);
    let (batch, stats) = draw(&b, &[dot(2)], None, None, LIMITS)?;
    assert_eq!(stats.round_caps_approximated, 1);
    // At radius one the inscribed cap is one diamond.
    let mut counts = [0; 4];
    for f in batch.frames() {
        let (kind, ordinal, data) = primitive(f.bytes());
        counts[kind as usize] += 1;
        assert_eq!(ordinal, 0);
        for p in data.chunks_exact(8) {
            let [x, y] = point(p);
            assert_eq!((x - 5).abs() + (y - 5).abs(), 1);
        }
    }
    assert_eq!(counts, [0, 2, 4, 0]);
    assert!(matches!(
        draw(&b, &[dot(3)], None, None, LIMITS),
        Err(Error::Unsupported { ordinal: 0, reason: "fractional radius" })
    ));
    let (empty, stats) = draw(&b, &[dot(0)], None, None, LIMITS)?;
    assert!(empty.frames().is_empty());
    assert_eq!(stats.round_caps_approximated, 0);
    Ok(())
}

#[test]
fn bounded_paths_and_explicit_precision_failures() -> Result<()> {
    let b = budget();
    let points = &[[0, 0], [10, 0]];
    let l = path(&[[0, 0], [10, 0], [10, 10]], -4, PathEnds::Flush);
    let (batch, _) = draw(&b, &[l], None, None, LIMITS)?;
    assert_eq!(batch.frames().len(), 10);
    let mut corner = false;
    for f in batch.frames() {
        let (_, _, data) = primitive(f.bytes());
        for p in data.chunks_exact(8) {
            let [x, y] = point(p);
            assert!((0..=12).contains(&x) && (-2..=10).contains(&y));
            corner |= [x, y] == [12, -2];
        }
    }
    assert!(corner);
    let slant = path(&[[0, 0], [40, 0], [70, 40]], 20, PathEnds::Flush);
    let (bevel, _) = draw(&b, &[slant], None, None, LIMITS)?;
    assert!(bevel.frames().iter().any(|f| {
        let (kind, _, data) = primitive(f.bytes());
        kind == Primitive::Edge && point(data) == [40, -10] && point(&data[8..]) == [48, -6]
    }));
    let (_, stats) = draw(&b, &[path(points, 6, PathEnds::Round)], None, None, LIMITS)?;
    assert_eq!(stats.round_caps_approximated, 1);
    for shape in [
        l,
        path(points, 3, PathEnds::Flush),
        path(&[[0, 0], [i32::MAX, 0]], 4, PathEnds::Square),
        path(&[[0, 0], [1, 1]], 2, PathEnds::Flush),
    ] {
        assert!(matches!(
            draw(&b, &[shape], None, None, Limits { unit_scale: false, ..LIMITS }),
            Err(Error::Unsupported { .. })
        ));
    }
    let text = E::Text { layer: LAYER, origin: [0, 0], text: b"one unsplittable large primitive" };
    assert!(matches!(
        draw(&b, &[path(points, 4, PathEnds::Flush), text], None, None, LIMITS),
        Err(Error::Backpressure)
    ));
    Ok(())
}

#[test]
fn target_page_needs_only_the_pages_of_its_own_split() -> Result<()> {
    use laylark_view::session::Target;
    let b = budget();
    let mut bytes = Vec::new();
    let mut builder = SegmentBuilder::new(|_, data: &[u8]| {
        if bytes.is_empty() {
            bytes.try_reserve_exact(data.len()).unwrap();
            bytes.extend_from_slice(data);
        }
        Ok(())
    });
    builder.push_compact(polygon(&[[0, 0], [5, 0], [5, 5], [0, 5], [0, 0]]))?;
    // Fill the rest with a different layer, without a large display mesh.
    for _ in 0..14000 {
        builder.push_compact(E::Boundary {
            layer: laylark_record::Layer(7, 8),
            points: &[[0, 0], [2, 0], [2, 2], [0, 0]],
        })?;
    }
    let segment = builder.finish()?;
    assert!(segment.directory().len() > 1);
    let count = segment.directory()[0].element_count;
    let pin = b.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap())?;
    let pages = [PageInput { index: 0, bytes: InputBytes::pinned(&pin, &bytes)? }];
    for (elements, missing) in [(count, false), (count + 1, true)] {
        let mut source = DefaultBuilder::default();
        for (n, seq) in [(elements, 0), (segment.element_count() - elements, 1)] {
            source.push(PlaceEvent {
                origin: Origin { position: None, stack: 0, place_seq: Some(seq) },
                kind: OriginKind::Place,
                elements: n,
            })?;
        }
        let provenance = source.finish(Vec::new())?;
        let mut s = session(&b);
        let k = key(&s, 1);
        let scope = laylark_view::session::Scope {
            target: Target::Page { node: 2, page: 0, kinds: 1 },
            ..SCOPE
        };
        s.begin(Begin { key: k, scope, expected: None })?;
        let stats = decode(
            s.transaction(k)?,
            Input {
                node: 2,
                segment: &segment,
                pages: &pages,
                provenance: Some(&provenance),
                map_ordinal: None,
                external: &|_| None,
            },
            LIMITS,
        )?;
        assert_eq!(stats.missing_seam_context, missing);
    }
    Ok(())
}

#[test]
fn point_contacts_and_retraced_spikes_emit_only_positive_ears() -> Result<()> {
    let b = budget();
    for ring in [
        vec![[0, 0], [8, 0], [8, 8], [0, 8], [0, 0], [-4, 0], [-4, -4], [0, -4]],
        vec![[0, 0], [10, 0], [10, 8], [5, 8], [5, 12], [5, 8], [0, 8]],
        // Two lobes with an implicitly subdivided return along the bottom side.
        vec![[0, 0], [12, 0], [12, 10], [8, 10], [8, 0], [4, 0], [4, 10], [0, 10]],
        vec![[0, 0], [10, 0], [10, 0], [10, 8], [0, 8], [0, 4]],
        // An extra vertex on the return leaves three distinct collinear points.
        vec![[0, 0], [10, 0], [10, 8], [5, 8], [5, 12], [5, 10], [5, 8], [0, 8]],
    ] {
        for flip in [-1, 1] {
            let mut closed: Vec<_> =
                ring.iter().chain(&ring[..1]).map(|&[x, y]| [x, flip * y]).collect();
            for _ in 0..4 {
                let (batch, _) = draw(&b, &[polygon(&closed)], None, None, LIMITS)?;
                let mut area = 0;
                for frame in batch.frames() {
                    let (kind, _, data) = primitive(frame.bytes());
                    if kind == Primitive::Triangle {
                        let [x, y] = point(data);
                        let [u, v] = point(&data[8..]);
                        let [p, q] = point(&data[16..]);
                        let twice = (u - x) * (q - y) - (v - y) * (p - x);
                        assert!(twice > 0);
                        area += twice;
                    }
                }
                assert_eq!(area, 160);
                for [x, y] in &mut closed {
                    [*x, *y] = [-*y, *x];
                }
            }
        }
    }
    Ok(())
}
