use laylark_geom::{Box2, GeomContext, Orient, Path, PathEnd, Point, Polygon, Text, Transform};
use laylark_num::Num;

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn exact_box_attributes_and_degenerate_bounds() -> Test {
    // Spec 6.2.1, 6.5.1: lower/upper normalize independently; a box may be a line.
    let ctx = &mut GeomContext::default();
    let b = Box2::new(ctx, Point::new(8, 4), Point::new(2, 14))?;
    assert_eq!(b.lower_left(), &Point::new(2, 4));
    assert_eq!(b.upper_right(), &Point::new(8, 14));
    assert_eq!((b.width(ctx)?, b.height(ctx)?), (6.into(), 10.into()));
    assert_eq!(b.center(ctx)?, Point::new(5, 9));
    let lo = Num::ratio(1, 3)?;
    let line = Box2::new(ctx, Point::new(lo.clone(), 0), Point::new(lo.clone(), 1))?;
    assert!(line.is_degenerate());
    assert_eq!(line.center(ctx)?, Point::new(lo, Num::ratio(1, 2)?));
    Ok(())
}

#[test]
fn polygon_strips_only_one_sentinel_and_keeps_original_xy() -> Test {
    // Spec 6.2.2: preserve raw winding, collinear visits and isolated self contact.
    let ctx = &mut GeomContext::default();
    let p =
        [Point::new(1, 1), Point::new(3, 1), Point::new(2, 1), Point::new(1, 1), Point::new(1, 1)];
    let polygon = Polygon::new(ctx, &p)?;
    assert_eq!(polygon.points(), &p[..4]);
    let transform = Transform::new(Orient::MX, 2, 0);
    let moved = polygon.transformed(ctx, &transform)?;
    assert_eq!(
        moved.points(),
        &[Point::new(3, -1), Point::new(5, -1), Point::new(4, -1), Point::new(3, -1)]
    );
    assert_eq!(polygon.bbox(ctx)?.upper_right(), &Point::new(3, 1));
    let err = Polygon::new(ctx, &[p[0].clone(), p[1].clone(), p[0].clone()]).unwrap_err();
    assert_eq!(err.diagnostic().unwrap().code.as_str(), "E6-3");
    let bow = [Point::new(0, 0), Point::new(2, 2), Point::new(2, 0), Point::new(0, 2)];
    assert_eq!(Polygon::new(ctx, &bow)?.points(), bow);
    Ok(())
}

#[test]
fn all_orientations_and_inverse_with_fractional_offset() -> Test {
    // Spec 6.4.2–4: forward is orient then translate, inverse subtracts before unorienting.
    let ctx = &mut GeomContext::default();
    let p = Point::new(1, 2);
    let offset = Num::ratio(-2, 3)?;
    let mut bytes = String::new();
    for (name, x, y) in [
        ("R0", 1, 2),
        ("R90", -2, 1),
        ("R180", -1, -2),
        ("R270", 2, -1),
        ("MX", 1, -2),
        ("MXR90", 2, 1),
        ("MY", -1, 2),
        ("MYR90", -2, -1),
    ] {
        let transform = Transform::new(name.parse()?, offset.clone(), 3);
        let q = transform.apply(ctx, &p)?;
        assert_eq!(q, Point::new(&Num::from(x) + &offset, y + 3));
        assert_eq!(transform.inverse(ctx)?.apply(ctx, &q)?, p);
        bytes.push_str(&format!("{name} {} {}\n", q.x, q.y));
    }
    assert_eq!("R45".parse::<Orient>().unwrap_err().diagnostic().unwrap().code.as_str(), "E6-3");
    let mx = Transform::new(Orient::MY, 0, 0);
    assert_eq!(mx.apply(ctx, &Point::new(i64::MIN, 0))?.x, Num::from(1_i128 << 63));
    let b = Box2::new(ctx, Point::new(1, 2), Point::new(3, 5))?;
    let rotated = b.transformed(ctx, &Transform::new(Orient::R90, 0, 0))?;
    assert_eq!(rotated.lower_left(), &Point::new(-5, 1));
    assert_eq!(rotated.upper_right(), &Point::new(-2, 3));
    laylark_testkit::record_equal!("primitives/orient", bytes.as_bytes())?;
    Ok(())
}

