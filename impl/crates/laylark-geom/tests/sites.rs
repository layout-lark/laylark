//! Independent language examples, degenerate witnesses and budget regressions.
use laylark_geom::{
    Box2, GeomContext, GeomLimits, GeomResult, Point, Polygon, Region, SegmentLocation,
    closest_points, parallel_projection, point_at_projection, projection_interval,
};
use laylark_num::Num;

fn error<T: std::fmt::Debug>(result: GeomResult<T>, code: &str) {
    assert_eq!(result.unwrap_err().diagnostic().unwrap().code.as_str(), code);
}

fn rect(x: i64, y: i64, u: i64, v: i64) -> Region {
    let ctx = &mut GeomContext::default();
    let b = Box2::new(ctx, Point::new(x, y), Point::new(u, v)).unwrap();
    Region::from_box(ctx, b).unwrap()
}

#[test]
fn chapter_six_sites() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let a = rect(0, 0, 4, 3);
    let zero = Point::new(0, 0);
    let unit = Point::new(1, 1);
    let g = Num::ratio(3, 2).unwrap();
    let sites = a.grid_sites(ctx, &unit, &Point::new(g.clone(), g.clone()), &zero)?;
    assert_eq!(sites.len(), 6);
    assert_eq!(sites[0].lower_left(), &zero);
    assert_eq!(sites[5].lower_left(), &Point::new(3, g));
    let hole = a.difference(ctx, &rect(1, 1, 3, 2))?;
    let sites = hole.grid_sites(ctx, &unit, &unit, &zero)?;
    assert_eq!(sites.len(), 10);
    for b in sites {
        let candidate = Region::from_box(ctx, b)?;
        assert!(hole.contains(ctx, &candidate)?);
    }
    assert!(hole.grid_sites(ctx, &Point::new(4, 3), &unit, &zero)?.is_empty());
    for bad in [Point::new(0, 1), Point::new(1, -1)] {
        error(a.grid_sites(ctx, &bad, &unit, &zero), "E6-5");
        error(Region::default().grid_sites(ctx, &unit, &bad, &zero), "E6-5");
    }
    Ok(())
}

#[test]
fn huge_offsets_and_sparse_components() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let a = rect(i64::MIN, 1, i64::MIN + 2, 3);
    let b = rect(i64::MAX - 2, 0, i64::MAX, 2);
    let unit = Point::new(1, 1);
    let origin = Point::new(Num::from(1i128 << 120), i64::MIN);
    let sites = a.union(ctx, &b)?.grid_sites(ctx, &unit, &unit, &origin)?;
    assert_eq!(sites.len(), 8);
    assert_eq!(sites[0].lower_left(), &Point::new(i64::MAX - 2, 0));
    assert_eq!(sites[2].lower_left(), &Point::new(i64::MIN, 1));
    assert_eq!(sites[7].lower_left(), &Point::new(i64::MIN + 1, 2));
    assert!(ctx.usage().work < 10000);
    let plane = rect(i64::MIN, i64::MIN, i64::MAX, i64::MAX);
    error(plane.grid_sites(ctx, &unit, &unit, &origin), "limit:geometry-work");
    Ok(())
}

#[test]
fn witness_and_blocker_intervals() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let (a, b, c, d) = (Point::new(0, 0), Point::new(4, 0), Point::new(4, 2), Point::new(0, 1));
    assert_eq!(closest_points(ctx, (&a, &b), (&c, &d))?, (a.clone(), d.clone()));
    assert!(parallel_projection(ctx, (&a, &b), (&c, &d))?.is_none());
    let e = Point::new(0, 2);
    let strip = parallel_projection(ctx, (&a, &b), (&c, &e))?.unwrap();
    assert_eq!((strip.lo, strip.hi), (Num::ZERO, Num::from(16)));
    let blocker = rect(1, 0, 3, 1).contours(ctx)?;
    let span =
        projection_interval(ctx, (&a, &b), blocker.components().next().unwrap().outer)?.unwrap();
    assert_eq!(point_at_projection(ctx, (&c, &e), (&a, &b), &span.lo)?, Some(Point::new(1, 2)));
    assert_eq!(point_at_projection(ctx, (&c, &e), (&a, &b), &span.hi)?, Some(Point::new(3, 2)));
    assert_eq!(point_at_projection(ctx, (&c, &e), (&a, &b), &Num::from(17))?, None);
    assert_eq!(point_at_projection(ctx, (&a, &d), (&a, &b), &Num::ZERO)?, None);
    assert_eq!(projection_interval(ctx, (&a, &b), &[])?, None);
    Ok(())
}

