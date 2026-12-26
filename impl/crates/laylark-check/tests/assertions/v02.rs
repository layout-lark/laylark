//! 0.2 cases beyond the frozen prototype. Build real E.3 bundles and
//! re-decode every E.4, including error reports, through I-05.
use super::*;
use laylark_evidence::{CheckReport, Md5State, NetlistSnapshot, Object};
use laylark_num::Num;

fn obj<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}
fn int(n: u64) -> Value {
    Value::Integer(n.to_string())
}
fn edit(v: &mut Value) -> &mut Object {
    let Value::Object(o) = v else { panic!("object expected") };
    o
}
fn rows<'a>(o: &'a mut Object, key: &str) -> &'a mut Vec<Value> {
    let Some(Value::Array(a)) = o.get_mut(key) else { panic!("expected {key} array") };
    a
}
fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap()
}
fn items<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    get(v, key).as_array().unwrap()
}
fn tops(d: &CheckReport) -> &[Value] {
    d.fields()["tops"].as_array().unwrap()
}
fn strict(d: &CheckReport) {
    assert_eq!(d.fields()["schema_version"], Value::from("0.2"));
    assert_eq!(CheckReport::decode(&d.encode(), Default::default()).unwrap(), *d);
}
fn run_all(e: &CheckEvidence, gds: &[u8], level: CheckLevel) -> CheckReport {
    let d = check_offline(&e.encode(), gds, None, level, Limits::default()).unwrap();
    strict(&d);
    d
}
fn loc(line: u64) -> Value {
    obj([
        ("root", "workspace".into()),
        ("file", "top.lyk".into()),
        ("line", int(line)),
        ("col", int(5)),
    ])
}
fn direct(line: u64) -> Value {
    obj([
        ("cls", "param_match".into()),
        ("exec_seq", int(0)),
        ("name", Value::Null),
        ("loc", loc(line)),
        (
            "params",
            obj([
                ("param_name", "direct".into()),
                ("actual", Value::Bool(true)),
                ("expected", Value::Bool(true)),
            ]),
        ),
    ])
}
fn dead(generation: &Value, line: u64) -> Value {
    obj([
        ("gen_id", get(generation, "gen_id").clone()),
        ("cell_source", get(generation, "cell_source").clone()),
        ("name", Value::Null),
        ("cls", "param_match".into()),
        ("loc", loc(line)),
    ])
}

// Independently frame H_nl in expansion order (including both params.sp
// files), so neither the checker nor a filesystem creates the expected hash.
fn bundle(body: &str, implicit: bool, includes: bool) -> NetlistSnapshot {
    let mut files = vec![(0, "pair.spi", body)];
    let mut include_map = laylark_evidence::IncludeMap::new();
    if includes {
        files.extend([
            (0, "params.sp", ".param left=2\n"),
            (1, "extra.sp", ".include \"params.sp\"\n"),
            (1, "params.sp", ".param right=5\n"),
        ]);
        for (from, file, raw, to) in [
            (0, "pair.spi", "params.sp", 0),
            (0, "pair.spi", "extra.sp", 1),
            (1, "extra.sp", "params.sp", 1),
        ] {
            include_map.insert(((from, file.into()), raw.into()), (to, raw.into()));
        }
    }
    let dialect = (!implicit).then(|| "spice".to_owned());
    let mut h = Md5State::new().unwrap();
    h.update(dialect.as_deref().unwrap_or("").as_bytes()).unwrap();
    h.update(&[0, 0]).unwrap();
    for (idx, path, bytes) in &files {
        h.update(format!("{idx}\0{path}\0\0{}\0", bytes.len()).as_bytes()).unwrap();
        h.update(bytes.as_bytes()).unwrap();
    }
    NetlistSnapshot {
        logical_name: "sch".into(),
        dialect,
        section: None,
        root_file: (0, "pair.spi".into()),
        include_map,
        participating_dialects: if implicit {
            vec!["spice".into(), "cdl".into()]
        } else {
            vec!["spice".into()]
        },
        files: files.into_iter().map(|(i, p, s)| ((i, p.into()), s.as_bytes().to_vec())).collect(),
        h_nl_md5: h.finish().unwrap(),
    }
}

fn schematic(
    snapshot: NetlistSnapshot,
    key: &str,
    actual: Value,
    rounded: bool,
) -> (CheckEvidence, Vec<u8>) {
    let (e, gds) = fixture("h04-devmap");
    let mut f = e.into_fields();
    let snap = snapshot.to_value().unwrap();
    let digest = get(&snap, "h_nl_md5").clone();
    let net = edit(&mut rows(edit(f.get_mut("source_inputs").unwrap()), "netlists")[0]);
    net.insert("h_nl_md5".into(), digest.clone());
    net.insert("dialect".into(), get(&snap, "dialect").clone());
    net.insert(
        "participating_dialects".into(),
        Value::Array(
            snapshot.participating_dialects.iter().map(|s| Value::from(s.as_str())).collect(),
        ),
    );
    net.insert(
        "files".into(),
        Value::Array(
            items(&snap, "files")
                .iter()
                .map(|file| {
                    obj(["root_index", "rel_path", "md5"].map(|k| (k, get(file, k).clone())))
                })
                .collect(),
        ),
    );
    f.insert("netlist_snapshots".into(), Value::Array(vec![snap]));
    if rounded {
        f.insert("eval_mode".into(), "lenient".into());
        f.insert(
            "lenient_netlist_rounding".into(),
            obj([("sqrt_floor_to", Value::from(&Num::from_literal("0.01", 4096).unwrap()))]),
        );
    }

    let gens = rows(&mut f, "generations");
    let mut device = items(&gens[1], "devices")[0].clone();
    let mut assertion = items(&gens[1], "assertions")[0].clone();
    edit(&mut device).insert("netlist_dev".into(), Value::Array(vec!["m2".into()]));
    edit(&mut device).insert(
        "params".into(),
        obj([("entries", Value::Array(vec![Value::Array(vec![key.into(), actual])]))]),
    );
    edit(edit(&mut assertion).get_mut("params").unwrap()).insert("param_name".into(), key.into());
    edit(&mut assertion).insert("exec_seq".into(), int(1));
    let child = edit(&mut gens[1]);
    rows(child, "devices").clear();
    rows(child, "assertions")[0] = direct(50);
    let top = edit(&mut gens[0]);
    for p in rows(top, "placements") {
        edit(p).insert("correspondence".into(), Value::Null);
    }
    rows(top, "devices").push(device);
    rows(top, "assertions").extend([direct(40), assertion]);
    let mut other = gens[0].clone();
    edit(&mut other).insert("gen_id".into(), "sibling".into());
    gens.push(other);
    let skipped = dead(&gens[0], 55);
    rows(&mut f, "unexecuted_assertions").push(skipped);
    let roots = rows(&mut f, "logical_roots");
    let b = edit(edit(&mut roots[0]).get_mut("top_netlist_binding").unwrap());
    b.insert("h_nl_md5".into(), digest);
    let mut healthy = roots[0].clone();
    edit(&mut healthy).insert("logical_root_id".into(), "healthy".into());
    edit(&mut healthy).insert("gen_id".into(), "sibling".into());
    // The first top overrides the device declaration, the sibling keeps m2.
    edit(edit(&mut roots[0]).get_mut("top_netlist_binding").unwrap())
        .insert("devmap".into(), obj([("dev", "m1".into())]));
    roots.push(healthy);
    (CheckEvidence::from_fields(f, Default::default()).unwrap(), gds)
}

fn pair(bad: &str, good: &str, implicit: bool) -> NetlistSnapshot {
    bundle(
        &format!(
            "*.MEGA\n.subckt pair a b\nm1 a b a a mock {bad}\nm2 a b a a mock {good}\n.ends pair\n"
        ),
        implicit,
        false,
    )
}

