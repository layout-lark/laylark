//! Independent section 6 examples and budget boundaries for I-04 v1.
use laylark_geom::{
    Box2, GeomContext, GeomLimits, GeomResult, Measure, Path, PathClass, PathEnd, Point, Polygon,
    RecordFields, RecordShape, Region, XyKind, quadratic_sign, segment_distance_cmp,
    segment_distance_squared,
};
use laylark_num::Num;
use std::cmp::Ordering;

fn error<T: std::fmt::Debug>(result: GeomResult<T>, code: &str) {
    assert_eq!(result.unwrap_err().diagnostic().unwrap().code.as_str(), code);
}

fn rect(x: i64, y: i64, u: i64, v: i64) -> Region {
    let ctx = &mut GeomContext::default();
    let b = Box2::new(ctx, Point::new(x, y), Point::new(u, v)).unwrap();
    Region::from_box(ctx, b).unwrap()
}

#[test]
fn exact_and_rounded() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let a = rect(0, 0, 1, 1);
    let b = rect(2, 2, 3, 3);
    let g = Num::ratio(1, 1000).unwrap();
    error(a.min_distance(ctx, &b, Measure::Exact), "E6-7");
    for (mode, n) in [("floor", 1414), ("ceil", 1415), ("round", 1414)] {
        let m = Measure::from_args(Some(&g), Some(mode))?;
        assert_eq!(a.min_distance(ctx, &b, m)?, Some(Num::ratio(n, 1000).unwrap()));
    }
    let two = Num::from(2);
    assert_eq!(a.min_distance(ctx, &rect(2, 0, 3, 1), Measure::Round(&two))?, Some(two));
    assert_eq!(a.min_space(ctx, Measure::Exact)?, None);
    let notch = rect(0, 0, 5, 4).difference(ctx, &rect(1, 1, 4, 5))?;
    assert_eq!(notch.min_width(ctx, Measure::Exact)?, Some(Num::ONE));
    assert_eq!(notch.min_space(ctx, Measure::Exact)?, Some(Num::from(3)));
    let pts = [Point::new(0, 0), Point::new(3, 0), Point::new(0, 4)];
    let triangle = Polygon::new(ctx, &pts)?;
    // Section 6 counts adjacent facing edges at an acute corner. Appendix B filters them.
    assert_eq!(
        Region::from_polygon(ctx, &triangle)?.min_width(ctx, Measure::Exact)?,
        Some(Num::ZERO)
    );
    Ok(())
}

#[test]
fn calls_and_empty_sets() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let empty = Region::default();
    let a = rect(0, 0, 5, 5);
    let b = rect(1, 1, 3, 3);
    assert!(a.encloses(ctx, &b, &Num::ONE)?);
    assert!(!a.encloses(ctx, &b, &Num::ratio(11, 10).unwrap())?);
    assert!(a.encloses(ctx, &a, &Num::ZERO)?);
    assert!(!a.encloses(ctx, &a, &Num::ONE)?);
    assert!(empty.encloses(ctx, &empty, &Num::ONE)?);
    assert!(!a.difference(ctx, &b)?.encloses(ctx, &b, &Num::ZERO)?);
    error(a.encloses(ctx, &empty, &Num::from(-1)), "E6-5");
    assert_eq!(Measure::from_args(None, None)?, Measure::Exact);
    error(Measure::from_args(Some(&Num::ONE), None), "E3-8");
    error(Measure::from_args(None, Some("round")), "E3-8");
    error(Measure::from_args(Some(&Num::ONE), Some("trunc")), "E6-5");
    error(Measure::from_args(Some(&Num::ZERO), Some("floor")), "E6-5");
    error(empty.min_width(ctx, Measure::Ceil(&Num::ZERO)), "E6-5");
    error(quadratic_sign(ctx, &Num::ONE, &Num::ONE, &Num::ZERO), "E2-3");
    let p = Point::new(0, 0);
    let negative = Num::from(-1);
    error(segment_distance_cmp(ctx, (&p, &p), (&p, &p), &negative), "E6-5");
    error(quadratic_sign(ctx, &Num::ONE, &Num::ONE, &negative), "E2-3");
    error(Measure::from_args(Some(&negative), Some("floor")), "E6-5");
    Ok(())
}

#[test]
fn explicit_grid_charges_the_square() -> GeomResult<()> {
    let a = rect(0, 0, 1, 1);
    let grid = Num::ratio(1, 32767).unwrap();
    for mode in [Measure::Floor, Measure::Ceil, Measure::Round] {
        let mut one = GeomContext::default();
        let mut fine = GeomContext::default();
        assert_eq!(a.min_width(&mut one, mode(&Num::ONE))?, Some(Num::ONE));
        assert_eq!(a.min_width(&mut fine, mode(&grid))?, Some(Num::ONE));
        assert_eq!(fine.usage().work - one.usage().work, 2 * (grid.bit_size() - 1));
        assert!(fine.usage().max_number_bits > (&grid * &grid).bit_size());
    }
    Ok(())
}

