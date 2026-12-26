use laylark_geom::{
    GeomContext, Orient, PathEnd, PathFields, Point, Properties, RecordFields, RecordShape,
    RecordString, TextFields, Transform, XyKind,
};
use laylark_num::Num;

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn record_xy_limits_closure_and_native_path_fields() -> Test {
    // Spec 6.2.7: explicitly closed raw XY is stored verbatim, including repeats.
    let ctx = &mut GeomContext::default();
    let p = Point::new(1, 1);
    for (kind, min, max) in [
        (XyKind::Boundary, 4, 8191),
        (XyKind::Node, 1, 50),
        (XyKind::Path(PathFields::default()), 2, 8191),
    ] {
        for n in [min - 1, min, max, max + 1] {
            let pts = vec![p.clone(); n];
            let r = RecordShape::from_xy(ctx, kind.clone(), &pts, RecordFields::default());
            if (min..=max).contains(&n) {
                assert_eq!(r?.points(), pts);
            } else {
                assert_eq!(r.unwrap_err().diagnostic().unwrap().code.as_str(), "E6-6");
            }
        }
    }
    let pts = [(0, 0), (0, 1), (2, 1), (2, 0), (0, 0)].map(|(x, y)| Point::new(x, y));
    let make = |ctx: &mut GeomContext, kind, pts: &[Point]| {
        RecordShape::from_xy(ctx, kind, pts, RecordFields::default())
    };
    assert_eq!(make(ctx, XyKind::Box, &pts)?.points(), pts);
    let mut invalid = pts.clone();
    invalid.swap(1, 2);
    assert!(make(ctx, XyKind::Box, &invalid).is_err());
    assert!(make(ctx, XyKind::Boundary, &pts[..4]).is_err());
    let fields = PathFields {
        width: Some((-2).into()),
        pathtype: Some(PathEnd::Custom),
        bgnext: Some(0.into()),
        endext: None,
    };
    let path = make(ctx, XyKind::Path(fields.clone()), &pts[..2])?;
    let moved = path.transformed(ctx, &Transform::new(Orient::MX, 0, 0))?;
    assert_eq!(moved.xy_kind(), Some(&XyKind::Path(fields.clone())));
    assert!(make(ctx, XyKind::Path(PathFields { pathtype: None, ..fields }), &pts[..2]).is_err());
    Ok(())
}

#[test]
fn record_string_and_property_identity() -> Test {
    // Spec 6.2.7, 10.4.3: preserve string/bytes, logical trailing zeros, property presence/order.
    let ctx = &mut GeomContext::default();
    let utf8 = RecordString::utf8(ctx, "A")?;
    assert_ne!(utf8, RecordString::bytes(ctx, b"A")?);
    let raw = RecordString::bytes(ctx, &[65, 0, 0])?;
    assert_eq!(raw.as_bytes(), &[65, 0, 0]);
    assert_eq!(raw.as_text(), None);
    assert!(RecordString::bytes(ctx, &[65, 0]).is_err());
    assert!(RecordString::bytes(ctx, &vec![65; 65531]).is_err());
    assert!(RecordString::utf8(ctx, "x\0").is_err());
    let pairs = [(65535, raw), (0, utf8.clone())];
    let props = Properties::new(ctx, &pairs)?;
    assert_eq!(props.as_slice(), &pairs);
    assert!(Properties::new(ctx, &[(1, utf8.clone()), (1, utf8)]).is_err());
    let fields = RecordFields::new(Some(3), Some(-9), Some(props))?;
    let shape = RecordShape::from_xy(ctx, XyKind::Node, &[Point::new(0, 1)], fields.clone())?;
    assert_eq!(shape.transformed(ctx, &Transform::new(Orient::MY, 1, 1))?.fields(), &fields);
    assert!(RecordFields::new(Some(4), None, None).is_err());
    assert_ne!(
        RecordFields::default(),
        RecordFields::new(None, None, Some(Properties::new(ctx, &[])?))?
    );
    Ok(())
}

fn label(ctx: &mut GeomContext, fields: TextFields) -> laylark_geom::GeomResult<RecordShape> {
    let text = RecordString::utf8(ctx, "x")?;
    RecordShape::from_text(ctx, Point::new(1, 2), text, fields, RecordFields::default())
}

#[test]
fn text_orientation_and_exact_real8_limits() -> Test {
    // Spec 6.4.3, 10.2.5: identity preserves omitted/negative angles. Other orientations compose.
    let ctx = &mut GeomContext::default();
    let fields =
        TextFields { angle: Some((-45).into()), mag: Some(2.into()), ..Default::default() };
    let shape = label(ctx, fields.clone())?;
    let move_only = shape.transformed(ctx, &Transform::new(Orient::R0, 4, 5))?;
    assert_eq!(move_only.text().unwrap().1, &fields);
    let mirrored = shape.transformed(ctx, &Transform::new(Orient::MY, 0, 0))?;
    assert_eq!(mirrored.text().unwrap().1.angle, Some(225.into()));
    assert!(mirrored.text().unwrap().1.reflect);
    let absolute = label(ctx, TextFields { abs_angle: true, ..fields.clone() })?;
    assert_eq!(
        absolute.transformed(ctx, &Transform::new(Orient::MX, 0, 0))?.text().unwrap().1.angle,
        fields.angle
    );
    let missing = label(ctx, TextFields::default())?;
    assert_eq!(
        missing.transformed(ctx, &Transform::new(Orient::R0, 2, 3))?.text().unwrap().1.angle,
        None
    );
    assert_eq!(
        missing.transformed(ctx, &Transform::new(Orient::MX, 0, 0))?.text().unwrap().1.angle,
        Some(0.into())
    );

    let power = |exp: i32| Num::from(2).pow(&exp.into(), 400).unwrap();
    for (value, valid) in [
        (power(-260), true),
        (power(-261), false),
        (power(252), false),
        (&power(252) - &power(196), true),
        (&power(-260) + &power(-312), true),
        (Num::ratio(1, 3)?, false),
        (Num::ZERO, true),
    ] {
        assert_eq!(
            label(ctx, TextFields { angle: Some(value), ..Default::default() }).is_ok(),
            valid
        );
    }
    let tiny = label(ctx, TextFields { angle: Some(power(-100)), ..Default::default() })?;
    assert_eq!(
        tiny.transformed(ctx, &Transform::new(Orient::R90, 0, 0))
            .unwrap_err()
            .diagnostic()
            .unwrap()
            .code
            .as_str(),
        "E6-6"
    );
    assert!(label(ctx, TextFields { presentation: Some(64), ..Default::default() }).is_err());
    assert!(label(ctx, TextFields { mag: Some(Num::ZERO), ..Default::default() }).is_err());
    Ok(())
}
