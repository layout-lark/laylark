use laylark_diag::VPath;
use laylark_eval::{
    ArgumentValue as A, Config, Delivery, EvalError, GenerateOptions, SingleCell, ViewStep, deliver,
};
use laylark_evidence::{CheckEvidence, EvalReport, StructureManifest, Value};
use laylark_host::{MemHost, RootKind};
use laylark_testkit::{files_under, read_text, record_equal};

fn frozen_case(dir: &str, file: &str, extras: &[&str]) -> (MemHost, Config) {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    for name in std::iter::once(file).chain(extras.iter().copied()) {
        host.insert_file(
            &VPath::new(root, name).unwrap(),
            read_text(&format!("conformance/{dir}/{name}")).replace("laylark_0_1", "laylark_0_2"),
        )
        .unwrap();
    }
    (host, Config::new(VPath::new(root, file).unwrap()))
}

#[test]
fn related_override_locations() -> std::io::Result<()> {
    let mut reports = vec![];
    let mut cases = 0;
    for (dir, ids) in [
        ("open-pdk-rulings", "o03 o04 o05 o06 o12"),
        ("review-r1", "v01 v02 v03 v04 v05 v06 v09 v10 v11 v13 v15 v17 v24 v25 v26 v28 v29"),
    ] {
        for path in files_under(&format!("conformance/{dir}"), ".lyk") {
            let file = path.rsplit('/').next().unwrap();
            if !ids.split_whitespace().any(|id| file.starts_with(id)) {
                continue;
            }
            let (host, cfg) = frozen_case(dir, file, &[]);
            let d = deliver(&host, &cfg, &Default::default()).unwrap();
            let Err(EvalError::Diagnostic(error)) = &d.outcome else { panic!("{file}") };
            let expected = error
                .related
                .iter()
                .map(|site| {
                    let laylark_diag::Loc::Text(t) = &site.loc else { panic!("{file}") };
                    (t.start.line as u64, t.start.col as u64)
                })
                .collect::<Vec<_>>();
            assert!(!expected.is_empty(), "{file}");
            let rows = d.report.fields()["diagnostics"].as_array().unwrap();
            let sites = rows[0].get("related").and_then(Value::as_array).unwrap_or_default();
            let actual = sites
                .iter()
                .map(|site| {
                    assert_eq!(site.get("file").and_then(Value::as_str), Some(file));
                    (
                        site.get("line").unwrap().as_u64().unwrap(),
                        site.get("col").unwrap().as_u64().unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "{file}");
            reports.extend(d.report.encode());
            cases += 1;
        }
    }
    assert_eq!(cases, 22);
    record_equal!("related.jsonl", &reports)
}

#[test]
fn typed_derived_keys() -> std::io::Result<()> {
    let (host, cfg) = frozen_case("review-r2", "d01-keys.lyk", &["testlib.lyk"]);
    let d = deliver(&host, &cfg, &Default::default()).unwrap();
    let bytes = docs(&d);
    record_equal!(
        "keys.lyk",
        read_text("conformance/review-r2/d01-keys.lyk")
            .replace("laylark_0_1", "laylark_0_2")
            .as_bytes()
    )?;
    record_equal!(
        "testlib.lyk",
        read_text("conformance/review-r2/testlib.lyk")
            .replace("laylark_0_1", "laylark_0_2")
            .as_bytes()
    )?;
    record_equal!("keys.gds", &d.outcome.as_ref().unwrap().gds)?;
    record_equal!("keys.jsonl", &bytes)
}

#[test]
fn delivery_events_survive_failure() {
    use laylark_eval::{Event, deliver_with_events};
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let cfg = Config::new(VPath::new(root, "main.lyk").unwrap());
    for (statement, success) in [("place(top())", true), ("1/0", false)] {
        let src = format!(
            "{HEAD}@cell(name='top',tech=T)\ndef top():pass\n@entry(tech=T,dbu=nm,grid=nm)\ndef main():\n    print(42)\n    int(1.0)\n    {statement}\n"
        );
        host.insert_file(&cfg.entry_path().unwrap(), src).unwrap();
        let mut seen = Vec::new();
        let mut reserved = false;
        let d = deliver_with_events(
            &host,
            &cfg,
            &Default::default(),
            &mut |_| {
                reserved = true;
                true
            },
            &mut |event, warnings| {
                seen.push(match event {
                    Event::Print(s) => s.clone(),
                    Event::Warning(i) => warnings[*i].code.as_str().to_owned(),
                });
            },
        )
        .unwrap();
        assert!(reserved);
        assert_eq!(seen, ["42", "warning:int-from-num"]);
        if success {
            assert_eq!(
                d.outcome.unwrap().evaluation.events,
                [Event::Print("42".into()), Event::Warning(0)]
            );
        } else {
            error_code(&d, "E2-1");
            assert!(d.manifest.is_none() && d.evidence.is_none());
        }
    }
}

#[test]
fn shared_expression() -> std::io::Result<()> {
    let file = "e24-shared-expression.lyk";
    let (host, mut cfg) = frozen_case("checker", file, &[]);
    cfg.limits.memory_bytes = 1 << 20;
    let d = deliver(&host, &cfg, &Default::default()).unwrap();
    let bytes = docs(&d);
    let mut expr = d.evidence.as_ref().unwrap().fields()["connectivity_rules"]
        .get("derive")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .get("expr")
        .unwrap();
    for i in (0..20).rev() {
        assert_eq!(expr.get("op").and_then(Value::as_str), Some("or"));
        let args = expr.get("args").unwrap().as_array().unwrap();
        assert_eq!(args[1].get("expr_ref").and_then(Value::as_u64), Some(i));
        expr = &args[0];
    }
    assert_eq!(expr.get("op").and_then(Value::as_str), Some("not"));
    let used = d.outcome.as_ref().unwrap().evaluation.usage.memory_bytes;
    cfg.limits.memory_bytes = used - 1;
    let failure = match deliver(&host, &cfg, &Default::default()) {
        Err(e) => e,
        Ok(d) => d.outcome.unwrap_err(),
    };
    assert!(matches!(failure, EvalError::Diagnostic(d) if d.code.as_str() == "limit:memory"));
    record_equal!(
        "shared.lyk",
        read_text(&format!("conformance/checker/{file}"))
            .replace("laylark_0_1", "laylark_0_2")
            .as_bytes()
    )?;
    record_equal!("shared.gds", &d.outcome.as_ref().unwrap().gds)?;
    record_equal!("shared.jsonl", &bytes)
}

#[test]
fn expression_references_are_structural_and_local() {
    let src = r#"
x=layer_or(layer_grow(A,1),layer_grow(layer(1,0),1.0))
y=derive_layer("Y",x)
z=derive_layer("Z",x)
class Tech(BaseTech):
    dbu=nm
    grid=nm
    connectivity=connectivity([y,z],derive=[y,z])
@cell(name="top",tech=Tech)
def top():pass
@entry(tech=Tech,dbu=nm,grid=nm)
def main():place(top())
"#;
    let d = job(src, Default::default(), &[]);
    let e = d.evidence.unwrap();
    let rows = e.fields()["connectivity_rules"].get("derive").unwrap().as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let args = row.get("expr").unwrap().get("args").unwrap().as_array().unwrap();
        assert_eq!(args[0].get("op").and_then(Value::as_str), Some("grow"));
        assert_eq!(args[1].get("expr_ref").and_then(Value::as_u64), Some(0));
    }
}

const HEAD: &str = "from __future__ import laylark_0_2\nA=layer(1,0)\nB=layer(2,0)\nclass T(BaseTech):\n    dbu=nm\n    grid=nm\n    connectivity=connectivity([A,B])\n";
const COUNT: &str = r#"
@cell(name="leaf",tech=T)
def leaf():
    b=box((0,0),(2,2))
    place(b,layer=A,net="a")
    place(pin("p",layer=A,label_pos=(0,0)))
    device("q","mos",region=b,params={"k":2})
    g=sel.self(A)
    assert_width(A,1)
    assert_space(g,1)
    assert_enclosure(A,B,0)
    assert_inside_ring(sel.self_devices(),A)
    assert_symmetric(g,("x",1))
    assert_count(g,1,name="one")
    assert_connected("a")
    assert_isolated()
    assert_param_match("ratio",1/3,1/3)
    assert_keepout(A,b,scope="own")
    waiver("review",target="one",max_hits=1)
    if False:
        assert_width(A,2,name="")
@cell(name="TOP",tech=T)
def top():
    p=place(leaf(),x=2)
    waiver("review",cls="width",path=p)
@entry(tech=T,grid=nm,dbu=nm)
def main():
    place(top())
"#;
fn job(src: &str, opts: GenerateOptions, files: &[(&str, &[u8])]) -> Delivery {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = |n| VPath::new(root, n).unwrap();
    let mut cfg = Config::new(path("top.lyk"));
    host.insert_file(&cfg.entry_path().unwrap(), format!("{HEAD}{src}\n")).unwrap();
    for (n, b) in files {
        host.insert_file(&path(n), *b).unwrap();
    }
    if opts.single_cell.is_some() {
        cfg.entry_file.clear();
        cfg.entry_root.clear();
    }
    deliver(&host, &cfg, &opts).unwrap()
}
fn docs(d: &Delivery) -> Vec<u8> {
    let g = d.outcome.as_ref().unwrap();
    let e = d.evidence.as_ref().unwrap();
    let m = d.manifest.as_ref().unwrap();
    let mut hash = laylark_evidence::Md5State::new().unwrap();
    hash.update(&g.gds).unwrap();
    e.verify_gds(hash.finish().unwrap()).unwrap();
    let out = &d.report.fields()["outputs"];
    for (key, md5) in
        [("structure_manifest_md5", m.md5().unwrap()), ("check_evidence_md5", e.md5().unwrap())]
    {
        let mut h = String::new();
        md5.write_hex(&mut h).unwrap();
        assert_eq!(out.get(key).unwrap().as_str(), Some(h.as_str()));
    }
    StructureManifest::decode(&m.encode(), Default::default()).unwrap();
    CheckEvidence::decode(&e.encode(), Default::default()).unwrap();
    EvalReport::decode(&d.report.encode(), Default::default()).unwrap();
    [m.encode(), e.encode(), d.report.encode()].concat()
}
#[test]
fn appendix_e() -> std::io::Result<()> {
    let d = job(COUNT, Default::default(), &[]);
    record_equal!("appendix-e.lyk", format!("{HEAD}{COUNT}\n").as_bytes())?;
    record_equal!("appendix-e.gds", &d.outcome.as_ref().unwrap().gds)?;
    let bytes = docs(&d);
    let e = d.evidence.unwrap();
    let leaf = &e.fields()["generations"].as_array().unwrap()[1];
    assert_eq!(leaf.get("assertions").unwrap().as_array().unwrap().len(), 10);
    assert_eq!(
        leaf.get("unexecuted_assertions").unwrap().as_array().unwrap()[0].get("name"),
        Some(&Value::from(""))
    );
    record_equal!("appendix-e.jsonl", &bytes)
}
#[test]
fn no_partial_delivery() -> std::io::Result<()> {
    let mut reports = vec![];
    for (body, code) in [
        ("assert_width(A,1,name='')", "E16-2"),
        ("waiver('review',target='')", "E16-4"),
        ("assert_width(A,1,name='a')\n    assert_space(A,1,name='a')", "E16-3"),
        ("assert_count(sel.self(A) | sel.self_pins(),1)", "E16-2"),
        ("assert_width(A,place(b,layer=A))", "E3-6"),
    ] {
        let d = job(&COUNT.replace("assert_width(A,1)", body), Default::default(), &[]);
        assert!(
            matches!(&d.outcome,Err(EvalError::Diagnostic(diag)) if diag.code.as_str()==code),
            "{:?}",
            d.outcome.as_ref().err()
        );
        assert!(d.manifest.is_none() && d.evidence.is_none());
        reports.extend(d.report.encode());
    }
    let d = job("fail('loading')", Default::default(), &[]);
    assert_eq!(d.report.fields()["completed"], Value::Bool(false));
    reports.extend(d.report.encode());
    record_equal!("failures.jsonl", &reports)
}
#[test]
fn placement_path() {
    let src = r#"
@cell(name="same",tech=T)
def S(w): place(box((0,0),(w,1)),layer=A)
@cell(name="TOP",tech=T)
def top():
    place(S(1))
    place(S(2))
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(top())
"#;
    let d = job(src, Default::default(), &[]);
    let Err(EvalError::Diagnostic(d)) = d.outcome else { panic!() };
    assert_eq!(d.code.as_str(), "E11-1");
    let Some(laylark_diag::Context::Placement { root, path, .. }) = d.context else { panic!() };
    assert_eq!(root, "TOP");
    assert_eq!(path[0].seq, 1);
}
#[test]
fn configured_inputs() -> std::io::Result<()> {
    let opts = GenerateOptions {
        single_cell: Some(SingleCell {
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
            libname: None,
            units: None,
            gds_header: None,
            netlists: Some(A::Dict(vec![(
                A::String("sch".into()),
                A::Dict(vec![
                    (A::String("path".into()), A::String("main.sp".into())),
                    (A::String("format".into()), A::String("spice".into())),
                ]),
            )])),
            args: vec![
                A::Set(vec![A::Int(2.into()), A::Int(2.into())]),
                A::Layer(1.into(), 0.into()),
                A::Tagged { tags: vec!["int".into()], value: Box::new(A::List(vec![])) },
                A::Netlist {
                    name: "sch".into(),
                    path: vec![ViewStep::Field("subckts".into()), ViewStep::Key("top".into())],
                },
            ],
            kwargs: vec![],
        }),
        ..Default::default()
    };
    let d = job(
        "@cell(name='u',tech=T)\ndef unit(s,l,xs:list[int],sub):\n    print(len(s),sub.subckt)\n    place(box((0,0),(1,1)),layer=l)",
        opts,
        &[("main.sp", b".subckt top a\n.ends\n")],
    );
    let bytes = docs(&d);
    record_equal!("configured.jsonl", &bytes)
}

#[test]
fn cached_subtrees_keep_cold_identities() -> std::io::Result<()> {
    let src = COUNT.replace("place(top())", "place(top())\n    place(top())");
    let cold = job(&src, Default::default(), &[]);
    let hot = job(&src, GenerateOptions { cache: true, ..Default::default() }, &[]);
    assert_eq!(hot.outcome.as_ref().unwrap().cache_hits, 1);
    assert_eq!(
        cold.evidence.as_ref().unwrap().fields()["generations"].as_array().unwrap().len(),
        4
    );
    let bytes = docs(&cold);
    assert_eq!(bytes, docs(&hot));
    record_equal!("cached-delivery.jsonl", &bytes)
}
#[test]
fn external_and_special() -> std::io::Result<()> {
    let library = job(COUNT, Default::default(), &[]).outcome.unwrap().gds;
    let src = r#"
@cell(name="wrapper",tech=T)
def wrapper():
    place(box((0,0),(1,1)),layer=layer(-1,0))
    place(gds_file("a.gds",prefix="M_",layers={(1,0):A}))
    set_bbox(box((0,0),(5,5)))
    set_bbox(box((0,0),(6,6)))
    int(1.0)
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(wrapper())
"#;
    let d = job(src, Default::default(), &[("a.gds", &library)]);
    let fields = d.report.fields();
    let ctx = fields["external_gds"].get("reference_contexts").unwrap().as_array().unwrap();
    assert_eq!(ctx[0].get("used_entries").unwrap().as_array().unwrap().len(), 1);
    let warnings =
        fields["warnings"].get("int_from_num").unwrap().get("items").unwrap().as_array().unwrap();
    assert_eq!(warnings[0].get("gen_id").unwrap().as_str(), Some("gen:0"));
    record_equal!("mount-delivery.jsonl", &docs(&d))
}

#[test]
fn implicit_measurement_grid_replays() -> std::io::Result<()> {
    let src = COUNT
        .replace("place(top())", "place(top())\n    place(top())")
        .replace("g=sel.self", "b.min_width()\n    int(1.0)\n    g=sel.self");
    let options = |cache| GenerateOptions {
        cache,
        measurement_default: Some((1.into(), "ceil".into())),
        ..Default::default()
    };
    let cold = job(&src, options(false), &[]);
    let hot = job(&src, options(true), &[]);
    let bytes = docs(&cold);
    assert_eq!(bytes, docs(&hot));
    let modes = &cold.report.fields()["modes"];
    assert_eq!(modes.get("lenient").unwrap().get("events").unwrap().as_array().unwrap().len(), 2);
    record_equal!("measurements.jsonl", &bytes)
}

#[test]
fn trials_and_aborted_sites() -> std::io::Result<()> {
    let src = COUNT.replace("place(top())", "place(top())\n    unused = leaf()");
    let d = job(&src, GenerateOptions { cache: true, ..Default::default() }, &[]);
    let bytes = docs(&d);
    let report = d.report.fields();
    let trials = report["trial_generations"].as_array().unwrap();
    assert_eq!(trials[0].get("gen_id").unwrap().as_str(), Some("trial:3"));
    let sites =
        report["unexecuted_assertions"].get("entry_root_items").unwrap().as_array().unwrap();
    assert_eq!(sites.len(), 2);
    assert_eq!(sites[1].get("gen_id").unwrap().as_str(), Some("trial:3"));
    record_equal!("trials.jsonl", &bytes)?;
    let src = COUNT.replace("g=sel.self(A)", "g=1/0");
    let d = job(&src, Default::default(), &[]);
    let report = d.report.fields();
    let sites =
        report["unexecuted_assertions"].get("entry_root_items").unwrap().as_array().unwrap();
    assert_eq!(sites[0].get("gen_id").unwrap().as_str(), Some("aborted:0"));
    record_equal!("aborted.jsonl", &d.report.encode())
}

fn probe(body: &str) -> Delivery {
    let body = body.replace('\n', "\n    ");
    job(
        &format!(
            "@cell(name='top',tech=T)\ndef top():\n    {body}\n@entry(tech=T,dbu=nm,grid=nm)\ndef main(): place(top())"
        ),
        Default::default(),
        &[],
    )
}
fn error_code(d: &Delivery, code: &str) {
    let Err(EvalError::Diagnostic(e)) = &d.outcome else { panic!("expected {code}") };
    assert_eq!(e.code.as_str(), code);
}
#[test]
fn selection_equality_and_attempts() {
    for op in ["==", "!="] {
        for expression in ["sel", "sel.self(A)"] {
            error_code(&probe(&format!("s={expression}\nv=s {op} s")), "E2-5");
        }
    }
    let d = probe("assert_width(A,1/0,name='attempted')");
    error_code(&d, "E2-1");
    assert!(
        d.report.fields()["unexecuted_assertions"]
            .get("entry_root_items")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
}
#[test]
fn sites_follow_assignment_order_and_lambda_entry() {
    let d = probe(
        "f=assert_width\ng=f\nf=lambda a,b: None\nif False:\n    f(A,1,name='shadowed')\n    g(A,1,name='chain')\nh=lambda x: assert_width(A,1,name='lambda') if x else None\nh(False)",
    );
    let g = &d.evidence.as_ref().unwrap().fields()["generations"].as_array().unwrap()[0];
    let names = g
        .get("unexecuted_assertions")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.get("name").unwrap().as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["chain", "lambda"]);
}
#[test]
fn connectivity_masks_and_references() {
    for body in [
        "c=connectivity([A],stop={A:[B]})",
        "x=derive_layer('x',chip_bounds()-B)\nc=connectivity([x],derive=[x],stop={x:[A,B]})",
    ] {
        probe(body).outcome.unwrap();
    }
    for body in [
        "c=connectivity([A],stop={A:derive_layer('x',B)})",
        "c=connectivity([A],stop={A:[]})",
        "x=derive_layer('x',A)\ny=derive_layer('y',x)\nc=connectivity([A],derive=[y,x])",
    ] {
        error_code(&probe(body), "E15-1");
    }
}
#[test]
fn repeated_site_conflict_uses_second_placement() {
    let src = r#"
@cell(name="same",tech=T)
def S(w): place(box((0,0),(w,1)),layer=A)
@cell(name="top",tech=T)
def top():
    for w in [1,1,2]: place(S(w))
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(top())
"#;
    for cache in [false, true] {
        let d = job(src, GenerateOptions { cache, ..Default::default() }, &[]);
        error_code(&d, "E11-1");
        let Err(EvalError::Diagnostic(e)) = d.outcome else { panic!() };
        let Some(laylark_diag::Context::Placement { path, .. }) = e.context else { panic!() };
        assert_eq!(path[0].seq, 2);
    }
}

#[test]
fn assertion_device_needs_authorized_leaf() {
    let src = r#"
@cell(name="compare",tech=T)
def compare(x): assert_param_match("q",target_netlist_dev=x)
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"main.sp","format":"spice"}})
def main():
    sub=netlist("sch").subckts["top"]
    place(compare(sub.devices["m1"]))
    place(compare(sub.devices["m2"]))
