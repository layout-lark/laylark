use super::*;
use laylark_view::session::Change;

#[test]
fn moved_and_retired_structures() -> std::io::Result<()> {
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None).unwrap();
    let store = Data { segments: &[], page: None, rows: None };
    let build = |addresses: &[u8]| {
        let mut b = GraphBuilder::new(0);
        for &x in addresses {
            b.add_node(NodeDraft { segment: Some(Hash::of(&[x])), ..Default::default() }).unwrap();
        }
        b.finish().unwrap().0
    };
    let old = build(&[0, 1, 2, 3]);
    let new = build(&[0, 2, 4]);
    let before = snapshot(&old, &store);
    let after = Snapshot { revision: 2, ..snapshot(&new, &store) };
    let mut rows = Vec::<Change>::new();
    rows.try_reserve_exact(4).unwrap();
    let mut bytes = String::new();
    bytes.try_reserve_exact(2048).unwrap();
    changes(&budget, before, after, |d| {
        writeln!(bytes, "{d}").unwrap();
        assert_eq!(d.reuse_from, (d.node == 2).then_some(3));
        assert_eq!(d.removed, d.node == 4);
        rows.push(d.change());
        Ok(())
    })
    .unwrap();
    let mut s = session(&budget);
    let event = s.invalidate(&rows, Default::default()).unwrap();
    assert_eq!(event.stamp.revision, 2);
    assert_eq!(event.changes.len(), 3);
    assert_eq!(rows[0].node, 2);
    assert!(matches!(changes(&budget, after, before, |_| Ok(())), Err(Error::Stale)));
    for line in bytes.lines() {
        laylark_record::sidecar::Json::parse(line).unwrap();
    }
    laylark_testkit::record_equal!("query/delta.jsonl", bytes.as_bytes())
}
#[test]
fn legacy_language_bounds_are_not_empty() -> Result<()> {
    let mut bytes = [0u8; 40];
    bytes[..6].copy_from_slice(b"LLSK\x02\x01");
    bytes[25] = 1;
    let graph = Graph::decode_skeleton(&bytes, 1024)?;
    let budget = Budget::new(Usage { limit: 1024, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let ticket = Ticket { stamp: s.stamp(), request: 1, group: 0 };
    s.start_query(ticket)?;
    let store = Data { segments: &[], page: None, rows: None };
    let q = s.query(ticket, snapshot(&graph, &store))?;
    assert!(matches!(q.bounds(ENTRY), Err(Error::Unavailable(_))));
    bytes[4] = 1;
    assert!(Graph::decode_skeleton(&bytes, 1024).is_err());
    Ok(())
}
