use laylark_geom::{
    Box2, ContourInput, GeomContext, GeomLimits, GeomResult, Orient, Point, Polygon, Region,
    Transform,
};
use laylark_num::Num;

type Test = Result<(), Box<dyn std::error::Error>>;

fn rect(ctx: &mut GeomContext, x: i32, y: i32, u: i32, v: i32) -> GeomResult<Region> {
    let b = Box2::new(ctx, Point::new(x, y), Point::new(u, v))?;
    Region::from_box(ctx, b)
}
fn same(ctx: &mut GeomContext, a: &Region, b: &Region) -> GeomResult<bool> {
    Ok(a.contours(ctx)? == b.contours(ctx)?)
}
fn polygon(ctx: &mut GeomContext, xy: &[(i32, i32)]) -> GeomResult<Region> {
    let pts: Vec<_> = xy.iter().map(|&(x, y)| Point::new(x, y)).collect();
    let poly = Polygon::new(ctx, &pts)?;
    Region::from_polygon(ctx, &poly)
}

#[test]
fn winding_is_checked_per_group_and_per_boundary() -> Test {
    // 6.2.3 / 6.3.7: clockwise or counterclockwise is legal; mixing signs or reaching ±2 is not.
    let ctx = &mut GeomContext::default();
    let outer = [(0, 0), (5, 0), (5, 5), (0, 5)].map(|(x, y)| Point::new(x, y));
    let inner = [(1, 1), (1, 3), (3, 3), (3, 1)].map(|(x, y)| Point::new(x, y));
    let group = |holes| ContourInput { outer: &outer, holes };
    let hole = [inner.as_slice()];
    let donut = Region::from_components(ctx, &[group(&hole)])?;
    assert_eq!(donut.area(ctx)?, Num::from(21));
    let mut ccw = inner.clone();
    ccw.reverse();
    let wrong = [ccw.as_slice()];
    assert_eq!(
        Region::from_components(ctx, &[group(&wrong)])
            .unwrap_err()
            .diagnostic()
            .unwrap()
            .code
            .as_str(),
        "E6-1"
    );
    let short = [&inner[..2]];
    assert_eq!(
        Region::from_components(ctx, &[group(&short)])
            .unwrap_err()
            .diagnostic()
            .unwrap()
            .code
            .as_str(),
        "E6-3"
    );
    let mut closed = outer.to_vec();
    closed.push(outer[0].clone());
    let mut reversed = closed.clone();
    reversed.reverse();
    let filled = Region::from_boundaries(ctx, &[&closed, &reversed])?;
    assert_eq!(filled.area(ctx)?, Num::from(25));
    for invalid in [outer.as_slice(), &closed[..2]] {
        assert_eq!(
            Region::from_boundaries(ctx, &[invalid])
                .unwrap_err()
                .diagnostic()
                .unwrap()
                .code
                .as_str(),
            "E6-6"
        );
    }
    // Antiparallel keyhole bridge cancels; a retraced dangling spike has no area.
    let key = polygon(
        ctx,
        &[(0, 0), (1, 1), (1, 3), (3, 3), (3, 1), (1, 1), (0, 0), (5, 0), (5, 5), (0, 5)],
    )?;
    assert!(same(ctx, &key, &donut)?);
    assert!(Region::from_boundaries(ctx, &[])?.is_empty(ctx)?);
    Ok(())
}

#[test]
fn t_contact_preserves_all_visits_and_transforms_keep_canonical_order() -> Test {
    // 6.3.4 and 6.4.2–4: (4,1) is collinear on one visit and a sharp vertex on the other.
    let ctx = &mut GeomContext::default();
    let inputs = [
        rect(ctx, 0, 0, 6, 1)?,
        rect(ctx, 0, 0, 1, 4)?,
        rect(ctx, 0, 3, 5, 4)?,
        polygon(ctx, &[(2, 3), (4, 1), (5, 3)])?,
    ];
    let c = Region::union_regions(ctx, &inputs)?;
    let result = c.contours(ctx)?;
    let block = result.components().next().unwrap();
    let expected =
        [(0, 0), (6, 0), (6, 1), (4, 1), (1, 1), (1, 3), (2, 3), (4, 1), (5, 3), (5, 4), (0, 4)]
            .map(|(x, y)| Point::new(x, y));
    assert_eq!(block.outer, expected);
    assert_eq!(block.holes().len(), 0);
    let cut = c.fill_holes(ctx)?;
    assert!(same(ctx, &c, &cut)?);
    for o in [
        Orient::R0,
        Orient::R90,
        Orient::R180,
        Orient::R270,
        Orient::MX,
        Orient::MXR90,
        Orient::MY,
        Orient::MYR90,
    ] {
        let t = Transform::new(o, Num::ratio(1, 3)?, Num::ratio(-3, 7)?);
        let image = c.transformed(ctx, &t)?;
        let transformed =
            expected.iter().map(|p| t.apply(ctx, p)).collect::<GeomResult<Vec<_>>>()?;
        let raw = Polygon::new(ctx, &transformed)?;
        let rebuilt = Region::from_polygon(ctx, &raw)?;
        assert!(same(ctx, &image, &rebuilt)?);
        let inv = t.inverse(ctx)?;
        let back = image.transformed(ctx, &inv)?;
        assert!(same(ctx, &back, &c)?);
        assert_eq!(image.area(ctx)?, c.area(ctx)?);
    }
    Ok(())
}

