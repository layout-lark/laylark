//! Static graph bootstrap and lazy placement recovery. No geometry is duplicated here.
use std::collections::BTreeMap;

use super::{BlockKind, PackedBlob, Sidecar};
use crate::{
    Hash, RecordError, Result, Segment,
    graph::{Graph, NodeId, Placement},
    verify_hash,
    wire::{Reader, index, u32_size},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompanionLocation {
    pub segment: Hash,
    pub digest: Hash,
    pub range: PackedBlob,
}

/// The skeleton digest scopes all node IDs. Rows cover one complete reference page each.
#[derive(Debug, Eq, PartialEq)]
pub struct CompanionIndex {
    pub skeleton: Hash,
    pub pages: BTreeMap<(NodeId, u32), CompanionLocation>,
}

impl CompanionIndex {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = 1u32.to_le_bytes().to_vec();
        out.extend(self.skeleton.0);
        out.extend(u32_size(self.pages.len())?.to_le_bytes());
        for (&(node, page), location) in &self.pages {
            out.extend(node.to_le_bytes());
            out.extend(page.to_le_bytes());
            out.extend(location.segment.0);
            out.extend(location.digest.0);
            out.extend(location.range.block.to_le_bytes());
            out.extend(location.range.offset.to_le_bytes());
            out.extend(location.range.length.to_le_bytes());
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        if r.u32()? != 1 {
            return Err(RecordError::Format("unsupported companion index"));
        }
        let skeleton = Hash(r.array()?);
        let count = index(u64::from(r.u32()?))?;
        if count.checked_mul(92) != Some(r.len()) {
            return Err(RecordError::Format("invalid companion directory length"));
        }
        let mut pages = BTreeMap::new();
        for _ in 0..count {
            let key = (r.u32()?, r.u32()?);
            if pages.last_key_value().is_some_and(|(last, _)| *last >= key) {
                return Err(RecordError::Format("unordered companion directory"));
            }
            pages.insert(
                key,
                CompanionLocation {
                    segment: Hash(r.array()?),
                    digest: Hash(r.array()?),
                    range: PackedBlob { block: r.u32()?, offset: r.u64()?, length: r.u64()? },
                },
            );
        }
        r.finish()?;
        Ok(Self { skeleton, pages })
    }
}

/// Keep the record and its scoped companion directory together for the lifetime of a read.
pub struct StoredGraph<'s, 'a> {
    pub(super) source: &'s Sidecar<'a>,
    pub(super) skeleton: Hash,
    graph: Graph,
    pages: BTreeMap<(NodeId, u32), CompanionLocation>,
}

impl<'a> Sidecar<'a> {
    /// Load the resident graph and optional directory, without fetching companion rows.
    pub fn load_graph(&self, limit: u64) -> Result<StoredGraph<'_, 'a>> {
        let bytes = self.block_bytes(0, limit)?;
        let graph = Graph::decode_skeleton(&bytes, limit)?;
        let mut pages = BTreeMap::new();
        if let Some(ordinal) = self.blocks().iter().position(|b| b.is(BlockKind::CompanionIndex)) {
            let remaining =
                limit.checked_sub(self.descriptor(0)?.length).ok_or(RecordError::Limit)?;
            let directory = CompanionIndex::decode(&self.block_bytes(ordinal, remaining)?)?;
            verify_hash(directory.skeleton, &bytes)?;
            for (&(node, page), location) in &directory.pages {
                let range = location.range;
                let block = index(u64::from(range.block))?;
                if !self.descriptor(block)?.is(BlockKind::PlacementCompanion)
                    || range.length == 0
                    || graph.node(node).and_then(|owner| owner.segment) != Some(location.segment)
                    || graph
                        .reference_pages(node)
                        .is_none_or(|rows| rows.binary_search_by_key(&page, |p| p.page).is_err())
                {
                    return Err(RecordError::Format("invalid companion locator"));
                }
                self.block_source(block, range.offset, range.length)?;
            }
            pages = directory.pages;
        }
        Ok(StoredGraph { source: self, skeleton: Hash::of(&bytes), graph, pages })
    }
}

impl StoredGraph<'_, '_> {
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// None means no stored route. Consult the skeleton before concluding a page has no references.
    pub fn placements(
        &self,
        node: NodeId,
        page: u32,
        segment: &Segment,
        limit: u64,
    ) -> Result<Option<Vec<Placement>>> {
        let Some(location) = self.pages.get(&(node, page)) else { return Ok(None) };
        let range = location.range;
        let bytes = self.source.block_range(
            index(u64::from(range.block))?,
            range.offset,
            range.length,
            limit,
        )?;
        verify_hash(location.digest, &bytes)?;
        self.graph.decode_placement_page(node, page, segment, &bytes).map(Some)
    }
}
