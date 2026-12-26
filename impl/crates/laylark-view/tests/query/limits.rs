use super::*;
use laylark_record::prov::{ResidentProvenance, SourcePosition, SourceTables};

#[test]
fn missing_execution_or_coordinates_are_not_negative_evidence() -> Result<()> {
    let mut resident = ResidentProvenance::default();
    let set = resident.intern([(0, 7)])?;
    let tables =
        SourceTables::new([SourcePosition { file: 0, line: 3, column: 1, byte: None }], [])?;
    let store = Data { segments: &[], page: None, rows: None };
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let empty = resident.intern([])?;
    for (entry, statements) in [
        (Some(empty), None),
        (Some(empty), Some(set)),
        (None, Some(empty)),
        (Some(set), Some(empty)),
    ] {
        let mut b = GraphBuilder::new(1);
        if let Some(id) = entry {
            b.set_entry_statements(id);
        }
        let child = b.add_node(NodeDraft { statements, ..Default::default() })?;
        b.call(ENTRY, child, None, false, 1)?;
        let graph = b.finish()?.0;
        let snapshot = snapshot(&graph, &store);
        let sources = Sources {
            skeleton: snapshot.skeleton,
            tables: &tables,
            files: &["a.lyk"],
            resident: &resident,
            statements: &[Statement { number: 7, position: 0 }],
            identities: None,
            routes: None,
        };
        let q = s.query(ticket, snapshot)?;
        for resident_only in [true, false] {
            let status = |span| {
                q.search(
                    &sources,
                    Search { file: "a.lyk", span, offset: 0, limit: 1, resident_only, work: 100 },
                    |_| Ok(()),
                )
                .map(|r| r.status)
            };
            assert_eq!(status(Span::Bytes(12..34))?, Status::Unavailable);
            if statements.is_none() || entry.is_none() {
                assert_eq!(status(Span::Lines(3..4))?, Status::Unavailable);
            } else {
                assert_eq!(status(Span::Lines(4..5))?, Status::Unexecuted);
                assert_eq!(
                    status(Span::Lines(3..4))?,
                    if resident_only { Status::Hit } else { Status::EmptyEmitted }
                );
            }
        }
    }
    Ok(())
}

#[test]
fn work_bounds_resident_and_statement_scans() -> Result<()> {
    let mut resident = ResidentProvenance::default();
    let empty = resident.intern([])?;
    let set = resident.intern([(0, 7)])?;
    let tables =
        SourceTables::new([SourcePosition { file: 0, line: 3, column: 1, byte: Some(8) }], [])?;
    let store = Data { segments: &[], page: None, rows: None };
    let mut b = GraphBuilder::new(1);
    b.set_entry_statements(empty);
    for i in 0..4096 {
        b.add_node(NodeDraft {
            statements: Some(if i == 4095 { set } else { empty }),
            ..Default::default()
        })?;
    }
    let graph = b.finish()?.0;
    let snapshot = snapshot(&graph, &store);
    let sources = Sources {
        skeleton: snapshot.skeleton,
        tables: &tables,
        files: &["a.lyk"],
        resident: &resident,
        statements: &[Statement { number: 7, position: 0 }],
        identities: None,
        routes: None,
    };
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot)?;
    let search = |work| Search {
        file: "a.lyk",
        span: Span::Lines(3..4),
        offset: 0,
        limit: 1,
        resident_only: true,
        work,
    };
    for work in [0, 1, 4096] {
        assert!(matches!(
            q.search(&sources, search(work), |_| panic!("unfunded result")),
            Err(Error::Reduce)
        ));
    }
    assert_eq!(q.search(&sources, search(10_000), |_| Ok(()))?.status, Status::Hit);
    Ok(())
}

