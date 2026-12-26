use super::*;

use crate::{
    Result,
    wire::{put_var, size},
};

impl Graph {
    /// Canonical resident columns, tables and edge lists. Companion placement rows are encoded
    /// separately through `GraphPayloads`.
    pub fn encode_skeleton(&self) -> Result<Vec<u8>> {
        let mut out = b"LLSK".to_vec();
        out.push(if self.nodes.semantics.is_empty() { 2 } else { 3 });
        put_var(size(self.node_count())?, &mut out);
        self.encode_nodes(&mut out)?;
        self.encode_tables(&mut out)?;
        self.encode_edges(&mut out)?;
        put_var(size(self.roots.len())?, &mut out);
        for (&root, &call) in self.roots.iter().zip(&self.root_calls) {
            put_var(u64::from(root), &mut out);
            // Ordinals are strictly below the checked u64 entry call count.
            put_var(call.map_or(0, |ordinal| ordinal + 1), &mut out);
        }
        Ok(out)
    }

    fn encode_nodes(&self, out: &mut Vec<u8>) -> Result<()> {
        let n = &self.nodes;
        for column in [&n.keys, &n.segments, &n.annotations] {
            for &hash in column {
                optional_hash(hash, out);
            }
        }
        for column in [&n.cells, &n.statements, &n.dependencies] {
            for &value in column {
                opt_id(value, out);
            }
        }
        for name in &n.names {
            bytes(name, out)?;
        }
        for external in &n.external {
            out.push(u8::from(external.is_some()));
            if let Some(external) = external {
                out.extend(external.md5);
                bytes(&external.original_name, out)?;
                opt_id(external.strclass.map(u32::from), out);
            }
        }
        for args in &n.args {
            match args {
                Arguments::Inline(value) => {
                    out.push(0);
                    bytes(value, out)?;
                }
                Arguments::External { hash, bytes } => {
                    out.push(1);
                    out.extend(hash.0);
                    put_var(*bytes, out);
                }
            }
        }
        for count in &n.counts {
            for &value in count {
                put_var(value, out);
            }
        }
        for (&work, summary) in n.work.iter().zip(&self.summaries) {
            for value in [work, summary.work, summary.generations, summary.flattened] {
                put_var(value, out);
            }
        }
        for summary in &self.summaries {
            extent(summary.extent, out);
            put_var(size(summary.layers.len())?, out);
            for &word in &summary.layers {
                out.extend(word.to_le_bytes());
            }
        }
        for (&state, &resident) in n.evaluation.iter().zip(&n.residency) {
            out.push(match state {
                Evaluation::Complete => 0,
                Evaluation::Partial { .. } => 1,
                Evaluation::ResourceAborted => 2,
                Evaluation::Running => 3,
                Evaluation::Pending => 4,
            });
            if let Evaluation::Partial { diagnostics } = state {
                out.extend(diagnostics.0);
            }
            let mut packed = 0;
            for (i, value) in resident.into_iter().enumerate() {
                let bits = match value {
                    Residency::Absent => 0,
                    Residency::Resident => 1,
                    Residency::Spilled => 2,
                    Residency::Discarded => 3,
                };
                packed |= bits << (i * 2);
            }
            out.push(packed);
        }
        for (semantic, summary) in n.semantics.iter().zip(&self.summaries) {
            semantic.encode(out)?;
            put_var(summary.assertions, out);
        }
        Ok(())
    }

    fn encode_tables(&self, out: &mut Vec<u8>) -> Result<()> {
        put_var(size(self.cells.len())?, out);
        for cell in &self.cells {
            for value in [&cell.scope, &cell.module, &cell.name] {
                bytes(value.as_bytes(), out)?;
            }
            opt_id(cell.definition, out);
            put_var(cell.cell_lines, out);
        }
        let files: Vec<_> = self
            .dependency_sets
            .iter()
            .flatten()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        put_var(size(files.len())?, out);
        for dependency in &files {
            out.push(match dependency.kind {
                DependencyKind::Source => 0,
                DependencyKind::Technology => 1,
                DependencyKind::Prelude => 2,
                DependencyKind::External => 3,
            });
            bytes(dependency.logical_path.as_bytes(), out)?;
            out.extend(dependency.md5);
        }
        put_var(size(self.dependency_sets.len())?, out);
        for set in &self.dependency_sets {
            put_var(size(set.len())?, out);
            for dependency in set {
                let index = files
                    .binary_search(&dependency)
                    .map_err(|_| crate::RecordError::Format("unindexed dependency"))?;
                put_var(size(index)?, out);
            }
        }
        encode_layers(&self.layers, out)
    }

