use laylark_geom::{
    Box2, GeomContext, GeomLimits, GeometryRef as G, Orient, Path, PathEnd, PathFields, Point,
    Polygon, Properties, RecordFields, RecordShape, RecordString, Region, Text, TextFields,
    Transform, XyKind,
};
use laylark_num::Num;
type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn all_wire_examples_from_public_constructors() -> Test {
    let ctx = &mut GeomContext::default();
    let xy = [(0, 0), (1, 0), (0, 1), (0, 0)].map(|(x, y)| Point::new(x, y));
    let rect =
        |ctx: &mut GeomContext, a, b, c, d| Box2::new(ctx, Point::new(a, b), Point::new(c, d));
    let b = rect(ctx, 0, 0, 1, 1)?;
    let shell = rect(ctx, 0, 0, 4, 3)?;
    let void = rect(ctx, 1, 1, 2, 2)?;
    let shell = Region::from_box(ctx, shell)?;
    let hole = Region::from_box(ctx, void)?;
    let holed = shell.difference(ctx, &hole)?;
    let num = Num::ratio(1, 3)?;
    let pos = Point::new(9_007_199_254_740_993i64, Num::ratio(-3, 2)?);
    let mut double_closed = xy.to_vec();
    double_closed.push(xy[0].clone());
    let polygon = Polygon::new(ctx, &double_closed)?;
    let path = Path::new(
        ctx,
        &[xy[0].clone(), xy[2].clone()],
        Num::ratio(1, 2)?,
        PathEnd::Flush,
        0.into(),
        0.into(),
    )?;
    let text = Text::new(ctx, xy[0].clone(), "INP")?;
    let xy_rec =
        |ctx: &mut GeomContext, k, pts: &[Point], common| RecordShape::from_xy(ctx, k, pts, common);
    let boundary = xy_rec(ctx, XyKind::Boundary, &xy, RecordFields::default())?;
    let square = [(0, 0), (1, 0), (1, 1), (0, 1), (0, 0)].map(|(x, y)| Point::new(x, y));
    let box_rec = xy_rec(ctx, XyKind::Box, &square, RecordFields::default())?;
    let empty_props = Properties::new(ctx, &[])?;
    let node =
        xy_rec(ctx, XyKind::Node, &xy[..1], RecordFields::new(Some(0), None, Some(empty_props))?)?;
    let fields = PathFields {
        pathtype: Some(PathEnd::Custom),
        bgnext: Some(0.into()),
        ..Default::default()
    };
    let path_rec = xy_rec(ctx, XyKind::Path(fields), &xy[..2], RecordFields::default())?;
    let raw = RecordString::bytes(ctx, b"A\0\0")?;
    let a = RecordString::utf8(ctx, "A")?;
    let bytes_a = RecordString::bytes(ctx, b"A")?;
    assert_ne!(a, bytes_a);
    let props = Properties::new(ctx, &[(2, a), (1, bytes_a)])?;
    let text_rec = RecordShape::from_text(
        ctx,
        xy[0].clone(),
        raw,
        TextFields::default(),
        RecordFields::new(None, None, Some(props))?,
    )?;
    let transform = Transform::new(Orient::MXR90, 2, -1);
    let empty = Region::default();
    let inputs = [
        G::Number(&num),
        G::Point(&pos),
        G::Points(&xy),
        G::Region(&empty),
        G::Region(&holed),
        G::Polygon(&polygon),
        G::Box(&b),
        G::Path(&path),
        G::Text(&text),
        G::Record(&boundary),
        G::Record(&box_rec),
        G::Record(&node),
        G::Record(&path_rec),
        G::Record(&text_rec),
        G::Transform(&transform),
    ];
    let expected = laylark_testkit::read_text("impl/crates/laylark-geom/tests/data/i04-v0.jsonl");
    let mut lines = expected.lines();
    let mut actual = String::new();
    for input in inputs {
        let json = input.to_json(ctx)?;
        assert_eq!(lines.next(), Some(json.as_str()));
        actual.push_str(&json);
        actual.push('\n');
    }
    assert_eq!(lines.next(), None);
    laylark_testkit::record_equal!("wire/envelopes", actual.as_bytes())?;
    Ok(())
}

#[test]
fn byte_choice_escapes_and_resource_limits() -> Test {
    let ctx = &mut GeomContext::default();
    let p = Point::new(0, 0);
    for (input, want) in [
        (&b""[..], r#"{"utf8":""}"#),
        (&b"\xff\x80"[..], r#"{"bytes_hex":"ff80"}"#),
        (
            "雪\"\\\u{8}\t\n\u{c}\r\u{1}\u{1f}".as_bytes(),
            r#"{"utf8":"雪\"\\\b\t\n\f\r\u0001\u001f"}"#,
        ),
    ] {
        let raw = RecordString::bytes(ctx, input)?;
        let record = RecordShape::from_text(
            ctx,
            p.clone(),
            raw,
            TextFields {
                reflect: true,
                abs_angle: true,
                width: Some((-5).into()),
                ..Default::default()
            },
            RecordFields::new(Some(1), Some(-8), None)?,
        )?;
        let wire = G::Record(&record).to_json(ctx)?;
        assert!(wire.contains(want));
        assert!(wire.contains(r#""width":{"num":"-5","den":"1","text":"-5"},"reflect":true"#));
    }
    let exact = Num::from(1_i64 << 48);
    for (limits, code) in [
        (GeomLimits { work: 1, ..Default::default() }, "limit:geometry-work"),
        (GeomLimits { number_bits: 4, ..Default::default() }, "limit:number-size"),
        (GeomLimits { scratch_bytes: 4, ..Default::default() }, "limit:geometry-scratch"),
    ] {
        let mut ctx = GeomContext::new(limits);
        assert_eq!(
            G::Number(&exact).to_json(&mut ctx).unwrap_err().diagnostic().unwrap().code.as_str(),
            code
        );
        ctx.with_scratch(4, |_| Ok(()))?;
    }
    Ok(())
}
