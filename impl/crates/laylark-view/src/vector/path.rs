//! W03 supplies exact P5 joins (Manhattan miter reach sqrt(2) h).
//! No non-integral point is ever cast to an LLDB coordinate.
mod bevel;
use super::*;
use laylark_geom::{
    GeomContext, GeomLimits, Path, PathClass, PathEnd, Point as Exact, Polygon, Region,
};
use laylark_num::Num;
use laylark_record::PathEnds;

fn round_cap(ctx: &mut GeomContext, [x, y]: Point, h: i64) -> Result<Region> {
    // Inscribed display-only octagon, or a diamond at h = 1.
    let d = (h * h / 2).isqrt();
    let p = |a, b| Exact::new(i64::from(x) + a, i64::from(y) + b);
    let polygon = if d == 0 {
        Polygon::new(ctx, &[p(h, 0), p(0, h), p(-h, 0), p(0, -h)])?
    } else {
        Polygon::new(
            ctx,
            &[p(h, 0), p(d, d), p(0, h), p(-d, d), p(-h, 0), p(-d, -d), p(0, -h), p(d, -d)],
        )?
    };
    Ok(Region::from_polygon(ctx, &polygon)?)
}

pub(super) fn decode(
    mesh: &mut Mesh<'_>,
    source: Source,
    points: &[Point],
    width: i32,
    ends: PathEnds,
) -> Result<()> {
    let unsupported = |reason| Error::Unsupported { ordinal: source.ordinal, reason };
    if width < 0 && !mesh.limits.unit_scale {
        return Err(unsupported("absolute WIDTH requires unit magnification"));
    }
    let width = i64::from(width).abs();
    if points.len() < 2 {
        return Err(Error::Protocol("short path"));
    }
    if width == 0 {
        return Ok(());
    }
    let _scratch = mesh.budget.reserve(Class::Scratch, mesh.limits.path_scratch)?;
    let _input = mesh
        .budget
        .reserve(Class::Scratch, size(points.len())?.checked_mul(128).ok_or(Error::Reduce)?)?;
    let mut ctx = GeomContext::new(GeomLimits {
        work: mesh.limits.work,
        scratch_bytes: mesh.limits.path_scratch,
        ..Default::default()
    });
    let mut xy = crate::buffer(points.len())?;
    for &[x, y] in points {
        xy.push(Exact::new(i64::from(x), i64::from(y)));
    }
    let (end, a, b) = match ends {
        PathEnds::Round | PathEnds::Flush => (PathEnd::Flush, 0, 0),
        PathEnds::Square => (PathEnd::HalfWidth, 0, 0),
        PathEnds::Extended { start, end } => (PathEnd::Custom, start, end),
    };
    let path =
        Path::new(&mut ctx, &xy, Num::from(width), end, i64::from(a).into(), i64::from(b).into())?;
    let mut region = match path.classify(&mut ctx)? {
        PathClass::P3 if ends == PathEnds::Round => Region::default(),
        PathClass::P3 | PathClass::P4 => return mesh.consume(ctx.usage().work),
        PathClass::P5 => Region::from_path(&mut ctx, &path)?,
        PathClass::P7 => bevel::outline(&mut ctx, points, width, ends, source.ordinal)?,
        _ => return Err(unsupported("path requires coverage")),
    };
    if ends == PathEnds::Round {
        if width % 2 != 0 {
            return Err(unsupported("fractional radius"));
        }
        let [first, last] = [points[0], points[points.len() - 1]];
        for point in std::iter::once(first).chain((last != first).then_some(last)) {
            let cap = round_cap(&mut ctx, point, width / 2)?;
            region = region.union(&mut ctx, &cap)?;
        }
        mesh.stats.round_caps_approximated += 1;
    }
    let dbu = |v: &Num| {
        v.to_i64()
            .and_then(|i| i32::try_from(i).ok())
            .ok_or_else(|| unsupported("outline not representable in i32 dbu"))
    };
    region.visit_boundaries::<Error>(&mut ctx, |closed| {
        let mut ring = Rows::new(mesh.budget, 8);
        for point in closed {
            ring.push([dbu(&point.x)?, dbu(&point.y)?])?;
        }
        mesh.polygon(source, &ring.data)
    })?;
    mesh.consume(ctx.usage().work)
}