#[test]
fn isolated_contact_and_boundary_run() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let r = rect(0, 0, 2, 2);
    let line = (Point::new(-1, 1), Point::new(1, -1));
    let c = r.segment_coverage(ctx, (&line.0, &line.1))?;
    assert!(c.intersects && !c.contained && !c.meets_interior);
    let p = Point::new(2, 2);
    let q = Point::new(0, 2);
    let edge = r.segment_coverage(ctx, (&p, &q))?;
    assert!(edge.intersects && edge.contained && !edge.meets_interior);
    let pieces = r.segment_pieces(ctx, (&p, &q))?;
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].location, SegmentLocation::Boundary);
    assert_eq!(pieces[0].start, p);
    Ok(())
}

#[test]
fn budget_and_wide_cuts() -> Result<(), Box<dyn std::error::Error>> {
    let setup = &mut GeomContext::default();
    let a = rect(0, 0, 4, 3);
    let r = a.intersection(setup, &a)?;
    let unit = Point::new(1, 1);
    let limits = GeomLimits { number_bits: 4, ..GeomLimits::default() };
    let mut low = GeomContext::new(GeomLimits { scratch_bytes: 128, ..limits });
    error(r.grid_sites(&mut low, &unit, &unit, &unit), "limit:geometry-scratch");
    low.with_scratch(128, |_| Ok(()))?;
    let mut few = GeomContext::new(GeomLimits { vertices: 23, ..limits });
    error(r.grid_sites(&mut few, &unit, &unit, &unit), "limit:geometry-vertices");
    let mut ctx = GeomContext::new(limits);
    let p = Point::new(0, 0);
    let q = Point::new(15, 14);
    let poly = Polygon::new(setup, &[p.clone(), q.clone(), Point::new(0, 14)])?;
    let tri = Region::from_polygon(setup, &poly)?;
    let (a, b) = (Point::new(2, 0), Point::new(2, 15));
    error(tri.segment_coverage(&mut low, (&a, &b)), "limit:geometry-scratch");
    low.with_scratch(128, |_| Ok(()))?;
    assert!(tri.segment_coverage(&mut ctx, (&a, &b))?.meets_interior);
    error(tri.segment_pieces(&mut ctx, (&a, &b)), "limit:number-size");
    error(closest_points(&mut ctx, (&p, &q), (&a, &b)), "limit:number-size");
    error(projection_interval(&mut ctx, (&p, &q), std::slice::from_ref(&q)), "limit:number-size");
    // Accepted boxes expose both coordinates, including the upper endpoint.
    let far = rect(8, 0, 10, 2);
    let size = Point::new(Num::ratio(1, 2).unwrap(), 1);
    error(far.grid_sites(&mut ctx, &size, &unit, &unit), "limit:number-size");
    // A candidate in a hole never becomes a public value. Its x1 = 17/2 may widen.
    let frame = rect(6, 0, 11, 4).difference(setup, &rect(7, 1, 10, 3))?;
    let step = Point::new(8, 8);
    assert!(frame.grid_sites(&mut ctx, &size, &step, &Point::new(8, 1))?.is_empty());
    let mut veto = GeomContext::with_budget_hook(limits, |u| u.max_number_bits <= 4);
    error(tri.segment_coverage(&mut veto, (&a, &b)), "limit:geometry-budget");
    let data = format!("{:?}\n{:?}\n{:?}\n", ctx.usage(), low.usage(), few.usage());
    laylark_testkit::record_equal!("v1/site-limits", data.as_bytes())?;
    Ok(())
}
