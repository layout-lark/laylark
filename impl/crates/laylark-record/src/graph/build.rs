use super::*;

use crate::{
    RecordError, Result,
    wire::{size, u32_size},
};

/// Builds the record from events supplied in cold evaluation order.
pub struct GraphBuilder {
    nodes: Nodes,
    cells: Vec<CellIdentity>,
    cell_index: BTreeMap<CellIdentity, CellId>,
    dependencies: Vec<Vec<Dependency>>,
    dependency_index: BTreeMap<Vec<Dependency>, DependencySetId>,
    keys: BTreeMap<Hash, NodeId>,
    local_extents: Vec<Extent>,
    local_layers: Vec<Vec<Layer>>,
    calls: Vec<Vec<CallRun>>,
    placements: Vec<Vec<Placement>>,
    read_backs: Vec<Vec<ReadBack>>,
    roots: Vec<NodeId>,
    root_calls: Vec<Option<u64>>,
    payloads: GraphPayloads,
    placement_threshold: usize,
}

impl Default for GraphBuilder {
    fn default() -> Self {
        Self::new(DEFAULT_PLACEMENT_THRESHOLD)
    }
}

impl GraphBuilder {
    pub fn new(placement_threshold: usize) -> Self {
        let mut builder = Self {
            nodes: Nodes::default(),
            cells: Vec::new(),
            cell_index: BTreeMap::new(),
            dependencies: Vec::new(),
            dependency_index: BTreeMap::new(),
            keys: BTreeMap::new(),
            local_extents: Vec::new(),
            local_layers: Vec::new(),
            calls: Vec::new(),
            placements: Vec::new(),
            read_backs: Vec::new(),
            roots: Vec::new(),
            root_calls: Vec::new(),
            payloads: GraphPayloads { placements: BTreeMap::new(), arguments: BTreeMap::new() },
            placement_threshold,
        };
        builder.append(NodeDraft::default(), Arguments::Inline(Vec::new()));
        builder
    }

    pub fn intern_cell(&mut self, cell: CellIdentity) -> Result<CellId> {
        intern(&mut self.cells, &mut self.cell_index, cell)
    }

    pub fn intern_dependencies(&mut self, mut deps: Vec<Dependency>) -> Result<DependencySetId> {
        deps.sort_unstable();
        deps.dedup();
        intern(&mut self.dependencies, &mut self.dependency_index, deps)
    }

    /// Returns an existing node when the cache key has already been added. An unkeyed draft
    /// always creates a node. Callers submit the edges of each distinct node once.
    pub fn add_node(&mut self, mut draft: NodeDraft) -> Result<NodeId> {
        if let Some(existing) = draft.cache_key.and_then(|key| self.keys.get(&key)) {
            return Ok(*existing);
        }
        if draft.cell.is_some_and(|cell| slot(cell).is_none_or(|i| i >= self.cells.len())) {
            return Err(RecordError::Format("unknown cell"));
        }
        if let Extent::Known(bounds) = draft.local_extent {
            check_extent(bounds)?;
        }
        draft.semantics.validate(draft.external.is_some())?;
        let id = u32_size(self.nodes.keys.len())?;
        let bytes = std::mem::take(&mut draft.arguments);
        let args = if bytes.len() <= 256 {
            Arguments::Inline(bytes)
        } else {
            let len = size(bytes.len())?;
            let hash = Hash::of(&bytes);
            self.payloads.arguments.entry(hash).or_insert(bytes);
            Arguments::External { hash, bytes: len }
        };
        if let Some(key) = draft.cache_key {
            self.keys.insert(key, id);
        }
        self.append(draft, args);
        Ok(id)
    }

    fn append(&mut self, draft: NodeDraft, arguments: Arguments) {
        let nodes = &mut self.nodes;
        nodes.keys.push(draft.cache_key);
        nodes.cells.push(draft.cell);
        nodes.names.push(draft.name);
        nodes.external.push(draft.external);
        nodes.args.push(arguments);
        nodes.segments.push(draft.segment);
        nodes.counts.push(draft.counts);
        nodes.semantics.push(draft.semantics);
        nodes.work.push(draft.work);
        nodes.evaluation.push(draft.evaluation);
        nodes.residency.push(draft.residency);
        nodes.statements.push(draft.statements);
        nodes.annotations.push(draft.annotations);
        nodes.dependencies.push(None);
        self.local_extents.push(draft.local_extent);
        self.local_layers.push(draft.local_layers);
        self.calls.push(Vec::new());
        self.placements.push(Vec::new());
        self.read_backs.push(Vec::new());
    }

