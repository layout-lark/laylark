//! laylark-proto-keyhole/1 (6.7). All indices refer to the current open walk.
mod visible;

use crate::{
    Component, GeomContext, GeomError, GeomResult, Point, Region, exact::dot_wide as dot,
    exact::signed_double_area_wide as signed_double_area,
};
use crate::{buffer, meter::count};
use laylark_num::Num;
use visible::{blocked, in_wedge, mid, winding};

pub(crate) fn visit<E: From<GeomError>>(
    region: &Region,
    ctx: &mut GeomContext,
    limit: usize,
    mut emit: impl FnMut(&[Point]) -> Result<(), E>,
) -> Result<(), E> {
    let contours = region.contours(ctx)?;
    for component in contours.components() {
        // The inner Result preserves the consumer's error while releasing this scratch scope.
        ctx.with_scratch(0, |ctx| {
            if component.holes().len() == 0 && component.outer.len() < limit {
                let len = component.outer.len() + 1;
                ctx.scratch_items(len, 32)?;
                ctx.vertices(count(len))?;
                ctx.work(count(len))?;
                let mut xy = buffer::with_capacity(len)?;
                xy.extend_from_slice(component.outer);
                xy.push(xy[0].clone());
                return Ok(emit(&xy));
            }
            let n = component.holes().try_fold(component.outer.len(), |n, hole| {
                n.checked_add(hole.len())
                    .and_then(|s| s.checked_add(2))
                    .ok_or_else(GeomContext::capacity_error)
            })?;
            // All bridge excursions have a known length. If the walk already fits,
            // its single closure is known too. Admit these slots before finding a bridge.
            let fits = n < limit;
            ctx.vertices(count(n) + u64::from(fits))?;
            // The frontier of diagonal subwalks adds two slots per cut (at most n-3).
            // Account also for the source during copying, hole references and stack headers.
            ctx.scratch_items(n, 384)?;
            let mut polygon = bridge(ctx, component, n)?;
            if fits {
                ctx.work(1)?;
                polygon.push(polygon[0].clone());
                return Ok(emit(&polygon));
            }
            Ok(cut(ctx, polygon, limit, &mut emit))
        })??;
    }
    Ok(())
}

fn bridge(
    ctx: &mut GeomContext,
    component: Component<'_>,
    capacity: usize,
) -> GeomResult<Vec<Point>> {
    let mut poly =
        buffer::with_capacity(capacity.checked_add(1).ok_or_else(GeomContext::capacity_error)?)?;
    poly.extend_from_slice(component.outer);
    let mut rest = buffer::with_capacity(component.holes().len())?;
    rest.extend(component.holes());
    while !rest.is_empty() {
        let mut choice = None;
        for (hi, &hole) in rest.iter().enumerate() {
            if let Some((ih, iv)) = best_bridge(ctx, hole, &poly, &rest)? {
                choice = Some((hi, ih, iv));
                break;
            }
        }
        let (hi, ih, iv) = choice.ok_or(GeomError::SplitterInvariant("no visible hole bridge"))?;
        ctx.work(count(rest.len() - hi))?;
        let hole = rest.remove(hi);
        ctx.work(count(poly.len() - iv) + count(hole.len()))?;
        // Append the excursion and rotate it into place immediately after the chosen visit.
        let old = poly.len();
        poly.extend_from_slice(&hole[ih..]);
        poly.extend_from_slice(&hole[..=ih]);
        poly.push(poly[iv].clone());
        poly[iv + 1..].rotate_left(old - iv - 1);
    }
    Ok(poly)
}

fn best_bridge(
    ctx: &mut GeomContext,
    hole: &[Point],
    poly: &[Point],
    rest: &[&[Point]],
) -> GeomResult<Option<(usize, usize)>> {
    // Visit in tie-break order; the first equally short admissible pair wins.
    let mut best: Option<(Num, usize, usize)> = None;
    for (ih, h) in hole.iter().enumerate() {
        for (iv, v) in poly.iter().enumerate() {
            ctx.work(1)?;
            if h == v {
                continue;
            }
            let d = dot(ctx, h, v, v)?;
            if best.as_ref().is_some_and(|(old, _, _)| *old <= d)
                || !in_wedge(ctx, poly, iv, h)?
                || !in_wedge(ctx, hole, ih, v)?
            {
                continue;
            }
            let rings = std::iter::once(poly).chain(rest.iter().copied());
            if blocked(ctx, h, v, rings)? {
                continue;
            }
            let m = mid(ctx, h, v)?;
            if winding(ctx, &m, poly)? == 0 {
                continue;
            }
            let mut in_hole = false;
            for ring in rest {
                if winding(ctx, &m, ring)? != 0 {
                    in_hole = true;
                    break;
                }
            }
            if !in_hole {
                best = Some((d, ih, iv));
            }
        }
    }
    Ok(best.map(|(_, ih, iv)| (ih, iv)))
}

