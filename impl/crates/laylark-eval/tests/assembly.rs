//! Cross-root contracts for Laylark 0.2. Fixtures use logical capabilities
//! exclusively so the same cases run under the repository's WASI runner.
use laylark_diag::VPath;
use laylark_eval::{
    ArgumentValue as Arg, Config, Delivery, EvalError, Event, GdsName, GenerateOptions,
    LoadOverride, MountedRoot, NetlistBinding, NetlistOverride, SingleCell, Tech, deliver,
    evaluate,
};
use laylark_evidence::{CheckEvidence, EvalReport, StructureManifest, Value};
use laylark_host::{MemHost, RootKind};
use laylark_num::Num;

const MARK: &str = "from __future__ import laylark_0_2\n";
const TECH: &str = "class T(BaseTech):\n    dbu=nm\n    grid=nm\n";
const TOP: &str = "@cell(tech=T,name='top')\ndef top(): pass\n@entry(tech=T,dbu=nm,grid=nm)\ndef main(): place(top())\n";

fn fixture() -> (MemHost, Config) {
    let mut h = MemHost::new();
    let id = h.add_root(RootKind::Workspace, "design");
    let cfg = Config::new(VPath::new(id, "top.lyk").unwrap());
    (h, cfg)
}
fn root(h: &mut MemHost, c: &mut Config, name: &str) {
    let id = h.add_root(RootKind::Mounted, name);
    c.roots.insert(name.into(), MountedRoot::new(VPath::root_dir(id)));
}
fn mount(c: &mut Config, from: &str, slot: &str, to: &str) {
    c.roots.get_mut(from).unwrap().mounts.insert(slot.into(), to.into());
}
fn put(h: &mut MemHost, c: &Config, root: &str, path: &str, body: &str) {
    h.insert_file(&c.roots[root].host_root.join(path).unwrap(), format!("{MARK}{body}\n")).unwrap();
}
fn main_file(h: &mut MemHost, c: &Config, body: &str) {
    put(h, c, "workspace", "top.lyk", &format!("{TECH}{body}"))
}
fn rule(pattern: &str, template: &str) -> GdsName {
    GdsName { pattern: pattern.into(), template: template.into() }
}
fn redirect(path: &str, name: &str, to: &str, file: &str, symbol: &str) -> LoadOverride {
    LoadOverride {
        caller_root: "workspace".into(),
        caller_file: None,
        from_path: path.into(),
        from_symbol: name.into(),
        to_root: to.into(),
        to_path: file.into(),
        to_symbol: symbol.into(),
    }
}
fn checked(h: &MemHost, c: &Config, o: &GenerateOptions) -> Delivery {
    validated(deliver(h, c, o).unwrap())
}
fn validated(d: Delivery) -> Delivery {
    let limits = Default::default();
    assert_eq!(EvalReport::decode(&d.report.encode(), limits).unwrap(), d.report);
    assert_eq!(d.report.fields()["schema_version"].as_str(), Some("0.2"));
    if let Ok(g) = &d.outcome {
        let m = d.manifest.as_ref().unwrap();
        let e = d.evidence.as_ref().unwrap();
        assert_eq!(m.fields()["schema_version"].as_str(), Some("0.2"));
        assert_eq!(e.fields()["schema_version"].as_str(), Some("0.2"));
        assert_eq!(CheckEvidence::decode(&e.encode(), limits).unwrap(), *e);
        assert_eq!(StructureManifest::decode(&m.encode(), limits).unwrap(), *m);
        assert!(!g.gds.is_empty());
    } else {
        assert!(d.manifest.is_none() && d.evidence.is_none());
        assert_eq!(
            d.report.fields()["outputs"].get("gds_md5").unwrap().as_str(),
            Some("not_generated")
        );
    }
    d
}
fn run(h: &MemHost, c: &Config) -> Delivery {
    checked(h, c, &GenerateOptions { cache: true, ..Default::default() })
}
fn err(d: &Delivery, code: &str) {
    let Err(EvalError::Diagnostic(e)) = &d.outcome else {
        panic!("expected {code}, got {:?}", d.outcome.as_ref().err())
    };
    assert_eq!(e.code.as_str(), code, "{e:?}");
}
fn preflight(d: &Delivery, code: &str, path: &str, step: u64) {
    err(d, code);
    let report = d.report.fields();
    let ctx = report["diagnostics"].as_array().unwrap()[0].get("execution_context").unwrap();
    assert_eq!(ctx.get("kind").unwrap().as_str(), Some("config_precheck"));
    assert_eq!(
        ctx.get("stage").unwrap().as_str(),
        Some(if step == 1 { "assembly" } else { "netlist_map" })
    );
    assert_eq!(ctx.get("step").unwrap().as_u64(), Some(step));
    assert_eq!(ctx.get("json_pointer").unwrap().as_str(), Some(path));
    assert_eq!(ctx.get("placement_path").unwrap().as_str(), Some("not_applicable"));
    if step == 1 {
        assert_eq!(
            report["inputs"].get("bound_tech_impl").unwrap().as_str(),
            Some("not_applicable")
        );
        assert!(report["inputs"].get("sources").unwrap().as_array().unwrap().is_empty());
    }
}

#[test]
fn preflight_precedes_source_and_checks_unused_inputs() {
    let (mut h, mut c) = fixture();
    preflight(&run(&h, &c), "E4-10", "/entry_file", 1);
    main_file(&mut h, &c, "!");
    root(&mut h, &mut c, "unused");
    mount(&mut c, "unused", "~/bad", "workspace");
    preflight(&run(&h, &c), "E4-10", "/roots/unused/mounts/~0~1bad", 1);
    let unused = c.roots.get_mut("unused").unwrap();
    unused.mounts.clear();
    unused.gds_names = vec![rule("*", "{bad}"), rule("*", "{name}")];
    preflight(&run(&h, &c), "E4-10", "/roots/unused/gds_names/1/pattern", 1);
    c.roots.get_mut("unused").unwrap().gds_names.pop();
    preflight(&run(&h, &c), "E11-5", "/roots/unused/gds_names/0/template", 1);
    c.roots.get_mut("unused").unwrap().gds_names.clear();
    for (path, name, field) in [
        ("_p/a.lyk", "X", "to_path"),
        ("a.lyk", "class", "to_symbol"),
        ("a.lyk", "_X", "to_symbol"),
        ("a.lyk", "foo/bar", "to_symbol"),
    ] {
        c.load_overrides = vec![redirect("x.lyk", "Y", "unused", path, name)];
        preflight(&run(&h, &c), "E4-10", &format!("/load_overrides/0/{field}"), 1);
    }
    c.load_overrides = vec![
        redirect("sub/../a.lyk", "A", "unused", "x.lyk", "X"),
        redirect("./a.lyk", "A", "unused", "y.lyk", "Y"),
    ];
    preflight(&run(&h, &c), "E4-10", "/load_overrides/1", 1);
}
#[test]
fn load_priority_privacy_order_and_versions() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "lib");
    mount(&mut c, "workspace", "lib", "lib");
    for (body, code) in [
        ("x=1/0\nload('/bad.lyk','A')", "E2-1"),
        ("load('@absent/_p.lyk','A')", "E4-9"),
        ("load('@lib/_p.lyk','A')", "E4-2"),
        ("load('@lib/a/../b.lyk','A')", "E4-1"),
        ("load('../bad.lyk','A')", "E4-1"),
        ("load('@lib/missing.lyk','A')", "E4-1"),
        ("load('top.lyk','A')", "E4-5"),
    ] {
        main_file(&mut h, &c, body);
        err(&run(&h, &c), code);
    }
    h.insert_file(
        &c.roots["lib"].host_root.join("old.lyk").unwrap(),
        "from __future__ import laylark_0_1\n!\n",
    )
    .unwrap();
    main_file(&mut h, &c, "load('@lib/old.lyk','A')");
    let rejected = run(&h, &c);
    err(&rejected, "E1-1");
    let files = rejected.report.fields()["inputs"].get("sources").unwrap().as_array().unwrap();
    assert_eq!(files[1].get("lang_version").unwrap().as_str(), Some("0.1"));
    assert_eq!(
        rejected.report.fields()["implementation_defined"]
            .get("supported_lang_versions")
            .unwrap()
            .as_array()
            .unwrap(),
        [Value::from("0.2")]
    );
    main_file(&mut h, &c, "load('@none/_old.lyk','A','B')");
    c.load_overrides.push(redirect("@none/_old.lyk", "A", "lib", "z.lyk", "X"));
    err(&run(&h, &c), "E4-9");
    c.load_overrides.push(redirect("@none/_old.lyk", "B", "lib", "a.lyk", "Y"));
    put(&mut h, &c, "lib", "z.lyk", "x=1/0");
    err(&run(&h, &c), "E2-1");
    put(&mut h, &c, "lib", "z.lyk", "print(1)");
    err(&run(&h, &c), "E4-1");
    put(&mut h, &c, "lib", "a.lyk", "print(2)\nY=42");
    err(&run(&h, &c), "E4-2");
    put(&mut h, &c, "lib", "z.lyk", "print(1)\nX=1");
    let e = evaluate(&h, &c).unwrap();
    assert_eq!(e.events, [Event::Print("1".into()), Event::Print("2".into())]);
}
#[test]
fn local_and_slot_keys_are_disjoint_and_single_hop() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "lib");
    put(&mut h, &c, "lib", "defs.lyk", "X=1\nY=2\nZ=3");
    c.entry_file = "sub/top.lyk".into();
    put(
        &mut h,
        &c,
        "workspace",
        "sub/top.lyk",
        &format!(
            "{TECH}load('../@p/a.lyk',a='A')\nload('@p/a.lyk',b='A')\nload('../absent.lyk',d='A')\nprint(a,b,d)\n{TOP}"
        ),
    );
    c.load_overrides = vec![
        redirect("@p/./a.lyk", "A", "lib", "defs.lyk", "X"),
        redirect("./@p/a.lyk", "A", "lib", "defs.lyk", "Y"),
        redirect("dir/../absent.lyk", "A", "lib", "./defs.lyk", "X"),
        LoadOverride {
            caller_file: Some("./sub/top.lyk".into()),
            ..redirect("absent.lyk", "A", "lib", "defs.lyk", "Z")
        },
        LoadOverride {
            caller_root: "lib".into(),
            ..redirect("defs.lyk", "Z", "lib", "missing.lyk", "W")
        },
    ];
    let d = run(&h, &c);
    assert_eq!(d.outcome.unwrap().evaluation.events, [Event::Print("2 1 3".into())]);
    let rows = d.report.fields()["load_overrides"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[2].get("from_path").unwrap().as_str(), Some("./absent.lyk"));
    assert_eq!(d.report.fields()["inputs"].get("sources").unwrap().as_array().unwrap().len(), 2);
}

