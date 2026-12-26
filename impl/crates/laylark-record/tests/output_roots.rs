//! Output identity follows logical entry calls (5.5.1, 5.6.3), including cache hits.
use laylark_record::{
    Hash, RecordError, Result, Transform,
    graph::{
        ENTRY, Extent, ExternalStructure, Graph, GraphBuilder, NodeDraft, NodeId, Placement,
        PlacementElements, PlacementOrigin, PlacementTransform,
    },
};
use laylark_testkit::record_equal;

fn shared() -> Result<(GraphBuilder, NodeId)> {
    let mut builder = GraphBuilder::default();
    let draft = || NodeDraft {
        cache_key: Some(Hash::of(b"shared")),
        counts: [1, 0, 0, 0, 0, 0, 0],
        ..NodeDraft::default()
    };
    let node = builder.add_node(draft())?;
    assert_eq!(builder.add_node(draft())?, node);
    builder.call(ENTRY, node, None, false, 2)?;
    Ok((builder, node))
}

fn submitted(order: &[u64]) -> Result<Graph> {
    let (mut builder, _) = shared()?;
    for &ordinal in order {
        builder.commit_root_call(ordinal)?;
    }
    Ok(builder.finish()?.0)
}

#[test]
fn cache_hits_remain_distinct_outputs() -> std::io::Result<()> {
    let first = submitted(&[0]).unwrap();
    let second = submitted(&[1]).unwrap();
    assert_eq!(first.roots(), second.roots());
    assert_eq!(first.root_generation(0), Some(1));
    assert_eq!(second.root_generation(0), Some(2));
    assert_ne!(first.encode_skeleton().unwrap(), second.encode_skeleton().unwrap());
    let both = submitted(&[1, 0]).unwrap();
    assert_eq!(both.roots(), [1, 1]);
    assert_eq!(both.root_calls(), [Some(1), Some(0)]);
    assert_eq!(both.root_generation(0), Some(2));
    assert_eq!(both.root_generation(1), Some(1));
    assert_eq!(both.root_generation(2), None);
    assert_eq!(both.node(ENTRY).unwrap().flattened, 2);
    let bytes = both.encode_skeleton().unwrap();
    assert!(bytes.starts_with(b"LLSK\x03"));
    assert!(bytes.ends_with(&[2, 1, 2, 1, 1]));
    assert_ne!(bytes, submitted(&[0, 1]).unwrap().encode_skeleton().unwrap());
    record_equal!("graph/ordered-roots", &bytes)
}

#[test]
fn entry_placement_only_accounts_for_its_own_occurrence() -> Result<()> {
    let (mut builder, node) = shared()?;
    builder.commit_root_call(0)?;
    builder.commit_root_call(1)?;
    builder.place(
        ENTRY,
        Placement {
            child: node,
            elements: PlacementElements::Reference { element: 0, page: 0 },
            transform: PlacementTransform::Gds {
                origin: [0, 0],
                transform: Transform::default(),
                array: None,
            },
            origin: PlacementOrigin::Call(0),
            position: None,
            place_seq: None,
            extent: Extent::Empty,
        },
    )?;
    let graph = builder.finish()?.0;
    assert_eq!(graph.node(ENTRY).unwrap().flattened, 2);
    Ok(())
}

#[test]
fn duplicate_missing_and_ambiguous_calls_are_invalid() {
    assert!(matches!(submitted(&[1, 1]), Err(RecordError::Format(_))));
    assert!(matches!(submitted(&[2]), Err(RecordError::Format(_))));
    let (mut builder, node) = shared().unwrap();
    builder.commit_root(node).unwrap();
    assert!(matches!(builder.finish(), Err(RecordError::Format(_))));
}

#[test]
fn direct_external_and_unique_generated_outputs() -> Result<()> {
    let mut builder = GraphBuilder::default();
    let direct = builder.add_node(NodeDraft {
        external: Some(ExternalStructure {
            md5: [0; 16],
            original_name: b"IP".to_vec(),
            strclass: None,
        }),
        ..NodeDraft::default()
    })?;
    let generated = builder.add_node(NodeDraft::default())?;
    builder.commit_root(direct)?;
    builder.commit_root(generated)?;
    builder.call(ENTRY, generated, None, false, 1)?;
    let graph = builder.finish()?.0;
    assert_eq!(graph.roots(), [direct, generated]);
    assert_eq!(graph.root_calls(), [None, Some(0)]);
    assert_eq!(graph.root_generation(0), None);
    assert_eq!(graph.root_generation(1), Some(1));
    assert!(graph.encode_skeleton()?.ends_with(&[2, 1, 0, 2, 1]));
    Ok(())
}
