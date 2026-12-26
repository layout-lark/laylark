//! Spec 19.6 and I-14: a partial run cannot produce a successful summary.
use laylark_conformance::{Json, Role, RunError, Verdict, cold, frontend, run_suite};
use laylark_diag::VPath;
use laylark_eval::Config;
use laylark_host::{MemHost, RootKind};

fn fixture() -> (MemHost, VPath) {
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, "suite"));
    for (file, body) in [
        ("good.lyk", "print(int(2.0))"),
        ("bad.lyk", "load(\"./lib.lyk\", \"value\")"),
        ("lib.lyk", "value = 1 // 0"),
        ("later.lyk", "@cell(tech=BaseTech)\ndef C():\n    pass"),
        ("limit.lyk", "print(42)\nx = 1 << 1000001"),
    ] {
        host.insert_file(
            &root.join(file).unwrap(),
            format!("from __future__ import laylark_0_2\n{body}\n"),
        )
        .unwrap();
    }
    host.insert_file(&root.join("manifest.json").unwrap(),r#"{"suite_version":"v7","cases":[
        {"id":"z","file":"later.lyk","stage":"module","expect":{"result":"error"}},
        {"id":"e","file":"bad.lyk","stage":"module","expect":{"result":"error","code":"E2-1","file":"lib.lyk","line":2,"column":9}},
        {"id":"c","file":"test.lyk","role":"checker"},
        {"id":"b","file":"limit.lyk","stage":"module","expect":{"result":"abort","code":"limit:number-size"}},
        {"id":"a","file":"good.lyk","stage":"module","expect":{"result":"success"}},
        {"id":"f","file":"good.lyk","stage":"module","expect":{"result":"error"}}
    ]}"#).unwrap();
    (host, root)
}

#[test]
fn roles_and_order() {
    let (host, root) = fixture();
    let mut seen = vec![];
    let summary = run_suite(&host, &root, Role::Interpreter, &mut |case| {
        seen.push((case.id.clone(), case.verdict));
        if case.id == "z" {
            assert_eq!(case.observation.as_ref().unwrap().exit, 3);
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(summary.suite_version.as_deref(), Some("v7"));
    assert_eq!(
        summary.features,
        ["laylark_0_2/appendix-e", "laylark_0_2/cold-module", "laylark_0_2/generation"]
    );
    assert_eq!(
        seen.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c", "e", "f", "z"]
    );
    assert_eq!(seen[5].1, Verdict::Unsupported);
    assert_eq!(
        (summary.passed, summary.failed, summary.unsupported, summary.not_applicable),
        (3, 1, 1, 1)
    );
    let file = root.join("manifest.json").unwrap();
    let check = run_suite(&host, &file, Role::Checker, &mut |_| Ok(())).unwrap();
    assert_eq!((check.unsupported, check.not_applicable), (1, 5));
    let full = run_suite(&host, &file, Role::Full, &mut |_| Ok(())).unwrap();
    assert_eq!((full.unsupported, full.failed), (2, 1));
}

#[test]
fn stop_on_output_error() {
    let (host, root) = fixture();
    let mut n = 0;
    let result = run_suite(&host, &root, Role::Full, &mut |_| {
        n += 1;
        Err(RunError::Emit("closed".into()))
    });
    assert!(matches!(result, Err(RunError::Emit(_))));
    assert_eq!(n, 1);
}

#[test]
fn cold_events_and_context() {
    let (host, root) = fixture();
    let run = |s| cold(&host, &Config::new(root.join(s).unwrap())).unwrap();
    let abort = run("limit.lyk");
    assert_eq!(abort.exit, 2);
    let Json::Object(report) = abort.report else { panic!() };
    assert_eq!(report["events"], Json::parse(r#"[{"print":"42"}]"#).unwrap());
    assert_eq!(
        run("bad.lyk").report,
        Json::parse(
            r#"{"events":[],"diagnostic":{
        "kind":"error","code":"E2-1","file":"lib.lyk","line":2,"column":9,
        "context":"module_load","stack":["workspace/bad.lyk","workspace/lib.lyk"]}}"#
        )
        .unwrap()
    );
    assert_eq!(
        run("good.lyk").report,
        Json::parse(
            r#"{"events":[{"warning":{
        "code":"warning:int-from-num","kind":"warning","value":"2","context":"module_load",
        "stack":["workspace/good.lyk"],"file":"good.lyk","line":2,"column":7}},{"print":"2"}]}"#
        )
        .unwrap()
    );
}

#[test]
fn windows_paths_are_logical() {
    let src = b"from __future__ import laylark_0_2\nx = Missing\n".to_vec();
    let a = frontend("dir\\test.lyk", src.clone()).unwrap();
    assert_eq!(a, frontend("dir/test.lyk", src).unwrap());
    assert_eq!(a.exit, 1);
}

#[test]
fn source_relative_diagnostics_and_invocation_options() {
    let (mut host, root) = fixture();
    host.insert_file(
        &root.join("nested/x.lyk").unwrap(),
        "from __future__ import laylark_0_2\nx = Missing\n",
    )
    .unwrap();
    let manifest = root.join("extra.json").unwrap();
    host.insert_file(&manifest,r#"{"cases":[
        {"id":"a","file":"nested/x.lyk","expect":{"result":"error","code":"E3-1","file":"x.lyk","line":2}},
        {"id":"b","file":"nested/x.lyk","cell":{"dbu":"0","grid":"1","tech":"T","name":"C"},"expect":{"result":"error","code":"E5-4"}},
        {"id":"c","file":"nested/x.lyk","args":["--max-number-bits","10000"],"expect":{"result":"error","code":"E3-1"}}
    ]}"#).unwrap();
    let result = run_suite(&host, &manifest, Role::Full, &mut |_| Ok(())).unwrap();
    assert_eq!((result.passed, result.failed, result.unsupported), (3, 0, 0));
}

#[test]
fn nested_sources_use_config_relative_mounts() {
    let (mut host, root) = fixture();
    let suite = root.join("suite").unwrap();
    for (name, body) in [
        ("libs/demo/defs.lyk", "value = 7"),
        ("src/main.lyk", "load(\"@demo/defs.lyk\", \"value\")\nx = 7 // (value - 7)"),
    ] {
        host.insert_file(
            &suite.join(name).unwrap(),
            format!("from __future__ import laylark_0_2\n{body}\n"),
        )
        .unwrap();
    }
    host.insert_file(
        &suite.join("configs/eval-config.json").unwrap(),
        r#"{"schema":"laylark.eval_config","schema_version":"0.2",
           "roots":{"app":{"path":"../src","mounts":{"demo":"lib"}},"lib":{"path":"../libs/demo"}},
           "entry_root":"app","entry_file":"main.lyk"}"#,
    )
    .unwrap();
    host.insert_file(
        &suite.join("manifest.json").unwrap(),
        r#"{"cases":[
        {"id":"nested","file":"src/main.lyk","config":"configs/eval-config.json",
         "expect":{"result":"error","code":"E2-1","root":"app","file":"main.lyk","line":3}}
    ]}"#,
    )
    .unwrap();
    let summary = run_suite(&host, &suite, Role::Full, &mut |case| {
        assert_eq!(case.verdict, Verdict::Pass, "{case:?}");
        Ok(())
    })
    .unwrap();
    assert_eq!(summary.passed, 1);
}
