//! Decode LLSK v2/v3 without expanding counted calls, arrays or external argument blobs.
use super::placement::extent;
use super::*;
use crate::{
    RecordError, Result,
    wire::{Reader, bounded, copy_bytes, size, vector},
};

const INVALID: RecordError = RecordError::Format("invalid generation skeleton");

#[test]
fn oversized_dependency_index_is_a_format_error() {
    let mut wire = vec![0, 0, 1, 1]; // no cells or files, one set with one file ID
    crate::wire::put_var(u64::from(u32::MAX) + 1, &mut wire);
    assert!(matches!(tables(&mut Reader::new(&wire), 128), Err(RecordError::Format(_))));
}

#[test]
fn decoded_assertion_overflow_differs_from_an_inconsistent_total() -> Result<()> {
    let mut builder = GraphBuilder::default();
    let leaf = builder.add_node(NodeDraft::default())?;
    builder.call(ENTRY, leaf, None, false, 2)?;
    builder.commit_root_call(0)?;
    builder.commit_root_call(1)?;
    let (mut graph, _) = builder.finish()?;
    let decode = |graph: &Graph| Graph::decode_skeleton(&graph.encode_skeleton()?, 4096);

    graph.summaries[0].assertions = 1; // Both submitted occurrences contribute zero.
    assert!(matches!(decode(&graph), Err(RecordError::Format(_))));

    let i = index(u64::from(leaf))?;
    graph.nodes.semantics[i].own_assertions = u64::MAX;
    graph.summaries[i].assertions = u64::MAX;
    assert!(matches!(decode(&graph), Err(RecordError::Limit)));
    Ok(())
}

fn text(input: &mut Reader<'_>) -> Result<String> {
    String::from_utf8(copy_bytes(input.bytes()?)?).map_err(|_| INVALID)
}

fn layers(input: &mut Reader<'_>) -> Result<Vec<Layer>> {
    let count = input.count(4)?;
    let mut values = vector(count)?;
    for _ in 0..count {
        let layer = Layer(input.u16()?, input.u16()?);
        if values.last().is_some_and(|&prev| prev >= layer) {
            return Err(INVALID);
        }
        values.push(layer);
    }
    Ok(values)
}

fn hash(input: &mut Reader<'_>) -> Result<Option<Hash>> {
    input.flag()?.then(|| input.array().map(Hash)).transpose()
}

fn node_columns(
    input: &mut Reader<'_>,
    count: usize,
    version: u8,
) -> Result<(Nodes, Vec<Summary>)> {
    let mut nodes = Nodes::default();
    for column in [&mut nodes.keys, &mut nodes.segments, &mut nodes.annotations] {
        *column = vector(count)?;
        for _ in 0..count {
            column.push(hash(input)?);
        }
    }
    for column in [&mut nodes.cells, &mut nodes.statements, &mut nodes.dependencies] {
        *column = vector(count)?;
        for _ in 0..count {
            column.push(input.optional_id()?);
        }
    }
    nodes.names = vector(count)?;
    for _ in 0..count {
        nodes.names.push(copy_bytes(input.bytes()?)?);
    }
    nodes.external = vector(count)?;
    for _ in 0..count {
        let external = if input.flag()? {
            Some(ExternalStructure {
                md5: input.array()?,
                original_name: copy_bytes(input.bytes()?)?,
                strclass: input
                    .optional_id()?
                    .map(u16::try_from)
                    .transpose()
                    .map_err(|_| INVALID)?,
            })
        } else {
            None
        };
        nodes.external.push(external);
    }
    nodes.args = vector(count)?;
    for _ in 0..count {
        let args = if input.flag()? {
            let hash = Hash(input.array()?);
            let bytes = input.var()?;
            if bytes <= 256 {
                return Err(INVALID);
            }
            Arguments::External { hash, bytes }
        } else {
            let bytes = input.bytes()?;
            if bytes.len() > 256 {
                return Err(INVALID);
            }
            Arguments::Inline(copy_bytes(bytes)?)
        };
        nodes.args.push(args);
    }
    nodes.counts = vector(count)?;
    for _ in 0..count {
        let mut counts = [0; 7];
        for value in &mut counts {
            *value = input.var()?;
        }
        nodes.counts.push(counts);
    }
    let mut summaries = vector(count)?;
    nodes.work = vector(count)?;
    for _ in 0..count {
        nodes.work.push(input.var()?);
        summaries.push(Summary {
            work: input.var()?,
            generations: input.var()?,
            flattened: input.var()?,
            assertions: 0,
            extent: Extent::Empty,
            layers: Vec::new(),
        });
    }
    for summary in &mut summaries {
        summary.extent = extent(input)?;
        let words = input.count(8)?;
        summary.layers = vector(words)?;
        for _ in 0..words {
            summary.layers.push(input.u64()?);
        }
    }
    nodes.evaluation = vector(count)?;
    nodes.residency = vector(count)?;
    for _ in 0..count {
        nodes.evaluation.push(match input.byte()? {
            0 => Evaluation::Complete,
            1 => Evaluation::Partial { diagnostics: Hash(input.array()?) },
            2 => Evaluation::ResourceAborted,
            3 => Evaluation::Running,
            4 => Evaluation::Pending,
            _ => return Err(INVALID),
        });
        let packed = input.byte()?;
        nodes.residency.push(std::array::from_fn(|i| match (packed >> (2 * i)) & 3 {
            0 => Residency::Absent,
            1 => Residency::Resident,
            2 => Residency::Spilled,
            _ => Residency::Discarded,
        }));
    }
    if version == 3 {
        nodes.semantics = vector(count)?;
        for (i, summary) in summaries.iter_mut().enumerate() {
            let semantic = NodeSemantics::decode(input, nodes.external[i].is_some())?;
            summary.assertions = input.var()?;
            if summary.assertions < semantic.own_assertions
                || (i == 0 && semantic != NodeSemantics::default())
            {
                return Err(INVALID);
            }
            nodes.semantics.push(semantic);
        }
    }
    Ok((nodes, summaries))
}

