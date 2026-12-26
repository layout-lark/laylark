//! Generation graph and its resident skeleton.

mod build;
mod decode;
mod encode;
mod placement;
mod semantics;
mod summary;
mod virtual_flatten;

use std::collections::BTreeMap;

use crate::{
    Bounds, Hash, Layer, Point, Transform,
    prov::{FileId, PositionId, ResidentProvenance, StatementSetId},
    wire::{index, u32_size},
};

pub use build::GraphBuilder;
pub use semantics::{Declaration, ExactBox, LanguageBounds, NodeSemantics};
pub use virtual_flatten::{
    ElementLocation, VirtualSpan, count_skipped_before, d4_apply, d4_apply_i32, d4_apply_inv,
    d4_compose, d4_from_matrix, d4_inverse, d4_matrix, d4_transform_bounds,
    d4_transform_bounds_inv,
};

pub type NodeId = u32;
pub type CellId = u32;
pub type DependencySetId = u32;
pub const ENTRY: NodeId = 0;
pub const DEFAULT_PLACEMENT_THRESHOLD: usize = 4096;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CellIdentity {
    pub scope: String,
    pub module: String,
    pub name: String,
    pub definition: Option<PositionId>,
    pub cell_lines: u64,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DependencyKind {
    Source,
    Technology,
    Prelude,
    External,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Dependency {
    pub logical_path: String,
    pub kind: DependencyKind,
    pub md5: [u8; 16],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalStructure {
    pub md5: [u8; 16],
    pub original_name: Vec<u8>,
    pub strclass: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Evaluation {
    #[default]
    Complete,
    Partial {
        diagnostics: Hash,
    },
    ResourceAborted,
    Running,
    Pending,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Residency {
    #[default]
    Absent,
    Resident,
    Spilled,
    Discarded,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Extent {
    #[default]
    Empty,
    Known(Bounds),
    Unknown,
}

impl Extent {
    fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Empty, extent) | (extent, Self::Empty) => extent,
            (Self::Known(a), Self::Known(b)) => Self::Known(a.union(b)),
        }
    }
}

#[derive(Default)]
pub struct NodeDraft {
    pub cache_key: Option<Hash>,
    pub cell: Option<CellId>,
    pub name: Vec<u8>,
    pub external: Option<ExternalStructure>,
    pub arguments: Vec<u8>,
    pub segment: Option<Hash>,
    pub local_extent: Extent,
    pub local_layers: Vec<Layer>,
    /// Own elements in BOUNDARY, PATH, TEXT, BOX, NODE, SREF, AREF order.
    pub counts: [u64; 7],
    pub semantics: NodeSemantics,
    pub work: u64,
    pub evaluation: Evaluation,
    /// Segment, default provenance, arguments, and annotations, in that order.
    pub residency: [Residency; 4],
    pub statements: Option<StatementSetId>,
    pub annotations: Option<Hash>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Arguments {
    Inline(Vec<u8>),
    External { hash: Hash, bytes: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallRun {
    pub child: NodeId,
    pub site: Option<PositionId>,
    pub explicit_name: bool,
    pub count: u64,
    pub first_call: u64,
    pub prefix_generations: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlacementElements {
    Reference { element: u64, page: u32 },
    Flatten { first: u64, count: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArrayReference {
    pub points: [Point; 3],
    pub columns: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlacementTransform {
    Gds {
        origin: Point,
        transform: Transform,
        array: Option<ArrayReference>,
    },
    /// Canonical evaluator bytes for a flatten transform outside the native GDS representation.
    Exact(Vec<u8>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlacementOrigin {
    Call(u64),
    Argument,
    External,
    /// Reference copied into this parent by a flatten event, keyed by its place_seq.
    FlattenCopy(u64),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Placement {
    pub child: NodeId,
    pub elements: PlacementElements,
    pub transform: PlacementTransform,
    pub origin: PlacementOrigin,
    pub position: Option<PositionId>,
    pub place_seq: Option<u64>,
    /// Conservative extent of this whole reference in the parent's coordinates.
    pub extent: Extent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReadKind {
    Bounds,
    Pins,
    Anchors,
    Geometry(Vec<Layer>),
    Flatten,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadBack {
    pub child: NodeId,
    pub kind: ReadKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReferencePage {
    pub page: u32,
    pub extent: Extent,
    pub count: u64,
    /// Array-weighted child assertions contributed by this page (v3).
    pub assertions: Option<u64>,
}

impl Placement {
    fn multiplicity(&self) -> u64 {
        match self.transform {
            PlacementTransform::Gds { array: Some(array), .. } => {
                u64::from(array.columns) * u64::from(array.rows)
            }
            _ => 1,
        }
    }
}

#[derive(Default)]
struct Nodes {
    keys: Vec<Option<Hash>>,
    cells: Vec<Option<CellId>>,
    names: Vec<Vec<u8>>,
    external: Vec<Option<ExternalStructure>>,
    args: Vec<Arguments>,
    segments: Vec<Option<Hash>>,
    counts: Vec<[u64; 7]>,
    /// Absent only on legacy LLSK v2 reads.
    semantics: Vec<NodeSemantics>,
    work: Vec<u64>,
    evaluation: Vec<Evaluation>,
    residency: Vec<[Residency; 4]>,
    statements: Vec<Option<StatementSetId>>,
    annotations: Vec<Option<Hash>>,
    dependencies: Vec<Option<DependencySetId>>,
}

#[derive(Debug)]
struct Summary {
    extent: Extent,
    layers: Vec<u64>,
    flattened: u64,
    generations: u64,
    work: u64,
    assertions: u64,
}

pub struct NodeView<'a> {
    pub cache_key: Option<Hash>,
    pub cell: Option<CellId>,
    pub name: &'a [u8],
    pub external: Option<&'a ExternalStructure>,
    pub arguments: &'a Arguments,
    pub segment: Option<Hash>,
    pub counts: &'a [u64; 7],
    pub flattened: u64,
    pub logical_generations: u64,
    pub own_work: u64,
    pub subtree_work: u64,
    /// None when reading a v2 skeleton. Unknown counts must never appear as zero.
    pub semantics: Option<&'a NodeSemantics>,
    pub subtree_assertions: Option<u64>,
    pub extent: Extent,
    pub layer_words: &'a [u64],
    pub evaluation: Evaluation,
    pub residency: [Residency; 4],
    pub statements: Option<StatementSetId>,
    pub annotations: Option<Hash>,
    pub dependencies: Option<DependencySetId>,
}

/// The resident, immutable generation graph.
pub struct Graph {
    nodes: Nodes,
    cells: Vec<CellIdentity>,
    dependency_sets: Vec<Vec<Dependency>>,
    layers: Vec<Layer>,
    summaries: Vec<Summary>,
    calls: Vec<Vec<CallRun>>,
    placements: Vec<Vec<Placement>>,
    virtual_spans: Vec<Vec<VirtualSpan>>,
    pages: Vec<Vec<ReferencePage>>,
    read_backs: Vec<Vec<ReadBack>>,
    roots: Vec<NodeId>,
    root_calls: Vec<Option<u64>>,
}

/// Evictable payloads. The caller can move them into its cache without retaining the bytes
/// in the skeleton. Companions use node identity because equal GDS can have different origins.
pub struct GraphPayloads {
    pub placements: BTreeMap<(NodeId, u32), Vec<Placement>>,
    pub arguments: BTreeMap<Hash, Vec<u8>>,
}

impl Graph {
    /// Resolve a cold occurrence without expanding sibling runs or array members.
    pub fn cold_owner(&self, mut cold: u64) -> Option<NodeId> {
        let mut node = ENTRY;
        if cold >= self.summaries.first()?.generations {
            return None;
        }
        while cold != 0 {
            cold -= 1;
            let runs = self.calls(node)?;
            let i = runs.partition_point(|r| r.prefix_generations <= cold).checked_sub(1)?;
            let run = runs.get(i)?;
            node = run.child;
            let span = self.summaries.get(slot(node)?)?.generations;
            cold = (cold - run.prefix_generations) % span;
        }
        Some(node)
    }

    pub fn node_count(&self) -> usize {
        self.nodes.keys.len()
    }

    pub fn roots(&self) -> &[NodeId] {
        &self.roots
    }

    /// Zero-based entry call for each output in submission order. Direct external
    /// structures have no call. Node IDs alone cannot identify cached occurrences.
    pub fn root_calls(&self) -> &[Option<u64>] {
        &self.root_calls
    }

    /// Cold preorder generation for a submitted call, including preceding trial subtrees.
    pub fn root_generation(&self, index: usize) -> Option<u64> {
        let ordinal = (*self.root_calls.get(index)?)?;
        self.child_generation(ENTRY, 0, ordinal).map(|(_, generation)| generation)
    }

    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn cell(&self, cell: CellId) -> Option<&CellIdentity> {
        self.cells.get(slot(cell)?)
    }

    pub fn dependencies(&self, id: DependencySetId) -> Option<&[Dependency]> {
        self.dependency_sets.get(slot(id)?).map(Vec::as_slice)
    }

    pub fn node(&self, node: NodeId) -> Option<NodeView<'_>> {
        let i = slot(node)?;
        let summary = self.summaries.get(i)?;
        let n = &self.nodes;
        Some(NodeView {
            cache_key: n.keys[i],
            cell: n.cells[i],
            name: &n.names[i],
            external: n.external[i].as_ref(),
            arguments: &n.args[i],
            segment: n.segments[i],
            counts: &n.counts[i],
            flattened: summary.flattened,
            logical_generations: summary.generations,
            own_work: n.work[i],
            subtree_work: summary.work,
            semantics: n.semantics.get(i),
            subtree_assertions: n.semantics.get(i).map(|_| summary.assertions),
            extent: summary.extent,
            layer_words: &summary.layers,
            evaluation: n.evaluation[i],
            residency: n.residency[i],
            statements: n.statements[i],
            annotations: n.annotations[i],
            dependencies: n.dependencies[i],
        })
    }

    pub fn calls(&self, node: NodeId) -> Option<&[CallRun]> {
        self.calls.get(slot(node)?).map(Vec::as_slice)
    }

    pub fn placements(&self, node: NodeId) -> Option<&[Placement]> {
        self.placements.get(slot(node)?).map(Vec::as_slice)
    }

    pub fn virtual_flattens(&self, node: NodeId) -> &[VirtualSpan] {
        slot(node)
            .and_then(|i| self.virtual_spans.get(i))
            .map_or(&[], Vec::as_slice)
    }

    /// Map an own-segment ordinal in `node` to its GDS element ordinal in `node`.
    pub fn own_to_gds_ordinal(&self, node: NodeId, own_ordinal: u64) -> u64 {
        let spans = self.virtual_flattens(node);
        if spans.is_empty() {
            return own_ordinal;
        }
        let idx = spans.partition_point(|s| (s.first - s.preceding_virtual) <= own_ordinal);
        if idx == 0 {
            own_ordinal
        } else {
            let prev = &spans[idx - 1];
            own_ordinal + prev.preceding_virtual + prev.count
        }
    }

    /// Map a GDS element ordinal in `node` to its own-segment ordinal, or `None` if it lies
    /// inside a virtual flatten span.
    pub fn gds_to_own_ordinal(&self, node: NodeId, gds_ordinal: u64) -> Option<u64> {
        let spans = self.virtual_flattens(node);
        if spans.is_empty() {
            return Some(gds_ordinal);
        }
        let idx = spans.partition_point(|s| s.first + s.count <= gds_ordinal);
        if let Some(span) = spans.get(idx)
            && gds_ordinal >= span.first
        {
            return None;
        }
        let preceding =
            if idx == 0 { 0 } else { spans[idx - 1].preceding_virtual + spans[idx - 1].count };
        gds_ordinal.checked_sub(preceding)
    }

    /// Resolve a GDS element ordinal in `node` through any nested virtual flatten spans to its
    /// backing own segment and composed D4 transform.
    pub fn locate_element(&self, node: NodeId, gds_ordinal: u64) -> Option<ElementLocation> {
        let mut cur_node = node;
        let mut cur_ord = gds_ordinal;
        let mut orient = 0u8;
        let mut offset = [0i64; 2];
        let mut is_virtual = false;
        let mut is_uncut_box = false;
        let max_depth = self.node_count().max(1);
        for _ in 0..=max_depth {
            let spans = self.virtual_flattens(cur_node);
            if spans.is_empty() {
                return Some(if is_virtual {
                    ElementLocation::Virtual {
                        donor: cur_node,
                        donor_own_ordinal: cur_ord,
                        orient,
                        offset_dbu: offset,
                        is_uncut_box,
                    }
                } else {
                    ElementLocation::Own { node: cur_node, own_ordinal: cur_ord }
                });
            }
            let idx = spans.partition_point(|s| s.first + s.count <= cur_ord);
            if let Some(span) = spans.get(idx)
                && cur_ord >= span.first
            {
                let donor_ord = span.parent_offset_to_donor_ordinal(cur_ord - span.first)?;
                is_uncut_box = span.is_uncut_box(donor_ord);
                (orient, offset) = d4_compose((orient, offset), (span.orient, span.offset_dbu))?;
                cur_node = span.donor;
                cur_ord = donor_ord;
                is_virtual = true;
                continue;
            }
            let preceding =
                if idx == 0 { 0 } else { spans[idx - 1].preceding_virtual + spans[idx - 1].count };
            let own_ordinal = cur_ord.checked_sub(preceding)?;
            return Some(if is_virtual {
                ElementLocation::Virtual {
                    donor: cur_node,
                    donor_own_ordinal: own_ordinal,
                    orient,
                    offset_dbu: offset,
                    is_uncut_box,
                }
            } else {
                ElementLocation::Own { node: cur_node, own_ordinal }
            });
        }
        None
    }

    pub fn reference_pages(&self, node: NodeId) -> Option<&[ReferencePage]> {
        self.pages.get(slot(node)?).map(Vec::as_slice)
    }

    pub fn read_backs(&self, node: NodeId) -> Option<&[ReadBack]> {
        self.read_backs.get(slot(node)?).map(Vec::as_slice)
    }

    /// Nodes known to have executed a statement, including those with no emitted elements.
    pub fn nodes_executing<'a>(
        &'a self,
        resident: &'a ResidentProvenance,
        file: FileId,
        statement: u32,
    ) -> impl Iterator<Item = NodeId> + 'a {
        self.nodes.statements.iter().enumerate().filter_map(move |(i, set)| {
            set.filter(|&id| resident.executed(id, file, statement))?;
            u32_size(i).ok()
        })
    }

    /// Resolve a zero-based call occurrence in a parent to its cold preorder generation number.
    pub fn child_generation(
        &self,
        parent: NodeId,
        generation: u64,
        call: u64,
    ) -> Option<(NodeId, u64)> {
        let runs = self.calls(parent)?;
        let run = find_call(runs, call)?;
        let child = self.summaries.get(slot(run.child)?)?;
        let iteration = call - run.first_call;
        let generation = generation
            .checked_add(1)?
            .checked_add(run.prefix_generations)?
            .checked_add(iteration.checked_mul(child.generations)?)?;
        Some((run.child, generation))
    }

    /// Resolve a placement step when it comes from a direct logical call.
    pub fn placement_generation(
        &self,
        parent: NodeId,
        generation: u64,
        placement: &Placement,
    ) -> Option<u64> {
        let PlacementOrigin::Call(ordinal) = placement.origin else {
            return None;
        };
        let (child, number) = self.child_generation(parent, generation, ordinal)?;
        (child == placement.child).then_some(number)
    }
}

fn slot(id: u32) -> Option<usize> {
    index(u64::from(id)).ok()
}

fn find_call(runs: &[CallRun], ordinal: u64) -> Option<&CallRun> {
    let run = runs.get(runs.partition_point(|run| run.first_call <= ordinal).checked_sub(1)?)?;
    (ordinal - run.first_call < run.count).then_some(run)
}
