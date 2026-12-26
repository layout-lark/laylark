use laylark_check::*;
use laylark_diag::{RootId, VPath};
use laylark_evidence::Value as V;
use laylark_geom::{Box2, Facing, GeomContext, GeomLimits, Point, Region};
use laylark_testkit::record_equal;
fn obj<const N: usize>(props: [(&str, V); N]) -> V {
    V::Object(props.into_iter().map(|(s, v)| (s.into(), v)).collect())
}
fn list(v: Vec<V>) -> V {
    V::Array(v)
}
fn layer(n: i32) -> V {
    list(vec![V::Integer(n.to_string()), V::Integer("0".into())])
}
fn table(cond: Vec<V>, via: Vec<V>, derived: Vec<V>) -> V {
    obj([
        ("conductors", list(cond)),
        ("derive", list(derived)),
        ("connect", list(via)),
        ("stop", list(vec![])),
        ("pin_map", list(vec![])),
    ])
}
fn rule(to: i32) -> V {
    obj([
        ("via", layer(3)),
        ("joins", list(vec![layer(1)])),
        ("to", layer(to)),
        ("stop", V::Null),
        ("within", V::Null),
    ])
}
fn ctx() -> GeomContext {
    GeomContext::new(Limits::default().geometry)
}
fn rect(c: &mut GeomContext, x: i32, y: i32, u: i32, v: i32) -> Box2 {
    Box2::new(c, Point::new(x, y), Point::new(u, v)).unwrap()
}
fn area(c: &mut GeomContext, n: i32, x: i32, u: i32, source: Option<u64>) -> Area {
    let b = rect(c, x, 0, u, 2);
    Area { layer: Layer::new(n, 0), geometry: Region::from_box(c, b).unwrap(), source }
}
fn decl(n: i32, name: &str, site: Site) -> Declaration {
    Declaration {
        layer: Layer::new(n, 0),
        kind: DeclarationKind::Pin,
        site,
        name: name.into(),
        sequence: 0,
        occurrence: 0,
    }
}
#[test]
fn diagnostics_and_missing_chip_bounds() {
    let mut c = ctx();
    for (v, code) in [
        (table(vec![layer(1), layer(1)], vec![], vec![]), "E15-1"),
        (table(vec![layer(1)], vec![rule(2)], vec![]), "E15-2"),
    ] {
        assert!(
            matches!(Rules::decode(&mut c,&v),Err(Error::Diagnostic(d)) if d.code.as_str()==code)
        )
    }
    let chip =
        obj([("name", "T".into()), ("expr", obj([("op", "chip".into()), ("args", list(vec![]))]))]);
    let v = table(vec![layer(1), obj([("derived", "T".into())])], vec![], vec![chip]);
    let rules = Rules::decode(&mut c, &v).unwrap();
    let mut s = Scene::new(Bounds::Unknown);
    s.areas.push(area(&mut c, 1, 0, 2, None));
    let n = extract_scene(&mut c, &rules, &s).unwrap();
    assert_eq!(n.known.skipped_conductors, [1]);
    assert_eq!(n.known.components.len(), 1);
    assert!(n.unresolved());
    s.bounds = Bounds::Empty;
    assert!(!extract_scene(&mut c, &rules, &s).unwrap().unresolved());
    assert!(extract_scene(&mut c, &Rules::default(), &s).unwrap().missing_rules)
}
#[test]
fn strict_area_closed_degenerate_envelopes_and_conflict() {
    let mut c = ctx();
    let r = Rules::decode(&mut c, &table(vec![layer(1)], vec![], vec![])).unwrap();
    let mut s = Scene::new(Bounds::Empty);
    s.areas.push(area(&mut c, 1, 0, 2, None));
    let adjacent = area(&mut c, 1, 2, 4, None);
    s.declarations.push(decl(1, "edge", Site::Area(adjacent.geometry)));
    for name in ["Z", "A", "Z"] {
        s.declarations.push(decl(1, name, Site::Point(Point::new(2, 0))))
    }
    for (x, y) in [(2, 2), (2, 4), (4, 4)] {
        let b = rect(&mut c, 2, 2, x, y);
        s.declarations.push(decl(1, "maybe", Site::PossiblePoint(b)))
    }
    let n = extract_scene(&mut c, &r, &s).unwrap();
    assert_eq!(n.known.components[0].labels, ["A", "Z"]);
    assert_eq!(n.optimistic.components[0].labels, ["A", "Z", "maybe"]);
    assert!(n.known.attachments[0].components.is_empty());
    assert!(n.optimistic.attachments[4..].iter().all(|a| a.components == [0] && !a.certain));
    assert!(n.unresolved());
}
#[test]
fn viewer_uses_whole_island_and_bounded_queries() {
    let mut c = ctx();
    let r = Rules::decode(&mut c, &table(vec![layer(1), layer(2)], vec![rule(2)], vec![])).unwrap();
    let mut s = Scene::new(Bounds::Empty);
    s.areas.extend([
        area(&mut c, 1, 0, 3, None),
        area(&mut c, 1, 7, 10, None),
        area(&mut c, 3, 1, 9, None),
    ]);
    assert_eq!(extract_scene(&mut c, &r, &s).unwrap().known.components.len(), 2);
    s.areas.push(area(&mut c, 2, 4, 6, None));
    let n = extract_scene(&mut c, &r, &s).unwrap();
    let window = rect(&mut c, 0, 0, 0, 0);
    let mut q = Search::new(&mut c, &n, false).unwrap();
    let hit = q.query(&mut c, 0, &window, 1).unwrap();
    assert_eq!(hit.status, Status::Complete);
    assert_eq!(hit.components, [0]);
    assert_eq!(n.known.components[0].blocks.len(), 3);
    assert_eq!(n.known.joins[0].blocks, [0, 1, 2]);
    assert!(matches!(q.query(&mut c, 0, &window, 0), Err(Error::Limit(_))));
    let mut limited = GeomContext::new(GeomLimits { work: 0, ..Default::default() });
    assert!(matches!(q.query(&mut limited, 0, &window, 1), Err(Error::Limit(_))));
    assert!(matches!(extract_scene(&mut limited, &r, &s), Err(Error::Limit(_))));
    record_equal!("viewer.txt", format!("{hit:?} {:?}", n.known.joins[0].blocks).as_bytes())
        .unwrap();
}
#[test]
fn unknowns_are_conservative_and_layer_local() {
    let mut c = ctx();
    let r = Rules::decode(&mut c, &table(vec![layer(1)], vec![], vec![])).unwrap();
    let mut s = Scene::new(Bounds::Unknown);
    s.unknown.push(Unknown { layer: Layer::new(9, 0), source: 0 });
    assert!(!extract_scene(&mut c, &r, &s).unwrap().unresolved());
    s.areas.push(area(&mut c, 1, 5, 8, Some(2)));
    let window = rect(&mut c, 6, 0, 6, 1);
    for unbounded in [false, true] {
        if unbounded {
            s.unknown.push(Unknown { layer: Layer::new(1, 0), source: 1 })
        }
        let n = extract_scene(&mut c, &r, &s).unwrap();
        assert!(n.unresolved());
        let mut q = Search::new(&mut c, &n, false).unwrap();
        assert_eq!(q.query(&mut c, 0, &window, 1).unwrap().status, Status::Unresolved);
    }
}
#[test]
fn directed_witness_strict_threshold_and_visibility() {
    let mut c = ctx();
    let solid = area(&mut c, 1, 0, 4, None).geometry;
    let (p, q, r, s) = (Point::new(0, 0), Point::new(4, 0), Point::new(4, 2), Point::new(0, 2));
    let (a, b) = ((&p, &q), (&r, &s));
    assert!(visible_connector(&mut c, &solid, a, b, Facing::Inner, &2.into()).unwrap().is_none());
    let (x, y) =
        visible_connector(&mut c, &solid, a, b, Facing::Inner, &3.into()).unwrap().unwrap();
    assert_eq!((&x.y, &y.y), (&0.into(), &2.into()));
    assert_eq!(
        visible_connector(&mut c, &solid, b, a, Facing::Inner, &3.into()).unwrap(),
        Some((y, x))
    );
    assert!(
        visible_connector(&mut c, &Region::default(), a, b, Facing::Inner, &3.into())
            .unwrap()
            .is_none()
    );
    let (a, b) = ((&q, &p), (&s, &r));
    assert!(
        visible_connector(&mut c, &Region::default(), a, b, Facing::Outer, &3.into())
            .unwrap()
            .is_some()
    );
    let obstruct = rect(&mut c, -1, 0, 5, 2);
    let blocked = Region::from_box(&mut c, obstruct).unwrap();
    assert!(visible_connector(&mut c, &blocked, a, b, Facing::Outer, &3.into()).unwrap().is_none());
}
#[test]
fn independent_netlist_bindings() {
    let path = VPath::new(RootId(0), "top.spi").unwrap();
    let nl = laylark_netlist::parse(
        path,
        b".global p vss\n.subckt u p q\nM1 p q vss 0 n m=3\n.ends\n.subckt t x y\nX1 y x u\n.ends",
        laylark_netlist::Dialect::Spice,
    )
    .unwrap();
    let child = nl.subckt("t").unwrap().member("x1", None).unwrap();
    assert_eq!(port_bindings(&child).unwrap().collect::<Vec<_>>(), [("p", "y"), ("q", "x")]);
    let def = child.definition().unwrap();
    assert!(!def.is_global(&nl, "p"));
    assert!(def.is_global(&nl, "vss"));
    let mos = child.member("m1", None).unwrap();
    assert_eq!(mos.count().unwrap(), 3.into());
    assert_eq!(mos.terminals().unwrap().each_ref().map(String::as_str), ["p", "q", "vss", "0"]);
}

