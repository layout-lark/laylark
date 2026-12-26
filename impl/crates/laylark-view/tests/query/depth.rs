use super::*;
use std::cell::Cell;

const LAYERS: [Layer; 2] = [LAYER, Layer(2, 0)];
const B: Bounds = Bounds { min: [0, 0], max: [8, 8] };
struct StoreData<'a> {
    leaf: &'a Segment,
    parent: &'a Segment,
    bytes: InputBytes<'a>,
    rows: Option<&'a [Placement]>,
    missing: bool,
    visits: Cell<usize>,
}
impl Inventory for StoreData<'_> {
    fn segment(&self, _: NodeId, hash: Hash) -> Option<&Segment> {
        if hash == self.leaf.hash() {
            self.visits.set(self.visits.get() + 1);
            (!self.missing).then_some(self.leaf)
        } else {
            (hash == self.parent.hash()).then_some(self.parent)
        }
    }
    fn has_page(&self, hash: Hash) -> bool {
        hash == self.leaf.directory()[0].hash
    }
    fn companion(&self, _: NodeId, _: u32) -> Option<&[Placement]> {
        self.rows
    }
}
impl Store for StoreData<'_> {
    fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>> {
        assert!(self.has_page(hash), "stopped reference pages must not be opened");
        Some(self.bytes)
    }
}

fn hierarchy(leaf: &Segment, parent: &Segment, extent: Extent) -> Result<(Graph, GraphPayloads)> {
    let mut b = GraphBuilder::new(1);
    b.add_node(NodeDraft {
        segment: Some(leaf.hash()),
        local_extent: extent,
        local_layers: LAYERS.to_vec(),
        counts: [1, 0, 1, 0, 0, 0, 0],
        ..Default::default()
    })?;
    // Two coincident references to one leaf spill to a companion. The
    // root's one resident reference still needs the whole subtree certified.
    for (child, count) in [(1, 2), (2, 1)] {
        let owner = b.add_node(NodeDraft {
            segment: Some(parent.hash()),
            counts: [0, 0, 0, 0, 0, count, 0],
            ..Default::default()
        })?;
        b.call(owner, child, None, false, 1)?;
        for element in 0..count {
            b.place(
                owner,
                Placement {
                    child,
                    elements: PlacementElements::Reference { page: 0, element },
                    origin: PlacementOrigin::Call(0),
                    place_seq: Some(element),
                    position: None,
                    extent: Extent::Known(B),
                    transform: PlacementTransform::Gds {
                        origin: [0, 0],
                        transform: Default::default(),
                        array: None,
                    },
                },
            )?;
        }
    }
    Ok(b.finish()?)
}

