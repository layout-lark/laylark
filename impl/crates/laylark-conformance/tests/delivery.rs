//! Spec 16.6, 17.3, 19.5 and Appendix E.2-E.5.
use laylark_check::{CheckLevel, Limits, OfflineRequest};
use laylark_conformance::{Json, Role, Verdict, check_config, run_suite};
use laylark_diag::VPath;
use laylark_eval::{Config, deliver};
use laylark_host::{MemHost, RootKind};

const SOURCE: &str = r#"from __future__ import laylark_0_2
class Tech(BaseTech):
    dbu = 0.001
    grid = 0.005
M = layer(1, 0)
@cell(tech=BaseTech, name="top")
def TOP():
    place(box((0,0),(1,1)), layer=M)
    assert_count(sel.own(M), 1, name="one")
    assert_keepout(M, box((0,0),(2,2)), "own", name="area")
    waiver("permit", target="area", max_hits=1)
@entry(tech=Tech, dbu=0.001, grid=0.005)
def main():
    place(TOP())
"#;

fn setup() -> (MemHost, VPath) {
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, "work"));
    host.insert_file(&root.join("src/main.lyk").unwrap(), SOURCE).unwrap();
    (host, root)
}

fn run_manifest(manifest: &str) -> Verdict {
    let (mut host, root) = setup();
    host.insert_file(&root.join("cases.json").unwrap(), manifest).unwrap();
    let mut verdicts = vec![];
    let result = run_suite(&host, &root, Role::Checker, &mut |row| {
        verdicts.push(row.verdict);
        Ok(())
    })
    .unwrap();
    assert_eq!(result.passed + result.failed, 1);
    verdicts[0]
}

#[test]
fn failed_delivery_retains_prior_prints() {
    let (mut host, root) = setup();
    host.insert_file(
        &root.join("fail.lyk").unwrap(),
        "from __future__ import laylark_0_2\nprint(42)\nx = 1 // 0\n",
    )
    .unwrap();
    let manifest = r#"{"cases":[{"file":"fail.lyk","id":"with","expect":{"result":"error","code":"E2-1","events":[{"print":"42"}]}},
        {"file":"fail.lyk","id":"empty","expect":{"result":"error","code":"E2-1","events":[]}}]}"#;
    host.insert_file(&root.join("manifest.json").unwrap(), manifest).unwrap();
    let summary = run_suite(&host, &root, Role::Full, &mut |row| {
        assert_eq!(row.verdict, if row.id == "with" { Verdict::Pass } else { Verdict::Fail });
        Ok(())
    })
    .unwrap();
    assert_eq!((summary.passed, summary.failed), (1, 1));
}

#[test]
fn invalid_checker_contract_or_missing_fixture_is_a_manifest_error() {
    let valid = r#"{"contract":{"evidence":"0.2","report":"0.2","0":0,"auto":"auto","full":"full"},
        "cases":[{"id":"probe","file":"src/main.lyk","files":["src/main.lyk"],"error":"E3-1"}]}"#;
    for invalid in [
        valid.replace("\"contract\":", "\"contract\":\"bad\",\"ignored\":"),
        valid.replace("\"evidence\":\"0.2\"", "\"evidence\":\"9.9\""),
        valid.replace("\"report\":\"0.2\"", "\"report\":\"9.9\""),
        valid.replace("\"0\":0", "\"0\":1"),
        valid.replace("[\"src/main.lyk\"]", "[\"missing.spi\"]"),
    ] {
        let (mut host, root) = setup();
        host.insert_file(&root.join("cases.json").unwrap(), invalid).unwrap();
        assert!(matches!(
            run_suite(&host, &root, Role::Full, &mut |_| panic!("invalid input executed")),
            Err(laylark_conformance::RunError::Manifest(_))
        ));
    }
}

