//! Section 9.24: offset construction can leave the coordinate range temporarily.
use laylark_diag::{Kind, Value};
use laylark_geom::{Box2, GeomContext, GeomLimits, GeomResult, Point, Region};
use laylark_num::Num;

type Test = Result<(), Box<dyn std::error::Error>>;

fn boundary_box(
    ctx: &mut GeomContext,
    bits: u64,
    negative: bool,
) -> Result<Box2, Box<dyn std::error::Error>> {
    let m = &Num::ONE.shl(&Num::from(bits), bits + 1)? - &Num::ONE;
    let inner = &m - &Num::from(4);
    let (lo, hi) = if negative { (-&m, -&inner) } else { (inner, m) };
    Ok(Box2::new(ctx, Point::new(lo, 0), Point::new(hi, 1))?)
}

fn limits() -> [GeomLimits; 3] {
    assert_eq!(GeomLimits::default().number_bits, 333);
    [
        GeomLimits::default(),
        GeomLimits { number_bits: 4, ..Default::default() },
        GeomLimits { number_bits: 512, ..Default::default() },
    ]
}

fn assert_abort<T: std::fmt::Debug>(result: GeomResult<T>, code: &str) {
    let d = result.unwrap_err().into_diagnostic().unwrap();
    assert_eq!((d.kind, d.code.as_str()), (Kind::ResourceAbort, code));
}

#[test]
fn collapsed_box_reports_input_fields() -> Test {
    for limits in limits() {
        for negative in [false, true] {
            let ctx = &mut GeomContext::new(limits);
            let b = boundary_box(ctx, limits.number_bits, negative)?;
            let dx = Num::from(5);
            let d = b.shrink(ctx, &dx, Some(&Num::ZERO)).unwrap_err().into_diagnostic().unwrap();
            assert_eq!((d.kind, d.code.as_str()), (Kind::Error, "E6-8"));
            let point = |p: &Point| Value::List(vec![(&p.x).into(), (&p.y).into()]);
            assert_eq!(
                d.extra,
                [
                    (
                        "box".into(),
                        Value::List(vec![point(b.lower_left()), point(b.upper_right())])
                    ),
                    ("dx".into(), Value::from(&dx)),
                    ("dy".into(), Value::from(&Num::ZERO)),
                ]
            );
            assert_eq!(ctx.usage().max_number_bits, limits.number_bits + 1);
        }
    }
    Ok(())
}

#[test]
fn erosion_discards_wide_swept_vertices() -> Test {
    for limits in limits() {
        for negative in [false, true] {
            let ctx = &mut GeomContext::new(limits);
            let b = boundary_box(ctx, limits.number_bits, negative)?;
            let expected = Box2::new(
                ctx,
                Point::new(b.x0() + &Num::ONE, 0),
                Point::new(b.x1() - &Num::ONE, 1),
            )?;
            let input = Region::from_box(ctx, b.clone())?;
            let result = input.shrink(ctx, &Num::ONE, Some(&Num::ZERO))?;
            assert!(ctx.usage().max_number_bits > limits.number_bits);
            assert_eq!(result.contours(ctx)?, Region::from_box(ctx, expected)?.contours(ctx)?);
            assert_abort(b.grow(ctx, &Num::ONE, Some(&Num::ZERO)), "limit:number-size");
            assert!(input.shrink(ctx, &Num::from(5), Some(&Num::ZERO))?.is_empty(ctx)?);
        }
    }
    Ok(())
}