    pub fn set_entry_statements(&mut self, statements: StatementSetId) {
        self.nodes.statements[0] = Some(statements);
    }

    pub fn set_dependencies(&mut self, node: NodeId, dependencies: DependencySetId) -> Result<()> {
        let node = self.valid_node(node)?;
        if slot(dependencies).is_none_or(|i| i >= self.dependencies.len()) {
            return Err(RecordError::Format("unknown dependency set"));
        }
        self.nodes.dependencies[node] = Some(dependencies);
        Ok(())
    }

    /// Submit a direct structure or a node with exactly one entry call. If multiple
    /// calls share this node, finish rejects an ambiguous submission.
    pub fn commit_root(&mut self, node: NodeId) -> Result<()> {
        self.valid_child(node)?;
        self.roots.push(node);
        self.root_calls.push(None);
        Ok(())
    }

    /// Submit one specific entry call, even when another call reuses its cache key.
    pub fn commit_root_call(&mut self, ordinal: u64) -> Result<()> {
        let run =
            find_call(&self.calls[0], ordinal).ok_or(RecordError::Format("unknown root call"))?;
        self.roots.push(run.child);
        self.root_calls.push(Some(ordinal));
        Ok(())
    }

    fn resolve_roots(&mut self) -> Result<()> {
        // Resolve legacy node-only submissions after the last run has been appended.
        // Never expand a counted run or guess which occurrence was submitted.
        let mut by_node = BTreeMap::new();
        if self.root_calls.iter().any(Option::is_none) {
            for run in &self.calls[0] {
                by_node
                    .entry(run.child)
                    .and_modify(|id| *id = None)
                    .or_insert((run.count == 1).then_some(run.first_call));
            }
        }
        let mut committed = std::collections::BTreeSet::new();
        for (&node, call) in self.roots.iter().zip(&mut self.root_calls) {
            if call.is_none()
                && let Some(found) = by_node.get(&node)
            {
                *call = Some(found.ok_or(RecordError::Format("ambiguous root call"))?);
            }
            if let Some(ordinal) = *call
                && !committed.insert(ordinal)
            {
                return Err(RecordError::Format("duplicate output generation"));
            }
        }
        Ok(())
    }

    pub fn call(
        &mut self,
        parent: NodeId,
        child: NodeId,
        site: Option<PositionId>,
        explicit_name: bool,
        count: u64,
    ) -> Result<()> {
        let parent = self.valid_node(parent)?;
        self.valid_child(child)?;
        if count == 0 {
            return Err(RecordError::Format("empty call run"));
        }
        let runs = &mut self.calls[parent];
        let mut first_call = 0;
        if let Some(last) = runs.last_mut() {
            first_call = last.first_call.checked_add(last.count).ok_or(RecordError::Limit)?;
            first_call.checked_add(count).ok_or(RecordError::Limit)?;
            if (last.child, last.site, last.explicit_name) == (child, site, explicit_name) {
                last.count += count;
                return Ok(());
            }
        }
        runs.push(CallRun { child, site, explicit_name, count, first_call, prefix_generations: 0 });
        Ok(())
    }

    pub fn place(&mut self, parent: NodeId, placement: Placement) -> Result<()> {
        let parent = self.valid_node(parent)?;
        self.valid_child(placement.child)?;
        if matches!(placement.origin, PlacementOrigin::FlattenCopy(_))
            && (parent == 0
                || placement.place_seq.is_none()
                || !matches!(placement.elements, PlacementElements::Reference { .. }))
        {
            return Err(RecordError::Format("invalid copied reference"));
        }
        if let Extent::Known(bounds) = placement.extent {
            check_extent(bounds)?;
        }
        match placement.elements {
            PlacementElements::Flatten { first, count } => {
                if count == 0 {
                    return Err(RecordError::Format("empty flattened placement"));
                }
                first.checked_add(count).ok_or(RecordError::Limit)?;
            }
            PlacementElements::Reference { element, .. } => {
                element.checked_add(1).ok_or(RecordError::Limit)?;
                if matches!(placement.transform, PlacementTransform::Exact(_)) {
                    return Err(RecordError::Format("reference requires a GDS transform"));
                }
            }
        }
        if let PlacementTransform::Gds { origin, array: Some(array), .. } = placement.transform
            && (array.columns == 0 || array.rows == 0 || origin != array.points[0])
        {
            return Err(RecordError::Format("invalid array placement"));
        }
        self.placements[parent].push(placement);
        Ok(())
    }

