mod common;
#[path = "query/delta.rs"]
mod delta;
#[path = "query/depth.rs"]
mod depth;
#[path = "query/limits.rs"]
mod limits;
#[path = "query/sources.rs"]
mod sources;
use common::*;
use laylark_record::{
    Bounds, CompactElement as E, Hash, Layer, PathEnds, Segment, SegmentBuilder, graph::*,
};
use laylark_view::{
    Error, Result,
    budget::{Budget, Class, InputBytes, Usage},
    query::*,
    traverse::Inventory,
};
use std::fmt::Write;

fn seal(shapes: &[E<'_>]) -> (Segment, Vec<u8>) {
    let mut page = Vec::new();
    let mut b = SegmentBuilder::new(|_, bytes: &[u8]| {
        page.try_reserve_exact(bytes.len()).unwrap();
        page.extend_from_slice(bytes);
        Ok(())
    });
    for &shape in shapes {
        b.push_compact(shape).unwrap();
    }
    let segment = b.finish().unwrap();
    assert_eq!(segment.directory().len(), 1);
    (segment, page)
}

struct Data<'a> {
    segments: &'a [&'a Segment],
    page: Option<InputBytes<'a>>,
    rows: Option<&'a [Placement]>,
}
impl Inventory for Data<'_> {
    fn segment(&self, _: NodeId, hash: Hash) -> Option<&Segment> {
        self.segments.iter().copied().find(|s| s.hash() == hash)
    }
    fn has_page(&self, _: Hash) -> bool {
        self.page.is_some()
    }
    fn companion(&self, _: NodeId, _: u32) -> Option<&[Placement]> {
        self.rows
    }
    fn cull_safe(&self, _: NodeId) -> bool {
        !self.segments.is_empty()
            && !self.segments.iter().any(|s| {
                s.directory().iter().any(|p| p.layer_bounds.iter().any(|b| b.has_absolute_width))
            })
    }
}
impl Store for Data<'_> {
    fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>> {
        self.page.filter(|_| self.segments[0].directory()[0].hash == hash)
    }
    fn visible(&self, group: u32, _: NodeId, path: &[Step], layer: Layer) -> Result<bool> {
        Ok((group == 0 || (group == 2 && !path.is_empty())) && layer == LAYER)
    }
}
fn snapshot<'a>(graph: &'a Graph, store: &'a dyn Store) -> Snapshot<'a> {
    Snapshot { revision: 1, graph, store, skeleton: Hash::of(b"test") }
}
fn pick(root: NodeId, p: [i64; 2]) -> Pick<'static> {
    Pick {
        root,
        window: Bounds { min: p, max: p },
        layers: &[SCOPE.layer],
        mode: Mode::Through,
        limit: 8,
        max_depth: 8,
        stop_depth: None,
        work: 10000,
        path_scratch: 4_000_000,
    }
}

