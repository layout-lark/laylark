//! A complete-tier request replays the same entry with fresh bindings. Keep
//! extra state only inside the requested logical call. The public boundary
//! checks every output byte before releasing any of these rows.
use super::*;
use laylark_record::prov::{
    CompleteEntry, CompleteProvenance, DefaultProvenance, LoopIteration, RerunIdentity,
};

pub(crate) struct Query {
    pub(super) request: crate::TraceRequest,
    next: u64,
    pub(in crate::engine) steps: u64,
    prior: Arc<DefaultProvenance>,
    sites: BTreeSet<u64>,
    loops: Vec<Iteration>,
    bindings: Vec<(Span, Id)>,
    entries: Vec<CompleteEntry>,
    pub(crate) answer: Option<CompleteProvenance>,
}
struct Iteration {
    index: u64,
    program: Arc<Program>,
    slots: std::ops::Range<usize>,
}
impl Query {
    pub(crate) fn new(request: crate::TraceRequest, prior: Arc<DefaultProvenance>) -> Self {
        Self {
            request,
            prior,
            sites: BTreeSet::new(),
            next: 0,
            steps: 0,
            loops: vec![],
            bindings: vec![],
            entries: vec![],
            answer: None,
        }
    }
    // Use the prior, sealed interval map only as a capture filter. The fresh
    // run must authenticate both the addresses and the complete bundle.
    pub(crate) fn prepare(&mut self, budget: &mut crate::Budget<'_>) -> Result<()> {
        for row in self.prior.origins_in(self.request.elements.clone()) {
            budget.step()?;
            budget.reserve(48)?;
            self.sites.extend(row.origin.place_seq);
            for cut in self.prior.negative_for(row.elements.start) {
                budget.reserve(48)?;
                self.sites.extend(cut.source.place_seq);
            }
        }
        Ok(())
    }
    pub(in crate::engine) fn begin(&mut self) -> Result<bool> {
        self.next = self.next.checked_add(1).ok_or_else(|| limit("steps"))?;
        Ok(self.next == self.request.cold)
    }
    pub(in crate::engine) fn mark_roots(&self, mark: &mut impl FnMut(Id)) {
        for &(_, id) in &self.bindings {
            mark(id);
        }
    }
    pub(in crate::engine) fn end_iteration(&mut self) {
        if let Some(frame) = self.loops.pop() {
            self.bindings.truncate(frame.slots.start);
        }
    }
    pub(super) fn finish(
        &mut self,
        node: NodeId,
        cell: &l::FrozenCell,
        prov: &DefaultProvenance,
    ) -> Result<()> {
        let range = self.request.elements.clone();
        if self.request.node != node || range.is_empty() || range.end > cell.usage().elements {
            return Ok(());
        }
        let observed =
            RerunIdentity { segment: cell.segment().hash(), default_provenance: prov.hash()? };
        if observed != self.request.expected {
            return Ok(());
        }
        self.answer = Some(CompleteProvenance::from_rerun(
            node,
            range,
            self.request.expected,
            observed,
            std::mem::take(&mut self.entries),
        )?);
        Ok(())
    }
}
impl Engine<'_, '_> {
    pub(in crate::engine) fn capture_iteration(&mut self, index: u64) -> Result<bool> {
        if !self.run.job.active.last().is_some_and(|a| a.marks.capture) {
            return Ok(false);
        }
        let q = self.run.job.query.as_mut().ok_or_else(corrupt)?;
        if q.loops.len() == q.loops.capacity() {
            self.run.budget.reserve(64)?;
            q.loops.try_reserve_exact(1).map_err(|_| limit("memory"))?;
        }
        let start = q.bindings.len();
        q.loops.push(Iteration { index, program: self.program.clone(), slots: start..start });
        Ok(true)
    }
    // Assignment has already unpacked and promoted this leaf. Retain the
    // assigned value across rebindings, but copy its contents only at a hit.
    pub(in crate::engine) fn capture_loop_slot(&mut self, span: Span, value: Id) -> Result<()> {
        let q = self.run.job.query.as_mut().ok_or_else(corrupt)?;
        let frame = q.loops.last_mut().ok_or_else(corrupt)?;
        if q.bindings.len() == q.bindings.capacity() {
            self.run.budget.reserve(24)?;
            q.bindings.try_reserve_exact(1).map_err(|_| limit("memory"))?;
        }
        q.bindings.push((span, value));
        frame.slots.end = q.bindings.len();
        Ok(())
    }
    pub(in crate::engine) fn capture_place(&mut self, id: Id, kw: &[Kw<'_>]) -> Result<()> {
        let Some(active) = self.run.job.active.last().filter(|a| a.marks.capture) else {
            return Ok(());
        };
        let place_seq = active.sites.len() as u64;
        let q = self.run.job.query.as_mut().ok_or_else(corrupt)?;
        if !q.sites.contains(&place_seq) {
            return Ok(());
        }
        let active_loops = std::mem::take(&mut q.loops);
        let slots = std::mem::take(&mut q.bindings);
        let n = kw.len().checked_add(1).ok_or_else(|| limit("memory"))?;
        charge_n(&mut self.run.budget, n, 96)?;
        let mut args = Vec::new();
        args.try_reserve_exact(n).map_err(|_| limit("memory"))?;
        args.push(("obj".into(), id));
        args.extend(kw.iter().map(|(k, v)| (k.as_ref().to_owned(), *v)));
        let start = self.run.budget.usage.steps;
        let arguments = payload::frozen(self.run, &args, None, None)?;
        let mut loops = Vec::new();
        charge_n(&mut self.run.budget, active_loops.len(), 48)?;
        loops.try_reserve_exact(active_loops.len()).map_err(|_| limit("memory"))?;
        for frame in &active_loops {
            let leaves = slots.get(frame.slots.clone()).ok_or_else(corrupt)?;
            charge_n(&mut self.run.budget, leaves.len(), 32)?;
            let mut args = Vec::new();
            args.try_reserve_exact(leaves.len()).map_err(|_| limit("memory"))?;
            for &(span, id) in leaves {
                let name = frame
                    .program
                    .cst
                    .source()
                    .bytes()
                    .get(span.start as usize..span.end as usize)
                    .ok_or_else(corrupt)?;
                charge_n(&mut self.run.budget, name.len(), 1)?;
                args.push((std::str::from_utf8(name).map_err(|_| corrupt())?.to_owned(), id));
            }
            let bindings = payload::frozen(self.run, &args, None, None)?;
            loops.push(LoopIteration { iteration: frame.index, bindings });
        }
        let q = self.run.job.query.as_mut().ok_or_else(corrupt)?;
        q.loops = active_loops;
        q.bindings = slots;
        q.steps = q
            .steps
            .checked_add(self.run.budget.usage.steps - start)
            .ok_or_else(|| limit("steps"))?;
        q.entries.try_reserve(1).map_err(|_| limit("memory"))?;
        q.entries.push(CompleteEntry { place_seq, loops, arguments, expression_trace: None });
        Ok(())
    }
}
