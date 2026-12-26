use super::*;
use laylark_record::{prov::*, sidecar::*};
use std::{collections::BTreeMap, ops::Range};

struct Evidence<'a> {
    defaults: &'a [DefaultProvenance],
    full: Option<InputBytes<'a>>,
    address: Hash,
}
impl Inventory for Evidence<'_> {
    fn segment(&self, _: NodeId, _: Hash) -> Option<&Segment> {
        None
    }
    fn has_page(&self, _: Hash) -> bool {
        false
    }
    fn companion(&self, _: NodeId, _: u32) -> Option<&[Placement]> {
        None
    }
}
impl Store for Evidence<'_> {
    fn bytes(&self, _: Hash) -> Option<InputBytes<'_>> {
        None
    }
    fn origins(&self, node: NodeId) -> Option<(&DefaultProvenance, Hash)> {
        Some((self.defaults.get(usize::try_from(node - 1).ok()?)?, self.address))
    }
    fn complete(&self, owner: Occurrence, ordinal: u64) -> Option<InputBytes<'_>> {
        if owner.cold == Some(1) && ordinal == 0 { self.full } else { None }
    }
}
fn pos(n: u32) -> SourcePosition {
    SourcePosition { file: 0, line: n + 1, column: 1, byte: Some(u64::from(n) * 10) }
}
fn origin(n: u32, seq: u64) -> Origin {
    Origin { position: Some(n), stack: 0, place_seq: Some(seq) }
}
fn single<T>(v: T) -> Vec<T> {
    let mut data = Vec::new();
    data.try_reserve_exact(1).unwrap();
    data.push(v);
    data
}

#[test]
fn resident_default_rerun_and_negative() -> std::io::Result<()> {
    let tables = SourceTables::new((0..3).map(pos), []).unwrap();
    let mut resident = ResidentProvenance::default();
    let statements = resident.intern([(0, 5), (0, 7)]).unwrap();
    let mut defaults = DefaultBuilder::default();
    defaults
        .push(PlaceEvent { origin: origin(0, 3), kind: OriginKind::Place, elements: 1 })
        .unwrap();
    let defaults =
        defaults.finish(single(NegativeCut { elements: 0..1, source: origin(1, 4) })).unwrap();
    let hash = defaults.hash().unwrap();
    let segment = Hash::of(b"address");
    let mut b = GraphBuilder::new(0);
    b.set_entry_statements(resident.intern([]).unwrap());
    let node = b
        .add_node(NodeDraft {
            segment: Some(segment),
            statements: Some(statements),
            counts: [1, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        })
        .unwrap();
    b.call(ENTRY, node, None, false, 1).unwrap();
    b.commit_root_call(0).unwrap();
    let graph = b.finish().unwrap().0;
    let skeleton = Hash::of(&graph.encode_skeleton().unwrap());
    let ids = IdentityMap {
        skeleton,
        rows: BTreeMap::from([(
            ExportId::Generation(0),
            LogicalValue { node, cold: Some(1), legacy_seal: None },
        )]),
    };
    let sources = Sources {
        skeleton,
        tables: &tables,
        files: &["a.lyk"],
        resident: &resident,
        statements: &[Statement { number: 5, position: 0 }, Statement { number: 7, position: 2 }],
        identities: Some(&ids),
        routes: None,
    };
    let expected = RerunIdentity { segment, default_provenance: hash };
    let entry = CompleteEntry {
        place_seq: 3,
        loops: Vec::new(),
        arguments: single(42),
        expression_trace: None,
    };
    let full = CompleteProvenance::from_rerun(node, 0..1, expected, expected, single(entry))
        .unwrap()
        .encode()
        .unwrap();
    let budget = Budget::new(Usage { limit: 100_000, ..Default::default() }, None).unwrap();
    let pin = budget.reserve(Class::Pinned, u64::try_from(full.len()).unwrap()).unwrap();
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket).unwrap();
    let owner = Occurrence { node, cold: Some(1) };
    let search = |span, resident_only| Search {
        file: "a.lyk",
        span,
        offset: 0,
        limit: 1,
        resident_only,
        work: 100,
    };
    let missing = Evidence { defaults: &[], full: None, address: hash };
    let q = s.query(ticket, Snapshot { skeleton, ..snapshot(&graph, &missing) }).unwrap();
    let rooted = Sources { files: &["design/a.lyk", "pdk/a.lyk"], ..sources };
    let loc = rooted.source_at(pos(0)).unwrap();
    assert_eq!((loc.root, loc.file), ("design", "a.lyk"));
    for (file, expected) in [("design/a.lyk", Status::Hit), ("pdk/a.lyk", Status::Unexecuted)] {
        let request = Search { file, ..search(Span::Lines(1..2), true) };
        assert_eq!(q.search(&rooted, request, |_| Ok(())).unwrap().status, expected);
    }
    let status = q.search(&sources, search(Span::Lines(1..2), true), |_| Ok(())).unwrap();
    assert_eq!(status.status, Status::Hit);
    assert!(matches!(q.trace(&sources, owner, 0, |_| Ok(())), Err(Error::Need(Need::Default(1)))));
    let mut store = Evidence {
        defaults: &[defaults],
        full: Some(InputBytes::pinned(&pin, &full).unwrap()),
        address: hash,
    };
    let q = s.query(ticket, Snapshot { skeleton, ..snapshot(&graph, &store) }).unwrap();
    let mut golden = String::new();
    golden.try_reserve_exact(2048).unwrap();
    q.trace(&sources, owner, 0, |t| {
        assert_eq!(t.loc, Some(pos(0)));
        assert_eq!(t.cuts().count(), 1);
        writeln!(golden, "{t}").unwrap();
        Json::parse(&golden).unwrap();
        Ok(())
    })
    .unwrap();
    q.complete(&sources, owner, 0, |e| {
        assert_eq!(e.arguments, [42]);
        writeln!(golden, "{e:?}").unwrap();
        Ok(())
    })
    .unwrap();
    for (span, expected) in [
        (Span::Lines(1..2), Status::Hit),
        (Span::Bytes(10..11), Status::Hit),
        (Span::Lines(3..4), Status::EmptyEmitted),
        (Span::Lines(4..5), Status::Unexecuted),
    ] {
        let result = q
            .search(&sources, search(span, false), |m| {
                writeln!(golden, "{m:?}").unwrap();
                Ok(())
            })
            .unwrap();
        assert_eq!(result.status, expected);
        writeln!(golden, "{result:?}").unwrap();
    }
    store.address = Hash::of(b"wrong");
    let q = s.query(ticket, Snapshot { skeleton, ..snapshot(&graph, &store) }).unwrap();
    assert!(q.complete(&sources, owner, 0, |_| Ok(())).is_err());
    laylark_testkit::record_equal!("query/sources", golden.as_bytes())
}

