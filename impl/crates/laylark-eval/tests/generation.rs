//! §5 and §§6–14,18. The same evaluator, host and GDS sink run on WASI.
use laylark_diag::VPath;
use laylark_eval::{
    ArgumentValue, Config, EvalError, Event, GenerateOptions, Generated, SingleCell, generate,
};
use laylark_host::{MemHost, RootKind};
use laylark_testkit::record_equal;

const TECH: &str = "from __future__ import laylark_0_2\nclass T(BaseTech):\n    dbu = nm\n    grid = nm\n    m = layer(1,0)\n";
const ENTRY: &str = "@entry(tech=T,dbu=nm,grid=nm)\ndef main():\n    place(top())\n";
fn run(body: &str, extra: &[(&str, &[u8])], opts: GenerateOptions) -> Result<Generated, EvalError> {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "work");
    let path = |name| VPath::new(root, name).unwrap();
    let mut cfg = Config::new(path("top.lyk"));
    host.insert_file(&cfg.entry_path().unwrap(), format!("{TECH}{body}\n")).unwrap();
    for (name, data) in extra {
        host.insert_file(&path(name), data).unwrap()
    }
    if opts.single_cell.is_some() {
        cfg.entry_file.clear();
        cfg.entry_root.clear();
    }
    generate(&host, &cfg, &opts)
}
fn simple(src: &str) -> Generated {
    run(src, &[], Default::default()).unwrap()
}
fn check(src: &str, code: &str) {
    let Err(e) = run(src, &[], Default::default()) else { panic!("expected {code} for {src}") };
    let EvalError::Diagnostic(d) = e else { panic!("{e:?} {src}") };
    assert_eq!(d.code.as_str(), code, "{d:?} {src}");
}
fn cell(body: &str) -> String {
    format!("@cell(name=\"demo\",tech=T)\ndef top():\n    {body}\n{ENTRY}")
}
#[test]
fn hierarchy_and_cache() -> std::io::Result<()> {
    let body = r#"
@cell(name="leaf_{w}",tech=T,check_flatten=True)
def leaf(w:int):
    place(box((0,0),(w,2)),layer=tech().m,net="n")
    place(box((0,0),(1,2)),layer=tech().m.neg)
    place(text((1,0),"Hi"),layer=tech().m)
    anchor("origin",(0,0))
    set_bbox(box((0,0),(w,2)))

@cell(name="TOP",tech=T)
def top():
    a = leaf(4)
    b = leaf(4)
    x = place(a,x=10,orient="R90")
    print(x.anchors["origin"], x.bbox().width, a.region(T.m).area())
    arr = place(b,cols=2,rows=2,col_step=(6,0),row_step=(0,3))
    print(arr[1,1].pos, len(arr.texts(T.m)))
    place(a,y=20,flatten=True)
    print(region(T.m).area(), len(texts(T.m)), DBU, GRID)

@entry(tech=T, dbu=nm, grid=nm,libname="LAY",gds_header={"version":600})
def main():
    place(top())
"#;
    let cold = simple(body);
    let hot = run(body, &[], GenerateOptions { cache: true, ..Default::default() }).unwrap();
    assert_eq!(cold.gds, hot.gds);
    assert_eq!(cold.evaluation.events, hot.evaluation.events);
    assert_eq!(hot.cache_hits, 1);
    assert_eq!(hot.structures, [b"TOP".to_vec(), b"leaf_4".to_vec()]);
    assert_eq!(
        hot.evaluation.events,
        [
            Event::Print("(10, 0) 2 6".into()),
            Event::Print("(6, 3) 4".into()),
            Event::Print("32 6 0.001 0.001".into())
        ]
    );
    record_equal!("hierarchy", &hot.gds)
}
#[test]
fn geometry_and_pins() -> std::io::Result<()> {
    let src = r#"
@cell(name="LEAF",tech=T)
def leaf():
    b=box((0,0),(4,4))
    r=region(b)
    sites:list[Box]=grid_sites(r,2,2)
    print(len(sites),sites[1].lower_left,type(r.min_width()),r.min_space(),r.min_distance(b))
    print((r-b.shrink(1)).area(),b.intersects(b),b.touches(b.moved(4,0)))
    place(pin("A",layer=T.m,shape=sites[0],label_pos=(1,1),direction="input"))
    obstruction(T.m,b)
    device("m","mos",region=b,terminals={"d":"A"})
@entry(tech=T,dbu=nm,grid=nm)
def main():
    s=leaf()
    print(s.pins["A"][0].label_pos,s.region(T.m).area(),s.texts(T.m))
    place(s)
"#;
    let g = simple(src);
    assert_eq!(
        g.evaluation.events,
        [
            Event::Print("4 (2, 0) num None 0".into()),
            Event::Print("12 True True".into()),
            Event::Print("(1, 1) 4 [((1, 1), \"A\")]".into())
        ]
    );
    record_equal!("geometry-pins", &g.gds)
}
#[test]
fn diagnostics() {
    for (src, code) in [
        ("@cell(tech=T, **fail('x'))\ndef f(): pass", "E3-8"),
        ("@cell(name='x',name='y',tech=T)\ndef f(): pass", "E3-8"),
        ("@entry(tech=T, **fail('x'))\ndef f(): pass", "E5-4"),
        ("@entry(tech=T,dbu=nm,grid=nm,units=b'\\x00'*16)\ndef f(): pass", "E5-4"),
        ("@entry(tech=T,dbu=nm,grid=nm)\ndef f(): pass", "E5-5"),
        ("@entry(tech=T,dbu=nm,grid=nm)\ndef f(): T.m=1", "E2-6"),
        ("@cell(tech=T)\ndef f(): pass\nf()", "E3-7"),
        (
            "@cell(tech=T,name='a')\ndef f(a): pass\n@entry(tech=T,dbu=nm,grid=nm)\ndef main(): f([len])",
            "E5-1",
        ),
        (
            "@cell(tech=T,name='a')\ndef f(a): a.append(1)\n@entry(tech=T,dbu=nm,grid=nm)\ndef main(): f([])",
            "E2-6",
        ),
        (
            "@cell(tech=BaseTech,name='a')\ndef f(): print(tech().m)\n@entry(tech=T,dbu=nm,grid=nm)\ndef main(): place(f())",
            "E18-12",
        ),
        (
            "@cell(tech=T,name='a')\ndef f(): pass\n@entry(tech=T,dbu=nm,grid=nm)\ndef main():\n    s=f()\n    place(s)\n    place(s)",
            "E5-6",
        ),
    ] {
        check(src, code)
    }
    for (expr, code) in [
        ("layer(1.0, 0)", "E7-1"),
        ("layer(1, False)", "E7-1"),
        ("layer_map({})[1000000, 0]", "E2-7"),
        ("region().min_width(grid=1)", "E3-8"),
        ("region().min_width(grid=0,rounding='ceil')", "E6-5"),
        ("box((0,0),(1,1)).min_distance(box((2,2),(3,3)))", "E6-7"),
        ("pin('p',layer=T.m,shape=region())", "E13-2"),
        ("place(box((0,0),(1,1)),layer=T.m,x=nm/2)", "E8-1"),
    ] {
        check(&cell(expr), code)
    }
}
#[test]
fn external_roundtrip() -> std::io::Result<()> {
    let src = simple(&cell("place(box((0,0),(3,4)),layer=T.m)"));
    let mounted=run("@entry(tech=T,dbu=nm,grid=nm)\ndef main():\n    s=gds_file('file.gds',prefix='P_',layers={(1,0): T.m})\n    print(s.region(T.m).area())\n    place(s)",&[("file.gds",&src.gds)],Default::default()).unwrap();
    assert_eq!(mounted.structures, [b"P_demo".to_vec()]);
    assert_eq!(mounted.evaluation.events, [Event::Print("12".into())]);
    record_equal!("mount", &mounted.gds)
}
#[test]
fn netlist_view() -> std::io::Result<()> {
    let src = r#"
@cell(tech=T,name="UNIT")
def unit(sub:NetlistView):
    dev=sub.devices["m1"]
    print(sub.kind, sub.subckt, dev.device_kind, dev.count,dev.params["w"],type(dev.params["w"]))
@entry(tech=T,dbu=nm,grid=nm,netlists={"dut":{"path":"main.sp","format":"spice"}})
def main():
    n=netlist("dut")
    print(n.subckts.keys(), n.params.get("missing"))
    a=n.subckts["TOP"]
    place(unit(a),subckt=a)
"#;
    let bytes = b".subckt top a b\nM1 a b 0 0 nch w=4u m=3\n.ends\n";
    let out =
        run(src, &[("main.sp", bytes)], GenerateOptions { cache: true, ..Default::default() })
            .unwrap();
    assert_eq!(
        out.evaluation.events,
        [Event::Print("[\"top\"] None".into()), Event::Print("subckt top mos 3 4 num".into())]
    );
    record_equal!("netlist-view", format!("{:?}", out.evaluation.events).as_bytes())
}
#[test]
fn single_cell() {
    let options = GenerateOptions {
        single_cell: Some(SingleCell {
            libname: None,
            units: None,
            gds_header: None,
            netlists: None,
            cell: "unit".into(),
            root: "workspace".into(),
            file: "top.lyk".into(),
            name: None,
            netlist_binding: None,
            tech: laylark_eval::Tech {
                root: "workspace".into(),
                file: "top.lyk".into(),
                class: "T".into(),
            },
            dbu: 1.into(),
            grid: 1.into(),
            args: vec![ArgumentValue::Int(3.into())],
            kwargs: vec![],
        }),
        ..Default::default()
    };
    let src = "@cell(tech=T,name='unit_{x}')\ndef unit(x): pass";
    let out = run(src, &[], options.clone()).unwrap();
    assert_eq!(out.roots, [b"unit_3".to_vec()]);
    assert_eq!(&out.gds[38..44], b"unit_3");
    let mut opts = options;
    let target = opts.single_cell.as_mut().unwrap();
    target.libname = Some(ArgumentValue::Bytes(b"LIB2".to_vec()));
    assert_eq!(&run(src, &[], opts.clone()).unwrap().gds[38..42], b"LIB2");
    let mut bad = opts.clone();
    bad.single_cell.as_mut().unwrap().dbu = 0.into();
    assert!(matches!(run("!", &[],bad),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E5-4"));
    let mut value = ArgumentValue::None;
    for _ in 0..5000 {
        value = ArgumentValue::List(vec![value]);
    }
    opts.single_cell.as_mut().unwrap().args = vec![value];
    assert!(
        matches!(run(src,&[],opts),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="limit:depth")
    );
}

#[test]
fn tech_methods_and_captured_signatures() {
    let src = r#"
@abstract
class I(BaseTech):
    @cell
    def draw(self, n: num) -> Structure: ABSTRACT
class Process(I):
    dbu = nm
    grid = nm
    @cell(name="leaf_{arg_hash()}")
    def draw(self,n,more=1):
        print(type(n))
        place(box((0,0),(n,more)),layer=T.m)
@cell(name="top",tech=I)
def top():
    t:I = tech()
    draw = t.draw
    place(draw(1))
@entry(tech=Process,dbu=nm,grid=nm)
def main(): place(top())
"#;
    let out = simple(src);
    assert_eq!(out.evaluation.events, [Event::Print("num".into())]);
    check(&src.replace("place(draw(1))", "place(draw(1,more=2))"), "E3-8");
    check(&src.replace("dbu = nm", "def render_pin(self): pass\n    dbu = nm"), "E18-9");
}

#[test]
fn hot_occurrences_replay_warnings_but_keep_distinct_roots() {
    let src = r#"
@cell(name="cached",tech=T)
def unit(xs):
    print(type(xs[0]))
    int(1.0)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    x=[1]
    x.append(x)
    place(unit(x))
    place(unit(x))
    x[0]=1.0
    place(unit(x))
"#;
    let hot = run(src, &[], GenerateOptions { cache: true, ..Default::default() }).unwrap();
    let cold = simple(src);
    assert_eq!(hot.gds, cold.gds);
    assert_eq!(hot.roots.len(), 3);
    assert_eq!(hot.structures.len(), 1);
    assert_eq!(hot.cache_hits, 1);
    assert_eq!(hot.evaluation.usage.steps, cold.evaluation.usage.steps);
    assert_eq!(
        hot.evaluation.events,
        [
            Event::Print("int".into()),
            Event::Warning(0),
            Event::Warning(1),
            Event::Print("num".into()),
            Event::Warning(2)
        ]
    );
}

#[test]
fn relative_keys_and_controlled_reads() {
    let src = r#"
@cell(tech=T,name="unit")
def unit(s):
    print(s.count,s.params["v"])
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"n.sp","format":"spice"}})
def main():
    n=netlist("sch")
    p=n.subckts["parent"]
    a=p.instances["x1"]
    b=p.instances["x2"]
    place(unit(a))
    place(unit(b))
