//! Spec 4.1–4.3, E.5 and I-10. Exercise logical identity through framed LSP requests.
use super::*;

const TOP: &str = "file:///ws/app/sub/main.lyk";
const UTIL: &str = "file:///ws/lib%20two/util.lyk";
const FIX: &str = "file:///ws/fix/util.lyk";
const CONFIG: &str = r#"{
  "schema":"laylark.eval_config", "schema_version":"0.2",
  "entry_root":"top", "entry_file":"sub/main.lyk",
  "roots":{
    "top":{"path":"./app","mounts":{"lib":"library"}},
    "library":{"path":"lib two","label":"display only","mounts":{"lib":"patch"}},
    "patch":{"path":"fix","gds_names":null,"mounts":null}
  },
  "load_overrides":[
    {"caller_root":"top","from_path":"@lib/util.lyk","from_symbol":"A","to_root":"library","to_path":"base.lyk","to_symbol":"fallback"},
    {"caller_root":"top","caller_file":"./sub/./main.lyk","from_path":"@lib/./util.lyk","from_symbol":"A","to_root":"patch","to_path":"./util.lyk","to_symbol":"actual"},
    {"caller_root":"patch","from_path":"./util.lyk","from_symbol":"actual","to_root":"library","to_path":"base.lyk","to_symbol":"fallback"},
    {"caller_root":"top","from_path":"@absent/_private.lyk","from_symbol":"Missing","to_root":"patch","to_path":"util.lyk","to_symbol":"actual"},
    {"caller_root":"top","from_path":"./binding.lyk","from_symbol":"Local","to_root":"patch","to_path":"util.lyk","to_symbol":"actual"}
  ]
}"#;

fn configured(config: &str) -> Server {
    let mut host = MemHost::new();
    let ws = host.add_root(RootKind::Workspace, "");
    let path = |name| VPath::new(ws, name).unwrap();
    host.insert_file(&path("eval-config.json"), config).unwrap();
    for (file, body) in [
        ("app/sub/main.lyk", "x = 1\n"),
        ("app/sub/_local.lyk", "X = 7\n"),
        ("app/sub/@lib/util.lyk", "A = 999\n"),
        ("lib two/util.lyk", "load('@lib/util.lyk', 'actual')\nB = 22\n_private = 10\n"),
        ("lib two/_dir/a.lyk", "A = 1\n"),
        ("lib two/base.lyk", "fallback = 33\n"),
        ("fix/util.lyk", "def actual(n: int):\n    'patched'\n    return n\n"),
    ] {
        host.insert_file(&path(file), format!("{MARKER}{body}")).unwrap();
    }
    host.insert_link(&path("lib two/escape"), "../fix").unwrap();
    let mut s = Server::with_workspace(Workspace::new(Arc::new(host), "file:///ws").unwrap());
    send(&mut s, INIT);
    send(&mut s, READY);
    s
}

fn ask(s: &mut Server, method: &str, line: u32, col: u32) -> String {
    send(s, &query(method, line, col).replace(MAIN, TOP))
}

fn save(s: &mut Server) -> String {
    send(s, &SAVE.replace(MAIN, TOP))
}