"#;
    let net = b".subckt top d g s b\nM1 d g s b nmos\nM2 d g s b nmos\n.ends\n";
    for cache in [false, true] {
        for target in ["sub", "sub.devices[\"m1\"]"] {
            let d = job(
                &src.replace("sub.devices[\"m1\"]", target),
                GenerateOptions { cache, ..Default::default() },
                &[("main.sp", net)],
            );
            error_code(&d, "E16-2");
        }
    }
}
#[test]
fn aborted_bbox_warning() {
    let d = probe("set_bbox(box((0,0),(1,1)))\nset_bbox(box((0,0),(2,2)))\nx=1/0");
    error_code(&d, "E2-1");
    let items = d.report.fields()["warnings"]
        .get("bbox_redefined")
        .unwrap()
        .get("items")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].get("gen_id"), Some(&Value::Null));
}
#[test]
fn assertion_payloads_charge_each_occurrence() {
    let cost = |body: &str, calls: &str| {
        let src = format!(
            "@cell(name='C',tech=T)\ndef C():\n    {body}\n@entry(tech=T,dbu=nm,grid=nm)\ndef main():\n    {calls}"
        );
        let d = job(&src, GenerateOptions { cache: true, ..Default::default() }, &[]);
        d.outcome.unwrap().evaluation.usage.memory_bytes
    };
    let delta = |body| cost(body, "place(C())\n    place(C())") - cost(body, "place(C())");
    assert!(delta("assert_width(A,1,name='w')\n    waiver('why',target='w')") > delta("pass"));
}