#[test]
fn array_recovery_and_cancellation() -> std::io::Result<()> {
    let (leaf, bytes) = seal(&[
        E::Boundary { layer: LAYER, points: &[[0, 0], [3, 0], [3, 3], [0, 3], [0, 0]] },
        E::Text { layer: LAYER, origin: [1, 1], text: b"pad" },
    ]);
    let points = [[0, 0], [327670, 0], [0, 327670]];
    let transform = Default::default();
    let (top, _) =
        seal(&[E::ARef { name: b"leaf", columns: 32767, rows: 32767, points, transform }]);
    let mut b = GraphBuilder::new(0);
    let mut layers = Vec::new();
    layers.try_reserve_exact(1).unwrap();
    layers.push(LAYER);
    let child = b
        .add_node(NodeDraft {
            segment: Some(leaf.hash()),
            local_extent: Extent::Known(Bounds { min: [0, 0], max: [3, 3] }),
            local_layers: layers,
            counts: [1, 0, 1, 0, 0, 0, 0],
            ..Default::default()
        })
        .unwrap();
    let root = b
        .add_node(NodeDraft {
            segment: Some(top.hash()),
            counts: [0, 0, 0, 0, 0, 0, 1],
            ..Default::default()
        })
        .unwrap();
    b.call(ENTRY, root, None, false, 1).unwrap();
    b.call(root, child, None, false, 1).unwrap();
    b.commit_root_call(0).unwrap();
    b.place(
        root,
        Placement {
            child,
            elements: PlacementElements::Reference { page: 0, element: 0 },
            origin: PlacementOrigin::Call(0),
            position: None,
            place_seq: Some(0),
            extent: Extent::Unknown,
            transform: PlacementTransform::Gds {
                origin: points[0],
                transform,
                array: Some(ArrayReference { points, columns: 32767, rows: 32767 }),
            },
        },
    )
    .unwrap();
    let (graph, payloads) = b.finish().unwrap();
    let encoded = payloads.encode_placement_page(root, 0).unwrap().unwrap();
    let placements = graph.decode_placement_page(root, 0, &top, &encoded).unwrap();
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None).unwrap();
    let mut s = session(&budget);
    let ticket = Ticket { stamp: key(&s, 1).stamp, request: 1, group: 0 };
    s.start_query(ticket).unwrap();
    let mut store = Data { segments: &[&leaf, &top], page: None, rows: None };
    let request = pick(root, [327661, 123451]);
    let mut golden = String::new();
    golden.try_reserve_exact(4096).unwrap();
    {
        let q = s.query(ticket, snapshot(&graph, &store)).unwrap();
        let coarse = q.pick(request).unwrap();
        assert_eq!(coarse.first_missing, Some(Need::Companion(root, 0)));
        writeln!(golden, "{coarse}").unwrap();
    }
    store.rows = Some(&placements);
    {
        let q = s.query(ticket, snapshot(&graph, &store)).unwrap();
        // The root has no stored reference envelope. Certification uses
        // the far AREF corner without opening a single geometry page.
        for (x, count) in [(327663, 1), (327664, 0)] {
            let root_box =
                q.pick(Pick { stop_depth: Some(0), max_depth: 0, ..pick(root, [x, x]) }).unwrap();
            assert_eq!(root_box.stage, Stage::Exact);
            assert_eq!(root_box.hits().len(), count);
        }
        let coarse = q.pick(request).unwrap();
        assert!(matches!(coarse.first_missing, Some(Need::Page(1, 0, _))));
        assert_eq!(coarse.hits()[0].path[0].array, Some([32766, 12345]));
        writeln!(golden, "{coarse}").unwrap();
    }
    let pin = budget.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap()).unwrap();
    store.page = Some(InputBytes::pinned(&pin, &bytes).unwrap());
    {
        let q = s.query(ticket, snapshot(&graph, &store)).unwrap();
        let exact = q.pick(request).unwrap();
        assert_eq!(exact.stage, Stage::Exact);
        assert_eq!(exact.hits().len(), 2);
        assert_eq!(exact.hits()[0].kind, Kind::Text);
        assert_eq!(exact.hits()[1].ordinal, Some(0));
        assert!(q.pick(Pick { limit: 1, ..request }).unwrap().truncated);
        assert_eq!(
            q.pick(Pick { mode: Mode::Level, ..request }).unwrap().hits()[0].kind,
            Kind::Inst
        );
        assert!(q.pick(pick(root, [5, 5])).unwrap().hits().is_empty());
        let area = q.exact(child, 0, |e| Ok(e.boundary()?.area)).unwrap();
        assert_eq!(area.to_exact().text, "9");
        writeln!(golden, "{exact}").unwrap();
    }
    s.cancel_query(ticket).unwrap();
    assert!(matches!(s.query(ticket, snapshot(&graph, &store)), Err(Error::Stale)));
    let filtered = Ticket { group: 1, request: 2, ..ticket };
    s.start_query(filtered).unwrap();
    assert!(
        s.query(filtered, snapshot(&graph, &store))
            .unwrap()
            .pick(request)
            .unwrap()
            .hits()
            .is_empty()
    );
    let descendants = Ticket { group: 2, request: 3, ..ticket };
    s.start_query(descendants).unwrap();
    let absent = Data { segments: &[], page: None, rows: Some(&placements) };
    for mode in [Mode::Level, Mode::Through] {
        let request = Pick { mode, ..request };
        let pending =
            s.query(descendants, snapshot(&graph, &absent)).unwrap().pick(request).unwrap();
        assert_eq!(pending.stage, Stage::Coarse);
        assert_eq!(pending.first_missing, Some(Need::Segment(child, Some(leaf.hash()))));
        assert!(pending.hits().is_empty());
        let recovered =
            s.query(descendants, snapshot(&graph, &store)).unwrap().pick(request).unwrap();
        assert_eq!(recovered.stage, Stage::Exact);
        assert_eq!(recovered.hits().len(), if mode == Mode::Level { 1 } else { 2 });
    }
    s.view(s.viewport()).unwrap();
    assert!(matches!(s.query(filtered, snapshot(&graph, &store)), Err(Error::Stale)));
    for line in golden.lines() {
        laylark_record::sidecar::Json::parse(line).unwrap();
    }
    laylark_testkit::record_equal!("query/array.jsonl", golden.as_bytes())
}
#[test]
fn pick_original_keyhole_and_odd_round_path() -> Result<()> {
    let (segment, bytes) = seal(&[
        E::Boundary {
            layer: LAYER,
            points: &[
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
            ],
        },
        E::Path { layer: LAYER, points: &[[20, 20], [20, 20]], width: 3, ends: PathEnds::Round },
        E::Path { layer: LAYER, points: &[[30, 30], [40, 40]], width: 2, ends: PathEnds::Flush },
        E::Path { layer: LAYER, points: &[[50, 50], [60, 50]], width: 3, ends: PathEnds::Flush },
    ]);
    let mut b = GraphBuilder::new(0);
    let root = b.add_node(NodeDraft {
        segment: Some(segment.hash()),
        counts: [1, 3, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let (graph, _) = b.finish()?;
    let budget = Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None)?;
    let pin = budget.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap())?;
    let store =
        Data { segments: &[&segment], page: Some(InputBytes::pinned(&pin, &bytes)?), rows: None };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: key(&s, 1).stamp, request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    for (p, expected) in [
        ([5, 5], None),
        ([3, 5], Some(0)),
        ([21, 21], Some(1)),
        ([22, 20], None),
        ([35, 36], Some(2)),
        ([35, 37], None),
        ([55, 51], Some(3)),
        ([55, 52], None),
    ] {
        let hits = q.pick(pick(root, p))?;
        assert_eq!(hits.hits().first().and_then(|h| h.ordinal), expected, "{p:?}");
    }
    assert_eq!(q.exact(root, 0, |e| Ok(e.boundary()?.area))?.to_exact().text, "84");
    Ok(())
}

#[test]
fn inverse_window_preserves_absolute_width_at_quarter_scale() -> Result<()> {
    use laylark_gds::real8::Real8;
    use laylark_num::Num;
    let (leaf, bytes) = seal(&[E::Path {
        layer: LAYER,
        points: &[[0, 0], [40, 0]],
        width: -4,
        ends: PathEnds::Flush,
    }]);
    let transform = laylark_record::Transform {
        flags: 0,
        mag: Some(Real8::encode_exact(&Num::ratio(1, 4).unwrap()).unwrap().bytes()),
        angle: Some(Real8::encode_exact(&Num::from(90)).unwrap().bytes()),
    };
    let mut b = GraphBuilder::new(3);
    let child = b.add_node(NodeDraft {
        segment: Some(leaf.hash()),
        counts: [0, 1, 0, 0, 0, 0, 0],
        local_extent: Extent::Known(Bounds { min: [-4, -4], max: [44, 4] }),
        ..Default::default()
    })?;
    let root = b.add_node(NodeDraft { counts: [0, 0, 0, 0, 0, 1, 0], ..Default::default() })?;
    b.call(root, child, None, false, 1)?;
    b.place(
        root,
        Placement {
            child,
            elements: PlacementElements::Reference { element: 0, page: 0 },
            origin: PlacementOrigin::Call(0),
            place_seq: Some(9),
            position: None,
            extent: Extent::Unknown,
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    let (graph, _) = b.finish()?;
    let budget = Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None)?;
    let pin = budget.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap())?;
    let store =
        Data { segments: &[&leaf], page: Some(InputBytes::pinned(&pin, &bytes)?), rows: None };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    assert_eq!(q.pick(pick(root, [2, 5]))?.hits().len(), 1);
    assert!(q.pick(pick(root, [3, 5]))?.hits().is_empty());
    Ok(())
}

#[test]
fn pick_layers_deduplicates_per_layer_without_64_hit_truncation() -> Result<()> {
    let polys: Vec<[[i32; 2]; 5]> = (0..80)
        .map(|i| [[0, 0], [10 + i, 0], [10 + i, 10], [0, 10], [0, 0]])
        .collect();
    let mut elems = Vec::new();
    // 80 smaller overlapping rectangles on layer 1/0 would completely crowd out larger shapes on
    // layers 2/0, 3/0, 4/0 under a regular limit=64 pick.
    for pts in &polys {
        elems.push(E::Boundary { layer: Layer(1, 0), points: pts });
    }
    for l in 2..=4u16 {
        elems.push(E::Boundary {
            layer: Layer(l, 0),
            points: &[[0, 0], [500, 0], [500, 500], [0, 500], [0, 0]],
        });
    }
    let (segment, bytes) = seal(&elems);
    let mut b = GraphBuilder::new(0);
    let root = b.add_node(NodeDraft {
        segment: Some(segment.hash()),
        counts: [elems.len() as u64, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let (graph, _) = b.finish()?;
    let budget = Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None)?;
    let pin = budget.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap())?;
    struct AllVisible<'a>(Data<'a>);
    impl Inventory for AllVisible<'_> {
        fn segment(&self, n: NodeId, h: Hash) -> Option<&Segment> {
            self.0.segment(n, h)
        }
        fn has_page(&self, h: Hash) -> bool {
            self.0.has_page(h)
        }
        fn companion(&self, n: NodeId, i: u32) -> Option<&[Placement]> {
            self.0.companion(n, i)
        }
        fn cull_safe(&self, n: NodeId) -> bool {
            self.0.cull_safe(n)
        }
    }
    impl Store for AllVisible<'_> {
        fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
            self.0.bytes(h)
        }
        fn visible(&self, _: u32, _: NodeId, _: &[Step], _: Layer) -> Result<bool> {
            Ok(true)
        }
    }
    let store = AllVisible(Data {
        segments: &[&segment],
        page: Some(InputBytes::pinned(&pin, &bytes)?),
        rows: None,
    });
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let layers = [Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0), Layer(5, 0)];
    let req = Pick {
        root,
        window: Bounds { min: [5, 5], max: [5, 5] },
        layers: &layers,
        mode: Mode::Through,
        limit: 64,
        max_depth: 64,
        stop_depth: None,
        work: 1_000_000,
        path_scratch: 65536,
    };
    let regular = q.pick(req)?;
    assert!(regular.truncated);
    assert!(regular.hits().iter().all(|h| h.layer == Layer(1, 0)));

    let dedup = q.pick_layers(req)?;
    assert!(!dedup.truncated);
    let mut got: Vec<Layer> = dedup.hits().iter().map(|h| h.layer).collect();
    got.sort();
    assert_eq!(got, vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0)]);
    Ok(())
}

