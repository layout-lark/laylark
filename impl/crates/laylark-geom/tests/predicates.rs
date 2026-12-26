use laylark_geom::{
    GeomContext, Point, SegmentIntersection as Hit, cross, dot, intersect_segments,
    signed_double_area,
};
use laylark_num::Num;

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn determinants_at_both_integer_limits_and_fractional_shoelace() -> Test {
    // Spec 6.2.3, 6.3.4, 6.5.1. Each coordinate difference fits i128; its square need not.
    let ctx = &mut GeomContext::default();
    let a = Point::new(i64::MIN, i64::MIN);
    let b = Point::new(i64::MAX, i64::MIN);
    let c = Point::new(i64::MIN, i64::MAX);
    let span = Num::from(u64::MAX);
    let square = &span * &span;
    assert_eq!(cross(ctx, &a, &b, &c)?, square);
    assert_eq!(cross(ctx, &a, &c, &b)?, -&square);
    assert_eq!(dot(ctx, &a, &b, &b)?, square);
    assert_eq!(cross(ctx, &a, &b, &b)?, Num::ZERO);
    assert_eq!(signed_double_area(ctx, &[a, b, c])?, square);
    let ring =
        [Point::new(0, 0), Point::new(Num::ratio(2, 3)?, 0), Point::new(0, Num::ratio(1, 7)?)];
    let area2 = signed_double_area(ctx, &ring)?;
    assert_eq!(area2, Num::ratio(2, 21)?);
    assert_eq!(signed_double_area(ctx, &[])?, Num::ZERO);
    laylark_testkit::record_equal!("primitives/exact", format!("{square}\n{area2}\n").as_bytes())?;
    Ok(())
}

#[test]
fn crossings_and_contact_do_not_depend_on_edge_order() -> Test {
    // Spec 6.2.3, 6.7.1. Closed-segment results include point contacts and entire overlaps.
    let ctx = &mut GeomContext::default();
    let cases = [
        ([(0, 0), (3, 1), (2, 0), (2, 1)], Hit::Point(Point::new(2, Num::ratio(2, 3)?))),
        ([(0, 0), (2, 0), (1, 0), (1, 1)], Hit::Point(Point::new(1, 0))),
        ([(1, 0), (1, 3), (1, 1), (1, 5)], Hit::Overlap(Point::new(1, 1), Point::new(1, 3))),
        ([(0, 1), (1, 0), (1, 0), (2, -1)], Hit::Point(Point::new(1, 0))),
        ([(0, 0), (1, 0), (2, 0), (3, 0)], Hit::Disjoint),
        ([(0, 0), (0, 0), (-1, -1), (1, 1)], Hit::Point(Point::new(0, 0))),
        ([(0, 1), (0, 1), (-1, -1), (1, 1)], Hit::Disjoint),
        ([(1, 1), (1, 1), (2, 2), (2, 2)], Hit::Disjoint),
    ];
    for (xy, expected) in cases {
        let [a, b, c, d] = xy.map(|(x, y)| Point::new(x, y));
        for (p, q) in [(&a, &b), (&b, &a)] {
            for (r, s) in [(&c, &d), (&d, &c)] {
                assert_eq!(intersect_segments(ctx, p, q, r, s)?, expected);
                assert_eq!(intersect_segments(ctx, r, s, p, q)?, expected);
            }
        }
    }
    Ok(())
}

#[test]
fn translated_cross_products_match_direct_rational_arithmetic() -> Test {
    // Spec 6.3.4: signs around a common vertex are translation invariant.
    let ctx = &mut GeomContext::default();
    let shift = Num::from(2).pow(&Num::from(250), 300)?;
    for i in -8..=8 {
        let a = Point::new(shift.clone(), Num::ratio(i, 3)?);
        let b = Point::new(&shift + &Num::ratio(i + 1, 5)?, Num::ratio(1 - i, 7)?);
        let c = Point::new(&shift - &Num::ratio(i, 7)?, i);
        let reference = (&b.x - &a.x).mul(&(&c.y - &a.y)).sub(&(&b.y - &a.y).mul(&(&c.x - &a.x)));
        assert_eq!(cross(ctx, &a, &b, &c)?, reference);
    }
    Ok(())
}