fn verify_abort(d: &CheckReport, level: CheckLevel, code: &str, key: &str) {
    strict(d);
    let [a, b] = tops(d) else { panic!() };
    assert_eq!(d.fields()["completed"], Value::Bool(false));
    assert_eq!(get(a, "completed"), &Value::Bool(false));
    assert_eq!(get(b, "completed"), &Value::Bool(true));
    let full = level == CheckLevel::Full;
    let n = if full { 4 } else { 2 };
    let s = get(a, "summary");
    for k in ["expected_instances", "unvisited_instances"] {
        assert_eq!(get(s, k), &int(n));
    }
    assert_eq!(get(s, "completed_instances"), &int(0));
    assert_eq!(get(s, "skipped_subcell_assertions"), &int(4 - n));
    assert_eq!(get(s, "unexecuted_statements"), &int(1));
    assert_eq!(get(get(b, "summary"), "unexecuted_statements"), &int(0));
    assert_eq!(get(s, "abort_location"), &loc(10));
    assert_eq!(
        get(s, "state_counts"),
        &obj(["satisfied", "unchecked", "violation", "waived"].map(|k| (k, int(0))))
    );
    assert!(items(a, "instances").is_empty() && items(a, "waivers").is_empty());
    let ledger = items(a, "by_statement");
    assert_eq!(ledger.len(), 4);
    for (line, exec, skipped, unvisited) in
        [(10, 1, 0, 1), (40, 1, 0, 1), (50, 1, 4 - n, n - 2), (55, 0, 0, 0)]
    {
        let row = ledger.iter().find(|row| get(row, "loc") == &loc(line)).unwrap();
        assert_eq!(get(row, "exec_count"), &int(exec));
        assert_eq!(get(row, "instance_count"), &int(0));
        assert_eq!(get(row, "state_counts"), get(s, "state_counts"));
        assert_eq!(get(row, "unexecuted"), &Value::Bool(exec == 0));
        assert_eq!(get(row, "skipped_count"), &int(skipped));
        assert_eq!(get(row, "unvisited_count"), &int(unvisited));
    }
    let diag = &items(a, "diagnostics")[0];
    assert_eq!(get(diag, "code"), &Value::from(code));
    assert_eq!(get(diag, "loc"), &loc(10));
    assert_eq!(get(diag, "instance"), &Value::from("pair/m1"));
    assert_eq!(get(diag, "param"), &Value::from(key));
    assert_eq!(get(get(diag, "extra"), "file"), &Value::from("pair.spi"));
    assert_eq!(get(get(diag, "extra"), "line"), &int(3));
    if code == "E14-7" {
        let msg = get(diag, "message").as_str().unwrap();
        assert!(msg.contains("spice") && msg.contains("cdl"));
    }
    assert_eq!(get(get(get(b, "summary"), "state_counts"), "satisfied"), &int(n));
    assert_eq!(state_totals(d).unwrap(), StateCounts { satisfied: n, ..Default::default() });
}

#[test]
fn deferred_reads_only_abort_the_triggering_top() {
    for (bad, good, key, code) in [
        ("w=gone", "w=1u", "w", "E14-6"),
        ("w='1/0'", "w=1u", "w", "E14-6"),
        ("w='agauss(0,1,3)'", "w=1u", "w", "E14-6"),
        ("w=1M", "w=1u", "w", "E14-7"),
        ("m=0", "m=1", "count", "spice:bad-multiplier"),
        ("m=1.5", "m=1", "count", "spice:bad-multiplier"),
        ("m=gone", "m=1", "count", "E14-6"),
    ] {
        let (e, gds) = schematic(pair(bad, good, code == "E14-7"), key, int(1), false);
        for level in LEVELS {
            let d = run_all(&e, &gds, level);
            verify_abort(&d, level, code, key);
            if code == "E14-7" && level == CheckLevel::Full {
                laylark_testkit::record_equal!("mixed-abort.json", &d.encode()).unwrap();
            }
        }
        let offline =
            OfflineRequest::decode(&e.encode(), &gds, "root:0", Default::default()).unwrap();
        let cache = offline.cache_key(CheckLevel::Full, b"", b"", b"").unwrap();
        assert!(cache.evaluate(None).unwrap().1.is_none());
    }
}

#[test]
fn multi_root_offline_include_map_keeps_both_files() {
    let s = bundle(
        ".include \"params.sp\"\n.include \"extra.sp\"\n.subckt pair a b\nm1 a b a a mock k='left+right'\nm2 a b a a mock k=right\n.ends pair\n",
        false,
        true,
    );
    let (e, gds) = schematic(s, "k", int(7), false);
    let d = run_all(&e, &gds, CheckLevel::Full);
    assert_eq!(
        state_totals(&d).unwrap(),
        StateCounts { satisfied: 7, violation: 1, ..Default::default() }
    );
    assert_eq!(get(&items(&tops(&d)[0], "instances")[1], "status"), &Value::from("satisfied"));
}

#[test]
fn irrational_sqrt_replays_the_embedded_grid() {
    let snapshot = pair("k='sqrt(2)'", "k=1.41", false);
    let q = Value::from(&Num::from_literal("1.41", 4096).unwrap());
    for rounded in [true, false] {
        let (e, gds) = schematic(snapshot.clone(), "k", q.clone(), rounded);
        for level in LEVELS {
            let d = run_all(&e, &gds, level);
            if rounded {
                assert_eq!(d.fields()["completed"], Value::Bool(true));
                assert_eq!(
                    get(&items(&tops(&d)[0], "instances")[1], "status"),
                    &Value::from("satisfied")
                );
            } else {
                verify_abort(&d, level, "E14-6", "k");
            }
        }
    }
    let (e, gds) = schematic(snapshot, "k", int(1), true);
    assert_eq!(state_totals(&run_all(&e, &gds, CheckLevel::Auto)).unwrap().violation, 2);
}

