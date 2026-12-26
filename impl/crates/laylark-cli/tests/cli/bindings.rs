//! E.3 replay must make the same placement-specific comparison as build --check.
use super::{Case, fs};
use laylark_check::{Binding, BindingSource, CheckLevel, Limits, Occurrence, OfflineRequest};
use laylark_evidence::{CheckEvidence, CheckReport, Object, Value};
use laylark_netlist::OpenError;

const PAIR: &str = include_str!("../../../../../conformance/checker/pair.spi");
const HIER: &str = "* hierarchy
.subckt leaf a b width=1u
m1 a b a a mock w=width l=1u
.ends leaf
.subckt pair a b
x2 a b leaf width=2u
.ends pair
";
const E: &str = "out/check-evidence.json";
const G: &str = "out/layout.gds";
const FAIL: &str = "--fail-on=violation,unchecked";

fn design(target: &str, cells: &str, entry: &str) -> String {
    let arg = if target.is_empty() { String::new() } else { format!(", netlist_dev={target}") };
    format!(
        r#"from __future__ import laylark_0_2
class Process(BaseTech):
    dbu = 0.001
    grid = 0.005
@cell(name="child", tech=BaseTech)
def CHILD(sub):
    device("dev", "mos", params={{"w": 1}}{arg})
    assert_param_match("dev", "w", name="width")
{cells}
@entry(tech=Process, dbu=0.001, grid=0.005, netlists={{"sch": {{"path": "pair.spi", "format": "spice"}}}})
def main():
    s = netlist("sch").subckts["pair"]
    {entry}
"#
    )
}

fn states(bytes: &[u8]) -> Vec<String> {
    let doc = CheckReport::decode(bytes, Default::default()).unwrap();
    doc.fields()["tops"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|t| t.get("instances").unwrap().as_array().unwrap())
        .map(|i| i.get("status").unwrap().as_str().unwrap().to_owned())
        .collect()
}

fn build(src: &str, spi: &str, expected: &[&str]) -> Case {
    let c = Case::new();
    fs::write(c.0.join("top.lyk"), src).unwrap();
    for path in ["pair.spi", "other.spi"] {
        fs::write(c.0.join(path), spi).unwrap()
    }
    let code = if expected.iter().all(|s| *s == "satisfied") { 0 } else { 5 };
    c.run(&["build", "top.lyk", "--check", "--check-level=full", "--out-dir", "out", FAIL], code);
    let bytes = fs::read(c.0.join("out/check-report.json")).unwrap();
    assert_eq!(states(&bytes), expected, "{src}");
    for path in ["pair.spi", "other.spi"] {
        fs::remove_file(c.0.join(path)).unwrap()
    }
    c.run(&["assert", G, E, "--check-level=full", "--out", "offline.json", FAIL], code);
    assert_eq!(bytes, fs::read(c.0.join("offline.json")).unwrap());
    c
}

fn object(v: &mut Value) -> &mut Object {
    let Value::Object(o) = v else { panic!("object") };
    o
}
fn rows<'a>(o: &'a mut Object, key: &str) -> &'a mut Vec<Value> {
    let Some(Value::Array(a)) = o.get_mut(key) else { panic!("array") };
    a
}
fn replay(c: &Case, edit: impl FnOnce(&mut Object), expected: &[&str]) {
    let mut fields = CheckEvidence::decode(&fs::read(c.0.join(E)).unwrap(), Default::default())
        .unwrap()
        .into_fields();
    edit(&mut fields);
    let e = CheckEvidence::from_fields(fields, Default::default()).unwrap();
    fs::write(c.0.join("edited.json"), e.encode()).unwrap();
    let code = if expected.iter().all(|s| *s == "satisfied") { 0 } else { 5 };
    c.run(
        &[
            "assert",
            G,
            "edited.json",
            "--check-level=full",
            "--out",
            "replay.json",
            "--force",
            FAIL,
        ],
        code,
    );
    assert_eq!(states(&fs::read(c.0.join("replay.json")).unwrap()), expected);
}

const LOCAL: &str = r#"sub.devices["m1"]"#;
const ROOT: &str = "place(CHILD(s), subckt=s)";
const OVERRIDE: &str = r#"place(CHILD(s), subckt=s, devmap={"dev":s.devices["m2"]})"#;