#[test]
fn pick_layers_prunes_remaining_array_instances_and_hits_other_branch() -> Result<()> {
    let rect = [[0, 0], [1000, 0], [1000, 1000], [0, 1000], [0, 0]];
    let (seg_a, bytes_a) = seal(&[E::Boundary { layer: Layer(1, 0), points: &rect }]);
    let (seg_b, bytes_b) = seal(&[E::Boundary { layer: Layer(2, 0), points: &rect }]);
    // 200x200 overlapping array with tiny 1 dbu pitch so all 40,000 instances cover [500, 500].
    let points = [[0, 0], [200, 0], [0, 200]];
    let transform = Default::default();
    let (top, _) = seal(&[
        E::ARef { name: b"leaf_a", columns: 200, rows: 200, points, transform },
        E::SRef { name: b"leaf_b", origin: [0, 0], transform },
    ]);

    let mut b = GraphBuilder::new(0);
    let child_a = b.add_node(NodeDraft {
        segment: Some(seg_a.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(1, 0)],
        counts: [1, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let child_b = b.add_node(NodeDraft {
        segment: Some(seg_b.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(2, 0)],
        counts: [1, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let root = b.add_node(NodeDraft {
        segment: Some(top.hash()),
        counts: [0, 0, 0, 0, 0, 1, 1],
        ..Default::default()
    })?;
    b.call(ENTRY, root, None, false, 1)?;
    b.call(root, child_a, None, false, 1)?;
    b.call(root, child_b, None, false, 1)?;
    b.commit_root_call(0)?;
    b.place(
        root,
        Placement {
            child: child_a,
            elements: PlacementElements::Reference { page: 0, element: 0 },
            origin: PlacementOrigin::Call(0),
            position: None,
            place_seq: Some(0),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1200, 1200] }),
            transform: PlacementTransform::Gds {
                origin: [0, 0],
                transform,
                array: Some(ArrayReference { points, columns: 200, rows: 200 }),
            },
        },
    )?;
    b.place(
        root,
        Placement {
            child: child_b,
            elements: PlacementElements::Reference { page: 0, element: 1 },
            origin: PlacementOrigin::Call(1),
            position: None,
            place_seq: Some(1),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    let (graph, payloads) = b.finish()?;
    let encoded = payloads.encode_placement_page(root, 0)?.unwrap();
    let placements = graph.decode_placement_page(root, 0, &top, &encoded)?;

    let budget = Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None)?;
    let pin_a = budget.reserve(Class::Pinned, u64::try_from(bytes_a.len()).unwrap())?;
    let pin_b = budget.reserve(Class::Pinned, u64::try_from(bytes_b.len()).unwrap())?;
    let page_a = InputBytes::pinned(&pin_a, &bytes_a)?;
    let page_b = InputBytes::pinned(&pin_b, &bytes_b)?;

    struct MultiStore<'a> {
        segments: &'a [&'a Segment],
        pages: [(Hash, InputBytes<'a>); 2],
        rows: &'a [Placement],
    }
    impl Inventory for MultiStore<'_> {
        fn segment(&self, _: NodeId, hash: Hash) -> Option<&Segment> {
            self.segments.iter().copied().find(|s| s.hash() == hash)
        }
        fn has_page(&self, hash: Hash) -> bool {
            self.pages.iter().any(|(h, _)| *h == hash)
        }
        fn companion(&self, _: NodeId, _: u32) -> Option<&[Placement]> {
            Some(self.rows)
        }
        fn cull_safe(&self, _: NodeId) -> bool {
            true
        }
        fn certified_subtree(&self, _: NodeId) -> bool {
            true
        }
    }
    impl Store for MultiStore<'_> {
        fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>> {
            self.pages.iter().find(|(h, _)| *h == hash).map(|(_, b)| *b)
        }
        fn visible(&self, _: u32, _: NodeId, _: &[Step], _: Layer) -> Result<bool> {
            Ok(true)
        }
    }

    let store = MultiStore {
        segments: &[&seg_a, &seg_b, &top],
        pages: [(seg_a.directory()[0].hash, page_a), (seg_b.directory()[0].hash, page_b)],
        rows: &placements,
    };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let layers = [Layer(1, 0), Layer(2, 0)];
    // Work budget of 1,000 is far below the 40,000 overlapping array instances, so unpruned
    // enumeration would hit Error::Reduce; pruning after the first instance finishes cleanly
    // and still reaches the second branch (child_b on Layer 2/0).
    let req = Pick {
        root,
        window: Bounds { min: [500, 500], max: [500, 500] },
        layers: &layers,
        mode: Mode::Through,
        limit: 64,
        max_depth: 8,
        stop_depth: None,
        work: 1_000,
        path_scratch: 65536,
    };
    assert!(matches!(q.pick(req), Err(Error::Reduce)));

    let dedup = q.pick_layers(req)?;
    assert!(!dedup.truncated);
    let mut got: Vec<Layer> = dedup.hits().iter().map(|h| h.layer).collect();
    got.sort();
    assert_eq!(got, vec![Layer(1, 0), Layer(2, 0)]);
    Ok(())
}

#[test]
fn pick_filtered_and_pick_layers_filtered_enforce_object_filter() -> Result<()> {
    use laylark_record::prov::{DefaultBuilder, DefaultProvenance, Origin, OriginKind, PlaceEvent};

    let rect = [[0, 0], [1000, 0], [1000, 1000], [0, 1000], [0, 0]];
    let transform = Default::default();
    // Root has: ordinal 0 = normal shape (L1/0), ordinal 1 = pin shape (L2/0),
    // ordinal 2 = text (L3/0), ordinal 3 = ref to normal child, ordinal 4 = ref to external macro.
    let (root_seg, root_bytes) = seal(&[
        E::Boundary { layer: Layer(1, 0), points: &rect },
        E::Boundary { layer: Layer(2, 0), points: &rect },
        E::Text { layer: Layer(3, 0), origin: [500, 500], text: b"LBL" },
        E::SRef { name: b"CHILD", origin: [0, 0], transform },
        E::SRef { name: b"EXT", origin: [0, 0], transform },
    ]);
    // Normal child has: ordinal 0 = shape (L4/0), ordinal 1 = ref to nested external macro.
    let (child_seg, child_bytes) = seal(&[
        E::Boundary { layer: Layer(4, 0), points: &rect },
        E::SRef { name: b"NESTED_EXT", origin: [0, 0], transform },
    ]);
    // Direct external macro has: ordinal 0 = shape (L5/0).
    let (ext_seg, ext_bytes) = seal(&[E::Boundary { layer: Layer(5, 0), points: &rect }]);
    // Nested external macro inside normal child has: ordinal 0 = shape (L6/0).
    let (nested_ext_seg, nested_ext_bytes) =
        seal(&[E::Boundary { layer: Layer(6, 0), points: &rect }]);

    // Root provenance marks ordinal 1 as RenderPin, ordinal 0 & 2 as Place.
    let mut pb = DefaultBuilder::default();
    pb.push(PlaceEvent {
        origin: Origin { position: None, stack: 0, place_seq: Some(0) },
        kind: OriginKind::Place,
        elements: 1,
    })
    .unwrap();
    pb.push(PlaceEvent {
        origin: Origin { position: None, stack: 0, place_seq: Some(1) },
        kind: OriginKind::RenderPin { placement: None },
        elements: 1,
    })
    .unwrap();
    pb.push(PlaceEvent {
        origin: Origin { position: None, stack: 0, place_seq: Some(2) },
        kind: OriginKind::Place,
        elements: 3,
    })
    .unwrap();
    let root_prov = pb.finish(Vec::new()).unwrap();
    let prov_hash = Hash::of(b"root-prov");

    let mut b = GraphBuilder::new(0);
    let nested_ext = b.add_node(NodeDraft {
        segment: Some(nested_ext_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(6, 0)],
        counts: [1, 0, 0, 0, 0, 0, 0],
        external: Some(ExternalStructure {
            md5: [1; 16],
            original_name: b"NESTED_EXT".to_vec(),
            strclass: None,
        }),
        ..Default::default()
    })?;
    let ext = b.add_node(NodeDraft {
        segment: Some(ext_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(5, 0)],
        counts: [1, 0, 0, 0, 0, 0, 0],
        external: Some(ExternalStructure {
            md5: [1; 16],
            original_name: b"EXT".to_vec(),
            strclass: None,
        }),
        ..Default::default()
    })?;
    let child = b.add_node(NodeDraft {
        segment: Some(child_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(4, 0)],
        counts: [1, 0, 0, 0, 0, 1, 0],
        ..Default::default()
    })?;
    let root = b.add_node(NodeDraft {
        segment: Some(root_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(1, 0), Layer(2, 0), Layer(3, 0)],
        counts: [2, 0, 0, 1, 0, 2, 0],
        ..Default::default()
    })?;
    b.call(ENTRY, root, None, false, 1)?;
    b.call(root, child, None, false, 1)?;
    b.call(root, ext, None, false, 1)?;
    b.call(child, nested_ext, None, false, 1)?;
    b.commit_root_call(0)?;
    b.place(
        root,
        Placement {
            child,
            elements: PlacementElements::Reference { page: 0, element: 3 },
            origin: PlacementOrigin::Call(0),
            position: None,
            place_seq: Some(0),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    b.place(
        root,
        Placement {
            child: ext,
            elements: PlacementElements::Reference { page: 0, element: 4 },
            origin: PlacementOrigin::External,
            position: None,
            place_seq: Some(1),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    b.place(
        child,
        Placement {
            child: nested_ext,
            elements: PlacementElements::Reference { page: 0, element: 1 },
            origin: PlacementOrigin::External,
            position: None,
            place_seq: Some(2),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    let (graph, payloads) = b.finish()?;
    let root_rows = graph.decode_placement_page(
        root,
        0,
        &root_seg,
        &payloads.encode_placement_page(root, 0)?.unwrap(),
    )?;
    let child_rows = graph.decode_placement_page(
        child,
        0,
        &child_seg,
        &payloads.encode_placement_page(child, 0)?.unwrap(),
    )?;

    let budget = Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None)?;
    let p0 = budget.reserve(Class::Pinned, root_bytes.len() as u64)?;
    let p1 = budget.reserve(Class::Pinned, child_bytes.len() as u64)?;
    let p2 = budget.reserve(Class::Pinned, ext_bytes.len() as u64)?;
    let p3 = budget.reserve(Class::Pinned, nested_ext_bytes.len() as u64)?;

    struct FilterStore<'a> {
        root: NodeId,
        child: NodeId,
        root_prov: &'a DefaultProvenance,
        prov_hash: Hash,
        segments: &'a [&'a Segment],
        pages: [(Hash, InputBytes<'a>); 4],
        root_rows: &'a [Placement],
        child_rows: &'a [Placement],
    }
    impl Inventory for FilterStore<'_> {
        fn segment(&self, _: NodeId, hash: Hash) -> Option<&Segment> {
            self.segments.iter().copied().find(|s| s.hash() == hash)
        }
        fn has_page(&self, hash: Hash) -> bool {
            self.pages.iter().any(|(h, _)| *h == hash)
        }
        fn companion(&self, node: NodeId, _: u32) -> Option<&[Placement]> {
            if node == self.root {
                Some(self.root_rows)
            } else if node == self.child {
                Some(self.child_rows)
            } else {
                None
            }
        }
        fn cull_safe(&self, _: NodeId) -> bool {
            true
        }
        fn certified_subtree(&self, _: NodeId) -> bool {
            true
        }
    }
    impl Store for FilterStore<'_> {
        fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>> {
            self.pages.iter().find(|(h, _)| *h == hash).map(|(_, b)| *b)
        }
        fn visible(&self, _: u32, _: NodeId, _: &[Step], _: Layer) -> Result<bool> {
            Ok(true)
        }
        fn origins(&self, node: NodeId) -> Option<(&DefaultProvenance, Hash)> {
            if node == self.root { Some((self.root_prov, self.prov_hash)) } else { None }
        }
    }

    let store = FilterStore {
        root,
        child,
        root_prov: &root_prov,
        prov_hash,
        segments: &[&root_seg, &child_seg, &ext_seg, &nested_ext_seg],
        pages: [
            (root_seg.directory()[0].hash, InputBytes::pinned(&p0, &root_bytes)?),
            (child_seg.directory()[0].hash, InputBytes::pinned(&p1, &child_bytes)?),
            (ext_seg.directory()[0].hash, InputBytes::pinned(&p2, &ext_bytes)?),
            (nested_ext_seg.directory()[0].hash, InputBytes::pinned(&p3, &nested_ext_bytes)?),
        ],
        root_rows: &root_rows,
        child_rows: &child_rows,
    };

    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let all_layers = [
        Layer(1, 0),
        Layer(2, 0),
        Layer(3, 0),
        Layer(4, 0),
        Layer(5, 0),
        Layer(6, 0),
    ];
    let req = Pick {
        root,
        window: Bounds { min: [500, 500], max: [500, 500] },
        layers: &all_layers,
        mode: Mode::Through,
        limit: 64,
        max_depth: 8,
        stop_depth: None,
        work: 100_000,
        path_scratch: 65536,
    };

    let layers_of = |f: ObjectFilter| -> Result<Vec<Layer>> {
        let out = q.pick_layers_filtered(req, f)?;
        let mut ls: Vec<Layer> = out.hits().iter().map(|h| h.layer).collect();
        ls.sort();
        Ok(ls)
    };

    // Baseline: all 6 layers hit.
    assert_eq!(layers_of(ObjectFilter::default())?, all_layers);

    // shapes = false keeps pin (L2) and text (L3) only.
    assert_eq!(
        layers_of(ObjectFilter { shapes: false, ..Default::default() })?,
        vec![Layer(2, 0), Layer(3, 0)]
    );

    // pins = false drops pin (L2) only.
    assert_eq!(
        layers_of(ObjectFilter { pins: false, ..Default::default() })?,
        vec![Layer(1, 0), Layer(3, 0), Layer(4, 0), Layer(5, 0), Layer(6, 0)]
    );

    // text = false drops text (L3) only.
    assert_eq!(
        layers_of(ObjectFilter { text: false, ..Default::default() })?,
        vec![Layer(1, 0), Layer(2, 0), Layer(4, 0), Layer(5, 0), Layer(6, 0)]
    );

    // cells = Frame stops at normal child: drops L4 (child) AND L6 (nested external inside child),
    // while keeping direct external macro L5! Regular pick sees child as Kind::Box.
    let cells_frame = ObjectFilter { cells: CellDisplay::Frame, ..Default::default() };
    assert_eq!(
        layers_of(cells_frame)?,
        vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(5, 0)]
    );
    let framed_pick = q.pick_filtered(req, cells_frame)?;
    assert!(
        framed_pick.hits().iter().any(|h| h.node == child && h.kind == Kind::Inst && h.ordinal.is_none()),
        "framed normal cell must still be pickable as an instance"
    );
    assert!(
        !framed_pick.hits().iter().any(|h| h.node == nested_ext),
        "nested external macro inside framed parent must not be traversed"
    );

    // cells = Hide omits normal child completely (not even Box) and stops nested external macro.
    let cells_hide = ObjectFilter { cells: CellDisplay::Hide, ..Default::default() };
    assert_eq!(
        layers_of(cells_hide)?,
        vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(5, 0)]
    );
    let hidden_pick = q.pick_filtered(req, cells_hide)?;
    assert!(!hidden_pick.hits().iter().any(|h| h.node == child || h.node == nested_ext));

    // external_gds = Hide hides both direct (L5) and nested (L6) external macros while keeping normal child (L4).
    let ext_hide = ObjectFilter { external_gds: CellDisplay::Hide, ..Default::default() };
    assert_eq!(
        layers_of(ext_hide)?,
        vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0)]
    );
    let ext_frame = ObjectFilter { external_gds: CellDisplay::Frame, ..Default::default() };
    assert_eq!(
        layers_of(ext_frame)?,
        vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0)]
    );
    let ext_frame_pick = q.pick_filtered(req, ext_frame)?;
    assert!(ext_frame_pick.hits().iter().any(|h| h.node == ext && h.kind == Kind::Inst && h.ordinal.is_none()));
    Ok(())
}

