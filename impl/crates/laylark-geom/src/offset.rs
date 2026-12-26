//! Axis-aligned rectangular Minkowski offsets (spec 6.4.5). A swept edge is the convex
//! hull of its two endpoints translated by the four box corners, including one-axis offsets.
use crate::overlay::{self, Rule};
use crate::{Box2, GeomContext, GeomError, GeomResult, Point, Region, exact::cross_wide as cross};
use laylark_diag::{Diagnostic, Value, codes};
use laylark_num::Num;

fn parameters(ctx: &mut GeomContext, dx: &Num, dy: &Num) -> GeomResult<()> {
    ctx.work(1)?;
    ctx.bits(dx.bit_size())?;
    ctx.bits(dy.bit_size())?;
    if dx.is_negative() || dy.is_negative() {
        return Err(GeomError::invalid(codes::E6_5, "offset distances must be nonnegative"));
    }
    Ok(())
}

impl Box2 {
    fn bad_offset(&self, dx: &Num, dy: &Num, message: &str) -> GeomError {
        let point = |p: &Point| Value::List(vec![(&p.x).into(), (&p.y).into()]);
        let bounds = Value::List(vec![point(self.lower_left()), point(self.upper_right())]);
        GeomError::Diagnostic(Box::new(
            Diagnostic::error(codes::E6_8, message)
                .with_extra("box", bounds)
                .with_extra("dx", dx)
                .with_extra("dy", dy),
        ))
    }
    fn offset_box(
        &self,
        ctx: &mut GeomContext,
        dx: &Num,
        dy: &Num,
        grow: bool,
    ) -> GeomResult<Self> {
        ctx.point(self.lower_left())?;
        ctx.point(self.upper_right())?;
        ctx.bits(dx.bit_size())?;
        ctx.bits(dy.bit_size())?;
        if self.is_degenerate() {
            return Err(self.bad_offset(dx, dy, "offset of a zero-area box"));
        }
        parameters(ctx, dx, dy)?;
        // A shrink can cross the opposite side. Only a surviving box has result
        // coordinates to validate, which Box2::new does after the collapse test.
        let measure = if grow { GeomContext::number } else { GeomContext::temporary };
        let shift = |ctx: &mut GeomContext, p: &Point, add: bool| -> GeomResult<Point> {
            if add {
                Ok(Point::new(measure(ctx, &p.x + dx)?, measure(ctx, &p.y + dy)?))
            } else {
                Ok(Point::new(measure(ctx, &p.x - dx)?, measure(ctx, &p.y - dy)?))
            }
        };
        let lo = shift(ctx, self.lower_left(), !grow)?;
        let hi = shift(ctx, self.upper_right(), grow)?;
        if lo.x >= hi.x || lo.y >= hi.y {
            return Err(self.bad_offset(dx, dy, "shrink leaves no positive-area box"));
        }
        Self::new(ctx, lo, hi)
    }
    pub fn grow(&self, ctx: &mut GeomContext, dx: &Num, dy: Option<&Num>) -> GeomResult<Self> {
        self.offset_box(ctx, dx, dy.unwrap_or(dx), true)
    }
    pub fn shrink(&self, ctx: &mut GeomContext, dx: &Num, dy: Option<&Num>) -> GeomResult<Self> {
        self.offset_box(ctx, dx, dy.unwrap_or(dx), false)
    }
}

fn half_hull<'a>(
    ctx: &mut GeomContext,
    points: impl Iterator<Item = &'a Point>,
) -> GeomResult<Vec<Point>> {
    let mut hull = Vec::new();
    for p in points {
        while hull.len() >= 2 {
            let n = hull.len();
            if cross(ctx, &hull[n - 2], &hull[n - 1], p)?.is_positive() {
                break;
            }
            hull.pop();
        }
        hull.push(p.clone());
    }
    hull.pop();
    Ok(hull)
}

fn swept(
    ctx: &mut GeomContext,
    a: &Point,
    b: &Point,
    dx: &Num,
    dy: &Num,
) -> GeomResult<Vec<Point>> {
    let mut candidates = Vec::with_capacity(8);
    for p in [a, b] {
        let xs = [ctx.number(&p.x - dx)?, ctx.number(&p.x + dx)?];
        let ys = [ctx.number(&p.y - dy)?, ctx.number(&p.y + dy)?];
        for x in &xs {
            for y in &ys {
                candidates.push(Point::new(x.clone(), y.clone()));
            }
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    let mut hull = half_hull(ctx, candidates.iter())?;
    hull.extend(half_hull(ctx, candidates.iter().rev())?);
    Ok(hull)
}

impl Region {
    fn offset(&self, ctx: &mut GeomContext, dx: &Num, dy: &Num, grow: bool) -> GeomResult<Self> {
        parameters(ctx, dx, dy)?;
        if dx.is_zero() && dy.is_zero() {
            if !grow {
                // The input may have been built with a more permissive context.
                self.contours(ctx)?;
            }
            return Ok(self.clone());
        }
        if self.is_empty(ctx)? {
            return Ok(self.clone());
        }
        if grow && let Some(batch) = self.grow_batch(ctx, dx, dy)? {
            return Ok(batch);
        }
        let c = self.contours(ctx)?;
        let sweep = |ctx: &mut GeomContext| {
            let mut bands = Vec::new();
            for (a, b) in c.edges() {
                ctx.scratch_items(1, 640)?;
                let hull = swept(ctx, a, b, dx, dy)?;
                if hull.len() >= 3 {
                    bands.push(hull);
                }
            }
            let input = c.rings().map(|r| (r, 0)).chain(bands.iter().map(|r| (r.as_slice(), 1)));
            let rule = if grow { Rule::Union } else { Rule::Difference };
            overlay::build(ctx, input, rule)
        };
        let result = ctx.with_scratch(0, |ctx| {
            if grow {
                sweep(ctx)
            } else {
                // The band vertices, hulls and intersections are internal to erosion.
                ctx.with_temporary_contours(sweep)
            }
        })?;
        Ok(Self::from_canonical(result))
    }
    pub fn grow(&self, ctx: &mut GeomContext, dx: &Num, dy: Option<&Num>) -> GeomResult<Self> {
        self.offset(ctx, dx, dy.unwrap_or(dx), true)
    }
    pub fn shrink(&self, ctx: &mut GeomContext, dx: &Num, dy: Option<&Num>) -> GeomResult<Self> {
        self.offset(ctx, dx, dy.unwrap_or(dx), false)
    }
}