#[test]
fn shared_union_diamonds_have_linear_geometry_work() {
    let union = |a, b| obj([("op", "or".into()), ("args", list(vec![a, b]))]);
    let named = |i| obj([("derived", V::String(format!("D{i}")))]);
    let measure = |depth: u64| {
        let mut defs = Vec::new();
        for i in 0..=depth {
            let expr = if i == 0 {
                union(layer(1), layer(2))
            } else {
                union(union(named(i - 1), layer(1)), union(named(i - 1), layer(2)))
            };
            defs.push(obj([("name", V::String(format!("D{i}"))), ("expr", expr)]));
        }
        let mut c = ctx();
        let rules = Rules::decode(&mut c, &table(vec![named(depth)], vec![], defs)).unwrap();
        let mut s = Scene::new(Bounds::Empty);
        s.areas.extend([area(&mut c, 1, 0, 1, None), area(&mut c, 2, 2, 3, None)]);
        let start = c.usage().work;
        let n = extract_scene(&mut c, &rules, &s).unwrap();
        assert_eq!(n.known.components.len(), 2);
        assert!(!n.unresolved());
        c.usage().work - start
    };
    let samples = [12, 24, 48].map(measure);
    assert!(samples.windows(2).all(|w| w[1] <= 2 * w[0]), "{samples:?}");
    record_equal!("union-work.txt", format!("{samples:?}").as_bytes()).unwrap();
}