#[test]
fn pick_virtual_flatten_pin_ordinals_and_raw_text_filtering() -> Result<()> {
    use laylark_record::prov::{DefaultBuilder, DefaultProvenance, Origin, OriginKind, PlaceEvent};

    fn gds_rec(kind: u8, dtype: u8, body: &[u8]) -> Vec<u8> {
        let len = (4 + body.len()) as u16;
        let mut out = Vec::with_capacity(len as usize);
        out.extend_from_slice(&len.to_be_bytes());
        out.push(kind);
        out.push(dtype);
        out.extend_from_slice(body);
        out
    }

    let rect = [[0, 0], [1000, 0], [1000, 1000], [0, 1000], [0, 0]];

    // Donor segment:
    //   GDS ordinal 0 = normal shape (L1/0)
    //   GDS ordinal 1 = pin label text (L10/0), skipped during virtual flatten
    //   GDS ordinal 2 = RenderPin shape (L2/0)
    let (donor_seg, donor_bytes) = seal(&[
        E::Boundary { layer: Layer(1, 0), points: &rect },
        E::Text { layer: Layer(10, 0), origin: [500, 500], text: b"PIN_LBL" },
        E::Boundary { layer: Layer(2, 0), points: &rect },
    ]);

    // Host own segment:
    //   own ordinal 0 (GDS ordinal 2 after 2-element virtual span) = normal shape (L3/0)
    //   own ordinal 1 (GDS ordinal 3) = RenderPin shape (L4/0)
    //   own ordinal 2 (GDS ordinal 4) = Raw GDS TEXT with PRESENTATION record (L5/0)
    let raw_text_gds = [
        gds_rec(12, 0, &[]),                              // TEXT
        gds_rec(13, 2, &5u16.to_be_bytes()),              // LAYER 5
        gds_rec(22, 2, &0u16.to_be_bytes()),              // TEXTTYPE 0
        gds_rec(23, 1, &[0, 5]),                          // PRESENTATION (prevents compact encoding)
        gds_rec(16, 3, &[500i32.to_be_bytes(), 500i32.to_be_bytes()].concat()), // XY
        gds_rec(25, 6, b"RAW_TX"),                        // STRING (even length)
        gds_rec(17, 0, &[]),                              // ENDEL
    ]
    .concat();
    let mut host_page = Vec::new();
    let mut sb = SegmentBuilder::new(|_, bytes: &[u8]| {
        host_page.extend_from_slice(bytes);
        Ok(())
    });
    sb.push_compact(E::Boundary { layer: Layer(3, 0), points: &rect }).unwrap();
    sb.push_compact(E::Boundary { layer: Layer(4, 0), points: &rect }).unwrap();
    sb.push_gds_element(&raw_text_gds).unwrap();
    let host_seg = sb.finish().unwrap();
    assert_eq!(host_seg.directory().len(), 1);

    let mk_prov = |events: &[(OriginKind, u64)]| {
        let mut pb = DefaultBuilder::default();
        for (i, (kind, elements)) in events.iter().enumerate() {
            pb.push(PlaceEvent {
                origin: Origin { position: None, stack: 0, place_seq: Some(i as u64) },
                kind: kind.clone(),
                elements: *elements,
            })
            .unwrap();
        }
        pb.finish(Vec::new()).unwrap()
    };
    let donor_prov = mk_prov(&[
        (OriginKind::Place, 1),
        (OriginKind::RenderPin { placement: None }, 1),
        (OriginKind::RenderPin { placement: None }, 1),
    ]);
    // Host GDS ordinals: 0..2 virtual span, 2 normal shape, 3 RenderPin, 4 raw text.
    let host_prov = mk_prov(&[
        (OriginKind::Place, 3),
        (OriginKind::RenderPin { placement: None }, 1),
        (OriginKind::Place, 1),
    ]);

    let mut b = GraphBuilder::new(0);
    let donor = b.add_node(NodeDraft {
        segment: Some(donor_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(1, 0), Layer(2, 0), Layer(10, 0)],
        counts: [2, 0, 0, 1, 0, 0, 0],
        ..Default::default()
    })?;
    let host = b.add_node(NodeDraft {
        segment: Some(host_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![
            Layer(1, 0),
            Layer(2, 0),
            Layer(3, 0),
            Layer(4, 0),
            Layer(5, 0),
        ],
        counts: [4, 0, 0, 1, 0, 0, 0],
        ..Default::default()
    })?;
    b.call(ENTRY, host, None, false, 1)?;
    b.call(host, donor, None, false, 1)?;
    b.commit_root_call(0)?;
    let exact_payload =
        VirtualSpan::encode_exact_payload(0, [0, 0], &[1], &[], None).unwrap();
    b.place(
        host,
        Placement {
            child: donor,
            elements: PlacementElements::Flatten { first: 0, count: 2 },
            origin: PlacementOrigin::Call(0),
            position: None,
            place_seq: Some(0),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Exact(exact_payload),
        },
    )?;
    let (graph, _) = b.finish()?;
    assert_eq!(graph.own_to_gds_ordinal(host, 0), 2);
    assert_eq!(graph.own_to_gds_ordinal(host, 1), 3);
    assert_eq!(graph.own_to_gds_ordinal(host, 2), 4);

    let budget = Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None)?;
    let p_donor = budget.reserve(Class::Pinned, donor_bytes.len() as u64)?;
    let p_host = budget.reserve(Class::Pinned, host_page.len() as u64)?;

    struct VfStore<'a> {
        donor: NodeId,
        host: NodeId,
        donor_prov: &'a DefaultProvenance,
        host_prov: &'a DefaultProvenance,
        segments: [&'a Segment; 2],
        pages: [(Hash, InputBytes<'a>); 2],
    }
    impl Inventory for VfStore<'_> {
        fn segment(&self, _: NodeId, hash: Hash) -> Option<&Segment> {
            self.segments.iter().copied().find(|s| s.hash() == hash)
        }
        fn has_page(&self, hash: Hash) -> bool {
            self.pages.iter().any(|(h, _)| *h == hash)
        }
        fn companion(&self, _: NodeId, _: u32) -> Option<&[Placement]> {
            None
        }
        fn cull_safe(&self, _: NodeId) -> bool {
            true
        }
        fn certified_subtree(&self, _: NodeId) -> bool {
            true
        }
    }
    impl Store for VfStore<'_> {
        fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>> {
            self.pages.iter().find(|(h, _)| *h == hash).map(|(_, b)| *b)
        }
        fn visible(&self, _: u32, _: NodeId, _: &[Step], _: Layer) -> Result<bool> {
            Ok(true)
        }
        fn origins(&self, node: NodeId) -> Option<(&DefaultProvenance, Hash)> {
            if node == self.donor {
                Some((self.donor_prov, Hash::of(b"donor-prov")))
            } else if node == self.host {
                Some((self.host_prov, Hash::of(b"host-prov")))
            } else {
                None
            }
        }
    }

    let store = VfStore {
        donor,
        host,
        donor_prov: &donor_prov,
        host_prov: &host_prov,
        segments: [&donor_seg, &host_seg],
        pages: [
            (donor_seg.directory()[0].hash, InputBytes::pinned(&p_donor, &donor_bytes)?),
            (host_seg.directory()[0].hash, InputBytes::pinned(&p_host, &host_page)?),
        ],
    };

    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let all_layers = [
        Layer(1, 0),
        Layer(2, 0),
        Layer(3, 0),
        Layer(4, 0),
        Layer(5, 0),
        Layer(10, 0),
    ];
    let req = Pick {
        root: host,
        window: Bounds { min: [500, 500], max: [500, 500] },
        layers: &all_layers,
        mode: Mode::Through,
        limit: 64,
        max_depth: 8,
        stop_depth: None,
        work: 100_000,
        path_scratch: 65536,
    };
    let layers_of = |f: ObjectFilter| -> Result<Vec<Layer>> {
        let out = q.pick_layers_filtered(req, f)?;
        let mut ls: Vec<Layer> = out.hits().iter().map(|h| h.layer).collect();
        ls.sort();
        Ok(ls)
    };

    // Baseline: donor shape L1, donor pin L2, host shape L3, host pin L4, host raw text L5 (NOT skipped L10).
    assert_eq!(
        layers_of(ObjectFilter::default())?,
        vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0), Layer(5, 0)]
    );
    // shapes = false keeps donor pin (L2), host pin (L4, mapped own 1 -> GDS 3), and raw text (L5).
    assert_eq!(
        layers_of(ObjectFilter { shapes: false, ..Default::default() })?,
        vec![Layer(2, 0), Layer(4, 0), Layer(5, 0)]
    );
    let pin_only_pick = q.pick_filtered(req, ObjectFilter { shapes: false, text: false, ..Default::default() })?;
    let mut pin_layers: Vec<Layer> = pin_only_pick.hits().iter().map(|h| h.layer).collect();
    pin_layers.sort();
    assert_eq!(pin_layers, vec![Layer(2, 0), Layer(4, 0)]);

    // pins = false drops donor pin (L2) and host pin (L4), keeping shapes (L1, L3) and raw text (L5).
    assert_eq!(
        layers_of(ObjectFilter { pins: false, ..Default::default() })?,
        vec![Layer(1, 0), Layer(3, 0), Layer(5, 0)]
    );

    // text = false filters Raw GDS TEXT (L5) in both pick_layers_filtered and pick_filtered.
    assert_eq!(
        layers_of(ObjectFilter { text: false, ..Default::default() })?,
        vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0)]
    );
    let no_text_pick = q.pick_filtered(req, ObjectFilter { text: false, ..Default::default() })?;
    assert!(!no_text_pick.hits().iter().any(|h| h.layer == Layer(5, 0)));
    Ok(())
}