#[test]
fn mixed_net_exit_and_unexecuted_count_are_mandatory() {
    let source = SOURCE
        .replace(
            "    grid = 0.005",
            "    grid = 0.005\n    connectivity = connectivity(conductors=[layer(1, 0)])",
        )
        .replace(
            "    place(box((0,0),(1,1)), layer=M)",
            r#"    place(box((0,0),(1,1)), layer=M)
    place(pin("A", layer=M, label_pos=(0,0)))
    place(pin("B", layer=M, label_pos=(1,0)))
    if False:
        assert_count(sel.self_pins(), 0, name="dead")
    assert_connected(sel.self_pins(), name="mixed")"#,
        );
    let source = source
        .lines()
        .filter(|l| {
            !l.contains("sel.own") && !l.contains("assert_keepout") && !l.contains("waiver(")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let manifest = r#"{"contract":{"evidence":"0.2","report":"0.2","0":0,"auto":"auto","full":"full"},
        "cases":[{"id":"mixed","file":"main.lyk","line":14,"both":{"incomplete":"E16-2",
        "nets":["A","B"],"exit":1,"scheduled":1,"skipped":0,"unexecuted":1}}]}"#;
    for (data, expected) in [
        (manifest.to_owned(), Verdict::Pass),
        (manifest.replace("\"exit\":1", "\"exit\":0"), Verdict::Fail),
        (manifest.replace("\"unexecuted\":1", "\"unexecuted\":77"), Verdict::Fail),
    ] {
        let (mut host, root) = setup();
        host.insert_file(&root.join("main.lyk").unwrap(), &source).unwrap();
        host.insert_file(&root.join("cases.json").unwrap(), data).unwrap();
        run_suite(&host, &root, Role::Checker, &mut |row| {
            assert_eq!(row.verdict, expected, "{row:?}");
            Ok(())
        })
        .unwrap();
    }
}

#[test]
fn quotas_and_counts_have_independent_expectations() {
    let manifest = r#"{"contract":{"evidence":"0.2","report":"0.2","0":0,"1":1,"2":2,"auto":"auto","full":"full"},"cases":[{"file":"src/main.lyk","id":"test/count","depths":["1","2"],
    "both":{"skipped":0,"unexecuted":0,"instances":[
        {"name":"one","cls":"count","path":[],"confirmed":0,"unwaived":0,"selected":1,"status":"satisfied"},
        {"name":"area","cls":"keepout","path":[],"confirmed":1,"unwaived":0,"selected":1,"status":"waived"}],
        "waivers":[{"reason":"permit","hits":1,"suppressed":1,"overflow":0}]}}]}"#;
    assert_eq!(run_manifest(manifest), Verdict::Pass);
    for key in ["hits", "suppressed", "selected", "confirmed"] {
        let damaged = manifest.replace(&format!("\"{key}\":1"), &format!("\"{key}\":2"));
        assert_eq!(run_manifest(&damaged), Verdict::Fail);
    }
}

#[test]
fn e5_roots_are_relative_to_the_config() {
    let (mut host, root) = setup();
    let path = root.join("configs/run.json").unwrap();
    let data = r#"{"schema":"laylark.eval_config","schema_version":"0.2",
        "roots":{"app":{"path":"../src"}},"entry_root":"app","entry_file":"main.lyk",
        "entry_name":"main","check_level":2}"#;
    host.insert_file(&path, data).unwrap();
    let Json::Object(doc) = check_config(&host, &path).unwrap() else { panic!() };
    let Json::Array(reports) = &doc["checks"] else { panic!() };
    let Json::Object(check) = &reports[0] else { panic!() };
    assert_eq!(check["check_level"], Json::Number("2".into()));
    assert_eq!(check["completed"], Json::Bool(true));
    assert!(doc.contains_key("manifest") && doc.contains_key("evidence"));
}

#[test]
fn configured_override_redirects_once_and_preserves_report_bytes() {
    use laylark_eval::{LoadOverride, MountedRoot};
    let (mut host, root) = setup();
    let path = root.join("run.json").unwrap();
    let entry = root.join("main.lyk").unwrap();
    let source = SOURCE.replace("M = layer(1, 0)", "load('@a/lib.lyk', M='metal')");
    host.insert_file(&entry, source).unwrap();
    host.insert_file(
        &root.join("libs/b.lyk").unwrap(),
        "from __future__ import laylark_0_2\nother = layer(1, 0)\n",
    )
    .unwrap();
    let data = r#"{"schema":"laylark.eval_config","schema_version":"0.2",
        "roots":{"workspace":{"path":"."},"b":{"path":"libs"}},
        "entry_root":"workspace","entry_file":"main.lyk","load_overrides":[
        {"caller_root":"workspace","from_path":"@a/lib.lyk","from_symbol":"metal","to_root":"b","to_path":"b.lyk","to_symbol":"other"},
        {"caller_root":"b","from_path":"./b.lyk","from_symbol":"other","to_root":"b","to_path":"missing.lyk","to_symbol":"bad"}]}"#;
    host.insert_file(&path, data).unwrap();
    let Json::Object(doc) = check_config(&host, &path).unwrap() else { panic!() };
    let mut cfg = Config::new(entry);
    cfg.roots.insert("b".into(), MountedRoot::new(root.join("libs").unwrap()));
    for (caller, from, symbol, to, target) in [
        ("workspace", "@a/lib.lyk", "metal", "b.lyk", "other"),
        ("b", "./b.lyk", "other", "missing.lyk", "bad"),
    ] {
        cfg.load_overrides.push(LoadOverride {
            caller_root: caller.into(),
            caller_file: None,
            from_path: from.into(),
            from_symbol: symbol.into(),
            to_root: "b".into(),
            to_path: to.into(),
            to_symbol: target.into(),
        });
    }
    let expected = deliver(&host, &cfg, &Default::default()).unwrap();
    assert!(expected.outcome.is_ok(), "{:?}", expected.outcome.err());
    let encoded = doc["evaluation"].encode().unwrap();
    let report =
        laylark_evidence::EvalReport::decode(encoded.as_bytes(), Default::default()).unwrap();
    assert_eq!(report.encode(), expected.report.encode());
}