#[test]
fn wrong_schema_or_snapshot_is_invalid_before_enumeration() {
    let (e, gds) = schematic(pair("w=1M", "w=1u", true), "w", int(1), false);
    let raw = String::from_utf8(e.encode()).unwrap();
    let h =
        get(&e.fields()["netlist_snapshots"].as_array().unwrap()[0], "h_nl_md5").as_str().unwrap();
    for damaged in [
        raw.replace(r#""schema_version":"0.2""#, r#""schema_version":"0.1""#),
        raw.replace(r#""lenient_netlist_rounding":null,"#, ""),
        raw.replace(r#""root_file_root_index":0,"#, ""),
        raw.replace(r#""netlist_snapshots""#, r#""absent""#),
        raw.replace(r#""gen_id":"gen:0","loc""#, r#""loc""#),
        raw.replace("w=1M", "w=2M"),
        raw.replace(h, &"a".repeat(32)),
        raw.replace(r#"["spice","cdl"]"#, r#"["spice"]"#),
        raw.replace(r#""root":"workspace""#, r#""root":null"#),
    ] {
        assert_ne!(raw, damaged);
        for level in LEVELS {
            let f = check_offline(damaged.as_bytes(), &gds, None, level, Default::default())
                .unwrap_err();
            assert!(matches!(f.error, Error::InvalidEvidence(_)));
            let d = f.report.unwrap();
            strict(&d);
            assert!(!tops(&d).is_empty());
            for top in tops(&d) {
                assert_eq!(get(top, "completed"), &Value::Bool(false));
                assert_eq!(
                    get(&items(top, "diagnostics")[0], "code"),
                    &Value::from("invalid_evidence")
                );
                for field in ["expected_instances", "unvisited_instances", "unexecuted_statements"]
                {
                    assert_eq!(get(get(top, "summary"), field), &Value::from("unknown"));
                }
            }
        }
    }
}

fn mount(f: &mut Object) {
    let inputs = edit(f.get_mut("source_inputs").unwrap());
    let roots = rows(inputs, "roots");
    let mut lib = roots[0].clone();
    edit(&mut lib).insert("id".into(), "lib".into());
    roots.push(lib);
    let sources = rows(inputs, "sources");
    let mut helper = sources[0].clone();
    edit(&mut helper).insert("root".into(), "lib".into());
    sources.push(helper);
}

#[test]
fn waiver_forms_share_order_but_have_independent_quotas() {
    let (e, gds) = fixture("waiver-element");
    let mut f = e.into_fields();
    mount(&mut f);
    let gens = rows(&mut f, "generations");
    let owner = edit(edit(&mut gens[1]).get_mut("cell_source").unwrap());
    owner.insert("cell".into(), "Def.Method".into());
    owner.insert("root".into(), "lib".into());
    let mut resolved = Value::Object(owner.clone());
    edit(&mut resolved).insert("assert_name".into(), "width".into());
    let parent = edit(&mut gens[0]);
    let waivers = rows(parent, "waivers");
    let mut template = waivers[0].clone();
    let mut category = waivers[1].clone();
    waivers.clear();
    edit(&mut template).insert("path".into(), Value::Null);
    edit(&mut template).insert("max_hits".into(), int(2));
    for (i, target) in [
        "width",
        "Def.Method:width",
        "lib:Def.Method:width",
        "lib/top.lyk:Def.Method:width",
        "./top.lyk:Def.Method:width",
        "@util/wrapper.lyk:Base.Method:width",
        "workspace/top.lyk:Def.Method:width",
    ]
    .iter()
    .enumerate()
    {
        let mut row = template.clone();
        let w = edit(&mut row);
        w.insert("waiver_seq".into(), int(i as u64));
        w.insert("target".into(), Value::from(*target));
        if target.starts_with("./") || target.starts_with('@') {
            w.insert("resolved_target".into(), resolved.clone());
        }
        if target.starts_with("./") {
            edit(w.get_mut("loc").unwrap()).insert("root".into(), "lib".into());
        }
        waivers.push(row);
    }

    edit(&mut category).insert("waiver_seq".into(), int(7));
    waivers.push(category);
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    for level in LEVELS {
        let d = run_all(&e, &gds, level);
        let t = one_top(&d);
        let full = level == CheckLevel::Full;
        let audits = items(t, "waivers");
        assert_eq!(audits.len(), 8);
        for (i, w) in audits.iter().enumerate() {
            assert_eq!(get(w, "unused"), &Value::Bool(i == 0 || i == 6), "{level:?} {i}");
            let hit = if full && i != 0 && i != 6 { 4 } else { 0 };
            assert_eq!(get(w, "hit_count"), &int(hit));
            assert_eq!(get(w, "suppressed_count"), &int(hit / 2));
            assert_eq!(get(w, "overflow_count"), &int(hit / 2));
            if i == 4 || i == 5 {
                assert_eq!(get(w, "resolved_target"), &resolved);
            }
        }
        if full {
            let waived: Vec<_> = items(t, "instances")
                .iter()
                .filter(|i| get(i, "status").as_str() == Some("waived"))
                .collect();
            assert_eq!(waived.len(), 2);
            for i in waived {
                let ids = items(i, "waived_by");
                assert_eq!(ids.len(), 6);
                assert_eq!(items(&items(i, "violations")[0], "waived_by"), ids);
                for (idx, w) in audits.iter().enumerate() {
                    assert_eq!(ids.contains(get(w, "waiver_id")), idx != 0 && idx != 6);
                }
            }
        } else {
            assert!(items(t, "instances").is_empty());
        }
    }
}

#[test]
fn ambiguity_precedes_path_and_depth_filtering() {
    let (e, gds) = fixture("z10-ambiguous");
    for target in ["TOP:A", "workspace:TOP:A"] {
        let mut f = e.clone().into_fields();
        let top = edit(&mut rows(&mut f, "generations")[0]);
        let w = edit(&mut rows(top, "waivers")[0]);
        w.insert("target".into(), target.into());
        w.insert("path".into(), Value::Array(vec![int(0), Value::Null]));
        let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
        for level in LEVELS {
            let d = run_all(&e, &gds, level);
            let w = &items(one_top(&d), "waivers")[0];
            assert_eq!(get(w, "unused"), &Value::Bool(true));
            assert_eq!(get(w, "suppressed_count"), &int(0));
            let sources = items(w, "conflicting_sources");
            assert_eq!(sources.len(), 2);
            assert_ne!(get(&sources[0], "file"), get(&sources[1], "file"));
            for s in sources {
                assert_eq!(get(s, "root"), &Value::from("workspace"));
                assert_eq!(get(s, "cell"), &Value::from("TOP"));
            }
        }
    }
}

#[test]
fn reachability_before_aggregation_and_lexical_root_identity() {
    let (e, gds) = fixture("copies");
    let mut f = e.into_fields();
    mount(&mut f);
    let gens = rows(&mut f, "generations");
    let mut helper = direct(60);
    edit(edit(&mut helper).get_mut("loc").unwrap()).insert("root".into(), "lib".into());
    rows(edit(&mut gens[2]), "assertions").push(helper);
    let a = dead(&gens[1], 60);
    let b = dead(&gens[1], 61);
    let c = dead(&gens[2], 61);
    let executed = dead(&gens[1], 62);
    rows(edit(&mut gens[2]), "assertions").push(direct(62));
    let children = [gens[1].clone(), gens[2].clone()];
    rows(&mut f, "unexecuted_assertions").extend([a, b, c, executed]);
    let roots = rows(&mut f, "logical_roots");
    for (idx, child) in children.iter().enumerate() {
        roots.push(obj([
            ("logical_root_id", format!("C({idx})").as_str().into()),
            ("gen_id", get(child, "gen_id").clone()),
            ("final_strname", get(child, "final_strname").clone()),
            ("top_netlist_binding", Value::Null),
        ]));
    }
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    for level in LEVELS {
        let d = run_all(&e, &gds, level);
        let [both, a, b] = tops(&d) else { panic!() };
        for (t, n) in [(both, 2), (a, 3), (b, 1)] {
            assert_eq!(get(get(t, "summary"), "unexecuted_statements"), &int(n));
            let dead: Vec<_> = items(t, "by_statement")
                .iter()
                .filter(|s| get(s, "unexecuted") == &Value::Bool(true))
                .collect();
            assert_eq!(dead.len() as u64, n);
            assert!(dead.iter().all(|s| get(get(s, "loc"), "root").as_str() == Some("workspace")));
        }
        let count = items(both, "by_statement")
            .iter()
            .find(|s| get(s, "cls").as_str() == Some("count"))
            .unwrap();
        assert_eq!(get(count, "exec_count"), &int(2));
        if level == CheckLevel::Full {
            let instances = items(both, "instances");
            for (i, record) in instances[..2].iter().enumerate() {
                assert_eq!(get(&items(record, "path")[0], "flatten_copy"), &int(i as u64));
            }
            assert_ne!(get(&instances[0], "instance_id"), get(&instances[1], "instance_id"));
            assert!(report(&d).unwrap().contains("lib/top.lyk:60:5"));
        }
    }
}

#[test]
fn borrowed_reader_has_the_same_abort_protocol() {
    let (e, gds) = schematic(pair("m=0", "m=1", false), "count", int(1), false);
    struct Live(Netlist);
    impl BindingSource for Live {
        fn resolve(
            &self,
            occ: &[Occurrence],
            _: u64,
            _: &str,
            _: Option<&Value>,
        ) -> std::result::Result<Option<Binding<'_>>, OpenError> {
            let name =
                if occ[0].logical_root_id.as_deref() == Some("healthy") { "m2" } else { "m1" };
            Ok(Some(Binding {
                readers: Readers::Single(&self.0),
                root: "pair",
                steps: std::borrow::Cow::Owned(vec![(name.into(), None)]),
            }))
        }
    }
    let s = e.netlist_snapshots(Default::default()).unwrap();
    let live = Live(
        laylark_netlist::parse(
            VPath::new(RootId(0), "pair.spi").unwrap(),
            &s[0].files[&s[0].root_file],
            Dialect::Spice,
        )
        .unwrap(),
    );
    let req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Default::default() };
    for level in LEVELS {
        let d = check_all(req, level, Some(&live)).unwrap();
        verify_abort(&d, level, "spice:bad-multiplier", "count");
        assert_eq!(d, run_all(&e, &gds, level));
    }
}

#[test]
fn only_lowercase_count_reads_the_multiplier() {
    let snapshot = pair("m=0 count=7", "m=2 count=7", false);
    for (key, n, expected) in
        [("Count", 7, "satisfied"), ("m", 0, "satisfied"), ("absent", 1, "unchecked")]
    {
        let (e, gds) = schematic(snapshot.clone(), key, int(n), false);
        let d = run_all(&e, &gds, CheckLevel::Full);
        assert_eq!(d.fields()["completed"], Value::Bool(true));
        assert_eq!(get(&items(&tops(&d)[0], "instances")[1], "status").as_str(), Some(expected));
    }
}

#[test]
fn dependencies_are_evaluated_only_on_demand() {
    for (source, detail) in [
        (
            ".subckt pair a b x=y y=x\nm1 a b a a mock k=x\nm2 a b a a mock k=1\n.ends pair\n",
            "cycle",
        ),
        (
            "simulator lang=spectre\nsubckt pair (a b)\nparameters missing\nm1 (a b a a) mock k=missing\nm2 (a b a a) mock k=1\nends pair\n",
            "missing required",
        ),
    ] {
        let (e, gds) = schematic(bundle(source, false, false), "k", int(1), false);
        let d = run_all(&e, &gds, CheckLevel::Full);
        let diag = &items(&tops(&d)[0], "diagnostics")[0];
        assert_eq!(get(diag, "code").as_str(), Some("E14-6"));
        assert!(get(diag, "message").as_str().unwrap().contains(detail), "{diag:?}");
        assert_eq!(get(&tops(&d)[1], "completed"), &Value::Bool(true));
    }
}

#[test]
fn flattened_copies_of_one_generation_compete_by_copy_ordinal() {
    let (e, gds) = fixture("copies");
    let mut f = e.into_fields();
    let gens = rows(&mut f, "generations");
    let parent = edit(&mut gens[0]);
    let placements = rows(parent, "placements");
    edit(&mut placements[1]).insert("target_gen_id".into(), "gen:1".into());
    placements.reverse();
    let mut w = items(
        &fixture("z10-ambiguous").0.fields()["generations"].as_array().unwrap()[0],
        "waivers",
    )[0]
    .clone();
    edit(&mut w).insert("max_hits".into(), int(1));
    edit(&mut w).insert("target".into(), "LEAF:A".into());
    rows(parent, "waivers").push(w);
    let a = edit(&mut rows(edit(&mut gens[1]), "assertions")[0]);
    a.insert("name".into(), "A".into());
    edit(a.get_mut("params").unwrap()).insert("expect".into(), int(1));
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    let d = run_all(&e, &gds, CheckLevel::Full);
    let instances = items(one_top(&d), "instances");
    assert_ne!(get(&instances[0], "instance_id"), get(&instances[1], "instance_id"));
    for i in instances {
        let copy = get(&items(i, "path")[0], "flatten_copy").as_u64().unwrap();
        assert_eq!(get(i, "status").as_str(), Some(if copy == 0 { "waived" } else { "violation" }));
    }
}

#[test]
fn mounted_helper_and_placement_locations_survive_diagnostics() {
    let (e, gds) = fixture("mixed-child");
    let mut f = e.into_fields();
    mount(&mut f);
    let gens = rows(&mut f, "generations");
    for (i, field) in [(0, "placements"), (1, "assertions")] {
        let record = edit(&mut rows(edit(&mut gens[i]), field)[0]);
        edit(record.get_mut("loc").unwrap()).insert("root".into(), "lib".into());
    }
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    let req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Default::default() };
    let Err(Error::Diagnostic(d)) = evaluate_assertions(req, CheckLevel::Full, None) else {
        panic!()
    };
    assert_eq!(d.loc.unwrap().root(), Some(RootId(1)));
    let Some(laylark_diag::Context::Placement { path, .. }) = d.context else { panic!() };
    assert_eq!(path[0].loc.root(), Some(RootId(1)));
    let doc = run_all(&e, &gds, CheckLevel::Full);
    let diag = &items(one_top(&doc), "diagnostics")[0];
    assert_eq!(get(get(diag, "loc"), "root").as_str(), Some("lib"));
    assert!(get(diag, "message").as_str().unwrap().contains("'root': 'lib'"));
}

#[test]
fn malformed_include_map_is_invalid_even_at_depth_zero() {
    let mut s = bundle(
        ".include \"params.sp\"\n.include \"extra.sp\"\n.subckt pair a b\nm1 a b a a mock k=1\nm2 a b a a mock k=1\n.ends pair\n",
        false,
        true,
    );
    s.include_map.insert(((1, "extra.sp".into()), "params.sp".into()), (0, "params.sp".into()));
    let (e, gds) = schematic(s, "k", int(1), false);
    let f = check_offline(&e.encode(), &gds, None, CheckLevel::Depth(0), Default::default())
        .unwrap_err();
    assert!(matches!(f.error, Error::InvalidEvidence(_)));
    let d = f.report.unwrap();
    strict(&d);
    assert_eq!(tops(&d).len(), 2);
    assert_eq!(state_totals(&d).unwrap(), StateCounts::default());
}

#[test]
fn shared_generation_composes_schematic_instances_and_honors_selection() {
    let s = bundle(
        ".subckt unit a b k=0\nm1 a b a a mock k=k\nm2 a b a a mock k=gone\n.ends unit\n.subckt pair a b\nx1 a b unit k=1\nx2 a b unit k=2\n.ends pair\n",
        false,
        false,
    );
    let (e, gds) = schematic(s, "k", int(1), false);
    let mut f = e.into_fields();
    rows(&mut f, "logical_roots").truncate(1);
    let gens = rows(&mut f, "generations");
    let parent = edit(&mut gens[0]);
    let mut a = rows(parent, "assertions").pop().unwrap();
    let mut dev = rows(parent, "devices").pop().unwrap();
    for (p, inst) in rows(parent, "placements").iter_mut().zip(["x1", "x2"]) {
        edit(p).insert("netlist_inst".into(), inst.into());
    }
    edit(&mut dev).insert("netlist_dev".into(), Value::Array(vec!["m1".into(), "m2".into()]));
    let child = edit(&mut gens[1]);
    rows(child, "devices").push(dev);
    rows(child, "assertions")[0] = a.clone();
    let unresolved = CheckEvidence::from_fields(f.clone(), Default::default()).unwrap();
    assert_eq!(state_totals(&run_all(&unresolved, &gds, CheckLevel::Full)).unwrap().unchecked, 2);
    edit(edit(&mut a).get_mut("params").unwrap()).insert("target_netlist_dev".into(), "m1".into());
    rows(edit(&mut rows(&mut f, "generations")[1]), "assertions")[0] = a;
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    let d = run_all(&e, &gds, CheckLevel::Full);
    assert_eq!(
        state_totals(&d).unwrap(),
        StateCounts { satisfied: 2, violation: 1, ..Default::default() }
    );
}

#[test]
fn selector_rejects_an_inconsistent_path_and_uses_valid_typed_steps() {
    let (e, gds) = fixture("h04-devmap");
    let mut f = e.into_fields();
    let gens = rows(&mut f, "generations");
    let child = edit(&mut gens[1]);
    let mut other = items(&rows(child, "devices")[0], "netlist_dev")[0].clone();
    let a = edit(&mut rows(child, "assertions")[0]);
    edit(&mut other)
        .insert("steps".into(), Value::Array(vec![Value::Array(vec!["m2".into(), Value::Null])]));
    edit(&mut other).insert("path".into(), "pair/m2".into());
    edit(a.get_mut("params").unwrap()).insert("target_netlist_dev".into(), other);
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    let raw = String::from_utf8(e.encode()).unwrap();
    let path = r#""path":"pair/m2""#;
    assert_eq!(raw.matches(path).count(), 2); // placement and selector
    for (offset, _) in raw.match_indices(path) {
        let mut bad = raw.clone();
        bad.replace_range(offset..offset + path.len(), r#""path":"pair/m1""#);
        invalid_bundle(bad.as_bytes(), &gds);
    }
    let d = run_all(&e, &gds, CheckLevel::Full);
    assert_eq!(
        state_totals(&d).unwrap(),
        StateCounts { satisfied: 1, unchecked: 1, ..Default::default() }
    );
}

#[test]
fn bare_names_are_local_even_with_an_identically_named_descendant() {
    for (case, name, hits) in [("waiver-element", "width", 0), ("z10-ambiguous", "A", 1)] {
        let (e, gds) = fixture(case);
        let mut f = e.into_fields();
        let w = rows(edit(&mut rows(&mut f, "generations")[0]), "waivers");
        w.truncate(1);
        edit(&mut w[0]).insert("target".into(), name.into());
        edit(&mut w[0]).insert("path".into(), Value::Null);
        let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
        for level in LEVELS {
            let d = run_all(&e, &gds, level);
            let t = one_top(&d);
            let audit = &items(t, "waivers")[0];
            assert!(items(audit, "conflicting_sources").is_empty());
            assert_eq!(get(audit, "unused"), &Value::Bool(hits == 0));
            assert_eq!(get(audit, "hit_count"), &int(hits));
            assert_eq!(get(audit, "suppressed_count"), &int(hits));
            if hits == 1 {
                assert_eq!(get(&items(t, "instances")[0], "status").as_str(), Some("waived"));
            } else if level == CheckLevel::Full {
                let widths = items(t, "instances")
                    .iter()
                    .filter(|a| get(a, "name").as_str() == Some(name))
                    .collect::<Vec<_>>();
                assert_eq!(widths.len(), 4);
                assert!(widths.iter().all(|a| get(a, "status").as_str() == Some("violation")));
            }
        }
    }
}

#[test]
fn mixed_pin_abort_preserves_statement_coverage() {
    let (e, gds) = fixture("e20-mixed-after-pass");
    for level in LEVELS {
        let d = run_all(&e, &gds, level);
        let t = one_top(&d);
        assert_eq!(get(&items(t, "diagnostics")[0], "code").as_str(), Some("E16-2"));
        let s = get(t, "summary");
        let ledger = items(t, "by_statement");
        assert_eq!(ledger.len(), 4);
        assert_eq!(get(s, "unexecuted_statements"), &int(1));
        for row in ledger {
            let dead = get(row, "name").as_str() == Some("dead");
            assert_eq!(get(row, "unexecuted"), &Value::Bool(dead));
            assert_eq!(get(row, "exec_count"), &int(u64::from(!dead)));
            assert_eq!(get(row, "instance_count"), &int(0));
            assert_eq!(get(row, "state_counts"), get(s, "state_counts"));
        }
        for (k, total) in [
            ("unvisited_count", "expected_instances"),
            ("skipped_count", "skipped_subcell_assertions"),
        ] {
            let actual = ledger.iter().map(|r| get(r, k).as_u64().unwrap()).sum::<u64>();
            assert_eq!(get(s, total), &int(actual));
        }
    }
}

#[test]
fn numeric_equality_in_direct_snapshots_and_class_filters() {
    let (e, gds) = fixture("waiver-element");
    let mut f = e.into_fields();
    let gens = rows(&mut f, "generations");
    let waivers = rows(edit(&mut gens[0]), "waivers");
    let mut class = waivers[1].clone();
    edit(&mut class).insert("params".into(), obj([("actual", int(2))]));
    edit(&mut class).insert("max_hits".into(), Value::Null);
    *waivers = vec![class];
    let top = rows(edit(&mut gens[0]), "assertions");
    let exact = Value::from(&Num::from(2));
    let nested = |n: Value| {
        obj([(
            "entries",
            Value::Array(vec![Value::Array(vec![
                Value::Array(vec![n.clone()]),
                obj([("list", Value::Array(vec![n]))]),
            ])]),
        )])
    };
    for (line, left, right) in [
        (70, int(2), exact.clone()),
        (71, exact.clone(), int(2)),
        (72, nested(int(2)), nested(exact)),
        (73, int(2), Value::from(&Num::ratio(5, 2).unwrap())),
        (74, int(1), Value::Bool(true)),
    ] {
        let mut a = direct(line);
        let params = edit(edit(&mut a).get_mut("params").unwrap());
        params.insert("actual".into(), left);
        params.insert("expected".into(), right);
        top.push(a);
    }
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    for level in LEVELS {
        let d = run_all(&e, &gds, level);
        let t = one_top(&d);
        let instances = items(t, "instances");
        assert!(instances[..3].iter().all(|a| get(a, "status").as_str() == Some("satisfied")));
        assert!(instances[3..5].iter().all(|a| get(a, "status").as_str() == Some("violation")));
        let audit = &items(t, "waivers")[0];
        assert_eq!(get(audit, "unused"), &Value::Bool(false));
        let hits = if level == CheckLevel::Full { 4 } else { 0 };
        assert_eq!(get(audit, "hit_count"), &int(hits));
        assert_eq!(get(audit, "suppressed_count"), &int(hits));
    }
}

fn invalid_bundle(raw: &[u8], gds: &[u8]) {
    for level in LEVELS {
        let f = check_offline(raw, gds, None, level, Default::default()).unwrap_err();
        assert!(matches!(f.error, Error::InvalidEvidence(_)));
        let d = f.report.unwrap();
        strict(&d);
        assert!(!tops(&d).is_empty());
        for t in tops(&d) {
            assert_eq!(get(&items(t, "diagnostics")[0], "code").as_str(), Some("invalid_evidence"));
            assert_eq!(get(get(t, "summary"), "expected_instances").as_str(), Some("unknown"));
        }
    }
}

#[test]
fn resolved_waivers_preserve_lexical_identity_or_authorized_slot_redirects() {
    let (e, gds) = fixture("waiver-element");
    for (target, root, file, cell, valid) in [
        ("./top.lyk:LEAF:width", "lib", "top.lyk", "LEAF", false),
        ("./top.lyk:LEAF:width", "workspace", "other.lyk", "LEAF", false),
        ("./top.lyk:LEAF:width", "workspace", "top.lyk", "OTHER", false),
        ("./top.lyk:LEAF:old", "workspace", "top.lyk", "LEAF", false),
        ("@p/v.lyk:Base.M:old", "lib", "top.lyk", "Def.M", false),
        ("@p/v.lyk:Base.N:width", "lib", "top.lyk", "Def.M", false),
        ("@p/v.lyk:Base.N:width", "lib", "top.lyk", "Def", false),
        ("@p/v.lyk:Base:width", "lib", "top.lyk", "Def.M", false),
        ("@p/v.lyk:Base:width", "lib", "top.lyk", "Def", true),
        ("@p/v.lyk:Base.M:width", "lib", "top.lyk", "Def.M", true),
        ("././top.lyk:LEAF:width", "workspace", "top.lyk", "LEAF", true),
        ("./dir/../top.lyk:LEAF:width", "workspace", "top.lyk", "LEAF", true),
        ("./../top.lyk:LEAF:width", "workspace", "top.lyk", "LEAF", false),
    ] {
        let mut f = e.clone().into_fields();
        mount(&mut f);
        let gens = rows(&mut f, "generations");
        let owner = obj([("root", root.into()), ("file", file.into()), ("cell", cell.into())]);
        edit(&mut gens[1]).insert("cell_source".into(), owner.clone());
        let rows = rows(edit(&mut gens[0]), "waivers");
        rows.truncate(1);
        let w = edit(&mut rows[0]);
        w.insert("path".into(), Value::Null);
        w.insert("target".into(), target.into());
        let mut resolved = owner;
        edit(&mut resolved).insert("assert_name".into(), "width".into());
        w.insert("resolved_target".into(), resolved);
        let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
        if valid {
            let d = run_all(&e, &gds, CheckLevel::Full);
            assert_eq!(state_totals(&d).unwrap().waived, 4);
        } else {
            invalid_bundle(&e.encode(), &gds);
        }
    }
}

#[test]
fn explicit_device_beats_leaf_device_but_placement_devmap_still_wins() {
    let (e, gds) = fixture("h04-devmap");
    for typed in [false, true] {
        for explicit in [false, true] {
            let mut f = e.clone().into_fields();
            let gens = rows(&mut f, "generations");
            let p = rows(edit(&mut gens[0]), "placements");
            let mut corr = get(&p[0], "correspondence").clone();
            let m2 = get(get(&corr, "devmap"), "dev").clone();
            edit(&mut corr).insert("devmap".into(), obj([]));
            edit(&mut corr).insert("inst".into(), if typed { m2 } else { "m2".into() });
            edit(&mut p[1]).insert("correspondence".into(), corr);
            let dev = edit(&mut rows(edit(&mut gens[1]), "devices")[0]);
            dev.insert(
                "netlist_dev".into(),
                Value::Array(if explicit { vec!["m1".into()] } else { vec![] }),
            );
            let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
            let d = run_all(&e, &gds, CheckLevel::Full);
            let a = items(one_top(&d), "instances");
            assert_eq!(get(&a[0], "status").as_str(), Some("satisfied"));
            assert_eq!(
                get(&a[1], "status").as_str(),
                Some(if explicit { "violation" } else { "satisfied" })
            );
        }
    }
}

fn typed_top(scheduled: bool) -> (CheckEvidence, Vec<u8>) {
    let (e, gds) = fixture("h04-devmap");
    let mut f = e.into_fields();
    let gens = rows(&mut f, "generations");
    let child = edit(&mut gens[1]);
    let a = rows(child, "assertions").pop().unwrap();
    let mut device = rows(child, "devices").pop().unwrap();
    let mut target = rows(edit(&mut device), "netlist_dev").pop().unwrap();
    let variant = target.clone();
    edit(&mut target).insert("by_dialect".into(), obj([("spice", variant)]));
    let parent = edit(&mut gens[0]);
    for p in rows(parent, "placements") {
        edit(p).insert("correspondence".into(), Value::Null);
    }
    rows(parent, "devices").push(device);
    if scheduled {
        rows(parent, "assertions").push(a);
    }
    let root = edit(&mut rows(&mut f, "logical_roots")[0]);
    let binding = edit(root.get_mut("top_netlist_binding").unwrap());
    binding.insert("devmap".into(), obj([("dev", target)]));
    (CheckEvidence::from_fields(f, Default::default()).unwrap(), gds)
}

#[test]
fn top_fingerprints_are_checked_for_inline_and_split_maps_even_without_assertions() {
    for scheduled in [true, false] {
        let (e, gds) = typed_top(scheduled);
        let raw = String::from_utf8(e.encode()).unwrap();
        let separate =
            raw.replace(r#""devmap":{"dev":"#, r#""devmap":{}, "device_targets":{"dev":"#);
        let digest = get(&e.fields()["netlist_snapshots"].as_array().unwrap()[0], "h_nl_md5")
            .as_str()
            .unwrap();
        let header =
            format!(r#""h_nl_md5":"{digest}","netlist_name":"sch","netmap":{{}},"params":{{}}"#);
        let view = format!(
            concat!(
                r#""hnl":"{0}","netlist":"sch","netmap":[],"view_ref":{{"netlist":"sch","hnl":"{0}","#,
                r#""kind":"subckt","path":"pair","subckt":"pair","root_subckt":"pair","steps":[],"dialect":"spice"}}"#
            ),
            digest
        );
        let split = separate
            .replace(r#""devmap":{}"#, r#""devmap":[["dev","pair/m1"]]"#)
            .replace(&header, &view);
        assert_ne!(raw, separate);
        assert_ne!(separate, split);
        assert!(split.contains("view_ref"));
        for encoded in [raw, separate, split] {
            let mut hash = Md5State::new().unwrap();
            hash.update(encoded.as_bytes()).unwrap();
            let mut md5 = String::new();
            hash.finish().unwrap().write_hex(&mut md5).unwrap();
            for level in LEVELS {
                let d = check_offline(encoded.as_bytes(), &gds, None, level, Default::default())
                    .unwrap();
                strict(&d);
                let t = one_top(&d);
                assert_eq!(get(t, "completed"), &Value::Bool(true));
                assert_eq!(
                    get(get(t, "inputs_md5"), "check_evidence").as_str(),
                    Some(md5.as_str())
                );
                assert_eq!(
                    state_totals(&d).unwrap(),
                    StateCounts { violation: u64::from(scheduled), ..Default::default() }
                );
            }
            let h = format!(r#""hnl":"{digest}""#);
            // Canonical key ordering puts the nested variant first.
            let offsets = encoded.match_indices(&h).map(|(i, _)| i).collect::<Vec<_>>();
            assert!(offsets.len() >= 2);
            for i in offsets.into_iter().take(2) {
                let mut bad = encoded.clone();
                bad.replace_range(i..i + h.len(), r#""hnl":"00000000000000000000000000000000""#);
                invalid_bundle(bad.as_bytes(), &gds);
            }
            let bad =
                encoded.replace(r#""netlist":"sch","path""#, r#""netlist":"undeclared","path""#);
            assert_ne!(bad, encoded);
            invalid_bundle(bad.as_bytes(), &gds);
            let bad = encoded.replace(&h, r#""hnl":"00000000000000000000000000000000""#);
            invalid_bundle(bad.as_bytes(), &gds);
        }
    }
}

#[test]
fn split_maps_are_scoped_to_binding_fields_and_all_roots_are_preflighted() {
    let (e, gds) = typed_top(false);
    let mut f = e.into_fields();
    let roots = rows(&mut f, "logical_roots");
    let mut second = roots[0].clone();
    edit(&mut second).insert("logical_root_id".into(), "other".into());
    roots.push(second);
    let b = edit(edit(&mut roots[0]).get_mut("top_netlist_binding").unwrap());
    b.insert("devmap".into(), obj([("device_targets", r#"a,b} \"devmap\""#.into())]));
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();
    let encoded = String::from_utf8(e.encode())
        .unwrap()
        .replace(r#""devmap":{"dev":"#, r#""d\u0065vice_targets":{"dev":"#);
    let check = |bytes: &[u8]| {
        check_offline(bytes, &gds, Some("root:0"), CheckLevel::Auto, Default::default())
    };
    let d = check(encoded.as_bytes()).unwrap();
    strict(&d);
    assert_eq!(get(one_top(&d), "completed"), &Value::Bool(true));
    let bad = encoded.replacen(r#""hnl":""#, r#""hnl":"9"#, 1);
    let failed = check(bad.as_bytes()).unwrap_err();
    assert!(matches!(failed.error, Error::InvalidEvidence(_)));
    strict(&failed.report.unwrap());
    for damaged in [
        encoded
            .replace(r#""d\u0065vice_targets":"#, r#""device_targets":{},"d\u0065vice_targets":"#),
        encoded.replace(r#""schema_version":"0.2""#, r#""schema_version":"0.1""#),
    ] {
        assert!(matches!(check(damaged.as_bytes()).unwrap_err().error, Error::InvalidEvidence(_)));
    }
}

// Two instances of the same definition differ only in their overrides.
// I-05 accepts the canonical header. Substitute the split header at the
// raw-byte boundary so this also exercises its validation and normalization.
fn instance_top() -> (String, Vec<u8>) {
    let s = bundle(
        ".subckt leaf a b w=2u\nm1 a b a a mock w=w\n.ends leaf\n.subckt pair a b\nx1 a b leaf w=2u\nx2 a b leaf w=1u\n.ends pair\n",
        false,
        false,
    );
    let (e, gds) = schematic(s, "w", int(2), false);
    let mut fields = e.into_fields();
    rows(&mut fields, "logical_roots").truncate(1);
    let e = CheckEvidence::from_fields(fields, Default::default()).unwrap();
    let h =
        get(&e.fields()["netlist_snapshots"].as_array().unwrap()[0], "h_nl_md5").as_str().unwrap();
    let old = format!(
        r#""devmap":{{"dev":"m1"}},"h_nl_md5":"{h}","netlist_name":"sch","netmap":{{}},"params":{{}},"subckt":"pair""#
    );
    let split = format!(
        concat!(
            r#""devmap":{{"dev":"m1"}},"netlist":"sch","hnl":"{0}","netmap":[],"subckt":"leaf","#,
            r#""view_ref":{{"netlist":"sch","hnl":"{0}","kind":"subckt","dialect":"spice","#,
            r#""path":"pair/x2","root_subckt":"pair","steps":[["x2",null]],"subckt":"leaf"}}"#
        ),
        h
    );
    let raw = String::from_utf8(e.encode()).unwrap();
    assert!(raw.contains(&old));
    (raw.replace(&old, &split), gds)
}

#[test]
fn split_top_view_preserves_overrides_with_or_without_device_targets() {
    let (raw, gds) = instance_top();
    let digest = raw.split_once(r#""hnl":""#).unwrap().1.split('"').next().unwrap();
    let map = r#""devmap":{"dev":"m1"}"#;
    let typed = |root: &str, path: &str, steps: &str| {
        let target = format!(
            concat!(
                r#""devmap":[["dev","{0}"]],"device_targets":{{"dev":{{"kind":"device","netlist":"sch","#,
                r#""hnl":"{1}","path":"{0}","root_subckt":"{2}","steps":{3},"dialect":"spice","subckt":null}}}}"#
            ),
            path, digest, root, steps
        );
        raw.replace(map, &target)
    };
    let contradictory = typed("leaf", "leaf/m1", r#"[["m2",null]]"#);
    invalid_bundle(contradictory.as_bytes(), &gds);
    for input in [
        raw.clone(),
        raw.replace(map, r#""devmap":{}"#)
            .replace(r#""netlist_dev":["m2"]"#, r#""netlist_dev":["m1"]"#),
        raw.replace(map, r#""devmap":[["dev","leaf/m1"]]"#),
        raw.replace(map, r#""devmap":[["dev","pair/x2/m1"]]"#),
        typed("leaf", "leaf/m1", r#"[["m1",null]]"#),
        typed("pair", "pair/x2/m1", r#"[["x2",null],["m1",null]]"#),
    ] {
        let req =
            OfflineRequest::decode(input.as_bytes(), &gds, "root:0", Default::default()).unwrap();
        for level in LEVELS {
            let d = req.check_with(level, None).unwrap();
            strict(&d);
            let a = &items(one_top(&d), "instances")[1];
            assert_eq!(get(a, "status").as_str(), Some("violation"));
            let violation = &items(a, "violations")[0];
            assert_eq!(items(violation, "unit_key")[0].as_str(), Some("pair/x2/m1"));
            let key = req.cache_key(level, b"", b"", b"").unwrap();
            let (cached, entry) = key.evaluate(None).unwrap();
            assert_eq!(cached, d);
            assert_eq!(store_report(&key, &d).unwrap(), entry.unwrap());
        }
    }
    // The same layout generation is bound to x1 and x2. Selecting
    // only the second root must keep its original view ordinal.
    let root = raw
        .split_once(r#""logical_roots":["#)
        .unwrap()
        .1
        .split_once(r#"],"netlist_snapshots""#)
        .unwrap()
        .0;
    let first = root
        .replace("root:0", "control")
        .replace("pair/x2", "pair/x1")
        .replace(r#"["x2",null]"#, r#"["x1",null]"#);
    let multi = raw.replace(root, &format!("{first},{root}"));
    let req = OfflineRequest::decode(multi.as_bytes(), &gds, "root:0", Default::default()).unwrap();
    for level in LEVELS {
        let d = req.check_all(level, None).unwrap();
        strict(&d);
        let [x1, x2] = tops(&d) else { panic!() };
        assert_eq!(get(&items(x1, "instances")[1], "status").as_str(), Some("satisfied"));
        assert_eq!(get(&items(x2, "instances")[1], "status").as_str(), Some("violation"));
        let selected = req.check_roots(&["root:0"], level, None).unwrap();
        assert_eq!(state_totals(&selected).unwrap().violation, 1);
    }
}

#[test]
fn split_binding_is_closed_and_requires_both_name_maps_and_complete_views() {
    let (raw, gds) = instance_top();
    let nested =
        raw.split_once(r#""view_ref":"#).unwrap().1.split_once(r#""subckt":"leaf"}"#).unwrap().0;
    let nested = format!(r#"{nested}"subckt":"leaf"}}"#);
    let with_variant = |v: &str| {
        raw.replace(r#""view_ref":{"#, &format!(r#""view_ref":{{"by_dialect":{{"spice":{v}}},"#))
    };
    let good = with_variant(&nested);
    strict(
        &check_offline(good.as_bytes(), &gds, None, CheckLevel::Full, Default::default()).unwrap(),
    );
    for bad in [
        raw.replace(r#""devmap":{"dev":"m1"},"#, ""),
        raw.replace(r#""netmap":[],"#, ""),
        raw.replace(r#""netmap":[]"#, r#""netmap":{"n":false}"#),
        raw.replace(r#""devmap":{"dev":"m1"}"#, r#""devmap":{"dev":null}"#),
        raw.replace(r#""netmap":[]"#, r#""netmap":[],"count":1"#),
        raw.replace(r#""steps":[["x2",null]],"#, ""),
        raw.replace(r#""path":"pair/x2""#, r#""path":"pair/x1""#),
        raw.replace(r#""root_subckt":"pair""#, r#""root_subckt":"wrong""#),
        with_variant(&nested.replace(r#""steps":[["x2",null]],"#, "")),
        with_variant(&nested.replace(r#""x2",null"#, r#""x2",false"#)),
        with_variant(&nested.replace(r#""path":"pair/x2""#, r#""path":"pair/x1""#)),
        with_variant(
            &nested.replace(r#""dialect":"spice""#, r#""unexpected":0,"dialect":"spice""#),
        ),
    ] {
        assert_ne!(bad, raw);
        invalid_bundle(bad.as_bytes(), &gds);
    }
}

#[test]
fn typed_device_paths_must_match_every_step_even_without_scheduled_assertions() {
    let (e, gds) = typed_top(false);
    let raw = String::from_utf8(e.encode()).unwrap();
    let split = raw
        .replace(r#""devmap":{"dev":"#, r#""devmap":[["dev","pair/m1"]],"device_targets":{"dev":"#);
    let steps = r#""steps":[["m1",null]]"#;
    for input in [raw, split] {
        assert_eq!(input.matches(steps).count(), 2);
        for (offset, _) in input.match_indices(steps) {
            let mut bad = input.clone();
            bad.replace_range(offset..offset + steps.len(), r#""steps":[["m2",null]]"#);
            invalid_bundle(bad.as_bytes(), &gds);
        }
    }
}

#[test]
fn deferred_netlist_resource_abort_preserves_incomplete_e4_and_provider_boundary() {
    let mut chain = String::from(".subckt pair a b");
    for i in 0..64 {
        chain.push_str(&format!(" p{i}=p{}", i + 1));
    }
    chain.push_str(" p64=1\nm1 a b a a mock k=p0\nm2 a b a a mock k=1\n.ends pair\n");

    for (snapshot, expected_resource) in [
        (pair("k='2**100000'", "k=1", false), "limit:number-size"),
        (bundle(&chain, false, false), "limit:netlist-depth"),
    ] {
        let (e, gds) = schematic(snapshot, "k", int(1), false);
        let mut f = e.into_fields();
        let roots = rows(&mut f, "logical_roots");
        // Run `healthy` first so it completes before `root:0` triggers the deferred netlist abort,
        // followed by a third `trailing` root that remains unvisited after the abort.
        roots.reverse();
        let mut trailing = roots[0].clone();
        edit(&mut trailing).insert("logical_root_id".into(), "trailing".into());
        roots.push(trailing);
        let e = CheckEvidence::from_fields(f, Default::default()).unwrap();

        let req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Default::default() };
        let failure = check_all_with_incomplete(req, CheckLevel::Full, None).unwrap_err();
        let lim = failure.error.limit_error().unwrap();
        assert_eq!(lim.resource(), expected_resource);
        assert_eq!(lim.stage(), Some("assertion"));
        assert_eq!(lim.logical_root_id(), Some("root:0"));
        assert_eq!(lim.assertion_class(), Some("param_match"));

        let doc = failure.report.unwrap();
        strict(&doc);
        assert_eq!(doc.fields()["completed"], Value::Bool(false));
        let [done, aborted, unvisited] = tops(&doc) else { panic!("expected 3 tops") };
        assert_eq!(get(done, "completed"), &Value::Bool(true));
        assert_eq!(get(get(get(done, "summary"), "state_counts"), "satisfied"), &int(4));

        assert_eq!(get(aborted, "completed"), &Value::Bool(false));
        let diag = &items(aborted, "diagnostics")[0];
        assert_eq!(get(diag, "code").as_str(), Some("resource_abort"));
        let extra = get(diag, "extra");
        assert_eq!(get(extra, "resource").as_str(), Some(expected_resource));
        assert_eq!(get(extra, "stage").as_str(), Some("assertion"));
        assert_eq!(get(extra, "logical_root_id").as_str(), Some("root:0"));
        assert_eq!(get(extra, "assertion_class").as_str(), Some("param_match"));

        assert_eq!(get(unvisited, "completed"), &Value::Bool(false));
        let tail_diag = &items(unvisited, "diagnostics")[0];
        assert_eq!(get(tail_diag, "code").as_str(), Some("resource_abort"));
        assert_eq!(get(tail_diag, "message").as_str(), Some("not visited after resource abort"));
        assert_eq!(get(tail_diag, "extra"), &obj([("resource", expected_resource.into())]));
    }

    // External binding provider failure (`BindingSource::resolve` returning `OpenError`)
    // must strictly retain `Error::Netlist` with `report: None`.
    struct ProviderAbort;
    impl BindingSource for ProviderAbort {
        fn resolve(
            &self,
            _: &[Occurrence],
            _: u64,
            _: &str,
            _: Option<&Value>,
        ) -> std::result::Result<Option<Binding<'_>>, OpenError> {
            let code = laylark_diag::OtherCode::new("limit:netlist-files").unwrap();
            Err(OpenError::Diagnostic(Box::new(laylark_diag::Diagnostic::resource_abort(
                code,
                "provider file budget exhausted",
            ))))
        }
    }
    let (e, gds) = schematic(pair("w=1", "w=1", false), "w", int(1), false);
    let req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Default::default() };
    let provider_fail =
        check_all_with_incomplete(req, CheckLevel::Full, Some(&ProviderAbort)).unwrap_err();
    assert!(matches!(provider_fail.error, Error::Netlist(_)), "{:?}", provider_fail.error);
    assert!(provider_fail.report.is_none());
}

#[test]
fn non_first_selected_root_retains_primary_diagnostic_on_preloop_abort() {
    // `w=1e1000000` triggers `limit:number-size` during `offline::open` (`Opened::replay`),
    // before entering the per-root check loop.
    let (e, gds) = schematic(pair("w=1e1000000", "w=1", false), "w", int(1), false);
    let mut f = e.into_fields();
    let roots = rows(&mut f, "logical_roots");
    let mut trailing = roots[1].clone();
    edit(&mut trailing).insert("logical_root_id".into(), "trailing".into());
    roots.push(trailing);
    let e = CheckEvidence::from_fields(f, Default::default()).unwrap();

    // 1. Single non-first root (`healthy` is index 1 in `logical_roots`).
    let single_req =
        Request { evidence: &e, gds: &gds, root: "healthy", limits: Default::default() };
    let single_fail = check_with_incomplete(single_req, CheckLevel::Full, None).unwrap_err();
    assert_eq!(single_fail.error.limit_id(), Some("limit:number-size"));
    let single_doc = single_fail.report.unwrap();
    strict(&single_doc);
    let [only] = tops(&single_doc) else { panic!("expected 1 selected top") };
    let diag = &items(only, "diagnostics")[0];
    assert_eq!(get(diag, "code").as_str(), Some("resource_abort"));
    let msg = get(diag, "message").as_str().unwrap();
    assert!(msg.starts_with("limit:number-size"), "{msg}");
    assert!(msg.contains("stage=extraction, root=healthy"), "{msg}");
    let extra = get(diag, "extra");
    assert_eq!(get(extra, "resource").as_str(), Some("limit:number-size"));
    assert_eq!(get(extra, "stage").as_str(), Some("extraction"));
    assert_eq!(get(extra, "logical_root_id").as_str(), Some("healthy"));

    // 2. Subset selecting non-first roots (`["healthy", "trailing"]`, skipping index 0 `root:0`).
    let subset_fail =
        check_roots(single_req, &["healthy", "trailing"], CheckLevel::Full, None).unwrap_err();
    let subset_doc = subset_fail.report.unwrap();
    strict(&subset_doc);
    let [first_sel, second_sel] = tops(&subset_doc) else { panic!("expected 2 selected tops") };
    let first_diag = &items(first_sel, "diagnostics")[0];
    assert_eq!(get(get(first_diag, "extra"), "stage").as_str(), Some("extraction"));
    assert_eq!(get(get(first_diag, "extra"), "logical_root_id").as_str(), Some("healthy"));
    let second_diag = &items(second_sel, "diagnostics")[0];
    assert_eq!(get(second_diag, "message").as_str(), Some("not visited after resource abort"));
    assert_eq!(get(second_diag, "extra"), &obj([("resource", "limit:number-size".into())]));
}