#[test]
fn dual_mount_nominal_interfaces_and_concrete_redirect() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "iface_a");
    c.roots.insert("iface_b".into(), c.roots["iface_a"].clone());
    mount(&mut c, "workspace", "a", "iface_a");
    mount(&mut c, "workspace", "b", "iface_b");
    put(
        &mut h,
        &c,
        "iface_a",
        "tech.lyk",
        "@abstract\nclass I(BaseTech): pass\nclass Real(I):\n    dbu=nm\n    grid=nm\n    extra=1",
    );
    let src = r#"load("@a/tech.lyk",A="I",T="Real")
load("@b/tech.lyk",B="I")
@cell(tech=B,name="amp")
def amp(): print(tech().extra)
@cell(tech=T,name="ok")
def ok(): pass
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(ok())"#;
    put(&mut h, &c, "workspace", "top.lyk", src);
    let same = |c: &Config| {
        let p = laylark_eval::load(&h, c).unwrap();
        let m = &p.evaluation().module;
        m.get("A").unwrap().same_class(m.get("B").unwrap())
    };
    assert!(!same(&c));
    err(&run(&h, &c), "E18-4");
    c.load_overrides = vec![redirect("@b/tech.lyk", "I", "iface_a", "tech.lyk", "I")];
    assert!(same(&c));
    run(&h, &c).outcome.unwrap();
    put(&mut h, &c, "workspace", "top.lyk", &src.replace("place(ok())", "place(amp())"));
    err(&run(&h, &c), "E18-12");
    c.load_overrides[0].to_symbol = "Real".into();
    run(&h, &c).outcome.unwrap();
    c.load_overrides[0].to_root = "iface_b".into();
    err(&run(&h, &c), "E18-4");
    put(&mut h, &c, "workspace", "top.lyk", src);
    run(&h, &c).outcome.unwrap();
}

#[test]
fn immutable_authors_and_local_utilities() {
    let (mut h, mut c) = fixture();
    for name in ["A", "B", "C", "D", "util_v1", "util_v2"] {
        root(&mut h, &mut c, name);
    }
    for (lib, iface, util) in [("A", "C", "util_v1"), ("B", "D", "util_v2")] {
        mount(&mut c, "workspace", lib, lib);
        mount(&mut c, lib, "pdk", iface);
        mount(&mut c, lib, "util", util);
        put(&mut h, &c, iface, "tech.lyk", "@abstract\nclass TechX(BaseTech): pass");
        put(
            &mut h,
            &c,
            lib,
            "amp.lyk",
            r#"load("@pdk/tech.lyk","TechX")
load("@util/f.lyk","leaf")
@cell(tech=TechX,name="amp")
def amp(): place(leaf())"#,
        );
        put(
            &mut h,
            &c,
            util,
            "f.lyk",
            &format!("@cell(tech=BaseTech,name='leaf')\ndef leaf(): print('{util}')"),
        );
        c.roots.get_mut(lib).unwrap().gds_names = vec![rule("*", &format!("{lib}_{{name}}"))];
        c.roots.get_mut(util).unwrap().gds_names = vec![rule("*", &format!("{util}_{{name}}"))];
    }
    c.load_overrides.push(LoadOverride {
        caller_root: "B".into(),
        ..redirect("@pdk/tech.lyk", "TechX", "C", "tech.lyk", "TechX")
    });
    mount(&mut c, "workspace", "pdk", "C");
    put(
        &mut h,
        &c,
        "workspace",
        "top.lyk",
        r#"load("@pdk/tech.lyk","TechX")
load("@A/amp.lyk",a="amp")
load("@B/amp.lyk",b="amp")
class T(TechX):
    dbu=nm
    grid=nm
    @cell(name="method")
    def unit(self): pass
@cell(tech=T,name="top")
def top():
    place(a())
    place(b())
    place(a(name="explicit"))
    place(tech().unit())
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"/discarded","format":"old","md5":"wrong","section":"old","roots":["missing"]}})
def main():
    print(netlist("sch").dialect)
    place(top())"#,
    );
    c.roots.get_mut("workspace").unwrap().gds_names = vec![rule("*", "bad"), rule("top", "chip")];
    let ext = VPath::root_dir(h.add_root(RootKind::NetlistSearch, "private-host-root"));
    h.insert_file(&ext.join("main.sp").unwrap(), ".include 'child.sp'\n").unwrap();
    h.insert_file(&ext.join("child.sp").unwrap(), ".subckt top d g s b\n.ends\n").unwrap();
    c.netlist_map.insert(
        "sch".into(),
        NetlistOverride {
            roots: Some(vec![ext]),
            path: "main.sp".into(),
            format: Some("spice".into()),
            ..Default::default()
        },
    );
    let d = run(&h, &c);
    let out = d.outcome.unwrap();
    assert_eq!(
        out.evaluation.events,
        [
            Event::Print("spice".into()),
            Event::Print("util_v1".into()),
            Event::Print("util_v2".into())
        ]
    );
    for name in ["A_amp", "B_amp", "util_v1_leaf", "util_v2_leaf", "explicit", "chip", "method"] {
        assert!(out.structures.iter().any(|s| s == name.as_bytes()), "{name}");
    }
    let report = String::from_utf8(d.report.encode()).unwrap();
    assert!(!report.contains("private-host-root") && !report.contains("/discarded"));
    let snapshots = d.evidence.unwrap().netlist_snapshots(Default::default()).unwrap();
    assert_eq!(snapshots[0].files.len(), 2);
    assert_eq!(snapshots[0].include_map.len(), 1);
    assert_eq!(snapshots[0].section, None);
}

#[test]
fn h2_vectors_and_root_invariance() {
    for (args, digest) in [
        ("kind, w, l, nf, rows, dummy=1, gates='split'", "f3f1ae471e9ab0efab0c34b55b0c3ac8"),
        (
            "kind, w:num, l, nf, rows:list[str], dummy=1, gates='split'",
            "bcbb42744e7e170c42fe67c690a548c3",
        ),
    ] {
        let (mut h, mut c) = fixture();
        root(&mut h, &mut c, "analog_lib");
        c.roots.insert("renamed".into(), c.roots["analog_lib"].clone());
        c.roots.get_mut("renamed").unwrap().label = Some("display".into());
        put(
            &mut h,
            &c,
            "analog_lib",
            "cells/match.lyk",
            &format!(
                r#"@cell(tech=BaseTech,name="match_{{arg_hash()}}")
def MATCH({args}): pass"#
            ),
        );
        main_file(
            &mut h,
            &c,
            r#"load("@lib/cells/match.lyk","MATCH")
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(MATCH("nmos",3,0.5,2,["ABBA","BAAB"]))"#,
        );
        for name in ["analog_lib", "renamed"] {
            mount(&mut c, "workspace", "lib", name);
            let d = run(&h, &c);
            assert_eq!(d.outcome.unwrap().roots, [format!("match_{}", &digest[..12]).into_bytes()]);
            let src = d.manifest.unwrap().fields()["generations"].as_array().unwrap()[0]
                .get("cell_source")
                .unwrap()
                .clone();
            assert_eq!(src.get("root").unwrap().as_str(), Some(name));
        }
    }
}
#[test]
fn cache_observes_target_symbol_and_slot_permutations() {
    let (mut h, mut c) = fixture();
    for (r, x) in [("left", 1), ("right", 2)] {
        root(&mut h, &mut c, r);
        put(&mut h, &c, r, "v.lyk", &format!("A={x}\nB={x}+2"));
    }
    main_file(
        &mut h,
        &c,
        r#"load("@a/v.lyk",a="A")
load("@b/v.lyk",b="A")
load("x.lyk",x="X")
@cell(tech=T,name="result_{a}_{b}_{x}")
def result(): pass
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(result())
    place(result())"#,
    );
    for (l, r, s, name) in [
        ("left", "right", "A", "result_1_2_1"),
        ("right", "left", "A", "result_2_1_1"),
        ("right", "left", "B", "result_2_1_3"),
    ] {
        mount(&mut c, "workspace", "a", l);
        mount(&mut c, "workspace", "b", r);
        c.load_overrides = vec![redirect("x.lyk", "X", "left", "v.lyk", s)];
        let d = run(&h, &c);
        let out = d.outcome.unwrap();
        assert_eq!(out.cache_hits, 1);
        assert_eq!(out.roots, vec![name.as_bytes(); 2]);
    }
}
#[test]
fn waivers_are_lexical_and_persist_resolved_methods() {
    let (mut h, mut c) = fixture();
    for r in ["one", "two"] {
        root(&mut h, &mut c, r);
    }
    let body = r#"load("sub/helper.lyk","register")
@cell(tech=T,name="test")
def test():
    register()
    assert_width(layer(1,0),1,name="width")
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(test())
    place(test())"#;
    main_file(&mut h, &c, body);
    let helper = r#"def register():
    waiver("why",target="width")
    waiver("why",target="test:width")
    waiver("why",target="./top.lyk:test:width")
    waiver("why",target="@via/v.lyk:Process.draw:width")
    waiver("why",target="one:test:width")
    waiver("why",target="one/top.lyk:test:width")"#;
    put(&mut h, &c, "workspace", "sub/helper.lyk", helper);
    err(&run(&h, &c), "E4-9");
    for r in ["one", "two", "patched"] {
        if r == "patched" {
            c.load_overrides.push(LoadOverride {
                caller_file: Some("sub/helper.lyk".into()),
                ..redirect("@via/v.lyk", "Process", "one", "p.lyk", "P")
            });
        } else {
            mount(&mut c, "workspace", "via", r);
        }
        let d = run(&h, &c);
        assert_eq!(d.outcome.unwrap().cache_hits, 1);
        let e = d.evidence.unwrap();
        for g in e.fields()["generations"].as_array().unwrap() {
            let w = g.get("waivers").unwrap().as_array().unwrap();
            assert_eq!(w.len(), 6);
            assert_eq!(
                w[2].get("resolved_target").unwrap().get("file").unwrap().as_str(),
                Some("top.lyk")
            );
            let target = w[3].get("resolved_target").unwrap();
            assert_eq!(
                target.get("root").unwrap().as_str(),
                Some(if r == "patched" { "one" } else { r })
            );
            assert_eq!(
                target.get("cell").unwrap().as_str(),
                Some(if r == "patched" { "P.draw" } else { "Process.draw" })
            );
            assert_eq!(
                w[0].get("loc").unwrap().get("file").unwrap().as_str(),
                Some("sub/helper.lyk")
            );
        }
    }
    main_file(&mut h, &c, &body.replace("name=\"width\"", "name=\"bad@name\""));
    err(&run(&h, &c), "E16-2");
    put(&mut h, &c, "workspace", "sub/helper.lyk", &helper.replace("via/v", "via/_v"));
    err(&run(&h, &c), "E4-2");
}