#[test]
fn original_bytes_bind_the_report_and_cache() {
    let (host, root) = setup();
    let delivery =
        deliver(&host, &Config::new(root.join("src/main.lyk").unwrap()), &Default::default())
            .unwrap();
    let gds = delivery.outcome.unwrap().gds;
    let data = delivery.evidence.unwrap().encode();
    let mut spaced = data.clone();
    spaced.push(b' ');
    let a = OfflineRequest::decode(&data, &gds, "root:0", Limits::default()).unwrap();
    let b = OfflineRequest::decode(&spaced, &gds, "root:0", Limits::default()).unwrap();
    assert_eq!(a.evidence(), b.evidence());
    let level = CheckLevel::Auto;
    let key = a.cache_key(level, b"", b"", b"").unwrap();
    let other = b.cache_key(level, b"", b"", b"").unwrap();
    assert_ne!(key, other);
    let (first, entry) = key.evaluate(None).unwrap();
    let second = b.check_all(level, None).unwrap();
    let input = |doc: &laylark_evidence::CheckReport| {
        doc.fields()["tops"].as_array().unwrap()[0]
            .get("inputs_md5")
            .unwrap()
            .get("check_evidence")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_ne!(input(&first), input(&second));
    let mut state = laylark_evidence::Md5State::new().unwrap();
    state.update(&spaced).unwrap();
    let mut hash = String::new();
    state.finish().unwrap().write_hex(&mut hash).unwrap();
    assert_eq!(input(&second), hash);
    assert!(laylark_check::restore_report(&other, &entry.unwrap()).unwrap().is_none());
    let bound = b.cache_key(level, b"", b"", b"binding").unwrap();
    assert!(bound.evaluate(None).is_err());
}

#[test]
fn rejected_source_delivers_only_the_diagnostic_report() {
    let (mut host, root) = setup();
    let path = root.join("eval.json").unwrap();
    host.insert_file(
        &path,
        r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"workspace":{"path":"."}},"entry_root":"workspace","entry_file":"bad.lyk"}"#,
    )
    .unwrap();
    host.insert_file(
        &root.join("bad.lyk").unwrap(),
        "from __future__ import laylark_0_2\nx = 1 // 0\n",
    )
    .unwrap();
    let Json::Object(doc) = check_config(&host, &path).unwrap() else { panic!() };
    assert_eq!(doc.len(), 1);
    let Json::Object(report) = &doc["evaluation"] else { panic!() };
    assert_eq!(report["completed"], Json::Bool(false));
    let Json::Array(errors) = &report["diagnostics"] else { panic!() };
    let Json::Object(error) = &errors[0] else { panic!() };
    assert_eq!(error["code"], Json::String("E2-1".into()));
}

