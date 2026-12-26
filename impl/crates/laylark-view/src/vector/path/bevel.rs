//! Display only. Union flush strips and fill just the outer turn with a triangle.
//! Its three vertices lie in the closed radius-h disk, even at an acute turn.
use super::*;

fn join(ctx: &mut GeomContext, region: &Region, polygon: &[Exact]) -> Result<Region> {
    let shape = Polygon::new(ctx, polygon)?;
    let part = Region::from_polygon(ctx, &shape)?;
    Ok(region.union(ctx, &part)?)
}

pub(super) fn outline(
    ctx: &mut GeomContext,
    points: &[Point],
    width: i64,
    ends: PathEnds,
    ordinal: u64,
) -> Result<Region> {
    let fail =
        || Error::Unsupported { ordinal, reason: "non-integral bevel or exhausted end segment" };
    if width % 2 != 0 {
        return Err(fail());
    }
    let h = width / 2;
    let (start, end) = match ends {
        PathEnds::Square => (h, h),
        PathEnds::Extended { start, end } => (i64::from(start), i64::from(end)),
        _ => (0, 0),
    };
    let mut region = Region::default();
    let mut previous: Option<[i64; 2]> = None;
    let mut runs = points.windows(2).filter(|p| p[0] != p[1]).peekable();
    while let Some(pair) = runs.next() {
        let [x, y] = pair[0].map(i64::from);
        let [u, v] = pair[1].map(i64::from);
        let (dx, dy) = (i128::from(u - x), i128::from(v - y));
        let squared = dx * dx + dy * dy;
        let len = squared.isqrt();
        let a = if previous.is_none() { start } else { 0 };
        let b = if runs.peek().is_none() { end } else { 0 };
        if len * len != squared || len + i128::from(a + b) <= 0 {
            return Err(fail());
        }
        let scale = |d: i128, k: i64| {
            let n = d * i128::from(k);
            if n % len != 0 {
                return Err(fail());
            }
            i64::try_from(n / len).map_err(|_| fail())
        };
        let normal = [scale(-dy, h)?, scale(dx, h)?];
        let side = |x: i64, y: i64, [nx, ny]: [i64; 2], sign: i64| {
            Exact::new(x + sign * nx, y + sign * ny)
        };
        let (x0, y0) = (x - scale(dx, a)?, y - scale(dy, a)?);
        let (x1, y1) = (u + scale(dx, b)?, v + scale(dy, b)?);
        region = join(
            ctx,
            &region,
            &[
                side(x0, y0, normal, -1),
                side(x1, y1, normal, -1),
                side(x1, y1, normal, 1),
                side(x0, y0, normal, 1),
            ],
        )?;
        if let Some(old) = previous {
            // Components are bounded by 2^30, so the determinant fits i64.
            let turn = old[0] * normal[1] - old[1] * normal[0];
            if turn != 0 {
                let sign = -turn.signum();
                region = join(
                    ctx,
                    &region,
                    &[Exact::new(x, y), side(x, y, old, sign), side(x, y, normal, sign)],
                )?;
            }
        }
        previous = Some(normal);
    }
    Ok(region)
}
