use laylark_record::{
    Bounds, CompactElement, Hash, Layer, LayerBounds, PageEntry, Segment, SegmentBuilder,
    graph::{
        ArrayReference, ENTRY, Extent, GraphBuilder, NodeDraft, NodeId, Placement,
        PlacementElements, PlacementOrigin, PlacementTransform,
    },
};
use laylark_view::{
    Result,
    budget::{Budget, Usage},
    traverse::{Inventory, Visit, page_candidate, walk},
};

const WINDOW: Bounds = Bounds { min: [0, 0], max: [5, 5] };
const FAR: Bounds = Bounds { min: [10, 10], max: [20, 20] };

struct Store<'a> {
    segment: &'a Segment,
    companion: Option<&'a [Placement]>,
}

impl Inventory for Store<'_> {
    fn segment(&self, _: NodeId, hash: Hash) -> Option<&Segment> {
        (self.segment.hash() == hash).then_some(self.segment)
    }
    fn has_page(&self, _: Hash) -> bool {
        false
    }
    fn companion(&self, _: NodeId, _: u32) -> Option<&[Placement]> {
        self.companion
    }
    fn cull_safe(&self, _: NodeId) -> bool {
        true
    }
}

#[test]
fn unknown_array_is_one_edge_and_companion_is_required() -> Result<()> {
    let budget = Budget::new(Usage { limit: 4096, ..Default::default() }, None)?;
    let mut builder = SegmentBuilder::new(|_, _| Ok(()));
    let points = [[0, 0], [1_000_000, 0], [0, 1_000_000]];
    let transform = Default::default();
    let columns = 32_767;
    let rows = 32_767;
    builder.push_compact(CompactElement::ARef {
        name: b"leaf",
        points,
        columns,
        rows,
        transform,
    })?;
    builder.push_compact(CompactElement::Text {
        layer: Layer(1, 0),
        origin: [1, 1],
        text: b"x",
    })?;
    let segment = builder.finish()?;
    let mut builder = GraphBuilder::new(0);
    let leaf = builder.add_node(NodeDraft::default())?;
    let parent = builder.add_node(NodeDraft {
        segment: Some(segment.hash()),
        counts: [0, 0, 1, 0, 0, 0, 1],
        local_extent: Extent::Known(WINDOW),
        ..Default::default()
    })?;
    builder.call(ENTRY, parent, None, false, 1)?;
    builder.call(parent, leaf, None, false, 2)?;
    builder.commit_root_call(0)?;
    builder.place(
        parent,
        Placement {
            child: leaf,
            elements: PlacementElements::Reference { element: 0, page: 0 },
            transform: PlacementTransform::Gds {
                origin: points[0],
                transform,
                array: Some(ArrayReference { points, columns, rows }),
            },
            origin: PlacementOrigin::Call(1),
            position: None,
            place_seq: Some(1),
            extent: Extent::Unknown,
        },
    )?;
    let (graph, payloads) = builder.finish()?;
    let mut source = Store { segment: &segment, companion: None };
    let events = |source: &Store<'_>, window| -> Result<[u32; 5]> {
        let mut counts = [0; 5];
        walk(&budget, &graph, source, parent, window, None, |event| {
            counts[match event {
                Visit::Node { .. } => 0,
                Visit::MissingPage { .. } => 1,
                Visit::MissingCompanion { .. } => 2,
                Visit::Reference { .. } => 3,
                Visit::MissingSegment { .. } => 4,
                Visit::Page { .. } => panic!(),
            }] += 1;
            Ok(())
        })?;
        Ok(counts)
    };
    assert_eq!(events(&source, WINDOW)?, [1, 1, 1, 0, 0]);
    let encoded = payloads.encode_placement_page(parent, 0)?.unwrap();
    let placements = graph.decode_placement_page(parent, 0, &segment, &encoded)?;
    source.companion = Some(&placements);
    assert_eq!(events(&source, WINDOW)?, [2, 1, 0, 1, 1]);
    assert_eq!(events(&source, FAR)?, [2, 0, 0, 1, 1]);
    Ok(())
}

#[test]
fn retain_unknown_and_absolute_width_pages() {
    let mut bounds = Vec::new();
    bounds.try_reserve_exact(1).unwrap();
    bounds.push(LayerBounds { layer: Layer(1, 2), bounds: FAR, has_absolute_width: false });
    let mut page = PageEntry {
        first_element: 0,
        element_count: 1,
        byte_offset: 0,
        byte_length: 1,
        hash: Hash::of(b"x"),
        layer_bounds: bounds,
        uncullable: false,
    };
    assert!(!page_candidate(&page, Some(WINDOW), None));
    assert!(page_candidate(&page, None, None));
    page.layer_bounds[0].has_absolute_width = true;
    assert!(page_candidate(&page, Some(WINDOW), None));
    assert!(!page_candidate(&page, Some(WINDOW), Some(Layer(3, 0))));
    page.uncullable = true;
    assert!(page_candidate(&page, Some(WINDOW), Some(Layer(3, 0))));
}