#[test]
fn pick_layers_depth_stopped_respects_object_filter() -> Result<()> {
    let rect = [[0, 0], [1000, 0], [1000, 1000], [0, 1000], [0, 0]];
    let transform = Default::default();
    let (root_seg, root_bytes) = seal(&[
        E::Boundary { layer: Layer(1, 0), points: &rect },
        E::SRef { name: b"CHILD", origin: [0, 0], transform },
    ]);
    let (child_seg, child_bytes) = seal(&[
        E::Boundary { layer: Layer(2, 0), points: &rect },
        E::Text { layer: Layer(3, 0), origin: [500, 500], text: b"TX" },
        E::SRef { name: b"GRAND", origin: [0, 0], transform },
        E::SRef { name: b"EXT_GRAND", origin: [0, 0], transform },
    ]);
    let (grand_seg, grand_bytes) = seal(&[E::Boundary { layer: Layer(4, 0), points: &rect }]);
    let (ext_seg, ext_bytes) = seal(&[E::Boundary { layer: Layer(5, 0), points: &rect }]);

    let mut b = GraphBuilder::new(0);
    let ext_grand = b.add_node(NodeDraft {
        segment: Some(ext_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(5, 0)],
        counts: [1, 0, 0, 0, 0, 0, 0],
        external: Some(ExternalStructure {
            md5: [2; 16],
            original_name: b"EXT_GRAND".to_vec(),
            strclass: None,
        }),
        ..Default::default()
    })?;
    let grand = b.add_node(NodeDraft {
        segment: Some(grand_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(4, 0)],
        counts: [1, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let child = b.add_node(NodeDraft {
        segment: Some(child_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(2, 0), Layer(3, 0)],
        counts: [1, 0, 0, 1, 0, 2, 0],
        ..Default::default()
    })?;
    let root = b.add_node(NodeDraft {
        segment: Some(root_seg.hash()),
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
        local_layers: vec![Layer(1, 0)],
        counts: [1, 0, 0, 0, 0, 1, 0],
        ..Default::default()
    })?;
    b.call(ENTRY, root, None, false, 1)?;
    b.call(root, child, None, false, 1)?;
    b.call(child, grand, None, false, 1)?;
    b.call(child, ext_grand, None, false, 1)?;
    b.commit_root_call(0)?;
    b.place(
        root,
        Placement {
            child,
            elements: PlacementElements::Reference { page: 0, element: 1 },
            origin: PlacementOrigin::Call(0),
            position: None,
            place_seq: Some(0),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    b.place(
        child,
        Placement {
            child: grand,
            elements: PlacementElements::Reference { page: 0, element: 2 },
            origin: PlacementOrigin::Call(0),
            position: None,
            place_seq: Some(1),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    b.place(
        child,
        Placement {
            child: ext_grand,
            elements: PlacementElements::Reference { page: 0, element: 3 },
            origin: PlacementOrigin::External,
            position: None,
            place_seq: Some(2),
            extent: Extent::Known(Bounds { min: [0, 0], max: [1000, 1000] }),
            transform: PlacementTransform::Gds { origin: [0, 0], transform, array: None },
        },
    )?;
    let (graph, payloads) = b.finish()?;
    let root_rows = graph.decode_placement_page(
        root,
        0,
        &root_seg,
        &payloads.encode_placement_page(root, 0)?.unwrap(),
    )?;
    let child_rows = graph.decode_placement_page(
        child,
        0,
        &child_seg,
        &payloads.encode_placement_page(child, 0)?.unwrap(),
    )?;

    let budget = Budget::new(Usage { limit: 8_000_000, ..Default::default() }, None)?;
    let p0 = budget.reserve(Class::Pinned, root_bytes.len() as u64)?;
    let p1 = budget.reserve(Class::Pinned, child_bytes.len() as u64)?;
    let p2 = budget.reserve(Class::Pinned, grand_bytes.len() as u64)?;
    let p3 = budget.reserve(Class::Pinned, ext_bytes.len() as u64)?;

    struct DepthStore<'a> {
        root: NodeId,
        child: NodeId,
        segments: [&'a Segment; 4],
        pages: [(Hash, InputBytes<'a>); 4],
        root_rows: &'a [Placement],
        child_rows: &'a [Placement],
    }
    impl Inventory for DepthStore<'_> {
        fn segment(&self, _: NodeId, hash: Hash) -> Option<&Segment> {
            self.segments.iter().copied().find(|s| s.hash() == hash)
        }
        fn has_page(&self, hash: Hash) -> bool {
            self.pages.iter().any(|(h, _)| *h == hash)
        }
        fn companion(&self, node: NodeId, _: u32) -> Option<&[Placement]> {
            if node == self.root {
                Some(self.root_rows)
            } else if node == self.child {
                Some(self.child_rows)
            } else {
                None
            }
        }
        fn cull_safe(&self, _: NodeId) -> bool {
            true
        }
        fn certified_subtree(&self, _: NodeId) -> bool {
            true
        }
    }
    impl Store for DepthStore<'_> {
        fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>> {
            self.pages.iter().find(|(h, _)| *h == hash).map(|(_, b)| *b)
        }
        fn visible(&self, _: u32, _: NodeId, _: &[Step], _: Layer) -> Result<bool> {
            Ok(true)
        }
    }

    let store = DepthStore {
        root,
        child,
        segments: [&root_seg, &child_seg, &grand_seg, &ext_seg],
        pages: [
            (root_seg.directory()[0].hash, InputBytes::pinned(&p0, &root_bytes)?),
            (child_seg.directory()[0].hash, InputBytes::pinned(&p1, &child_bytes)?),
            (grand_seg.directory()[0].hash, InputBytes::pinned(&p2, &grand_bytes)?),
            (ext_seg.directory()[0].hash, InputBytes::pinned(&p3, &ext_bytes)?),
        ],
        root_rows: &root_rows,
        child_rows: &child_rows,
    };

    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let layers = [Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0), Layer(5, 0)];
    let req = Pick {
        root,
        window: Bounds { min: [500, 500], max: [500, 500] },
        layers: &layers,
        mode: Mode::Through,
        limit: 64,
        max_depth: 8,
        stop_depth: Some(1),
        work: 100_000,
        path_scratch: 65536,
    };
    let layers_of = |f: ObjectFilter| -> Result<Vec<Layer>> {
        let out = q.pick_layers_filtered(req, f)?;
        let mut ls: Vec<Layer> = out.hits().iter().map(|h| h.layer).collect();
        ls.sort();
        Ok(ls)
    };

    assert_eq!(layers_of(ObjectFilter::default())?, layers);
    assert_eq!(
        layers_of(ObjectFilter { external_gds: CellDisplay::Hide, ..Default::default() })?,
        vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0)]
    );
    assert_eq!(
        layers_of(ObjectFilter { text: false, ..Default::default() })?,
        vec![Layer(1, 0), Layer(2, 0), Layer(4, 0), Layer(5, 0)]
    );
    assert_eq!(
        layers_of(ObjectFilter { shapes: false, ..Default::default() })?,
        vec![Layer(3, 0)]
    );
    assert_eq!(
        layers_of(ObjectFilter { cells: CellDisplay::Hide, ..Default::default() })?,
        vec![Layer(1, 0)]
    );
    Ok(())
}