    fn encode_edges(&self, out: &mut Vec<u8>) -> Result<()> {
        for calls in &self.calls {
            put_var(size(calls.len())?, out);
            for run in calls {
                put_var(u64::from(run.child), out);
                opt_id(run.site, out);
                out.push(u8::from(run.explicit_name));
                put_var(run.count, out);
                put_var(run.prefix_generations, out);
            }
        }
        for placements in &self.placements {
            put_var(size(placements.len())?, out);
            for placement in placements {
                encode_placement(placement, out)?;
            }
        }
        for pages in &self.pages {
            put_var(size(pages.len())?, out);
            for page in pages {
                put_var(u64::from(page.page), out);
                put_var(page.count, out);
                extent(page.extent, out);
                if let Some(assertions) = page.assertions {
                    put_var(assertions, out);
                }
            }
        }
        for edges in &self.read_backs {
            put_var(size(edges.len())?, out);
            for edge in edges {
                put_var(u64::from(edge.child), out);
                out.push(match edge.kind {
                    ReadKind::Bounds => 0,
                    ReadKind::Pins => 1,
                    ReadKind::Anchors => 2,
                    ReadKind::Geometry(_) => 3,
                    ReadKind::Flatten => 4,
                });
                if let ReadKind::Geometry(layers) = &edge.kind {
                    encode_layers(layers, out)?;
                }
            }
        }
        Ok(())
    }
}

impl GraphPayloads {
    /// Canonical, independently evictable placement companion for a node's page.
    pub fn encode_placement_page(&self, node: NodeId, page: u32) -> Result<Option<Vec<u8>>> {
        let Some(placements) = self.placements.get(&(node, page)) else {
            return Ok(None);
        };
        let mut out = Vec::new();
        put_var(size(placements.len())?, &mut out);
        for placement in placements {
            encode_placement(placement, &mut out)?;
        }
        Ok(Some(out))
    }
}

fn encode_placement(p: &Placement, out: &mut Vec<u8>) -> Result<()> {
    put_var(u64::from(p.child), out);
    match p.elements {
        PlacementElements::Reference { element, page } => {
            out.push(0);
            put_var(element, out);
            put_var(u64::from(page), out);
        }
        PlacementElements::Flatten { first, count } => {
            out.push(1);
            put_var(first, out);
            put_var(count, out);
        }
    }
    match &p.transform {
        PlacementTransform::Gds { origin, transform, array } => {
            let flags = u8::from(transform.mag.is_some())
                | (u8::from(transform.angle.is_some()) << 1)
                | (u8::from(array.is_some()) << 2);
            out.push(flags);
            point(*origin, out);
            out.extend(transform.flags.to_le_bytes());
            for bytes in transform.mag.iter().chain(&transform.angle) {
                out.extend(bytes);
            }
            if let Some(array) = array {
                out.extend(array.columns.to_le_bytes());
                out.extend(array.rows.to_le_bytes());
                point(array.points[1], out);
                point(array.points[2], out);
            }
        }
        PlacementTransform::Exact(transform) => {
            out.push(8);
            bytes(transform, out)?;
        }
    }
    match p.origin {
        PlacementOrigin::Call(ordinal) => {
            out.push(0);
            put_var(ordinal, out);
        }
        PlacementOrigin::Argument => out.push(1),
        PlacementOrigin::External => out.push(2),
        PlacementOrigin::FlattenCopy(copy) => {
            out.push(3);
            put_var(copy, out);
        }
    }
    opt_id(p.position, out);
    out.push(u8::from(p.place_seq.is_some()));
    if let Some(seq) = p.place_seq {
        put_var(seq, out);
    }
    extent(p.extent, out);
    Ok(())
}

fn optional_hash(hash: Option<Hash>, out: &mut Vec<u8>) {
    out.push(u8::from(hash.is_some()));
    if let Some(hash) = hash {
        out.extend(hash.0);
    }
}

fn opt_id(id: Option<u32>, out: &mut Vec<u8>) {
    put_var(id.map_or(0, |id| u64::from(id) + 1), out);
}

fn bytes(bytes: &[u8], out: &mut Vec<u8>) -> Result<()> {
    put_var(size(bytes.len())?, out);
    out.extend_from_slice(bytes);
    Ok(())
}

fn extent(extent: Extent, out: &mut Vec<u8>) {
    match extent {
        Extent::Empty => out.push(0),
        Extent::Known(bounds) => {
            out.push(1);
            for coordinate in bounds.min.into_iter().chain(bounds.max) {
                out.extend(coordinate.to_le_bytes());
            }
        }
        Extent::Unknown => out.push(2),
    }
}

fn point(point: Point, out: &mut Vec<u8>) {
    for coordinate in point {
        out.extend(coordinate.to_le_bytes());
    }
}

fn encode_layers(layers: &[Layer], out: &mut Vec<u8>) -> Result<()> {
    put_var(size(layers.len())?, out);
    for &Layer(number, purpose) in layers {
        out.extend(number.to_le_bytes());
        out.extend(purpose.to_le_bytes());
    }
    Ok(())
}