"#;
    let file =
        b".subckt unit a v=1 bad=missing\n.ends\n.subckt parent a b\nX1 a unit\nX2 b unit\n.ends\n";
    let evaluate =
        |s: &str, cache| run(s, &[("n.sp", file)], GenerateOptions { cache, ..Default::default() });
    let hot = evaluate(src, true).unwrap();
    assert_eq!(hot.cache_hits, 1);
    assert_eq!(hot.gds, evaluate(src, false).unwrap().gds);
    for (body, code) in
        [("unit([n.params])", "E5-1"), ("unit([n])", "E5-1"), ("unit(n.subckts)", "E5-1")]
    {
        assert!(
            matches!(evaluate(&src.replace("unit(a)",body),true),Err(EvalError::Diagnostic(d)) if d.code.as_str()==code)
        );
    }
    for cache in [true, false] {
        assert!(
            matches!(evaluate(&src.replace("s.params[\"v\"]","s.params[\"bad\"]"),cache),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E14-6")
        );
    }
}
#[test]
fn recursive_generation_is_bounded() {
    check(&cell("top()"), "limit:depth");
}

#[test]
fn template_lambdas_and_class_tags() {
    let src = r#"
@cell(tech=T,name="U_{arg_hash()}")
def unit(xs): pass
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(unit(list[T]()))
"#;
    assert_eq!(simple(src).roots, [b"U_159d11f47bfd".to_vec()]);
    assert_eq!(simple(&src.replace("arg_hash()", "(lambda x: x+1)(2)")).roots, [b"U_3".to_vec()]);
}

