use std::fmt;

use laylark_num::Num;

use crate::{CanonicalRegion, GeomError, GeomResult, Point};

/// Limits are inclusive. Work and vertices are cumulative over the context's lifetime.
#[derive(Clone, Copy, Debug)]
pub struct GeomLimits {
    pub work: u64,
    pub vertices: u64,
    pub scratch_bytes: u64,
    pub number_bits: u64,
}

impl Default for GeomLimits {
    fn default() -> Self {
        Self {
            work: u64::MAX,
            vertices: u64::MAX,
            scratch_bytes: u64::MAX,
            number_bits: laylark_num::DEFAULT_NUMBER_BITS,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct GeomUsage {
    pub work: u64,
    /// Rectangle side events over both axes, including coincident events.
    pub rect_events: u64,
    /// Nodes examined by the rectangle coverage tree (including pruned nodes).
    pub tree_visits: u64,
    /// Cumulative logical bytes admitted for layer builds, including fallible reservations.
    pub index_build_bytes: u64,
    /// Packed R-tree node tests, including rejected nodes and both query passes.
    pub index_node_visits: u64,
    /// Input edge pairs whose closed bounding boxes intersect in a general overlay.
    pub candidate_pairs: u64,
    /// Distinct interior cuts per input edge (a crossing can cut both edges).
    pub cut_points: u64,
    /// Point slots materialized in owned geometry buffers.
    pub vertices: u64,
    pub peak_scratch_bytes: u64,
    pub max_number_bits: u64,
}

/// One per job. A denied charge leaves its counter unchanged; completed work stays charged.
#[derive(Default)]
pub struct GeomContext {
    limits: GeomLimits,
    usage: GeomUsage,
    scratch: u64,
    hook: Option<Box<dyn FnMut(GeomUsage) -> bool + Send + Sync>>,
}

impl fmt::Debug for GeomContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeomContext")
            .field("limits", &self.limits)
            .field("usage", &self.usage)
            .field("scratch", &self.scratch)
            .finish_non_exhaustive()
    }
}

fn charge(current: u64, more: u64, limit: u64, id: &'static str) -> GeomResult<u64> {
    let requested = u128::from(current) + u128::from(more);
    if requested > u128::from(limit) {
        return Err(GeomError::limit(id, requested, limit));
    }
    Ok(current + more)
}

impl GeomContext {
    pub(crate) fn candidate(&mut self) -> GeomResult<()> {
        let work = self.next_work(1)?;
        self.admit(|u| {
            u.work = work;
            u.candidate_pairs += 1;
        })
    }

    pub(crate) fn cut_point(&mut self) -> GeomResult<()> {
        let work = self.next_work(1)?;
        self.admit(|u| {
            u.work = work;
            u.cut_points += 1;
        })
    }

    pub(crate) fn rect_events(&mut self, n: u64) -> GeomResult<()> {
        let work = self.next_work(n)?;
        self.admit(|u| {
            u.work = work;
            u.rect_events += n;
        })
    }

    /// A deterministic comparison allowance for sorting or batched binary searches.
    pub(crate) fn sort_work(&mut self, n: usize, passes: u64) -> GeomResult<()> {
        let n = count(n);
        let levels = u64::from(u64::BITS - (n.max(2) - 1).leading_zeros());
        let requested = u128::from(n) * u128::from(levels) * u128::from(passes);
        let units = u64::try_from(requested)
            .map_err(|_| GeomError::limit("limit:geometry-work", requested, self.limits.work))?;
        self.work(units)
    }

    pub(crate) fn tree_visit(&mut self) -> GeomResult<()> {
        let work = self.next_work(1)?;
        self.admit(|u| {
            u.work = work;
            u.tree_visits += 1;
        })
    }

    pub(crate) fn index_visit(&mut self) -> GeomResult<()> {
        let work = self.next_work(1)?;
        self.admit(|u| {
            u.work = work;
            u.index_node_visits += 1;
        })
    }

    pub(crate) fn index_build(&mut self, bytes: u64) -> GeomResult<()> {
        let total =
            charge(self.usage.index_build_bytes, bytes, u64::MAX, "limit:geometry-capacity")?;
        self.admit(|u| u.index_build_bytes = total)
    }

    /// Extend the current scratch scope before acquiring more temporary slots.
    pub(crate) fn scratch_items(&mut self, n: usize, slot_bytes: u64) -> GeomResult<()> {
        self.scratch_count(count(n), slot_bytes)
    }

    /// A shared forest can denote more logical inputs than fit in a target pointer.
    pub(crate) fn scratch_count(&mut self, n: u64, slot_bytes: u64) -> GeomResult<()> {
        let requested = u128::from(self.scratch) + u128::from(n) * u128::from(slot_bytes);
        if requested > u128::from(self.limits.scratch_bytes) {
            return Err(GeomError::limit(
                "limit:geometry-scratch",
                requested,
                self.limits.scratch_bytes,
            ));
        }
        self.set_scratch(u64::try_from(requested).expect("admitted u64 scratch reservation"))
    }

