//! Exact segment witnesses and unnormalized projections for Appendix B.2.
use crate::exact::{cross_wide, dot_wide};
use crate::{GeomContext, GeomResult, Point, SegmentIntersection, intersect_segments};
use laylark_num::Num;

type Edge<'a> = (&'a Point, &'a Point);

/// Return a nearest point on each input in operand order. Among ties use the
/// lexicographically least unordered pair, independently of edge orientation.
pub fn closest_points(
    ctx: &mut GeomContext,
    (a, b): Edge<'_>,
    (c, d): Edge<'_>,
) -> GeomResult<(Point, Point)> {
    match intersect_segments(ctx, a, b, c, d)? {
        SegmentIntersection::Point(p) | SegmentIntersection::Overlap(p, _) => {
            return Ok((p.clone(), p));
        }
        SegmentIntersection::Disjoint => {}
    }
    // A discarded candidate can require more bits than the winning pair.
    let pair = ctx.with_temporary_numbers(|ctx| {
        let pairs = [
            (a.clone(), project(ctx, a, c, d)?),
            (b.clone(), project(ctx, b, c, d)?),
            (project(ctx, c, a, b)?, c.clone()),
            (project(ctx, d, a, b)?, d.clone()),
        ];
        let mut best: Option<(Num, Point, Point)> = None;
        for (p, q) in pairs {
            let square = dot_wide(ctx, &p, &q, &q)?;
            if best.as_ref().is_none_or(|(dist, u, v)| {
                (&square, (&p).min(&q), (&p).max(&q)) < (dist, u.min(v), u.max(v))
            }) {
                best = Some((square, p, q));
            }
        }
        let (_, p, q) = best.expect("four endpoint candidates");
        Ok((p, q))
    })?;
    ctx.point(&pair.0)?;
    ctx.point(&pair.1)?;
    Ok(pair)
}

fn project(ctx: &mut GeomContext, p: &Point, a: &Point, b: &Point) -> GeomResult<Point> {
    let x = dot_wide(ctx, a, b, p)?;
    if !x.is_positive() {
        return Ok(a.clone());
    }
    let length = dot_wide(ctx, a, b, b)?;
    if x >= length {
        return Ok(b.clone());
    }
    interpolate(ctx, (a, b), &x, &length)
}

fn interpolate(ctx: &mut GeomContext, (a, b): Edge<'_>, n: &Num, d: &Num) -> GeomResult<Point> {
    let t = ctx.temporary(n.div(d).expect("nonzero projection span"))?;
    let mut coord = |x: &Num, y: &Num| {
        let delta = ctx.temporary(y - x)?;
        let step = ctx.temporary(&t * &delta)?;
        ctx.temporary(x + &step)
    };
    Ok(Point::new(coord(&a.x, &b.x)?, coord(&a.y, &b.y)?))
}

/// Closed interval in t = point · (axis.end - axis.start), without normalization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectionInterval {
    pub lo: Num,
    pub hi: Num,
}

fn scalar(ctx: &mut GeomContext, (a, b): Edge<'_>, p: &Point) -> GeomResult<Num> {
    let origin = Point::new(0, 0);
    let high = dot_wide(ctx, &origin, p, b)?;
    let low = dot_wide(ctx, &origin, p, a)?;
    ctx.temporary(&high - &low)
}

fn interval(ctx: &mut GeomContext, lo: Num, hi: Num) -> GeomResult<Option<ProjectionInterval>> {
    if lo > hi {
        return Ok(None);
    }
    Ok(Some(ProjectionInterval { lo: ctx.number(lo)?, hi: ctx.number(hi)? }))
}

/// Project the vertices of one connected component (its outer ring suffices).
/// Empty point sequences and axes of zero length have no interval.
pub fn projection_interval(
    ctx: &mut GeomContext,
    axis: Edge<'_>,
    points: &[Point],
) -> GeomResult<Option<ProjectionInterval>> {
    ctx.work(1)?;
    ctx.point(axis.0)?;
    ctx.point(axis.1)?;
    ctx.points(points)?;
    if axis.0 == axis.1 || points.is_empty() {
        return Ok(None);
    }
    let mut lo = scalar(ctx, axis, &points[0])?;
    let mut hi = lo.clone();
    for p in &points[1..] {
        let t = scalar(ctx, axis, p)?;
        if t < lo {
            lo = t;
        } else if t > hi {
            hi = t;
        }
    }
    interval(ctx, lo, hi)
}

/// Common projection of nondegenerate parallel edges along the first edge.
/// A singleton is a valid overlap. Use closest_points for all None cases.
pub fn parallel_projection(
    ctx: &mut GeomContext,
    first: Edge<'_>,
    second: Edge<'_>,
) -> GeomResult<Option<ProjectionInterval>> {
    let (a, b) = first;
    let (c, d) = second;
    if cross_wide(ctx, a, b, c)? != cross_wide(ctx, a, b, d)? || a == b || c == d {
        return Ok(None);
    }
    let left = scalar(ctx, first, a)?;
    let right = scalar(ctx, first, b)?;
    let x = scalar(ctx, first, c)?;
    let y = scalar(ctx, first, d)?;
    let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
    interval(ctx, left.max(lo), right.min(hi))
}

/// Invert t on a closed edge. A constant projection or a value outside the
/// projected interval has no unique inverse.
pub fn point_at_projection(
    ctx: &mut GeomContext,
    edge: Edge<'_>,
    axis: Edge<'_>,
    t: &Num,
) -> GeomResult<Option<Point>> {
    ctx.bits(t.bit_size())?;
    let x = scalar(ctx, axis, edge.0)?;
    let y = scalar(ctx, axis, edge.1)?;
    if x == y || t < (&x).min(&y) || t > (&x).max(&y) {
        return Ok(None);
    }
    let n = ctx.temporary(t - &x)?;
    let d = ctx.temporary(&y - &x)?;
    let p = interpolate(ctx, edge, &n, &d)?;
    ctx.point(&p)?;
    Ok(Some(p))
}