#[test]
fn cached_body_cannot_bypass_default_restrictions() {
    let src = r#"
@cell(tech=T,name="leaf")
def leaf(): place(box((0,0),(1,1)),layer=T.m)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(leaf())
    def f(x=leaf()): pass
"#;
    for cache in [false, true] {
        let Err(err) = run(src, &[], GenerateOptions { cache, ..Default::default() }) else {
            panic!("cache={cache}")
        };
        assert!(matches!(err,EvalError::Diagnostic(d) if d.code.as_str()=="E3-6"));
    }
}

#[test]
fn templates_reject_effects_but_allow_construction() {
    let template = |expr: &str| {
        format!(
            r#"
def edit():
    d={{}}
    d["x"]=1
    return 1
@cell(tech=T,name="t{{{expr}}}")
def unit(xs): pass
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(unit([]))
"#
        )
    };
    for x in ["[].append(1)", "edit()", "set().add(2)", "dict().update(a=1)"] {
        check(&template(x), "E3-6");
    }
    check(&template("xs.append(1)"), "E2-6");
    let out = simple(&template("len(list([x for x in set([1])])) + len(dict(a=1))"));
    assert_eq!(out.roots, [b"t2".to_vec()]);
}

#[test]
fn implicit_region_operands_and_offsets() {
    check(&cell("box((0,0),(0,1)).grow('bad')"), "E6-8");
    check(&cell("node_rec([(0,0)]).grow('bad')"), "E6-4");
    for operation in ["grow(0)", "shrink(1)"] {
        check(&cell(&format!("box((0,0),(0,1)).{operation}")), "E6-8");
    }
    let b = "boundary_rec([(0,0),(2,0),(2,1),(0,0)])";
    for expr in [
        format!("region() | {b}"),
        format!("{b} & region()"),
        format!("region().min_distance({b})"),
    ] {
        check(&cell(&expr), "E2-2");
    }
    check(&cell(&format!("{b}.area()")), "E2-11");
    check(&cell("node_rec([(0,0)]).area()"), "E6-4");
    check(&cell("box_rec([(0,0),(2,0),(2,1),(0,1),(0,0)]).edges()"), "E6-4");
    assert_eq!(
        simple(&cell(&format!("print(region({b}).area())"))).evaluation.events,
        [Event::Print("1".into())]
    );
}

#[test]
fn measure_keyword_and_default_grid() {
    let opts = GenerateOptions {
        measurement_default: Some((1.into(), "floor".into())),
        ..Default::default()
    };
    let d = "box((0,0),(1,1)).min_distance(b=box((2,2),(3,3))";
    let src =
        cell(&format!("print(region().min_distance(b=region()), {d}), {d},rounding='ceil'))"));
    let out = run(&src, &[], opts.clone()).unwrap();
    assert_eq!(out.evaluation.events, [Event::Print("None 1 2".into())]);
    check(&cell("region().min_width(rounding='ceil')"), "E3-8");
    assert!(
        matches!(run(&cell("region().min_space(grid=1)"),&[],opts),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E3-8")
    );
}

#[test]
fn readback_lists_have_no_write_contract() {
    for expr in ["region().edges()", "box((0,0),(1,1)).contours()", "texts(T.m)"] {
        simple(&cell(&format!("{expr}.append(1)")));
    }
    check(&cell("grid_sites(region(),1,1).append(1)"), "E2-2");
}

#[test]
fn implicit_array_nets_and_spice_identity() {
    let src = r#"
@cell(tech=T,name="leaf")
def leaf(): pass
@cell(tech=T,name="root")
def top(s):
    place(leaf(),cols=2,rows=1,col_step=(1,0),row_step=(0,1),inst=s.instances["x1"],netmap={(0,0):{"a":"b"}})
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"n.sp","format":"spice"}})
def main():
    n=netlist("sch")
    t=n.subckts["TOP"]
    place(top(t),subckt=t,devmap={"dev":n.subckts["top"].devices["M1"]})
