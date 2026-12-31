use laylark_diag::{Code, VPath, codes};
use laylark_eval::{
    ArtifactMask, Config, DeliveryOptions, EvalError, GenerateOptions, MissingNetlist, ReplayError,
    SpillConfig, deliver, deliver_config_to_with_options, generate, record,
    record_config_spilled_light, record_spilled_light, replay,
};
use laylark_host::{MemHost, RootKind};

const BINDING_ONLY_SOURCE: &str = r#"from __future__ import laylark_0_2

M1 = layer(1, 0)
M2 = layer(2, 0)

class T(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity([M1, M2])

@cell(name="inner", tech=T)
def inner(sub):
    w = 2 if sub.subckt == "ota" else 4
    place(box((0, 0), (w, 2)), layer=M1)

@cell(name="block", tech=T)
def block(sub):
    if sub.kind != "subckt":
        fail("expected subckt kind")
    tag = sub.subckt
    w = 2 if tag == "ota" else 4
    place(box((0, 0), (w, 2)), layer=M1)
    place(box((10, 0), (10 + w, 2)), layer=M1)
    place(pin("in", layer=M1, shape=box((0, 0), (1, 1)), label_pos=(0, 0)))
    place(pin("out", layer=M1, shape=box((10, 0), (11, 1)), label_pos=(10, 0)))
    device("m1", "mos", region=box((0, 0), (w, 2)), netlist_dev="M1")
    assert_width(M1, 2)
    assert_space(M1, 2)
    assert_isolated()
    assert_count(sel.self(M1), 2)

@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": "ota.sp"})
def main():
    nl = netlist("sch")
    if nl.kind != "netlist" or nl.name != "sch" or nl.dialect != None:
        fail("unexpected netlist metadata")
    if nl.subckts.kind != "collection":
        fail("unexpected subckts kind")
    s_ota = nl.subckts["ota"]
    s_bias = nl.subckts.get("bias")
    if s_ota.subckt != "ota" or s_bias.subckt != "bias":
        fail("unexpected subckt names")
    i1 = inner(s_ota)
    i2 = inner(s_bias)
    if i1.bbox() == i2.bbox():
        fail("cache collision between distinct missing subckt names")
    c1 = block(s_ota, name="block_ota")
    c2 = block(s_bias, name="block_bias")
    if c1.bbox() == c2.bbox():
        fail("cache collision between distinct missing subckt names")
    place(c1, subckt=s_ota, netmap={"in": "IN", "out": "OUT"}, devmap={"m1": "M1"})
    place(c2, subckt=s_bias, netmap={"in": "VB"})
"#;

#[test]
fn strict_default_rejects_missing_netlist_with_e14_1() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(&path, BINDING_ONLY_SOURCE).unwrap();
    let cfg = Config::new(path);

    let err = generate(&host, &cfg, &GenerateOptions::default()).unwrap_err();
    assert!(matches!(
        err,
        EvalError::Diagnostic(d) if d.code == Code::Error(codes::E14_1) && d.message.contains("netlist file not found")
    ));

    let delivery = deliver(&host, &cfg, &GenerateOptions::default()).unwrap();
    assert!(matches!(
        delivery.outcome,
        Err(EvalError::Diagnostic(d)) if d.code == Code::Error(codes::E14_1)
    ));
}

#[test]
fn viewer_mode_tolerates_missing_netlist_caches_distinct_subckts_and_omits_fake_binding() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(&path, BINDING_ONLY_SOURCE).unwrap();
    let cfg = Config::new(path);

    let opts = GenerateOptions { cache: true, allow_missing_netlists: true, ..Default::default() };
    let rec = record(&host, &cfg, &opts).unwrap();
    assert_eq!(
        rec.missing_netlists,
        vec![MissingNetlist { name: "sch".into(), declared_path: "ota.sp".into() }]
    );
    // Distinct missing subckt names ("ota" vs "bias") must not collide in @cell cache.
    assert_eq!(rec.generated.roots.len(), 2);
    assert_ne!(rec.generated.roots[0], rec.generated.roots[1]);

    // check_evidence.json must contain no fake netlist snapshots or unresolved top_netlist_binding.
    let ev = rec.evidence.fields();
    assert_eq!(ev.get("netlist_snapshots").and_then(|v| v.as_array()).map(<[_]>::len), Some(0));
    let roots = ev.get("logical_roots").and_then(|v| v.as_array()).unwrap();
    assert_eq!(roots.len(), 2);
    for r in roots {
        assert!(
            matches!(r.get("top_netlist_binding"), None | Some(laylark_evidence::Value::Null)),
            "unresolved binding must be omitted from check_evidence.json, got {:?}",
            r.get("top_netlist_binding")
        );
    }

    // Verified replay succeeds with matching allow_missing_netlists and fails if toggled off.
    let replayed = replay(&host, &cfg, &opts, &rec).unwrap();
    assert_eq!(replayed.missing_netlists, rec.missing_netlists);
    assert!(matches!(
        replay(&host, &cfg, &GenerateOptions { cache: true, allow_missing_netlists: false, ..Default::default() }, &rec),
        Err(ReplayError::Mismatch)
    ));

    // Light recording also exports missing_netlists on RecordingMeta.
    let mut sink = std::io::sink();
    let light = record_spilled_light(
        &host,
        &cfg,
        &GenerateOptions::default(),
        SpillConfig::disabled(),
        DeliveryOptions {
            cache: true,
            artifacts: ArtifactMask::GDS_ONLY,
            skip_placements: true,
            allow_missing_netlists: true,
        },
        Some(&mut sink),
    )
    .unwrap();
    assert_eq!(
        light.meta.missing_netlists,
        vec![MissingNetlist { name: "sch".into(), declared_path: "ota.sp".into() }]
    );
}