#[test]
fn inputs_and_final_reduced_coordinates_are_checked() -> Test {
    let mut ctx = GeomContext::new(GeomLimits { number_bits: 4, ..Default::default() });
    let wide = boundary_box(&mut GeomContext::default(), 5, false)?;
    let wide_region = Region::from_box(&mut GeomContext::default(), wide.clone())?;
    assert_abort(wide.shrink(&mut ctx, &Num::from(5), None), "limit:number-size");
    for dx in [Num::ZERO, Num::ONE] {
        assert_abort(wide_region.shrink(&mut ctx, &dx, None), "limit:number-size");
    }
    let b = boundary_box(&mut ctx, 4, false)?;
    let r = Region::from_box(&mut ctx, b.clone())?;
    // 1/16 exceeds the input denominator limit. 1/2 fits but yields 23/2 and 29/2.
    for dx in [Num::ratio(1, 16)?, Num::ratio(1, 2)?] {
        assert_abort(b.shrink(&mut ctx, &dx, Some(&Num::ZERO)), "limit:number-size");
        assert_abort(r.shrink(&mut ctx, &dx, Some(&Num::ZERO)), "limit:number-size");
    }
    // The final outer fits, but the enlarged hole's left edge lies at 19/6.
    let outer = Box2::new(&mut ctx, Point::new(0, 0), Point::new(7, 7))?;
    let hole = Box2::new(&mut ctx, Point::new(Num::ratio(11, 3)?, 2), Point::new(5, 4))?;
    let shell = Region::from_box(&mut ctx, outer)?;
    let void = Region::from_box(&mut ctx, hole)?;
    let holed = shell.difference(&mut ctx, &void)?;
    assert_abort(holed.shrink(&mut ctx, &Num::ratio(1, 2)?, Some(&Num::ZERO)), "limit:number-size");
    Ok(())
}

#[test]
fn only_surviving_reduced_denominators_are_limited() -> Test {
    let mut ctx = GeomContext::new(GeomLimits { number_bits: 4, ..Default::default() });
    let dx = Num::ratio(1, 10)?;
    // The discarded sweep corner is -1/30. Both surviving endpoints fit four bits.
    let b = Box2::new(&mut ctx, Point::new(Num::ratio(1, 15)?, 0), Point::new(1, 1))?;
    let input = Region::from_box(&mut ctx, b)?;
    let result = input.shrink(&mut ctx, &dx, Some(&Num::ZERO))?;
    let expected =
        Box2::new(&mut ctx, Point::new(Num::ratio(1, 6)?, 0), Point::new(Num::ratio(9, 10)?, 1))?;
    assert_eq!(
        result.contours(&mut ctx)?,
        Region::from_box(&mut ctx, expected)?.contours(&mut ctx)?
    );
    assert!(ctx.usage().max_number_bits > 4);

    // With 1/3 + 1/7 the surviving coordinate is 10/21.
    let b = Box2::new(&mut ctx, Point::new(Num::ratio(1, 3)?, 0), Point::new(1, 1))?;
    let dx = Num::ratio(1, 7)?;
    assert_abort(b.shrink(&mut ctx, &dx, Some(&Num::ZERO)), "limit:number-size");
    let input = Region::from_box(&mut ctx, b)?;
    assert_abort(input.shrink(&mut ctx, &dx, Some(&Num::ZERO)), "limit:number-size");
    Ok(())
}

#[test]
fn erosion_keeps_work_scratch_and_peak_vetoes() -> Test {
    let ctx = &mut GeomContext::default();
    let b = boundary_box(ctx, 333, false)?;
    let r = Region::from_box(ctx, b.clone())?;
    let run = |ctx: &mut GeomContext| r.shrink(ctx, &Num::ONE, Some(&Num::ZERO));
    let mut reference = GeomContext::default();
    run(&mut reference)?;
    let usage = reference.usage();
    let mut exact = GeomContext::new(GeomLimits {
        work: usage.work,
        vertices: usage.vertices,
        scratch_bytes: usage.peak_scratch_bytes,
        ..Default::default()
    });
    run(&mut exact)?;
    assert_eq!(exact.usage(), usage);
    for (limits, code) in [
        (GeomLimits { work: usage.work - 1, ..Default::default() }, "limit:geometry-work"),
        (
            GeomLimits { scratch_bytes: usage.peak_scratch_bytes - 1, ..Default::default() },
            "limit:geometry-scratch",
        ),
        (
            GeomLimits { vertices: usage.vertices - 1, ..Default::default() },
            "limit:geometry-vertices",
        ),
    ] {
        let mut limited = GeomContext::new(limits);
        assert_abort(run(&mut limited), code);
        limited.with_scratch(limits.scratch_bytes, |_| Ok(()))?;
    }
    let mut veto =
        GeomContext::with_budget_hook(GeomLimits::default(), |u| u.max_number_bits <= 333);
    assert_abort(run(&mut veto), "limit:geometry-budget");
    assert_abort(b.grow(&mut veto, &Num::ONE, Some(&Num::ZERO)), "limit:number-size");
    Ok(())
}