#[test]
fn delivery_keeps_print_and_warning_order_on_both_paths() {
    let (mut host, root) = setup();
    for (file, last) in [("ok.lyk", "place(TOP())"), ("bad.lyk", "x = 1 // 0")] {
        let body = format!("    print(42)\n    int(1.0)\n    print(7)\n    {last}");
        let source = SOURCE.replace("    place(TOP())", &body);
        host.insert_file(&root.join(file).unwrap(), source.as_bytes()).unwrap();
    }
    let manifest = r#"{"cases":[{"id":"ok","file":"ok.lyk","expect":{"result":"success"}},
        {"id":"bad","file":"bad.lyk","expect":{"result":"error","code":"E2-1"}}]}"#;
    host.insert_file(&root.join("manifest.json").unwrap(), manifest).unwrap();
    let summary = run_suite(&host, &root, Role::Full, &mut |row| {
        let Json::Object(report) = &row.observation.as_ref().unwrap().report else { panic!() };
        let Json::Array(events) = &report["events"] else { panic!() };
        let [first, Json::Object(second), last] = events.as_slice() else { panic!("{events:?}") };
        assert_eq!(first, &Json::parse(r#"{"print":"42"}"#).unwrap());
        let Json::Object(warning) = &second["warning"] else { panic!() };
        assert_eq!(warning["code"], Json::String("warning:int-from-num".into()));
        assert_eq!(last, &Json::parse(r#"{"print":"7"}"#).unwrap());
        assert_eq!(row.verdict, Verdict::Pass, "{row:?}");
        Ok(())
    })
    .unwrap();
    assert_eq!(summary.passed, 2);
}

const LIMITED: &str = r#"from __future__ import laylark_0_2
class Tech(BaseTech):
    dbu = 0.001
    grid = 0.005
@cell(tech=BaseTech, name="leaf")
def LEAF():
    assert_param_match("x", 1, 1, name="ok")
@cell(tech=BaseTech, name="top")
def TOP():
    place(LEAF())
@entry(tech=Tech, dbu=0.001, grid=0.005)
def main():
    place(TOP())
"#;

#[test]
fn occurrence_abort_requires_exit_two_and_incomplete_evidence() {
    let manifest = r#"{"contract":{"evidence":"0.2","report":"0.2","0":0,"auto":"auto","full":"full"},
    "cases":[{"id":"limit","file":"main.lyk",
    "0":{"instances":[],"skipped":1,"unexecuted":0,"waivers":[]},
    "auto":{"instances":[],"skipped":1,"unexecuted":0,"waivers":[]},
    "full":{"exit":2,"incomplete":"resource_abort","options":["--max-occurrences","1"]}}]}"#;
    let passed = |data: &str| {
        let (mut host, root) = setup();
        host.insert_file(&root.join("main.lyk").unwrap(), LIMITED).unwrap();
        host.insert_file(&root.join("cases.json").unwrap(), data).unwrap();
        let result = run_suite(&host, &root, Role::Checker, &mut |_| Ok(())).unwrap();
        assert_eq!(result.passed + result.failed, 1);
        result.passed
    };
    assert_eq!(passed(manifest), 1);
    assert_eq!(passed(&manifest.replace("\"exit\":2", "\"exit\":0")), 0);
    for extra in [
        r#""unexecuted":77,"#,
        r#""skipped":77,"#,
        r#""instances":[{"status":"violation"}],"#,
        r#""violations":[{}],"#,
        r#""waivers":[{"hits":1}],"#,
        r#""scheduled":77,"#,
        r#""state_counts":{"waived":77},"#,
        r#""site_exec":[77],"#,
        r#""executions":[77],"#,
        r#""nets":["A"],"#,
        r#""other":{},"#,
    ] {
        let data = manifest.replace(r#""exit":2"#, &format!(r#"{extra}"exit":2"#));
        assert_eq!(passed(&data), 0, "ignored {extra}");
    }
}

#[test]
fn explicit_roots_share_occurrence_budget_in_evidence_order() {
    let source = LIMITED.replace("    place(TOP())", "    place(TOP())\n    place(LEAF())");
    let run = |selection: &str| {
        let (mut host, root) = setup();
        let path = root.join("run.json").unwrap();
        host.insert_file(&root.join("main.lyk").unwrap(), source.as_bytes()).unwrap();
        let data = format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2","roots":{{"workspace":{{"path":"."}}}},"entry_root":"workspace","entry_file":"main.lyk",
            "entry_name":"main","check_level":"full","resource_limits":{{"max_occurrences":1}}{selection}}}"#
        );
        host.insert_file(&path, data).unwrap();
        let Json::Object(mut doc) = check_config(&host, &path).unwrap() else { panic!() };
        doc.remove("checks").unwrap()
    };
    let forward = run(r#","check_tops":["root:0","root:1"]"#);
    let reverse = run(r#","check_tops":["root:1","root:0"]"#);
    assert_eq!(forward, reverse);
    for (checks, mode, ids) in [
        (run(""), "default_all_roots", &["root:0", "root:1"][..]),
        (forward, "config_selected", &["root:0", "root:1"][..]),
        (run(r#","check_tops":["root:1"]"#), "config_selected", &["root:1"][..]),
    ] {
        let Json::Array(reports) = checks else { panic!() };
        let [Json::Object(report)] = reports.as_slice() else { panic!() };
        let Json::Array(tops) = &report["tops"] else { panic!() };
        assert_eq!(tops.len(), ids.len());
        for (top, id) in tops.iter().zip(ids) {
            let Json::Object(row) = top else { panic!() };
            let Json::Object(info) = &row["check_top"] else { panic!() };
            assert_eq!(info["selection_mode"], Json::String(mode.into()));
            assert_eq!(info["logical_root_id"], Json::String((*id).into()));
            // The leaf alone fits. After TOP exhausts the budget it must abort.
            assert_eq!(row["completed"], Json::Bool(ids.len() == 1));
            if ids.len() == 2 {
                let Json::Array(diags) = &row["diagnostics"] else { panic!() };
                let [Json::Object(diag)] = diags.as_slice() else { panic!() };
                assert_eq!(diag["code"], Json::String("resource_abort".into()));
            }
        }
    }
}

#[test]
fn occurrence_abort_checks_each_selected_root() {
    let source = LIMITED.replace(
        "@entry(",
        r#"@cell(tech=BaseTech, name="good")
def GOOD():
    assert_count(sel.self_pins(), 0, name="healthy")
@entry("#,
    );
    let healthy = r#"{"instances":[{"name":"healthy","cls":"count","status":"satisfied","confirmed":0,
        "unwaived":0,"path":[],"selected":0}],"skipped":0,"unexecuted":0,"waivers":[]}"#;
    let manifest = r#"{"contract":{"evidence":"0.2","report":"0.2","0":0,"auto":"auto","full":"full"},
        "cases":[{"id":"two","file":"main.lyk",
        "0":{"instances":[],"skipped":1,"unexecuted":0,"waivers":[],"other":HEALTHY},
        "auto":{"instances":[],"skipped":1,"unexecuted":0,"waivers":[],"other":HEALTHY},
        "full":{"exit":2,"incomplete":"resource_abort","options":["--max-occurrences","1"],"other":OTHER}}]}"#
        .replace("HEALTHY", healthy);
    let check = |places: &str, other: &str, expected: Verdict| {
        let (mut host, root) = setup();
        host.insert_file(&root.join("main.lyk").unwrap(), source.replace("place(TOP())", places))
            .unwrap();
        host.insert_file(&root.join("cases.json").unwrap(), manifest.replace("OTHER", other))
            .unwrap();
        let result = run_suite(&host, &root, Role::Checker, &mut |row| {
            assert_eq!(row.verdict, expected, "{:?}", row.reason);
            Ok(())
        })
        .unwrap();
        assert_eq!(result.passed + result.failed, 1);
    };
    let mixed = "place(GOOD())\n    place(TOP())";
    check(mixed, healthy, Verdict::Pass);
    check(mixed, &healthy.replace("satisfied", "violation"), Verdict::Fail);
    check(mixed, &format!(r#"{healthy},"skipped":77"#), Verdict::Fail);
    let both = "place(TOP())\n    place(GOOD())";
    check(both, r#"{"incomplete":"resource_abort"}"#, Verdict::Pass);
    check(both, r#"{"incomplete":"resource_abort","skipped":77}"#, Verdict::Fail);
    check(both, r#"{"incomplete":"resource_abort","exit":0}"#, Verdict::Fail);
}

const EMPTY_ROOT: &str = r#"{"instances":[],"skipped":0,"unexecuted":0,"waivers":[]}"#;

fn check_pair(second: &str, shallow_other: &str, full: &str, expected: Verdict) {
    let source = LIMITED
        .replace(r#"assert_param_match("x", 1, 1, name="ok")"#, "pass")
        .replace("@entry(", "@cell(tech=BaseTech, name=\"good\")\ndef GOOD():\n    pass\n@entry(")
        .replace("    place(TOP())", &format!("    place(TOP())\n    place({second}())"));
    let manifest =
        r#"{"contract":{"evidence":"0.2","report":"0.2","0":0,"auto":"auto","full":"full"},
        "cases":[{"id":"pair","file":"main.lyk","0":SHALLOW,"auto":SHALLOW,"full":FULL}]}"#
            .replace(
                "SHALLOW",
                &EMPTY_ROOT.replacen('{', &format!(r#"{{"other":{shallow_other},"#), 1),
            )
            .replace("FULL", full);
    let (mut host, root) = setup();
    host.insert_file(&root.join("main.lyk").unwrap(), source).unwrap();
    host.insert_file(&root.join("cases.json").unwrap(), manifest).unwrap();
    let result = run_suite(&host, &root, Role::Checker, &mut |row| {
        assert_eq!(row.verdict, expected, "{full}: {:?}", row.reason);
        Ok(())
    })
    .unwrap();
    assert_eq!(result.passed + result.failed, 1);
}

#[test]
fn pair_second_root_exhausts_budget() {
    let full = r#"{"instances":[],"skipped":0,"unexecuted":0,"waivers":[],"exit":2,
        "options":["--max-occurrences","2"],"other":{"incomplete":"resource_abort"}}"#;
    check_pair("GOOD", EMPTY_ROOT, full, Verdict::Pass);
    let no_limit = full.replace("\"2\"", "\"3\"").replace("\"exit\":2", "\"exit\":0");
    check_pair("GOOD", EMPTY_ROOT, &no_limit, Verdict::Fail);
}

#[test]
fn pair_rejects_duplicate_names() {
    for other in ["null", "42", r#"{"unexecuted":77}"#, EMPTY_ROOT] {
        let full = format!(
            r#"{{"instances":[],"skipped":0,"unexecuted":0,"waivers":[],"other":{other}}}"#
        );
        check_pair("TOP", other, &full, Verdict::Fail);
    }
}

#[test]
fn pair_validates_completed_sibling_fields() {
    let full = r#"{"instances":[],"skipped":0,"unexecuted":0,"waivers":[],"other":OTHER}"#;
    check_pair("GOOD", EMPTY_ROOT, &full.replace("OTHER", EMPTY_ROOT), Verdict::Pass);
    for field in [
        r#""incomplete":"E16-2""#,
        r#""incomplete":42"#,
        r#""incomplete":null"#,
        r#""incomplete":{}"#,
        r#""incomplete":[]"#,
        r#""incomplete":"bad""#,
        r#""exit":0"#,
        r#""options":[]"#,
        r#""other":{}"#,
    ] {
        let other = EMPTY_ROOT.replacen('{', &format!("{{{field},"), 1);
        check_pair("GOOD", EMPTY_ROOT, &full.replace("OTHER", &other), Verdict::Fail);
    }
}

#[test]
fn pair_rejects_invalid_primary_incomplete() {
    for value in ["null", "42", "{}", "[]", r#""bad""#] {
        let full = EMPTY_ROOT.replacen(
            '{',
            &format!(r#"{{"other":{EMPTY_ROOT},"incomplete":{value},"#),
            1,
        );
        check_pair("GOOD", EMPTY_ROOT, &full, Verdict::Fail);
    }
}

#[test]
fn assembly_duplicate_is_a_redacted_failure_before_source_loading() {
    let (mut host, root) = setup();
    let path = root.join("run.json").unwrap();
    host.insert_file(
        &path,
        r#"{"schema":"laylark.eval_config","schema_version":"0.2",
        "roots":{"app":{"path":"sensitive-directory","path":"src"}},
        "entry_root":"app","entry_file":"main.lyk"}"#,
    )
    .unwrap();
    let doc = check_config(&host, &path).unwrap();
    let text = doc.encode().unwrap();
    assert!(!text.contains("sensitive-directory"));
    let Json::Object(fields) = doc else { panic!() };
    assert_eq!(fields.len(), 1);
    let Json::Object(report) = &fields["evaluation"] else { panic!() };
    let Json::Array(diagnostics) = &report["diagnostics"] else { panic!() };
    let [Json::Object(diag)] = diagnostics.as_slice() else { panic!() };
    assert_eq!(diag["code"], Json::String("E4-10".into()));
    let Json::Object(context) = &diag["execution_context"] else { panic!() };
    assert_eq!(context["json_pointer"], Json::String("/roots/app/path".into()));
}

#[test]
fn configured_fields_are_compared_even_when_generation_succeeds() {
    let (mut host, root) = setup();
    host.insert_file(
        &root.join("run.json").unwrap(),
        r#"{"schema":"laylark.eval_config",
        "schema_version":"0.2","roots":{"chip":{"path":"src"}},
        "entry_root":"chip","entry_file":"main.lyk"}"#,
    )
    .unwrap();
    let path = root.join("manifest.json").unwrap();
    let manifest = r#"{"cases":[{"id":"one","file":"src/main.lyk","config":"run.json",
        "expect":{"result":"success","fields":{
            "/manifest/generations/0/cell_source":{"root":"chip","file":"main.lyk","cell":"TOP"},
            "/evidence/netlist_snapshots":[],"/evidence/lenient_netlist_rounding":null,
            "/checks/0/tops/0/summary/state_counts/waived":1}}}]}"#;
    for (input, passes) in [
        (manifest.to_string(), 1),
        (manifest.replace("chip", "other"), 0),
        (manifest.replace("waived", "absent"), 0),
        (manifest.replace("null", "false"), 0),
    ] {
        host.insert_file(&path, input).unwrap();
        let result = run_suite(&host, &path, Role::Full, &mut |_| Ok(())).unwrap();
        assert_eq!((result.passed, result.failed), (passes, 1 - passes));
    }
}

#[test]
fn placement_trace_requires_both_sequence_and_equal_geometry() {
    let (mut host, root) = setup();
    let source = SOURCE.replace("    place(box((0,0),(1,1)), layer=M)",
        "    for i in range(2):\n        place(box((0,0),(1,1)), layer=M)\n    place(box((2,0),(3,1)), layer=M)");
    let path = root.join("manifest.json").unwrap();
    let manifest = r#"{"cases":[{"id":"loop","file":"main.lyk","expect":{"result":"success",
        "view":{"structure":"top","line":9,"place_seq":[0,1],"later_line":10,"later":[2],"same_geometry":true}}}]}"#;
    for (src, data, passes) in [
        (source.clone(), manifest.to_string(), 1),
        (source.clone(), manifest.replace("[0,1]", "[1,2]"), 0),
        (source.replace("1,1)), layer=M", "1+i,1)), layer=M"), manifest.to_string(), 0),
    ] {
        host.insert_file(&root.join("main.lyk").unwrap(), src).unwrap();
        host.insert_file(&path, data).unwrap();
        let result = run_suite(&host, &path, Role::Full, &mut |case| {
            if passes == 1 {
                assert_eq!(case.verdict, Verdict::Pass, "{case:?}");
            }
            Ok(())
        })
        .unwrap();
        assert_eq!((result.passed, result.failed), (passes, 1 - passes));
    }
}