"#;
    let net = b".subckt child a\n.ends\n.subckt top b\nX1 b child\nM1 b b b b nch\n.ends\n";
    let eval = |s: &str| run(s, &[("n.sp", net)], Default::default());
    assert!(
        matches!(eval(&src.replace("\"a\":\"b\"","\"a\":\"wrong\"")),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E13-4")
    );
    eval(src).unwrap();

    // CDL preserves case. Two different declarations must not become one
    // merely because their names are equal after SPICE case folding.
    let cdl = b".subckt TOP b\nM1 b b b b nch\n.ends\n.subckt top b\nM1 b b b b nch\n.ends\n";
    let src = src.replace("spice", "cdl").replace("top(t)", "leaf()");
    assert!(
        matches!(run(&src,&[("n.sp",cdl)],Default::default()),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E14-4")
    );
}

#[test]
fn module_level_cell_as_class_data() {
    let src = r#"
@cell(name="C{n}",tech=T)
def C(n:int): pass
class Holder:
    draw=C
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(Holder.draw(2))
"#;
    assert_eq!(simple(src).roots, [b"C2".to_vec()]);
    let assigned = src.replace("    draw=C", "    pass\nHolder.draw=C");
    assert_eq!(simple(&assigned).roots, [b"C2".to_vec()]);
    check(&assigned.replace("Holder.draw=C", "T.render_pin=C"), "E18-9");
}

#[test]
fn module_cell_override_uses_the_signature_phase() {
    let source =
        laylark_testkit::read_text("conformance/open-pdk-rulings/o12-assigned-after-the-class.lyk")
            .replace("laylark_0_1", "laylark_0_2");
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "work");
    let cfg = Config::new(VPath::new(root, "top.lyk").unwrap());
    host.insert_file(&cfg.entry_path().unwrap(), source).unwrap();
    let Err(EvalError::Diagnostic(d)) = generate(&host, &cfg, &Default::default()) else {
        panic!("expected o12 to fail during finalization")
    };
    assert_eq!(d.code.as_str(), "E3-13");
    let Some(laylark_diag::Loc::Text(site)) = &d.loc else { panic!() };
    let laylark_diag::Loc::Text(base) = &d.related[0].loc else { panic!() };
    assert_eq!((site.start.line, site.start.col, base.start.line), (24, 1, 12));

    for decorator in ["", "    @cell(name='base')\n"] {
        let src = format!(
            "@cell(tech=T,name='C')\ndef C(n:int): pass\n\
            class Parent(T):\n{decorator}    def draw(self,n): pass\n\
            class Child(Parent):\n    draw=C\n"
        );
        check(&src, "E3-13");
        // Every class's attribute checks precede the first signature conflict.
        check(&(src + "class Later(Parent):\n    draw=1\n"), "E2-2");
    }
}

#[test]
fn repeated_property_payload_is_charged_per_copy() {
    let src = |n| {
        cell(&format!(
            "p=b'x'*256\n    xs=[(i,p) for i in range(8)]\n    x=node_rec([(0,0)],props=xs[:{n}])"
        ))
    };
    for prefix in ["b'x'", "'x'"] {
        let used = |n| simple(&src(n).replace("b'x'", prefix)).evaluation.usage.memory_bytes;
        assert!(used(8) >= used(0) + 8 * 256);
    }
}

#[test]
fn gds_search_passes_excluded_links() {
    let file = simple(&cell("place(box((0,0),(2,2)),layer=T.m)"));
    let mut host = MemHost::new();
    let ws = host.add_root(RootKind::Workspace, "work");
    let first = host.add_root(RootKind::GdsSearch, "first");
    let last = host.add_root(RootKind::GdsSearch, "last");
    let cfg = Config::new(VPath::new(ws, "top.lyk").unwrap());
    let src = r#"@entry(tech=T,dbu=nm,grid=nm)
def main(): place(gds_file("m.gds",layers={(1,0):T.m}))
"#;
    host.insert_file(&cfg.entry_path().unwrap(), format!("{TECH}{src}")).unwrap();
    host.insert_link(&VPath::new(first, "m.gds").unwrap(), "../escape").unwrap();
    host.insert_file(&VPath::new(last, "m.gds").unwrap(), file.gds).unwrap();
    let mut options =
        GenerateOptions { gds_search_paths: vec![VPath::root_dir(first)], ..Default::default() };
    assert!(
        matches!(generate(&host,&cfg,&options),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E12-1")
    );
    options.gds_search_paths.push(VPath::root_dir(last));
    assert_eq!(generate(&host, &cfg, &options).unwrap().roots, file.roots);
}

#[test]
fn inherited_module_cell_has_no_receiver_contract() {
    check(
        r#"
@cell(tech=T,name="leaf")
def C(n): pass
class Base(T):
    draw=C
class Child(Base):
    @cell(name="child")
    def draw(self): pass
@entry(tech=T, dbu=nm, grid=nm)
def main(): place(C(1))
"#,
        "E3-13",
    )
}

#[test]
fn frozen_generation_diagnostics() {
    for (name, code, line, col) in [
        ("flatten/c09-boundary-record-stays-a-record", "E8-4", 18, 5),
        ("flatten/g04-cut-leaves-off-grid-vertices", "E8-3", 18, 5),
        ("open-pdk-rulings/g08-cut-vertex-off-grid", "E8-3", 14, 5),
        ("open-pdk-rulings/g09-cut-keeps-half-width-edges", "E8-3", 14, 5),
        ("open-pdk-rulings/r14-bent-path-before-distance", "E6-2", 17, 9),
    ] {
        let mut host = MemHost::new();
        let root = host.add_root(RootKind::Workspace, "work");
        let cfg = Config::new(VPath::new(root, "top.lyk").unwrap());
        host.insert_file(
            &cfg.entry_path().unwrap(),
            laylark_testkit::read_text(&format!("conformance/{name}.lyk"))
                .replace("laylark_0_1", "laylark_0_2"),
        )
        .unwrap();
        let Err(EvalError::Diagnostic(d)) = generate(&host, &cfg, &Default::default()) else {
            panic!("{name}")
        };
        let Some(laylark_diag::Loc::Text(site)) = &d.loc else { panic!() };
        assert_eq!(
            (d.code.as_str(), site.start.line, site.start.col),
            (code, line, col),
            "{name} {d:?}"
        );
    }
}
#[test]
fn fixed_point_recursion() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "work");
    let mut cfg = Config::new(VPath::new(root, "top.lyk").unwrap());
    for (name, local) in [("function-01-n03", "top"), ("testlib", "testlib")] {
        host.insert_file(
            &VPath::new(root, &format!("{local}.lyk")).unwrap(),
            laylark_testkit::read_text(&format!(
                "conformance/third_party/starlark-go/cases/{name}.lyk"
            ))
            .replace("laylark_0_1", "laylark_0_2"),
        )
        .unwrap();
    }
    generate(&host, &cfg, &Default::default()).unwrap();
    cfg.limits.depth = 49;
    assert!(
        matches!(generate(&host,&cfg,&Default::default()),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="limit:depth")
    );
}

