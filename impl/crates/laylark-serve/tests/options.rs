#![cfg(not(target_arch = "wasm32"))]

mod common;
use laylark_raster::Budget;
use laylark_serve::{Config, Design, DesignOptions, Response, Scene, Server};
use laylark_view::budget::Usage;
use std::{fs, path::PathBuf};

struct Temp(PathBuf);
impl Temp {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("laylark-{label}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn verify(d: &mut Design<'_>, generation: u64) -> Vec<u8> {
    let Response::Json(status) = d.request("/status", b"").unwrap() else { unreachable!() };
    assert!(
        status.contains(&format!(r#""generation":"{generation}""#))
            && status.contains(r#""stale":false"#),
        "{status}"
    );
    assert!(matches!(d.request("/record",b""),Ok(Response::Data(bytes)) if !bytes.is_empty()));
    assert!(matches!(d.request("/replay",b""), Ok(Response::Json(s)) if s==r#"{"verified":true}"#));
    let Response::Data(data) = d.request("/gds", b"").unwrap() else { unreachable!() };
    data.into_owned()
}

fn json(d: &mut Design<'_>, route: &str) -> String {
    let Response::Json(text) = d.request(route, b"").unwrap() else { unreachable!() };
    text
}
const MAIN: &str = r#"from __future__ import laylark_0_2
load("@lib/size.lyk","size")
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="TOP",tech=T)
def top():
    place(box((0,0),(size,2)),layer=layer(1,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
const CONFIG: &str = r#"{
    "schema":"laylark.eval_config","schema_version":"0.2",
    "roots":{
        "app":{"path":"ws","mounts":{"lib":"old"},"label":"Design"},
        "old":{"path":"libs/old"},"new":{"path":"libs/new"},
        "alias":{"path":"libs/new"}
    },
    "entry_root":"app","entry_file":"src/main.lyk","entry_name":"main",
    "load_overrides":[
        {"caller_root":"app","caller_file":null,"from_path":"@lib/size.lyk","from_symbol":"size","to_root":"old","to_path":"size.lyk","to_symbol":"size"},
        {"caller_root":"app","caller_file":"src/main.lyk","from_path":"@lib/size.lyk","from_symbol":"size","to_root":"new","to_path":"size.lyk","to_symbol":"width"},
        {"caller_root":"app","from_path":"@lib/size.lyk","from_symbol":"width","to_root":"old","to_path":"missing.lyk","to_symbol":"size"}
    ],
    "gds_search_paths":["first","external/data"]
}"#;
fn assembly(label: &str) -> Temp {
    let dir = Temp::new(label);
    for sub in ["ws/src", "libs/old", "libs/new", "external/data", "first/a.gds"] {
        fs::create_dir_all(dir.0.join(sub)).unwrap();
    }
    fs::write(dir.0.join("ws/src/main.lyk"), MAIN).unwrap();
    fs::write(dir.0.join("eval-config.json"), CONFIG).unwrap();
    fs::write(dir.0.join("libs/old/size.lyk"), "from __future__ import laylark_0_2\nsize=1\n")
        .unwrap();
    fs::write(dir.0.join("libs/new/size.lyk"), "from __future__ import laylark_0_2\nwidth=2\n")
        .unwrap();
    dir
}

#[test]
fn logical_files_are_frozen_and_require_exact_membership() {
    let dir = assembly("files");
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let mut d =
        Design::open_config(&budget, dir.0.join("eval-config.json"), Default::default()).unwrap();
    fs::write(dir.0.join("libs/new/size.lyk"), "on disk only").unwrap();
    let module = br#"{"root":"new","file":"size.lyk"}"#;
    let Response::Json(text) = d.request("/file", module).unwrap() else { panic!() };
    assert!(text.contains("width=2") && text.contains(r#""readonly":true"#));
    assert!(!text.contains("on disk") && !text.contains("libs/"));
    let Response::Json(text) =
        d.request("/file", br#"{"root":"app","file":"src/main.lyk"}"#).unwrap()
    else {
        panic!()
    };
    assert!(text.contains(r#""readonly":false"#));
    for path in [
        r#"{"root":"alias","file":"size.lyk"}"#,
        r#"{"root":"old","file":"size.lyk"}"#,
        r#"{"root":"app","file":"../libs/new/size.lyk"}"#,
        r#"{"root":"app","file":"eval-config.json"}"#,
    ] {
        assert!(matches!(d.request("/file", path.as_bytes()), Err(404)));
    }
    for body in ["", "null", r#"{"root":"a","root":"b","file":"x"}"#, r#"{"file":2,"root":"new"}"#]
    {
        assert!(matches!(d.request("/file", body.as_bytes()), Err(400)));
    }
}

#[test]
fn search_roots_replay_reload_and_isolation() {
    let dir = assembly("roots");
    let file = dir.0.join("ws/src/main.lyk");
    let config_file = dir.0.join("eval-config.json");
    for sub in ["ws", "libs/old", "external", "libs"] {
        let config = Config { assets: Some(dir.0.join(sub)), ..Default::default() };
        assert!(
            matches!(Server::design_config(config,config_file.clone(),Default::default(),[1;32]),Err(e) if e.kind()==std::io::ErrorKind::InvalidInput)
        );
    }
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let mut d = Design::open_config(&budget, config_file.clone(), Default::default()).unwrap();
    assert!(
        matches!(d.request("/source",b""),Ok(Response::Data(data)) if data.as_ref()==MAIN.as_bytes())
    );
    let first = verify(&mut d, 1);
    let mut inline = Design::open_document(
        &budget,
        dir.0.clone(),
        CONFIG.as_bytes().to_vec(),
        Default::default(),
    )
    .unwrap();
    assert_eq!(verify(&mut inline, 1), first);
    drop(inline);
    assert!(!d.poll());
    let modules = json(&mut d, "/load");
    assert!(modules.contains(r#""root":"new""#) && modules.contains(r#""name":"width""#));
    assert!(!modules.contains(r#""root":"old""#));
    fs::write(dir.0.join("libs/old/size.lyk"), "unused").unwrap();
    assert!(!d.poll());
    fs::write(dir.0.join("libs/new/size.lyk"), "from __future__ import laylark_0_2\nwidth=3\n")
        .unwrap();
    assert!(d.poll());
    let second = verify(&mut d, 2);
    assert_ne!(first, second);
    let external = dir.0.join("external/data/a.gds");
    fs::write(&external, &first).unwrap();
    fs::write(
        &file,
        MAIN.replace(
            "place(top())",
            r#"place(gds_file("a.gds",prefix="M_",layers={(1,0):layer(1,0)}))"#,
        ),
    )
    .unwrap();
    assert!(d.poll());
    let mounted = verify(&mut d, 3);
    fs::write(&external, second).unwrap();
    assert!(d.poll());
    assert_ne!(mounted, verify(&mut d, 4));
    fs::write(dir.0.join("libs/new/new.txt"), "added").unwrap();
    assert!(!d.poll());
    let priority = dir.0.join("first/a.gds");
    fs::remove_dir(&priority).unwrap();
    fs::write(&priority, first).unwrap();
    assert!(d.poll(), "a higher-priority GDS candidate became a file");
    assert_eq!(mounted, verify(&mut d, 5));
    fs::write(&config_file, "{}").unwrap();
    assert!(!d.poll());
    assert!(json(&mut d, "/status").contains(r#""stale":true"#));
    json(&mut d, "/replay");
    fs::write(&config_file, CONFIG.replace("Design", "Changed")).unwrap();
    assert!(d.poll());
    verify(&mut d, 6);
    assert!(json(&mut d, "/report").contains("Changed"));
}

#[test]
fn loose_file_grants_and_version_diagnostics() {
    let dir = assembly("loose");
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let file = dir.0.join("ws/src/main.lyk");
    let source = MAIN.replace("load(\"@lib/size.lyk\",\"size\")", "size=2");
    fs::write(&file, &source).unwrap();
    let mut opts = DesignOptions {
        workspace_root: Some(dir.0.join("ws/src/..")),
        entry_name: Some("main".into()),
        ..Default::default()
    };
    fs::write(dir.0.join("main.lyk"), &source).unwrap();
    assert!(
        matches!(Design::open(&budget,dir.0.join("ws/../main.lyk"),opts.clone()),Err(e) if e.kind()==std::io::ErrorKind::PermissionDenied)
    );
    for bad in ["missing/../libs", ".Git/../libs", "main.lyk/../libs"] {
        opts.gds_search_paths = vec![dir.0.join(bad)];
        assert!(Design::open(&budget, file.clone(), opts.clone()).is_err(), "{bad}");
    }
    opts.gds_search_paths = vec![dir.0.join("ws/src")];
    let mut restricted = Design::open(&budget, file.clone(), opts).unwrap();
    let save = format!(
        r#"{{"text":"replacement","base":"{}"}}"#,
        laylark_record::Hash::of(source.as_bytes())
    );
    let check_locked = |d: &mut Design<'_>, path: &[u8]| {
        assert!(
            matches!(d.request("/file", path), Ok(Response::Json(s)) if s.contains(r#""readonly":true"#))
        );
        assert!(matches!(d.request("/save", save.as_bytes()), Err(403)));
    };
    check_locked(&mut restricted, br#"{"root":"workspace","file":"src/main.lyk"}"#);
    let mut loose = Design::new(&budget, file.clone()).unwrap();
    let original = fs::metadata(&file).unwrap().permissions();
    let mut locked = original.clone();
    locked.set_readonly(true);
    fs::set_permissions(&file, locked).unwrap();
    check_locked(&mut loose, br#"{"root":"workspace","file":"main.lyk"}"#);
    fs::set_permissions(&file, original).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), source);
    fs::write(&file, source.replace("laylark_0_2", "laylark_0_1")).unwrap();
    let err = Design::new(&budget, file).err().unwrap();
    assert!(err.to_string().contains("E1-1"), "{err:?}");
    assert!(!err.to_string().contains("laylark-loose"));
}

#[test]
fn single_cell_uses_real_tech_and_exact_units_without_a_generated_entry() {
    let dir = assembly("cell");
    let config = dir.0.join("ws/eval-config.json");
    fs::write(
        &config,
        r#"{
      "schema":"laylark.eval_config","schema_version":"0.2",
      "roots":{"lib":{"path":"../libs/new"},"fab":{"path":"./src"}},
      "single_cell":{
        "root":"lib","file":"main.lyk","cell":"unit",
        "tech":{"root":"fab","file":"main.lyk","class":"Tech"},
        "dbu":{"num":"1","den":"1000","text":"0.001"},
        "grid":{"num":"1","den":"1000","text":"0.001"},
        "pos_args":[{"kind":"int","value":4}],"args":{"w":{"kind":"num","value":"2"}},
        "name":"unit_test","libname":"test",
        "netlists":{"utf8":{"path":"main.sp","format":"spice"}}
      },
      "resource_limits":{"memory_bytes":53687091},"check_level":"full"
    }"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("ws/src/main.lyk"),
        "from __future__ import laylark_0_2\nclass Tech(BaseTech):\n    dbu=nm\n    grid=nm\n",
    )
    .unwrap();
    let target = dir.0.join("libs/new/main.lyk");
    fs::write(dir.0.join("libs/new/main.sp"), ".subckt unit d g s b\n.ends\n").unwrap();
    let cell = r#"from __future__ import laylark_0_2
@cell(tech=BaseTech)
def unit(n:int,w:num):
    place(box((0,0),(n,w)),layer=layer(1,0))
    assert_width(layer(1,0),1)
"#;
    fs::write(&target, cell).unwrap();
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let mut d = Design::open_config(&budget, config, Default::default()).unwrap();
    let before = verify(&mut d, 1);
    assert!(matches!(d.request("/source", b""), Err(404)));
    for root in ["lib", "fab"] {
        let req = format!(r#"{{"root":"{root}","file":"main.lyk"}}"#);
        let Response::Json(row) = d.request("/file", req.as_bytes()).unwrap() else { panic!() };
        assert!(row.contains(r#""readonly":true"#));
    }
    assert!(matches!(d.request("/save", b"{}"), Err(403)));
    assert!(matches!(d.request("/entry", SELECT.as_bytes()), Err(403)));
    assert!(json(&mut d, "/load").contains(r#""entry_name":null"#));
    assert!(json(&mut d, "/report").contains("single_cell"));
    let modules = json(&mut d, "/load");
    assert!(modules.find("lib").unwrap() < modules.find("fab").unwrap());
    fs::write(target, cell.replace("(n,w)", "(n+1,w)")).unwrap();
    assert!(d.poll());
    assert_ne!(before, verify(&mut d, 2));
}

#[test]
fn netlist_aliases_replay_and_offline_input_selection() {
    use laylark_serve::{CheckInput, CheckLevel};
    let dir = assembly("netlist-alias");
    let file = dir.0.join("eval-config.json");
    let net = dir.0.join("external/main.sp");
    let link = dir.0.join("first/main.sp");
    let child = dir.0.join("external/child.sp");
    fs::write(&net, ".include 'child.sp'\n").unwrap();
    fs::write(&child, ".subckt top d g s b\n.ends\n").unwrap();
    fs::hard_link(&net, &link).unwrap();
    fs::write(dir.0.join("ws/src/main.lyk"),MAIN.replace(
        "grid=nm)\ndef main():", "grid=nm,netlists={'sch':{'path':'unused.sp'}})\ndef main():\n    print(netlist('sch').dialect)"
    )).unwrap();
    let doc = CONFIG.replace(
        r#""entry_root":"app""#,
        r#""entry_root":"app",
        "netlist_map":{"sch":{"path":"main.sp","format":"spice","roots":["external","first"]}},
        "check_level":"full","check_tops":["root:0"],"resource_limits":{"max_occurrences":400}"#,
    );
    fs::write(&file, doc).unwrap();
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let opts = DesignOptions {
        checker: Some(|input: CheckInput<'_>| {
            assert!(input.evidence.ends_with(b"\n"));
            assert_eq!(input.occurrences, Some(400));
            match input.root {
                None => {
                    assert_eq!(input.level, CheckLevel::Full);
                    assert_eq!(input.tops, ["root:0"]);
                }
                Some(id) => {
                    assert_eq!(id, "root:0");
                    assert_eq!(input.level, CheckLevel::Depth(0));
                    assert!(input.tops.is_empty());
                }
            }
            Ok(format!(
                r#"["{}","{}"]"#,
                laylark_record::Hash::of(input.evidence),
                laylark_record::Hash::of(input.gds)
            ))
        }),
        ..Default::default()
    };
    let mut design = Design::open_config(&budget, file, opts).unwrap();
    let gds = verify(&mut design, 1);
    let evidence = json(&mut design, "/evidence");
    assert!(evidence.contains("child.sp"));
    let before = json(&mut design, "/check");
    assert!(before.contains(&laylark_record::Hash::of(&gds).to_string()));
    assert!(before.contains(&laylark_record::Hash::of(evidence.as_bytes()).to_string()));
    let override_top = br#"{"level":0,"root":"root:0"}"#;
    assert!(matches!(design.request("/check",override_top),Ok(Response::Json(s)) if before == s));
    let worker_level = br#"{"level":{"depth":0},"root":"root:0"}"#;
    assert!(matches!(design.request("/check",worker_level),Ok(Response::Json(s)) if before == s));
    assert!(matches!(design.request("/check", br#"{"root":"app"}"#), Err(400)));
    assert!(matches!(design.request("/check", br#"{"level":"full","gds":"other"}"#), Err(400)));
    assert!(!design.poll());
    fs::remove_file(&link).unwrap();
    fs::copy(&net, &link).unwrap();
    assert!(!design.poll(), "identical copies must be ambiguous");
    assert!(json(&mut design, "/status").contains(r#""stale":true"#));
    assert_eq!(before, json(&mut design, "/check"));
    json(&mut design, "/replay");
    fs::remove_file(link).unwrap();
    fs::write(child, ".subckt top d g s b\n* changed\n.ends\n").unwrap();
    assert!(design.poll());
    verify(&mut design, 2);
    assert_ne!(before, json(&mut design, "/check"));
}

#[test]
fn source_notifications_use_logical_roots_and_physical_aliases() {
    use laylark_view::session::SourceFile;
    let dir = assembly("watch");
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let file = dir.0.join("eval-config.json");
    let mut d = Design::open_config(&budget, file.clone(), Default::default()).unwrap();
    let row = |root| SourceFile::new(root, "size.lyk").unwrap();
    assert!(!d.affects(&[row("old")]).unwrap());
    assert!(d.affects(&[row("alias")]).unwrap());
    assert!(d.affects(&[row("new"), row("unknown")]).is_err());
    fs::hard_link(dir.0.join("libs/new/size.lyk"), dir.0.join("ws/size.lyk")).unwrap();
    assert!(d.affects(&[row("old"), row("app")]).unwrap());
    let before = verify(&mut d, 1);
    fs::write(&file, CONFIG.replace("libs/new", "libs/.Git/../new")).unwrap();
    assert!(d.invalidate().is_err());
    assert!(json(&mut d, "/status").contains(r#""generation":"1""#));
    json(&mut d, "/replay");
    fs::write(&file, CONFIG).unwrap();
    d.invalidate().unwrap();
    assert_eq!(before, verify(&mut d, 2));
}

#[test]
fn e5_depth_and_deferred_netlist_parity() {
    use laylark_eval::{EvalError, deliver_config};
    use laylark_host::{RootKind, VPath};
    use laylark_host_fs::FsHost;
    use laylark_serve::EvaluationFailure;

    let dir = Temp::new("e5-depth");
    let mut host = FsHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Mounted, &dir.0).unwrap());
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let source = MAIN.replace("load(\"@lib/size.lyk\",\"size\")", "size=2");
    let check = |extra: &str, old: bool, expected: Option<&str>| {
        let text = if old { source.replace("laylark_0_2", "laylark_0_1") } else { source.clone() };
        fs::write(dir.0.join("main.lyk"), text).unwrap();
        let doc = format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2","roots":{{"app":{{"path":"."}}}},"entry_root":"app","entry_file":"main.lyk",{extra}}}"#
        );
        let direct =
            deliver_config(&host, doc.as_bytes(), &|s| (s == ".").then(|| root.clone())).unwrap();
        let viewer =
            Design::open_document(&budget, dir.0.clone(), doc.into_bytes(), Default::default());
        match direct.outcome {
            Ok(generated) => {
                assert_eq!(expected, None, "{extra}");
                let mut design = viewer.unwrap();
                assert_eq!(verify(&mut design, 1), generated.gds);
                assert_eq!(
                    json(&mut design, "/evidence").as_bytes(),
                    direct.evidence.unwrap().encode()
                );
            }
            Err(EvalError::Diagnostic(want)) => {
                assert_eq!(Some(want.code.as_str()), expected, "{extra}");
                let failure = viewer
                    .err()
                    .expect("expected a failed evaluation")
                    .downcast::<EvaluationFailure>()
                    .unwrap();
                let EvalError::Diagnostic(got) = failure.0 else { panic!("expected a diagnostic") };
                assert_eq!(got, want, "{extra}");
            }
            Err(e) => panic!("unexpected W15 failure {e:?}"),
        }
    };
    let nested = |n| format!("{}0{}", "[".repeat(n), "]".repeat(n));
    // Depth counts open containers at the leaf, including the E.5 envelope.
    // At 65 these are 62 arrays in extensions and 61 in a roots element.
    for depth in [63, 64, 65, 66, 94, 95, 96, 97] {
        let ext = format!(r#""extensions":{{"test":{{"nested":{}}}}}"#, nested(depth - 3));
        let net =
            format!(r#""netlist_map":{{"sch":{{"path":"a.sp","roots":[{}]}}}}"#, nested(depth - 4));
        let limit = (depth > 96).then_some("E4-10");
        check(&ext, false, limit);
        check(&net, false, limit.or(Some("E14-1")));
        check(&net, true, limit.or(Some("E1-1")));
    }

    // Exercise nested objects too, including an empty container exactly at
    // depth 96. Escaped punctuation must not change the reader's nesting.
    let objects = |leaf: &str| format!("{}{}{}", r#"{"key":"#.repeat(93), leaf, "}".repeat(93));
    let extension = |value: &str| format!(r#""extensions":{{"test":{{"nested":{value}}}}}"#);
    check(&extension(&objects("[]")), false, None);
    check(&extension(&objects(r#""}]\"\\\uD83D\uDE00""#)), false, None);
    check(&extension(&objects("[0]")), false, Some("E4-10"));
    check(&extension(r#"[true,null,{},[],123456789012345678901234567890]"#), false, None);
    for value in ["-0", "1.0", "1e-2", r#"{"a":1,"\u0061":2}"#, r#""\uD800""#] {
        check(&extension(value), true, Some("E4-10"));
    }
}

#[test]
fn e5_invalid_numbers_keep_source_order() {
    use laylark_eval::{EvalError, deliver_config};
    use laylark_host::{RootKind, VPath};
    use laylark_host_fs::FsHost;
    use laylark_serve::EvaluationFailure;

    let dir = Temp::new("e5-order");
    fs::write(dir.0.join("main.lyk"), MAIN.replace("load(\"@lib/size.lyk\",\"size\")", "size=2"))
        .unwrap();
    let mut host = FsHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Mounted, &dir.0).unwrap());
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    for depth in [0, 65, 96] {
        let extension = if depth == 0 {
            String::new()
        } else {
            let n = depth - 3;
            format!(r#","extensions":{{"test":{{"nested":{}0{}}}}}"#, "[".repeat(n), "]".repeat(n))
        };
        for (fields, code, pointer) in [
            (r#""name":-0,"dbu":1.0"#, "E2-2", "/single_cell/name"),
            (r#""dbu":1.0,"name":-0"#, "E5-4", "/single_cell/dbu"),
            (r#""grid":1e2,"dbu":-0,"name":1.0"#, "E5-4", "/single_cell/grid"),
            (r#""\u006eame":-0,"dbu":1.0"#, "E2-2", "/single_cell/name"),
            (r#""args":{"z/~":1.2,"a":1e3},"name":-0"#, "E4-10", "/single_cell/args/z~1~0"),
            (r#""pos_args":[0,{"z":1e2,"a":-0}],"name":1.0"#, "E4-10", "/single_cell/pos_args/1/z"),
        ] {
            let doc = format!(
                r#"{{"schema":"laylark.eval_config","schema_version":"0.2",
                "roots":{{"app":{{"path":"."}}}}{extension},
                "single_cell":{{"root":"app","file":"main.lyk","cell":"top",
                    "tech":{{"root":"app","file":"main.lyk","class":"T"}},{fields}}}}}"#
            );
            let direct =
                deliver_config(&host, doc.as_bytes(), &|s| (s == ".").then(|| root.clone()))
                    .unwrap();
            let Err(EvalError::Diagnostic(want)) = direct.outcome else {
                panic!("expected W15 diagnostic")
            };
            let ctx = direct.report.fields()["diagnostics"].as_array().unwrap()[0]
                .get("execution_context")
                .unwrap();
            assert_eq!(want.code.as_str(), code);
            assert_eq!(ctx.get("json_pointer").unwrap().as_str(), Some(pointer));
            let failure =
                Design::open_document(&budget, dir.0.clone(), doc.into_bytes(), Default::default())
                    .err()
                    .unwrap()
                    .downcast::<EvaluationFailure>()
                    .unwrap();
            let EvalError::Diagnostic(got) = failure.0 else {
                panic!("expected viewer diagnostic")
            };
            assert_eq!(got, want, "depth {depth}, {fields}");
        }
    }
}

#[test]
fn e5_diagnostic_order_matches_w15() {
    use laylark_eval::{EvalError, deliver_config};
    use laylark_host::{RootKind, VPath};
    use laylark_host_fs::FsHost;
    use laylark_serve::EvaluationFailure;

    let dir = assembly("diagnostics");
    let mut host = FsHost::new();
    let ws = VPath::root_dir(host.add_root(RootKind::Mounted, dir.0.join("ws")).unwrap());
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let valid = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"ws"}},"entry_root":"app","entry_file":"src/main.lyk"}"#;
    let netlist = valid.replace(
        r#""entry_root":"app""#,
        r#""entry_root":"app","netlist_map":{"sch":{"path":"a.sp","roots":["absent"]}}"#,
    );
    let source = MAIN.replace("load(\"@lib/size.lyk\",\"size\")", "size=2");
    let code = |err: EvalError| match err {
        EvalError::Diagnostic(d) => d.code.to_string(),
        other => panic!("expected diagnostic, got {other:?}"),
    };
    for (doc, old, expected) in [
        (valid.replace("\"ws\"", "\"missing\""), false, "E4-10"),
        (netlist.clone(), false, "E14-1"),
        (netlist.replace("\"absent\"", "42"), false, "E14-1"),
        (
            valid.replace(r#""entry_root":"app""#, r#""entry_root":"app","entry_root":"app""#),
            false,
            "E4-10",
        ),
        (netlist.clone(), true, "E1-1"),
        (netlist.replace("absent", ".git"), false, "E14-1"),
        (valid.replace("\"ws\"", "17"), false, "E4-10"),
        ("{".into(), false, "E4-10"),
    ] {
        let text = if old { source.replace("laylark_0_2", "laylark_0_1") } else { source.clone() };
        fs::write(dir.0.join("ws/src/main.lyk"), text).unwrap();
        let direct = deliver_config(&host, doc.as_bytes(), &|s| (s == "ws").then(|| ws.clone()))
            .unwrap()
            .outcome
            .unwrap_err();
        let error =
            Design::open_document(&budget, dir.0.clone(), doc.into_bytes(), Default::default())
                .err()
                .unwrap();
        let failure = error.downcast::<EvaluationFailure>().unwrap();
        assert_eq!(code(direct), expected);
        assert_eq!(code(failure.0), expected);
    }
}

#[cfg(windows)]
#[test]
fn deleted_case_alias_keeps_the_recorded_disk_spelling() {
    use laylark_view::session::SourceFile;
    let dir = assembly("watch-case");
    let path = dir.0.join("libs/new/size.lyk");
    if !path.with_file_name("SIZE.lyk").exists() {
        return;
    }
    let config = CONFIG.replace(
        r#""to_path":"size.lyk","to_symbol":"width""#,
        r#""to_path":"SIZE.lyk","to_symbol":"width""#,
    );
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let mut d =
        Design::open_document(&budget, dir.0.clone(), config.into_bytes(), Default::default())
            .unwrap();
    fs::remove_file(path).unwrap();
    assert!(!d.affects(&[SourceFile::new("old", "size.lyk").unwrap()]).unwrap());
    assert!(d.affects(&[SourceFile::new("alias", "size.lyk").unwrap()]).unwrap());
    assert!(d.invalidate().is_err());
    assert!(json(&mut d, "/status").contains(r#""stale":true"#));
    json(&mut d, "/replay");
}

#[test]
fn replacement_prepares_sorted_changes_and_rechecks_evidence_before_commit() {
    use laylark_view::Error;
    let dir = Temp::new("delta");
    let file = dir.0.join("main.lyk");
    let src = r#"from __future__ import laylark_0_2
A=layer(1,0)
B=layer(2,0)
class T(BaseTech):
    dbu=nm
    grid=nm
    connectivity=connectivity([A,B])
@cell(tech=T,name="FIRST")
def first():
    place(box((0,0),(4,4)),layer=A)
@cell(tech=T,name="SECOND")
def second():
    place(box((0,0),(8,8)),layer=B)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(first())
    place(second())
"#;
    fs::write(&file, src).unwrap();
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let mut d = Design::new(&budget, file.clone()).unwrap();
    let first = d.verified_inputs();
    assert!(first.identity_map && first.complete_evidence && first.connectivity_rules, "{first:?}");
    let available = laylark_record::display::Capabilities {
        connectivity: true,
        assertions: true,
        check_full: true,
    };
    assert_eq!(first.capabilities(available), available);
    let before = verify(&mut d, 1);
    fs::write(
        &file,
        src.replace("    connectivity=connectivity([A,B])\n", "")
            .replace("(4,4)", "(5,5)")
            .replace("    place(second())\n", ""),
    )
    .unwrap();
    let mut pending = Vec::new();
    let abort = d.refresh(true, &mut |changes, verified| {
        assert!(
            verified.complete_evidence && verified.identity_map && !verified.connectivity_rules
        );
        assert_eq!(changes.len(), 2);
        assert_eq!(verified.capabilities(available), Default::default());
        assert!(changes[0].node > 0 && changes[0].node < changes[1].node);
        assert!(changes[0].segment_hash.is_some());
        assert!(changes[1].segment_hash.is_none());
        pending.extend_from_slice(changes);
        Err(Error::Capacity)
    });
    assert!(matches!(abort, Err(Error::Capacity)));
    assert_eq!(d.verified_inputs(), first);
    assert!(json(&mut d, "/status").contains(r#""generation":"1""#));
    assert!(matches!(d.request("/gds", b""),Ok(Response::Data(gds)) if *gds == before));
    json(&mut d, "/replay");
    assert!(
        d.refresh(false, &mut |changes, verified| {
            assert_eq!(changes, pending);
            assert!(!verified.connectivity_rules);
            Ok(())
        })
        .unwrap()
    );
    assert!(!d.verified_inputs().connectivity_rules);
    assert_ne!(verify(&mut d, 2), before);
}

#[test]
fn insufficient_delta_scratch_preserves_the_previous_generation() {
    let dir = assembly("delta-scratch");
    let file = dir.0.join("eval-config.json");
    let budget = Budget::new(Usage { limit: 1, ..Default::default() }, None).unwrap();
    let mut d = Design::open_config(&budget, file, Default::default()).unwrap();
    let original = verify(&mut d, 1);
    fs::write(dir.0.join("libs/new/size.lyk"), "from __future__ import laylark_0_2\nwidth=9\n")
        .unwrap();
    assert!(d.refresh(true, &mut |_, _| panic!("published despite failed delta")).is_err());
    let status = json(&mut d, "/status");
    assert!(status.contains(r#""generation":"1""#) && status.contains(r#""stale":true"#));
    assert!(matches!(d.request("/gds",b""),Ok(Response::Data(data)) if *data == original));
    json(&mut d, "/replay");
}

const MULTI: &str = r#"
@cell(name="ALT",tech=T)
def other():
    place(box((0,0),(size,8)),layer=layer(1,0))
@entry(tech=T,dbu=nm,grid=nm)
def second():
    place(other())
@entry(tech=T,dbu=nm,grid=nm)
def broken():
    fail("entry failed")
"#;
const SELECT: &str = r#"{"entry_name":"second"}"#;

#[test]
fn switch_entry_publishes_one_revision_and_preserves_the_configuration() {
    use common::post;
    let dir = assembly("switch-entry");
    let src = format!("{MAIN}{MULTI}");
    fs::write(dir.0.join("ws/src/main.lyk"), &src).unwrap();
    let config = dir.0.join("eval-config.json");
    let file = config.clone();
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(Design::open_config(b, file, Default::default()).unwrap()),
    )
    .unwrap();
    let read = |path| post(&s, path, 2, "", 200);
    let text = |path| String::from_utf8(read(path)).unwrap();
    let select = |body, status| String::from_utf8(post(&s, "entry", 2, body, status)).unwrap();
    select(SELECT, 403);
    common::exchange(&s);
    let open = r#"{"op":"open","request":"1","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{"connectivity":false,"assertions":false,"check_full":false},
        "viewport":{"op":"view","device_box":["0","0","32","32"],"credit":"200000","grid":{
        "center":[{"num":"16","den":1},{"num":"16","den":1}],"dbu_per_pixel":{"num":"1","den":1},
        "dpr":{"num":"1","den":1},"offset":[0,0],"cross_width":1,"halo":false}}}"#;
    post(&s, "control", 2, open, 200);
    let load = text("load");
    assert!(load.contains(r#""entry_name":"main""#), "{load}");
    for name in ["main", "second", "broken"] {
        assert!(load.contains(&format!(r#""kind":"entry","name":"{name}""#)), "{load}");
    }
    let before = text("status");
    let first = read("record");
    let manifest = read("manifest");
    for body in [
        "",
        "{",
        "[]",
        "{}",
        r#"{"entry":"second"}"#,
        r#"{"entry_name":1}"#,
        r#"{"entry_name":""}"#,
        r#"{"entry_name":"other"}"#,
        r#"{"entry_name":"missing"}"#,
        r#"{"entry_name":"second","extra":null}"#,
        r#"{"entry_name":"main","entry_name":"second"}"#,
    ] {
        select(body, 400);
    }
    assert_eq!(text("status"), before);
    let switched = select(SELECT, 200);
    assert_eq!(switched, text("status"));
    assert!(switched.contains(r#""generation":"2""#));
    assert!(switched.contains(r#""op":"invalidate","revision":"2","view":"1""#));
    assert!(text("load").contains(r#""entry_name":"second""#));
    assert!(text("report").contains(r#""target":"second""#));
    assert_ne!(read("manifest"), manifest);
    let second = read("record");
    assert_ne!(first, second);
    let tx = r#"{"op":"tx_begin","revision":"1","view":"1","request":"2","tx_id":"1","expected":null,"target":"vectors","kinds":15,"layer":[1,0],"group":0,"step":1,"covered_box":["0","0","32","32"]}"#;
    post(&s, "control", 2, tx, 409);
    let frames = post(&s, "control", 2, &tx.replace(r#""revision":"1""#, r#""revision":"2""#), 200);
    assert!(frames.windows(4).any(|p| p == b"LLDB"));
    let error = select(r#"{"entry_name":"broken"}"#, 422);
    assert!(error.contains("entry failed") && !error.contains("switch-entry"), "{error}");
    assert_eq!(text("status"), switched);
    assert_eq!(read("record"), second);
    assert!(text("load").contains(r#""entry_name":"second""#));
    read("replay");
    // A later reload must still use the last successful override.
    post(&s, "control", 2, r#"{"op":"invalidate"}"#, 200);
    assert_eq!(read("record"), second);
    let reset = select(r#"{"entry_name":null}"#, 200);
    assert!(reset.contains(r#""generation":"4""#));
    assert_eq!(text("load"), load);
    assert_eq!(read("record"), first);
    assert_eq!(read("manifest"), manifest);
    assert_eq!(fs::read(config).unwrap(), CONFIG.as_bytes());
    assert_eq!(read("source"), src.as_bytes());
}

#[test]
fn failed_entry_publication_keeps_the_original_options() {
    let dir = assembly("entry-publish");
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    let file = dir.0.join("eval-config.json");
    fs::write(&file, CONFIG.replace(r#","entry_name":"main""#, "")).unwrap();
    let mut d = Design::open_config(&budget, file.clone(), Default::default()).unwrap();
    assert!(json(&mut d, "/load").contains(r#""entry_name":"main""#));
    fs::write(&file, CONFIG).unwrap();
    fs::write(dir.0.join("ws/src/main.lyk"), format!("{MAIN}{MULTI}")).unwrap();
    assert!(d.poll());
    let old = verify(&mut d, 2);
    assert!(matches!(
        d.select_entry(SELECT.as_bytes(), &mut |_, _| Err(laylark_raster::Error::Reduce)),
        Err(laylark_serve::EntryError::Rejected(503))
    ));
    assert_eq!(verify(&mut d, 2), old);
    d.invalidate().unwrap();
    assert_eq!(verify(&mut d, 3), old);
}

#[test]
fn loose_entry_selection_before_open_survives_an_ambiguous_reset() {
    let dir = Temp::new("loose-entry");
    let file = dir.0.join("main.lyk");
    let source = format!("{MAIN}{MULTI}").replace(r#"load("@lib/size.lyk","size")"#, "size=2");
    fs::write(&file, &source).unwrap();
    let options = DesignOptions { entry_name: Some("main".into()), ..Default::default() };
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(Design::open(b, file, options).unwrap()),
    )
    .unwrap();
    common::exchange(&s);
    let selected = common::post(&s, "entry", 2, SELECT, 200);
    assert!(std::str::from_utf8(&selected).unwrap().contains(r#""invalidation":null"#));
    common::post(&s, "entry", 2, r#"{"entry_name":null}"#, 422);
    assert_eq!(common::post(&s, "status", 2, "", 200), selected);
    let modules = String::from_utf8(common::post(&s, "load", 2, "", 200)).unwrap();
    assert!(modules.contains(r#""entry_name":"second""#));
}

#[test]
fn entry_name_tracks_the_declaration_even_when_private_or_aliased() {
    let dir = Temp::new("entry-alias");
    let file = dir.0.join("main.lyk");
    let budget = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None).unwrap();
    for (name, alias) in
        [("_preview", ""), ("main", "preview = main"), ("_main", "preview = _main")]
    {
        let src = MAIN
            .replace(r#"load("@lib/size.lyk","size")"#, "size=2")
            .replace("def main()", &format!("def {name}()"));
        fs::write(&file, format!("{src}{alias}\n")).unwrap();
        let mut d = Design::new(&budget, file.clone()).unwrap();
        let load = json(&mut d, "/load");
        assert!(json(&mut d, "/report").contains(&format!(r#""target":"{name}""#)));
        assert!(load.contains(&format!(r#""entry_name":"{name}""#)), "{load}");
        assert_eq!(load.matches(r#""kind":"entry""#).count(), usize::from(name == "main"));
        if !alias.is_empty() {
            assert!(load.contains(r#""kind":"alias","name":"preview""#));
            assert!(matches!(d.request("/entry", br#"{"entry_name":"preview"}"#), Err(400)));
            verify(&mut d, 1);
        }
    }
}

#[test]
fn entry_response_survives_a_slow_evaluation() {
    use laylark_raster::{Result, engine::Plan};
    use laylark_record::display::VerifiedInputs;
    use laylark_view::session::{Begin, Change, Viewport};
    struct Slow<'a>(Design<'a>);
    impl Scene for Slow<'_> {
        fn select_entry(
            &mut self,
            body: &[u8],
            publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
        ) -> std::result::Result<(), laylark_serve::EntryError> {
            std::thread::sleep(std::time::Duration::from_millis(5100));
            self.0.select_entry(body, publish)
        }
        fn status(&mut self, latest: Option<&str>) -> std::result::Result<Response<'_>, u16> {
            self.0.status(latest)
        }
        fn prepare(
            &mut self,
            b: Begin,
            v: Viewport,
        ) -> Result<(Plan<'_>, &mut dyn laylark_serve::Feed)> {
            self.0.prepare(b, v)
        }
    }
    let dir = assembly("slow-entry");
    fs::write(dir.0.join("ws/src/main.lyk"), format!("{MAIN}{MULTI}")).unwrap();
    let file = dir.0.join("eval-config.json");
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(Slow(Design::open_config(b, file, Default::default()).unwrap())),
    )
    .unwrap();
    common::exchange(&s);
    let reply = common::post(&s, "entry", 2, SELECT, 200);
    assert!(std::str::from_utf8(&reply).unwrap().contains(r#""generation":"2""#));
    assert_eq!(reply, common::post(&s, "status", 2, "", 200));
}
