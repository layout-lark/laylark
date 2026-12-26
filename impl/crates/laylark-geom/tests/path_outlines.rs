//! Consumer and resource regressions beyond the 0.1 path vectors.
use laylark_geom::{
    Box2, GeomContext, GeomLimits, GeomResult, Path, PathClass, PathEnd, Point, RecordFields,
    RecordShape, Region, XyKind,
};
use laylark_num::Num;

fn error<T: std::fmt::Debug>(r: GeomResult<T>, code: &str) {
    assert_eq!(r.unwrap_err().diagnostic().unwrap().code.as_str(), code);
}

fn rect(x: i64, y: i64, u: i64, v: i64) -> Region {
    let ctx = &mut GeomContext::default();
    let b = Box2::new(ctx, Point::new(x, y), Point::new(u, v)).unwrap();
    Region::from_box(ctx, b).unwrap()
}

#[test]
fn p6_strict_contact_and_grid() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let pts = [Point::new(0, 0), Point::new(1, 1)];
    let p = Path::new(ctx, &pts, Num::from(2), PathEnd::Flush, Num::ZERO, Num::ZERO)?;
    let view = p.outline(ctx)?;
    assert_eq!(view.class(), PathClass::P6);
    error(p.bbox(ctx, None), "E3-11");
    error(view.bbox(ctx, Some(&Num::ZERO)), "E6-5");
    let g = Num::ratio(1, 1000).unwrap();
    let bounds = view.bbox(ctx, Some(&g))?.unwrap();
    assert_eq!(bounds.x0(), &Num::ratio(-708, 1000).unwrap());
    assert_eq!(bounds.y1(), &Num::ratio(1708, 1000).unwrap());
    // Strict separation on the rational flush end x+y=0, even at a shared vertex.
    assert!(!view.intersects_interior(ctx, &rect(-2, -2, 0, 0))?);
    let touch = [Point::new(-1, 1), Point::new(1, -1), Point::new(-1, -1), Point::new(-1, 1)];
    let half = Region::from_boundaries(ctx, &[&touch])?;
    assert!(!view.intersects_interior(ctx, &half)?);
    let tiny = Num::ONE.div(&Num::from(1i128 << 100)).unwrap();
    let near = Box2::new(ctx, Point::new(-2, -2), Point::new(0, tiny.clone()))?;
    let penetrating = Region::from_box(ctx, near)?;
    assert!(view.intersects_interior(ctx, &penetrating)?);
    let near_exhausted =
        Path::new(ctx, &pts, Num::from(2), PathEnd::Custom, Num::from(-1), Num::ZERO)?;
    let exact = near_exhausted.bbox(ctx, Some(&tiny))?.unwrap();
    assert_eq!(exact.lower_left(), &Point::new(0, 0));
    assert_eq!(exact.x1(), &(&Num::ONE + &Num::ratio(1, 2).unwrap().sqrt_ceil_to(&tiny).unwrap()));
    Ok(())
}

#[test]
fn p2_disk_tangency_and_holes() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let pts = [Point::new(0, 0), Point::new(0, 0)];
    let ring = rect(-3, -3, 3, 3).difference(ctx, &rect(-1, -1, 1, 1))?;
    for (width, hit) in [(0, false), (2, false), (3, true)] {
        let p = Path::new(ctx, &pts, Num::from(width), PathEnd::Round, Num::ZERO, Num::ZERO)?;
        let view = p.outline(ctx)?;
        assert_eq!(view.intersects_interior(ctx, &ring)?, hit);
        assert_eq!(view.bbox(ctx, None)?.is_none(), width == 0);
        error(view.to_region(ctx), "E6-2");
    }
    let p = Path::new(
        ctx,
        &[Point::new(0, 0), Point::new(2, 0)],
        Num::ZERO,
        PathEnd::Round,
        Num::ZERO,
        Num::ZERO,
    )?;
    assert!(p.bbox(ctx, None)?.is_some());
    assert!(!p.outline(ctx)?.intersects_interior(ctx, &rect(-1, -1, 3, 3))?);
    Ok(())
}