#[test]
fn runs_are_local_to_classification() -> GeomResult<()> {
    let ctx = &mut GeomContext::default();
    let a = Point::new(0, 0);
    let b = Point::new(3, 4);
    let c = Point::new(6, 8);
    let pts = [a.clone(), a.clone(), b.clone(), b.clone(), c.clone(), c];
    for (extension, class) in [(-10, PathClass::P4), (-9, PathClass::P5)] {
        let path =
            Path::new(ctx, &pts, Num::ONE, PathEnd::Custom, Num::from(extension), Num::ZERO)?;
        assert_eq!(path.classify(ctx)?, class);
        assert_eq!(path.points(), pts);
    }
    let turn = Path::new(ctx, &[a.clone(), b, a], Num::ONE, PathEnd::Flush, Num::ZERO, Num::ZERO)?;
    assert_eq!(turn.classify(ctx)?, PathClass::P7);
    let node = RecordShape::from_xy(ctx, XyKind::Node, &pts, RecordFields::default())?;
    assert_eq!(node.path_class(ctx)?, None);
    Ok(())
}

#[test]
fn wide_temporaries_and_boolean_overlay() -> GeomResult<()> {
    let limits = GeomLimits { number_bits: 4, ..GeomLimits::default() };
    let ctx = &mut GeomContext::new(limits);
    let p = Point::new(0, 0);
    let q = Point::new(15, 0);
    let edges = ((&p, &p), (&q, &q));
    assert_eq!(segment_distance_cmp(ctx, edges.0, edges.1, &Num::from(15))?, Ordering::Equal);
    assert!(ctx.usage().max_number_bits >= 8);
    error(segment_distance_squared(ctx, edges.0, edges.1), "limit:number-size");
    error(segment_distance_cmp(ctx, edges.0, edges.1, &Num::from(16)), "limit:number-size");
    let a = rect(-1, 0, 0, 1);
    assert_eq!(a.min_distance(ctx, &rect(14, 0, 15, 1), Measure::Exact)?, Some(Num::from(14)));
    error(
        a.min_distance(ctx, &rect(14, 0, 15, 1), Measure::Ceil(&Num::from(8))),
        "limit:number-size",
    );
    let pts = [Point::new(0, 0), Point::new(15, 14), Point::new(0, 14)];
    let poly = Polygon::new(ctx, &pts)?;
    let triangle = Region::from_polygon(ctx, &poly)?;
    let cut = rect(2, 0, 3, 12);
    // The clipped contour would expose 28/15. Both predicates only inspect its existence.
    error(triangle.intersection(ctx, &cut), "limit:number-size");
    assert_eq!(triangle.min_distance(ctx, &cut, Measure::Exact)?, Some(Num::ZERO));
    assert!(!triangle.encloses(ctx, &cut, &Num::ZERO)?);
    error(quadratic_sign(ctx, &Num::from(16), &Num::ZERO, &Num::ONE), "limit:number-size");
    let mut veto = GeomContext::with_budget_hook(limits, |u| u.max_number_bits <= 4);
    error(segment_distance_cmp(&mut veto, edges.0, edges.1, &Num::ONE), "limit:geometry-budget");
    Ok(())
}

#[test]
fn aborts_release_scratch_and_restore_limits() -> Result<(), Box<dyn std::error::Error>> {
    let mut setup = GeomContext::default();
    let a = rect(0, 0, 8, 8).intersection(&mut setup, &rect(1, 1, 10, 10))?;
    let mut ctx =
        GeomContext::new(GeomLimits { scratch_bytes: 63, number_bits: 4, ..GeomLimits::default() });
    error(a.min_space(&mut ctx, Measure::Exact), "limit:geometry-scratch");
    error(a.min_distance(&mut ctx, &a, Measure::Exact), "limit:geometry-scratch");
    ctx.with_scratch(63, |_| Ok(()))?;
    error(a.min_width(&mut ctx, Measure::Round(&Num::from(16))), "limit:number-size");
    let mut short = GeomContext::new(GeomLimits { work: 9, ..GeomLimits::default() });
    error(a.min_width(&mut short, Measure::Exact), "limit:geometry-work");
    let record = format!("{:?}\n{:?}\n", ctx.usage(), short.usage());
    laylark_testkit::record_equal!("v1/measure-limits", record.as_bytes())?;
    Ok(())
}
