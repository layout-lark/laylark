use super::*;

fn object<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn int(n: u64) -> Value {
    Value::Integer(n.to_string())
}
#[test]
fn deep_occurrences_and_drop() {
    let mut c = GeomContext::new(Limits::default().geometry);
    let master = Master {
        outlines: vec![],
        name: vec![],
        refs: vec![],
        opaque: vec![],
        areas: vec![],
        unknown: vec![],
    };
    let row = object([("gen_id", "gen:0".into()), ("bounds", Value::Null)]);
    let p = object([("place_seq", int(1))]);
    let r = Reference {
        target: vec![],
        points: vec![Point::new(1, 0)],
        array: None,
        flags: 0,
        mag: 1.into(),
        angle: 0.into(),
    };
    let mut cells = Vec::new();
    for i in 0..4096 {
        let mut children = Vec::new();
        if i > 0 {
            children.push(Child { target: i - 1, record: &r, placement: &p })
        }
        cells.push(Cell {
            row: &row,
            master: &master,
            children,
            special: vec![],
            unknown: vec![],
            decls: vec![],
            sites: vec![],
            opaque_sites: vec![],
            env: vec![],
            overall: Bounds::Empty,
        })
    }
    let scene =
        walk::flatten(&mut c, &cells, (4095, "root:0"), &1.into(), 4096, &mut false, None).unwrap();
    assert_eq!(scene.occurrences.len(), 4096);
    assert_eq!(scene.occurrences[4095].parent, Some(4094));
    assert!(matches!(
        walk::flatten(&mut c, &cells, (4095, "root:0"), &1.into(), 4095, &mut false, None),
        Err(Error::Limit(_))
    ));
}
#[test]
fn precedence_of_element_common_and_implied_maps() {
    let element = object([
        ("index", Value::Array(vec![int(1), int(0)])),
        ("netmap", object([("a", "element".into())])),
    ]);
    let p = object([(
        "correspondence",
        object([
            ("inst", object([("dialect", "spice".into())])),
            ("netmap", object([("a", "common".into())])),
            ("element_netmaps", Value::Array(vec![element])),
            ("implied_netmap", object([("A", "implied".into()), ("B", "folded".into())])),
        ]),
    )]);
    for (x, name, want) in [
        (1, "a", Some("element")),
        (0, "a", Some("common")),
        (1, "b", Some("folded")),
        (0, "z", None),
    ] {
        assert_eq!(
            walk::lookup(&mut GeomContext::new(Limits::default().geometry), &p, Some((x, 0)), name)
                .unwrap(),
            want
        )
    }
}
#[test]
fn rotation_and_rational_pitch() {
    let mut c = GeomContext::new(Limits::default().geometry);
    let mut r = Reference {
        target: vec![],
        points: vec![Point::new(0, 0), Point::new(5, 0), Point::new(0, 3)],
        array: Some((2, 1)),
        flags: 0x8000,
        mag: 2.into(),
        angle: 90.into(),
    };
    let xf = Effect::identity().child(&mut c, &r, 1, 0).unwrap();
    assert_eq!(xf.point(&Point::new(2, 1)).unwrap(), Point::new(Num::ratio(9, 2).unwrap(), 4));
    r.angle = 30.into();
    let xf = Effect::identity().child(&mut c, &r, 0, 0).unwrap();
    assert!(!xf.exact());
    let line = xf.rounded(&mut c, &Point::new(1, 0), &1.into(), &mut false).unwrap();
    assert_eq!(line.lower_left(), &Point::new(1, 1));
    assert_eq!(line.upper_right(), &Point::new(2, 1));
}

