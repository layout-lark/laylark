//! Revision-bound, read-only operations. Hosts supply immutable, verified inventory.
mod delta;
mod exact;
mod pick;
mod source;
mod wire;

pub use delta::*;
pub use exact::*;
pub use pick::*;
pub use source::*;

use crate::{
    Error, Result,
    budget::{Budget, Class, InputBytes},
    session::Stamp,
    size,
    traverse::Inventory,
};
use laylark_record::{
    Hash, Segment,
    graph::{Graph, NodeId, NodeView, Placement},
    prov::DefaultProvenance,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    pub stamp: Stamp,
    pub request: u64,
    pub group: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Need {
    Segment(NodeId, Option<Hash>),
    Page(NodeId, u32, Hash),
    Companion(NodeId, u32),
    Blob(Hash),
    Default(NodeId),
    Complete(Occurrence, u64),
    Routes,
    Identities,
}

/// Addresses and verified provenance refer to the same revision as the graph.
/// The host retains the corresponding leases until the query returns.
pub trait Store: Inventory {
    fn pin_name(&self, _owner: Occurrence, _ordinal: u64) -> Option<&str> {
        None
    }
    fn complete(&self, _owner: Occurrence, _ordinal: u64) -> Option<InputBytes<'_>> {
        None
    }
    /// Group zero is unfiltered. Other groups need the view's immutable filter.
    fn visible(
        &self,
        group: u32,
        _node: NodeId,
        _path: &[Step],
        _layer: laylark_record::Layer,
    ) -> Result<bool> {
        if group == 0 { Ok(true) } else { Err(Error::Unavailable("missing filter definition")) }
    }
    fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>>;
    /// Certified per-layer summary for immutable `(segment, page_hash)`, when the host has already
    /// run `Segment::validate_page` on the bytes returned by `bytes(page_hash)` against `segment`.
    fn verified_page_summary(
        &self,
        _segment: Hash,
        _page_hash: Hash,
    ) -> Option<&laylark_record::PageSummary> {
        None
    }
    fn origins(&self, _node: NodeId) -> Option<(&DefaultProvenance, Hash)> {
        None
    }
    /// Map an own-segment ordinal in `segment` (for `node`) to `node`'s physical GDS ordinal
    /// for `DefaultProvenance` lookup (accounting for virtual flattens and `flat_segment` skips).
    fn gds_ordinal(&self, _node: NodeId, _segment: Hash, own_ordinal: u64) -> u64 {
        own_ordinal
    }
}

#[derive(Clone, Copy)]
pub struct Snapshot<'a> {
    pub revision: u64,
    pub skeleton: Hash,
    pub graph: &'a Graph,
    pub store: &'a dyn Store,
}

pub struct Query<'a> {
    pub(crate) ticket: Ticket,
    pub(crate) record: Snapshot<'a>,
    pub(crate) budget: &'a Budget<'a>,
}

fn index(n: u32) -> Result<usize> {
    usize::try_from(n).map_err(|_| Error::Capacity)
}
fn consume(work: &mut u64, n: u64) -> Result<()> {
    *work = work.checked_sub(n).ok_or(Error::Reduce)?;
    Ok(())
}
fn id(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| Error::Capacity)
}

impl<'a> Query<'a> {
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }

    fn node(&self, node: NodeId) -> Result<NodeView<'a>> {
        self.record.graph.node(node).ok_or(Error::Protocol("unknown node"))
    }
    fn segment(&self, node: NodeId) -> Result<&'a Segment> {
        let address = self.node(node)?.segment;
        let segment = address
            .and_then(|h| self.record.store.segment(node, h))
            .ok_or(Error::Need(Need::Segment(node, address)))?;
        if Some(segment.hash()) != address {
            return Err(Error::Stale);
        }
        Ok(segment)
    }

    fn companion(&self, node: NodeId, page: u32, count: u64) -> Result<&'a [Placement]> {
        self.metered_companion(node, page, count, |_| Ok(()))
    }

    fn metered_companion(
        &self,
        node: NodeId,
        page: u32,
        count: u64,
        charge: impl FnOnce(u64) -> Result<()>,
    ) -> Result<&'a [Placement]> {
        let rows = self
            .record
            .store
            .companion(node, page)
            .ok_or(Error::Need(Need::Companion(node, page)))?;
        charge(count)?;
        if size(rows.len())? != count
            || rows.iter().any(|r| {
                !matches!(r.elements,
            laylark_record::graph::PlacementElements::Reference {page:id,..} if id==page)
            })
        {
            return Err(Error::Protocol("invalid companion"));
        }
        Ok(rows)
    }

    fn page(
        &self,
        node: NodeId,
        segment: &'a Segment,
        page: u32,
        work: &mut u64,
    ) -> Result<DecodedPage<'a>> {
        let i = index(page)?;
        let entry = segment.directory().get(i).ok_or(Error::Protocol("invalid page"))?;
        let hash = entry.hash;
        let bytes = self
            .record
            .store
            .bytes(hash)
            .ok_or(Error::Need(Need::Page(node, page, hash)))?
            .read(self.budget)?;
        // W25 validates all columns on open, including rows hidden by a filter.
        consume(work, entry.element_count)?;
        let lease = self.budget.reserve(Class::Decoded, size(bytes.len())?)?;
        Ok(DecodedPage { page: segment.open_page(i, bytes)?, _lease: lease })
    }
}

struct DecodedPage<'a> {
    page: laylark_record::Page<'a>,
    _lease: crate::budget::Lease<'a>,
}