#[test]
fn record_geometry_and_positions() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let pts =
        [Point::new(0, 0), Point::new(2, 0), Point::new(2, 2), Point::new(0, 2), Point::new(0, 0)];
    for kind in [XyKind::Box, XyKind::Node, XyKind::Boundary] {
        let rec = RecordShape::from_xy(ctx, kind.clone(), &pts, RecordFields::default())?;
        assert!(rec.path_outline(ctx)?.is_none());
        assert_eq!(rec.bbox(ctx, None)?, Some(rec.xy_bounds(ctx)?));
        if kind == XyKind::Boundary {
            assert_eq!(Region::from_record(ctx, &rec)?.area(ctx)?, Num::from(4));
        } else {
            error(Region::from_record(ctx, &rec), "E6-4");
        }
    }
    Ok(())
}

#[test]
fn wide_coefficients_are_internal_until_requested() -> GeomResult<()> {
    let setup = &mut GeomContext::default();
    let p = Path::new(
        setup,
        &[Point::new(0, 0), Point::new(10, 10)],
        Num::from(2),
        PathEnd::Flush,
        Num::ZERO,
        Num::ZERO,
    )?;
    let view = p.outline(setup)?;
    let limits = GeomLimits { number_bits: 4, ..GeomLimits::default() };
    let ctx = &mut GeomContext::new(limits);
    assert!(view.intersects_interior(ctx, &rect(0, 0, 1, 1))?);
    assert!(ctx.usage().max_number_bits > 4);
    assert_eq!(view.bbox(ctx, Some(&Num::ONE))?.unwrap().upper_right(), &Point::new(11, 11));
    error(view.p6_corners(ctx), "limit:number-size");
    error(view.bbox(ctx, Some(&Num::from(16))), "limit:number-size");
    let tight = &mut GeomContext::new(GeomLimits { number_bits: 3, ..limits });
    error(view.intersects_interior(tight, &rect(0, 0, 1, 1)), "limit:number-size");
    let veto = &mut GeomContext::with_budget_hook(limits, |u| u.max_number_bits <= 4);
    error(view.bbox(veto, Some(&Num::ONE)), "limit:geometry-budget");
    Ok(())
}

#[test]
fn manhattan_bounds_stream_and_budget_failures_propagate() -> Result<(), Box<dyn std::error::Error>>
{
    let setup = &mut GeomContext::default();
    let pts = [0, 8, 4, 14].map(|x| Point::new(x, 0));
    let p = Path::new(setup, &pts, Num::ONE, PathEnd::Flush, Num::ZERO, Num::ZERO)?;
    let view = p.outline(setup)?;
    let limits = GeomLimits { number_bits: 4, ..GeomLimits::default() };
    let mut ctx = GeomContext::new(limits);
    // 8.5 is hidden inside the union. Only the surviving edges must fit.
    let region = view.to_region(&mut ctx)?;
    let b = region.bbox(&mut ctx)?;
    assert_eq!(region.area(&mut ctx)?, Num::from(14));
    let mut tight = GeomContext::new(GeomLimits { scratch_bytes: 128, ..limits });
    assert_eq!(view.bbox(&mut tight, None)?, b);
    assert_eq!(tight.usage().peak_scratch_bytes, 0);
    error(view.to_region(&mut tight), "limit:geometry-scratch");
    tight.with_scratch(128, |_| Ok(()))?;
    let mut few = GeomContext::new(GeomLimits { vertices: 1, ..limits });
    error(view.to_region(&mut few), "limit:geometry-vertices");
    let mut short = GeomContext::new(GeomLimits { work: 3, ..limits });
    error(view.bbox(&mut short, None), "limit:geometry-work");
    let data =
        format!("{:?}\n{:?}\n{:?}\n{:?}\n", ctx.usage(), tight.usage(), few.usage(), short.usage());
    laylark_testkit::record_equal!("v1/outline-limits", data.as_bytes())?;
    Ok(())
}