#[test]
fn config_delivery_and_missing_declared_roots_dir_propagate_allow_missing_netlists() {
    let source = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (2, 2)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": {"path": "ota.sp", "roots": ["absent_dir"]}})
def main():
    sch = netlist("sch").subckts["ota"]
    place(top(), subckt=sch, netmap={"a": "A"})
"#;
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    host.insert_file(&VPath::new(root, "main.lyk").unwrap(), source).unwrap();

    let cfg_json = br#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "app": { "path": "app_dir" } },
  "entry_root": "app",
  "entry_file": "main.lyk"
}"#;
    let resolve = |name: &str| (name == "app_dir").then(|| VPath::root_dir(root));

    // Strict default rejects missing declared root dir.
    let strict = deliver_config_to_with_options(
        &host,
        cfg_json,
        &resolve,
        DeliveryOptions::default(),
        None,
    )
    .unwrap();
    assert!(matches!(strict.outcome, Err(EvalError::Diagnostic(d)) if d.code == Code::Error(codes::E14_1)));

    // Viewer mode tolerates missing declared root dir via both deliver_config_to_with_options and record_config_spilled_light.
    let tolerant = deliver_config_to_with_options(
        &host,
        cfg_json,
        &resolve,
        DeliveryOptions { allow_missing_netlists: true, ..Default::default() },
        None,
    )
    .unwrap();
    assert!(tolerant.outcome.is_ok());

    let mut sink = std::io::sink();
    let light = record_config_spilled_light(
        &host,
        cfg_json,
        &resolve,
        SpillConfig::disabled(),
        DeliveryOptions {
            cache: true,
            artifacts: ArtifactMask::GDS_ONLY,
            skip_placements: true,
            allow_missing_netlists: true,
        },
        Some(&mut sink),
    )
    .unwrap();
    assert_eq!(
        light.meta.missing_netlists,
        vec![MissingNetlist { name: "sch".into(), declared_path: "ota.sp".into() }]
    );
}