#[test]
fn absolute_override_names_are_private_even_when_unused_or_bound() {
    let (mut h, mut c) = fixture();
    let root = c.roots["workspace"].host_root.clone();
    h.insert_file(&root.join("bench.sp").unwrap(), ".subckt s a b\nm1 a b a b nch\n.ends\n")
        .unwrap();
    for name in [
        "/home/private209/foo",
        r"D:\private209\foo",
        "D:/private209/foo",
        r"\\server\private209\foo",
        "//server/private209/foo",
    ] {
        c.netlist_map.clear();
        c.netlist_map.insert(
            name.into(),
            NetlistOverride {
                path: "bench.sp".into(),
                format: Some("spice".into()),
                ..Default::default()
            },
        );
        let json = format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2",
            "roots":{{"workspace":{{"path":"."}}}},"entry_root":"workspace","entry_file":"top.lyk",
            "netlist_map":{{{name:?}:{{"path":"bench.sp","format":"spice"}}}}}}"#
        );
        let bound = format!(
            r#"@cell(tech=T,name="top")
def top(): pass
@entry(tech=T,dbu=nm,grid=nm,netlists={{{name:?}:"discarded.sp"}})
def main():
    n=netlist({name:?})
    if n.name != {name:?}: fail("logical name changed")
    s=n.subckts["s"]
    place(top(),subckt=s,devmap={{"dev":s.devices["m1"]}})"#
        );
        for (source, matched) in [(TOP, false), (bound.as_str(), true)] {
            main_file(&mut h, &c, source);
            let raw =
                laylark_eval::deliver_config(&h, json.as_bytes(), &|_| Some(root.clone())).unwrap();
            for d in [run(&h, &c), validated(raw)] {
                d.outcome.unwrap();
                let evidence = d.evidence.unwrap();
                for bytes in [d.report.encode(), evidence.encode(), d.manifest.unwrap().encode()] {
                    assert!(!String::from_utf8(bytes).unwrap().contains("private209"));
                }
                let map = d.report.fields()["netlist_map"].as_object().unwrap();
                assert_eq!(map.len(), 1);
                let alias = map.keys().next().unwrap();
                let inputs = d.report.fields()["inputs"].get("netlists").unwrap();
                assert_eq!(Some(inputs), evidence.fields()["source_inputs"].get("netlists"));
                let snapshots = evidence.netlist_snapshots(Default::default()).unwrap();
                assert_eq!(snapshots.len(), usize::from(matched));
                if matched {
                    assert_eq!(
                        inputs.as_array().unwrap()[0].get("logical_name").unwrap().as_str(),
                        Some(alias.as_str())
                    );
                    assert_eq!(&snapshots[0].logical_name, alias);
                    laylark_netlist::Opened::replay(&snapshots[0], None, Default::default())
                        .unwrap();
                    let binding = evidence.fields()["logical_roots"].as_array().unwrap()[0]
                        .get("top_netlist_binding")
                        .unwrap();
                    let target = binding.get("devmap").unwrap().get("dev").unwrap();
                    assert_eq!(target.get("netlist"), binding.get("netlist_name"));
                    assert_eq!(target.get("netlist").unwrap().as_str(), Some(alias.as_str()));
                }
            }
        }
    }
}

#[test]
fn single_cell_netlist_aliases_avoid_declared_and_unused_names() {
    let (mut h, c) = fixture();
    main_file(&mut h, &c, TOP);
    let root = &c.roots["workspace"].host_root;
    h.insert_file(&root.join("bench.sp").unwrap(), ".subckt sub a b\n.ends\n").unwrap();
    let json = br#"{"schema":"laylark.eval_config","schema_version":"0.2",
      "roots":{"w":{"path":"."}},"single_cell":{
        "root":"w","file":"top.lyk","cell":"top","tech":{"root":"w","file":"top.lyk","class":"T"},
        "dbu":{"num":"1","den":"1","text":"1"},"grid":{"num":"1","den":"1","text":"1"},
        "netlists":{"/private209/a":"old","/private209/b":"bench.sp","[redacted:0]":"bench.sp"},
        "netlist_binding":{"netlist":"/private209/a","subckt":"sub"}},
      "netlist_map":{"/private209/a":{"path":"bench.sp"},"/private209/c":{"path":"unused.sp"},
                     "[redacted:1]":{"path":"other.sp"}}}"#;
    let d = validated(laylark_eval::deliver_config(&h, json, &|_| Some(root.clone())).unwrap());
    d.outcome.unwrap();
    let ev = d.evidence.unwrap();
    for bytes in [d.report.encode(), ev.encode(), d.manifest.unwrap().encode()] {
        assert!(!String::from_utf8(bytes).unwrap().contains("private209"));
    }
    let nets = ev.netlist_snapshots(Default::default()).unwrap();
    assert_eq!(nets.len(), 3);
    assert!(nets.iter().any(|n| n.logical_name == "[redacted:0]"));
    let map = d.report.fields()["netlist_map"].as_object().unwrap();
    assert_eq!(map.len(), 3);
    assert!(map.contains_key("[redacted:1]"));
    assert_eq!(nets.iter().filter(|n| map.contains_key(&n.logical_name)).count(), 1);
    let top = &ev.fields()["logical_roots"].as_array().unwrap()[0];
    let name =
        top.get("top_netlist_binding").unwrap().get("netlist_name").unwrap().as_str().unwrap();
    assert_eq!(map[name].get("path").unwrap().as_str(), Some("bench.sp"));
}

#[test]
fn reported_netlist_paths_are_private_on_errors_and_section_replay() {
    let (mut h, mut c) = fixture();
    let source = TOP.replace("grid=nm)", "grid=nm,netlists={'/private209/sch':'discarded.sp'})");
    main_file(&mut h, &c, &source.replace("'discarded.sp'", "False"));
    let d = run(&h, &c);
    err(&d, "E5-4");
    assert!(!message(&d).contains("private209"));

    main_file(&mut h, &c, &source);
    c.netlist_map.insert(
        "/private209/sch".into(),
        NetlistOverride {
            path: "bench.sp".into(),
            format: Some("spice".into()),
            section: Some("/private209/Corner".into()),
            ..Default::default()
        },
    );
    let path = c.roots["workspace"].host_root.join("bench.sp").unwrap();
    h.insert_file(&path, ".param x=1\n").unwrap();
    let d = run(&h, &c);
    assert!(d.outcome.is_err());
    assert!(!String::from_utf8(d.report.encode()).unwrap().contains("private209"));
    assert!(message(&d).contains("[redacted]"));
    h.insert_file(&path, ".lib /private209/corner\n.param x=1\n.endl\n").unwrap();
    let d = run(&h, &c);
    d.outcome.unwrap();
    assert!(!String::from_utf8(d.report.encode()).unwrap().contains("private209"));
    let snapshot = d.evidence.unwrap().netlist_snapshots(Default::default()).unwrap().remove(0);
    assert_eq!(snapshot.section.as_deref(), Some("/private209/Corner"));
    laylark_netlist::Opened::replay(&snapshot, None, Default::default()).unwrap();
}

#[test]
fn absolute_rename_metadata_is_redacted_without_changing_rule_selection() {
    let (mut h, mut c) = fixture();
    main_file(&mut h, &c, TOP);
    c.roots.get_mut("workspace").unwrap().gds_names = vec![
        rule("/private209/a", r"C:\private209\{name}"),
        rule("//private209/b", "{name}"),
        rule("[redacted:0]", "reserved"),
        rule("top", "chip"),
    ];
    let d = run(&h, &c);
    assert_eq!(d.outcome.unwrap().roots, [b"chip"]);
    for bytes in [d.report.encode(), d.evidence.unwrap().encode(), d.manifest.unwrap().encode()] {
        assert!(!String::from_utf8(bytes).unwrap().contains("private209"));
    }
    c.roots.get_mut("workspace").unwrap().gds_names = vec![rule("top", "/private209/{name}")];
    let d = run(&h, &c);
    err(&d, "E11-3");
    assert!(!String::from_utf8(d.report.encode()).unwrap().contains("private209"));
}

const PRIVATE_PATHS: [&str; 5] = [
    "/home/privateq/a",
    r"D:\privateq\a",
    "D:/privateq/a",
    r"\\server\privateq\a",
    "//server/privateq/a",
];

fn both_deliveries(h: &MemHost, c: &Config, template: &str) -> [Delivery; 2] {
    let mut cfg = c.clone();
    cfg.roots.get_mut("workspace").unwrap().gds_names = vec![rule("top", template)];
    let json = format!(
        r#"{{"schema":"laylark.eval_config","schema_version":"0.2",
        "roots":{{"workspace":{{"path":".","gds_names":[{{"pattern":"top","template":{template:?}}}]}}}},
        "entry_root":"workspace","entry_file":"top.lyk"}}"#
    );
    let resolve = |_: &str| Some(c.roots["workspace"].host_root.clone());
    let raw = laylark_eval::deliver_config(h, json.as_bytes(), &resolve).unwrap();
    [run(h, &cfg), validated(raw)]
}

#[test]
fn trial_names_are_private_in_all_four_warning_groups() {
    let (mut h, c) = fixture();
    main_file(
        &mut h,
        &c,
        r#"M=layer(1,0)
@cell(tech=T,name="top")
def top():
    set_bbox(box((0,0),(5,5)))
    set_bbox(box((0,0),(6,6)))
    int(1.0)
    place(pin("p",layer=M,shape=box((0,0),(4,4)),label_pos=(2,2)))
    place(box((1,1),(3,3)),layer=M.neg)
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(top())"#,
    );
    for template in PRIVATE_PATHS.into_iter().chain(["chip"]) {
        for d in both_deliveries(&h, &c, template) {
            let name = if template == "chip" {
                d.outcome.as_ref().unwrap();
                "chip"
            } else {
                err(&d, "E11-3");
                "[redacted]"
            };
            for group in ["bbox_redefined", "int_from_num", "pin_render_cut", "label_deleted"] {
                let warnings = d.report.fields()["warnings"].get(group).unwrap();
                let items = warnings.get("items").unwrap().as_array().unwrap();
                assert_eq!(items.len(), 1, "{group}");
                assert_eq!(items[0].get("strname"), Some(&Value::logical_bytes(name.as_bytes())));
            }
            assert!(!String::from_utf8(d.report.encode()).unwrap().contains("privateq"));
        }
    }
}

