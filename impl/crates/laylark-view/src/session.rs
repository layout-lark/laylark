//! I-07 state machine. Publication is the only operation that exposes staged frames.
pub mod control;
mod protocol;
mod report;
mod schedule;
mod source;
pub use source::SourceFile;
mod transaction;
pub use protocol::*;
pub use schedule::*;
pub use transaction::{Batch, Frame, Transaction};

use crate::{
    Error, Result,
    budget::{Budget, Class, Usage},
};
use laylark_record::{
    cache::Pressure,
    display::{DisplayBlock, VerifiedInputs},
};

pub struct Session<'a> {
    budget: &'a Budget<'a>,
    negotiated: Negotiated,
    viewport: Viewport,
    stamp: Stamp,
    last_request: u64,
    pending: Option<crate::query::Ticket>,
    last_tx: u64,
    active: Option<Transaction<'a>>,
}

impl<'a> Session<'a> {
    pub fn open(
        budget: &'a Budget<'a>,
        viewport: Viewport,
        local: Offer,
        peer: Offer,
        trusted: VerifiedInputs,
    ) -> Result<Self> {
        viewport.validate()?;
        Ok(Self {
            budget,
            viewport,
            negotiated: local.negotiate(peer, trusted)?,
            stamp: Stamp { revision: 1, view: 1 },
            last_request: 0,
            pending: None,
            last_tx: 0,
            active: None,
        })
    }