#[test]
fn content_reading_operations_on_missing_netlist_fail_immediately_with_e14_1() {
    let cases = [
        ("params_index", r#"w = netlist("sch").subckts["ota"].params["w"]"#),
        ("params_get", r#"w = netlist("sch").subckts["ota"].params.get("w")"#),
        ("devices_attr", r#"ds = netlist("sch").subckts["ota"].devices"#),
        ("instances_attr", r#"xs = netlist("sch").subckts["ota"].instances"#),
        ("ports_attr", r#"ps = netlist("sch").subckts["ota"].ports"#),
        ("globals_attr", r#"gs = netlist("sch").globals"#),
        ("count_attr", r#"c = netlist("sch").subckts["ota"].count"#),
        ("subckts_keys", r#"ks = netlist("sch").subckts.keys()"#),
        ("subckts_values", r#"vs = netlist("sch").subckts.values()"#),
        ("subckts_items", r#"it = netlist("sch").subckts.items()"#),
        ("subckts_in", r#"ok = "ota" in netlist("sch").subckts"#),
        ("subckts_len", r#"n = len(netlist("sch").subckts)"#),
        ("subckts_iter", r#"xs = [k for k in netlist("sch").subckts]"#),
    ];

    for (label, stmt) in cases {
        let src = format!(
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (1, 1)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={{"sch": "ota.sp"}})
def main():
    {stmt}
    place(top())
"#
        );
        let mut host = MemHost::new();
        let root = host.add_root(RootKind::Workspace, "");
        let path = VPath::new(root, "main.lyk").unwrap();
        host.insert_file(&path, &src).unwrap();
        let cfg = Config::new(path);
        let opts = GenerateOptions { allow_missing_netlists: true, ..Default::default() };
        let err = generate(&host, &cfg, &opts).expect_err(&format!("case {label} should fail"));
        match err {
            EvalError::Diagnostic(d) => {
                assert_eq!(d.code, Code::Error(codes::E14_1), "case {label}: wrong code");
                assert!(
                    d.message.contains("missing netlist") && d.message.contains("provide the netlist file"),
                    "case {label}: unexpected message: {}",
                    d.message
                );
            }
            other => panic!("case {label}: expected E14-1 diagnostic, got {other:?}"),
        }
    }
}

#[test]
fn missing_aux_netlist_preserves_intact_netlist_param_match_selector_and_device_refs() {
    let source = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="intact_top", tech=T)
def intact_top():
    place(box((0, 0), (4, 2)), layer=M1)
    device("M1", "mos", region=box((0, 0), (4, 2)), params={"w": 2 * um}, netlist_dev="m1")
    assert_param_match("M1", "w", target_netlist_dev="m2", name="unmatched_sel")
    assert_param_match("M1", "w", target_netlist_dev="m1", name="matched_sel")

@cell(name="missing_top", tech=T)
def missing_top():
    place(box((0, 0), (4, 2)), layer=M1)
    device("D1", "mos", region=box((0, 0), (4, 2)), params={"w": 2 * um}, netlist_dev="m1")
    assert_param_match("D1", "w", target_netlist_dev="m1", name="aux_pm")
    assert_width(M1, 2, name="aux_w")

@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": "sch.sp", "aux": "missing_aux.sp"})
def main():
    sch = netlist("sch").subckts["top"]
    aux = netlist("aux").subckts["aux"]
    place(intact_top(), subckt=sch, devmap={"M1": sch.devices["m1"]})
    place(missing_top(), subckt=aux, devmap={"D1": "m1"})
"#;
    let sch_sp = ".subckt top d g s b\nm1 d g s b nmos w=2u l=1u\nm2 d g s b nmos w=4u l=1u\n.ends\n";
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let main_path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(&main_path, source).unwrap();
    host.insert_file(&VPath::new(root, "sch.sp").unwrap(), sch_sp).unwrap();

    let cfg = Config::new(main_path);
    let opts = GenerateOptions { cache: true, allow_missing_netlists: true, ..Default::default() };
    let rec = record(&host, &cfg, &opts).unwrap();
    assert_eq!(
        rec.missing_netlists,
        vec![MissingNetlist { name: "aux".into(), declared_path: "missing_aux.sp".into() }]
    );

    let gens = rec.evidence.fields()["generations"].as_array().unwrap();
    let find_gen = |cell: &str| {
        gens.iter()
            .find(|g| {
                g.get("cell_source")
                    .and_then(|s| s.get("cell"))
                    .and_then(|v| v.as_str())
                    == Some(cell)
            })
            .unwrap_or_else(|| panic!("expected generation for {cell}"))
    };
    let intact = find_gen("intact_top");
    let intact_dev = &intact.get("devices").unwrap().as_array().unwrap()[0];
    assert_eq!(
        intact_dev.get("netlist_dev").unwrap().as_array().unwrap()[0].as_str(),
        Some("m1"),
        "intact netlist root must keep relative netlist_dev"
    );
    let intact_asserts = intact.get("assertions").unwrap().as_array().unwrap();
    let unmatched = intact_asserts
        .iter()
        .find(|a| a.get("name").and_then(|v| v.as_str()) == Some("unmatched_sel"))
        .expect("unmatched_sel assertion");
    assert_eq!(
        unmatched
            .get("params")
            .and_then(|p| p.get("target_netlist_dev"))
            .and_then(|v| v.as_str()),
        Some("m2"),
        "intact netlist root must preserve target_netlist_dev='m2'"
    );

    let missing = find_gen("missing_top");
    let missing_dev = &missing.get("devices").unwrap().as_array().unwrap()[0];
    assert!(
        missing_dev.get("netlist_dev").unwrap().as_array().unwrap().is_empty(),
        "missing-bound root must strip relative netlist_dev for evidence validity"
    );
    let missing_pm = missing
        .get("assertions")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a.get("name").and_then(|v| v.as_str()) == Some("aux_pm"))
        .expect("aux_pm assertion");
    assert_eq!(
        missing_pm.get("params").and_then(|p| p.get("target_netlist_dev")),
        Some(&laylark_evidence::Value::Null)
    );
}

#[test]
fn shared_subcell_under_intact_and_missing_roots_preserves_intact_selector_and_valid_evidence() {
    let source = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="shared_child", tech=T)
def shared_child():
    place(box((0, 0), (4, 2)), layer=M1)
    device("M1", "mos", region=box((0, 0), (4, 2)), params={"w": 2 * um}, netlist_dev="m1")
    assert_param_match("M1", "w", target_netlist_dev="m2", name="wrong_sel")
    assert_param_match("M1", "w", target_netlist_dev="m1", name="right_sel")
    assert_width(M1, 2, name="child_w")

@cell(name="good_top", tech=T)
def good_top():
    place(shared_child())

@cell(name="bad_top", tech=T)
def bad_top():
    place(shared_child())

@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": "sch.sp", "aux": "missing_aux.sp"})
def main():
    sch = netlist("sch").subckts["top"]
    aux = netlist("aux").subckts["aux"]
    place(good_top(), subckt=sch, devmap={"M1": sch.devices["m1"]})
    place(bad_top(), subckt=aux, devmap={"M1": "m1"})
"#;
    let sch_sp = ".subckt top d g s b\nm1 d g s b nmos w=2u l=1u\nm2 d g s b nmos w=4u l=1u\n.ends\n";
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let main_path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(&main_path, source).unwrap();
    host.insert_file(&VPath::new(root, "sch.sp").unwrap(), sch_sp).unwrap();

    let cfg = Config::new(main_path);
    let opts = GenerateOptions { cache: true, allow_missing_netlists: true, ..Default::default() };
    let rec = record(&host, &cfg, &opts).unwrap();
    assert_eq!(
        rec.missing_netlists,
        vec![MissingNetlist { name: "aux".into(), declared_path: "missing_aux.sp".into() }]
    );

    // CheckEvidence::from_canonical_json already ran laylark-evidence's full validator!
    // Verify good_top points to the intact shared_child (preserving target_netlist_dev='m2' and netlist_dev=['m1']),
    // while bad_top points to the cloned stripped shared_child!
    let gens = rec.evidence.fields()["generations"].as_array().unwrap();
    let by_id = |gid: &str| {
        gens.iter()
            .find(|g| g.get("gen_id").and_then(|v| v.as_str()) == Some(gid))
            .unwrap_or_else(|| panic!("missing {gid}"))
    };
    let good = gens
        .iter()
        .find(|g| g.get("cell_source").and_then(|s| s.get("cell")).and_then(|v| v.as_str()) == Some("good_top"))
        .expect("good_top");
    let bad = gens
        .iter()
        .find(|g| g.get("cell_source").and_then(|s| s.get("cell")).and_then(|v| v.as_str()) == Some("bad_top"))
        .expect("bad_top");
    let good_child_id = good.get("placements").unwrap().as_array().unwrap()[0]
        .get("target_gen_id")
        .unwrap()
        .as_str()
        .unwrap();
    let bad_child_id = bad.get("placements").unwrap().as_array().unwrap()[0]
        .get("target_gen_id")
        .unwrap()
        .as_str()
        .unwrap();
    assert_ne!(good_child_id, bad_child_id, "shared_child must split between intact and missing branches");

    let good_child = by_id(good_child_id);
    assert_eq!(
        good_child.get("devices").unwrap().as_array().unwrap()[0]
            .get("netlist_dev")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_str(),
        Some("m1")
    );
    let good_wrong = good_child
        .get("assertions")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a.get("name").and_then(|v| v.as_str()) == Some("wrong_sel"))
        .expect("wrong_sel on intact branch");
    assert_eq!(
        good_wrong.get("params").and_then(|p| p.get("target_netlist_dev")).and_then(|v| v.as_str()),
        Some("m2"),
        "intact branch must keep target_netlist_dev='m2'"
    );

    let bad_child = by_id(bad_child_id);
    assert!(
        bad_child.get("devices").unwrap().as_array().unwrap()[0]
            .get("netlist_dev")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Verified replay & light recording sidecar parity must still hold cleanly!
    let replayed = replay(&host, &cfg, &opts, &rec).unwrap();
    assert_eq!(replayed.sidecar, rec.sidecar);
    let mut light_gds = Vec::new();
    let light = record_spilled_light(
        &host,
        &cfg,
        &opts,
        SpillConfig::disabled(),
        DeliveryOptions {
            cache: true,
            artifacts: ArtifactMask::GDS_ONLY,
            skip_placements: true,
            allow_missing_netlists: true,
        },
        Some(&mut light_gds),
    )
    .unwrap();
    assert_eq!(light.read_sidecar_all().unwrap(), rec.sidecar);
}