#[test]
fn included_section_errors_redact_both_diagnostic_copies_but_replay_uses_original_bytes() {
    let (mut h, c) = fixture();
    main_file(
        &mut h,
        &c,
        &TOP.replace("grid=nm)", "grid=nm,netlists={'n':{'path':'main.sp','format':'spice'}})"),
    );
    let root = &c.roots["workspace"].host_root;
    let sub = root.join("sub.sp").unwrap();
    for path in PRIVATE_PATHS {
        let main = format!(".lib sub.sp {path}\n");
        h.insert_file(&root.join("main.sp").unwrap(), main.clone()).unwrap();
        let valid = format!(".lib {path}\n.param x=1\n.endl\n");
        for (code, contents) in [
            ("spice:section-not-found", ".lib other\n.endl\n".to_owned()),
            ("spice:unclosed-section", format!(".lib {path}\n")),
            ("spice:duplicate-section", valid.repeat(2)),
            ("spice:section-mismatch", format!(".lib {path}\n.endl other\n")),
        ] {
            h.insert_file(&sub, contents).unwrap();
            for d in both_deliveries(&h, &c, "top") {
                err(&d, code);
                let net =
                    &d.report.fields()["inputs"].get("netlists").unwrap().as_array().unwrap()[0];
                let nested = net.get("diagnostic").unwrap().get("message").unwrap();
                assert_eq!(nested.as_str(), Some(message(&d)));
                let expected = if code == "spice:section-not-found" {
                    "missing section [redacted] in netlist_0/sub.sp"
                } else {
                    "[redacted]"
                };
                assert_eq!(message(&d), expected);
                assert!(!String::from_utf8(d.report.encode()).unwrap().contains("privateq"));
            }
        }
        h.insert_file(&sub, valid.clone()).unwrap();
        for d in both_deliveries(&h, &c, "top") {
            d.outcome.unwrap();
            assert!(!String::from_utf8(d.report.encode()).unwrap().contains("privateq"));
            let snapshot =
                d.evidence.unwrap().netlist_snapshots(Default::default()).unwrap().remove(0);
            assert_eq!(snapshot.files[&(0, "main.sp".into())], main.as_bytes());
            assert_eq!(snapshot.files[&(0, "sub.sp".into())], valid.as_bytes());
            laylark_netlist::Opened::replay(&snapshot, None, Default::default()).unwrap();
        }
    }
}

#[test]
fn missing_section_preserves_the_resolved_virtual_locator() {
    let (mut h, c) = fixture();
    main_file(
        &mut h,
        &c,
        &TOP.replace("grid=nm)", "grid=nm,netlists={'n':{'path':'main.sp','format':'spice'}})"),
    );
    let root = &c.roots["workspace"].host_root;
    for (child, section, expected) in [
        ("child.sp", "' /home/priv209/Corner Files'", "[redacted]"),
        ("foo in netlist_1/corners.lib", "/priv209/tt", "[redacted]"),
        ("child.sp", "corners+/tt", "corners+/tt"),
    ] {
        h.insert_file(&root.join(child).unwrap(), ".param x=1\n").unwrap();
        h.insert_file(&root.join("main.sp").unwrap(), format!(".lib '{child}' {section}\n"))
            .unwrap();
        let expected = format!("missing section {expected} in netlist_0/{child}");
        for d in both_deliveries(&h, &c, "top") {
            err(&d, "spice:section-not-found");
            assert_eq!(message(&d), expected);
            let net = &d.report.fields()["inputs"].get("netlists").unwrap().as_array().unwrap()[0];
            assert_eq!(
                net.get("diagnostic").unwrap().get("message").unwrap().as_str(),
                Some(expected.as_str())
            );
        }
    }
}

#[test]
fn netlist_echoes_mask_quoted_paths_and_keep_relative_names() {
    let (mut h, c) = fixture();
    let source =
        TOP.replace("grid=nm)", "grid=nm,netlists={'n':{'path':'main.sp','format':'spice'}})");
    main_file(&mut h, &c, &source);
    let root = &c.roots["workspace"].host_root;
    let main = root.join("main.sp").unwrap();
    h.insert_file(&root.join("sub.sp").unwrap(), ".param x=1\n").unwrap();
    for (input, expected) in [
        (".lib sub.sp corners/tt\n", "missing section corners/tt in netlist_0/sub.sp"),
        (
            ".lib sub.sp 'C:/Design Files/privateq'\n",
            "missing section [redacted] in netlist_0/sub.sp",
        ),
        (".param x='/privateq/bad'\n", "expected a valid expression near [redacted]"),
    ] {
        h.insert_file(&main, input).unwrap();
        let d = run(&h, &c);
        assert_eq!(message(&d), expected);
        assert!(!String::from_utf8(d.report.encode()).unwrap().contains("privateq"));
    }
    // With no declared dialect the adapter messages are related notes.
    main_file(&mut h, &c, &source.replace(",'format':'spice'", ""));
    h.insert_file(&main, ".lib sub.sp /privateq/a\n").unwrap();
    let d = run(&h, &c);
    err(&d, "E14-7");
    let Err(EvalError::Diagnostic(e)) = d.outcome else { unreachable!() };
    assert!(e.related.iter().any(|s| s.note.contains("missing section [redacted]")));
    assert!(e.related.iter().all(|s| !s.note.contains("privateq")));
}

#[test]
fn netlist_map_is_validated_between_tech_and_netlist_reads() {
    let (mut h, mut c) = fixture();
    c.netlist_map.insert(
        "q~/".into(),
        NetlistOverride { path: "/private/location".into(), ..Default::default() },
    );
    main_file(&mut h, &c, TOP);
    let d = run(&h, &c);
    preflight(&d, "E14-1", "/netlist_map/q~0~1/path", 6);
    assert!(!String::from_utf8(d.report.encode()).unwrap().contains("private"));
    main_file(
        &mut h,
        &c,
        &format!(
            "@abstract\nclass I(BaseTech): pass\n@cell(tech=I,name='other')\ndef other():pass\n{TOP}"
        ),
    );
    err(&run(&h, &c), "E18-4");
    main_file(&mut h, &c, &TOP.replace("place(top())", "netlist('q~/')"));
    c.netlist_map.get_mut("q~/").unwrap().path = "unused.sp".into();
    err(&run(&h, &c), "E14-4");
    c.netlist_map.get_mut("q~/").unwrap().roots =
        Some(vec![c.roots["workspace"].host_root.join("absent").unwrap()]);
    preflight(&run(&h, &c), "E14-1", "/netlist_map/q~0~1/roots/0", 6);
    c.netlist_map.clear();
    main_file(
        &mut h,
        &c,
        &TOP.replace("grid=nm)", "grid=nm, netlists={'x':{'path':'a.sp','roots':['.','bad']}})"),
    );
    h.insert_file(&c.roots["workspace"].host_root.join("a.sp").unwrap(), "\n").unwrap();
    err(&run(&h, &c), "E14-1");
    for caller in ["def helper(): return netlist('x')\n", ""] {
        let action = if caller.is_empty() { "netlist('x')" } else { "helper()" };
        main_file(
            &mut h,
            &c,
            &format!(
                "{caller}{}",
                TOP.replace("grid=nm)", "grid=nm,netlists={'x':'a.sp'})").replace("pass", action)
            ),
        );
        err(&run(&h, &c), "E14-4");
    }
}

#[test]
fn single_cell_binding_is_committed_after_the_body() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "fab");
    c.entry_root.clear();
    c.entry_file.clear();
    put(&mut h, &c, "fab", "process.lyk", &format!("print('tech')\n{TECH}"));
    put(
        &mut h,
        &c,
        "workspace",
        "_unit.lyk",
        "print('unit')\n@cell(tech=BaseTech,name='u')\ndef _unit(): pass",
    );
    h.insert_file(
        &c.roots["workspace"].host_root.join("a.sp").unwrap(),
        ".subckt sub a b\nM1 a b a b nch\n.ends\n",
    )
    .unwrap();
    let mut o = GenerateOptions {
        single_cell: Some(SingleCell {
            root: "workspace".into(),
            file: "_unit.lyk".into(),
            cell: "_unit".into(),
            tech: Tech { root: "fab".into(), file: "process.lyk".into(), class: "T".into() },
            dbu: 1.into(),
            grid: 1.into(),
            args: vec![],
            kwargs: vec![],
            name: Some("unit".into()),
            libname: None,
            units: None,
            gds_header: None,
            netlists: Some(Arg::Dict(vec![(
                Arg::String("sch".into()),
                Arg::String("a.sp".into()),
            )])),
            netlist_binding: Some(NetlistBinding {
                netlist: "sch".into(),
                subckt: "sub".into(),
                ..Default::default()
            }),
        }),
        ..Default::default()
    };
    let d = checked(&h, &c, &o);
    assert_eq!(
        d.outcome.unwrap().evaluation.events,
        [Event::Print("unit".into()), Event::Print("tech".into())]
    );
    let ev = d.evidence.unwrap();
    assert_eq!(ev.fields()["bound_tech_impl"].get("source").unwrap().as_str(), Some("run_config"));
    assert_ne!(
        ev.fields()["logical_roots"].as_array().unwrap()[0].get("top_netlist_binding"),
        Some(&Value::Null)
    );
    let binding = |o: &mut GenerateOptions, key: &str| {
        o.single_cell.as_mut().unwrap().netlist_binding.as_mut().unwrap().subckt = key.into()
    };
    binding(&mut o, "absent");
    err(&checked(&h, &c, &o), "E14-4");
    put(
        &mut h,
        &c,
        "workspace",
        "_unit.lyk",
        "@cell(tech=BaseTech,name='u')\ndef _unit(): fail('body')",
    );
    err(&checked(&h, &c, &o), "E2-9");
    binding(&mut o, "");
    preflight(&checked(&h, &c, &o), "E4-10", "/single_cell/netlist_binding/subckt", 1);
    binding(&mut o, "sub");
    o.single_cell.as_mut().unwrap().tech.class = "_T".into();
    preflight(&checked(&h, &c, &o), "E4-10", "/single_cell/tech/class", 1);
    o.single_cell.as_mut().unwrap().tech.class = "T".into();
    o.single_cell.as_mut().unwrap().netlists = Some(Arg::None);
    preflight(&checked(&h, &c, &o), "E5-4", "/single_cell/netlists", 1);
}
#[test]
fn lenient_events_survive_errors_and_cache_hits() {
    let (mut h, c) = fixture();
    let path = c.roots["workspace"].host_root.join("a.sp").unwrap();
    h.insert_file(
        &path,
        ".subckt t a b\nm1 a b a b nch p='sqrt(2)' q='sqrt(2)+gone' m='ceil(sqrt(2))'\n.ends\n",
    )
    .unwrap();
    let src = r#"@cell(tech=T,name="test")
def test(m):
    print(m.params["p"])
    print(m.count)
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"a.sp","format":"spice"}})
def main():
    m=netlist("sch").subckts["t"].devices["m1"]
    place(test(m))
    place(test(m))"#;
    main_file(&mut h, &c, src);
    err(&run(&h, &c), "E14-6");
    let grid = Num::ratio(1, 10).unwrap();
    let mut o =
        GenerateOptions { cache: true, netlist_rounding: Some(grid.clone()), ..Default::default() };
    let d = checked(&h, &c, &o);
    assert_eq!(d.outcome.unwrap().cache_hits, 1);
    assert_eq!(d.evidence.unwrap().netlist_rounding(Default::default()).unwrap(), Some(grid));
    o.cache = false;
    assert_eq!(d.report, checked(&h, &c, &o).report);
    let events = |r: &EvalReport| {
        r.fields()["modes"]
            .get("lenient")
            .unwrap()
            .get("events")
            .unwrap()
            .as_array()
            .unwrap()
            .to_vec()
    };
    let e = events(&d.report);
    assert_eq!(e.len(), 4);
    assert_eq!(e[0].get("param").unwrap().as_str(), Some("p"));
    assert_eq!(e[0].get("file").unwrap().as_str(), Some("a.sp"));
    assert_eq!(e[0].get("line").unwrap().as_u64(), Some(2));
    assert_eq!(e[0].get("instance_path").unwrap().as_str(), Some("t/m1"));
    assert!(e[0].get("original").is_none());
    main_file(&mut h, &c, &src.replace("params[\"p\"]", "params[\"q\"]"));
    let d = checked(&h, &c, &o);
    err(&d, "E14-6");
    assert_eq!(events(&d.report).len(), 1);
}