#[test]
fn deferred_count_is_checked_offline_without_external_readers() {
    let (mut host, root) = setup();
    let path = root.join("run.json").unwrap();
    host.insert_file(
        &path,
        r#"{"schema":"laylark.eval_config","schema_version":"0.2",
        "entry_root":"chip","entry_file":"count.lyk","roots":{"chip":{"path":"src"}},
        "netlist_map":{"sch":{"roots":["external"],"format":"spice","path":"pair.sp"}}}"#,
    )
    .unwrap();
    host.insert_file(
        &root.join("external/pair.sp").unwrap(),
        ".subckt pair a b\nm1 a b a a mock m=0\nm2 a b a a mock m=1\n.ends pair\n",
    )
    .unwrap();
    host.insert_file(
        &root.join("src/count.lyk").unwrap(),
        r#"from __future__ import laylark_0_2
class Tech(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=BaseTech, name="unit_{index}")
def Unit(sub, index):
    device("d", "mos", params={"count": 1}, netlist_dev=sub.devices["m" + str(index)])
    assert_param_match("d", "count", name="multiplicity")
@entry(tech=Tech,dbu=nm,grid=nm,netlists={"sch":"discarded.sp"})
def main():
    sub = netlist("sch").subckts["pair"]
    place(Unit(sub, 1), subckt=sub)
    place(Unit(sub, 2), subckt=sub)
"#,
    )
    .unwrap();
    let Json::Object(doc) = check_config(&host, &path).unwrap() else { panic!() };
    drop(host);
    let Json::Array(reports) = &doc["checks"] else { panic!("{doc:?}") };
    let Json::Object(report) = &reports[0] else { panic!() };
    let Json::Array(tops) = &report["tops"] else { panic!() };
    let [Json::Object(bad), Json::Object(good)] = tops.as_slice() else { panic!() };
    assert_eq!(bad["completed"], Json::Bool(false));
    assert_eq!(good["completed"], Json::Bool(true));
    let Json::Array(diags) = &bad["diagnostics"] else { panic!() };
    let Json::Object(diag) = &diags[0] else { panic!() };
    assert_eq!(diag["code"], Json::String("spice:bad-multiplier".into()));
    assert_eq!(diag["param"], Json::String("count".into()));
    for (top, count) in [(bad, 0), (good, 1)] {
        let Json::Object(s) = &top["summary"] else { panic!() };
        assert_eq!(s["completed_instances"], Json::Number(count.to_string()));
        let Json::Object(states) = &s["state_counts"] else { panic!() };
        assert_eq!(states["satisfied"], Json::Number(count.to_string()));
    }
}