#[test]
fn signature_mismatch_and_tech_receiver_diagnostics_are_detailed() {
    let expect_diag = |body: &str, code: &str, snippets: &[&str]| {
        let Err(e) = run(body, &[], Default::default()) else {
            panic!("expected {code} for:\n{body}");
        };
        let EvalError::Diagnostic(d) = e else {
            panic!("expected diagnostic {code}, got {e:?} for:\n{body}");
        };
        assert_eq!(d.code.as_str(), code, "unexpected code in {d:?}");
        for s in snippets {
            assert!(
                d.message.contains(s),
                "expected diagnostic message {:?} to contain {:?}",
                d.message,
                s
            );
        }
    };

    // 1. Method kind mismatch (plain method vs in-class @cell on BaseTech interface).
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    def dev(self, w: num): ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    @cell(name="dev")
    def dev(self, w: num): pass
"#,
        "E3-13",
        &[
            "Impl.dev vs Iface.dev",
            "method kind mismatch",
            "base declares method",
            "override declares in-class @cell method",
            "[override: @cell (self, w: num); base: (self, w: num)]",
        ],
    );

    // 2. Missing receiver parameter.
    expect_diag(
        r#"
class Base:
    def f(self): pass
class Sub(Base):
    def f(*, k: int = 1): pass
"#,
        "E3-13",
        &["Sub.f vs Base.f", "missing receiver parameter"],
    );

    // 3. Missing parameters (trailing positional, leading positional, moved to keyword-only, missing **kwargs).
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    @cell(name="mos")
    def mos(self, w: num, l: num): ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    @cell(name="mos")
    def mos(self, w: num): pass
"#,
        "E3-13",
        &[
            "Impl.mos vs Iface.mos",
            "missing positional parameter 'l'",
            "[override: @cell (self, w: num); base: @cell (self, w: num, l: num)]",
        ],
    );
    expect_diag(
        r#"
class Base:
    def f(self, w: num, l: num): pass
class Sub(Base):
    def f(self, l: num): pass
"#,
        "E3-13",
        &["missing positional parameter 'w' before 'l'", "expected 'w', got 'l'"],
    );
    expect_diag(
        r#"
class Base:
    def f(self, w: num): pass
class Sub(Base):
    def f(self, *, w: num): pass
"#,
        "E3-13",
        &["missing positional parameter 'w' (declared as keyword-only parameter in override)"],
    );
    expect_diag(
        r#"
class Base:
    def f(self, *a, **kw): pass
class Sub(Base):
    def f(self, *a): pass
"#,
        "E3-13",
        &["missing variadic keyword parameter '**kw'"],
    );

    // 4. Parameter renamed vs parameter order changed.
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    @cell(name="mos")
    def mos(self, w: num, l: num): ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    @cell(name="mos")
    def mos(self, width: num, l: num): pass
"#,
        "E3-13",
        &["parameter renamed at positional parameter #1: expected 'w', got 'width'"],
    );
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    @cell(name="mos")
    def mos(self, w: num, l: num): ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    @cell(name="mos")
    def mos(self, l: num, w: num): pass
"#,
        "E3-13",
        &["parameter order changed at positional parameter #1: expected 'w', got 'l'"],
    );

    // 5. Default optionality changed (optional -> required, required -> optional).
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    @cell(name="mos")
    def mos(self, w: num, nf: int = 1): ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    @cell(name="mos")
    def mos(self, w: num, nf: int): pass
"#,
        "E3-13",
        &[
            "parameter 'nf' optionality changed: optional in base (has default), required in override",
            "nf: int = ...",
        ],
    );
    expect_diag(
        r#"
class Base:
    def f(self, *, mult: int): pass
class Sub(Base):
    def f(self, *, mult: int = 1): pass
"#,
        "E3-13",
        &["parameter 'mult' optionality changed: required in base, optional in override"],
    );

    // 6. Narrower / incompatible parameter type (untyped -> typed, num -> int).
    expect_diag(
        r#"
class Base:
    def f(self, x): pass
class Sub(Base):
    def f(self, x: int): pass
"#,
        "E3-13",
        &["parameter 'x' narrows type: untyped (any) in base, 'int' in override"],
    );
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    @cell(name="mos")
    def mos(self, w: num): ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    @cell(name="mos")
    def mos(self, w: int): pass
"#,
        "E3-13",
        &[
            "parameter 'w' has narrower or incompatible type: base accepts 'num', override requires 'int'",
        ],
    );

    // 7. Extra required positional / keyword-only parameter and unexpected variadic parameter.
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    @cell(name="mos")
    def mos(self, w: num): ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    @cell(name="mos")
    def mos(self, w: num, fingers: int): pass