#[test]
fn no_reexport_and_private_paths_only_local() {
    let (mut h, mut c) = fixture();
    put(&mut h, &c, "workspace", "_impl.lyk", "X=5\n_secret=7");
    put(&mut h, &c, "workspace", "api.lyk", "load('./_impl.lyk','X')\nY=X");
    for (path, name) in [("api.lyk", "X"), ("_impl.lyk", "_secret"), ("_impl.lyk", "x!")] {
        main_file(&mut h, &c, &format!("load('{path}',v='{name}')"));
        err(&run(&h, &c), "E4-2");
    }
    main_file(&mut h, &c, &format!("load('./api.lyk','Y')\n{TOP}"));
    let d = run(&h, &c);
    d.outcome.unwrap();
    assert_eq!(
        d.report.fields()["inputs"].get("prelude").unwrap().get("md5").unwrap().as_str(),
        Some("7095291bba5ab78d7a3f0021c7bbeb1b")
    );
    assert!(d.report.fields().get("netlist_map").is_none());
    assert!(d.report.fields().get("load_overrides").is_none());
    c.entry_file = ".git/hidden.lyk".into();
    preflight(&run(&h, &c), "E4-10", "/entry_file", 1);
}

#[test]
fn host_paths_are_omitted_from_both_root_inventories() {
    let (mut h, mut c) = fixture();
    main_file(&mut h, &c, TOP);
    for (label, expected) in [
        (r"C:\Users\secret\fab", None),
        ("C:/Users/secret/fab", None),
        ("/home/secret/fab", None),
        (r"\\server\share\secret", None),
        ("//server/share/secret", None),
        ("  c:/secret", None),
        ("util@v1", Some("util@v1")),
        ("lay_a1b2", Some("lay_a1b2")),
        ("PDK interface", Some("PDK interface")),
    ] {
        c.roots.get_mut("workspace").unwrap().label = Some(label.into());
        let d = run(&h, &c);
        d.outcome.unwrap();
        let evidence = d.evidence.unwrap();
        for inputs in [&d.report.fields()["inputs"], &evidence.fields()["source_inputs"]] {
            let root = &inputs.get("roots").unwrap().as_array().unwrap()[0];
            assert_eq!(root.get("label").unwrap(), &expected.map_or(Value::Null, Value::from));
        }
    }
}

#[test]
fn host_paths_in_root_and_mount_keys_are_redacted() {
    let (h, c) = fixture();
    let check = |d: Delivery, pointer: &str| {
        preflight(&d, "E4-10", pointer, 1);
        assert!(!String::from_utf8(d.report.encode()).unwrap().contains("confidential"));
        let Err(EvalError::Diagnostic(e)) = d.outcome else { unreachable!() };
        assert!(!e.message.contains("confidential"));
        assert!(e.extra.is_empty());
    };
    let configured = |roots: String| {
        let json = format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2","roots":{{{roots}}},"entry_root":"workspace","entry_file":"top.lyk"}}"#
        );
        let d = laylark_eval::deliver_config(&h, json.as_bytes(), &|_| None).unwrap();
        EvalReport::decode(&d.report.encode(), Default::default()).unwrap();
        d
    };
    for key in [
        r"D:\confidential\foo",
        "D:/confidential/foo",
        "/confidential/foo",
        r"\\confidential\share\foo",
        "//confidential/share/foo",
    ] {
        let mut direct = c.clone();
        direct.roots.insert(key.into(), c.roots["workspace"].clone());
        check(run(&h, &direct), "/roots/[redacted]");
        check(configured(format!(r#"{key:?}:{{"path":"."}}"#)), "/roots/[redacted]");

        let mut direct = c.clone();
        mount(&mut direct, "workspace", key, "workspace");
        let pointer = "/roots/workspace/mounts/[redacted]";
        check(run(&h, &direct), pointer);
        let roots = format!(r#""workspace":{{"path":".","mounts":{{{key:?}:"workspace"}}}}"#);
        check(configured(roots), pointer);
    }
}

#[test]
fn raw_config_validation_redacts_paths_and_defers_step_six() {
    let (mut h, c) = fixture();
    let resolve =
        |p: &str| (p == "/authorized/location").then(|| c.roots["workspace"].host_root.clone());
    let document = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"w":{"path":"/authorized/location"}},"entry_root":"w","entry_file":"top.lyk"}"#;
    main_file(&mut h, &c, TOP);
    let check = |host: &MemHost, json: &str| {
        let d = laylark_eval::deliver_config(host, json.as_bytes(), &resolve).unwrap();
        let bytes = d.report.encode();
        EvalReport::decode(&bytes, Default::default()).unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains("authorized"));
        d
    };
    check(&h, document).outcome.unwrap();
    for (key, pointer) in
        [(r#""version":"1""#, "version"), (r#""md5":null"#, "md5"), (r#""path":"x""#, "path")]
    {
        let json = document.replace(r#""path":"#, &format!(r#"{key},"path":"#));
        preflight(&check(&h, &json), "E4-10", &format!("/roots/w/{pointer}"), 1);
    }
    let bad = document.replace(
        r#""entry_root":"#,
        r#""netlist_map":{"extra":{"path":"x","invalid":1}},"entry_root":"#,
    );
    preflight(&check(&h, &bad), "E14-1", "/netlist_map/extra/invalid", 6);
    let overrides = document.replace(
        r#""entry_root":"#,
        r#""load_overrides":[{"caller_root":"w","from_path":"x.lyk","from_symbol":"X","to_root":"w","to_path":"y.lyk","to_symbol":"Y","/authorized/location":1}],"entry_root":"#,
    );
    preflight(&check(&h, &overrides), "E4-10", "/load_overrides/0/[redacted]", 1);
    let hidden = bad.replace("extra", "D:/authorized/location").replace("invalid", "bad~/key");
    preflight(&check(&h, &hidden), "E14-1", "/netlist_map/[redacted]/bad~0~1key", 6);
    main_file(&mut h, &c, "x=1/0");
    err(&check(&h, &bad), "E2-1");
    let raw = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"w":{"path":"/authorized/location"}},"single_cell":{"root":"w","file":"top.lyk","cell":"top","tech":{"root":"w","file":"top.lyk","class":"T"},"dbu":{"num":"1","den":"1","text":"1"},"grid":{"num":"1","den":"1","text":"1"}}}"#;
    let invalid =
        raw.replace(r#""cell":"#, r#""netlist_binding":{"netlist":"sch","subckt":false},"cell":"#);
    preflight(&check(&h, &invalid), "E4-10", "/single_cell/netlist_binding/subckt", 1);
    main_file(&mut h, &c, TOP);
    check(&h, raw).outcome.unwrap();
}

#[test]
fn paths_keep_lexical_identity_and_check_every_physical_target() {
    let (mut h, mut c) = fixture();
    let base = c.roots["workspace"].host_root.clone();
    h.insert_file(&base.join("outside.lyk").unwrap(), format!("{MARK}X=42\n")).unwrap();
    h.insert_file(&base.join("lib/main.lyk").unwrap(), format!("{MARK}load('bad.lyk','X')\n"))
        .unwrap();
    h.insert_link(&base.join("lib/bad.lyk").unwrap(), "../outside.lyk").unwrap();
    c.roots.get_mut("workspace").unwrap().host_root = base.join("lib").unwrap();
    c.entry_file = "main.lyk".into();
    err(&run(&h, &c), "E4-1");
    c.entry_file = "bad.lyk".into();
    preflight(&run(&h, &c), "E4-10", "/entry_file", 1);
    c.entry_file = "main.lyk".into();
    put(&mut h, &c, "workspace", "main.lyk", "load('alias.lyk','A')\nload('real.lyk','B')");
    h.insert_link(&base.join("lib/alias.lyk").unwrap(), "real.lyk").unwrap();
    put(&mut h, &c, "workspace", "real.lyk", "A=1\nB=2\nprint('loaded')");
    assert_eq!(evaluate(&h, &c).unwrap().events.len(), 2);
}

#[test]
fn wildcard_order_exact_priority_and_explicit_name() {
    let (mut h, mut c) = fixture();
    main_file(
        &mut h,
        &c,
        r#"@cell(tech=T,name="{s}")
def mk(s): pass
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(mk("abc"))
    place(mk("axc"))
    place(mk("abc",name="explicit"))"#,
    );
    c.roots.get_mut("workspace").unwrap().gds_names =
        vec![rule("a*c", "first_{name}"), rule("*", "second_{name}"), rule("abc", "exact")];
    let d = run(&h, &c);
    assert_eq!(
        d.outcome.unwrap().roots,
        ["exact", "first_axc", "explicit"].map(|s| s.as_bytes().to_vec())
    );
    let m = d.manifest.unwrap();
    assert_eq!(
        m.fields()["generations"].as_array().unwrap()[0]
            .get("effective_gds_names")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn external_roots_with_equal_relative_paths_replay_offline() {
    let (mut h, mut c) = fixture();
    main_file(&mut h, &c, &TOP.replace("grid=nm)", "grid=nm,netlists={'sch':'unused'})"));
    let left = VPath::root_dir(h.add_root(RootKind::NetlistSearch, "left"));
    let right = VPath::root_dir(h.add_root(RootKind::NetlistSearch, "right"));
    h.insert_file(&left.join("main.sp").unwrap(), ".inc left.sp\n.inc right.sp\n").unwrap();
    h.insert_file(&left.join("left.sp").unwrap(), ".inc params.sp\n").unwrap();
    h.insert_file(&right.join("right.sp").unwrap(), ".inc params.sp\n").unwrap();
    h.insert_file(&left.join("params.sp").unwrap(), ".param a=1\n").unwrap();
    h.insert_file(&right.join("params.sp").unwrap(), ".param b=2\n").unwrap();
    c.netlist_map.insert(
        "sch".into(),
        NetlistOverride {
            path: "main.sp".into(),
            format: Some("spice".into()),
            roots: Some(vec![left, right]),
            ..Default::default()
        },
    );
    let d = run(&h, &c);
    d.outcome.unwrap();
    drop(h);
    let snapshot = d.evidence.unwrap().netlist_snapshots(Default::default()).unwrap().remove(0);
    assert_eq!(snapshot.files.len(), 5);
    assert_ne!(snapshot.files[&(0, "params.sp".into())], snapshot.files[&(1, "params.sp".into())]);
    let restored = laylark_netlist::Opened::replay(&snapshot, None, Default::default()).unwrap();
    assert_eq!(restored.h_nl, snapshot.h_nl_md5);
}
#[test]
fn symbol_redirects_close_cycles_only_on_demand() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "other");
    mount(&mut c, "workspace", "s", "other");
    mount(&mut c, "other", "back", "workspace");
    main_file(&mut h, &c, "load('@s/m.lyk','A')");
    put(&mut h, &c, "other", "m.lyk", "load('@back/top.lyk','T')\nA=T");
    let d = run(&h, &c);
    err(&d, "E4-5");
    let Err(EvalError::Diagnostic(e)) = d.outcome else { unreachable!() };
    assert!(e.message.contains("workspace/top.lyk -> other/m.lyk -> workspace/top.lyk"));
    c.load_overrides.push(LoadOverride {
        caller_root: "other".into(),
        ..redirect("@back/top.lyk", "T", "other", "leaf.lyk", "X")
    });
    put(&mut h, &c, "other", "leaf.lyk", "X=42");
    evaluate(&h, &c).unwrap();
}
#[test]
fn label_and_root_ids_are_absent_from_class_argument_hash() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "a");
    c.roots.insert("b".into(), c.roots["a"].clone());
    put(
        &mut h,
        &c,
        "a",
        "defs.lyk",
        r#"class K: pass
@cell(tech=BaseTech,name="hash_{arg_hash()}")
def item(cls): pass"#,
    );
    main_file(
        &mut h,
        &c,
        r#"load("@lib/defs.lyk","K","item")
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(item(K))"#,
    );
    mount(&mut c, "workspace", "lib", "a");
    let a = run(&h, &c);
    mount(&mut c, "workspace", "lib", "b");
    c.roots.get_mut("b").unwrap().label = Some("a different display name".into());
    let b = run(&h, &c);
    assert_eq!(a.outcome.unwrap().roots, b.outcome.unwrap().roots);
    assert_ne!(
        a.evidence.unwrap().fields()["generations"],
        b.evidence.unwrap().fields()["generations"]
    );
}