#[test]
fn uncached_generations_charge_skipped_labels() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let mut cfg = Config::new(VPath::new(root, "top.lyk").unwrap());
    let opts = GenerateOptions { cache: false, ..Default::default() };
    // Move the same UTF-8 bytes from a comment to the label to keep source costs fixed.
    let payload = "界".repeat(1024);
    let source = |label: &str, comment: &str| {
        format!(
            "{HEAD}@cell(name='C',tech=T)
def C():
    if False: assert_width(A,1,name='{label}') # {comment}
@entry(tech=T,dbu=nm,grid=nm)
def main():
    for i in range(8): place(C())
"
        )
    };
    host.insert_file(&cfg.entry_path().unwrap(), source("", &payload)).unwrap();
    let small = laylark_eval::generate(&host, &cfg, &opts).unwrap().evaluation.usage.memory_bytes;
    host.insert_file(&cfg.entry_path().unwrap(), source(&payload, "")).unwrap();
    cfg.limits.memory_bytes = small + 8 * payload.len() as u64 - 1;
    let check = |result| {
        let Err(EvalError::Diagnostic(d)) = result else { panic!("expected a memory abort") };
        assert_eq!(d.code.as_str(), "limit:memory");
        assert_eq!(d.kind, laylark_diag::Kind::ResourceAbort);
    };
    check(laylark_eval::generate(&host, &cfg, &opts));
    check(deliver(&host, &cfg, &opts).unwrap().outcome);
    cfg.limits.memory_bytes += 1;
    laylark_eval::generate(&host, &cfg, &opts).unwrap();
    cfg.limits.memory_bytes = Config::default().limits.memory_bytes;
    let measured =
        deliver(&host, &cfg, &opts).unwrap().outcome.unwrap().evaluation.usage.memory_bytes;
    cfg.limits.memory_bytes = measured;
    let delivered = deliver(&host, &cfg, &opts).unwrap();
    assert_eq!(delivered.outcome.unwrap().evaluation.usage.memory_bytes, measured);
}