    pub fn read_back(&mut self, parent: NodeId, mut read: ReadBack) -> Result<()> {
        let parent = self.valid_node(parent)?;
        self.valid_node(read.child)?;
        if let ReadKind::Geometry(layers) = &mut read.kind {
            layers.sort_unstable();
            layers.dedup();
        }
        self.read_backs[parent].push(read);
        Ok(())
    }

    fn valid_node(&self, node: NodeId) -> Result<usize> {
        slot(node).filter(|&i| i < self.nodes.keys.len()).ok_or(RecordError::Format("unknown node"))
    }

    fn valid_child(&self, child: NodeId) -> Result<usize> {
        if child == ENTRY {
            return Err(RecordError::Format("entry used as a child"));
        }
        self.valid_node(child)
    }

    pub fn finish(mut self) -> Result<(Graph, GraphPayloads)> {
        self.resolve_roots()?;
        for (runs, placements) in self.calls.iter().zip(&self.placements) {
            for edge in placements {
                if let PlacementOrigin::Call(call) = edge.origin
                    && find_call(runs, call).is_none_or(|run| run.child != edge.child)
                {
                    return Err(RecordError::Format(
                        "placement does not match its originating call",
                    ));
                }
            }
        }
        let layers: Vec<_> = self
            .local_layers
            .iter()
            .flatten()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let summaries = summary::summarize(
            &self.nodes,
            &mut self.calls,
            &self.placements,
            &layers,
            &self.local_layers,
            &self.local_extents,
            self.roots.iter().copied().zip(self.root_calls.iter().copied()),
        )?;
        let virtual_spans = virtual_flatten::collect_virtual_spans(&self.placements)?;
        let mut pages = Vec::new();
        for (i, placements) in self.placements.iter_mut().enumerate() {
            pages.push(spill(
                u32_size(i)?,
                placements,
                !virtual_spans[i].is_empty(),
                self.placement_threshold,
                &mut self.payloads,
                &summaries,
            )?);
        }
        let graph = Graph {
            nodes: self.nodes,
            cells: self.cells,
            dependency_sets: self.dependencies,
            layers,
            summaries,
            calls: self.calls,
            placements: self.placements,
            virtual_spans,
            pages,
            read_backs: self.read_backs,
            roots: self.roots,
            root_calls: self.root_calls,
        };
        Ok((graph, self.payloads))
    }
}

fn check_extent(bounds: Bounds) -> Result<()> {
    if bounds.min[0] > bounds.max[0] || bounds.min[1] > bounds.max[1] {
        return Err(RecordError::Format("inverted placement bounds"));
    }
    Ok(())
}

fn intern<T: Ord + Clone>(
    values: &mut Vec<T>,
    by_value: &mut BTreeMap<T, u32>,
    value: T,
) -> Result<u32> {
    if let Some(id) = by_value.get(&value) {
        return Ok(*id);
    }
    let id = u32_size(values.len())?;
    by_value.insert(value.clone(), id);
    values.push(value);
    Ok(id)
}

fn spill(
    node: NodeId,
    placements: &mut Vec<Placement>,
    has_virtual_spans: bool,
    threshold: usize,
    payloads: &mut GraphPayloads,
    summaries: &[Summary],
) -> Result<Vec<ReferencePage>> {
    if has_virtual_spans
        || placements.iter().any(|p| {
            matches!(p.elements, PlacementElements::Reference { page: u32::MAX, .. })
        })
    {
        return Ok(Vec::new());
    }
    if placements
        .iter()
        .filter(|p| matches!(p.elements, PlacementElements::Reference { .. }))
        .count()
        <= threshold
    {
        return Ok(Vec::new());
    }
    let mut pages = BTreeMap::<u32, Extent>::new();
    for placement in std::mem::take(placements) {
        if let PlacementElements::Reference { page, element } = placement.elements {
            pages
                .entry(page)
                .and_modify(|extent| *extent = extent.union(placement.extent))
                .or_insert(placement.extent);
            let rows = payloads.placements.entry((node, page)).or_default();
            if rows.last().is_some_and(|previous| matches!(
                previous.elements, PlacementElements::Reference { element: last, .. } if last >= element
            )) {
                return Err(RecordError::Format("unordered companion placement"));
            }
            rows.push(placement);
        } else {
            placements.push(placement);
        }
    }
    pages
        .into_iter()
        .map(|(page, extent)| {
            let rows = &payloads.placements[&(node, page)];
            Ok(ReferencePage {
                page,
                extent,
                count: size(rows.len())?,
                assertions: Some(summary::reference_assertions(rows, summaries)?),
            })
        })
        .collect()
}