    /// A size is unrepresentable or a fallible workspace allocation failed.
    pub(crate) fn capacity_error() -> GeomError {
        GeomError::resource(
            "limit:geometry-capacity",
            "geometry workspace exceeds available capacity",
        )
    }

    pub fn new(limits: GeomLimits) -> Self {
        Self { limits, ..Self::default() }
    }

    /// Consult the caller before admitting a logical charge. The hook receives the proposed
    /// cumulative usage. Returning false rejects this charge and raises a resource abort.
    pub fn with_budget_hook(
        limits: GeomLimits,
        hook: impl FnMut(GeomUsage) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self { hook: Some(Box::new(hook)), ..Self::new(limits) }
    }

    fn admit(&mut self, change: impl FnOnce(&mut GeomUsage)) -> GeomResult<()> {
        if let Some(hook) = &mut self.hook {
            let mut proposed = self.usage;
            change(&mut proposed);
            if !hook(proposed) {
                return Err(GeomError::resource(
                    "limit:geometry-budget",
                    "caller declined geometry resource charge",
                ));
            }
            self.usage = proposed;
        } else {
            change(&mut self.usage);
        }
        Ok(())
    }

    pub fn limits(&self) -> GeomLimits {
        self.limits
    }

    pub fn usage(&self) -> GeomUsage {
        self.usage
    }

    pub fn work(&mut self, units: u64) -> GeomResult<()> {
        let work = self.next_work(units)?;
        self.admit(|u| u.work = work)
    }

    fn next_work(&self, units: u64) -> GeomResult<u64> {
        charge(self.usage.work, units, self.limits.work, "limit:geometry-work")
    }

    pub fn vertices(&mut self, count: u64) -> GeomResult<()> {
        let vertices =
            charge(self.usage.vertices, count, self.limits.vertices, "limit:geometry-vertices")?;
        self.admit(|u| u.vertices = vertices)
    }

    /// Reserve fixed logical bytes for the duration of an operation, including nested calls.
    pub fn with_scratch<T>(
        &mut self,
        bytes: u64,
        op: impl FnOnce(&mut Self) -> GeomResult<T>,
    ) -> GeomResult<T> {
        let previous = self.scratch;
        self.set_scratch(charge(
            previous,
            bytes,
            self.limits.scratch_bytes,
            "limit:geometry-scratch",
        )?)?;
        let result = op(self);
        self.scratch = previous;
        result
    }

    fn set_scratch(&mut self, live: u64) -> GeomResult<()> {
        if live > self.usage.peak_scratch_bytes {
            self.admit(|u| u.peak_scratch_bytes = live)?;
        }
        self.scratch = live;
        Ok(())
    }

    pub(crate) fn bits(&mut self, bits: u64) -> GeomResult<()> {
        if bits > self.limits.number_bits {
            return Err(GeomError::limit(
                "limit:number-size",
                u128::from(bits),
                self.limits.number_bits,
            ));
        }
        self.temporary_bits(bits)
    }

    /// Section 9.24. Call only after checking the source and parameters. The sweep
    /// reuses predicates that validate their operands, including temporary vertices.
    /// Keep every other budget and the peak hook active, then check all surviving rings.
    pub(crate) fn with_temporary_contours(
        &mut self,
        sweep: impl FnOnce(&mut Self) -> GeomResult<CanonicalRegion>,
    ) -> GeomResult<CanonicalRegion> {
        let result = self.with_temporary_numbers(sweep)?;
        result.check(self)?;
        Ok(result)
    }

    /// Operands must already be admitted. Only an internal value or a predicate
    /// may leave this scope without another check of its numeric fields.
    pub(crate) fn with_temporary_numbers<T>(
        &mut self,
        op: impl FnOnce(&mut Self) -> GeomResult<T>,
    ) -> GeomResult<T> {
        struct Restore<'a> {
            ctx: &'a mut GeomContext,
            bits: u64,
        }
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.ctx.limits.number_bits = self.bits;
            }
        }
        let bits = std::mem::replace(&mut self.limits.number_bits, u64::MAX);
        let guard = Restore { ctx: self, bits };
        op(guard.ctx)
    }

    // Exact internal arithmetic may widen before cancellation. Keep the usage hook informed.
    pub(crate) fn temporary(&mut self, value: Num) -> GeomResult<Num> {
        self.temporary_bits(value.bit_size())?;
        Ok(value)
    }

    pub(crate) fn temporary_bits(&mut self, bits: u64) -> GeomResult<()> {
        if bits > self.usage.max_number_bits {
            self.admit(|u| u.max_number_bits = bits)?;
        }
        Ok(())
    }

    pub(crate) fn number(&mut self, value: Num) -> GeomResult<Num> {
        self.bits(value.bit_size())?;
        Ok(value)
    }

    pub fn point(&mut self, p: &Point) -> GeomResult<()> {
        self.bits(p.x.bit_size())?;
        self.bits(p.y.bit_size())
    }

    pub(crate) fn points(&mut self, points: &[Point]) -> GeomResult<()> {
        self.work(count(points.len()))?;
        for p in points {
            self.point(p)?;
        }
        Ok(())
    }
}

pub(crate) fn count(len: usize) -> u64 {
    u64::try_from(len).expect("addressable length fits u64 on supported targets")
}