#[test]
fn skipped_rules_affect_only_their_operands_and_connected_components() {
    let chip =
        obj([("name", "D".into()), ("expr", obj([("op", "chip".into()), ("args", list(vec![]))]))]);
    let d = obj([("derived", "D".into())]);
    let mut c = ctx();
    let mut s = Scene::new(Bounds::Unknown);
    s.areas.extend([
        area(&mut c, 1, 0, 2, None),
        area(&mut c, 1, 3, 5, None),
        area(&mut c, 2, 0, 2, None),
        area(&mut c, 2, 7, 9, None),
        area(&mut c, 3, 1, 2, None),
        area(&mut c, 4, 1, 4, None),
    ]);
    for (n, x) in [(1, 1), (2, 1), (2, 8)] {
        s.declarations.push(decl(n, "p", Site::Point(Point::new(x, 1))));
    }
    for skip in [false, true] {
        let mut vias = vec![rule(2)];
        if skip {
            // D is a missing join operand. The via overlaps both targets
            // on layer 1 and must not bridge them.
            vias.push(obj([("via", layer(4)), ("joins", list(vec![d.clone()])), ("to", layer(1))]));
        }
        let t = table(vec![layer(1), layer(2), d.clone()], vias, vec![chip.clone()]);
        let rules = Rules::decode(&mut c, &t).unwrap();
        let net = extract_scene(&mut c, &rules, &s).unwrap();
        for g in [&net.known, &net.optimistic] {
            assert_eq!(g.components.len(), 3);
            assert_eq!(g.skipped_conductors, [2]);
            assert_eq!(g.skipped_rules, if skip { vec![1] } else { vec![] });
            assert_eq!(
                g.attachments.iter().map(|a| a.certain).collect::<Vec<_>>(),
                [!skip, !skip, true]
            );
        }
        for upper in [true, false] {
            let mut q = Search::new(&mut c, &net, upper).unwrap();
            for (cond, x, bad) in [(0, 1, skip), (1, 1, skip), (1, 8, false), (2, 8, true)] {
                let window = rect(&mut c, x, 1, x, 1);
                let status = q.query(&mut c, cond, &window, 10).unwrap().status;
                assert_eq!(status == Status::Unresolved, bad)
            }
        }
    }
}

#[test]
fn highlight_budget_includes_sort_before_publication() {
    let mut c = ctx();
    let mut s = Scene::new(Bounds::Empty);
    s.areas.extend([area(&mut c, 1, 0, 1, None), area(&mut c, 1, 2, 3, None)]);
    let r = Rules::decode(&mut c, &table(vec![layer(1)], vec![], vec![])).unwrap();
    let n = extract_scene(&mut c, &r, &s).unwrap();
    let mut q = Search::new(&mut c, &n, false).unwrap();
    let window = rect(&mut c, 0, 0, 3, 2);
    let mut run = |work| {
        let mut c = GeomContext::new(GeomLimits { work, ..Default::default() });
        let result = q.query(&mut c, 0, &window, 10);
        (result, c.usage().work)
    };
    let (all, work) = run(u64::MAX);
    assert_eq!(all.unwrap().components, [0, 1]);
    let (short, charged) = run(work - 1);
    assert!(matches!(short, Err(Error::Limit(_))));
    assert_eq!(work - charged, 4);
    assert_eq!(run(work).0.unwrap().components, [0, 1]);
}
