//! Directed edge tests and distances between closed segments, including point segments.
use crate::exact::{cross_wide, dot_wide};
use crate::{GeomContext, GeomError, GeomResult, Point};
use laylark_diag::codes;
use laylark_num::Num;
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Facing {
    Inner,
    Outer,
}

/// Section 6.5.5. The checker applies its separate adjacency and visibility filters.
pub fn edges_face(
    ctx: &mut GeomContext,
    (a, b): (&Point, &Point),
    (c, d): (&Point, &Point),
    side: Facing,
) -> GeomResult<bool> {
    // (b-a)·(d-c) < 0, expressed with the shared origin of the exact dot predicate.
    if dot_wide(ctx, a, b, d)? >= dot_wide(ctx, a, b, c)? {
        return Ok(false);
    }
    let sign = match side {
        Facing::Inner => 1,
        Facing::Outer => -1,
    };
    Ok((cross_wide(ctx, a, b, c)?.signum() == sign || cross_wide(ctx, a, b, d)?.signum() == sign)
        && (cross_wide(ctx, c, d, a)?.signum() == sign
            || cross_wide(ctx, c, d, b)?.signum() == sign))
}

pub(super) fn threshold(ctx: &mut GeomContext, distance: &Num) -> GeomResult<Num> {
    ctx.work(1)?;
    ctx.bits(distance.bit_size())?;
    if distance.is_negative() {
        return Err(GeomError::invalid(codes::E6_5, "distance must be nonnegative"));
    }
    ctx.temporary(distance * distance)
}

/// Compare the exact Euclidean distance to a nonnegative linear threshold, without rounding.
pub fn segment_distance_cmp(
    ctx: &mut GeomContext,
    first: (&Point, &Point),
    second: (&Point, &Point),
    distance: &Num,
) -> GeomResult<Ordering> {
    let limit = threshold(ctx, distance)?;
    Ok(squared(ctx, first, second)?.cmp(&limit))
}

/// Section 6.5.3. The returned square is itself subject to the caller's number limit.
pub fn segment_distance_squared(
    ctx: &mut GeomContext,
    first: (&Point, &Point),
    second: (&Point, &Point),
) -> GeomResult<Num> {
    let value = squared(ctx, first, second)?;
    ctx.number(value)
}

// The signs suffice for contact. Avoid constructing an intersection coordinate that
// may be wider than either input or the resulting zero distance.
pub(crate) fn squared(
    ctx: &mut GeomContext,
    (a, b): (&Point, &Point),
    (c, d): (&Point, &Point),
) -> GeomResult<Num> {
    let ac = cross_wide(ctx, a, b, c)?;
    let ad = cross_wide(ctx, a, b, d)?;
    let ca = cross_wide(ctx, c, d, a)?;
    let cb = cross_wide(ctx, c, d, b)?;
    if ac.signum() * ad.signum() <= 0
        && ca.signum() * cb.signum() <= 0
        && a.min(b) <= c.max(d)
        && c.min(d) <= a.max(b)
    {
        return Ok(Num::ZERO);
    }
    let ab = dot_wide(ctx, a, b, b)?;
    let cd = dot_wide(ctx, c, d, d)?;
    let from_a = point_distance(ctx, a, c, d, &cd, &ca)?;
    let from_b = point_distance(ctx, b, c, d, &cd, &cb)?;
    let from_c = point_distance(ctx, c, a, b, &ab, &ac)?;
    let from_d = point_distance(ctx, d, a, b, &ab, &ad)?;
    Ok(from_a.min(from_b).min(from_c).min(from_d))
}

fn point_distance(
    ctx: &mut GeomContext,
    p: &Point,
    a: &Point,
    b: &Point,
    length2: &Num,
    cross: &Num,
) -> GeomResult<Num> {
    let projection = dot_wide(ctx, a, b, p)?;
    if !projection.is_positive() {
        return dot_wide(ctx, a, p, p);
    }
    if &projection >= length2 {
        return dot_wide(ctx, b, p, p);
    }
    let numerator = ctx.temporary(cross * cross)?;
    ctx.temporary(numerator.div(length2).expect("interior projection on a nonzero segment"))
}