#[test]
fn missing_effective_netlist_is_reported_before_entry() {
    let (mut h, c) = fixture();
    main_file(
        &mut h,
        &c,
        &TOP.replace("grid=nm)", "grid=nm,netlists={'sch':'absent.sp'})")
            .replace("place(top())", "fail('body')"),
    );
    let d = run(&h, &c);
    err(&d, "E14-1");
    let net = &d.report.fields()["inputs"].get("netlists").unwrap().as_array().unwrap()[0];
    assert_eq!(net.get("status").unwrap().as_str(), Some("read_failed"));
    main_file(&mut h, &c, "n=netlist('sch')");
    err(&run(&h, &c), "E14-4");
}

#[test]
fn rounding_cache_distinguishes_equal_values_from_different_instances() {
    let (mut h, c) = fixture();
    main_file(
        &mut h,
        &c,
        r#"@cell(tech=T,name="unit")
def unit(s): print(s.params["p"])
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"n.sp","format":"spice"}})
def main():
    parent=netlist("sch").subckts["parent"]
    place(unit(parent.instances["x1"]))
    place(unit(parent.instances["x2"]))"#,
    );
    for (p, instances) in
        [("1.4", vec!["parent/x1"]), ("'sqrt(2)'", vec!["parent/x1", "parent/x2"])]
    {
        let file = format!(
            ".subckt unit a p=1\n.ends\n.subckt parent a b\nX1 a unit p='sqrt(2)'\nX2 b unit p={p}\n.ends\n"
        );
        h.insert_file(&c.roots["workspace"].host_root.join("n.sp").unwrap(), file).unwrap();
        let mut options = GenerateOptions {
            netlist_rounding: Some(Num::ratio(1, 10).unwrap()),
            ..Default::default()
        };
        let cold = checked(&h, &c, &options);
        options.cache = true;
        let hot = checked(&h, &c, &options);
        assert_eq!(hot.outcome.unwrap().gds, cold.outcome.unwrap().gds);
        assert_eq!(hot.report, cold.report);
        let events = hot.report.fields()["modes"]
            .get("lenient")
            .unwrap()
            .get("events")
            .unwrap()
            .as_array()
            .unwrap();
        let paths = events
            .iter()
            .map(|v| v.get("instance_path").unwrap().as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(paths, instances);
    }
}

#[test]
fn overlay_reads_follow_original_module_lookup() {
    use laylark_host::Overlay;
    use std::sync::Arc;
    let (mut lower, c) = fixture();
    let (mut upper, _) = fixture();
    put(&mut lower, &c, "workspace", "actual.lyk", "msg='lower'");
    put(&mut upper, &c, "workspace", "actual.lyk", "msg='upper buffer'");
    let base = &c.roots["workspace"].host_root;
    lower.insert_link(&base.join("alias.lyk").unwrap(), "actual.lyk").unwrap();
    main_file(
        &mut lower,
        &c,
        "load('alias.lyk','msg')\nload('actual.lyk',direct='msg')\nprint(msg,direct)",
    );
    let overlay = Overlay::new(Arc::new(upper), Arc::new(lower));
    assert_eq!(evaluate(&overlay, &c).unwrap().events, [Event::Print("lower upper buffer".into())]);
}

