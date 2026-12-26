use super::*;
mod attempt;
mod grid;

#[must_use]
pub struct Run<'e, 's, 'a> {
    engine: &'e mut Engine<'a>,
    plan: Plan<'s>,
    report: Report,
    stats: Stats,
    left: u64,
    digest: Hash,
    checked: usize,
    cacheable: bool,
    part: usize,
    origin: Point,
    raster: Option<Raster<'a>>,
    pending: cache::Cache<'a>,
    closed: bool,
    fixed_count: bool,
}

impl<'e, 's, 'a> Run<'e, 's, 'a> {
    pub(super) fn start(
        engine: &'e mut Engine<'a>,
        mut begin: Begin,
        plan: Plan<'s>,
    ) -> Result<Self> {
        if begin.key.stamp != engine.session.stamp() {
            return Err(Error::Stale);
        }
        let mut left = plan.work;
        charge(&mut left, 1)?;
        charge(&mut left, size(plan.steps.len())?)?;
        let scope = &mut begin.scope;
        if plan.steps.first() == Some(&0)
            || plan.steps.windows(2).any(|p| p[0] >= p[1])
            || plan.tile_samples.iter().any(|v| *v == 0 || *v > 512)
            || (plan.preview.is_some() && !matches!(scope.target, Target::Tiles { .. }))
        {
            return Err(BAD);
        }
        let mut reason = Reason::Vector;
        let offered = engine.session.negotiated();
        if scope.target == Target::Vectors
            && (plan.admission == Admission::Bitmap || offered.vectors != VECTOR_KINDS)
        {
            if begin.expected.is_some() || scope.step != 1 {
                return Err(BAD);
            }
            reason = if plan.admission == Admission::Bitmap {
                Reason::CacheBypass
            } else {
                Reason::Unsupported
            };
            scope.target = Target::Tiles { plane_mask: BASE_PLANES };
            scope.step = grid::candidate(*scope, plan.steps, 0)?.ok_or(Error::Reduce)?;
        }
        if let Target::Page { node, page, .. } = scope.target
            && (plan.parts.len() != 1
                || !matches!(plan.parts[0].page(),Some(p) if p.node==node && p.page==page))
        {
            return Err(BAD);
        }
        if matches!(scope.target, Target::Tiles { .. }) {
            grid::validate(*scope)?;
            if reason == Reason::Vector {
                reason = Reason::CacheBypass;
            }
        }
        let report = Report { key: begin.key, scope: *scope, reason, complete: false };
        engine.session.begin_private(begin)?;
        Ok(Self {
            engine,
            plan,
            report,
            stats: Stats::default(),
            left,
            digest: plan.content,
            checked: 0,
            cacheable: true,
            part: 0,
            origin: report.scope.covered_box.min,
            raster: None,
            pending: Default::default(),
            closed: false,
            fixed_count: begin.expected.is_some(),
        })
    }
    pub fn report(&self) -> Report {
        self.report
    }
    pub fn stats(&self) -> Stats {
        self.stats
    }
    pub fn remaining_work(&self) -> u64 {
        self.left
    }

    fn release(&mut self) {
        self.raster = None;
        self.pending = Default::default();
        self.closed = true;
    }
    pub fn cancel(&mut self, key: Key) -> Result<Cancelled> {
        if self.closed || key != self.report.key {
            return Err(Error::Stale);
        }
        let event = self.engine.session.cancel(key)?;
        self.release();
        Ok(event)
    }
    pub fn control(&mut self, json: &Json) -> Result<Event<'a>> {
        if self.closed {
            return Err(Error::Stale);
        }
        match control::decode(json)? {
            control::Command::View(v) => {
                let stamp = self.engine.session.view(v)?;
                self.release();
                Ok(Event::View(stamp))
            }
            control::Command::Budget(u, c) => {
                Ok(Event::Budget(self.engine.session.update_budget(u, c)?))
            }
            control::Command::Cancel(k) => self.cancel(k).map(Event::Cancelled),
            _ => Err(BAD),
        }
    }

    /// One manifest row, source contribution, tile encode, retry or commit.
    /// Missing inputs pause in place. Other failures close the private attempt.
    pub fn advance(&mut self, key: Key, store: &dyn Store) -> Result<Progress<'a>> {
        if self.closed || key != self.report.key || key.stamp != self.engine.session.stamp() {
            return Err(Error::Stale);
        }
        let result = match self.tick(store) {
            Err(e) if self.closed => Err(e),
            Ok(v) => return Ok(v),
            Err(Error::Need(n)) => {
                self.report.reason = Reason::Missing;
                return Ok(Progress::Missing(n));
            }
            Err(Error::Unsupported { .. }) if self.report.scope.target == Target::Vectors => {
                self.retry(Reason::Precision)
            }
            Err(Error::MissingBlob(h)) => Err(Error::Need(Need::Blob(h))),
            Err(Error::Backpressure) => self.retry(Reason::Credit),
            Err(Error::Reduce | Error::Capacity) => self.retry(Reason::Memory),
            Err(e) => Err(e),
        };
        if result.is_err() {
            let _ = self.engine.session.cancel(key);
            self.release();
        }
        result
    }

    fn retry(&mut self, reason: Reason) -> Result<Progress<'a>> {
        let s = self.report.scope;
        self.report.reason = reason;
        if self.fixed_count
            || matches!(s.target, Target::Page { .. })
            || self.plan.preview.is_some()
        {
            return Err(if reason == Reason::Credit { Error::Backpressure } else { Error::Reduce });
        }
        charge(&mut self.left, 1)?;
        self.raster = None;
        let mut freed = 0;
        if reason == Reason::Memory {
            freed = self.engine.cache.evict(self.report.key.stamp, self.engine.session.viewport());
            self.stats.evictions += freed;
        }
        self.pending = Default::default();
        let mask = match s.target {
            Target::Tiles { plane_mask } => plane_mask,
            _ => BASE_PLANES,
        };
        if self.engine.session.negotiated().planes & mask != mask {
            return Err(Error::Reduce);
        }
        let step = if freed > 0 && matches!(s.target, Target::Tiles { .. }) {
            s.step
        } else {
            charge(&mut self.left, size(self.plan.steps.len())?)?;
            let after = if s.target == Target::Vectors { 0 } else { s.step };
            grid::candidate(s, self.plan.steps, after)?.ok_or(Error::Reduce)?
        };
        self.engine.session.retry_tiles(self.report.key, mask, step)?;
        self.report.scope = Scope { target: Target::Tiles { plane_mask: mask }, step, ..s };
        self.stats.retries += 1;
        self.stats.tiles = 0;
        self.origin = s.covered_box.min;
        self.part = 0;
        Ok(Progress::Retry(self.report))
    }
}

impl Drop for Run<'_, '_, '_> {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.engine.session.cancel(self.report.key);
        }
    }
}