#[test]
fn evidence_fixtures() -> std::io::Result<()> {
    let seed = probe("pass").outcome.unwrap().gds;
    let flatten = r#"
@cell(name="leaf",tech=T)
def leaf():
    place(box((0,0),(1,1)),layer=A)
    place(path([(0,0),(1,1),(3,1)],width=1),layer=A)
@cell(name="middle",tech=T)
def middle(): place(leaf(),x=1,flatten=True)
@cell(name="TOP",tech=T)
def top(): place(middle(),x=2,flatten=True)
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(top())
"#;
    let net = r#"
@cell(name="TOP",tech=T)
def top(): pass
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"main.sp","format":"spice"}})
def main(): place(top())
"#;
    let mount = r#"
@cell(name="wrapped",tech=T)
def wrapper(): place(gds_file("seed.gds",prefix="M_"))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(wrapper())
    place(wrapper())
    place(gds_file("seed.gds",root="top",prefix="M_"))
"#;
    let files: [(&str, &[u8]); 4] = [
        ("main.sp", b".include \"sub/a.sp\"\n.include \"./b.sp\"\n"),
        ("sub/a.sp", b".include \"leaf.sp\"\n.subckt a x\n.ends\n"),
        ("sub/leaf.sp", b".subckt leaf x\n.ends\n"),
        ("b.sp", b".subckt b x\n.ends\n"),
    ];
    record_equal!("seed.gds", &seed)?;
    for (file, bytes) in files {
        record_equal!(file.replace('/', "-").as_str(), bytes)?;
    }
    for (name, body, extra) in [
        ("flatten", flatten, &[][..]),
        ("net", net, &files[..]),
        ("mount", mount, &[("seed.gds", seed.as_slice())][..]),
    ] {
        let d = job(body, Default::default(), extra);
        let bytes = docs(&d);
        if name == "flatten" {
            let top = &d.evidence.as_ref().unwrap().fields()["generations"].as_array().unwrap()[0];
            assert_eq!(top.get("opaque_shapes").unwrap().as_array().unwrap().len(), 1);
        }
        if name == "mount" {
            let hot = job(body, GenerateOptions { cache: true, ..Default::default() }, extra);
            assert_eq!(docs(&hot), bytes);
            let contexts = d.report.fields()["external_gds"]
                .get("reference_contexts")
                .unwrap()
                .as_array()
                .unwrap();
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].get("reuse_count").unwrap().as_u64(), Some(2));
        }
        record_equal!(&format!("{name}.lyk"), format!("{HEAD}{body}\n").as_bytes())?;
        record_equal!(&format!("{name}.gds"), &d.outcome.as_ref().unwrap().gds)?;
        record_equal!(&format!("{name}.jsonl"), &bytes)?;
    }
    Ok(())
}
#[test]
fn include_spellings_follow_selected_logical_lines() -> std::io::Result<()> {
    let mut records = Vec::new();
    for (format, main, child) in [
        ("spice", ".include\n$ note\n+ a.sp\n", "a.sp"),
        ("spectre", "include a;b.sp\n", "a;b.sp"),
        ("spectre", "include \\\n// note\na.sp\n", "a.sp"),
        ("spectre", "statistics {\nprocess {\ninclude ignored\n}\n}\ninclude a.sp\n", "a.sp"),
        ("spectre", "s sweep {\ninclude ignored\n}\ninclude a.sp\n", "a.sp"),
        ("spice", ".control\n.include ignored\n.endc\n.include a.sp\n", "a.sp"),
    ] {
        let src = format!(
            r#"
@cell(name="top",tech=T)
def top(): pass
@entry(tech=T,dbu=nm,grid=nm,netlists={{"sch":{{"path":"main.sp","format":"{format}"}}}})
def main(): place(top())
"#
        );
        let d = job(&src, Default::default(), &[("main.sp", main.as_bytes()), (child, b"\n")]);
        let bytes = docs(&d);
        let row =
            &d.evidence.as_ref().unwrap().fields()["netlist_snapshots"].as_array().unwrap()[0];
        let edges = row.get("include_map").unwrap().as_array().unwrap();
        assert_eq!(edges.len(), 1);
        let edge = &edges[0];
        assert_eq!(edge.get("from_file").unwrap().as_str(), Some("main.sp"));
        assert_eq!(edge.get("raw_path").unwrap().as_str(), Some(child));
        assert_eq!(edge.get("resolved_rel_path").unwrap().as_str(), Some(child));
        records.extend(bytes);
    }
    record_equal!("includes.jsonl", &records)
}

