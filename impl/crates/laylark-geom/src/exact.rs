//! Exact directed predicates (6.2.3, 6.3.4, 6.7). Widen before subtracting coordinates.
//! A product of two differences of full-width i64s may already exceed signed i128.

use laylark_num::Num;

use crate::{GeomContext, GeomResult, Point};

enum Wide {
    Int(i128),
    Exact(Num),
}

impl Wide {
    fn coord(n: &Num) -> Self {
        match n.to_i64() {
            Some(i) => Self::Int(i128::from(i)),
            None => Self::Exact(n.clone()),
        }
    }

    fn number(&self) -> Num {
        match self {
            Self::Int(i) => Num::from(*i),
            Self::Exact(n) => n.clone(),
        }
    }

    fn binary(
        &self,
        rhs: &Self,
        ctx: &mut GeomContext,
        small: fn(i128, i128) -> Option<i128>,
        exact: fn(&Num, &Num) -> Num,
    ) -> GeomResult<Self> {
        if let (Self::Int(a), Self::Int(b)) = (self, rhs)
            && let Some(i) = small(*a, *b)
        {
            ctx.temporary_bits(u64::from(u128::BITS - i.unsigned_abs().leading_zeros()))?;
            return Ok(Self::Int(i));
        }
        let n = ctx.temporary(exact(&self.number(), &rhs.number()))?;
        Ok(Self::coord(&n))
    }

    fn sub(&self, rhs: &Self, ctx: &mut GeomContext) -> GeomResult<Self> {
        self.binary(rhs, ctx, i128::checked_sub, Num::sub)
    }

    fn add(&self, rhs: &Self, ctx: &mut GeomContext) -> GeomResult<Self> {
        self.binary(rhs, ctx, i128::checked_add, Num::add)
    }

    fn mul(&self, rhs: &Self, ctx: &mut GeomContext) -> GeomResult<Self> {
        self.binary(rhs, ctx, i128::checked_mul, Num::mul)
    }
}

struct Vector(Wide, Wide);

impl Vector {
    fn point(p: &Point) -> Self {
        Self(Wide::coord(&p.x), Wide::coord(&p.y))
    }

    fn from_to(ctx: &mut GeomContext, a: &Point, b: &Point) -> GeomResult<Self> {
        let a = Self::point(a);
        let b = Self::point(b);
        Ok(Self(b.0.sub(&a.0, ctx)?, b.1.sub(&a.1, ctx)?))
    }

    fn cross(&self, rhs: &Self, ctx: &mut GeomContext) -> GeomResult<Wide> {
        self.0.mul(&rhs.1, ctx)?.sub(&self.1.mul(&rhs.0, ctx)?, ctx)
    }
}

fn vectors(ctx: &mut GeomContext, a: &Point, b: &Point, c: &Point) -> GeomResult<(Vector, Vector)> {
    ctx.work(1)?;
    for p in [a, b, c] {
        ctx.point(p)?;
    }
    Ok((Vector::from_to(ctx, a, b)?, Vector::from_to(ctx, a, c)?))
}

/// (b-a) × (c-a). Positive iff c is strictly left of a→b.
pub fn cross(ctx: &mut GeomContext, a: &Point, b: &Point, c: &Point) -> GeomResult<Num> {
    let value = cross_wide(ctx, a, b, c)?;
    ctx.number(value)
}

pub(crate) fn cross_wide(
    ctx: &mut GeomContext,
    a: &Point,
    b: &Point,
    c: &Point,
) -> GeomResult<Num> {
    let (u, v) = vectors(ctx, a, b, c)?;
    Ok(u.cross(&v, ctx)?.number())
}

/// (b-a) · (c-a), used with the cross product to distinguish collinear directions.
pub fn dot(ctx: &mut GeomContext, a: &Point, b: &Point, c: &Point) -> GeomResult<Num> {
    let value = dot_wide(ctx, a, b, c)?;
    ctx.number(value)
}

pub(crate) fn dot_wide(ctx: &mut GeomContext, a: &Point, b: &Point, c: &Point) -> GeomResult<Num> {
    let (u, v) = vectors(ctx, a, b, c)?;
    Ok(u.0.mul(&v.0, ctx)?.add(&u.1.mul(&v.1, ctx)?, ctx)?.number())
}

/// Twice the algebraic shoelace area. Zero for an empty or degenerate ring (6.5.1).
pub fn signed_double_area(ctx: &mut GeomContext, ring: &[Point]) -> GeomResult<Num> {
    let value = signed_double_area_wide(ctx, ring)?;
    ctx.number(value)
}

pub(crate) fn signed_double_area_wide(ctx: &mut GeomContext, ring: &[Point]) -> GeomResult<Num> {
    ctx.points(ring)?;
    let Some(last) = ring.last() else { return Ok(Num::ZERO) };
    let mut previous = Vector::point(last);
    let mut sum = Wide::Int(0);
    for p in ring {
        let next = Vector::point(p);
        sum = sum.add(&previous.cross(&next, ctx)?, ctx)?;
        previous = next;
    }
    Ok(sum.number())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SegmentIntersection {
    Disjoint,
    Point(Point),
    /// Positive-length collinear overlap, in ascending (x,y) order.
    Overlap(Point, Point),
}

fn ordered<'a>(a: &'a Point, b: &'a Point) -> (&'a Point, &'a Point) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Closed segments, including degenerate segments, T junctions and overlapping edges.
pub fn intersect_segments(
    ctx: &mut GeomContext,
    a: &Point,
    b: &Point,
    c: &Point,
    d: &Point,
) -> GeomResult<SegmentIntersection> {
    use SegmentIntersection::{Disjoint, Overlap, Point as Hit};
    let ca = cross_wide(ctx, c, d, a)?;
    let cb = cross_wide(ctx, c, d, b)?;
    let ac = cross_wide(ctx, a, b, c)?;
    let ad = cross_wide(ctx, a, b, d)?;
    let (ab0, ab1) = ordered(a, b);
    let (cd0, cd1) = ordered(c, d);
    if ca.is_zero() && cb.is_zero() && ac.is_zero() && ad.is_zero() {
        let lo = ab0.max(cd0);
        let hi = ab1.min(cd1);
        return Ok(match lo.cmp(hi) {
            std::cmp::Ordering::Less => Overlap(lo.clone(), hi.clone()),
            std::cmp::Ordering::Equal => Hit(lo.clone()),
            std::cmp::Ordering::Greater => Disjoint,
        });
    }
    for (p, side, lo, hi) in
        [(a, &ca, cd0, cd1), (b, &cb, cd0, cd1), (c, &ac, ab0, ab1), (d, &ad, ab0, ab1)]
    {
        if side.is_zero() && lo <= p && p <= hi {
            return Ok(Hit(p.clone()));
        }
    }
    if ca.signum() * cb.signum() >= 0 || ac.signum() * ad.signum() >= 0 {
        return Ok(Disjoint);
    }
    let denominator = ctx.temporary(&ca - &cb)?;
    let t = ctx.temporary(ca.div(&denominator).expect("opposite signs"))?;
    let mut interpolate = |start: &Num, end: &Num| -> GeomResult<Num> {
        let delta = ctx.temporary(end - start)?;
        let shift = ctx.temporary(&delta * &t)?;
        ctx.number(start + &shift)
    };
    Ok(Hit(Point::new(interpolate(&a.x, &b.x)?, interpolate(&a.y, &b.y)?)))
}