"#,
        "E3-13",
        &["extra required positional parameter 'fingers'"],
    );
    expect_diag(
        r#"
class Base:
    def f(self, w: num): pass
class Sub(Base):
    def f(self, w: num, *, fingers: int): pass
"#,
        "E3-13",
        &["extra required keyword-only parameter 'fingers'"],
    );
    expect_diag(
        r#"
class Base:
    def f(self, w: num): pass
class Sub(Base):
    def f(self, w: num, *extra): pass
"#,
        "E3-13",
        &["unexpected variadic parameter '*extra' not present in base signature"],
    );

    // 8. Incompatible return type.
    expect_diag(
        r#"
@abstract
class Iface(BaseTech):
    def pitch(self, n: int) -> num: ABSTRACT
class Impl(Iface):
    dbu = nm
    grid = nm
    def pitch(self, n: int) -> str:
        return "bad"
"#,
        "E3-13",
        &[
            "incompatible return type: override returns 'str', which is not a subtype of base return type 'num'",
            "-> str",
            "-> num",
        ],
    );

    // 9. E18-4 bound implementation inheritance and receiver mismatch diagnostics.
    expect_diag(
        r#"
@abstract
class RequiredIface(BaseTech): pass
@cell(name="UNIT", tech=RequiredIface)
def unit(): pass
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(unit())
"#,
        "E18-4",
        &["Cell unit", "requires RequiredIface", "Bound implementation T", "(inherits BaseTech)"],
    );
    expect_diag(
        r#"
class ImplA(BaseTech):
    dbu = nm
    grid = nm
    @cell(name="DEV_A")
    def dev(self): pass
class ImplB(ImplA):
    pass
@entry(tech=ImplA, dbu=nm, grid=nm)
def main():
    place(ImplB.dev())
"#,
        "E18-4",
        &["requires its receiver to be the bound implementation ImplA", "got ImplB"],
    );
}