    pub fn negotiated(&self) -> Negotiated {
        self.negotiated
    }
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Host supplies unpinned batches in eviction order. A changed grid invalidates
    /// device boxes, so a previous view needs a fresh visibility decision by its owner.
    pub fn evict_offscreen(&self, batches: &mut [Option<Batch<'a>>], need: u64) -> u64 {
        let mut freed = 0u64;
        for slot in batches {
            if freed >= need {
                break;
            }
            let Some(batch) = slot else { continue };
            let b = batch.begin.scope.covered_box;
            let viewport = self.viewport.device_box;
            if batch.begin.key.stamp == self.stamp
                && !self.viewport.grid.halo
                && (0..2).any(|i| b.max[i] <= viewport.min[i] || b.min[i] >= viewport.max[i])
            {
                let before = self.budget.charged(Class::Display);
                *slot = None;
                freed += before - self.budget.charged(Class::Display);
            }
        }
        freed
    }

    pub fn view(&mut self, viewport: Viewport) -> Result<Stamp> {
        viewport.validate()?;
        self.stamp.view = next(self.stamp.view)?;
        self.pending = None;
        self.active = None;
        self.viewport = viewport;
        Ok(self.stamp)
    }

    pub fn invalidate<'c>(
        &mut self,
        changes: &'c [Change],
        trusted: VerifiedInputs,
    ) -> Result<Invalidation<'c>> {
        if changes.windows(2).any(|w| w[0].node >= w[1].node) {
            return Err(Error::Protocol("unordered revision changes"));
        }
        self.stamp.revision = next(self.stamp.revision)?;
        self.pending = None;
        self.active = None;
        self.negotiated.electrical = trusted.capabilities(self.negotiated.available);
        Ok(Invalidation { stamp: self.stamp, changes, electrical: self.negotiated.electrical })
    }

    pub fn update_budget(&mut self, usage: Usage, credit: u64) -> Result<Pressure> {
        let pressure = self.budget.update(usage)?;
        self.viewport.credit = credit;
        if let Some(tx) = &mut self.active {
            tx.credit = credit;
        }
        Ok(pressure)
    }

    pub fn begin(&mut self, begin: Begin) -> Result<()> {
        let tx = self.prepare(begin)?;
        self.activate(tx);
        Ok(())
    }

    /// Producer only. Keep the intent private until finish returns the
    /// winning batch. Both receive paths keep their original scope.
    pub fn begin_private(&mut self, begin: Begin) -> Result<()> {
        let mut tx = self.prepare(begin)?;
        tx.private = true;
        self.activate(tx);
        Ok(())
    }

    pub fn begin_json(&mut self, value: &laylark_record::sidecar::Json) -> Result<()> {
        let control::DecodedBegin { begin, preview, retained_pages: rows } =
            control::decode_begin(value)?;
        // Even a temporary reservation can evict L2 entries.
        let mut tx = self.prepare(begin)?;
        tx.preview = preview;
        if !rows.is_empty() {
            let _lease = self.budget.reserve(
                Class::Scratch,
                crate::size(rows.len())?.checked_mul(40).ok_or(Error::Reduce)?,
            )?;
            let mut retained = crate::buffer(rows.len())?;
            for row in rows {
                retained.push(control::retained_page(row)?);
            }
            tx.retain_pages(&retained)?;
        }
        self.activate(tx);
        Ok(())
    }

    fn prepare(&self, begin: Begin) -> Result<Transaction<'a>> {
        if begin.key.stamp != self.stamp
            || begin.key.request <= self.last_request
            || begin.key.tx_id <= self.last_tx
        {
            return Err(Error::Stale);
        }
        if self.active.is_some() {
            return Err(Error::Backpressure);
        }
        Transaction::new(self.budget, self.negotiated, self.viewport, begin)
    }

    fn activate(&mut self, tx: Transaction<'a>) {
        self.last_request = tx.key().request;
        self.last_tx = tx.key().tx_id;
        self.active = Some(tx);
    }

    /// A new query supersedes the previous two-step request. Transfers are independent.
    pub fn start_query(&mut self, ticket: crate::query::Ticket) -> Result<()> {
        if ticket.stamp != self.stamp || ticket.request <= self.last_request {
            return Err(Error::Stale);
        }
        if ticket.group != 0 && !self.negotiated.filter_groups {
            return Err(Error::Protocol("unnegotiated group"));
        }
        self.last_request = ticket.request;
        self.pending = Some(ticket);
        Ok(())
    }

    /// Publish a synchronous ticket only when the adapter accepts the
    /// request. A rejected lookup must not supersede an outstanding ticket
    /// or consume the next display request ID.
    pub fn with_query<T>(
        &mut self,
        ticket: crate::query::Ticket,
        run: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        let previous = (self.last_request, self.pending);
        self.start_query(ticket)?;
        let result = run(self);
        if result.is_err() {
            (self.last_request, self.pending) = previous;
        } else {
            self.pending = None;
        }
        result
    }

    pub fn query<'s>(
        &'s self,
        ticket: crate::query::Ticket,
        record: crate::query::Snapshot<'s>,
    ) -> Result<crate::query::Query<'s>> {
        if self.pending != Some(ticket) || ticket.stamp.revision != record.revision {
            return Err(Error::Stale);
        }
        Ok(crate::query::Query { ticket, record, budget: self.budget })
    }

    pub fn cancel_query(&mut self, ticket: crate::query::Ticket) -> Result<()> {
        if self.pending != Some(ticket) {
            return Err(Error::Stale);
        }
        self.pending = None;
        Ok(())
    }

    fn current(&mut self, key: Key) -> Result<&mut Transaction<'a>> {
        self.active.as_mut().filter(|tx| tx.begin.key == key).ok_or(Error::Stale)
    }

    pub fn stage(&mut self, key: Key, sequence: u64, frame: DisplayBlock<'_>) -> Result<()> {
        self.current(key)?.stage(sequence, frame)
    }

    pub fn transaction(&mut self, key: Key) -> Result<&mut Transaction<'a>> {
        self.current(key)
    }

    /// Restart a private producer attempt before sending tx_begin. Discard every
    /// staged frame and preserve the accepted key, region and filter.
    pub fn retry_tiles(&mut self, key: Key, plane_mask: u16, step: u32) -> Result<()> {
        let active = self.current(key)?;
        if !active.private {
            return Err(Error::Protocol("received transaction cannot retry"));
        }
        let mut begin = active.begin;
        let compatible = match begin.scope.target {
            Target::Page { .. } => false,
            Target::Vectors => plane_mask & BASE_PLANES == BASE_PLANES,
            Target::Tiles { plane_mask: old } => old == plane_mask,
        };
        if !compatible || begin.expected.is_some() || step < begin.scope.step {
            return Err(Error::Protocol("invalid private retry"));
        }
        begin.scope.target = Target::Tiles { plane_mask };
        begin.scope.step = step;
        let mut tx = Transaction::new(self.budget, self.negotiated, self.viewport, begin)?;
        tx.private = true;
        self.active = Some(tx);
        Ok(())
    }

    pub fn cancel(&mut self, key: Key) -> Result<Cancelled> {
        self.current(key)?;
        self.active = None;
        Ok(Cancelled { key })
    }

    /// A partial end is terminal and cannot publish a prefix. Older batches remain host-owned.
    pub fn finish(&mut self, key: Key, end: End) -> Result<Batch<'a>> {
        self.current(key)?;
        let tx = self.active.take().ok_or(Error::Stale)?;
        tx.finish(end)
    }
}

fn next(current: u64) -> Result<u64> {
    current.checked_add(1).ok_or(Error::Protocol("session sequence exhausted"))
}
