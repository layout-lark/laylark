//! Logical events that cannot be reconstructed from GDS ordinals alone (I-06 §§3–4).
use laylark_num::Num;
use laylark_record::{
    Bounds, Result,
    graph::{ENTRY, Extent, Graph, GraphBuilder, NodeDraft, NodeId},
    prov::{DefaultBuilder, Origin, OriginKind, PlaceEvent, follow_flatten},
};

#[test]
fn declared_extent_does_not_bound_the_rail() -> Result<()> {
    let grid = Num::from(1);
    let left = Num::ratio(-1, 3).unwrap();
    let right = Num::ratio(5, 3).unwrap();
    let declared = [left.floor_to(&grid).unwrap(), right.ceil_to(&grid).unwrap()];
    assert_eq!(declared, [Num::from(-1), Num::from(2)]);
    let mut builder = GraphBuilder::default();
    let cell = builder.add_node(NodeDraft {
        local_extent: Extent::Known(Bounds { min: [0, 0], max: [4, 1] }),
        ..NodeDraft::default()
    })?;
    builder.commit_root(cell)?;
    let (graph, _) = builder.finish()?;
    let Extent::Known(actual) = graph.node(ENTRY).unwrap().extent else {
        panic!("root lost its physical extent");
    };
    assert!(declared[1] < Num::from(3));
    assert!(actual.min[0] <= 3 && 3 <= actual.max[0]);
    Ok(())
}

#[test]
fn empty_events_and_copy_zero_survive_in_the_logical_table() -> Result<()> {
    // (place_seq, signed layer, flatten_copy, final physical interval)
    let events = [
        (0, Some((-1, 0)), None, 0..0),
        (1, None, None, 0..0),    // empty flatten
        (2, None, Some(0), 0..0), // first copy removed
        (2, None, Some(1), 0..2), // second copy split
        (3, Some((1, 0)), None, 2..3),
    ];
    let mut physical = DefaultBuilder::default();
    // Both fragments of copy 1 originate at donor ordinal 7. A single
    // two-element linear run would incorrectly advance to donor ordinal 8.
    let donor_ordinals = [5, 7];
    for (seq, _, copy, interval) in &events {
        for _ in interval.clone() {
            physical.push(PlaceEvent {
                origin: Origin { position: None, stack: 0, place_seq: Some(*seq) },
                kind: match copy {
                    Some(index) => OriginKind::Flatten { child: 1, first: donor_ordinals[*index] },
                    None => OriginKind::Place,
                },
                elements: 1,
            })?;
        }
    }
    let runs = physical.finish(vec![])?;
    assert_eq!(runs.origins(0).unwrap().origin.place_seq, Some(2));
    assert_eq!(runs.origins(1).unwrap().origin.place_seq, Some(2));
    assert_eq!(runs.origins(2).unwrap().origin.place_seq, Some(3));
    assert!(runs.origins(3).is_none());
    let mut donor = DefaultBuilder::default();
    for seq in 0..9 {
        donor.push(PlaceEvent {
            origin: Origin { position: None, stack: 0, place_seq: Some(seq) },
            kind: OriginKind::Place,
            elements: 1,
        })?;
    }
    let donor = donor.finish(vec![])?;
    for fragment in 0..2 {
        let trace = follow_flatten(2, fragment, |node| match node {
            2 => Some(&runs),
            1 => Some(&donor),
            _ => None,
        })?;
        assert_eq!(trace.steps[1].1.origin.place_seq, Some(7));
    }
    let empty: Vec<_> = events.iter().filter(|e| e.3.is_empty()).map(|e| (e.0, e.2)).collect();
    assert_eq!(empty, [(0, None), (1, None), (2, Some(0))]);
    assert_eq!(events[0].1, Some((-1, 0)));
    Ok(())
}

enum Event {
    Warning(&'static str, u32),
    Call(u64),
}

fn replay(
    graph: &Graph,
    streams: &[(NodeId, &[Event])],
    node: NodeId,
    cold: u64,
    out: &mut Vec<(u64, &'static str, u32)>,
) {
    let (_, events) = streams.iter().find(|(owner, _)| *owner == node).unwrap();
    for event in *events {
        match *event {
            Event::Warning(code, line) => out.push((cold, code, line)),
            Event::Call(ordinal) => {
                let (child, index) = graph.child_generation(node, cold, ordinal).unwrap();
                replay(graph, streams, child, index, out);
            }
        }
    }
}

#[test]
fn repeated_subtrees_rebase_nested_warnings_once_in_place() -> Result<()> {
    use Event::{Call, Warning};
    let mut builder = GraphBuilder::default();
    let parent = builder.add_node(NodeDraft::default())?;
    let child = builder.add_node(NodeDraft::default())?;
    builder.call(ENTRY, parent, None, false, 2)?;
    builder.call(parent, child, None, false, 1)?;
    builder.commit_root_call(1)?; // first subtree is trial-only
    let (graph, _) = builder.finish()?;
    let bbox = "warning:bbox-redefined";
    let cast = "warning:int-from-num";
    let mut warnings = Vec::new();
    replay(
        &graph,
        &[
            (ENTRY, &[Call(0), Call(1)]),
            (parent, &[Warning(bbox, 8), Call(0), Warning(bbox, 10)]),
            (child, &[Warning(cast, 3)]),
        ],
        ENTRY,
        0,
        &mut warnings,
    );
    assert_eq!(
        warnings,
        [(1, bbox, 8), (2, cast, 3), (1, bbox, 10), (3, bbox, 8), (4, cast, 3), (3, bbox, 10)]
    );
    Ok(())
}