#[test]
fn display_boundaries_and_certification() -> Result<()> {
    let reference = E::SRef { name: b"child", origin: [0; 2], transform: Default::default() };
    let (parent, _) = seal(&[reference, reference]);
    let (leaf, bytes) = seal(&[
        E::Boundary { layer: LAYER, points: &[[0, 0], [8, 0], [8, 8], [0, 8], [0, 0]] },
        E::Text { layer: LAYERS[1], origin: [1, 1], text: b"x" },
    ]);
    let (graph, payload) = hierarchy(&leaf, &parent, Extent::Known(B))?;
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None)?;
    let lease = budget.reserve(Class::Pinned, bytes.len() as u64)?;
    let mut store = StoreData {
        leaf: &leaf,
        parent: &parent,
        bytes: InputBytes::pinned(&lease, &bytes)?,
        rows: None,
        missing: false,
        visits: Cell::new(0),
    };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let level = Pick { layers: &LAYERS, mode: Mode::Level, ..pick(3, [1, 1]) };
    let coarse = s.query(ticket, snapshot(&graph, &store))?.pick(level)?;
    assert_eq!(coarse.stage, Stage::Coarse);
    assert_eq!(coarse.first_missing, Some(Need::Companion(2, 0)));
    drop(coarse);
    let rows = &payload.placements[&(2, 0)];
    store.rows = Some(rows);
    store.missing = true;
    let pending = s.query(ticket, snapshot(&graph, &store))?.pick(level)?;
    assert_eq!(pending.first_missing, Some(Need::Segment(1, Some(leaf.hash()))));
    drop(pending);
    store.missing = false;
    store.visits.set(0);
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let one = q.pick(Pick { limit: 1, ..level })?;
    assert_eq!(store.visits.get(), 1);
    assert!(!one.truncated);
    assert_eq!(one.hits().len(), 1);
    assert_eq!(one.hits()[0].area.to_i64(), Some(64));
    drop(one);
    for mode in [Mode::Level, Mode::Through] {
        for stop_depth in [Some(0), Some(1), Some(2), None] {
            let req = Pick { mode, stop_depth, max_depth: stop_depth.unwrap_or(2), ..level };
            let picks = q.pick(req)?;
            assert_eq!(picks.stage, Stage::Exact);
            let depth =
                if mode == Mode::Level { Some(stop_depth.unwrap_or(1).min(1)) } else { stop_depth };
            if let Some(d) = depth {
                assert_eq!(picks.hits().len(), if d == 2 { 2 } else { 1 });
                for hit in picks.hits() {
                    assert_eq!(
                        (hit.kind, hit.node, hit.ordinal, hit.layer),
                        (Kind::Inst, 3 - d, None, LAYER)
                    );
                    assert_eq!(hit.path.len(), d as usize);
                }
            } else {
                assert_eq!(picks.hits().len(), 4);
                assert!(picks.hits().iter().all(|h| h.ordinal.is_some() && h.path.len() == 2));
            }
            assert!(
                q.pick(Pick { window: Bounds { min: [9; 2], max: [9; 2] }, ..req })?
                    .hits()
                    .is_empty()
            );
            assert!(q.pick(Pick { layers: &[Layer(9, 0)], ..req })?.hits().is_empty());
        }
    }
    assert!(matches!(
        q.pick(Pick { max_depth: 1, mode: Mode::Through, ..level }),
        Err(Error::Reduce)
    ));
    assert!(matches!(q.pick(Pick { work: 6, ..level }), Err(Error::Reduce)));
    let mut cycle = rows.clone();
    cycle[0].child = 2;
    store.rows = Some(&cycle);
    assert!(matches!(
        s.query(ticket, snapshot(&graph, &store))?.pick(level),
        Err(Error::Protocol(_))
    ));
    store.rows = Some(rows);
    let unknown = hierarchy(&leaf, &parent, Extent::Unknown)?.0;
    assert!(matches!(
        s.query(ticket, snapshot(&unknown, &store))?.pick(level),
        Err(Error::Unavailable(_))
    ));
    let (absolute, _) = seal(&[E::Path {
        layer: LAYER,
        points: &[[0, 0], [8, 0]],
        width: -4,
        ends: PathEnds::Flush,
    }]);
    let unsafe_graph = hierarchy(&absolute, &parent, Extent::Known(B))?.0;
    store.leaf = &absolute;
    assert!(matches!(
        s.query(ticket, snapshot(&unsafe_graph, &store))?.pick(level),
        Err(Error::Unavailable(_))
    ));
    Ok(())
}

