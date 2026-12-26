use super::*;
use crate::session::Change;
use laylark_record::graph::{ENTRY, ExactBox, Extent, LanguageBounds};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Structure<'a> {
    pub structure_name: &'a [u8],
    pub spatial_bounds: Extent,
    pub language_bounds: Option<&'a LanguageBounds>,
    pub declared_bbox: Option<&'a ExactBox>,
    pub segment_hash: Option<Hash>,
}

fn structure(node: NodeView<'_>) -> Structure<'_> {
    Structure {
        structure_name: node.name,
        spatial_bounds: node.extent,
        language_bounds: node.semantics.map(|s| &s.language_bounds),
        declared_bbox: node.semantics.and_then(|s| s.declared_bbox()),
        segment_hash: node.segment,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Delta<'a> {
    pub structure: Option<Structure<'a>>,
    pub node: NodeId,
    pub before: Option<Hash>,
    pub after: Option<Hash>,
    pub removed: bool,
    /// Candidate for structure-local GPU reuse, even if node IDs changed.
    pub reuse_from: Option<NodeId>,
}

impl Delta<'_> {
    pub fn change(&self) -> Change {
        Change { node: self.node, segment_hash: self.after }
    }
}

impl<'a> Query<'a> {
    pub fn structure(&self, node: NodeId) -> Result<Structure<'a>> {
        Ok(structure(self.node(node)?))
    }

    pub fn delta(
        &self,
        old: Snapshot<'_>,
        mut emit: impl FnMut(Delta<'a>) -> Result<()>,
    ) -> Result<()> {
        changes(self.budget, old, self.record, &mut emit)
    }
}

/// Precompute the full change set before advancing the session once.
pub fn changes<'a>(
    budget: &Budget<'_>,
    old: Snapshot<'_>,
    new: Snapshot<'a>,
    mut emit: impl FnMut(Delta<'a>) -> Result<()>,
) -> Result<()> {
    if old.revision >= new.revision {
        return Err(Error::Stale);
    }
    let (previous, current) = (old.graph, new.graph);
    let n = previous.node_count();
    let _lease = budget.reserve(Class::Scratch, size(n)?.checked_mul(40).ok_or(Error::Reduce)?)?;
    let mut by_hash = crate::buffer(n)?;
    for node in ENTRY + 1..id(n)? {
        if let Some(hash) = previous.node(node).and_then(|v| v.segment) {
            by_hash.push((hash, node));
        }
    }
    by_hash.sort_unstable();
    for node in ENTRY + 1..id(n.max(current.node_count()))? {
        let prior = previous.node(node).map(structure);
        let before = prior.and_then(|v| v.segment_hash);
        let next = current.node(node).map(structure);
        let after = next.and_then(|v| v.segment_hash);
        if before.is_some() && prior == next {
            continue;
        }
        let reuse_from = after.and_then(|hash| {
            let i = by_hash.partition_point(|entry| entry.0 < hash);
            by_hash.get(i).filter(|entry| entry.0 == hash).map(|entry| entry.1)
        });
        emit(Delta { structure: next, node, before, after, removed: next.is_none(), reuse_from })?;
    }
    Ok(())
}
