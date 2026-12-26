//! I-06 resident and evictable record encoding and queries on native and wasm32.

use std::collections::BTreeSet;

use laylark_record::{
    Bounds, Hash, Layer, RecordError, Transform,
    graph::{
        Arguments, ArrayReference, CellIdentity, Dependency, DependencyKind, ENTRY, Extent, Graph,
        GraphBuilder, NodeDraft, Placement, PlacementElements, PlacementOrigin, PlacementTransform,
        ReadBack, ReadKind,
    },
    prov::{
        CompleteEntry, CompleteProvenance, DefaultBuilder, DefaultProvenance, LoopIteration,
        NegativeCut, Origin, OriginKind, PlaceEvent, RerunIdentity, ResidentProvenance,
        SourcePosition, SourceTables, follow_flatten,
    },
};
use laylark_testkit::record_equal;

#[test]
fn graph_skeleton_and_placement_pages() -> std::io::Result<()> {
    let bounds = Bounds { min: [-1, -2], max: [4, 8] };
    let mut builder = GraphBuilder::new(1);
    let cell = CellIdentity {
        scope: "example@1".into(),
        module: "leaf.lyk".into(),
        name: "leaf".into(),
        definition: Some(0),
        cell_lines: 10,
    };
    let cell_id = builder.intern_cell(cell.clone()).unwrap();
    assert_eq!(builder.intern_cell(cell).unwrap(), cell_id);
    let dep =
        Dependency { logical_path: "leaf.lyk".into(), kind: DependencyKind::Source, md5: [3; 16] };
    let deps = builder.intern_dependencies(vec![dep.clone(), dep.clone()]).unwrap();
    assert_eq!(builder.intern_dependencies(vec![dep.clone()]).unwrap(), deps);
    let key = Hash::of(b"leaf key");
    let leaf = builder
        .add_node(NodeDraft {
            cache_key: Some(key),
            cell: Some(cell_id),
            name: b"leaf".to_vec(),
            local_extent: Extent::Known(bounds),
            local_layers: (0..65).map(|layer| Layer(layer, 0)).collect(),
            counts: [2, 0, 0, 0, 0, 0, 0],
            arguments: vec![9; 257],
            work: 3,
            statements: Some(1),
            ..NodeDraft::default()
        })
        .unwrap();
    assert_eq!(
        builder.add_node(NodeDraft { cache_key: Some(key), ..NodeDraft::default() }).unwrap(),
        leaf
    );
    builder.set_dependencies(leaf, deps).unwrap();
    let parent = builder
        .add_node(NodeDraft { name: b"parent".to_vec(), work: 1, ..NodeDraft::default() })
        .unwrap();
    let trial = builder.add_node(NodeDraft::default()).unwrap();
    assert_ne!(builder.add_node(NodeDraft::default()).unwrap(), trial);
    builder.call(parent, leaf, Some(0), false, 2).unwrap();
    builder.call(parent, leaf, Some(0), false, 1).unwrap();
    builder.call(ENTRY, parent, None, false, 2).unwrap();
    builder.call(ENTRY, trial, None, true, 1).unwrap();
    builder.commit_root_call(1).unwrap();
    builder
        .read_back(
            parent,
            ReadBack { child: leaf, kind: ReadKind::Geometry(vec![Layer(0, 0), Layer(0, 0)]) },
        )
        .unwrap();
    for element in 0..2 {
        let array = (element == 0).then_some(ArrayReference {
            points: [[0, 0], [7, 0], [0, 9]],
            columns: 2,
            rows: 3,
        });
        builder
            .place(
                parent,
                Placement {
                    child: leaf,
                    elements: PlacementElements::Reference { element, page: 7 },
                    transform: PlacementTransform::Gds {
                        origin: [0, 0],
                        transform: Transform::default(),
                        array,
                    },
                    origin: PlacementOrigin::Call(element),
                    position: Some(0),
                    place_seq: Some(element),
                    extent: Extent::Known(bounds),
                },
            )
            .unwrap();
    }
    let (graph, payloads) = builder.finish().unwrap();
    assert_eq!(graph.node(ENTRY).unwrap().logical_generations, 10);
    assert_eq!(graph.root_generation(0), Some(5));
    assert_eq!(graph.child_generation(ENTRY, 0, 0), Some((parent, 1)));
    assert_eq!(graph.child_generation(ENTRY, 0, 1), Some((parent, 5)));
    assert_eq!(graph.child_generation(ENTRY, 0, 2), Some((trial, 9)));
    assert_eq!(graph.child_generation(parent, 5, 2), Some((leaf, 8)));
    assert_eq!(graph.child_generation(parent, 5, 3), None);
    assert_eq!(graph.calls(parent).unwrap().len(), 1);
    assert_eq!(graph.node(parent).unwrap().flattened, 14);
    assert_eq!(graph.node(parent).unwrap().subtree_work, 10);
    assert_eq!(graph.node(parent).unwrap().layer_words, [u64::MAX, 1]);
    assert_eq!(graph.node(parent).unwrap().extent, Extent::Known(bounds));
    assert_eq!(graph.dependencies(deps).unwrap(), [dep]);
    assert!(graph.placements(parent).unwrap().is_empty());
    assert_eq!(graph.reference_pages(parent).unwrap()[0].count, 2);
    assert_eq!(graph.reference_pages(parent).unwrap()[0].extent, Extent::Known(bounds));
    let Arguments::External { hash, bytes } = graph.node(leaf).unwrap().arguments else {
        panic!("large argument should be external");
    };
    assert_eq!(*bytes, 257);
    assert_eq!(payloads.arguments[hash], [9; 257]);
    let skeleton = graph.encode_skeleton().unwrap();
    let restored = Graph::decode_skeleton(&skeleton, 4096).unwrap();
    assert_eq!(restored.root_generation(0), Some(5));
    assert_eq!(restored.encode_skeleton().unwrap(), skeleton);
    for end in 0..skeleton.len() {
        assert!(Graph::decode_skeleton(&skeleton[..end], 4096).is_err());
    }
    assert!(matches!(Graph::decode_skeleton(&skeleton, 1), Err(RecordError::Limit)));
    let mut legacy = skeleton.clone();
    legacy[4] = 1;
    assert!(Graph::decode_skeleton(&legacy, 4096).is_err());
    record_equal!("graph/skeleton", &skeleton)?;
    record_equal!("graph/page", &payloads.encode_placement_page(parent, 7).unwrap().unwrap())
}