#[test]
fn box_offset_error_order_and_exact_dual_axes() -> Test {
    // Spec 6.4.5. The operations preserve Box2 and report the original exact arguments.
    let ctx = &mut GeomContext::default();
    let z = Box2::new(ctx, Point::new(0, 0), Point::new(0, 2))?;
    let b = Box2::new(ctx, Point::new(0, 0), Point::new(4, 2))?;
    let neg = Num::from(-1);
    for (res, code) in [
        (z.grow(ctx, &neg, None), "E6-8"),
        (z.shrink(ctx, &Num::ZERO, None), "E6-8"),
        (b.shrink(ctx, &neg, None), "E6-5"),
        (b.grow(ctx, &Num::ZERO, Some(&neg)), "E6-5"),
        (b.shrink(ctx, &Num::from(2), Some(&Num::ZERO)), "E6-8"),
    ] {
        let d = res.unwrap_err().into_diagnostic().unwrap();
        assert_eq!(d.code.as_str(), code);
        if code == "E6-8" {
            assert_eq!(
                d.extra.iter().map(|v| v.0.as_str()).collect::<Vec<_>>(),
                ["box", "dx", "dy"]
            );
        }
    }
    let dx = Num::ratio(1, 3)?;
    let dy = Num::ratio(2, 7)?;
    let expanded = b.grow(ctx, &dx, Some(&dy))?;
    assert_eq!(expanded.lower_left(), &Point::new(-&dx, -&dy));
    assert_eq!(expanded.shrink(ctx, &dx, Some(&dy))?, b);
    let empty = Region::from_box(ctx, b)?.shrink(ctx, &Num::ONE, None)?;
    assert!(empty.is_empty(ctx)?);
    assert_eq!(empty.bbox(ctx)?, None);
    Ok(())
}

#[test]
fn offset_checks_reduced_numbers_before_formatting_diagnostics() -> Test {
    let ctx = &mut GeomContext::default();
    let x = Num::ONE.shl(&Num::from(332), 1024)?;
    let b = Box2::new(ctx, Point::new(x.clone(), -1), Point::new(x.clone(), 1))?;
    let small = Num::ONE.div(&x)?;
    let err = b.grow(ctx, &x, Some(&small)).unwrap_err();
    assert_eq!(err.diagnostic().unwrap().code.as_str(), "E6-8");
    let wide = &x + &x;
    for d in [Num::ONE.div(&wide)?, wide] {
        let err = b.grow(ctx, &x, Some(&d)).unwrap_err();
        assert_eq!(err.diagnostic().unwrap().code.as_str(), "limit:number-size");
    }
    Ok(())
}

#[test]
fn degenerate_offset_preserves_large_exact_diagnostic_fields() -> Test {
    use laylark_diag::Value;
    let ctx = &mut GeomContext::new(GeomLimits { number_bits: 1024, ..Default::default() });
    let x = Num::ONE.shl(&Num::from(512), 1024)?;
    let dx = x.div(&Num::from(3))?;
    let dy = Num::ratio(1, 7)?;
    let b = Box2::new(ctx, Point::new(x.clone(), -1), Point::new(x.clone(), 1))?;
    let d = b.grow(ctx, &dx, Some(&dy)).unwrap_err().into_diagnostic().unwrap();
    assert_eq!(d.code.as_str(), "E6-8");
    let point = |y: i32| Value::List(vec![Value::from(&x), Value::from(&Num::from(y))]);
    assert_eq!(
        d.extra,
        [
            ("box".into(), Value::List(vec![point(-1), point(1)])),
            ("dx".into(), Value::from(&dx)),
            ("dy".into(), Value::from(&dy)),
        ]
    );
    Ok(())
}

#[test]
fn booleans_are_regularized_and_exact_at_full_i64_range() -> Test {
    // 6.3.1 / 6.4.1 / 6.5.2. Two full-width diagonals intersect at (-1/2,-1/2).
    let ctx = &mut GeomContext::default();
    let lo = i64::MIN;
    let hi = i64::MAX;
    let tri = |ctx: &mut GeomContext, pts: &[Point]| {
        let p = Polygon::new(ctx, pts)?;
        Region::from_polygon(ctx, &p)
    };
    let a = tri(ctx, &[Point::new(lo, lo), Point::new(hi, lo), Point::new(hi, hi)])?;
    let b = tri(ctx, &[Point::new(lo, lo), Point::new(hi, lo), Point::new(lo, hi)])?;
    let overlap = a.intersection(ctx, &b)?;
    let at = Num::ratio(-1, 2)?;
    assert!(overlap.contains_point(ctx, &Point::new(at.clone(), at))?);
    let twice = &Num::from(u64::MAX) * &Num::from(u64::MAX);
    assert_eq!(overlap.area(ctx)?, twice.div(&Num::from(4))?);
    let x = a.xor(ctx, &b)?;
    assert_eq!(x.area(ctx)?, twice.div(&Num::from(2))?);
    let empty = Region::default();
    assert!(a.contains(ctx, &empty)?);
    assert!(!a.touches(ctx, &empty)?);
    assert!(!a.touches(ctx, &b)?);
    assert!(a.intersects(ctx, &b)?);
    // A denied cut must leave both operands reusable.
    let mut limited = GeomContext::with_budget_hook(GeomLimits::default(), |u| u.cut_points == 0);
    assert_eq!(
        a.intersection(&mut limited, &b).unwrap_err().diagnostic().unwrap().code.as_str(),
        "limit:geometry-budget"
    );
    assert!(same(ctx, &overlap, &a.intersection(&mut GeomContext::default(), &b)?)?);
    Ok(())
}