fn tables(
    input: &mut Reader<'_>,
    mut path_budget: u64,
) -> Result<(Vec<CellIdentity>, Vec<Vec<Dependency>>)> {
    let len = input.count(5)?;
    let mut cells = vector(len)?;
    for _ in 0..len {
        cells.push(CellIdentity {
            scope: text(input)?,
            module: text(input)?,
            name: text(input)?,
            definition: input.optional_id()?,
            cell_lines: input.var()?,
        });
    }
    let len = input.count(18)?;
    let mut files = vector(len)?;
    for _ in 0..len {
        let kind = match input.byte()? {
            0 => DependencyKind::Source,
            1 => DependencyKind::Technology,
            2 => DependencyKind::Prelude,
            3 => DependencyKind::External,
            _ => return Err(INVALID),
        };
        let file = Dependency { kind, logical_path: text(input)?, md5: input.array()? };
        if files.last().is_some_and(|prev| prev >= &file) {
            return Err(INVALID);
        }
        files.push(file);
    }
    let len = input.count(1)?;
    let mut sets = vector(len)?;
    for _ in 0..len {
        let len = input.count(1)?;
        let mut set = vector(len)?;
        for _ in 0..len {
            let file = files.get(bounded(input.var()?, files.len())?).ok_or(INVALID)?;
            if set.last().is_some_and(|prev| prev >= file) {
                return Err(INVALID);
            }
            path_budget = path_budget
                .checked_sub(size(file.logical_path.len())?)
                .ok_or(RecordError::Limit)?;
            set.push(Dependency {
                logical_path: String::from_utf8(copy_bytes(file.logical_path.as_bytes())?)
                    .map_err(|_| INVALID)?,
                kind: file.kind,
                md5: file.md5,
            });
        }
        sets.push(set);
    }
    Ok((cells, sets))
}

fn child(input: &mut Reader<'_>, count: usize) -> Result<NodeId> {
    let node = input.id()?;
    if node == ENTRY || index(u64::from(node))? >= count {
        return Err(INVALID);
    }
    Ok(node)
}

impl Graph {
    /// Both the wire length and the total expanded dependency path bytes are
    /// independently capped. Caller accounts for resident columns in K.
    pub fn decode_skeleton(bytes: &[u8], limit: u64) -> Result<Self> {
        if size(bytes.len())? > limit {
            return Err(RecordError::Limit);
        }
        let mut input = Reader::new(bytes);
        let magic = input.take(4)?;
        let version = input.byte()?;
        if magic != b"LLSK" || !matches!(version, 2 | 3) {
            return Err(RecordError::Format("unsupported skeleton version"));
        }
        let count = input.count(if version == 3 { 34 } else { 29 })?;
        if count == 0 {
            return Err(INVALID);
        }
        u32_size(count - 1)?;
        let (nodes, summaries) = node_columns(&mut input, count, version)?;
        let (cells, dependency_sets) = tables(&mut input, limit)?;
        let layers = layers(&mut input)?;
        let mut graph = Self {
            nodes,
            summaries,
            cells,
            dependency_sets,
            layers,
            calls: vector(count)?,
            placements: vector(count)?,
            virtual_spans: Vec::new(),
            pages: vector(count)?,
            read_backs: vector(count)?,
            roots: Vec::new(),
            root_calls: Vec::new(),
        };
        graph.read_edges(&mut input)?;
        input.finish()?;
        graph.virtual_spans = virtual_flatten::collect_virtual_spans(&graph.placements)?;
        graph.validate_skeleton()?;
        Ok(graph)
    }