#[test]
fn binding_targets_hide_assertion_aliases() {
    for (code, expected) in [
        ("f,g=(lambda a,x,name:None),1\nf(A,1,name='ordinary')", 0),
        ("[g,(h,f)]=[1,(2,lambda a,x,name:None)]\nf(A,1,name='ordinary')", 0),
        (
            "xs=[f(A,1,name='ordinary') for f in [lambda a,x,name:None]]\nif False:\n    f(A,1,name='outer')",
            1,
        ),
        ("for g,f in [(1,lambda a,x,name:None)]:\n    f(A,1,name='ordinary')", 0),
    ] {
        let d = probe(&format!("f=assert_width\n{code}"));
        d.outcome.unwrap();
        let g = &d.evidence.as_ref().unwrap().fields()["generations"].as_array().unwrap()[0];
        let sites = g.get("unexecuted_assertions").unwrap().as_array().unwrap();
        assert_eq!(sites.len(), expected, "{code}");
        if let Some(site) = sites.first() {
            assert_eq!(site.get("name").unwrap().as_str(), Some("outer"))
        }
    }
}

#[test]
fn layer_shorthands_require_derived_operands_and_via_rejects_anonymous_layers() {
    for op in ["|", "&", "-"] {
        error_code(&probe(&format!("x=A {op} B")), "E2-2");
        probe(&format!("x=chip_bounds() {op} B")).outcome.unwrap();
    }
    error_code(&probe("c=connectivity([A,B],connect=[connect(chip_bounds()-B,A,B)])"), "E15-2");
    probe("v=derive_layer('v',chip_bounds()-B)\nc=connectivity([A,B],derive=[v],connect=[connect(v,A,B)])").outcome.unwrap();
}

