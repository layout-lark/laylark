use super::*;
use laylark_compare::ExitCode;
use laylark_eval::LoadOverride;
use laylark_host::Blob;

const PRIVATE: &str = r#"from __future__ import laylark_0_2
@abstract
class WireTech(BaseTech):
    wire = ABSTRACT
class Demo(WireTech):
    wire = layer(907, 3)
    dbu = 0.001
    grid = 0.001
    layer_map = layer_map({(907, 3): layer(907, 3)})
"#;

pub(super) fn environment(o: &Options<'_>) -> Environment {
    let mut env = Environment::default();
    let Some(tech) = o.technology else { return env };
    if tech.module == "@pdk/tech.lyk" {
        let mut root = RootSnapshot::default();
        root.files.insert("tech.lyk".into(), Blob::from(PRIVATE.as_bytes()));
        // The mounted namespace is independent. Unused modules must stay unread.
        root.files.insert("main.lyk".into(), Blob::from([0xff]));
        root.files.insert("source.gds".into(), Blob::from([0]));
        env.mounts.insert("pdk".into(), "foundry".into());
        env.roots.insert("foundry".into(), root);
    } else {
        env.files.insert("private.lyk".into(), Blob::from(PRIVATE.as_bytes()));
    }
    env
}

pub(super) fn check_result(case: &str, report: &Verification) {
    assert!(
        report.json.starts_with(r#"{"format":"laylark-import-report/1","schema_version":"0.2","#)
    );
    assert!(report.json.contains(r#""evaluation":{"#));
    if case == "fractional" {
        assert!(!report.passed() && report.json.contains("E8-1"), "{}", report.json);
    } else {
        assert!(report.passed(), "{case}: {}", report.json);
    }
}

#[test]
fn in_process() {
    for (case, bytes, o) in cases() {
        let mut files = BTreeMap::new();
        let env = environment(&o);
        let report = import_verified(bytes.into(), &o, &env, |k, v| {
            files.insert(k.to_owned(), v.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(files["import-report.json"], report.json);
        check_result(case, &report);
        let manifest = &files["import-manifest.json"];
        assert!(manifest.contains(r#""schema_version":"0.2""#));
        for (name, body) in &files {
            if name.ends_with(".lyk") {
                check_source(name, body);
            }
        }
        if case.starts_with("mounted") {
            assert!(
                files["main.lyk"]
                    .lines()
                    .any(|l| l == r#"load("@pdk/tech.lyk", ImportImpl="Demo")"#)
            );
            if o.level != Level::L0 {
                assert!(
                    files["cell_0.lyk"]
                        .lines()
                        .any(|l| l == r#"load("@pdk/tech.lyk", ImportInterface="WireTech")"#)
                );
            }
            assert!(manifest.contains(r#""module":"@pdk/tech.lyk""#));
            assert!(report.json.contains(r#""mounts":{"pdk":"foundry"}"#));
            assert!(report.json.contains(r#""root":"foundry""#));
        }
        record_equal!(&format!("verify/{case}.json"), report.json.as_bytes()).unwrap();
    }
}

fn stage(input: &[u8], o: &Options<'_>) -> Files {
    let mut files = Files::new();
    import_gds(input, o, |name, body| {
        files.insert(name.to_owned(), Blob::from(body.as_bytes()));
        Ok(())
    })
    .unwrap();
    files
}

#[test]
fn absolute_labels_are_omitted_from_delivery() {
    let o = mounted_options(Level::L2);
    let input = Blob::from(l2_fixture());
    let files = stage(&input, &o);
    let mut env = environment(&o);
    let verify = |env: &Environment| verify_package(input.clone(), &o, env, &files).unwrap();
    let baseline = verify(&env);
    assert!(baseline.passed());
    for label in [
        r"C:\Users\secret\fab",
        "c:/Users/secret/fab",
        "/home/secret/fab",
        r"\\server\share\secret",
    ] {
        env.roots.get_mut("foundry").unwrap().label = Some(label.into());
        assert_eq!(verify(&env).json, baseline.json);
    }
    env.roots.get_mut("foundry").unwrap().label = Some("Fab 1".into());
    assert!(verify(&env).json.contains(r#""label":"Fab 1""#));
}

#[test]
fn preflight_redacts_only_absolute_pointer_tokens() {
    let o = Options::default();
    let input = Blob::from(diamond(false));
    let check = |env: &Environment, expected: &str| {
        let report = import_verified(input.clone(), &o, env, |_, _| Ok(())).unwrap();
        assert_eq!(report.exit, ExitCode::Invalid);
        assert!(report.json.contains("E4-10"));
        assert!(!report.json.contains("confidential"));
        // Both the importer diagnostic and its E.4 counterpart must agree.
        let field = format!(r#""json_pointer":"{expected}""#);
        assert_eq!(report.json.matches(&field).count(), 2, "{}", report.json);
    };
    for key in
        [r"D:\confidential\foo", "D:/confidential/foo", "/confidential/foo", r"\\confidential\foo"]
    {
        let mut env = Environment::default();
        env.roots.insert(key.into(), RootSnapshot::default());
        check(&env, "/roots/[redacted]");
        let mut env = Environment::default();
        env.mounts.insert(key.into(), "workspace".into());
        check(&env, "/roots/workspace/mounts/[redacted]");
        let mut root = RootSnapshot::default();
        root.mounts.insert(key.into(), "workspace".into());
        let mut env = Environment::default();
        env.roots.insert("fab".into(), root);
        check(&env, "/roots/fab/mounts/[redacted]");
    }
    let mut env = Environment::default();
    env.mounts.insert("bad~/slot".into(), "workspace".into());
    check(&env, "/roots/workspace/mounts/bad~0~1slot");
}

#[test]
fn verified_callbacks_follow_translation_order() {
    let mut b = Gds::start(false);
    // Include double-digit ordinals to distinguish source order from name order.
    for i in 0..12 {
        b.cell(format!("S{i}").as_bytes());
        b.shape(K::Node, false);
        b.end();
    }
    let input = Blob::from(b.finish());
    let o = Options::default();
    let mut plain = Vec::new();
    let summary = import_gds(&input, &o, |name, _| {
        plain.push(name.to_owned());
        Ok(())
    })
    .unwrap();
    let mut raw = vec!["layers.lyk".to_owned()];
    raw.extend((0..12).map(|i| format!("cell_{i}.lyk")));
    assert_eq!(summary.raw_files, raw);
    let mut expected = vec!["tech.lyk".to_owned()];
    expected.extend_from_slice(&raw);
    expected.extend(["main.lyk".to_owned(), "import-manifest.json".to_owned()]);
    assert_eq!(plain, expected);
    expected.push("import-report.json".to_owned());
    let mut names = Vec::new();
    let report = import_verified(input, &o, &Environment::default(), |name, text| {
        names.push(name.to_owned());
        if name == "import-manifest.json" {
            let list = raw.join(r#"",""#);
            assert!(text.contains(&format!(r#""files":["{list}"]"#)));
        }
        Ok(())
    })
    .unwrap();
    assert!(report.passed(), "{}", report.json);
    assert_eq!(names, expected);
}

#[test]
fn edited_sources_must_parse_even_when_disconnected() {
    let o = Options::default();
    let env = Environment::default();
    let input = Blob::from(diamond(false));
    let mut files = stage(&input, &o);
    files.insert("unused.lyk".into(), Blob::from(&b"fail(\"no marker\")\n"[..]));
    let report = verify_package(input.clone(), &o, &env, &files).unwrap();
    assert_eq!(report.exit, ExitCode::Invalid);
    assert!(report.json.contains("syntax_failed"));
    assert!(report.json.contains(r#""comparator_a":{"status":"not_run"}"#));
    files.insert(
        "unused.lyk".into(),
        Blob::from(&b"from __future__ import laylark_0_2\nfail(\"unused\")\n"[..]),
    );
    assert!(verify_package(input, &o, &env, &files).unwrap().passed());
}

#[test]
fn changes_and_failures() {
    let mut b = Gds::start(false);
    b.cell(b"TOP");
    b.shape(K::Text, false);
    b.shape(K::Boundary, false);
    b.end();
    let input = Blob::from(b.finish());
    for level in [Level::L1, Level::L2] {
        let o = Options { level, ..Default::default() };
        let env = Environment::default();
        let original = stage(&input, &o);
        let good = verify_package(input.clone(), &o, &env, &original).unwrap();
        assert!(good.passed(), "{}", good.json);
        let cell = std::str::from_utf8(&original["cell_0.lyk"]).unwrap();
        for (old, new) in [("label", "Label"), ("0.1", "0.2")] {
            let changed = cell.replacen(old, new, 1);
            assert_ne!(cell, changed);
            let mut files = original.clone();
            files.insert("cell_0.lyk".into(), changed.into_bytes().into());
            let result = verify_package(input.clone(), &o, &env, &files).unwrap();
            assert_eq!(result.exit, ExitCode::VerificationFailed, "{}", result.json);
            record_equal!(&format!("verify/{level:?}-{old}.json"), result.json.as_bytes()).unwrap();
        }
        let mut conflict = Environment::default();
        conflict.files.insert(o.source_path.into(), Blob::from([0]));
        assert_eq!(
            verify_package(input.clone(), &o, &conflict, &original).unwrap().exit,
            ExitCode::UsageOrHost
        );
        let small = Environment { max_staged_bytes: 0, ..Default::default() };
        assert_eq!(
            verify_package(input.clone(), &o, &small, &original).unwrap().exit,
            ExitCode::ResourceAbort
        );
        let mut env = Environment { max_model_bytes: 0, ..Default::default() };
        let result = verify_package(input.clone(), &o, &env, &original).unwrap();
        assert_eq!(result.exit, ExitCode::ResourceAbort, "{}", result.json);
        env = Environment::default();
        env.evaluation.steps = 0;
        let result = verify_package(input.clone(), &o, &env, &original).unwrap();
        assert_eq!(result.exit, ExitCode::ResourceAbort, "{}", result.json);
    }
    let failed =
        import_verified(Blob::from([]), &Options::default(), &Environment::default(), |name, _| {
            assert_eq!(name, "import-report.json");
            Ok(())
        })
        .unwrap();
    assert!(!failed.passed() && failed.json.contains("import_failed"));
}

const API: TechClass<'static> = TechClass { module: "@api/demo.lyk", symbol: "Demo" };
const IMPL: TechClass<'static> = TechClass { module: "@fab/private.lyk", symbol: "Private" };
fn mounted() -> Environment {
    let mut env = Environment::default();
    env.mounts.insert("api".into(), "demo".into());
    env.mounts.insert("fab".into(), "private".into());
    for (root, code) in [
        (
            "demo",
            r#"@abstract
class Demo(BaseTech):
    wire = ABSTRACT
    first = ABSTRACT
    alias = ABSTRACT
    number = ABSTRACT
"#,
        ),
        (
            "private",
            r#"load("@contract/demo.lyk", "Demo")
class Private(Demo):
    dbu = 0.001
    grid = 0.001
    wire = layer(903, 9)
    first = layer(901, 2)
    alias = first
    number = 42
    internal = layer(902, 1)
"#,
        ),
    ] {
        let mut snapshot = RootSnapshot::default();
        snapshot.files.insert(
            format!("{root}.lyk"),
            format!("from __future__ import laylark_0_2\n{code}").into_bytes().into(),
        );
        env.roots.insert(root.into(), snapshot);
    }
    env.roots.get_mut("private").unwrap().mounts.insert("contract".into(), "demo".into());
    env
}

#[test]
fn private_layers() {
    let env = mounted();
    let draft = draft_layer_names(&env, API, IMPL, &[(904, 2), (902, 1)]).unwrap();
    assert_eq!(draft.names, [((903, 9), "wire".to_owned())].into(), "{}", draft.json);
    assert_eq!(draft.unresolved, [(901, 2), (902, 1), (904, 2)]);
    assert!(draft.json.contains(r#""aliases":["alias","first"]"#));
    assert!(draft.json.contains(r#""format":"laylark-layer-names/2","schema_version":"0.2""#));
    assert!(!draft.json.contains("internal"));
    assert_eq!(draft.json, draft_layer_names(&env, API, IMPL, &[(902, 1), (904, 2)]).unwrap().json);
    record_equal!("verify/layers.json", draft.json.as_bytes()).unwrap();
    assert!(
        draft_layer_names(&env, TechClass { module: "@absent/demo.lyk", ..API }, IMPL, &[])
            .is_err()
    );
    let limited = Environment { max_probe_runs: 0, ..mounted() };
    assert!(matches!(draft_layer_names(&limited, API, IMPL, &[]), Err(Error::Limit)));
    let mut bad = mounted();
    bad.roots.get_mut("demo").unwrap().files.insert(
        "demo.lyk".into(),
        Blob::from(&b"from __future__ import laylark_0_2\nDemo = 1\n"[..]),
    );
    assert!(draft_layer_names(&bad, API, IMPL, &[]).is_err());
}

#[test]
fn local_layer_draft_accepts_a_technology_file() {
    let mut env = Environment::default();
    env.files.insert("tech.lyk".into(), Blob::from(PRIVATE.as_bytes()));
    let api = TechClass { module: "tech.lyk", symbol: "WireTech" };
    let implementation = TechClass { module: "./tech.lyk", symbol: "Demo" };
    let draft = draft_layer_names(&env, api, implementation, &[]).unwrap();
    assert_eq!(draft.names, clean().layer_names);
    assert_eq!(draft.json.matches(r#""module":"./tech.lyk""#).count(), 2);
}

#[test]
fn layer_draft_requires_an_interface_class() {
    let mut env = Environment::default();
    let source = format!("{PRIVATE}Both = (WireTech,)\n");
    env.files.insert("tech.lyk".into(), source.into_bytes().into());
    let api = TechClass { module: "./tech.lyk", symbol: "Both" };
    let implementation = TechClass { symbol: "Demo", ..api };
    assert!(matches!(
        draft_layer_names(&env, api, implementation, &[]),
        Err(Error::InvalidInterface)
    ));
}

#[test]
fn reserved_outputs_never_reach_sink() {
    let mut b = Gds::start(false);
    b.cell(b"TOP");
    b.shape(K::Boundary, false);
    b.end();
    let input = Blob::from(b.finish());
    for path in [
        "import-report.json",
        "import-report.json/x",
        "MAIN.lyk",
        "Cell_0.lyk",
        "IMPORT-REPORT.JSON",
        "Import-Manifest.Json/sub",
        "Tech.LYK",
        "Layers.lyk/a",
    ] {
        for source in [true, false] {
            let mut env = Environment::default();
            let mut o = Options { level: Level::L0, ..Default::default() };
            if source {
                o.source_path = path;
            } else {
                env.files.insert(path.into(), Blob::from([1]));
            }
            let result =
                import_verified(input.clone(), &o, &env, |_, _| panic!("published over {path}"))
                    .unwrap();
            assert_eq!(result.exit, ExitCode::UsageOrHost, "{path}");
            assert_eq!(
                verify_package(input.clone(), &o, &env, &stage(&input, &o)).unwrap().exit,
                ExitCode::UsageOrHost
            );
        }
    }
    let o = Options::default();
    let mut files = stage(&input, &o);
    files.insert("IMPORT-REPORT.JSON/sub.lyk".into(), Blob::from([]));
    assert_eq!(
        verify_package(input.clone(), &o, &Environment::default(), &files).unwrap().exit,
        ExitCode::UsageOrHost
    );
    for (a, b) in [("A", "a/b"), ("B/b", "b"), ("C", "c")] {
        let mut env = Environment::default();
        env.files.insert(a.into(), Blob::from([0]));
        env.files.insert(b.into(), Blob::from([0]));
        assert!(matches!(memory::Job::new(&env), Err(Error::Snapshot)));
    }
}

fn members(decls: &str, body: &str) -> Environment {
    let mut env = mounted();
    for (file, content) in [("demo", decls), ("private", body)] {
        let blob = env.roots.get_mut(file).unwrap().files.get_mut(&format!("{file}.lyk")).unwrap();
        let s = std::str::from_utf8(blob).unwrap();
        *blob = format!("{}{content}\n", &s[..s.find("    wire =").unwrap()]).into_bytes().into();
    }
    env
}

#[test]
fn symbol_overrides_bind_across_roots_before_slot_lookup() {
    let o = mounted_options(Level::L2);
    let mut env = members("    wire = ABSTRACT", "    wire = layer(907, 3)");
    env.mounts.clear();
    let redirect = |from: &str, root: &str, symbol: &str| LoadOverride {
        caller_root: "workspace".into(),
        caller_file: None,
        from_path: "@pdk/tech.lyk".into(),
        from_symbol: from.into(),
        to_root: root.into(),
        to_path: format!("{root}.lyk"),
        to_symbol: symbol.into(),
    };
    // The file rule must win over the root-wide one. The implementation
    // reaches the same interface through its own local slot.
    env.load_overrides = vec![
        redirect("WireTech", "demo", "Demo"),
        redirect("Demo", "private", "Absent"),
        LoadOverride {
            caller_file: Some("./main.lyk".into()),
            ..redirect("Demo", "private", "Private")
        },
    ];
    let api = TechClass { module: "@pdk/tech.lyk", symbol: "WireTech" };
    let implementation = TechClass { symbol: "Demo", ..api };
    let draft = draft_layer_names(&env, api, implementation, &[]).unwrap();
    assert_eq!(draft.names, o.layer_names);
    assert!(draft.json.contains(r#""module":"@pdk/tech.lyk""#));
    let input = Blob::from(l2_fixture());
    let files = stage(&input, &o);
    let report = verify_package(input.clone(), &o, &env, &files).unwrap();
    assert!(report.passed(), "{}", report.json);
    assert!(report.json.contains(r#""load_overrides":["#));
    assert!(report.json.contains(r#""to_symbol":"Absent""#));
    assert!(report.json.contains(r#""caller_file":"main.lyk""#));
    record_equal!("verify/redirect.json", report.json.as_bytes()).unwrap();

    env.load_overrides.pop();
    let report = verify_package(input, &o, &env, &files).unwrap();
    assert_eq!(report.exit, ExitCode::Invalid);
    assert!(report.json.contains("E4-2"));
}

#[test]
fn mounts_are_explicit_and_preflight_checks_unused_rows() {
    let input = Blob::from(l2_fixture());
    let mut o = mounted_options(Level::L2);
    let mut env = environment(&o);
    let check = |o: &Options<'_>, env: &Environment, code: &str| {
        let report = import_verified(input.clone(), o, env, |_, _| Ok(())).unwrap();
        assert_eq!(report.exit, ExitCode::Invalid, "{}", report.json);
        assert!(report.json.contains(code), "{}", report.json);
        assert!(report.json.contains(r#""comparator_a":{"status":"not_run"}"#));
    };
    env.mounts.clear();
    check(&o, &env, "E4-9");
    env.mounts.insert("pdk".into(), "foundry".into());
    env.mounts.insert("unused".into(), "absent".into());
    check(&o, &env, "E4-10");
    env.mounts.remove("unused");
    o.technology.as_mut().unwrap().module = "@pdk/_hidden.lyk";
    env.roots
        .get_mut("foundry")
        .unwrap()
        .files
        .insert("_hidden.lyk".into(), Blob::from(PRIVATE.as_bytes()));
    check(&o, &env, "E4-2");
    o.technology.as_mut().unwrap().module = "@pdk/absent.lyk";
    check(&o, &env, "E4-1");
}

#[test]
fn local_paths_keep_their_workspace_identity() {
    let input = Blob::from(l2_fixture());
    for (module, path) in [("private.lyk", "private.lyk"), ("./@pdk/tech.lyk", "@pdk/tech.lyk")] {
        let mut o = clean();
        o.technology.as_mut().unwrap().module = module;
        let mut env = Environment::default();
        env.files.insert(path.into(), Blob::from(PRIVATE.as_bytes()));
        let files = stage(&input, &o);
        let main = std::str::from_utf8(&files["main.lyk"]).unwrap();
        assert!(main.contains(&format!(r#"load("./{path}", "#)));
        let report = verify_package(input.clone(), &o, &env, &files).unwrap();
        assert!(report.passed(), "{}", report.json);
    }
}

#[test]
fn mounted_snapshots_share_the_limit_and_isolate_filenames() {
    let mut env = Environment::default();
    env.files.insert("x".into(), Blob::from([0]));
    let mut root = RootSnapshot::default();
    root.files.insert("x".into(), Blob::from([1]));
    env.roots.insert("fab".into(), root);
    env.max_staged_bytes = 1;
    assert!(matches!(memory::Job::new(&env), Err(Error::Limit)));
    env.max_staged_bytes = 2;
    assert!(memory::Job::new(&env).is_ok());
    env.roots.get_mut("fab").unwrap().files.insert("X/sub".into(), Blob::from([]));
    assert!(matches!(memory::Job::new(&env), Err(Error::Snapshot)));
    env.roots.clear();
    env.roots.insert("workspace".into(), RootSnapshot::default());
    assert!(matches!(memory::Job::new(&env), Err(Error::Snapshot)));
}

#[test]
fn candidate_budget_is_independent() {
    let mut api = String::new();
    let mut implementation = String::new();
    for i in 1..=257 {
        api.push_str(&format!("    wire{i} = ABSTRACT\n"));
        implementation.push_str(&format!("    wire{i} = layer({i}, 3)\n"));
        if i >= 256 {
            let mut env = members(&api, &implementation);
            env.max_probe_runs = 1;
            let result = draft_layer_names(&env, API, IMPL, &[]);
            if i == 256 {
                assert_eq!(result.unwrap().names.len(), 256);
            } else {
                assert!(matches!(result, Err(Error::Limit)));
                env.max_candidates = 257;
                assert_eq!(draft_layer_names(&env, API, IMPL, &[]).unwrap().names.len(), 257);
            }
        }
    }
}

#[test]
fn normalized_aliases() {
    let mut env = members(
        "    wire = ABSTRACT\n    \u{ff2d}1 = ABSTRACT",
        "    wire = layer(7, 9)\n    \u{ff2d}1 = wire",
    );
    let draft = draft_layer_names(&env, API, IMPL, &[]).unwrap();
    assert!(
        draft.names.is_empty() && draft.json.contains(r#""aliases":["M1","wire"]"#),
        "{}",
        draft.json
    );
    env.files.insert(
        "extra/unused.lyk".into(),
        Blob::from(&b"from __future__ import laylark_0_2\nM1 = 42\n"[..]),
    );
    assert_eq!(draft.json, draft_layer_names(&env, API, IMPL, &[]).unwrap().json);
    record_equal!("verify/aliases.json", draft.json.as_bytes()).unwrap();
}

#[test]
fn physical_members_only() {
    let mut env = members(
        "    wire = ABSTRACT\n    inv = ABSTRACT\n    special = ABSTRACT\n    BaseTech = ABSTRACT",
        "    wire = layer(7, 9)\n    inv = wire.neg\n    special = layer(-1, 2)\n    BaseTech = layer(8, 0)",
    );
    let draft = draft_layer_names(&env, API, IMPL, &[(8, 0)]).unwrap();
    assert_eq!(draft.names, [((7, 9), "wire".to_owned())].into());
    assert_eq!(draft.unresolved, [(8, 0)]);
    record_equal!("verify/physical.json", draft.json.as_bytes()).unwrap();
    env.evaluation.steps = 0;
    assert!(matches!(
        draft_layer_names(&env, API, IMPL, &[]),
        Err(Error::Evaluation(laylark_eval::EvalError::Diagnostic(d)))
            if d.kind == laylark_diag::Kind::ResourceAbort
    ));
    let bad = members("    wire = ABSTRACT", "    wire = layer(7, 1 / 0)");
    assert!(matches!(
        draft_layer_names(&bad, API, IMPL, &[]),
        Err(Error::Evaluation(laylark_eval::EvalError::Diagnostic(_)))
    ));
}