#[test]
fn entry_overrides_local_and_shared_generation_keeps_distinct_bindings() {
    let c = build(&design(LOCAL, "", OVERRIDE), PAIR, &["violation"]);
    // Reuse one physical generation for two logical roots with different targets.
    replay(
        &c,
        |doc| {
            let roots = rows(doc, "logical_roots");
            let mut other = roots[0].clone();
            let o = object(&mut other);
            o.insert("logical_root_id".into(), "root:1".into());
            let binding = object(o.get_mut("top_netlist_binding").unwrap());
            binding.insert(
                "devmap".into(),
                Value::Object(Object::from([("dev".into(), "m1".into())])),
            );
            roots.push(other);
        },
        &["violation", "satisfied"],
    );
}

#[test]
fn map_names_cross_only_explicit_edges_and_flatten_copies_stay_distinct() {
    let cells = r#"@cell(name="mid", tech=BaseTech)
def MID(sub):
    place(CHILD(sub), devmap={"dev":"alias"})
    place(CHILD(sub), x=4)
@cell(name="top", tech=BaseTech)
def TOP(sub):
    place(MID(sub),devmap={"alias":sub.devices["m2"],"dev":sub.devices["m2"]})"#;
    let c =
        build(&design(LOCAL, cells, "place(TOP(s), subckt=s)"), PAIR, &["violation", "satisfied"]);
    replay(
        &c,
        |doc| {
            let mid = rows(doc, "generations")
                .iter_mut()
                .find(|g| g.get("placements").unwrap().as_array().unwrap().len() == 2)
                .unwrap();
            for (i, p) in rows(object(mid), "placements").iter_mut().enumerate() {
                object(p).insert("place_seq".into(), Value::Integer("0".into()));
                object(p).insert("flatten_copy".into(), Value::Integer(i.to_string()));
            }
        },
        &["violation", "satisfied"],
    );
}