#[test]
fn implied_spice_names_fold_unicode_only_after_explicit_maps() {
    let mut c = GeomContext::new(Limits::default().geometry);
    for dialect in ["spice", "cdl", "spectre"] {
        let p = object([(
            "correspondence",
            object([
                ("inst", object([("dialect", dialect.into())])),
                ("netmap", object([("\u{e4}", "exact".into())])),
                ("implied_netmap", object([("\u{e4}", "a".into())])),
            ]),
        )]);
        assert_eq!(walk::lookup(&mut c, &p, None, "\u{e4}").unwrap(), Some("exact"));
        assert_eq!(
            walk::lookup(&mut c, &p, None, "\u{c4}").unwrap(),
            (dialect == "spice").then_some("a")
        );
    }
}
#[test]
fn byte_segments_do_not_alias_text() {
    let name = |b: &[u8]| {
        let mut s = String::new();
        walk::segment_name(&mut GeomContext::new(Limits::default().geometry), &mut s, b).unwrap();
        s
    };
    assert_eq!(name(b"\xe9"), r"\xE9");
    assert_eq!(name(b"\xc3\xa9"), "\u{e9}");
    assert_ne!(name(b"\xe9"), name(br"\xE9"));
}
#[test]
fn expanded_generation_bytes_are_metered() {
    let master = Master {
        name: vec![],
        refs: vec![],
        opaque: vec![],
        outlines: vec![],
        areas: vec![],
        unknown: vec![],
    };
    let row = object([("gen_id", Value::String("X".repeat(65536))), ("bounds", Value::Null)]);
    let p = object([("place_seq", int(1))]);
    let r = Reference {
        target: vec![],
        points: vec![Point::new(0, 0), Point::new(256, 0), Point::new(0, 1)],
        array: Some((256, 1)),
        flags: 0,
        mag: 1.into(),
        angle: 0.into(),
    };
    let cell = |children| Cell {
        row: &row,
        master: &master,
        children,
        special: vec![],
        unknown: vec![],
        decls: vec![],
        sites: vec![],
        opaque_sites: vec![],
        env: vec![],
        overall: Bounds::Empty,
    };
    let cells = [cell(vec![Child { target: 1, record: &r, placement: &p }]), cell(vec![])];
    let mut c = GeomContext::new(GeomLimits { work: 1 << 20, ..Default::default() });
    assert!(matches!(
        walk::flatten(&mut c, &cells, (0, "root:0"), &1.into(), 257, &mut false, None),
        Err(Error::Limit(_))
    ));
}
#[test]
fn refinement_distinguishes_violations_from_rounding_uncertainty() {
    let mut c = GeomContext::new(Limits::default().geometry);
    let one = Box2::new(&mut c, Point::new(0, 0), Point::new(1, 1)).unwrap();
    let dbu = Num::ratio(1, 1000).unwrap();
    let claim =
        Box2::new(&mut c, Point::new(dbu.neg(), 0), Point::new(1, Num::from(1).add(&dbu))).unwrap();
    let mut r = Reference {
        target: vec![],
        points: vec![Point::new(0, 0)],
        array: None,
        flags: 0,
        mag: 1.into(),
        angle: Num::from(2).pow(&(-70).into(), 256).unwrap(),
    };
    let xf = Effect::identity().child(&mut c, &r, 0, 0).unwrap();
    assert!(xf.covered(&mut c, &one, &dbu, &claim).unwrap());
    assert!(matches!(xf.covered(&mut c, &one, &dbu, &one), Err(Invalid(_))));
    // The last array element translates by (1, 0) inside the rotated parent.
    let array = Reference {
        points: vec![Point::new(0, -1), Point::new(2, -1), Point::new(0, 1)],
        array: Some((2, 2)),
        angle: 0.into(),
        flags: 0,
        mag: 1.into(),
        target: vec![],
    };
    let child = xf.child(&mut c, &array, 1, 1).unwrap();
    let mut uncertain = false;
    let pin = child.rounded(&mut c, &Point::new(-2, 0), &dbu, &mut uncertain).unwrap();
    assert!(!uncertain);
    assert_eq!(pin.lower_left(), &Point::new(-1, dbu.neg()));
    r.angle = Num::from_literal("1e-120", 512).unwrap();
    let tiny = Effect::identity().child(&mut c, &r, 0, 0).unwrap();
    assert!(!tiny.covered(&mut c, &one, &dbu, &one).unwrap());
}

#[test]
fn absolute_linear_part_controls_descendant_origins() {
    let mut c = GeomContext::new(Limits::default().geometry);
    let reference = |x, angle: i32, mag: i32, flags| Reference {
        points: vec![Point::new(x, 0)],
        flags,
        angle: angle.into(),
        mag: mag.into(),
        array: None,
        target: vec![],
    };
    let outer = Effect::identity().child(&mut c, &reference(0, 90, 2, 0), 0, 0).unwrap();
    for (flags, expected) in [(0, (0, 6)), (2, (6, 0)), (4, (0, 3)), (6, (3, 0))] {
        let mid = outer.child(&mut c, &reference(0, 0, 1, flags), 0, 0).unwrap();
        let inner = mid.child(&mut c, &reference(3, 0, 1, 0), 0, 0).unwrap();
        assert_eq!(inner.point(&Point::new(0, 0)).unwrap(), Point::new(expected.0, expected.1))
    }
}

#[test]
fn literal_net_cannot_impersonate_qualified_name() {
    let mut c = GeomContext::new(Limits::default().geometry);
    for bytes in [&b"leaf"[..], &b"\xe9"[..]] {
        let mut scoped = String::new();
        walk::segment_name(&mut c, &mut scoped, bytes).unwrap();
        scoped.push_str("#0/n");
        let mut top = String::new();
        walk::literal(&mut c, &mut top, &scoped).unwrap();
        assert_ne!(scoped, top)
    }
}