fn reference(child: u32, element: u64, origin: PlacementOrigin) -> Placement {
    Placement {
        child,
        elements: PlacementElements::Reference { element, page: 0 },
        origin,
        place_seq: Some(element),
        transform: PlacementTransform::Gds {
            origin: [0, 0],
            transform: Default::default(),
            array: None,
        },
        extent: Extent::Unknown,
        position: None,
    }
}
fn route(
    producer: u32,
    cold: u64,
    slot: Option<u32>,
    donor_element: Option<u64>,
    range: Range<u64>,
) -> EventRoute {
    EventRoute {
        producer: Some((producer, Some(cold))),
        slot,
        donor_element,
        ranges: single(range),
    }
}
#[test]
fn argument_and_omitted_trial_donor() -> Result<()> {
    let mut b = GraphBuilder::new(8);
    let leaf = b.add_node(NodeDraft::default())?;
    let root = b.add_node(NodeDraft { counts: [0, 0, 0, 0, 0, 2, 0], ..Default::default() })?;
    let donor = b.add_node(NodeDraft { counts: [0, 0, 0, 0, 0, 1, 0], ..Default::default() })?;
    b.call(ENTRY, leaf, None, false, 1)?;
    b.call(ENTRY, root, None, false, 1)?;
    b.call(root, donor, None, false, 1)?;
    b.call(donor, leaf, None, false, 1)?;
    b.place(root, reference(leaf, 0, PlacementOrigin::Argument))?;
    b.place(donor, reference(leaf, 0, PlacementOrigin::Call(0)))?;
    b.place(
        root,
        Placement {
            elements: PlacementElements::Flatten { first: 1, count: 1 },
            transform: PlacementTransform::Exact(Vec::new()),
            ..reference(donor, 1, PlacementOrigin::Call(0))
        },
    )?;
    b.place(root, reference(leaf, 1, PlacementOrigin::FlattenCopy(0)))?;
    b.commit_root_call(1)?;
    let graph = b.finish()?.0;
    let skeleton = Hash::of(&graph.encode_skeleton()?);
    let value = |node, cold| LogicalValue { node, cold: Some(cold), legacy_seal: None };
    let ids = IdentityMap {
        skeleton,
        rows: BTreeMap::from([
            (ExportId::Generation(0), value(root, 2)),
            (ExportId::Generation(1), value(leaf, 1)),
            (ExportId::Trial(3), value(donor, 3)),
            (ExportId::Generation(2), value(leaf, 4)),
        ]),
    };
    ids.validate(&graph)?;
    let arg = EventKey { owner_cold: 2, place_seq: 0, flatten_copy: None };
    let copy = EventKey { place_seq: 1, flatten_copy: Some(0), ..arg };
    let routes = RouteTable {
        skeleton,
        virtual_flattens: Vec::new(),
        events: BTreeMap::from([
            (arg, route(leaf, 1, Some(7), None, 0..1)),
            (copy, route(donor, 3, None, Some(0), 1..2)),
        ]),
    };
    routes.validate(&graph)?;
    let sources = Sources {
        skeleton,
        tables: &SourceTables::new((0..3).map(pos), [])?,
        resident: &ResidentProvenance::default(),
        statements: &[],
        files: &["a.lyk"],
        identities: Some(&ids),
        routes: Some(&routes),
    };
    let budget = Budget::new(Usage { limit: 10_000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let mut parent = DefaultBuilder::default();
    parent.push(PlaceEvent { origin: origin(0, 0), kind: OriginKind::Place, elements: 1 })?;
    parent.push(PlaceEvent {
        origin: origin(1, 1),
        kind: OriginKind::Flatten { child: donor, first: 0 },
        elements: 1,
    })?;
    let mut original = DefaultBuilder::default();
    original.push(PlaceEvent { origin: origin(2, 0), kind: OriginKind::Place, elements: 1 })?;
    let defaults = [
        DefaultBuilder::default().finish(Vec::new())?,
        parent.finish(Vec::new())?,
        original.finish(Vec::new())?,
    ];
    let store = Evidence { defaults: &defaults, full: None, address: skeleton };
    let q = s.query(ticket, Snapshot { skeleton, ..snapshot(&graph, &store) })?;
    let owner = Occurrence { node: root, cold: Some(2) };
    let arg = Step {
        owner: root,
        element: 0,
        child: leaf,
        place_seq: Some(0),
        array: None,
        flatten_copy: None,
    };
    assert_eq!(
        q.resolve(&sources, owner, &[arg], |b| {
            assert_eq!(b.slot, Some(7));
            Ok(())
        })?
        .cold,
        Some(1)
    );
    let step = Step { element: 1, place_seq: Some(1), flatten_copy: Some(0), ..arg };
    let mut n = 0;
    let target = q.resolve(&sources, owner, &[step], |b| {
        assert_eq!(b.export, [ExportId::Trial(3), ExportId::Generation(2)][n]);
        n += 1;
        Ok(())
    })?;
    assert_eq!((n, target.cold), (2, Some(4)));
    let mut depth = 0;
    q.trace(&sources, owner, 1, |trace| {
        assert_eq!(trace.export, [ExportId::Generation(0), ExportId::Trial(3)][depth]);
        assert_eq!(trace.flatten_copy, [Some(0), None][depth]);
        depth += 1;
        Ok(())
    })?;
    assert_eq!(depth, 2);
    for offset in 0..2 {
        let mut matches = 0;
        let page = q.search(
            &sources,
            Search {
                file: "a.lyk",
                span: Span::Lines(3..4),
                offset,
                limit: 1,
                resident_only: false,
                work: 100,
            },
            |hit| {
                let Match::Elements(node, range) = hit else { panic!() };
                assert_eq!((node, range), if offset == 0 { (root, 1..2) } else { (donor, 0..1) });
                matches += 1;
                Ok(())
            },
        )?;
        assert_eq!(matches, 1);
        assert_eq!(page.next, (offset == 0).then_some(1));
    }
    assert!(
        q.resolve(&sources, owner, &[Step { flatten_copy: None, ..step }], |_| Ok(())).is_err()
    );
    Ok(())
}

#[test]
fn negative_candidates_are_metered_even_when_filtered() -> Result<()> {
    let mut resident = ResidentProvenance::default();
    let empty = resident.intern([])?;
    let mut b = GraphBuilder::new(0);
    b.set_entry_statements(empty);
    b.add_node(NodeDraft {
        statements: Some(empty),
        counts: [2048, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let graph = b.finish()?.0;
    let mut defaults = DefaultBuilder::default();
    defaults.push(PlaceEvent { origin: origin(0, 0), kind: OriginKind::Place, elements: 2048 })?;
    // One long cut keeps every expired short cut in the candidate range.
    let mut cuts = Vec::new();
    cuts.try_reserve_exact(2048).unwrap();
    cuts.push(NegativeCut { elements: 0..2048, source: origin(0, 1) });
    for i in 1..2048 {
        cuts.push(NegativeCut { elements: i..i + 1, source: origin(0, i + 1) });
    }
    let defaults = defaults.finish(cuts)?;
    let store = Evidence { defaults: &[defaults], full: None, address: Hash::of(b"cuts") };
    let snap = snapshot(&graph, &store);
    let sources = Sources {
        skeleton: snap.skeleton,
        tables: &SourceTables::new([pos(0)], [])?,
        files: &["a.lyk"],
        resident: &resident,
        statements: &[],
        identities: None,
        routes: None,
    };
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snap)?;
    let search = |work| {
        q.search(
            &sources,
            Search {
                file: "a.lyk",
                span: Span::Lines(2..3),
                offset: 0,
                limit: 1,
                resident_only: false,
                work,
            },
            |_| Ok(()),
        )
    };
    assert!(matches!(search(2047), Err(Error::Reduce)));
    assert_eq!(search(2048 + 32)?.status, Status::Unexecuted);
    Ok(())
}