#[test]
fn derived_layer_offset_methods() {
    probe("x=(chip_bounds()-B).grow(1).shrink(dx=2,dy=1)\nv=derive_layer('v',x)\nc=connectivity([A,B],derive=[v])").outcome.unwrap();
    error_code(&probe("x=chip_bounds().shrink(-1)"), "E15-1");
    error_code(&probe("x=chip_bounds().grow(1, dx=2)"), "E3-8");
}

#[test]
fn low_memory_entry_abort() {
    let mut host = MemHost::new();
    let workspace = host.add_root(RootKind::Workspace, "");
    let mut cfg = Config::new(VPath::new(workspace, "top.lyk").unwrap());
    let source = format!(
        "{HEAD}@cell(name='top',tech=T)\ndef top():pass\n\
         @entry(tech=T,dbu=nm,grid=nm)\ndef main():place(top())\n"
    );
    host.insert_file(&cfg.entry_path().unwrap(), source).unwrap();
    deliver(&host, &cfg, &Default::default()).unwrap().outcome.unwrap();
    for bytes in [10_999, 11_000, 11_001] {
        cfg.limits.memory_bytes = bytes;
        let d = deliver(&host, &cfg, &Default::default()).unwrap();
        let Err(EvalError::Diagnostic(err)) = d.outcome else { panic!("expected memory abort") };
        assert_eq!(err.kind, laylark_diag::Kind::ResourceAbort);
        assert_eq!(err.code.as_str(), "limit:memory");
        assert!(err.loc.is_some());
        let fields = d.report.fields();
        assert_eq!(fields["status"].as_str(), Some("resource_abort"));
        let diag = &fields["diagnostics"].as_array().unwrap()[0];
        assert_eq!(diag.get("code").and_then(Value::as_str), Some("limit:memory"));
        assert_eq!(diag.get("loc").unwrap().get("file").and_then(Value::as_str), Some("top.lyk"));
    }
}