#[test]
fn missing_companions_still_cost_work() -> Result<()> {
    let mut b = GraphBuilder::new(0);
    let child = b.add_node(NodeDraft::default())?;
    let root = b.add_node(NodeDraft { counts: [0, 0, 0, 0, 0, 1024, 0], ..Default::default() })?;
    b.call(root, child, None, false, 1)?;
    for page in 0..1024 {
        b.place(
            root,
            Placement {
                child,
                elements: PlacementElements::Reference { page, element: u64::from(page) },
                origin: PlacementOrigin::Call(0),
                position: None,
                place_seq: Some(u64::from(page)),
                extent: Extent::Unknown,
                transform: PlacementTransform::Gds {
                    origin: [0, 0],
                    transform: Default::default(),
                    array: None,
                },
            },
        )?;
    }
    let graph = b.finish()?.0;
    assert_eq!(graph.reference_pages(root).unwrap().len(), 1024);
    let store = Data { segments: &[], page: None, rows: None };
    let budget = Budget::new(Usage { limit: 100000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let request = pick(root, [0, 0]);
    for work in [0, 12, 1000] {
        assert!(matches!(q.pick(Pick { work, ..request }), Err(Error::Reduce)));
    }
    assert_eq!(q.pick(request)?.stage, Stage::Coarse);
    let layers: [Layer; 1024] = std::array::from_fn(|i| Layer(u16::try_from(i).unwrap(), 0));
    assert!(matches!(q.pick(Pick { work: 2049, layers: &layers, ..request }), Err(Error::Reduce)));
    Ok(())
}

#[test]
fn exact_area_shares_the_remaining_work() -> Result<()> {
    let mut points = Vec::new();
    points.try_reserve_exact(8191).unwrap();
    for x in 0..8188 {
        points.push([x, 0]);
    }
    points.extend([[8187, 1], [0, 1], [0, 0]]);
    let (segment, bytes) = seal(&[E::Boundary { layer: LAYER, points: &points }]);
    let mut b = GraphBuilder::new(0);
    let root = b.add_node(NodeDraft {
        segment: Some(segment.hash()),
        counts: [1, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let graph = b.finish()?.0;
    let budget = Budget::new(Usage { limit: 64_000_000, ..Default::default() }, None)?;
    let pin = budget.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap())?;
    let store =
        Data { segments: &[&segment], page: Some(InputBytes::pinned(&pin, &bytes)?), rows: None };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    for work in [2, 20000] {
        assert!(matches!(q.exact_with_work(root, 0, work, |e| e.boundary()), Err(Error::Reduce)));
    }
    assert_eq!(q.exact(root, 0, |e| e.boundary())?.area.to_i64(), Some(8187));
    Ok(())
}

#[test]
fn raw_property_tail_is_metered_before_a_text_hit() -> Result<()> {
    let mut raw = Vec::new();
    raw.try_reserve_exact(1300).unwrap();
    raw.extend_from_slice(&[
        0, 4, 12, 0, 0, 6, 13, 2, 0, 1, 0, 6, 22, 2, 0, 2, 0, 12, 16, 3, 0, 0, 0, 5, 0, 0, 0, 9, 0,
        6, 25, 6, 65, 0,
    ]);
    for i in 1..=100 {
        raw.extend_from_slice(&[0, 6, 43, 2, 0, i, 0, 6, 44, 6, 65, 0]);
    }
    raw.extend_from_slice(&[0, 4, 17, 0]);
    let mut bytes = Vec::new();
    let mut builder = SegmentBuilder::new(|_, page: &[u8]| {
        bytes.try_reserve_exact(page.len()).unwrap();
        bytes.extend_from_slice(page);
        Ok(())
    });
    builder.push_gds_element(&raw)?;
    let segment = builder.finish()?;
    let mut b = GraphBuilder::new(0);
    let root = b.add_node(NodeDraft {
        segment: Some(segment.hash()),
        counts: [0, 0, 1, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let graph = b.finish()?.0;
    let budget = Budget::new(Usage { limit: 100000, ..Default::default() }, None)?;
    let pin = budget.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap())?;
    let store =
        Data { segments: &[&segment], page: Some(InputBytes::pinned(&pin, &bytes)?), rows: None };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    let request = pick(root, [5, 9]);
    for work in [2, 100, 206] {
        assert!(matches!(q.pick(Pick { work, ..request }), Err(Error::Reduce)));
    }
    assert_eq!(q.pick(request)?.hits()[0].kind, Kind::Text);
    assert!(matches!(
        q.exact_with_work::<()>(root, 0, 206, |_| panic!("unmetered raw records")),
        Err(Error::Reduce)
    ));
    q.exact_with_work(root, 0, 208, |e| {
        assert_eq!(e.raw.unwrap().text, Some(b"A".as_slice()));
        Ok(())
    })?;
    Ok(())
}

#[test]
fn undefined_area_is_not_the_signed_sum() -> Result<()> {
    let (segment, bytes) = seal(&[
        E::Boundary { layer: LAYER, points: &[[0, 0], [10, 10], [0, 10], [10, 0], [0, 0]] },
        E::Boundary {
            layer: LAYER,
            points: &[
                [0, 0],
                [10, 0],
                [10, 10],
                [0, 10],
                [0, 0],
                [10, 0],
                [10, 10],
                [0, 10],
                [0, 0],
            ],
        },
        E::Boundary { layer: LAYER, points: &[[0, 0], [5, 0], [10, 0], [0, 0]] },
    ]);
    let mut b = GraphBuilder::new(0);
    let root = b.add_node(NodeDraft {
        segment: Some(segment.hash()),
        counts: [3, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    })?;
    let graph = b.finish()?.0;
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None)?;
    let pin = budget.reserve(Class::Pinned, u64::try_from(bytes.len()).unwrap())?;
    let store =
        Data { segments: &[&segment], page: Some(InputBytes::pinned(&pin, &bytes)?), rows: None };
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let q = s.query(ticket, snapshot(&graph, &store))?;
    for ordinal in [0, 1] {
        q.exact(root, ordinal, |element| {
            assert!(matches!(element.boundary(), Err(Error::Unavailable(_))));
            assert!(matches!(element.data, laylark_record::ElementData::Polygon(_)));
            let dims = element.dimensions()?;
            assert_eq!(dims.width.to_i64(), Some(10));
            assert_eq!(dims.height.to_i64(), Some(10));
            Ok(())
        })?;
    }
    assert_eq!(q.exact(root, 2, |e| Ok(e.boundary()?.area))?.to_exact().text, "0");
    Ok(())
}
