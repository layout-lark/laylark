//! Rational coefficients for both rational and irrational diagonal outlines (9.3.4).
mod intersection;

use super::PathOutline;
use crate::exact::dot_wide;
use crate::{Box2, GeomContext, GeomResult, Point, quadratic_sign};
use laylark_num::Num;

/// One vertex Q = base + coefficient * sqrt(radicand).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SurdCorner {
    pub base: Point,
    pub coefficient: Point,
}

/// The four vertices in section 9.3.4 order. The shared radicand is the squared
/// length of the original segment before the endpoint extensions.
/// Only P6 exports this value. Its radicand is positive and not a rational square.
/// The internal P5 construction also uses this representation with a rational root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SurdRectangle {
    pub radicand: Num,
    pub corners: [SurdCorner; 4],
}

impl PathOutline<'_> {
    pub(super) fn diagonal(&self, ctx: &mut GeomContext) -> GeomResult<SurdRectangle> {
        let a = &self.points[0];
        let b = &self.points[self.points.len() - 1];
        let s = dot_wide(ctx, a, b, b)?;
        let x = ctx.temporary(&b.x - &a.x)?;
        let y = ctx.temporary(&b.y - &a.y)?;
        let h = self.half_width(ctx)?;
        let (begin, end) = self.extensions(&h);
        let back = -begin;
        let right = -&h;
        let mut corner = |p: &Point, along: &Num, across: &Num| -> GeomResult<SurdCorner> {
            ctx.work(1)?;
            let ax = ctx.temporary(along * &x)?;
            let ay = ctx.temporary(along * &y)?;
            let nx = ctx.temporary(across * &y)?;
            let ny = ctx.temporary(across * &x)?;
            let vx = ctx.temporary(&ax - &nx)?;
            let vy = ctx.temporary(&ay + &ny)?;
            let coefficient = Point::new(
                ctx.temporary(vx.div(&s).expect("nonzero diagonal"))?,
                ctx.temporary(vy.div(&s).expect("nonzero diagonal"))?,
            );
            Ok(SurdCorner { base: p.clone(), coefficient })
        };
        let corners = [
            corner(a, &back, &right)?,
            corner(b, end, &right)?,
            corner(b, end, &h)?,
            corner(a, &back, &h)?,
        ];
        Ok(SurdRectangle { radicand: s, corners })
    }
}

impl SurdRectangle {
    // Private to the P6 bbox branch: classification proved sqrt(s) irrational.
    // Keep this check independent of the job's work and peak-bit counters.
    pub(super) fn bounds(&self, ctx: &mut GeomContext, g: &Num) -> GeomResult<Box2> {
        debug_assert!(
            self.radicand.is_positive()
                && crate::measure::rational_root(&mut GeomContext::default(), &self.radicand)
                    .is_ok_and(|root| root.is_none())
        );
        let (lo, hi) = ctx.with_temporary_numbers(|ctx| {
            let bounds = |ctx: &mut GeomContext, q: &SurdCorner| -> GeomResult<(Point, Point)> {
                let (x0, x1) = bracket(ctx, &q.base.x, &q.coefficient.x, &self.radicand, g)?;
                let (y0, y1) = bracket(ctx, &q.base.y, &q.coefficient.y, &self.radicand, g)?;
                Ok((Point::new(x0, y0), Point::new(x1, y1)))
            };
            let (mut lo, mut hi) = bounds(ctx, &self.corners[0])?;
            for q in &self.corners[1..] {
                let (a, b) = bounds(ctx, q)?;
                lo.x = lo.x.min(a.x);
                lo.y = lo.y.min(a.y);
                hi.x = hi.x.max(b.x);
                hi.y = hi.y.max(b.y);
            }
            Ok((lo, hi))
        })?;
        Box2::new(ctx, lo, hi)
    }
}

// floor(r + b√s) differs from floor(r) + floor(b√s) by at most one grid step.
// One sign test handles the carry, even after severe cancellation. P6 has irrational
// √s, so only b = 0 can give an exact grid point.
fn bracket(ctx: &mut GeomContext, r: &Num, b: &Num, s: &Num, g: &Num) -> GeomResult<(Num, Num)> {
    ctx.work(1)?;
    let base = ctx.temporary(r.floor_to(g).expect("positive grid"))?;
    if b.is_zero() {
        return Ok((base, ctx.temporary(r.ceil_to(g).expect("positive grid"))?));
    }
    let bb = ctx.temporary(b * b)?;
    let d2 = ctx.temporary(&bb * s)?;
    crate::measure::charge_grid_root(ctx, &d2, g)?;
    let offset = ctx.temporary(if b.is_negative() {
        d2.sqrt_ceil_to(g).expect("valid grid and square").neg()
    } else {
        d2.sqrt_floor_to(g).expect("valid grid and square")
    })?;
    let lo = ctx.temporary(&base + &offset)?;
    let next = ctx.temporary(&lo + g)?;
    if quadratic_sign(ctx, &(r - &next), b, s)? > 0 {
        let upper = ctx.temporary(&next + g)?;
        Ok((next, upper))
    } else {
        Ok((lo, next))
    }
}
