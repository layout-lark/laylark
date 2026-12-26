use crate::shapes::midpoint;
use crate::{
    GeomContext, GeomResult, Point, SegmentIntersection, exact::cross_wide as cross,
    intersect_segments,
};

pub(super) fn mid(ctx: &mut GeomContext, a: &Point, b: &Point) -> GeomResult<Point> {
    Ok(Point::new(midpoint(ctx, &a.x, &b.x)?, midpoint(ctx, &a.y, &b.y)?))
}

pub(super) fn in_wedge(
    ctx: &mut GeomContext,
    ring: &[Point],
    i: usize,
    b: &Point,
) -> GeomResult<bool> {
    let a = &ring[i];
    let next = &ring[(i + 1) % ring.len()];
    let prev = &ring[if i == 0 { ring.len() - 1 } else { i - 1 }];
    let convex = cross(ctx, a, next, prev)?.is_positive();
    let after_next = cross(ctx, a, next, b)?.is_positive();
    let before_prev = cross(ctx, a, b, prev)?.is_positive();
    Ok(if convex { after_next && before_prev } else { after_next || before_prev })
}

pub(super) fn blocked<'a>(
    ctx: &mut GeomContext,
    h: &Point,
    v: &Point,
    rings: impl Iterator<Item = &'a [Point]>,
) -> GeomResult<bool> {
    for ring in rings {
        for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            ctx.work(1)?;
            if (&a.x).max(&b.x) < (&h.x).min(&v.x)
                || (&a.x).min(&b.x) > (&h.x).max(&v.x)
                || (&a.y).max(&b.y) < (&h.y).min(&v.y)
                || (&a.y).min(&b.y) > (&h.y).max(&v.y)
            {
                continue;
            }
            match intersect_segments(ctx, h, v, a, b)? {
                SegmentIntersection::Disjoint => (),
                SegmentIntersection::Point(p) if (&p == h || &p == v) && (&p == a || &p == b) => (),
                _ => return Ok(true),
            }
        }
    }
    Ok(false)
}

pub(super) fn winding(ctx: &mut GeomContext, p: &Point, ring: &[Point]) -> GeomResult<i64> {
    ctx.work(crate::meter::count(ring.len()))?;
    let mut w = 0;
    for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        if a.y <= p.y && p.y < b.y && cross(ctx, a, b, p)?.is_positive() {
            w += 1;
        } else if b.y <= p.y && p.y < a.y && cross(ctx, a, b, p)?.is_negative() {
            w -= 1;
        }
    }
    Ok(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_cones_and_blocked_contacts() -> GeomResult<()> {
        let ctx = &mut GeomContext::default();
        let a = Point::new(0, 0);
        let b = Point::new(2, 0);
        let north = Point::new(0, 2);
        // Reference in_wedge, including zero-length direction, zero normals and straight visits.
        assert!(!in_wedge(ctx, &[a.clone(), a.clone(), a.clone()], 1, &north)?);
        let straight = [Point::new(-1, 0), a.clone(), b.clone()];
        assert!(!in_wedge(ctx, &straight, 1, &a)?);
        assert!(in_wedge(ctx, &straight, 1, &north)?);
        assert!(!in_wedge(ctx, &straight, 1, &b)?);
        for (edge, want) in [
            ([b.clone(), Point::new(3, 0)], false),
            ([Point::new(1, 0), Point::new(1, 1)], true),
            ([Point::new(1, 0), Point::new(3, 0)], true),
            ([Point::new(0, -1), Point::new(0, 1)], true),
        ] {
            assert_eq!(blocked(ctx, &a, &b, std::iter::once(edge.as_slice()))?, want);
        }
        Ok(())
    }
}
