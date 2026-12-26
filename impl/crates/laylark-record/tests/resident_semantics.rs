//! The language frame is exact, independent of culling and available without annotations.
use laylark_num::Num;
use laylark_record::{
    Bounds, RecordError, Transform,
    graph::{
        ArrayReference, Declaration, ENTRY, Extent, ExternalStructure, Graph, GraphBuilder,
        LanguageBounds, NodeDraft, NodeSemantics, Placement, PlacementElements, PlacementOrigin,
        PlacementTransform,
    },
};
use laylark_testkit::record_equal;

fn semantic() -> NodeSemantics {
    let one_third = Num::ratio(1, 3).unwrap();
    NodeSemantics {
        language_bounds: LanguageBounds::Known([[0.into(), 0.into()], [1.into(), 2.into()]]),
        declarations: vec![
            Declaration { position: 7, bounds: [[0.into(), 0.into()], [8.into(), 9.into()]] },
            Declaration { position: 9, bounds: [[one_third, 0.into()], [1.into(), 2.into()]] },
        ],
        check_flatten: true,
        own_assertions: 2,
    }
}

#[test]
fn exact_frames_and_checked_array_counts_survive_reload() -> std::io::Result<()> {
    for threshold in [0, 1] {
        let mut builder = GraphBuilder::new(threshold);
        let actual = Extent::Known(Bounds { min: [-1, 0], max: [5, 3] });
        let leaf = builder
            .add_node(NodeDraft {
                semantics: semantic(),
                local_extent: actual,
                ..NodeDraft::default()
            })
            .unwrap();
        let parent = builder
            .add_node(NodeDraft {
                semantics: NodeSemantics { own_assertions: 4, ..NodeSemantics::default() },
                ..NodeDraft::default()
            })
            .unwrap();
        builder.call(ENTRY, parent, None, false, 2).unwrap();
        builder.call(parent, leaf, None, false, 3).unwrap();
        builder.commit_root_call(0).unwrap();
        builder.commit_root_call(1).unwrap();
        builder
            .place(
                parent,
                Placement {
                    child: leaf,
                    elements: PlacementElements::Reference { element: 0, page: 0 },
                    origin: PlacementOrigin::Call(1),
                    position: None,
                    place_seq: Some(0),
                    transform: PlacementTransform::Gds {
                        origin: [0, 0],
                        transform: Transform::default(),
                        array: Some(ArrayReference {
                            points: [[0, 0], [15, 0], [0, 8]],
                            columns: 3,
                            rows: 2,
                        }),
                    },
                    extent: Extent::Unknown,
                },
            )
            .unwrap();
        let bytes = builder.finish().unwrap().0.encode_skeleton().unwrap();
        assert!(bytes.starts_with(b"LLSK\x03"));
        let graph = Graph::decode_skeleton(&bytes, 4096).unwrap();
        let value = graph.node(leaf).unwrap();
        assert_eq!(value.extent, actual);
        assert_eq!(value.semantics, Some(&semantic()));
        assert_eq!(value.semantics.unwrap().declared_bbox().unwrap()[1][0], Num::from(1));
        assert_eq!(graph.node(parent).unwrap().subtree_assertions, Some(16));
        assert_eq!(graph.node(ENTRY).unwrap().subtree_assertions, Some(32));
        assert_eq!(graph.encode_skeleton().unwrap(), bytes);
        if threshold == 0 {
            assert_eq!(graph.reference_pages(parent).unwrap()[0].assertions, Some(12));
            record_equal!("graph/semantic-columns", &bytes)?;
        }
    }
    Ok(())
}

#[test]
fn metadata_and_count_failures_are_explicit() {
    let mut invalid = semantic();
    invalid.language_bounds = LanguageBounds::Empty;
    let mut builder = GraphBuilder::default();
    assert!(matches!(
        builder.add_node(NodeDraft { semantics: invalid, ..NodeDraft::default() }),
        Err(RecordError::Format(_))
    ));
    assert!(matches!(
        builder.add_node(NodeDraft {
            external: Some(ExternalStructure {
                md5: [0; 16],
                original_name: vec![],
                strclass: None
            }),
            semantics: semantic(),
            ..NodeDraft::default()
        }),
        Err(RecordError::Format(_))
    ));
    let leaf = builder
        .add_node(NodeDraft {
            semantics: NodeSemantics { own_assertions: u64::MAX, ..NodeSemantics::default() },
            ..NodeDraft::default()
        })
        .unwrap();
    builder.call(ENTRY, leaf, None, false, 2).unwrap();
    builder.commit_root_call(0).unwrap();
    builder.commit_root_call(1).unwrap();
    assert!(matches!(builder.finish(), Err(RecordError::Limit)));
}

#[test]
fn legacy_skeleton_preserves_unknown_metadata() {
    // One synthetic entry, no cells, edges, layers or roots. v2 includes no semantic column.
    let mut bytes = b"LLSK\x02\x01".to_vec();
    bytes.extend([0; 19]);
    bytes.extend([1, 0]); // one logical generation, zero flattened elements
    bytes.extend([0; 13]); // extent, mask, states, four tables, four edge lists, roots
    let graph = Graph::decode_skeleton(&bytes, 1024).unwrap();
    let root = graph.node(ENTRY).unwrap();
    assert_eq!(root.semantics, None);
    assert_eq!(root.subtree_assertions, None);
    assert_eq!(graph.encode_skeleton().unwrap(), bytes);
    bytes[4] = 3;
    assert!(matches!(Graph::decode_skeleton(&bytes, 1024), Err(RecordError::Format(_))));
}
