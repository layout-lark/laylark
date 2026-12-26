//! Exact region measurements (6.5.3–7). Only the selected minimum needs a square root.
mod root;
pub(crate) mod segment;

pub use root::{Measure, quadratic_sign};
pub(crate) use root::{charge_grid_root, rational_root};
pub use segment::{Facing, edges_face, segment_distance_cmp, segment_distance_squared};

use crate::meter::count;
use crate::overlay::{self, Rule};
use crate::{CanonicalRegion, GeomContext, GeomResult, Region, buffer};
use laylark_num::Num;

impl Region {
    /// Minimum distance between closed point sets. Empty operands have no distance.
    pub fn min_distance(
        &self,
        ctx: &mut GeomContext,
        other: &Self,
        mode: Measure<'_>,
    ) -> GeomResult<Option<Num>> {
        mode.check(ctx)?;
        if self.is_empty(ctx)? || other.is_empty(ctx)? {
            return Ok(None);
        }
        let a = self.contours(ctx)?;
        let b = other.contours(ctx)?;
        // Includes strict containment, where even the nearest *boundary* can be far away.
        if overlay_nonempty(ctx, &a, &b, Rule::Intersection)? {
            return Ok(Some(Num::ZERO));
        }
        let mut best: Option<Num> = None;
        for first in a.edges() {
            for second in b.edges() {
                let d2 = segment::squared(ctx, first, second)?;
                if best.as_ref().is_none_or(|v| d2 < *v) {
                    best = Some(d2);
                }
            }
        }
        best.map(|d2| mode.settle(ctx, d2)).transpose()
    }

    pub fn min_width(&self, ctx: &mut GeomContext, mode: Measure<'_>) -> GeomResult<Option<Num>> {
        self.facing_minimum(ctx, mode, Facing::Inner)
    }

    pub fn min_space(&self, ctx: &mut GeomContext, mode: Measure<'_>) -> GeomResult<Option<Num>> {
        self.facing_minimum(ctx, mode, Facing::Outer)
    }

    fn facing_minimum(
        &self,
        ctx: &mut GeomContext,
        mode: Measure<'_>,
        side: Facing,
    ) -> GeomResult<Option<Num>> {
        mode.check(ctx)?;
        let c = self.contours(ctx)?;
        let best = ctx.with_scratch(0, |ctx| {
            let n = c.rings().map(<[_]>::len).sum::<usize>();
            ctx.scratch_items(n, 16)?;
            ctx.work(count(n))?;
            let mut edges = buffer::with_capacity(n)?;
            edges.extend(c.edges());
            let mut best: Option<Num> = None;
            for (i, &first) in edges.iter().enumerate() {
                for &second in &edges[i + 1..] {
                    if !edges_face(ctx, first, second, side)? {
                        continue;
                    }
                    let d2 = segment::squared(ctx, first, second)?;
                    if d2.is_zero() {
                        return Ok(Some(d2));
                    }
                    if best.as_ref().is_none_or(|v| d2 < *v) {
                        best = Some(d2);
                    }
                }
            }
            Ok(best)
        })?;
        best.map(|d2| mode.settle(ctx, d2)).transpose()
    }

    /// Containment and Euclidean boundary clearance of at least distance (6.5.6).
    pub fn encloses(
        &self,
        ctx: &mut GeomContext,
        other: &Self,
        distance: &Num,
    ) -> GeomResult<bool> {
        let limit = segment::threshold(ctx, distance)?;
        if other.is_empty(ctx)? {
            return Ok(true);
        }
        if self.is_empty(ctx)? {
            return Ok(false);
        }
        let a = self.contours(ctx)?;
        let b = other.contours(ctx)?;
        if overlay_nonempty(ctx, &b, &a, Rule::Difference)? {
            return Ok(false);
        }
        if !limit.is_zero() {
            for first in a.edges() {
                for second in b.edges() {
                    if segment::squared(ctx, first, second)? < limit {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }
}

// Both inputs have passed their caller's number limit. The constructed overlay is
// temporary; only intersection counts boundary-only contact (not a regularized difference).
fn overlay_nonempty(
    ctx: &mut GeomContext,
    a: &CanonicalRegion,
    b: &CanonicalRegion,
    rule: Rule,
) -> GeomResult<bool> {
    let rings = a.rings().map(|r| (r, 0)).chain(b.rings().map(|r| (r, 1)));
    ctx.with_temporary_numbers(|ctx| {
        let (out, contact) = overlay::analyze(ctx, rings, rule)?;
        Ok((matches!(rule, Rule::Intersection) && contact) || out.components().len() != 0)
    })
}