#[test]
fn one_load_can_target_distinct_roots_and_renamed_exports() {
    let mut s = configured(CONFIG);
    send(&mut s, &doc(TOP, "load('@lib/./util.lyk', 'B', f='A')\nx = f(B)\n"));
    let report = save(&mut s);
    assert!(report.contains(r#""diagnostics":[]"#), "{report}");
    for (line, col) in [(1, 29), (1, 32), (2, 4)] {
        let jump = ask(&mut s, "definition", line, col);
        assert!(jump.contains(FIX) && jump.contains(r#""line":1,"character":4"#), "{jump}");
        assert!(ask(&mut s, "hover", line, col).contains("patched"));
    }
    assert!(ask(&mut s, "definition", 2, 6).contains(UTIL));
    assert!(ask(&mut s, "hover", 2, 6).contains("int = 22"));
    let items = ask(&mut s, "completion", 2, 0);
    assert!(items.contains(r#""label":"f","detail":"actual(n: int)"#), "{items}");
    assert!(items.contains(r#""label":"B","detail":"int = 22""#));
    let path = ask(&mut s, "definition", 1, 8);
    assert!(path.contains(UTIL) && path.contains(FIX), "{path}");
    let path_hover = ask(&mut s, "hover", 1, 8);
    assert!(path_hover.contains("library/util.lyk") && path_hover.contains("patch/util.lyk"));
    let symbols = ask(&mut s, "completion", 1, 25);
    assert!(symbols.contains(r#""label":"A","detail":"actual(n: int)"#), "{symbols}");
    assert!(symbols.contains(r#""label":"B""#) && !symbols.contains("_private"));
    assert!(!symbols.contains(r#""label":"actual""#));
    let outline = ask(&mut s, "documentSymbol", 0, 0);
    assert!(
        outline.contains(r#""name":"f""#)
            && outline.contains(r#""detail":"patch/util.lyk:actual""#),
        "{outline}"
    );
    assert!(outline.contains(r#""detail":"library/util.lyk:B""#));
    let refs = ask(&mut s, "references", 2, 4);
    assert!(!refs.contains(r#""line":2,"character":6"#), "{refs}");
    let other = "file:///ws/app/other.lyk";
    send(&mut s, &doc(other, "load('@lib/util.lyk', 'A')\nx = A\n"));
    let hover = send(&mut s, &query("hover", 2, 4).replace(MAIN, other));
    assert!(hover.contains("int = 33"), "{hover}");
}

#[test]
fn normalized_local_redirects_and_unmounted_private_paths_skip_original_lookup() {
    for (raw, name) in [("../binding.lyk", "Local"), ("@absent/_private.lyk", "Missing")] {
        let mut s = configured(CONFIG);
        let line = format!("load('{raw}', f='{name}')");
        send(&mut s, &doc(TOP, &format!("{line}\ny = f(1)\n")));
        assert!(save(&mut s).contains(r#""diagnostics":[]"#));
        let reply = ask(&mut s, "completion", 1, u32::try_from(line.len() - 2).unwrap());
        assert!(
            reply.contains(&format!(r#""label":"{name}","detail":"actual(n: int)""#)),
            "{reply}"
        );
        assert!(ask(&mut s, "definition", 2, 4).contains(FIX));
        assert!(ask(&mut s, "hover", 2, 4).contains("actual(n: int)"));
    }
    for (raw, name, expected) in [("./@lib/util.lyk", "A", "999"), ("./_local.lyk", "X", "7")] {
        let mut s = configured(CONFIG);
        send(&mut s, &doc(TOP, &format!("load('{raw}', '{name}')\ny = {name}\n")));
        assert!(ask(&mut s, "hover", 2, 4).contains(&format!("int = {expected}")));
    }
}

#[test]
fn privacy_missing_mount_and_physical_containment() {
    for (path, symbol, code) in [
        ("@bad/util.lyk", "A", "E4-9"),
        ("@absent/_private.lyk", "Other", "E4-9"),
        ("@lib/_dir/a.lyk", "A", "E4-2"),
        ("@lib/_private.lyk", "A", "E4-2"),
        ("@lib/util.lyk", "_private", "E4-2"),
        ("@lib/util.lyk", "actual", "E4-2"),
        ("@lib/escape/util.lyk", "actual", "E4-1"),
        ("../../fix/util.lyk", "actual", "E4-1"),
    ] {
        let mut s = configured(CONFIG);
        send(&mut s, &doc(TOP, &format!("load('{path}', f='{symbol}')\nx = f\n")));
        let report = save(&mut s);
        assert!(
            report.contains(code) && report.contains(r#""root":"top","file":"sub/main.lyk""#),
            "{path} {symbol} {report}"
        );
        let jump = ask(&mut s, "definition", 2, 4);
        assert!(!jump.contains(UTIL) && !jump.contains(FIX), "{jump}");
    }
}

#[test]
fn overlays_retain_logical_locations_and_original_editor_uris() {
    let mut s = configured(CONFIG);
    send(&mut s, &doc(TOP, "load('@lib/util.lyk', 'B')\nx = B\n"));
    let open_uri = "file:///ws/lib%20two/%75til.lyk";
    send(&mut s, &doc(open_uri, "# opened\nB = 55\n"));
    let jump = ask(&mut s, "definition", 2, 4);
    assert!(jump.contains(open_uri) && jump.contains(r#""line":2,"character":0"#), "{jump}");
    assert!(ask(&mut s, "hover", 2, 4).contains("int = 55"));
    send(&mut s, &doc(FIX, "x = '😀'; fail('nested')\nactual = 1\n"));
    send(&mut s, &CLOSE.replace(LIB, open_uri));
    let report = save(&mut s);
    assert!(report.contains(FIX) && report.contains(r#""line":1,"character":10"#), "{report}");
    assert!(report.contains(r#""root":"patch","file":"util.lyk","line":2,"col":10"#), "{report}");
    assert!(report.contains(r#""root":"library","file":"util.lyk""#));
    assert!(report.contains(r#""root":"top","file":"sub/main.lyk""#));
    let cleared = send(&mut s, &CLOSE.replace(LIB, FIX));
    assert!(cleared.contains(FIX));
    assert!(save(&mut s).contains(r#""diagnostics":[]"#));
}

#[test]
fn invalid_path_is_deferred_and_does_not_discard_bindings() {
    let mut s = configured(CONFIG);
    let opened = send(&mut s, &doc(TOP, "load('@bad/../util.lyk', 'A')\nlocal = 5\ny = local\n"));
    assert!(opened.contains(r#""diagnostics":[]"#), "{opened}");
    let report = save(&mut s);
    assert!(
        report.contains("E4-1") && report.contains(r#""start":{"line":1,"character":5}"#),
        "{report}"
    );
    assert!(ask(&mut s, "definition", 3, 4).contains(r#""line":2,"character":0"#));
    assert!(ask(&mut s, "hover", 3, 4).contains("module variable"));
    assert!(ask(&mut s, "completion", 3, 4).contains(r#""label":"local""#));
    let mut s = configured(CONFIG);
    send(&mut s, &doc(TOP, "x = 1 / 0\nload('/bad.lyk', 'A')\n"));
    assert!(save(&mut s).contains("E2-1"));
}

#[test]
fn references_follow_aliases_without_including_shadowed_names() {
    let mut s = configured(CONFIG);
    send(&mut s, &doc(TOP, "load('@lib/util.lyk', f='A')\ndef unrelated(f): return f\nx = f(2)\n"));
    send(&mut s, &doc(FIX, "def actual(n): return n\ny = actual(3)\n"));
    let with_declaration = |uri: &str, line, col| {
        query("references", line, col)
            .replace(MAIN, uri)
            .replace(r#""params":{"#, r#""params":{"context":{"includeDeclaration":true},"#)
    };
    let refs = send(&mut s, &with_declaration(TOP, 3, 4));
    assert_eq!(refs.matches(TOP).count(), 2, "{refs}");
    assert_eq!(refs.matches(FIX).count(), 2, "{refs}");
    assert_eq!(refs, send(&mut s, &with_declaration(FIX, 1, 5)));
    let uses = ask(&mut s, "references", 3, 4);
    assert_eq!(uses.matches(FIX).count(), 1, "{uses}");
    assert_eq!(uses.matches(TOP).count(), 2);
}

#[test]
fn invalid_and_unused_configuration_is_not_silently_ignored() {
    for cfg in [
        CONFIG.replace(r#""mounts":null"#, r#""mounts":{"unused":"unknown"}"#),
        CONFIG.replace(r#""label":"display only""#, r#""label":"a","label":"b""#),
        CONFIG.replace(r#""path":"fix""#, r#""path":"fix","unknown":1"#),
        CONFIG.replace(r#""path":"fix""#, r#""path":"../denied""#),
        CONFIG.replace(r#""to_path":"base.lyk""#, r#""to_path":"_private.lyk""#),
        CONFIG.replace("sub/main.lyk", "sub/missing.lyk"),
        CONFIG.replace(r#""schema_version":"0.2""#, r#""schema_version":"0.1""#),
    ] {
        let mut s = configured(&cfg);
        send(&mut s, &doc(TOP, "fail('preflight must win')\n"));
        let report = save(&mut s);
        assert!(report.contains("E4-10") && !report.contains("E2-9"), "{report}");
    }
}

#[test]
fn unsaved_configuration_replaces_and_restores_routes() {
    let mut s = configured(CONFIG);
    send(&mut s, &doc(TOP, "load('@lib/util.lyk', 'B')\nx = B\n"));
    assert!(ask(&mut s, "hover", 2, 4).contains("int = 22"));
    let uri = "file:///ws/eval-config.json";
    let cfg = CONFIG.replace(r#""lib":"library""#, r#""other":"library""#);
    let reply = send(&mut s, &open(&cfg).replace("untitled:测试", uri));
    assert!(reply.contains(r#""diagnostics":[]"#), "{reply}");
    assert!(save(&mut s).contains("E4-9"));
    let cleared = send(&mut s, &CLOSE.replace(LIB, uri));
    assert!(cleared.contains(TOP) && cleared.contains(r#""diagnostics":[]"#));
    assert!(ask(&mut s, "hover", 2, 4).contains("int = 22"));
}

#[test]
fn explicit_external_grant_and_unsaved_mounted_file() {
    let mut host = MemHost::new();
    let ws = host.add_root(RootKind::Workspace, "/ws");
    let external = host.add_root(RootKind::Mounted, "/vendor");
    host.insert_file(
        &VPath::new(ws, "eval-config.json").unwrap(),
        r#"{"roots":{"app":{"path":".","mounts":{"lib":"v"}},"v":{"path":"../vendor"}}}"#,
    )
    .unwrap();
    host.insert_file(&VPath::new(external, "api.lyk").unwrap(), format!("{MARKER}value=1\n"))
        .unwrap();
    let mut s = Server::with_workspace(Workspace::new(Arc::new(host), "file:///ws").unwrap());
    send(&mut s, INIT);
    send(&mut s, READY);
    send(&mut s, &doc(MAIN, "load('@lib/api.lyk', 'value')\nx=value\n"));
    let uri = "file:///vendor/api.lyk";
    assert!(send(&mut s, &query("definition", 2, 2)).contains(uri));
    send(&mut s, &doc(uri, "value=9\n"));
    assert!(send(&mut s, &query("hover", 2, 2)).contains("int = 9"));
    send(&mut s, &CLOSE.replace(LIB, uri));
    assert!(send(&mut s, &query("hover", 2, 2)).contains("int = 1"));
}

#[test]
fn two_logical_mounts_of_one_directory_keep_distinct_slot_tables() {
    let mut s = configured(
        r#"{"roots":{
        "app":{"path":"app","mounts":{"a":"left","b":"right"}},
        "left":{"path":"shared","mounts":{"v":"lib"}},
        "right":{"path":"shared","mounts":{"v":"fix"}},
        "lib":{"path":"lib two"},"fix":{"path":"fix"}
    }}"#,
    );
    send(&mut s, &doc(UTIL, "X = 1\n"));
    send(&mut s, &doc(FIX, "X = 2\n"));
    send(&mut s, &doc("file:///ws/shared/adapter.lyk", "load('@v/util.lyk', 'X')\nanswer=X\n"));
    send(
        &mut s,
        &doc(
            TOP,
            "load('@a/adapter.lyk', a='answer')\nload('@b/adapter.lyk', b='answer')\nx=a+b\n",
        ),
    );
    assert!(save(&mut s).contains(r#""diagnostics":[]"#));
    let left = ask(&mut s, "hover", 3, 2);
    let right = ask(&mut s, "hover", 3, 4);
    assert!(left.contains("int = 1") && right.contains("int = 2"), "{left}\n{right}");
}

#[test]
fn implicit_workspace_reports_unmounted_slot_and_rejects_old_markers_on_save() {
    let mut s = server();
    send(&mut s, &doc(MAIN, "load('@missing/foo.lyk', 'X')\n"));
    let report = send(&mut s, SAVE);
    assert!(
        report.contains("E4-9") && report.contains(r#""root":"workspace","file":"main.lyk""#),
        "{report}"
    );
    assert!(report.contains(r#""start":{"line":1,"character":5}"#));
    send(&mut s, &CLOSE.replace(LIB, MAIN));
    let old = doc(MAIN, "x = 1\n").replace("laylark_0_2", "laylark_0_1");
    assert!(send(&mut s, &old).contains("E1-1"));
    assert!(send(&mut s, SAVE).contains("E1-1"));
}

#[test]
fn configured_locators_are_checked_without_executing_unrelated_entries() {
    let uri = "file:///ws/app/other.lyk";
    for (file, expected) in [("sub/main.lyk", r#""diagnostics":[]"#), ("gone.lyk", "E4-10")] {
        let mut s = configured(
            &CONFIG.replace(r#""entry_file":"sub/main.lyk""#, &format!(r#""entry_file":"{file}""#)),
        );
        send(&mut s, &doc(TOP, "fail('do not evaluate this entry')\n"));
        send(&mut s, &doc(uri, "x = 1\n"));
        let saved = send(&mut s, &SAVE.replace(MAIN, uri));
        assert!(saved.contains(expected) && !saved.contains("E2-9"), "{saved}");
    }
}

#[test]
fn single_cell_uses_the_same_assembly_and_validates_cross_root_tech() {
    let cfg = CONFIG.replace(
        r#""entry_root":"top", "entry_file":"sub/main.lyk""#,
        r#""single_cell":{
        "root":"top","file":"sub/main.lyk","cell":"Test",
        "tech":{"root":"library","file":"util.lyk","class":"Tech"},
        "dbu":{"num":"1","den":"1","text":"1"},"grid":{"num":"1","den":"1","text":"1"}
    }"#,
    );
    let mut s = configured(&cfg);
    send(&mut s, &doc(TOP, "load('@lib/util.lyk', 'B')\ny=B\n"));
    assert!(ask(&mut s, "definition", 2, 2).contains(UTIL));
    let mut s = configured(&cfg.replace(r#""file":"util.lyk""#, r#""file":"_dir/a.lyk""#));
    send(&mut s, &doc(TOP, "x = 1\n"));
    assert!(save(&mut s).contains("E4-10"));
}

#[test]
fn unused_invalid_gds_template_is_preflighted() {
    let mut s = configured(
        &CONFIG
            .replace(r#""gds_names":null"#, r#""gds_names":[{"pattern":"*","template":"{bad}"}]"#),
    );
    send(&mut s, &doc(TOP, "fail('do not run')\n"));
    assert!(save(&mut s).contains("E11-5"));
}

// Spec 4.2.3(5), E.5. Only shape checks run at this stage.
#[test]
fn netlist_binding_is_validated_before_executing_the_editor_module() {
    for (binding, code) in [
        ("7", "E4-10"),
        (r#"{"netlist":"n","subckt":"s","netmap":{"a":1}}"#, "E4-10"),
        (r#"{"netlist":"n","subckt":"s","devmap":[]}"#, "E4-10"),
        (r#"{"netlist":"n","subckt":"s","extra":true}"#, "E4-10"),
        (r#"{"netlist":"","subckt":"s"}"#, "E4-10"),
        (r#"{"netlist":"n"}"#, "E4-10"),
        ("null", "E2-9"),
        (r#"{"netlist":"n","subckt":"s","netmap":null,"devmap":{"a":"b"}}"#, "E2-9"),
    ] {
        let cfg = CONFIG.replace(
            r#""entry_root":"top", "entry_file":"sub/main.lyk""#,
            &format!(
                r#""single_cell":{{
                "root":"top","file":"sub/main.lyk","cell":"Test",
                "tech":{{"root":"library","file":"util.lyk","class":"Tech"}},
                "dbu":{{"num":"1","den":"1","text":"1"}},"grid":{{"num":"1","den":"1","text":"1"}},
                "netlist_binding":{binding}
            }}"#
            ),
        );
        let mut s = configured(&cfg);
        send(&mut s, &doc(TOP, "fail('executed')\n"));
        let report = save(&mut s);
        assert!(report.contains(code), "{binding} {report}");
        assert_eq!(report.contains("executed"), code == "E2-9");
    }
}

#[test]
fn entry_name_is_checked_even_without_a_preferred_entry_file() {
    for (name, code) in [("for", "E4-10"), ("", "E4-10"), ("a-b", "E4-10"), ("芯片", "E2-9")] {
        let cfg = format!(r#"{{"roots":{{"top":{{"path":"app"}}}},"entry_name":"{name}"}}"#);
        let mut s = configured(&cfg);
        send(&mut s, &doc(TOP, "fail('executed')\n"));
        let report = save(&mut s);
        assert!(report.contains(code), "{name} {report}");
        assert_eq!(report.contains("executed"), code == "E2-9");
    }
}

// I-09 supplies the import even when I-10 cannot bind the partial item.
#[test]
fn partial_load_symbols_offer_only_finalized_exports() {
    for (raw, uri) in
        [("./m.lyk", "file:///ws/app/sub/m.lyk"), ("@lib/m.lyk", "file:///ws/lib%20two/m.lyk")]
    {
        for item in ["'Al'", "short='Al'", "'Alpha'"] {
            let mut s = configured(CONFIG);
            send(
                &mut s,
                &doc(
                    uri,
                    "load('./helper.lyk', 'hidden')\nAlpha = 9\ndef Beta(n): return n\n_local = 3\n",
                ),
            );
            send(&mut s, &doc(&uri.replace("m.lyk", "helper.lyk"), "hidden=1\n"));
            let line = format!("load('{raw}', {item})");
            send(&mut s, &doc(TOP, &format!("{line}\n")));
            let cursor = u32::try_from(line.find("Al").unwrap() + 2).unwrap();
            let reply = ask(&mut s, "completion", 1, cursor);
            assert_eq!(reply.matches(r#""label""#).count(), 2, "{line} {reply}");
            assert!(reply.contains(r#""label":"Alpha","detail":"int = 9""#), "{reply}");
            assert!(reply.contains(r#""label":"Beta","detail":"Beta(n)""#), "{reply}");
            if item != "'Alpha'" {
                assert!(save(&mut s).contains("E4-2"));
            }
        }
    }
}

// Spec 4.2.2. A partial item has not loaded its final redirect target yet.
#[test]
fn partial_symbols_verify_the_winning_redirect_on_the_overlay() {
    for (raw, key, uri) in [
        ("./m.lyk", "./sub/m.lyk", "file:///ws/app/sub/m.lyk"),
        ("@lib/./m.lyk", "@lib/m.lyk", "file:///ws/lib%20two/m.lyk"),
    ] {
        let cfg = r#"{
          "roots":{"top":{"path":"app","mounts":{"lib":"library"}},"library":{"path":"lib two"},"patch":{"path":"fix"}},
          "load_overrides":[
            {"caller_root":"top","from_path":"PATH","from_symbol":"Alpha","to_root":"library","to_path":"base.lyk","to_symbol":"fallback"},
            {"caller_root":"top","caller_file":"sub/main.lyk","from_path":"PATH","from_symbol":"Alpha","to_root":"patch","to_path":"patch.lyk","to_symbol":"Renamed"},
            {"caller_root":"patch","from_path":"./patch.lyk","from_symbol":"Renamed","to_root":"library","to_path":"base.lyk","to_symbol":"fallback"}
          ]
        }"#.replace("PATH", key);
        for item in ["'Al'", "a='Al'"] {
            let mut s = configured(&cfg);
            let line = format!("load('{raw}', {item})");
            let col = u32::try_from(line.find("Al").unwrap() + 2).unwrap();
            let patch = "file:///ws/fix/patch.lyk";
            send(&mut s, &doc(TOP, &line));
            send(&mut s, &doc(patch, "Renamed = 91\n"));
            // The override alone can provide Alpha, even without m.lyk.
            let alpha = r#""label":"Alpha","detail":"int = 91""#;
            let only = ask(&mut s, "completion", 1, col);
            assert!(only.contains(alpha) && !only.contains("Renamed"), "{only}");
            send(&mut s, &doc(uri, "Alpha = 1\nBeta = 2\n"));
            let both = ask(&mut s, "completion", 1, col);
            assert!(both.contains(alpha) && both.contains(r#""label":"Beta""#), "{both}");
            assert_eq!(both.matches(r#""label""#).count(), 2);
            let other = "file:///ws/app/sub/other.lyk";
            send(&mut s, &doc(other, &line));
            let root = send(&mut s, &query("completion", 1, col).replace(MAIN, other));
            assert!(root.contains(r#""label":"Alpha","detail":"int = 33""#), "{root}");
            // Neither a missing file nor a non-export may revive a shadowed name.
            send(&mut s, &CLOSE.replace(LIB, patch));
            assert!(!ask(&mut s, "completion", 1, col).contains("Alpha"));
            send(&mut s, &doc(patch, "_Renamed = 91\n"));
            let missing = ask(&mut s, "completion", 1, col);
            assert!(!missing.contains("Alpha") && missing.contains("Beta"), "{missing}");
        }
    }
}

#[test]
fn override_only_completion_on_an_unmounted_slot_excludes_imported_bindings() {
    let mut s = configured(CONFIG);
    let line = "load('@absent/_private.lyk', 'Mi')";
    let col = u32::try_from(line.find("Mi").unwrap() + 2).unwrap();
    send(&mut s, &doc(TOP, line));
    let reply = ask(&mut s, "completion", 1, col);
    assert!(reply.contains(r#""label":"Missing","detail":"actual(n: int)""#), "{reply}");
    send(&mut s, &doc("file:///ws/fix/helper.lyk", "actual = 7\n"));
    send(&mut s, &doc(FIX, "load('./helper.lyk', 'actual')\n"));
    assert!(ask(&mut s, "completion", 1, col).contains(r#""result":[]"#));
}

// Spec 4.2.2. An exact override can succeed without loading m.lyk.
#[test]
fn exact_redirect_keeps_ordinary_import_completions() {
    for (raw, key, uri) in [
        ("./m.lyk", "./sub/m.lyk", "file:///ws/app/sub/m.lyk"),
        ("@lib/m.lyk", "@lib/m.lyk", "file:///ws/lib%20two/m.lyk"),
    ] {
        let cfg = r#"{
          "roots":{"top":{"path":"app","mounts":{"lib":"library"}},"library":{"path":"lib two"},"patch":{"path":"fix"}},
          "load_overrides":[{"caller_root":"top","from_path":"PATH","from_symbol":"Al","to_root":"patch","to_path":"patch.lyk","to_symbol":"Renamed"}]
        }"#.replace("PATH", key);
        for alias in ["", "a="] {
            let mut s = configured(&cfg);
            send(&mut s, &doc(uri, "Alpha = 1\nBeta = 2\n"));
            send(&mut s, &doc("file:///ws/fix/patch.lyk", "Renamed = 91\n"));
            for prefix in ["A", "Al", "Alp"] {
                let line = format!("load('{raw}', {alias}'{prefix}')");
                let col = u32::try_from(line.len() - 2).unwrap();
                send(&mut s, &doc(TOP, &line));
                let reply = ask(&mut s, "completion", 1, col);
                assert_eq!(reply.matches(r#""label""#).count(), 3, "{line} {reply}");
                for (label, value) in [("Al", 91), ("Alpha", 1), ("Beta", 2)] {
                    assert!(
                        reply.contains(&format!(r#""label":"{label}","detail":"int = {value}""#)),
                        "{line} {reply}"
                    );
                }
                send(&mut s, &CLOSE.replace(LIB, TOP));
            }
        }
    }
}
