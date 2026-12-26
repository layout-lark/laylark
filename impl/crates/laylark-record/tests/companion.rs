//! Exercise the static reader with a real segment and a shared, offset kind-8 block.
use laylark_record::{
    CompactElement, Hash, RecordError, Result, SegmentBuilder, Transform,
    graph::{
        ArrayReference, ENTRY, Extent, GraphBuilder, NodeDraft, Placement, PlacementElements,
        PlacementOrigin, PlacementTransform,
    },
    sidecar::{
        self, Block, BlockKind, CompanionIndex, CompanionLocation, Header, PackedBlob, Sidecar,
    },
};
use laylark_testkit::record_equal;
use std::collections::BTreeMap;

fn container(skeleton: &[u8], index: &CompanionIndex, rows: &[u8]) -> Result<Vec<u8>> {
    let directory = index.encode()?;
    let mut bytes = Vec::new();
    sidecar::write(
        &Header::default(),
        &[
            Block::new(BlockKind::Skeleton, false, &skeleton),
            Block::new(BlockKind::CompanionIndex, true, &directory.as_slice()),
            Block::new(BlockKind::PlacementCompanion, true, &rows),
        ],
        &mut bytes,
    )?;
    Ok(bytes)
}

#[test]
fn static_companion_round_trip() -> std::io::Result<()> {
    let mut segment = SegmentBuilder::new(|_, _| Ok(()));
    let points = [[0, 0], [11, 0], [0, 5]];
    let transform = Transform::default();
    segment
        .push_compact(CompactElement::ARef {
            name: b"leaf",
            points,
            columns: 3,
            rows: 2,
            transform,
        })
        .unwrap();
    let segment = segment.finish().unwrap();
    let mut builder = GraphBuilder::new(0);
    let leaf = builder.add_node(NodeDraft::default()).unwrap();
    let parent = builder
        .add_node(NodeDraft {
            segment: Some(segment.hash()),
            counts: [0, 0, 0, 0, 0, 0, 1],
            ..NodeDraft::default()
        })
        .unwrap();
    builder.call(ENTRY, parent, None, false, 1).unwrap();
    builder.call(parent, leaf, None, false, 2).unwrap();
    builder.commit_root_call(0).unwrap();
    let reference = Placement {
        child: leaf,
        elements: PlacementElements::Reference { element: 0, page: 0 },
        transform: PlacementTransform::Gds {
            origin: points[0],
            transform,
            array: Some(ArrayReference { points, columns: 3, rows: 2 }),
        },
        origin: PlacementOrigin::Call(1),
        position: Some(3),
        place_seq: Some(5),
        extent: Extent::Unknown,
    };
    builder.place(parent, reference.clone()).unwrap();
    let (graph, payloads) = builder.finish().unwrap();
    let skeleton = graph.encode_skeleton().unwrap();
    let rows = payloads.encode_placement_page(parent, 0).unwrap().unwrap();
    let location = CompanionLocation {
        segment: segment.hash(),
        digest: Hash::of(&rows),
        range: PackedBlob { block: 2, offset: 1, length: u64::try_from(rows.len()).unwrap() },
    };
    let mut index = CompanionIndex {
        skeleton: Hash::of(&skeleton),
        pages: BTreeMap::from([((parent, 0), location)]),
    };
    let mut payload = vec![0];
    payload.extend(&rows);
    let bytes = container(&skeleton, &index, &payload).unwrap();
    let source = bytes.as_slice();
    let reader = Sidecar::open(&source, 4096).unwrap();
    assert!(matches!(reader.load_graph(1), Err(RecordError::Limit)));
    let stored = reader.load_graph(4096).unwrap();
    assert!(stored.placements(leaf, 0, &segment, 4096).unwrap().is_none());
    assert!(matches!(stored.placements(parent, 0, &segment, 1), Err(RecordError::Limit)));
    let actual = stored.placements(parent, 0, &segment, 4096).unwrap().unwrap();
    assert_eq!(actual, [reference]);
    assert_eq!(stored.graph().placement_generation(parent, 1, &actual[0]), Some(3));
    for end in 0..rows.len() {
        assert!(graph.decode_placement_page(parent, 0, &segment, &rows[..end]).is_err());
    }
    let mut wrong = rows.clone();
    wrong[3] = 1; // ordinal outside physical page
    assert!(graph.decode_placement_page(parent, 0, &segment, &wrong).is_err());
    payload[1] ^= 1;
    let corrupt = container(&skeleton, &index, &payload).unwrap();
    let bad = corrupt.as_slice();
    let reader = Sidecar::open(&bad, 4096).unwrap();
    assert!(matches!(
        reader.load_graph(4096).unwrap().placements(parent, 0, &segment, 4096),
        Err(RecordError::HashMismatch { .. })
    ));
    index.pages.get_mut(&(parent, 0)).unwrap().range.block = 0;
    let wrong_kind = container(&skeleton, &index, &payload).unwrap();
    assert!(Sidecar::open(&wrong_kind.as_slice(), 4096).unwrap().load_graph(4096).is_err());
    index.skeleton = Hash::of(b"another evaluation");
    let stale = container(&skeleton, &index, &payload).unwrap();
    assert!(matches!(
        Sidecar::open(&stale.as_slice(), 4096).unwrap().load_graph(4096),
        Err(RecordError::HashMismatch { .. })
    ));
    record_equal!("sidecar/companion.bin", &bytes)
}

#[test]
fn header_has_a_distinct_language_and_container_version() {
    let json = Header::default().encode().unwrap();
    assert!(json.contains(r#""schema":"laylark-record/1""#));
    assert!(json.contains(r#""schema_version":"0.1""#));
    for other in ["1.0-draft", "0.2"] {
        assert!(Header::decode(&json.replace("0.1", other)).is_err());
    }
}

#[test]
fn reject_duplicate_source_singletons_on_both_paths() -> Result<()> {
    let payload = b"".as_slice();
    for kind in [BlockKind::SourceTables, BlockKind::ResidentProvenance] {
        let mut blocks = [
            Block::new(BlockKind::Skeleton, false, &payload),
            Block::new(kind, true, &payload),
            Block::new(kind, false, &payload),
        ];
        assert!(matches!(
            sidecar::write(&Header::default(), &blocks, &mut Vec::new()),
            Err(RecordError::Format(_))
        ));
        blocks[2] = Block::new(BlockKind::SourceText, false, &payload);
        let mut bytes = Vec::new();
        sidecar::write(&Header::default(), &blocks, &mut bytes)?;
        // All payloads are empty, so the last descriptor ends at EOF.
        let offset = bytes.len() - 24;
        bytes[offset..offset + 4].copy_from_slice(&(kind as u32).to_le_bytes());
        assert!(matches!(Sidecar::open(&bytes.as_slice(), 4096), Err(RecordError::Format(_))));
    }
    Ok(())
}