fn cut<E: From<GeomError>>(
    ctx: &mut GeomContext,
    poly: Vec<Point>,
    limit: usize,
    emit: &mut impl FnMut(&[Point]) -> Result<(), E>,
) -> Result<(), E> {
    let mut stack = vec![poly];
    while let Some(mut walk) = stack.pop() {
        if walk.len() < limit {
            ctx.vertices(1)?;
            ctx.work(1)?;
            walk.push(walk[0].clone());
            emit(&walk)?;
            continue;
        }
        let (i, j) = diagonal(ctx, &walk)?;
        let right_len = walk.len() - (j - i) + 1;
        ctx.vertices(count(right_len))?;
        ctx.work(count(walk.len()))?;
        let mut right = buffer::with_capacity(right_len + 1)?;
        right.extend_from_slice(&walk[j..]);
        right.extend_from_slice(&walk[..=i]);
        walk.truncate(j + 1);
        walk.drain(..i);
        // Put the new, right-hand buffer on the frontier and reuse the parent for the left.
        stack.try_reserve(2).map_err(|_| GeomContext::capacity_error())?;
        stack.push(right);
        stack.push(walk);
    }
    Ok(())
}

fn diagonal(ctx: &mut GeomContext, p: &[Point]) -> GeomResult<(usize, usize)> {
    let n = p.len();
    let total = signed_double_area(ctx, p)?;
    let half = n / 2;
    for delta in 0..=half {
        let offsets = [Some(half - delta), (delta != 0).then_some(half + delta)];
        for off in offsets.into_iter().flatten().filter(|k| (2..n - 1).contains(k)) {
            for i in 0..n - off {
                ctx.work(1)?;
                let j = i + off;
                let (a, b) = (&p[i], &p[j]);
                if a == b
                    || !in_wedge(ctx, p, i, b)?
                    || !in_wedge(ctx, p, j, a)?
                    || blocked(ctx, a, b, std::iter::once(p))?
                {
                    continue;
                }
                // Blocking ruled out every open-segment boundary hit, including its midpoint.
                let m = mid(ctx, a, b)?;
                if winding(ctx, &m, p)? == 0 {
                    continue;
                }
                let left = signed_double_area(ctx, &p[i..=j])?;
                if left.is_positive() && left < total {
                    return Ok((i, j));
                }
            }
        }
    }
    Err(GeomError::SplitterInvariant("no internal diagonal"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Box2;

    #[test]
    fn comb_at_twenty_closed_points() -> GeomResult<()> {
        let ctx = &mut GeomContext::default();
        let mut boxes = Vec::new();
        for x in 0..12 {
            boxes.push(Box2::new(ctx, Point::new(2 * x, 0), Point::new(2 * x + 1, 5))?);
        }
        boxes.push(Box2::new(ctx, Point::new(0, 0), Point::new(23, 1))?);
        let region = Region::union_all(ctx, &boxes)?;
        let mut walks = Vec::new();
        visit(&region, ctx, 20, |xy| -> GeomResult<()> {
            assert!(xy.len() <= 20 && xy.first() == xy.last());
            walks.push(xy.to_vec());
            Ok(())
        })?;
        assert!(walks.len() > 1);
        let views: Vec<_> = walks.iter().map(Vec::as_slice).collect();
        let rebuilt = Region::from_boundaries(ctx, &views)?;
        assert!(rebuilt.xor(ctx, &region)?.is_empty(ctx)?);
        let mut line = String::from("comb");
        for walk in walks {
            line.push_str(" |");
            for p in walk {
                use std::fmt::Write;
                write!(line, " {},{}", p.x, p.y).unwrap();
            }
        }
        line.push('\n');
        laylark_testkit::record_equal!("split/comb", line.as_bytes()).unwrap();
        Ok(())
    }
}