#[test]
fn invalid_graphs_return_errors() {
    let mut builder = GraphBuilder::default();
    let a = builder.add_node(NodeDraft::default()).unwrap();
    let b = builder.add_node(NodeDraft::default()).unwrap();
    builder.call(a, b, None, false, 1).unwrap();
    builder.call(b, a, None, false, 1).unwrap();
    assert!(matches!(builder.finish(), Err(RecordError::Format(_))));

    let mut builder = GraphBuilder::default();
    let a = builder.add_node(NodeDraft::default()).unwrap();
    builder.call(ENTRY, a, None, false, u64::MAX).unwrap();
    assert!(matches!(builder.finish(), Err(RecordError::Limit)));
}

#[test]
fn provenance_tiers() -> std::io::Result<()> {
    let a = SourcePosition { file: 0, line: 10, column: 3, byte: Some(29) };
    let b = SourcePosition { file: 0, line: 10, column: 8, byte: Some(37) };
    let c = SourcePosition { file: 1, line: 20, column: 1, byte: None };
    let tables = SourceTables::new([c, b, a, a], [vec![a, c], vec![a, c], vec![b]]).unwrap();
    let [a, b, c] = [a, b, c].map(|pos| tables.position_id(pos).unwrap());
    let ax = tables.stack_id(&[a, c]).unwrap();
    let bx = tables.stack_id(&[b]).unwrap();
    assert_eq!(tables.stack(ax).unwrap(), [a, c]);
    assert_eq!(tables.in_lines(0, 10..11).collect::<Vec<_>>(), [a, b]);
    assert_eq!(tables.in_bytes(0, 29..37).collect::<Vec<_>>(), [a]);
    assert_eq!(tables.in_bytes(1, 0..999).count(), 0);

    let mut resident = ResidentProvenance::default();
    let set = resident.intern([(0, 1), (0, 2), (1, 9), (0, 5)]).unwrap();
    assert_eq!(resident.intern([(1, 9), (0, 2), (0, 5), (0, 1), (1, 9)]).unwrap(), set);
    assert!(resident.executed(set, 0, 2));
    assert!(!resident.executed(set, 0, 3));

    let mut builder = DefaultBuilder::default();
    for round in 0..100 {
        for (pos, stack, offset, elements) in [(a, ax, 0, 2), (b, bx, 2, 1)] {
            builder
                .push(PlaceEvent {
                    origin: Origin {
                        position: Some(pos),
                        stack,
                        place_seq: Some(4 * round + offset),
                    },
                    kind: OriginKind::RenderPin { placement: Some(c) },
                    elements,
                })
                .unwrap();
        }
    }
    let cut = NegativeCut {
        elements: 2..4,
        source: Origin { position: Some(b), stack: bx, place_seq: Some(1) },
    };
    let overlap = NegativeCut {
        elements: 1..3,
        source: Origin { position: Some(a), stack: ax, place_seq: None },
    };
    let default = builder.finish(vec![cut.clone(), overlap, cut]).unwrap();
    assert_eq!(default.runs().len(), 1);
    assert_eq!(default.runs()[0].rounds, 100);
    assert_eq!(default.runs()[0].place_seq_stride, 4);
    assert_eq!(
        default.origins(299).unwrap().origin,
        Origin { position: Some(b), stack: bx, place_seq: Some(398) }
    );
    assert!(default.origins(300).is_none());
    assert_eq!(
        default.origins_in(297..300).map(|item| item.elements).collect::<Vec<_>>(),
        [297..299, 299..300]
    );
    assert_eq!(default.negative_for(2).count(), 2);
    assert_eq!(default.negative_for(4).count(), 0);
    let matches = BTreeSet::from([c]);
    assert_eq!(default.matching(&matches).map(|hit| hit.rounds).collect::<Vec<_>>(), [100, 100]);

    let identity = RerunIdentity {
        segment: Hash::of(b"segment"),
        default_provenance: default.hash().unwrap(),
    };
    assert!(matches!(
        CompleteProvenance::from_rerun(
            7,
            299..300,
            identity,
            RerunIdentity { segment: Hash::of(b"changed"), ..identity },
            Vec::new()
        ),
        Err(RecordError::RerunMismatch)
    ));
    let complete = CompleteProvenance::from_rerun(
        7,
        299..300,
        identity,
        identity,
        vec![CompleteEntry {
            place_seq: 398,
            loops: vec![LoopIteration { iteration: 99, bindings: b"i=99".to_vec() }],
            arguments: b"x=7/8".to_vec(),
            expression_trace: Some(b"x+y".to_vec()),
        }],
    )
    .unwrap();
    assert_eq!(complete.entry(398).unwrap().loops[0].iteration, 99);

    let mut flat = DefaultBuilder::default();
    flat.push(PlaceEvent {
        origin: Origin { position: Some(c), stack: 0, place_seq: Some(0) },
        kind: OriginKind::Flatten { child: 7, first: 298 },
        elements: 2,
    })
    .unwrap();
    let flat = flat.finish(Vec::new()).unwrap();
    let trace = follow_flatten(8, 1, |node| match node {
        7 => Some(&default),
        8 => Some(&flat),
        _ => None,
    })
    .unwrap();
    assert_eq!(trace.steps[1].1.origin.place_seq, Some(398));
    assert_eq!(
        follow_flatten(8, 1, |node| (node == 8).then_some(&flat)).unwrap().unavailable,
        Some(7)
    );
    let tables = SourceTables::decode(&tables.encode().unwrap()).unwrap();
    let resident = ResidentProvenance::decode(&resident.encode().unwrap()).unwrap();
    let default = DefaultProvenance::decode(&default.encode().unwrap(), 300).unwrap();
    assert_eq!(default.origins(299).unwrap().origin.place_seq, Some(398));
    assert_eq!(default.negative_for(2).count(), 2);
    assert_eq!(tables.stack(ax).unwrap(), [a, c]);
    assert!(resident.executed(set, 1, 9));
    assert!(DefaultProvenance::decode(&default.encode().unwrap(), 301).is_err());
    let encoded = complete.encode().unwrap();
    assert!(CompleteProvenance::decode(&encoded, 8, 299..300, identity).is_err());
    let complete = CompleteProvenance::decode(&encoded, 7, 299..300, identity).unwrap();
    assert_eq!(complete.encode().unwrap(), encoded);
    record_equal!("provenance/positions", &tables.encode().unwrap())?;
    record_equal!("provenance/resident", &resident.encode().unwrap())?;
    record_equal!("provenance/default", &default.encode().unwrap())?;
    record_equal!("provenance/complete", &complete.encode().unwrap())
}