#[test]
fn string_names_and_explicit_selection_never_guess_a_missing_device() {
    for (target, selection, expected) in [
        (r#""M1""#, "", "satisfied"),
        (r#"["m1","missing"]"#, r#""m1""#, "unchecked"),
        (r#"["m1","m2"]"#, r#""pair/m2""#, "unchecked"),
        (r#"["M1","M2"]"#, r#"sub.devices["m2"]"#, "unchecked"),
        (r#"["m1","m2"]"#, r#"sub.devices["m2"]"#, "violation"),
        (r#""missing""#, "", "unchecked"),
        (r#"["m1","m2"]"#, "", "unchecked"),
        (r#"["m1","m2"]"#, r#""m2""#, "violation"),
        (r#"[sub.devices["m1"],sub.devices["m2"]]"#, r#"sub.devices["m2"]"#, "violation"),
        (LOCAL, r#""m2""#, "unchecked"),
    ] {
        let mut src = design(target, "", ROOT);
        if !selection.is_empty() {
            src = src.replace(
                "name=\"width\"",
                &format!("name=\"width\",target_netlist_dev={selection}"),
            );
        }
        build(&src, PAIR, &[expected]);
    }
    build(
        &design(LOCAL, "", &OVERRIDE.replace("s.devices[\"m2\"]", "\"m2\"")),
        PAIR,
        &["violation"],
    );
    let cells = r#"@cell(name="top", tech=BaseTech)
def TOP(sub):
    place(CHILD(sub),devmap={"dev":"m2"})"#;
    build(&design(LOCAL, cells, "place(TOP(s), subckt=s)"), PAIR, &["violation"]);
    build(
        &design(
            "",
            &cells.replace("devmap={\"dev\":\"m2\"}", "inst=sub.devices[\"m1\"]"),
            "place(TOP(s), subckt=s)",
        ),
        PAIR,
        &["satisfied"],
    );
}

#[test]
fn relative_paths_compose_with_instance_and_root_views_only_in_the_same_netlist() {
    let cells = r#"@cell(name="top", tech=BaseTech)
def TOP(sub,leaf):
    place(CHILD(leaf), inst=sub.instances["x2"])"#;
    let entry = r#"place(TOP(s,netlist("sch").subckts["leaf"]), subckt=s)"#;
    let src = design(LOCAL, cells, entry);
    let c = build(&src, HIER, &["violation"]);
    // A detached SPICE reference may use a different case for the same definition.
    replay(
        &c,
        |doc| {
            let child = rows(doc, "generations")
                .iter_mut()
                .find(|g| g.get("devices").and_then(Value::as_array).is_some_and(|d| !d.is_empty()))
                .unwrap();
            let dev = object(&mut rows(object(child), "devices")[0]);
            let target = object(&mut rows(dev, "netlist_dev")[0]);
            target.insert("root_subckt".into(), "LEAF".into());
            target.insert("path".into(), "LEAF/m1".into());
        },
        &["violation"],
    );
    build(&src.replace("CHILD(leaf)", r#"CHILD(sub.instances["x2"])"#), HIER, &["violation"]);
    build(
        &design(
            LOCAL,
            "",
            // The inline E.3 top binding names the definition. It has no
            // bound instance path. Only placement edges carry x2 here.
            r#"place(CHILD(netlist("sch").subckts["leaf"]),subckt=s.instances["x2"])"#,
        ),
        HIER,
        &["satisfied"],
    );
    let other = src
        .replace("netlists={", r#"netlists={"other":{"path":"other.spi","format":"spice"},"#)
        .replace("TOP(s,netlist(\"sch\")", "TOP(s,netlist(\"other\")");
    build(&other, HIER, &["satisfied"]);
    let indexed = src.replace("[\"x2\"]", "[\"x2\"][1]").replace("[\"m1\"]", "[\"m1\"][1]");
    let spi = HIER.replace("x2 a b", "x2<1:0> a b").replace("m1 a b", "m1<1:0> a b");
    for code in [indexed.clone(), indexed.replace("sub.devices[\"m1\"][1]", "\"m1<1>\"")] {
        let c = build(&code, &spi, &["violation"]);
        let report = fs::read_to_string(c.0.join("offline.json")).unwrap();
        assert!(report.contains("pair/x2<1>/m1<1>"));
    }
}

#[test]
fn nested_instances_prefix_each_relative_definition_once() {
    let spi=HIER.replace(".subckt pair a b\nx2 a b leaf width=2u",
        ".subckt mid a b mw=1u\nx1 a b leaf width=mw\n.ends mid\n.subckt pair a b\nx2 a b mid mw=2u");
    let cells = r#"@cell(name="middle",tech=BaseTech)
def MID(mid,leaf):
    place(CHILD(leaf),inst=mid.instances["x1"])
@cell(name="top",tech=BaseTech)
def TOP(sub,mid,leaf):
    place(MID(mid,leaf),inst=sub.instances["x2"])"#;
    let entry =
        r#"place(TOP(s,netlist("sch").subckts["mid"],netlist("sch").subckts["leaf"]),subckt=s)"#;
    for child in ["leaf", r#"mid.instances["x1"]"#] {
        let src = design(LOCAL, cells, entry).replace("CHILD(leaf)", &format!("CHILD({child})"));
        let c = build(&src, &spi, &["violation"]);
        assert!(fs::read_to_string(c.0.join("offline.json")).unwrap().contains("pair/x2/x1/m1"));
    }
}

#[test]
fn mismatched_entry_reference_digest_is_rejected_before_checking() {
    let c = build(&design(LOCAL, "", OVERRIDE), PAIR, &["violation"]);
    let mut doc = CheckEvidence::decode(&fs::read(c.0.join(E)).unwrap(), Default::default())
        .unwrap()
        .into_fields();
    let root = object(&mut rows(&mut doc, "logical_roots")[0]);
    let binding = object(root.get_mut("top_netlist_binding").unwrap());
    binding.insert("h_nl_md5".into(), Value::String("0".repeat(32)));
    reject(&c, doc);
}
fn reject(c: &Case, mut doc: Object) {
    doc.insert("schema".into(), "laylark.check_evidence".into());
    doc.insert("schema_version".into(), "0.2".into());
    fs::write(c.0.join("stale.json"), format!("{:?}", Value::Object(doc))).unwrap();
    let (out, err) = c.run(&["assert", G, "stale.json", "--json", "--out=invalid", "--force"], 4);
    assert!(err.contains("invalid_evidence") && out.contains("invalid_evidence"), "{err}");
    let report = fs::read(c.0.join("invalid")).unwrap();
    CheckReport::decode(&report, Default::default()).unwrap();
}

// A valid but stale v1 entry must never hide the new binding result.
#[test]
fn old_binding_provider_cache_is_a_miss() {
    struct Unbound;
    impl BindingSource for Unbound {
        fn resolve(
            &self,
            _: &[Occurrence],
            _: u64,
            _: &str,
            _: Option<&Value>,
        ) -> Result<Option<Binding<'_>>, OpenError> {
            Ok(None)
        }
    }
    let c = build(&design(LOCAL, "", OVERRIDE), PAIR, &["violation"]);
    let bytes = fs::read(c.0.join(E)).unwrap();
    let gds = fs::read(c.0.join(G)).unwrap();
    let req = OfflineRequest::decode(&bytes, &gds, "root:0", Limits::default()).unwrap();
    let mut identity = String::from("W13/E3-snapshots/1:");
    req.evidence().md5().unwrap().write_hex(&mut identity).unwrap();
    let old = req.cache_key(CheckLevel::Full, b"", b"", identity.as_bytes()).unwrap();
    let (_, entry) = old.evaluate(Some(&Unbound)).unwrap();
    let mut digest = String::new();
    old.digest().write_hex(&mut digest).unwrap();
    fs::create_dir(c.0.join("cache")).unwrap();
    fs::write(c.0.join("cache").join(format!("{digest}.bin")), entry.unwrap()).unwrap();
    for status in ["miss", "hit"] {
        let (out, _) = c.run(
            &[
                "assert",
                G,
                E,
                "--top=root:0",
                "--check-level=full",
                "--cache-dir=cache",
                FAIL,
                "--json",
            ],
            5,
        );
        assert!(out.contains(status) && out.contains(r#""violation":1"#), "{out}");
    }
}

const SAVED: &str = r#"@cell(name="top",tech=BaseTech)
def TOP(top):
    saved = CHILD(top.instances["xdefault"])
    place(saved, inst=top.instances["xdefault"])
    place(saved, x=6, inst=top.instances["xouter"])"#;
const ENTRY: &str = "place(TOP(s),subckt=s)";

fn reused() -> String {
    HIER.replace("x2 a b", "xdefault a b leaf width=1u\nxouter a b")
}

#[test]
fn saved_device_and_selector_follow_each_placement() {
    let spi = reused();
    for target in [LOCAL, r#""m1""#] {
        let src = design(target, SAVED, ENTRY);
        let selected =
            src.replace(r#"name="width""#, r#"name="width", target_netlist_dev=sub.devices["m1"]"#);
        for code in [src, selected] {
            let c = build(&code, &spi, &["satisfied", "violation"]);
            assert!(
                fs::read_to_string(c.0.join("offline.json")).unwrap().contains("pair/xouter/m1")
            );
        }
    }
}

#[test]
fn saved_inner_instance_keeps_its_suffix() {
    let spi = HIER.replace(".subckt pair a b\nx2 a b leaf width=2u",
        ".subckt mid a b mw=1u\nxinner a b leaf width=mw\n.ends mid\n.subckt pair a b\nxdefault a b mid mw=1u\nxouter a b mid mw=2u");
    let cells = r#"@cell(name="mid",tech=BaseTech)
def MID(mid, sub):
    place(CHILD(sub), inst=mid.instances["xinner"])
@cell(name="top",tech=BaseTech)
def TOP(top, sub):
    saved = MID(top.instances["xdefault"], sub)
    place(saved, inst=top.instances["xdefault"])
    place(saved, x=6, inst=top.instances["xouter"])"#;
    let entry = r#"place(TOP(s,netlist("sch").subckts["leaf"]),subckt=s)"#;
    let c = build(&design(LOCAL, cells, entry), &spi, &["satisfied", "violation"]);
    assert!(
        fs::read_to_string(c.0.join("offline.json")).unwrap().contains("pair/xouter/xinner/m1")
    );
}

#[test]
fn explicit_parent_maps_and_unrelated_definitions_stay_in_scope() {
    let cells =
        SAVED.replace("x=6,", r#"x=6,devmap={"dev":top.instances["xdefault"].devices["m1"]},"#);
    build(&design(LOCAL, &cells, ENTRY), &reused(), &["satisfied", "satisfied"]);

    // Only one placement here. Binding the same master to two definitions
    // in the same build would already fail the E11-7 name check.
    let cells = SAVED.replace("    place(saved, inst=top.instances[\"xdefault\"])\n", "");
    let spi = reused()
        .replace(
            ".subckt pair",
            ".subckt other a b width=1u\nm1 a b a a mock w=width l=1u\n.ends other\n.subckt pair",
        )
        .replace("xouter a b leaf", "xouter a b other");
    build(&design(LOCAL, &cells, ENTRY), &spi, &["satisfied"]);
}

#[test]
fn root_name_map_overrides_the_device_declaration() {
    let c = build(&design(LOCAL, "", OVERRIDE), PAIR, &["violation"]);
    for (target, status) in [("m2", "violation"), ("m1", "satisfied"), ("missing", "unchecked")] {
        replay(
            &c,
            |doc| {
                let root = object(&mut rows(doc, "logical_roots")[0]);
                let binding = object(root.get_mut("top_netlist_binding").unwrap());
                object(binding.get_mut("devmap").unwrap()).insert("dev".into(), target.into());
            },
            &[status],
        );
    }
}

#[test]
fn indexed_string_candidates_use_the_typed_selector_identity() {
    let src = design(r#"["m1<0>","m1<1>"]"#, "", ROOT)
        .replace(r#"name="width""#, r#"name="width",target_netlist_dev=sub.devices["m1"][1]"#);
    let spi = PAIR.replace("m1 a b", "m1<1:0> a b").replace("w=1u", "w=2u");
    let c = build(&src, &spi, &["violation"]);
    assert!(fs::read_to_string(c.0.join("offline.json")).unwrap().contains("pair/m1<1>"));
}

#[test]
fn contradictory_selector_path_and_steps_are_rejected() {
    let src = design(r#""m1""#, "", ROOT)
        .replace(r#"name="width""#, r#"name="width",target_netlist_dev=sub.devices["m2"]"#);
    let c = build(&src, PAIR, &["unchecked"]);
    let mut doc = CheckEvidence::decode(&fs::read(c.0.join(E)).unwrap(), Default::default())
        .unwrap()
        .into_fields();
    let g = object(&mut rows(&mut doc, "generations")[0]);
    let assertion = object(&mut rows(g, "assertions")[0]);
    let params = object(assertion.get_mut("params").unwrap());
    object(params.get_mut("target_netlist_dev").unwrap()).insert("path".into(), "pair/m1".into());
    let edited = CheckEvidence::from_fields(doc, Default::default()).unwrap();
    fs::write(c.0.join("bad.json"), edited.encode()).unwrap();
    let (_, err) = c.run(&["assert", G, "bad.json"], 4);
    assert!(err.contains("invalid_evidence"), "{err}");
}

#[test]
fn device_map_keys_are_not_netlist_reference_tags() {
    let mapping = r#"devmap={"kind":"device","steps":"m1","netlist":"m2"}"#;
    let spi = PAIR.replace(".ends", "device a b mock\n.ends");
    for (cells, entry) in [
        (String::new(), format!("place(CHILD(s),subckt=s,{mapping})")),
        (
            format!(
                "@cell(name=\"top\",tech=BaseTech)\ndef TOP(sub):\n    place(CHILD(sub),{mapping})"
            ),
            ENTRY.into(),
        ),
    ] {
        let src = design(LOCAL, &cells, &entry).replace("\"dev\"", "\"netlist\"");
        build(&src, &spi, &["violation"]);
    }
}

#[test]
fn saved_device_aligns_across_definition_and_instance_roots() {
    let spi = reused() + ".subckt root a b\nXA a b pair\n.ends root\n";
    let cells = r#"@cell(name="top",tech=BaseTech)
def TOP(captured,incoming):
    saved = CHILD(captured.instances["xdefault"])
    place(saved, inst=incoming.instances["xdefault"])
    place(saved, x=6, inst=incoming.instances["xouter"])"#;
    for args in ["s,bound", "bound,s"] {
        let entry = format!(
            r#"bound=netlist("sch").subckts["root"].instances["xa"]
    place(TOP({args}),subckt=bound)"#
        );
        let src = design(LOCAL, cells, &entry);
        let c = build(&src, &spi, &["satisfied", "violation"]);
        assert!(fs::read_to_string(c.0.join("offline.json")).unwrap().contains("/xouter/m1"));
    }
}

#[test]
fn root_name_map_requires_one_scalar_or_indexed_device() {
    // Each reader reserves the spelling using its own bus delimiters.
    // Swap them in CDL so a literal m2<1> can coexist with the array.
    for (dialect, spelling, bus) in [("spice", "m2[1]", "m2<1:0>"), ("cdl", "m2<1>", "m2[1:0]")] {
        for (scalar, array) in [(true, true), (true, false), (false, true)] {
            let mut spi = PAIR.replace("m2 a b a a mock w=2u l=1u\n", "");
            if dialect == "cdl" {
                spi.insert_str(0, "*.BUSDELIMITER []\n");
            }
            if scalar {
                spi = spi.replace(".ends", &format!("{spelling} a b a a mock w=2u l=1u\n.ends"));
            }
            if array {
                spi = spi.replace(".ends", &format!("{bus} a b a a mock w=1u l=1u\n.ends"));
            }
            let target = if scalar {
                format!(r#"s.devices["{spelling}"]"#)
            } else {
                r#"s.devices["m2"][1]"#.to_owned()
            };
            let src = design(LOCAL, "", &OVERRIDE.replace(r#"s.devices["m2"]"#, &target))
                .replace("spice", dialect);
            build(&src, &spi, &[if scalar { "violation" } else { "satisfied" }]);
        }
    }
}

#[test]
fn missing_snapshots_do_not_disable_reference_validation() {
    let src = design(r#""m1""#, "", ROOT)
        .replace(r#"name="width""#, r#"name="width",target_netlist_dev=sub.devices["m1"]"#);
    let c = build(&src, PAIR, &["satisfied"]);
    let mut doc = CheckEvidence::decode(&fs::read(c.0.join(E)).unwrap(), Default::default())
        .unwrap()
        .into_fields();
    rows(&mut doc, "netlist_snapshots").clear();
    reject(&c, doc);
}

#[test]
fn attached_scalar_and_element_resolve_by_steps_in_both_orders() {
    let spi = format!(
        "*.BUSDELIMITER <>\n{}",
        PAIR.replace("m2 a b", "m2<1:0> a b a a mock w=1u l=1u\nm2[1] a b")
    );
    let scalar = r#"sub.devices["m2[1]"]"#;
    let element = r#"sub.devices["m2"][1]"#;
    for targets in [format!("[{scalar},{element}]"), format!("[{element},{scalar}]")] {
        let src = design(&targets, "", ROOT).replace("spice", "cdl").replace(
            r#"assert_param_match("dev", "w", name="width")"#,
            &format!(
                r#"assert_param_match("dev", "w", name="scalar", target_netlist_dev={scalar})
    assert_param_match("dev", "w", name="element", target_netlist_dev={element})"#
            ),
        );
        let c = build(&src, &spi, &["violation", "satisfied"]);
        let report = fs::read_to_string(c.0.join("offline.json")).unwrap();
        assert!(report.contains(r#""unit_key":["pair/m2[1]","w"]"#));
    }
}

#[test]
fn conflicting_typed_paths_in_dialect_variants_are_invalid() {
    let c = build(&design(LOCAL, "", ROOT), PAIR, &["satisfied"]);
    for key in ["path", "root_subckt"] {
        let mut doc = CheckEvidence::decode(&fs::read(c.0.join(E)).unwrap(), Default::default())
            .unwrap()
            .into_fields();
        let generation = object(&mut rows(&mut doc, "generations")[0]);
        let dev = object(&mut rows(generation, "devices")[0]);
        let view = &mut rows(dev, "netlist_dev")[0];
        let mut variant = view.clone();
        object(&mut variant).insert(key.into(), "other".into());
        object(view).insert(
            "by_dialect".into(),
            Value::Object([("spice".into(), variant)].into_iter().collect()),
        );
        reject(&c, doc);
    }
}

#[test]
fn detached_scalar_and_element_can_share_a_rendered_path() {
    let c = Case::new();
    let src = design(r#"[sub.devices["m2[1]"], sub.devices["m2"][1]]"#, "", ROOT);
    let spi = PAIR.replace("m2 a b", "m2<1:0> a b a a mock w=1u l=1u\nm2[1] a b");
    fs::write(c.0.join("top.lyk"), src).unwrap();
    fs::write(c.0.join("pair.spi"), spi).unwrap();
    c.run(&["build", "top.lyk", "--out-dir", "out"], 0);
    let mut doc = CheckEvidence::decode(&fs::read(c.0.join(E)).unwrap(), Default::default())
        .unwrap()
        .into_fields();
    rows(&mut doc, "netlist_snapshots").clear();
    let generation = object(&mut rows(&mut doc, "generations")[0]);
    let dev = object(&mut rows(generation, "devices")[0]);
    let refs = rows(dev, "netlist_dev");
    assert_eq!(refs.len(), 2);
    assert!(refs.iter().all(|v| v.get("path").and_then(Value::as_str) == Some("pair/m2[1]")));
    assert_ne!(refs[0].get("steps"), refs[1].get("steps"));

    reject(&c, doc);
}