    fn read_edges(&mut self, input: &mut Reader<'_>) -> Result<()> {
        let count = self.node_count();
        for _ in 0..count {
            let len = input.count(5)?;
            let mut calls = vector(len)?;
            let mut first_call = 0u64;
            for _ in 0..len {
                let run = CallRun {
                    child: child(input, count)?,
                    site: input.optional_id()?,
                    explicit_name: input.flag()?,
                    count: input.var()?,
                    first_call,
                    prefix_generations: input.var()?,
                };
                if run.count == 0 {
                    return Err(INVALID);
                }
                first_call = first_call.checked_add(run.count).ok_or(INVALID)?;
                calls.push(run);
            }
            self.calls.push(calls);
        }
        let v3 = !self.nodes.semantics.is_empty();
        for (owner, calls) in self.calls.iter().enumerate() {
            let len = input.count(10)?;
            let mut rows = vector(len)?;
            for _ in 0..len {
                rows.push(placement::read(input, count, calls, v3 && owner != 0)?);
            }
            self.placements.push(rows);
        }
        for _ in 0..count {
            let len = input.count(3)?;
            let mut pages = vector::<ReferencePage>(len)?;
            for _ in 0..len {
                let page = input.id()?;
                let count = input.var()?;
                if count == 0 || pages.last().is_some_and(|p| p.page >= page) {
                    return Err(INVALID);
                }
                pages.push(ReferencePage {
                    page,
                    count,
                    extent: extent(input)?,
                    assertions: v3.then(|| input.var()).transpose()?,
                });
            }
            self.pages.push(pages);
        }
        for _ in 0..count {
            let len = input.count(2)?;
            let mut reads = vector(len)?;
            for _ in 0..len {
                let child = input.id()?;
                if index(u64::from(child))? >= count {
                    return Err(INVALID);
                }
                let kind = match input.byte()? {
                    0 => ReadKind::Bounds,
                    1 => ReadKind::Pins,
                    2 => ReadKind::Anchors,
                    3 => ReadKind::Geometry(layers(input)?),
                    4 => ReadKind::Flatten,
                    _ => return Err(INVALID),
                };
                reads.push(ReadBack { child, kind });
            }
            self.read_backs.push(reads);
        }
        let mut submitted = std::collections::BTreeSet::new();
        let called: std::collections::BTreeSet<_> =
            self.calls[0].iter().map(|run| run.child).collect();
        let roots = input.count(2)?;
        self.roots = vector(roots)?;
        self.root_calls = vector(roots)?;
        for _ in 0..roots {
            let node = child(input, count)?;
            let ordinal = input.var()?.checked_sub(1);
            if let Some(id) = ordinal {
                if !submitted.insert(id)
                    || find_call(&self.calls[0], id).is_none_or(|r| r.child != node)
                {
                    return Err(INVALID);
                }
            } else if called.contains(&node) {
                return Err(INVALID);
            }
            self.roots.push(node);
            self.root_calls.push(ordinal);
        }
        Ok(())
    }

    fn validate_skeleton(&self) -> Result<()> {
        let mut edges = vector(self.node_count())?;
        for (i, summary) in self.summaries.iter().enumerate() {
            if self.nodes.cells[i].is_some_and(|id| self.cell(id).is_none())
                || self.nodes.dependencies[i].is_some_and(|id| self.dependencies(id).is_none())
                || summary.layers.len() > self.layers.len().div_ceil(64)
                || summary.layers.last() == Some(&0)
            {
                return Err(INVALID);
            }
            if let Some(&last) = summary.layers.last() {
                let valid = self.layers.len() - (summary.layers.len() - 1) * 64;
                if valid < 64 && last >> valid != 0 {
                    return Err(INVALID);
                }
            }
            let mut work = self.nodes.work[i];
            let mut prefix = 0u64;
            for run in &self.calls[i] {
                let child = &self.summaries[index(u64::from(run.child))?];
                if run.prefix_generations != prefix {
                    return Err(INVALID);
                }
                prefix = prefix
                    .checked_add(child.generations.checked_mul(run.count).ok_or(INVALID)?)
                    .ok_or(INVALID)?;
                work = work
                    .checked_add(child.work.checked_mul(run.count).ok_or(INVALID)?)
                    .ok_or(INVALID)?;
            }
            if prefix.checked_add(1) != Some(summary.generations) || work != summary.work {
                return Err(INVALID);
            }
            if let Some(semantic) = self.nodes.semantics.get(i) {
                let mut assertions = semantic.own_assertions;
                if i == 0 {
                    for &root in &self.roots {
                        let child = &self.summaries[index(u64::from(root))?];
                        assertions =
                            assertions.checked_add(child.assertions).ok_or(RecordError::Limit)?;
                    }
                } else {
                    assertions = assertions
                        .checked_add(summary::reference_assertions(
                            &self.placements[i],
                            &self.summaries,
                        )?)
                        .ok_or(RecordError::Limit)?;
                    for page in &self.pages[i] {
                        assertions = assertions
                            .checked_add(page.assertions.ok_or(INVALID)?)
                            .ok_or(RecordError::Limit)?;
                    }
                }
                if assertions != summary.assertions {
                    return Err(INVALID);
                }
            }
            let mut children = vector(self.placements[i].len())?;
            for row in &self.placements[i] {
                if matches!(row.elements, PlacementElements::Reference { .. }) {
                    if !self.pages[i].is_empty() {
                        return Err(INVALID);
                    }
                    children.push(row.child);
                }
            }
            edges.push(children);
        }
        // A call cycle is already impossible: each child has strictly fewer generations.
        summary::children_first(&edges)?;
        Ok(())
    }
}