#[test]
fn configured_failure_retains_print_and_warning_in_order() {
    let (mut host, root) = setup();
    let cfg = r#"{"schema":"laylark.eval_config","schema_version":"0.2",
        "roots":{"workspace":{"path":"src"}},"entry_root":"workspace","entry_file":"bad.lyk"}"#;
    host.insert_file(&root.join("config.json").unwrap(), cfg).unwrap();
    host.insert_file(
        &root.join("src/bad.lyk").unwrap(),
        "from __future__ import laylark_0_2\nprint(42)\nx=int(1.0)\ny=1//0\n",
    )
    .unwrap();
    let manifest = r#"{"cases":[
        {"id":"direct","file":"src/bad.lyk","expect":{"result":"error","code":"E2-1"}},
        {"id":"empty","file":"src/bad.lyk","config":"config.json","expect":{"result":"error","code":"E2-1","events":[]}},
        {"id":"ordered","file":"src/bad.lyk","config":"./config.json",
          "expect":{"result":"error","code":"E2-1","events":[{"print":"42"},{"warning":{
              "code":"warning:int-from-num","value":"1","kind":"warning","context":"module_load",
              "stack":["workspace/bad.lyk"],"file":"workspace/bad.lyk","line":3,"column":3}}]}}
    ]}"#;
    host.insert_file(&root.join("manifest.json").unwrap(), manifest).unwrap();
    let mut direct = None;
    let summary = run_suite(&host, &root, Role::Full, &mut |case| {
        if case.id == "direct" {
            direct = case.observation.clone();
        } else {
            assert_eq!(case.observation, direct, "{case:?}");
        }
        assert_eq!(
            case.verdict,
            if case.id == "empty" { Verdict::Fail } else { Verdict::Pass },
            "{case:?}"
        );
        Ok(())
    })
    .unwrap();
    assert_eq!((summary.passed, summary.failed), (2, 1));
}