#[test]
fn rejected_blocker_reservation_preserves_resource_abort() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let mut cfg = Config::new(VPath::new(root, "top.lyk").unwrap());
    let source = format!(
        "{HEAD}v=connect(A,A,B,stop=[B])
@cell(name='top',tech=T)
def top():pass
@entry(tech=T,dbu=nm,grid=nm)
def main():place(top())
"
    );
    host.insert_file(&cfg.entry_path().unwrap(), source).unwrap();
    // Derive the failing ceiling from the allocation trace, independent of
    // the surrounding prelude, module and expression charges.
    let mut sizes = Vec::new();
    laylark_eval::generate_with_events(
        &host,
        &cfg,
        &Default::default(),
        &mut |u| {
            sizes.push(u.memory_bytes);
            true
        },
        &mut |_, _| {},
    )
    .unwrap();
    let mut checked = 0;
    for pair in sizes.windows(2).filter(|p| p[1] - p[0] == 32) {
        cfg.limits.memory_bytes = pair[1] - 1;
        let Err(EvalError::Diagnostic(d)) =
            laylark_eval::generate(&host, &cfg, &Default::default())
        else {
            panic!()
        };
        assert_eq!(d.code.as_str(), "limit:memory");
        assert_eq!(d.kind, laylark_diag::Kind::ResourceAbort);
        checked += 1;
    }
    assert!(checked > 0);
}