#[test]
fn paths_keep_raw_points_and_text_counts_utf8_bytes() -> Test {
    // Spec 6.2.4, 6.2.6, 6.5.1. Classification and stroking are separate from construction.
    let ctx = &mut GeomContext::default();
    let pts = [Point::new(0, 0), Point::new(0, 0)];
    let path = Path::new(ctx, &pts, 1.into(), PathEnd::Custom, (-2).into(), 3.into())?;
    let moved = path.transformed(ctx, &Transform::new(Orient::MY, 2, -1))?;
    assert_eq!(moved.fields(), path.fields());
    assert_eq!(moved.points(), &[Point::new(2, -1), Point::new(2, -1)]);
    for (width, end, bgn) in [(-1, PathEnd::Flush, 0), (1, PathEnd::HalfWidth, 1)] {
        assert_eq!(
            Path::new(ctx, &pts, width.into(), end, bgn.into(), 0.into())
                .unwrap_err()
                .diagnostic()
                .unwrap()
                .code
                .as_str(),
            "E6-3"
        );
    }
    assert_eq!(PathEnd::try_from(3).unwrap_err().diagnostic().unwrap().code.as_str(), "E6-3");
    assert_eq!(PathEnd::from_record(3).unwrap_err().diagnostic().unwrap().code.as_str(), "E6-6");
    let label = Text::new(ctx, Point::new(1, 2), "INP")?;
    let moved = label.transformed(ctx, &Transform::new(Orient::R90, 1, 0))?;
    assert_eq!(moved.text(), "INP");
    assert_eq!(moved.position(), &Point::new(-1, 1));
    assert!(moved.bbox(ctx)?.is_degenerate());
    let long = "é".repeat(32765);
    Text::new(ctx, Point::new(0, 0), &long)?;
    let err = Text::new(ctx, Point::new(0, 0), &(long + "x")).unwrap_err();
    assert!(err.diagnostic().unwrap().message.contains("65531"));
    assert_eq!(
        Text::new(ctx, Point::new(0, 0), "x\0").unwrap_err().diagnostic().unwrap().code.as_str(),
        "E6-6"
    );
    for (tag, expected_bits) in [
        ("tl", 0x0000_u16),
        ("tc", 0x0001),
        ("tr", 0x0002),
        ("ml", 0x0004),
        ("mc", 0x0005),
        ("mr", 0x0006),
        ("bl", 0x0008),
        ("bc", 0x0009),
        ("br", 0x000a),
    ] {
        let align = laylark_geom::TextAlign::parse_align(tag)?;
        assert_eq!(align.as_str(), tag);
        assert_eq!(align.presentation_bits(), expected_bits);
        assert_eq!(laylark_geom::TextAlign::from_presentation(expected_bits), Some(align));
    }
    assert_eq!(
        laylark_geom::TextAlign::parse_align("center")
            .unwrap_err()
            .diagnostic()
            .unwrap()
            .code
            .as_str(),
        "E6-3"
    );
    let styled = Text::with_options(
        ctx,
        Point::new(2, 1),
        "VDD",
        Some(Num::ratio(1, 4).unwrap()),
        Some((-90).into()),
        Some(laylark_geom::TextAlign::MiddleCenter),
        false,
    )?;
    assert!(!styled.is_plain());
    assert_eq!(styled.angle(), Some(&Num::from(270)));
    let t_r90 = Transform::new(Orient::R90, 10, 0);
    let rot = styled.transformed(ctx, &t_r90)?;
    assert_eq!(rot.position(), &Point::new(9, 2));
    assert_eq!(rot.angle(), None);
    assert!(!rot.reflect());
    let inv = t_r90.inverse(ctx)?;
    assert_eq!(rot.transformed(ctx, &inv)?, styled);
    let mir = styled.transformed(ctx, &Transform::new(Orient::MX, 0, -5))?;
    assert_eq!(mir.position(), &Point::new(2, -6));
    assert_eq!(mir.angle(), Some(&Num::from(90)));
    assert!(mir.reflect());
    assert_eq!(
        Text::with_options(ctx, Point::new(0, 0), "A", Some(Num::ZERO), None, None, false)
            .unwrap_err()
            .diagnostic()
            .unwrap()
            .code
            .as_str(),
        "E6-3"
    );
    assert_eq!(
        Text::with_options(
            ctx,
            Point::new(0, 0),
            "A",
            Some(Num::ratio(1, 3).unwrap()),
            None,
            None,
            false,
        )
        .unwrap_err()
        .diagnostic()
        .unwrap()
        .code
        .as_str(),
        "E6-6"
    );
    Ok(())
}