fn single_doc(h: &MemHost, c: &Config, fields: &str) -> Delivery {
    let json = r#"{"schema":"laylark.eval_config","schema_version":"0.2",
        "resource_limits":{"steps":1},"roots":{"w":{"path":"."}},"single_cell":{
        "root":"w","file":"top.lyk","cell":"top","tech":{"root":"w","file":"top.lyk","class":"T"},
        "dbu":{"num":"1","den":"1","text":"1"},"grid":{"num":"1","den":"1","text":"1"},FIELDS}}"#
        .replace("FIELDS", fields);
    laylark_eval::deliver_config(h, json.as_bytes(), &|_| {
        Some(c.roots["workspace"].host_root.clone())
    })
    .unwrap()
}
fn message(d: &Delivery) -> &str {
    d.report.fields()["diagnostics"].as_array().unwrap()[0]
        .get("message")
        .unwrap()
        .as_str()
        .unwrap()
}
#[test]
fn assembly_locators_precede_declarations_and_prelude() {
    let (mut h, c) = fixture();
    let missing = single_doc(&h, &c, r#""netlists":null"#);
    preflight(&missing, "E4-10", "/single_cell/file", 1);
    assert!(message(&missing).contains("missing"));
    main_file(&mut h, &c, TOP);
    preflight(&single_doc(&h, &c, r#""netlists":null"#), "E5-4", "/single_cell/netlists", 1);
    let bad = single_doc(&h, &c, r#""gds_header":{"generations":101}"#);
    preflight(&bad, "E5-4", "/single_cell/gds_header/generations", 1);
    assert!(message(&bad).contains("2..99"));
    let valid = single_doc(&h, &c, r#""gds_header":{"generations":2}"#);
    err(&valid, "limit:steps");
}

#[test]
fn precise_preflight_reasons_and_escaped_pointers() {
    let (mut h, c) = fixture();
    main_file(&mut h, &c, TOP);
    let duplicate = single_doc(&h, &c, r#""netlists":{"x~/":"a","x~/":"b"}"#);
    preflight(&duplicate, "E4-10", "/single_cell/netlists/x~0~1", 1);
    assert!(message(&duplicate).contains("duplicate object key"));
    assert!(message(&duplicate).contains("x~0~1"));
    let illegal = single_doc(&h, &c, r#""gds_header":{"fonts":["a","b","c",22]}"#);
    preflight(&illegal, "E5-4", "/single_cell/gds_header/fonts/3", 1);
    let unknown = single_doc(&h, &c, r#""gds_header":{"~a/b":1}"#);
    preflight(&unknown, "E5-4", "/single_cell/gds_header/~0a~1b", 1);
}

#[test]
fn failed_external_include_preserves_inventory_and_hides_host_directories() {
    use laylark_evidence::Md5State;
    let (mut h, mut c) = fixture();
    let dir = c.roots["workspace"].host_root.join("authorized/private/job").unwrap();
    let body = b".include missing.sp\n";
    h.insert_file(&dir.join("main.sp").unwrap(), body).unwrap();
    c.netlist_map.insert(
        "sch".into(),
        NetlistOverride {
            path: "main.sp".into(),
            roots: Some(vec![dir]),
            format: Some("spice".into()),
            ..Default::default()
        },
    );
    main_file(&mut h, &c, &TOP.replace("grid=nm)", "grid=nm,netlists={'sch':'unused'})"));
    let d = run(&h, &c);
    err(&d, "E14-1");
    let raw = String::from_utf8(d.report.encode()).unwrap();
    for s in ["authorized", "private/job", "job/"] {
        assert!(!raw.contains(s), "{raw}");
    }
    let loc = d.report.fields()["diagnostics"].as_array().unwrap()[0].get("loc").unwrap();
    assert_eq!(loc.get("file").unwrap().as_str(), Some("main.sp"));
    let net = &d.report.fields()["inputs"].get("netlists").unwrap().as_array().unwrap()[0];
    assert_eq!(net.get("diagnostic").unwrap().get("loc"), Some(loc));
    let files = net.get("files").unwrap().as_array().unwrap();
    assert_eq!(files.len(), 2);
    let mut state = Md5State::new().unwrap();
    state.update(body).unwrap();
    let mut md5 = String::new();
    state.finish().unwrap().write_hex(&mut md5).unwrap();
    for (file, path, digest) in
        [(&files[0], "main.sp", md5.as_str()), (&files[1], "missing.sp", "read_failed")]
    {
        assert_eq!(file.get("root_index").unwrap().as_u64(), Some(0));
        assert_eq!(file.get("rel_path").unwrap().as_str(), Some(path));
        assert_eq!(file.get("md5").unwrap().as_str(), Some(digest));
    }
    assert_eq!(files[1].get("diagnostic"), net.get("diagnostic"));
}

#[test]
fn lexical_root_controls_both_directions_of_unexecuted_assertion_reporting() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "lib");
    mount(&mut c, "workspace", "lib", "lib");
    mount(&mut c, "lib", "app", "workspace");
    for r in ["lib", "workspace"] {
        put(
            &mut h,
            &c,
            r,
            "helper.lyk",
            &format!("def check():\n    if False: assert_width(layer(1,0),1,name='{r}')"),
        );
    }
    put(
        &mut h,
        &c,
        "lib",
        "cell.lyk",
        "load('@app/helper.lyk','check')\n@cell(tech=BaseTech,name='child')\ndef child(): check()",
    );
    main_file(
        &mut h,
        &c,
        r#"load("@lib/helper.lyk","check")
load("@lib/cell.lyk","child")
@cell(tech=T,name="top")
def top():
    check()
    place(child())
@entry(tech=T,dbu=nm,grid=nm)
def main(): place(top())"#,
    );
    let d = run(&h, &c);
    d.outcome.unwrap();
    let missed = &d.report.fields()["unexecuted_assertions"];
    let items = missed.get("entry_root_items").unwrap().as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].get("name").unwrap().as_str(), Some("workspace"));
    assert_eq!(items[0].get("cell_source").unwrap().get("root").unwrap().as_str(), Some("lib"));
    assert_eq!(items[0].get("loc").unwrap().get("root").unwrap().as_str(), Some("workspace"));
    let summaries = missed.get("other_root_summaries").unwrap().as_array().unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].get("root").unwrap().as_str(), Some("lib"));
    assert_eq!(summaries[0].get("unexecuted_count").unwrap().as_u64(), Some(1));
}

#[test]
fn entry_optional_keywords_reject_explicit_none() {
    let (mut h, c) = fixture();
    for field in ["netlists", "libname", "units", "gds_header"] {
        main_file(&mut h, &c, &TOP.replace("grid=nm)", &format!("grid=nm,{field}=None)")));
        err(&run(&h, &c), "E5-4");
    }
    main_file(&mut h, &c, TOP);
    run(&h, &c).outcome.unwrap();
}

#[test]
fn incompatible_tech_reports_all_nominal_identities() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "analog");
    root(&mut h, &mut c, "foundry");
    mount(&mut c, "workspace", "amp", "analog");
    mount(&mut c, "workspace", "pdk", "foundry");
    put(&mut h, &c, "analog", "iface.lyk", "@abstract\nclass Required(BaseTech): pass");
    put(
        &mut h,
        &c,
        "analog",
        "layout.lyk",
        "load('iface.lyk','Required')\n@cell(name='amp',tech=Required)\ndef Amp(): pass",
    );
    put(&mut h, &c, "foundry", "process.lyk", "class Silicon(BaseTech):\n    dbu=nm\n    grid=nm");
    main_file(
        &mut h,
        &c,
        "load('@amp/layout.lyk','Amp')\nload('@pdk/process.lyk','Silicon')\n@entry(tech=Silicon,dbu=nm,grid=nm)\ndef main(): place(Amp())",
    );
    let d = run(&h, &c);
    err(&d, "E18-4");
    for part in [
        "Amp (analog, layout.lyk)",
        "Required (analog, iface.lyk)",
        "Silicon (foundry, process.lyk)",
    ] {
        assert!(message(&d).contains(part), "{}", message(&d));
    }
}

#[test]
fn unused_override_payloads_consume_config_and_report_memory() {
    let (mut h, c) = fixture();
    main_file(&mut h, &c, TOP);
    let bytes = |c: &Config| run(&h, c).outcome.unwrap().evaluation.usage.memory_bytes;
    let base = bytes(&c);
    for netlist in [true, false] {
        let mut cfg = c.clone();
        for i in 0..4 {
            let path = format!("{}.lyk", "x".repeat(if i == 0 { 8192 } else { 7070 }));
            if netlist {
                cfg.netlist_map
                    .insert(format!("n{i}"), NetlistOverride { path, ..Default::default() });
            } else {
                cfg.load_overrides.push(redirect(
                    "unused.lyk",
                    &format!("X{i}"),
                    "workspace",
                    &path,
                    "X",
                ));
            }
            if i == 0 {
                assert!(bytes(&cfg) >= base + 2 * 8192);
            }
        }
        cfg.limits.memory_bytes = base;
        let d = run(&h, &cfg);
        err(&d, "limit:memory");
        assert_eq!(d.report.fields()["status"].as_str(), Some("resource_abort"));
    }
}

#[test]
fn raw_override_limits_apply_before_payload_copies() {
    let (mut h, c) = fixture();
    main_file(&mut h, &c, TOP);
    let baseline = run(&h, &c).outcome.unwrap().evaluation.usage.memory_bytes;
    let json = r#"{"schema":"laylark.eval_config","schema_version":"0.2",
      "resource_limits":{"memory":LIMIT},"roots":{"w":{"path":"."}},
      "entry_root":"w","entry_file":"top.lyk","netlist_map":{"extra":{"path":"PATH.sp"}}}"#
        .replace("LIMIT", &baseline.to_string())
        .replace("PATH", &"a".repeat(8192));
    let d = laylark_eval::deliver_config(&h, json.as_bytes(), &|_| {
        Some(c.roots["workspace"].host_root.clone())
    })
    .unwrap();
    err(&d, "limit:memory");
    assert_eq!(d.report.fields()["status"].as_str(), Some("resource_abort"));
}

#[test]
fn nested_failure_retains_grant_indices_and_first_read_aliases() {
    let (mut h, mut c) = fixture();
    let a = c.roots["workspace"].host_root.join("private/left").unwrap();
    let b = c.roots["workspace"].host_root.join("private/right").unwrap();
    h.insert_file(&b.join("nested.sp").unwrap(), ".inc missing.sp\n").unwrap();
    h.insert_file(&b.join("other.sp").unwrap(), ".param x=1\n").unwrap();
    h.insert_link(&b.join("first.sp").unwrap(), "other.sp").unwrap();
    h.insert_file(&a.join("main.sp").unwrap(), ".inc first.sp\n.inc nested.sp\n").unwrap();
    c.netlist_map.insert(
        "first".into(),
        NetlistOverride {
            path: "other.sp".into(),
            roots: Some(vec![b.clone()]),
            format: Some("spice".into()),
            ..Default::default()
        },
    );
    c.netlist_map.insert(
        "sch".into(),
        NetlistOverride {
            path: "main.sp".into(),
            roots: Some(vec![a, b]),
            format: Some("spice".into()),
            ..Default::default()
        },
    );
    main_file(
        &mut h,
        &c,
        &TOP.replace("grid=nm)", "grid=nm,netlists={'first':'old','sch':'old'})"),
    );
    let d = run(&h, &c);
    err(&d, "E14-1");
    assert!(!String::from_utf8(d.report.encode()).unwrap().contains("private/"));
    let nets = d.report.fields()["inputs"].get("netlists").unwrap().as_array().unwrap();
    let files = nets[1].get("files").unwrap().as_array().unwrap();
    let rows = files
        .iter()
        .map(|v| {
            (
                v.get("root_index").unwrap().as_u64().unwrap(),
                v.get("rel_path").unwrap().as_str().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(rows, [(0, "main.sp"), (1, "missing.sp"), (1, "nested.sp"), (1, "other.sp")]);
    assert_eq!(
        files[3].get("md5"),
        nets[0].get("files").unwrap().as_array().unwrap()[0].get("md5")
    );
    let loc = nets[1].get("diagnostic").unwrap().get("loc").unwrap();
    assert_eq!(loc.get("root").unwrap().as_str(), Some("netlist_1"));
    assert_eq!(loc.get("file").unwrap().as_str(), Some("nested.sp"));
}

#[test]
fn generated_units_underflow_is_distinct_from_invalid_entry_fields() {
    let (mut h, c) = fixture();
    let tiny = TOP.replace("dbu=nm,grid=nm", "dbu=1/16**62,grid=1/16**62");
    main_file(&mut h, &c, &tiny);
    err(&run(&h, &c), "E10-7");
    main_file(&mut h, &c, &TOP.replace("grid=nm)", "grid=nm,units=(0,0))"));
    err(&run(&h, &c), "E5-4");
}

fn failed_inventory(
    h: &mut MemHost,
    c: &mut Config,
    roots: Vec<VPath>,
) -> Vec<(u64, String, bool)> {
    c.netlist_map.insert(
        "sch".into(),
        NetlistOverride {
            path: "main.sp".into(),
            format: Some("spice".into()),
            roots: Some(roots),
            ..Default::default()
        },
    );
    main_file(h, c, &TOP.replace("grid=nm)", "grid=nm,netlists={'sch':'old'})"));
    let d = run(h, c);
    err(&d, "E14-1");
    let net = &d.report.fields()["inputs"].get("netlists").unwrap().as_array().unwrap()[0];
    net.get("files")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.get("root_index").unwrap().as_u64().unwrap(),
                row.get("rel_path").unwrap().as_str().unwrap().to_owned(),
                row.get("md5").unwrap().as_str() == Some("read_failed"),
            )
        })
        .collect()
}

