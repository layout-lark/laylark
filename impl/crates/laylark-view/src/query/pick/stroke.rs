use super::geometry::{dot, polygon, segment, sub};
use super::*;
use laylark_geom::{
    GeomContext, GeomLimits, Path, PathClass, PathEnd, Point, Region, SurdRectangle, quadratic_sign,
};
use laylark_record::PathEnds;

fn xy(p: &Point) -> P {
    [p.x.clone(), p.y.clone()]
}

// The minimum is attained by a crossing, an endpoint against the box,
// or a box corner projected onto the segment. Compare squared distances.
fn capsule(a: &P, b: &P, w: &Window, r2: &Num) -> bool {
    if segment(a, b, w) {
        return true;
    }
    for p in [a, b] {
        let nearest = std::array::from_fn(|i| p[i].clone().clamp(w.lo[i].clone(), w.hi[i].clone()));
        let d = sub(p, &nearest);
        if &dot(&d, &d) <= r2 {
            return true;
        }
    }
    let axis = sub(b, a);
    let length = dot(&axis, &axis);
    if length.is_zero() {
        return false;
    }
    w.corners().iter().any(|p| {
        let v = sub(p, a);
        let t = dot(&axis, &v);
        !t.is_negative() && t <= length && &(&dot(&v, &v) * &length) - &(&t * &t) <= r2 * &length
    })
}

// Closed separating-axis test. Corners have the form base + coefficient * sqrt(s).
fn diagonal(ctx: &mut GeomContext, r: SurdRectangle, w: &Window, axis: P) -> Result<bool> {
    let normal = [-&axis[1], axis[0].clone()];
    for dir in [[Num::ONE, Num::ZERO], [Num::ZERO, Num::ONE], axis, normal] {
        let corners = w.corners().map(|p| dot(&p, &dir));
        let lo = corners.iter().min().ok_or(Error::Capacity)?;
        let hi = corners.iter().max().ok_or(Error::Capacity)?;
        let (mut below, mut above) = (true, true);
        for c in &r.corners {
            let a = dot(&xy(&c.base), &dir);
            let b = dot(&xy(&c.coefficient), &dir);
            below &= quadratic_sign(ctx, &(&a - lo), &b, &r.radicand)? < 0;
            above &= quadratic_sign(ctx, &(&a - hi), &b, &r.radicand)? > 0;
        }
        if below || above {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn test(
    q: &Query<'_>,
    points: &[laylark_record::Point],
    width: i32,
    ends: PathEnds,
    w: &Window,
    scale: &Num,
    request: &mut Pick<'_>,
) -> Result<Option<Num>> {
    if width == 0 {
        return Ok(None);
    }
    let mut width = Num::from(width);
    if width.is_negative() {
        width = div(&width.abs(), scale)?;
    }
    let _lease = q.budget.reserve(
        Class::Scratch,
        request.path_scratch.checked_add(size(points.len())? * 128).ok_or(Error::Reduce)?,
    )?;
    let mut ctx = GeomContext::new(GeomLimits {
        work: request.work,
        scratch_bytes: request.path_scratch,
        number_bits: 4096,
        ..Default::default()
    });
    let mut vertices = crate::buffer(points.len())?;
    for &[x, y] in points {
        vertices.push(Point::new(x, y));
    }
    let (kind, start, end) = match ends {
        PathEnds::Round => (PathEnd::Round, 0, 0),
        PathEnds::Square => (PathEnd::HalfWidth, 0, 0),
        PathEnds::Flush => (PathEnd::Flush, 0, 0),
        PathEnds::Extended { start, end } => (PathEnd::Custom, start, end),
    };
    let path = Path::new(&mut ctx, &vertices, width.clone(), kind, start.into(), end.into())?;
    let outline = path.outline(&mut ctx)?;
    let hit = match outline.class() {
        PathClass::P2 => {
            let r2 = div(&(&width * &width), &Num::from(4))?;
            vertices.windows(2).any(|v| capsule(&xy(&v[0]), &xy(&v[1]), w, &r2))
        }
        PathClass::P3 | PathClass::P4 => false,
        PathClass::P5 => {
            let mut hit = false;
            Region::from_path(&mut ctx, &path)?.visit_boundaries::<Error>(&mut ctx, |ring| {
                hit |= polygon(ring.iter().map(xy), w).is_some();
                Ok(())
            })?;
            hit
        }
        PathClass::P6 => {
            let rect =
                outline.p6_corners(&mut ctx)?.ok_or(Error::Unavailable("missing P6 outline"))?;
            diagonal(&mut ctx, rect, w, sub(&xy(&vertices[vertices.len() - 1]), &xy(&vertices[0])))?
        }
        _ => return Err(Error::Unavailable("undefined exact path outline")),
    };
    let area = if hit {
        outline.bbox(&mut ctx, Some(&Num::ONE))?.map(|b| &(b.x1() - b.x0()) * &(b.y1() - b.y0()))
    } else {
        None
    };
    consume(&mut request.work, ctx.usage().work)?;
    Ok(area)
}