#[test]
fn rejected_bbox_does_not_publish_a_warning() -> std::io::Result<()> {
    let d = probe("set_bbox(box((0,0),(1,1)))\nset_bbox(box((0,0),(0,1)))");
    error_code(&d, "E13-2");
    assert_eq!(d.report.fields()["completed"], Value::Bool(false));
    let warnings = d.report.fields()["warnings"]
        .get("bbox_redefined")
        .unwrap()
        .get("items")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(warnings.is_empty());
    record_equal!("rejected-box.jsonl", &d.report.encode())
}

#[test]
fn assert_area_and_render_pin_evidence_schema_and_validation() {
    let ok = probe(
        r#"place(box((0,0),(3,3)),layer=A)
place(pin("p_unrendered",layer=A,shape=box((0,0),(1,1)),label_pos=(0,0)),render_pin=False)
place(pin("p_rendered",layer=A,shape=box((1,1),(2,2)),label_pos=(1,1)),render_pin=True)
assert_area(A,min_area=4)
assert_area(A,None,20)
assert_area(A,min_area=0,max_area=10,window=box((0,0),(2,2)))
assert_area(sel.self(A),2,12,name="area_sel",expect=1)
waiver("area review",cls="area",params={"target":A,"min_area":4,"max_area":10},region=box((0,0),(2,2)))"#,
    );
    ok.outcome.unwrap();
    let ev = ok.evidence.unwrap();
    let gens = ev.fields()["generations"].as_array().unwrap();
    let leaf = gens
        .iter()
        .find(|g| g.get("pins").and_then(Value::as_array).is_some_and(|p| p.len() == 2))
        .expect("leaf generation");
    let pins = leaf.get("pins").unwrap().as_array().unwrap();
    assert_eq!(pins[0].get("pin_name").and_then(Value::as_str), Some("p_unrendered"));
    assert_eq!(pins[0].get("rendered"), Some(&Value::Bool(false)));
    assert_eq!(pins[0].get("rendered_layers").unwrap().as_array().unwrap().len(), 0);
    assert_eq!(pins[1].get("pin_name").and_then(Value::as_str), Some("p_rendered"));
    assert_eq!(pins[1].get("rendered"), None);

    for bad_body in [
        "assert_area(A)",
        "assert_area(A, None, None)",
        "assert_area(A, min_area=-1)",
        "assert_area(A, max_area=0)",
        "assert_area(A, max_area=-2)",
        "assert_area(A, min_area=10, max_area=5)",
        "assert_area(sel.self(A), min_area=4, window=box((0,0),(2,2)))",
        "assert_area(sel.self_pins(), min_area=4)",
        "assert_area(123, min_area=4)",
    ] {
        error_code(&probe(bad_body), "E16-2");
    }
    error_code(&probe("assert_area(A, 1, 2, box((0,0),(1,1)))"), "E3-8");
    for bad_waiver in [
        r#"waiver("bad",cls="area",params={"min_area":10,"max_area":5},region=box((0,0),(2,2)))"#,
        r#"waiver("bad",cls="area",params={"min_area":-1},region=box((0,0),(2,2)))"#,
        r#"waiver("bad",cls="area",params={"max_area":0},region=box((0,0),(2,2)))"#,
        r#"waiver("bad",cls="area",params={"min_area":None},region=box((0,0),(2,2)))"#,
    ] {
        error_code(&probe(bad_waiver), "E16-4");
    }
}