#[test]
fn cached_include_search_misses_do_not_mask_the_next_failure() {
    let (mut h, mut c) = fixture();
    let a = c.roots["workspace"].host_root.join("left").unwrap();
    let b = c.roots["workspace"].host_root.join("right").unwrap();
    h.insert_dir(&b).unwrap();
    h.insert_file(
        &a.join("main.sp").unwrap(),
        ".inc shared.sp\n.inc sub/nested.sp\n.inc missing.sp\n",
    )
    .unwrap();
    h.insert_file(&a.join("shared.sp").unwrap(), "* shared\n").unwrap();
    h.insert_file(&a.join("sub/nested.sp").unwrap(), ".inc shared.sp\n").unwrap();
    assert_eq!(
        failed_inventory(&mut h, &mut c, vec![a, b]),
        [
            (0, "main.sp".into(), false),
            (0, "missing.sp".into(), true),
            (0, "shared.sp".into(), false),
            (0, "sub/nested.sp".into(), false)
        ]
    );
}

#[test]
fn failed_inventory_deduplicates_physical_search_hits() {
    let (mut h, mut c) = fixture();
    let dir = c.roots["workspace"].host_root.join("nets").unwrap();
    let other = c.roots["workspace"].host_root.join("alias").unwrap();
    let main = dir.join("main.sp").unwrap();
    h.insert_file(&main, ".inc missing.sp\n").unwrap();
    h.insert_hard_link(&other.join("main.sp").unwrap(), &main).unwrap();
    for second in [dir.clone(), other] {
        assert_eq!(
            failed_inventory(&mut h, &mut c, vec![dir.clone(), second]),
            [(0, "main.sp".into(), false), (0, "missing.sp".into(), true)]
        );
    }
}

#[test]
fn gds_header_bytes_report_the_failing_leaf() {
    let (mut h, c) = fixture();
    main_file(&mut h, &c, TOP);
    for (field, path, reason) in [
        (r#""fonts":["a","b",{"bytes_hex":"xx"},"d"]"#, "fonts/2/bytes_hex", "hexadecimal"),
        (r#""reflibs":[{"utf8":"a\u0000b"},"b"]"#, "reflibs/0/utf8", "NUL"),
        (r#""fonts":[{"bytes_hex":"00"},"b","c","d"]"#, "fonts/0/bytes_hex", "NUL"),
        (r#""attrtable":{"bytes_hex":"4100"}"#, "attrtable/bytes_hex", "NUL"),
        (r#""attrtable":{"bytes_hex":"1"}"#, "attrtable/bytes_hex", "even"),
        (r#""fonts":["a","b","c",{"bytes_hex":42}]"#, "fonts/3/bytes_hex", "string"),
    ] {
        let d = single_doc(&h, &c, &format!(r#""gds_header":{{{field}}}"#));
        preflight(&d, "E5-4", &format!("/single_cell/gds_header/{path}"), 1);
        assert!(message(&d).contains(reason), "{}", message(&d));
    }
}

#[test]
fn data_roots_allow_exact_numeric_data_and_reject_code_or_side_effects() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "params");
    root(&mut h, &mut c, "shared_data");
    c.roots.get_mut("params").unwrap().kind = laylark_eval::MountKind::Data;
    c.roots.get_mut("shared_data").unwrap().kind = laylark_eval::MountKind::Data;
    mount(&mut c, "workspace", "params", "params");
    mount(&mut c, "params", "shared", "shared_data");

    put(
        &mut h,
        &c,
        "shared_data",
        "base.lyk",
        r#"BASE_PITCH = 150 * nm
RATIO = num("1/3")
CORNERS = ("tt", "ss", "ff")
"#,
    );
    put(
        &mut h,
        &c,
        "params",
        "spec.lyk",
        r#"load("@shared/base.lyk", "BASE_PITCH", "RATIO", "CORNERS")
WIDTH_UM = BASE_PITCH * 10
META = {"ratio": RATIO, "corners": list(CORNERS), "grid_steps": [i * 2 for i in range(3)]}
FLAGS = set(["lvt", "ulvt"])
"#,
    );
    main_file(
        &mut h,
        &c,
        r#"load("@params/spec.lyk", "WIDTH_UM", "META", "FLAGS")
@cell(tech=T, name="top")
def top():
    if WIDTH_UM != 1.5 or META["ratio"] != num("1/3") or "lvt" not in FLAGS:
        fail("unexpected data values")
    place(box((0, 0), (WIDTH_UM, 1)), layer=layer(1, 0))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    );
    let ok = run(&h, &c);
    ok.outcome.unwrap();

    // Reject @cell, def, class, lambda, geometry/layout builtins, and print/fail inside data root.
    for bad_data in [
        "@cell(tech=BaseTech, name=\"x\")\ndef bad(): pass\nWIDTH_UM=1\nMETA={}\nFLAGS=set([])",
        "def helper(): return 1\nWIDTH_UM=1\nMETA={}\nFLAGS=set([])",
        "class C:\n    x = 1\nWIDTH_UM=1\nMETA={}\nFLAGS=set([])",
        "F = lambda x: x\nWIDTH_UM=1\nMETA={}\nFLAGS=set([])",
        "L = layer(1, 0)\nWIDTH_UM=1\nMETA={}\nFLAGS=set([])",
        "place(box((0, 0), (1, 1)), layer=layer(1, 0))",
        "g = gds_file(\"x.gds\")",
        "assert_width(layer(1, 0), 1)",
        "print(\"side effect\")\nWIDTH_UM=1\nMETA={}\nFLAGS=set([])",
        "WIDTH_UM = num\nMETA={}\nFLAGS=set([])",
    ] {
        put(&mut h, &c, "params", "spec.lyk", bad_data);
        let failed = run(&h, &c);
        err(&failed, "E4-10");
        assert!(message(&failed).contains("data root 'params'"), "{}", message(&failed));
    }

    // Data root cannot load from an executable module root.
    root(&mut h, &mut c, "code_lib");
    put(&mut h, &c, "code_lib", "helper.lyk", "X = 1");
    mount(&mut c, "params", "code", "code_lib");
    put(
        &mut h,
        &c,
        "params",
        "spec.lyk",
        "load(\"@code/helper.lyk\", \"X\")\nWIDTH_UM=X\nMETA={}\nFLAGS=set([])",
    );
    let cross_err = run(&h, &c);
    err(&cross_err, "E4-10");
    assert!(
        message(&cross_err).contains("cannot load from non-data root 'code_lib'"),
        "{}",
        message(&cross_err)
    );
}

#[test]
fn placeholder_maturity_and_override_guards_in_production_mode() {
    let (mut h, mut c) = fixture();
    root(&mut h, &mut c, "flow");
    root(&mut h, &mut c, "mock_pdk");
    root(&mut h, &mut c, "real_pdk");
    c.roots.get_mut("flow").unwrap().allow_overrides = laylark_eval::AllowOverrides::Slots;
    c.roots.get_mut("mock_pdk").unwrap().maturity = laylark_eval::MountMaturity::Placeholder;
    c.roots.get_mut("real_pdk").unwrap().maturity = laylark_eval::MountMaturity::Release;
    mount(&mut c, "workspace", "flow", "flow");
    mount(&mut c, "flow", "pdk", "mock_pdk");

    put(
        &mut h,
        &c,
        "mock_pdk",
        "dev.lyk",
        r#"@cell(tech=BaseTech, name="mock_mos")
def mos():
    place(box((0, 0), (1, 1)), layer=layer(1, 0))
"#,
    );
    put(
        &mut h,
        &c,
        "real_pdk",
        "dev.lyk",
        r#"@cell(tech=BaseTech, name="real_mos")
def mos():
    place(box((0, 0), (2, 2)), layer=layer(1, 0))
"#,
    );
    put(&mut h, &c, "flow", "internal.lyk", "SCALE = 1\n");
    put(
        &mut h,
        &c,
        "flow",
        "amp.lyk",
        r#"load("./internal.lyk", "SCALE")
load("@pdk/dev.lyk", "mos")
@cell(tech=BaseTech, name="amp")
def amp():
    place(mos(), x=SCALE)
"#,
    );
    main_file(
        &mut h,
        &c,
        r#"load("@flow/amp.lyk", "amp")
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(amp())
"#,
    );

    // 1. Non-production build succeeds with placeholder root and records maturity in report.
    let dev = run(&h, &c);
    dev.outcome.unwrap();
    let report_json = String::from_utf8(dev.report.encode()).unwrap();
    assert!(report_json.contains(r#""maturity":"placeholder""#), "{report_json}");

    // 2. Production mode rejects transitive placeholder dependency with full import chain.
    c.production = true;
    let prod_fail = run(&h, &c);
    err(&prod_fail, "E4-10");
    assert!(
        message(&prod_fail).contains("production mode rejects placeholder root 'mock_pdk'")
            && message(&prod_fail)
                .contains("workspace/top.lyk -> flow/amp.lyk -> mock_pdk/dev.lyk"),
        "{}",
        message(&prod_fail)
    );

    // 3. Unauthorized override of internal ./internal.lyk in `allow_overrides = "slots"` root fails.
    c.load_overrides = vec![LoadOverride {
        caller_root: "flow".into(),
        caller_file: None,
        from_path: "./internal.lyk".into(),
        from_symbol: "SCALE".into(),
        to_root: "real_pdk".into(),
        to_path: "dev.lyk".into(),
        to_symbol: "mos".into(),
    }];
    let hijack = run(&h, &c);
    err(&hijack, "E4-10");
    assert!(message(&hijack).contains("unauthorized load_override"), "{}", message(&hijack));

    // 4. Legitimate @pdk slot override to release root succeeds in production mode!
    c.load_overrides = vec![LoadOverride {
        caller_root: "flow".into(),
        caller_file: None,
        from_path: "@pdk/dev.lyk".into(),
        from_symbol: "mos".into(),
        to_root: "real_pdk".into(),
        to_path: "dev.lyk".into(),
        to_symbol: "mos".into(),
    }];
    let prod_ok = run(&h, &c);
    prod_ok.outcome.unwrap();
}
