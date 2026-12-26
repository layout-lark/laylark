use laylark_diag::Kind;
use laylark_geom::{GeomContext, GeomLimits, Orient, Point, Polygon, Transform, cross};

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn inclusive_budget_and_no_partial_shape() -> Test {
    // Spec 3.6.2: a resource abort is distinct from a language diagnostic.
    let pts = [Point::new(0, 0), Point::new(2, 0), Point::new(2, 1)];
    let ctx =
        &mut GeomContext::new(GeomLimits { vertices: 3, number_bits: 2, ..Default::default() });
    let p = Polygon::new(ctx, &pts)?;
    let err = p.transformed(ctx, &Transform::new(Orient::MX, 0, 0)).unwrap_err();
    assert_eq!(err.diagnostic().unwrap().kind, Kind::ResourceAbort);
    assert_eq!(err.diagnostic().unwrap().code.as_str(), "limit:geometry-vertices");
    assert_eq!(ctx.usage().vertices, 3);
    assert_eq!(ctx.usage().max_number_bits, 2);
    assert_eq!(p.points(), &pts);
    assert_eq!(p.transformed(ctx, &Transform::new(Orient::R0, 0, 0))?, p);
    assert_eq!(ctx.usage().vertices, 3);
    let invalid = Polygon::new(ctx, &pts[..2]).unwrap_err();
    assert_eq!(invalid.diagnostic().unwrap().kind, Kind::Error);
    Ok(())
}

#[test]
fn bit_limit_allows_cancellation_but_checks_predicate_results() -> Test {
    // Spec 3.6.2, F.1.3: even when cancellation leaves zero, both products may be large.
    let a = Point::new(0, 0);
    let b = Point::new(7, 7);
    let mut ctx = GeomContext::new(GeomLimits { number_bits: 5, ..Default::default() });
    assert_eq!(
        cross(&mut ctx, &a, &b, &Point::new(0, 7)).unwrap_err().diagnostic().unwrap().code.as_str(),
        "limit:number-size"
    );
    assert_eq!(cross(&mut ctx, &a, &b, &b)?.to_i64(), Some(0));
    assert_eq!(ctx.usage().max_number_bits, 6);
    Ok(())
}

#[test]
fn wide_internal_geometry_returns_reduced_coordinates() -> Test {
    use laylark_geom::{Box2, SegmentIntersection, intersect_segments};
    let mut ctx = GeomContext::new(GeomLimits { number_bits: 4, ..Default::default() });
    let a = Point::new(9, 9);
    let b = Point::new(15, 15);
    let bounds = Box2::new(&mut ctx, a.clone(), b.clone())?;
    assert_eq!(bounds.center(&mut ctx)?, Point::new(12, 12));
    let hit = intersect_segments(&mut ctx, &a, &b, &Point::new(9, 15), &Point::new(15, 9))?;
    assert_eq!(hit, SegmentIntersection::Point(Point::new(12, 12)));
    assert!(ctx.usage().max_number_bits > 4);
    Ok(())
}

#[test]
fn short_holed_walk_admits_all_vertices_before_bridge_search() -> Test {
    use laylark_geom::{ContourInput, GeomResult, Region};
    let outer = [(0, 0), (12, 0), (12, 10), (0, 10)].map(|(x, y)| Point::new(x, y));
    let hole = [(2, 2), (2, 4), (4, 4), (4, 2)].map(|(x, y)| Point::new(x, y));
    let region = Region::from_components(
        &mut GeomContext::default(),
        &[ContourInput { outer: &outer, holes: &[&hole] }],
    )?;
    let mut baseline = GeomContext::default();
    region.contours(&mut baseline)?;
    // Four outer + four hole vertices + two bridge returns + closure.
    let mut limited = GeomContext::new(GeomLimits {
        work: baseline.usage().work,
        vertices: 10,
        ..Default::default()
    });
    let err = region
        .visit_boundaries(&mut limited, |_| -> GeomResult<()> {
            panic!("vertex rejection must precede emission")
        })
        .unwrap_err();
    assert_eq!(err.diagnostic().unwrap().code.as_str(), "limit:geometry-vertices");
    assert_eq!(limited.usage(), baseline.usage());
    let mut exact = GeomContext::new(GeomLimits { vertices: 11, ..Default::default() });
    let mut emitted = 0;
    region.visit_boundaries(&mut exact, |xy| -> GeomResult<()> {
        emitted += 1;
        assert_eq!(xy.len(), 11);
        assert_eq!(xy.first(), xy.last());
        Ok(())
    })?;
    assert_eq!(emitted, 1);
    assert_eq!(exact.usage().vertices, 11);
    Ok(())
}

#[test]
fn scoped_scratch_and_overflow_are_checked_before_admission() -> Test {
    // Spec 3.6.2: count fixed units independently of usize and release scratch on failure.
    let mut ctx = GeomContext::new(GeomLimits { scratch_bytes: 10, ..Default::default() });
    let e = ctx.with_scratch(4, |ctx| ctx.with_scratch(7, |_| Ok(()))).unwrap_err();
    assert_eq!(e.diagnostic().unwrap().code.as_str(), "limit:geometry-scratch");
    ctx.with_scratch(10, |_| Ok(()))?;
    assert_eq!(ctx.usage().peak_scratch_bytes, 10);
    let mut ctx = GeomContext::default();
    ctx.work(u64::MAX)?;
    let e = ctx.work(1).unwrap_err();
    assert_eq!(ctx.usage().work, u64::MAX);
    assert_eq!(e.diagnostic().unwrap().code.as_str(), "limit:geometry-work");
    assert!(e.to_string().contains("18446744073709551616"));
    Ok(())
}