#[test]
fn text_optional_keyword_parameters_and_gds_roundtrip() {
    // 1. Default omitted vs explicit default options produce byte-identical GDS and repr().
    let plain_implicit = simple(&cell(
        r#"t = text((1, 2), "PLAIN")
    if repr(t) != 'text((1, 2), "PLAIN")':
        fail(repr(t))
    place(t, layer=T.m)"#,
    ));
    let plain_explicit = simple(&cell(
        r#"t = text((1, 2), "PLAIN", height=None, angle=None, align=None, reflect=False)
    if repr(t) != 'text((1, 2), "PLAIN")':
        fail(repr(t))
    place(t, layer=T.m)"#,
    ));
    assert_eq!(plain_implicit.gds, plain_explicit.gds);

    // 2. All 9 alignment values, height, angle, reflect match exact GDS TEXT records (MAG, ANGLE,
    //    STRANS 0x8000, PRESENTATION) and round-trip cleanly via gds_file import and flatten.
    let styled_text = simple(&cell(
        r#"table = [
        ("tl", 0), ("tc", 1), ("tr", 2),
        ("ml", 4), ("mc", 5), ("mr", 6),
        ("bl", 8), ("bc", 9), ("br", 10),
    ]
    for idx, pair in enumerate(table):
        tag, _bits = pair
        lbl = text((idx, 2), "P_" + tag, height=0.25, angle=-90 + idx * 45, align=tag, reflect=(idx % 2 == 1))
        place(lbl, layer=T.m)"#,
    ));
    let expected_rec = simple(&cell(
        r#"table = [
        ("tl", 0), ("tc", 1), ("tr", 2),
        ("ml", 4), ("mc", 5), ("mr", 6),
        ("bl", 8), ("bc", 9), ("br", 10),
    ]
    for idx, pair in enumerate(table):
        tag, bits = pair
        ang = (-90 + idx * 45) % 360
        lbl = text_rec((idx, 2), "P_" + tag, presentation=bits, mag=0.25, angle=None if ang == 0 else ang, reflect=(idx % 2 == 1))
        place(lbl, layer=T.m)"#,
    ));
    assert_eq!(styled_text.gds, expected_rec.gds);

    // 3. Readback via gds_file + transforms (.moved / .oriented / .to_local / anchor / flatten).
    let roundtrip = run(
        r#"
@cell(name="donor", tech=T)
def donor():
    t = text((2, 1), "SIG", height=0.5, angle=30, align="mc", reflect=False)
    if repr(t) != 'text((2, 1), "SIG", height=0.5, angle=30, align="mc")':
        fail(repr(t))
    if t.moved(3, 4) != text((5, 5), "SIG", height=0.5, angle=30, align="mc"):
        fail("moved mismatch")
    if t.oriented("R90") != text((-1, 2), "SIG", height=0.5, angle=120, align="mc"):
        fail("oriented R90 mismatch: " + repr(t.oriented("R90")))
    if t.oriented("MX") != text((2, -1), "SIG", height=0.5, angle=330, align="mc", reflect=True):
        fail("oriented MX mismatch: " + repr(t.oriented("MX")))
    if t.oriented("R90").moved(10, 20).to_local(10, 20, "R90") != t:
        fail("to_local inverse mismatch")
    t0 = text((2, 1), "A", height=0.5, align="mc")
    if text((2, 1), "A", height=0.5, angle=0, align="mc") != t0:
        fail("angle=0 normalization mismatch")
    if repr(text((2, 1), "A", height=0.5, angle=360, align="mc")) != 'text((2, 1), "A", height=0.5, align="mc")':
        fail("angle=360 repr normalization mismatch")
    if t0.oriented("R90").to_local(0, 0, "R90") != t0:
        fail("angle=None to_local inverse mismatch: " + repr(t0.oriented("R90").to_local(0, 0, "R90")))
    if t0.oriented("MX").oriented("MX") != t0:
        fail("angle=None MX involution mismatch: " + repr(t0.oriented("MX").oriented("MX")))
    anchor("lbl", t)
    anchor("no_h", text((1, 0), "A", align="mc"))
    place(t, layer=T.m)
    place(pin("P", layer=T.m, shape=box((0, 0), (1, 1)), label_pos=(0, 0)))

@cell(name="top", tech=T)
def top():
    d = donor()
    inst = place(d, x=10, y=20, mag=2, angle=90, reflect=True)
    if inst.anchors["lbl"] != text((12, 24), "SIG", height=1, angle=60, align="mc", reflect=True):
        fail("placed anchor mismatch: " + repr(inst.anchors["lbl"]))
    if inst.anchors["no_h"] != text((10, 22), "A", height=2, angle=90, align="mc", reflect=True):
        fail("scaled styled anchor without explicit height mismatch: " + repr(inst.anchors["no_h"]))
    inst_back = place(d, x=0, y=0, mag=1, angle=0, reflect=False)
    if inst_back.anchors["no_h"] != text((1, 0), "A", align="mc"):
        fail("unit-mag styled anchor mismatch: " + repr(inst_back.anchors["no_h"]))
    place(d, x=10, y=0, orient="R90", flatten=True)
    place(d, x=0, y=-10, orient="MX", flatten=True)
    # 2 SREFs to donor (2 texts each: "SIG" + pin label "P") + 2 flattened copies (1 text "SIG" each; pin label skipped) = 6.
    if len(texts(T.m)) != 6:
        fail("pin label must not copy on flatten: " + str(len(texts(T.m))))
    ext = gds_file("styled.gds", layers={(1, 0): T.m})
    if len(ext.texts(T.m)) != 9:
        fail("gds readback text count mismatch")

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
        &[("styled.gds", &styled_text.gds)],
        Default::default(),
    )
    .unwrap();
    assert!(!roundtrip.gds.is_empty());

    // 4. Keyword-only & validation diagnostics.
    check(&cell(r#"place(text((0, 0), "A", 0.5), layer=T.m)"#), "E3-8");
    check(&cell(r#"place(text((0, 0), "A", height=0), layer=T.m)"#), "E6-3");
    check(&cell(r#"place(text((0, 0), "A", height=-1), layer=T.m)"#), "E6-3");
    check(&cell(r#"place(text((0, 0), "A", height="bad"), layer=T.m)"#), "E2-2");
    check(&cell(r#"place(text((0, 0), "A", height=num("1/3")), layer=T.m)"#), "E6-6");
    check(&cell(r#"place(text((0, 0), "A", angle=num("1/3")), layer=T.m)"#), "E6-6");
    check(&cell(r#"place(text((0, 0), "A", angle="90"), layer=T.m)"#), "E2-2");
    check(&cell(r#"place(text((0, 0), "A", align="center"), layer=T.m)"#), "E6-3");
    check(&cell(r#"place(text((0, 0), "A", align=0), layer=T.m)"#), "E2-2");
    check(&cell(r#"place(text((0, 0), "A", reflect=1), layer=T.m)"#), "E2-2");
    check(&cell(r#"place(text((0, 0), "A", reflect=None), layer=T.m)"#), "E2-2");
}

#[test]
fn unmodeled_connectivity_layer_emits_deduplicated_nonblocking_warning() {
    // 1. When connectivity is None (default BaseTech), no unmodeled-layer warning is emitted.
    let no_conn = simple(&cell(
        r#"place(box((0, 0), (2, 2)), layer=layer(31, 0), net="VDD")
    place(pin("P", layer=layer(32, 0), shape=box((0, 0), (1, 1))))"#,
    ));
    assert!(
        no_conn
            .evaluation
            .warnings
            .iter()
            .all(|w| w.code.as_str() != "warning:unmodeled-connectivity-layer")
    );

    // 2. Derived positive sources and pin_map layers are covered; subtracted cut mask (MARKER)
    //    and completely unlisted layers (M2, PIN_UNMAPPED) emit one deduplicated warning per layer.
    let with_conn = simple(
        r#"
M1 = layer(10, 0)
MARKER = layer(11, 0)
PIN_M1 = layer(10, 16)
M2 = layer(20, 0)
PIN_M2 = layer(20, 16)
D1 = derive_layer("D1", layer_not(M1, MARKER))

class ConnTech(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity(conductors=[D1], derive=[D1], pin_map={PIN_M1: D1})

@cell(name="SUB", tech=ConnTech)
def sub():
    # Covered declarations: no warning.
    place(box((0, 0), (2, 2)), layer=M1, net="VSS")
    place(pin("VSS_P", layer=PIN_M1, shape=box((0, 0), (1, 1))))
    # Unmodeled M2 (multiple placements deduplicate into 1 warning for layer(20, 0)):
    place(box((0, 0), (2, 2)), layer=M2, net="VDD")
    place(box((4, 0), (6, 2)), layer=M2, net="VDD")
    place(box((8, 0), (10, 2)), layer=M2, net="CLK")
    # Subtracted mask MARKER is NOT a positive conductor source:
    place(box((0, 2), (2, 4)), layer=MARKER, net="SUB_TAP")

@cell(name="TOP", tech=ConnTech)
def top():
    place(sub())
    place(sub(), x=20)
    place(pin("IO_P", layer=PIN_M2, shape=box((0, 0), (1, 1))))

@entry(tech=ConnTech, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    );
    let warnings: Vec<_> = with_conn
        .evaluation
        .warnings
        .iter()
        .filter(|w| w.code.as_str() == "warning:unmodeled-connectivity-layer")
        .collect();
    assert_eq!(warnings.len(), 3, "{warnings:#?}");
    assert!(warnings[0].message.contains("layer(11, 0)"));
    assert!(warnings[0].message.contains("net 'SUB_TAP'"));
    assert!(warnings[1].message.contains("layer(20, 0)"));
    assert!(warnings[1].message.contains("nets 'CLK', 'VDD'"));
    assert!(warnings[2].message.contains("layer(20, 16)"));
    assert!(warnings[2].message.contains("pin 'IO_P'"));
}

#[test]
fn place_render_pin_false_wraps_external_gds_without_duplicate_shapes_or_labels() {
    let count_boundaries_and_texts = |gds: &[u8]| -> (usize, usize) {
        use laylark_gds::{
            reader::{Event as GdsEvent, Input, ReadLimits, Reader, Scope},
            record::RecordKind,
        };
        let limits = ReadLimits {
            max_bytes: u64::MAX,
            max_records: u64::MAX,
            max_structures: u64::MAX,
            max_record_bytes: u16::MAX,
            max_reference_depth: u64::MAX,
        };
        let mut r = Reader::new(Input::Slice(gds), Scope::Library, limits);
        let mut boundaries = 0usize;
        let mut texts = 0usize;
        while let Some(ev) = r.next_event().unwrap() {
            if let GdsEvent::Record { record, .. } = ev {
                match record.kind() {
                    Some(RecordKind::Boundary | RecordKind::Box) => boundaries += 1,
                    Some(RecordKind::Text) => texts += 1,
                    _ => {}
                }
            }
        }
        (boundaries, texts)
    };

    // Build synthetic external GDS macro with 1 metal bar + 1 label "A" already drawn on (1, 0).
    let ext_macro = simple(&cell(
        r#"place(box((0, 0), (4, 1)), layer=T.m)
    place(text((1, 0), "A"), layer=T.m)"#,
    ));
    assert_eq!(count_boundaries_and_texts(&ext_macro.gds), (1, 1));

    let wrapper_prog = |suppress: bool| {
        let flag = if suppress { "False" } else { "True" };
        format!(
            r#"
class RenderTech(BaseTech):
    dbu = nm
    grid = nm
    m = layer(1, 0)
    def render_pin(self, p: Pin):
        if p.shape != None:
            place(p.shape, layer=p.layer)
        if p.label_pos != None:
            place(text(p.label_pos, p.name), layer=p.layer)

@cell(name="wrap", tech=RenderTech)
def wrap():
    ext = gds_file("ext_macro.gds", prefix="EXT_", layers={{(1, 0): RenderTech.m}})
    place(ext)
    # Multi-access pin A on existing external metal:
    place(
        pin("A", layer=RenderTech.m, shape=box((0, 0), (1, 1)), label_pos=(1, 0), direction="input", use="signal"),
        render_pin={flag},
    )
    place(
        pin("A", layer=RenderTech.m, shape=box((3, 0), (4, 1)), direction="input", use="signal"),
        render_pin={flag},
    )
    # Host-created pin VDD always rendered normally (1 boundary + 1 text):
    place(pin("VDD", layer=RenderTech.m, shape=box((0, 3), (2, 4)), label_pos=(1, 3), direction="inout", use="power"))

@cell(name="top", tech=RenderTech)
def top():
    inst_mx = place(wrap(), x=10, y=20, orient="MX")
    inst_r90 = place(wrap(), x=30, y=0, orient="R90")
    if len(inst_mx.pins["A"]) != 2 or len(inst_mx.pins["VDD"]) != 1:
        fail("unexpected logical pin counts")
    if inst_mx.pins["A"][0].shape != box((10, 19), (11, 20)):
        fail("MX pin transform mismatch: " + repr(inst_mx.pins["A"][0].shape))
    if inst_r90.pins["A"][1].shape != box((29, 3), (30, 4)):
        fail("R90 pin transform mismatch: " + repr(inst_r90.pins["A"][1].shape))

@entry(tech=RenderTech, dbu=nm, grid=nm)
def main():
    place(top())
"#
        )
    };

    // Default render_pin=True emits duplicate physical shapes/text for A (ext: 1/1 + wrap A[0],A[1]: 2/1 + VDD: 1/1 = 4 boundaries, 3 texts).
    let dup = run(&wrapper_prog(false), &[("ext_macro.gds", &ext_macro.gds)], Default::default())
        .unwrap();
    assert_eq!(count_boundaries_and_texts(&dup.gds), (4, 3));

    // render_pin=False keeps external pin A at 1/1 physical geometry/text while host VDD stays 1/1 (total: 2 boundaries, 2 texts).
    let clean =
        run(&wrapper_prog(true), &[("ext_macro.gds", &ext_macro.gds)], Default::default()).unwrap();
    assert_eq!(count_boundaries_and_texts(&clean.gds), (2, 2));

    // Argument & recursive/consistency error checks:
    check(&cell(r#"place(pin("P", layer=T.m, label_pos=(0, 0)), render_pin=1)"#), "E2-2");
    check(&cell(r#"place(pin("P", layer=T.m, label_pos=(0, 0)), render_pin=None)"#), "E2-2");
    check(&cell(r#"place(pin("P", layer=T.m, label_pos=(0, 0)), render_pin="false")"#), "E2-2");
    check(&cell(r#"place(box((0, 0), (1, 1)), layer=T.m, render_pin=False)"#), "E3-8");
    check(
        r#"
@cell(name="sub", tech=T)
def sub():
    place(box((0, 0), (1, 1)), layer=T.m)
@cell(name="top", tech=T)
def top():
    place(sub(), render_pin=False)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
        "E3-8",
    );
    check(
        r#"
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (1, 1)), layer=T.m)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top(), render_pin=False)
"#,
        "E3-8",
    );
    check(&cell(r#"place(pin("P", layer=T.m, label_pos=(0, 0)), x=1)"#), "E8-10");
    check(
        &cell(
            r#"place(pin("P", layer=T.m, label_pos=(0, 0), direction="input"), render_pin=False)
    place(pin("P", layer=T.m, label_pos=(1, 0), direction="output"))"#,
        ),
        "E13-2",
    );
    check(
        r#"
class RecTech(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p: Pin):
        place(pin("INNER", layer=layer(1, 0), label_pos=(0, 0)), render_pin=False)
@cell(name="top", tech=RecTech)
def top():
    place(pin("OUTER", layer=layer(1, 0), label_pos=(0, 0)))
@entry(tech=RecTech, dbu=nm, grid=nm)
def main():
    place(top())
"#,
        "E13-2",
    );
}