fn leaf(b: &mut GraphBuilder, hash: Option<Hash>, bounds: Bounds) -> Result<NodeId> {
    Ok(b.add_node(NodeDraft {
        segment: hash,
        local_extent: Extent::Known(bounds),
        local_layers: vec![LAYER],
        counts: [1, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?)
}

fn parent(
    b: &mut GraphBuilder,
    refs: &[(NodeId, Bounds, laylark_record::Transform)],
) -> Result<NodeId> {
    let owner = b.add_node(NodeDraft {
        counts: [0, 0, 0, 0, 0, refs.len() as u64, 0],
        ..Default::default()
    })?;
    for (i, &(child, bounds, transform)) in refs.iter().enumerate() {
        let element = i as u64;
        b.call(owner, child, None, false, 1)?;
        b.place(
            owner,
            Placement {
                child,
                elements: PlacementElements::Reference { page: 0, element },
                origin: PlacementOrigin::Call(element),
                place_seq: Some(element),
                position: None,
                extent: Extent::Known(bounds),
                transform: PlacementTransform::Gds { origin: [0; 2], transform, array: None },
            },
        )?;
    }
    Ok(owner)
}

#[test]
fn stopped_root_distinguishes_unknown_from_empty() -> Result<()> {
    let (path, _) = seal(&[E::Path {
        layer: LAYER,
        points: &[[0, 0], [8, 0]],
        width: -4,
        ends: PathEnds::Flush,
    }]);
    let mut b = GraphBuilder::new(1);
    let root = b.add_node(NodeDraft {
        segment: Some(path.hash()),
        counts: [0, 1, 0, 0, 0, 0, 0],
        local_layers: vec![LAYER],
        local_extent: Extent::Known(B),
        ..Default::default()
    })?;
    let empty = b.add_node(NodeDraft::default())?;
    let graph = b.finish()?.0;
    let store = Data { segments: &[&path], page: None, rows: None };
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let req = Pick { stop_depth: Some(0), ..pick(root, [1, 1]) };
    let blank = q.pick(Pick { root: empty, ..req })?;
    assert_eq!(blank.stage, Stage::Exact);
    assert!(blank.hits().is_empty());
    assert!(matches!(q.pick(req), Err(Error::Unavailable("uncertified instance extent"))));
    Ok(())
}

#[test]
fn pending_cell_uses_stored_area_without_culling() -> Result<()> {
    let (small, bytes) =
        seal(&[E::Boundary { layer: LAYER, points: &[[0, 0], [8, 0], [8, 8], [0, 8], [0, 0]] }]);
    let (large, _) = seal(&[E::Boundary {
        layer: LAYER,
        points: &[[0, 0], [100, 0], [100, 100], [0, 100], [0, 0]],
    }]);
    let mut b = GraphBuilder::new(2);
    let bounds = Bounds { min: [0; 2], max: [100; 2] };
    let missing = leaf(&mut b, Some(large.hash()), bounds)?;
    let available = leaf(&mut b, Some(small.hash()), B)?;
    let root = parent(
        &mut b,
        &[(missing, bounds, Default::default()), (available, B, Default::default())],
    )?;
    let graph = b.finish()?.0;
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None)?;
    let lease = budget.reserve(Class::Pinned, bytes.len() as u64)?;
    let store = StoreData {
        leaf: &small,
        parent: &small,
        bytes: InputBytes::pinned(&lease, &bytes)?,
        rows: None,
        missing: false,
        visits: Cell::new(0),
    };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let req = pick(root, [1, 1]);
    let all = q.pick(req)?;
    assert_eq!(all.stage, Stage::Coarse);
    assert_eq!(all.hits().iter().find(|h| h.pending.is_some()).unwrap().area.to_i64(), Some(10000));
    let one = q.pick(Pick { limit: 1, ..req })?;
    assert!(one.truncated && one.first_missing.is_some());
    assert_eq!(one.hits()[0].area.to_i64(), Some(64));
    assert_eq!(one.hits()[0].ordinal, Some(0));
    Ok(())
}

#[test]
fn missing_address_needs_recovery_before_certification() -> Result<()> {
    let mut b = GraphBuilder::new(1);
    let leaf = leaf(&mut b, None, B)?;
    let root = parent(&mut b, &[(leaf, B, Default::default())])?;
    let graph = b.finish()?.0;
    let store = Data { segments: &[], page: None, rows: None };
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    for req in [
        Pick { mode: Mode::Level, ..pick(root, [1, 1]) },
        Pick { stop_depth: Some(0), ..pick(leaf, [1, 1]) },
    ] {
        let pending = q.pick(req)?;
        assert_eq!(pending.stage, Stage::Coarse);
        assert_eq!(pending.first_missing, Some(Need::Segment(leaf, None)));
    }
    Ok(())
}

#[test]
fn stored_box_cannot_hide_a_nonorthogonal_reference() -> Result<()> {
    use laylark_gds::real8::Real8;
    let angle = Real8::encode_exact(&laylark_num::Num::from(45)).unwrap().bytes();
    let (seg, _) =
        seal(&[E::Boundary { layer: LAYER, points: &[[0, 0], [8, 0], [8, 8], [0, 8], [0, 0]] }]);
    let mut b = GraphBuilder::new(1);
    let leaf = leaf(&mut b, Some(seg.hash()), B)?;
    let bounds = Bounds { min: [-6, 0], max: [6, 12] };
    let rotated = laylark_record::Transform { angle: Some(angle), ..Default::default() };
    let mid = parent(&mut b, &[(leaf, bounds, rotated)])?;
    let root = parent(&mut b, &[(mid, bounds, Default::default())])?;
    let graph = b.finish()?.0;
    let store = Data { segments: &[&seg], page: None, rows: None };
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    for req in [
        Pick { mode: Mode::Level, ..pick(root, [1, 1]) },
        Pick { stop_depth: Some(0), ..pick(mid, [1, 1]) },
    ] {
        assert!(matches!(q.pick(req), Err(Error::Unavailable(_))));
    }
    Ok(())
}
