//! Section 6.6.3. A positive-area box has connected interior, so if it fits,
//! exactly one component contains it. Never scan gaps between distant components.
use crate::coverage::locate;
use crate::exact::cross_wide;
use crate::{
    Box2, Component, GeomContext, GeomError, GeomResult, Point, Region, SegmentLocation, buffer,
};
use laylark_diag::codes;
use laylark_num::Num;

impl Region {
    /// All contained lower-left anchored boxes in ascending (y,x) order.
    pub fn grid_sites(
        &self,
        ctx: &mut GeomContext,
        size: &Point,
        pitch: &Point,
        origin: &Point,
    ) -> GeomResult<Vec<Box2>> {
        ctx.work(1)?;
        for pair in [size, pitch, origin] {
            ctx.point(pair)?;
        }
        if [&size.x, &size.y, &pitch.x, &pitch.y].iter().any(|v| !v.is_positive()) {
            return Err(GeomError::invalid(
                codes::E6_5,
                "grid site size and pitch must be positive",
            ));
        }
        let region = self.contours(ctx)?;
        ctx.with_scratch(0, |ctx| {
            let mut sites = Vec::new();
            for c in region.components() {
                let b = c.bounds;
                let Some((x0, nx)) = axis(ctx, b.x0(), b.x1(), &size.x, &pitch.x, &origin.x)?
                else {
                    continue;
                };
                let Some((mut y, ny)) = axis(ctx, b.y0(), b.y1(), &size.y, &pitch.y, &origin.y)?
                else {
                    continue;
                };
                let candidates = nx.saturating_mul(ny);
                // At least one unit is already charged, so saturation always aborts.
                ctx.work(candidates)?;
                let rectangle = c.outer.len() == 4
                    && c.holes().len() == 0
                    && edges(&c).all(|(a, b)| a.x == b.x || a.y == b.y);
                if rectangle {
                    ctx.scratch_count(candidates, 128)?;
                    ctx.vertices(candidates.saturating_mul(2))?;
                    let n =
                        usize::try_from(candidates).map_err(|_| GeomContext::capacity_error())?;
                    sites.try_reserve(n).map_err(|_| GeomContext::capacity_error())?;
                }
                for _ in 0..ny {
                    let top = ctx.temporary(&y + &size.y)?;
                    let mut x = x0.clone();
                    for _ in 0..nx {
                        let right = ctx.temporary(&x + &size.x)?;
                        let lo = Point::new(x.clone(), y.clone());
                        let hi = Point::new(right, top.clone());
                        if rectangle || ctx.with_temporary_numbers(|ctx| fits(ctx, &c, &lo, &hi))? {
                            if !rectangle {
                                ctx.scratch_items(1, 128)?;
                                ctx.vertices(2)?;
                            }
                            let site = Box2::new(ctx, lo, hi)?;
                            if rectangle {
                                sites.push(site);
                            } else {
                                buffer::push(&mut sites, site)?;
                            }
                        }
                        x = ctx.temporary(&x + &pitch.x)?;
                    }
                    y = ctx.temporary(&y + &pitch.y)?;
                }
            }
            if region.components().len() > 1 {
                ctx.sort_work(sites.len(), 1)?;
                sites.sort_unstable_by(|a, b| a.y0().cmp(b.y0()).then_with(|| a.x0().cmp(b.x0())));
            }
            Ok(sites)
        })
    }
}

// Keep the signed lattice index arbitrary precision. Only the nonnegative count
// needs to fit the work meter, including when the origin is far outside the region.
fn axis(
    ctx: &mut GeomContext,
    lo: &Num,
    hi: &Num,
    size: &Num,
    pitch: &Num,
    origin: &Num,
) -> GeomResult<Option<(Num, u64)>> {
    ctx.work(1)?;
    let delta = ctx.temporary(lo - origin)?;
    let index = ctx.temporary(delta.div(pitch).expect("positive pitch"))?.ceil();
    let shift = ctx.temporary(&index * pitch)?;
    let start = ctx.temporary(origin + &shift)?;
    let last = ctx.temporary(hi - size)?;
    if start > last {
        return Ok(None);
    }
    let span = ctx.temporary(&last - &start)?;
    let steps = ctx.temporary(span.floor_div(pitch).expect("positive pitch"))?;
    let count = if let Some(n) = steps.to_i64() {
        u64::try_from(n).expect("nonnegative steps") + 1
    } else {
        let tail = &steps - &Num::from(1u64 << 63);
        tail.to_i64()
            .and_then(|n| u64::try_from(n).ok())
            .map_or(u64::MAX, |n| ((1u64 << 63) + n).saturating_add(1))
    };
    Ok(Some((start, count)))
}

fn edges<'a>(c: &'a Component<'_>) -> impl Iterator<Item = (&'a Point, &'a Point)> {
    std::iter::once(c.outer)
        .chain(c.holes())
        .flat_map(|ring| ring.iter().zip(ring.iter().cycle().skip(1)))
}

// No boundary may meet the open box (including a hole wholly inside it).
// With no such crossing the centre identifies the face of the entire interior.
fn fits(ctx: &mut GeomContext, c: &Component<'_>, lo: &Point, hi: &Point) -> GeomResult<bool> {
    for (a, b) in edges(c) {
        ctx.work(1)?;
        if (&a.x).max(&b.x) <= &lo.x
            || (&a.x).min(&b.x) >= &hi.x
            || (&a.y).max(&b.y) <= &lo.y
            || (&a.y).min(&b.y) >= &hi.y
        {
            continue;
        }
        if a.x == b.x || a.y == b.y {
            return Ok(false);
        }
        // The remaining separating axis is the edge normal. Strict signs allow tangency.
        let (x0, x1) = if a.y < b.y { (&hi.x, &lo.x) } else { (&lo.x, &hi.x) };
        let (y0, y1) = if a.x < b.x { (&lo.y, &hi.y) } else { (&hi.y, &lo.y) };
        if cross_wide(ctx, a, b, &Point::new(x0.clone(), y0.clone()))?.is_negative()
            && cross_wide(ctx, a, b, &Point::new(x1.clone(), y1.clone()))?.is_positive()
        {
            return Ok(false);
        }
    }
    let mut mid = |u: &Num, v: &Num| {
        let sum = ctx.temporary(u + v)?;
        ctx.temporary(sum.div(&Num::from(2)).expect("positive divisor"))
    };
    let centre = Point::new(mid(&lo.x, &hi.x)?, mid(&lo.y, &hi.y)?);
    Ok(locate(ctx, edges(c), &centre)? == SegmentLocation::Interior)
}