#[test]
fn lenient_grid_without_rounding_replays_the_same_failure_as_empty_rounding() {
    let (mut host, root) = setup();
    host.insert_file(
        &root.join("src/bad.lyk").unwrap(),
        "from __future__ import laylark_0_2\nprint(42)\nx=int(1.0)\ny=1//0\n",
    )
    .unwrap();
    let cfg = r#"{"schema":"laylark.eval_config","schema_version":"0.2",
        "roots":{"app":{"path":"src"}},"entry_root":"app","entry_file":"bad.lyk",
        "mode":"lenient","lenient":{"grid":{"num":"1","den":"1000","text":"0.001"}}}"#;
    let omitted = root.join("omitted.json").unwrap();
    let empty = root.join("empty.json").unwrap();
    host.insert_file(&omitted, cfg).unwrap();
    host.insert_file(&empty, cfg.replace(r#""grid":"#, r#""rounding":"","grid":"#)).unwrap();
    assert_eq!(check_config(&host, &omitted).unwrap(), check_config(&host, &empty).unwrap());

    let manifest = r#"{"cases":[{"id":"lenient","file":"src/bad.lyk","config":"omitted.json",
        "expect":{"result":"error","code":"E2-1","events":[{"print":"42"},{"warning":{
            "code":"warning:int-from-num","value":"1","kind":"warning","context":"module_load",
            "stack":["app/bad.lyk"],"file":"app/bad.lyk","line":3,"column":3}}]}}]}"#;
    host.insert_file(&root.join("manifest.json").unwrap(), manifest).unwrap();
    let summary = run_suite(&host, &root, Role::Full, &mut |case| {
        assert_eq!(case.verdict, Verdict::Pass, "{case:?}");
        Ok(())
    })
    .unwrap();
    assert_eq!(summary.passed, 1);
}

#[test]
fn cache_mismatch_reports_manifest_hits_as_expected() {
    let (mut host, root) = setup();
    let source = LIMITED.replace("    place(LEAF())", "    place(LEAF())\n    place(LEAF(), x=1)");
    host.insert_file(&root.join("src/repeat.lyk").unwrap(), source).unwrap();
    host.insert_file(
        &root.join("config.json").unwrap(),
        r#"{"schema":"laylark.eval_config","schema_version":"0.2",
            "roots":{"app":{"path":"src"}},"entry_root":"app","entry_file":"repeat.lyk"}"#,
    )
    .unwrap();
    let manifest = r#"{"cases":[{"id":"cache","file":"src/repeat.lyk","config":"config.json",
        "cache":{"hits":0},"expect":{"result":"success"}}]}"#;
    host.insert_file(&root.join("manifest.json").unwrap(), manifest).unwrap();
    let summary = run_suite(&host, &root, Role::Full, &mut |case| {
        assert_eq!(case.verdict, Verdict::Fail);
        assert_eq!(case.reason.as_deref(), Some(r#"hits: expected Number("0"), got Number("1")"#));
        Ok(())
    })
    .unwrap();
    assert_eq!(summary.failed, 1);
}

#[test]
fn configured_failure_replay_obeys_the_entry_boundary() {
    let (mut host, root) = setup();
    let source = r#"from __future__ import laylark_0_2
print("loaded")
class Tech(BaseTech):
    dbu = nm
    grid = nm
@cell(tech=BaseTech, name="unit")
def Unit(w: num):
    print(w)
    fail("body")
@entry(tech=Tech, dbu=nm, grid=nm)
def main():
    print("entry")
    place(Unit(2))
"#;
    host.insert_file(&root.join("src/fail.lyk").unwrap(), source).unwrap();
    for (name, selection) in [
        (
            "step6",
            r#""entry_root":"chip","entry_file":"fail.lyk",
            "netlist_map":{"bad":{"unknown":1,"path":"absent.sp"}}"#,
        ),
        (
            "body",
            r#""single_cell":{"root":"chip","file":"fail.lyk","cell":"Unit",
            "tech":{"root":"chip","file":"fail.lyk","class":"Tech"},
            "dbu":{"num":"1","den":"1000","text":"0.001"},
            "grid":{"num":"1","den":"1000","text":"0.001"},"args":{"w":3}}"#,
        ),
    ] {
        let data = format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2",
            "roots":{{"chip":{{"path":"src"}}}},{selection}}}"#
        );
        host.insert_file(&root.join(&format!("{name}.json")).unwrap(), data).unwrap();
    }
    let manifest = r#"{"cases":[
        {"id":"step6","file":"src/fail.lyk","config":"step6.json",
         "expect":{"result":"error","code":"E14-1","events":[{"print":"loaded"}],
           "fields":{"/evaluation/diagnostics/0/execution_context/json_pointer":"/netlist_map/bad/unknown"}}},
        {"id":"body","file":"src/fail.lyk","config":"body.json",
         "expect":{"result":"error","code":"E2-9","events":[{"print":"loaded"},{"print":"3"}]}}
    ]}"#;
    host.insert_file(&root.join("manifest.json").unwrap(), manifest).unwrap();
    let summary = run_suite(&host, &root, Role::Full, &mut |case| {
        assert_eq!(case.verdict, Verdict::Pass, "{case:?}");
        Ok(())
    })
    .unwrap();
    assert_eq!(summary.passed, 2);
}
