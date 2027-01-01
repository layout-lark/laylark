use super::{Case, fs};
use laylark_evidence::Md5State;
pub(super) const SOURCE: &str = r#"from __future__ import laylark_0_2
A=layer(1,0)
class T(BaseTech):
    dbu=nm
    grid=nm
    connectivity=connectivity([A])
@cell(name="TOP",tech=T)
def top():
    place(box((0,0),(2,2)),layer=A)
    assert_count(sel.self(A),2,name="one")
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
const G: &str = "out/layout.gds";
const E: &str = "out/check-evidence.json";
const C: &str = "out/check-report.json";
const R: &str = "out/eval-report.json";

fn design(src: &str) -> Case {
    let c = Case::new();
    fs::write(c.0.join("top.lyk"), src).unwrap();
    c
}
#[test]
fn entry_is_explicit_and_deep_never_publishes() {
    let c = design(SOURCE);
    c.run(&["check", "top.lyk"], 0);
    c.run(&["check", "--deep", "top.lyk", "--json"], 0);
    c.run(&["build", "top.lyk", "--max-steps=1", "--json"], 2);
    c.run(&["build", "top.lyk", "--record", "top.lyk", "--force"], 4);
    c.run(&["build", "--cell", "top.lyk:top"], 4);
    c.run(&["build", "top.lyk", "--full"], 4);
    c.run(&["build", "top.lyk", "--draft-assertions"], 4);
    c.run(&["build", "top.lyk", "--check-level=all"], 4);
    assert_eq!(fs::read_dir(&c.0).unwrap().count(), 1);
    fs::write(c.0.join("top.lyk"), SOURCE.replace("place(top())", "x=1/0")).unwrap();
    c.run(&["check", "top.lyk"], 0);
    c.run(&["check", "--deep", "top.lyk"], 1);
    c.run(&["build", "top.lyk", "--out-dir", "out"], 1);
    assert!(c.0.join(R).exists() && !c.0.join(G).exists());
}

#[test]
fn detached_reports_preserve_raw_evidence_and_reapply_policy() {
    let c = design(SOURCE);
    let (rows, _) = c.run(
        &["build", "top.lyk", "--out-dir", "out", "--check", "--json", "--fail-on", "violation"],
        5,
    );
    assert_eq!(rows.matches(r#""type":"artifact""#).count(), 5);
    for line in rows.lines() {
        laylark_conformance::Json::parse(line).unwrap();
    }
    c.run(&["assert", G, E, "--out", "copy"], 0);
    assert_eq!(fs::read(c.0.join(C)).unwrap(), fs::read(c.0.join("copy")).unwrap());
    for path in [C, R] {
        c.run(&["report", "show", path], 0);
        c.run(&["report", "diff", path, path, "--json"], 0);
    }
    c.run(&["report", "diff", C, R], 4);
    c.run(&["assert", G, E, "--cache-dir", "cache"], 4);
    let args = ["assert", G, E, "--top=root:0", "--cache-dir", "cache", "--json"];
    assert!(c.run(&args, 0).0.contains("cache miss"));
    let mut strict = args.to_vec();
    strict.push("--fail-on=violation,unchecked");
    assert!(c.run(&strict, 5).0.contains("cache hit"));
    let entry = fs::read_dir(c.0.join("cache")).unwrap().next().unwrap().unwrap().path();
    fs::write(&entry, b"corrupt").unwrap();
    assert!(c.run(&strict, 5).0.contains("cache miss"));
    assert_eq!(fs::read(&entry).unwrap(), b"corrupt");
    strict.push("--force");
    assert!(c.run(&strict, 5).0.contains("cache miss"));
    assert!(c.run(&strict, 5).0.contains("cache hit"));
    let mut bytes = fs::read(c.0.join(E)).unwrap();
    bytes.push(b' ');
    fs::write(c.0.join(E), &bytes).unwrap();
    let mut md5 = Md5State::new().unwrap();
    md5.update(&bytes).unwrap();
    let mut hex = String::new();
    md5.finish().unwrap().write_hex(&mut hex).unwrap();
    let result = c.run(&args, 0).0;
    assert!(result.contains("cache miss") && result.contains(&hex));
    assert_eq!(fs::read_dir(c.0.join("cache")).unwrap().count(), 2);
    for level in ["0", "1", "auto", "full"] {
        c.run(&["assert", G, E, "--check-level", level, "--out", "other", "--force"], 0);
        c.run(&["report", "diff", C, "other"], 5);
    }
    c.run(&["assert", G, E, "--max-memory=1"], 2);
    fs::write(c.0.join(E), "{}").unwrap();
    assert!(c.run(&["assert", G, E, "--json"], 4).0.contains("invalid_evidence"));
}
#[test]
fn all_targets_preflight_and_replacement_is_atomic() {
    let c = design(SOURCE);
    fs::create_dir(c.0.join("out")).unwrap();
    fs::write(c.0.join(R), "keep").unwrap();
    c.run(&["build", "top.lyk", "--out-dir", "out"], 4);
    assert!(!c.0.join(G).exists());
    assert_eq!(fs::read(c.0.join(R)).unwrap(), b"keep");
    c.run(&["build", "top.lyk", "-o", "top.lyk", "--force"], 4);
    c.run(&["build", "top.lyk", "--out-dir", ".", "--force"], 4);
    c.run(&["build", "top.lyk", "--mount", "test=out", "--out", "out/nested/new.gds"], 4);
    assert!(!c.0.join("out/nested").exists());
    c.run(&["build", "top.lyk", "--out-dir", "out", "--force"], 0);
    c.run(&["assert", G, E, "--out", E, "--force"], 4);
    fs::hard_link(c.0.join(G), c.0.join("old")).unwrap();
    fs::write(c.0.join("old"), "old").unwrap();
    c.run(&["build", "top.lyk", "-o", G, "--force"], 0);
    assert_eq!(fs::read(c.0.join("old")).unwrap(), b"old");
    assert_eq!(fs::read_dir(c.0.join("out")).unwrap().count(), 4);
}
#[test]
fn mixed_net_preserves_evaluation_and_healthy_root() {
    let c = design(include_str!("../../../../../conformance/checker/e22-mixed-roots.lyk"));
    let (rows, err) = c.run(&["build", "top.lyk", "--check", "--out-dir", "out", "--json"], 1);
    assert!(err.contains("E16-2") && err.contains("workspace/top.lyk:20:5"), "{err}");
    assert!(
        rows.lines()
            .any(|s| s.starts_with(r#"{"type":"diag","diagnostic":{"#) && s.contains("E16-2"))
    );
    assert!(rows.contains("E16-2") && rows.contains("healthy"));
    assert!(fs::read_to_string(c.0.join(R)).unwrap().contains(r#""completed":true"#));
    for flags in [&[][..], &["--json"]] {
        let (out, err) = c.run(&[&["assert", G, E, "--check-level=full"][..], flags].concat(), 1);
        assert!(err.contains("E16-2") && err.contains("workspace/top.lyk:20:5"), "{err}");
        assert!(out.contains("healthy"));
    }
    let report =
        laylark_evidence::CheckReport::decode(&fs::read(c.0.join(C)).unwrap(), Default::default())
            .unwrap();
    assert!(laylark_check::state_totals(&report).unwrap().satisfied > 0);
}
#[test]
fn offline_netlist_has_no_ambient_reader() {
    let c = design(include_str!("../../../../../conformance/checker/h04-devmap.lyk"));
    let path = c.0.join("pair.spi");
    fs::write(&path, include_bytes!("../../../../../conformance/checker/pair.spi")).unwrap();
    c.run(&["build", "top.lyk", "--out-dir", "out"], 0);
    fs::remove_file(path).unwrap();
    let args = [
        "assert",
        G,
        E,
        "--top=root:0",
        "--check-level=full",
        "--cache-dir=cache",
        "--fail-on=violation",
        "--json",
    ];
    for status in ["miss", "hit"] {
        let (out, _) = c.run(&args, 5);
        assert!(
            out.contains(status) && out.contains(r#""satisfied":1,"unchecked":0,"violation":1"#)
        );
    }
}
#[test]
fn embedded_waiver_suppresses_policy_failure() {
    let c = design(
        &SOURCE.replace("@entry", "    waiver(\"review\",target=\"one\",max_hits=1)\n@entry"),
    );
    let (out, _) = c.run(&["build", "top.lyk", "--check", "--fail-on=violation", "--json"], 0);
    assert!(out.contains(r#""waived":1"#));
}
#[cfg(windows)]
#[test]
fn unc_spelling_is_rejected_before_input_access() {
    let c = Case::new();
    for path in [r"\\example.invalid\share\x", r"\\?\UNC\example.invalid\share\x"] {
        for args in [
            vec!["build", "missing", "-o", path],
            vec!["assert", "missing", path],
            vec!["report", "diff", "missing", path],
        ] {
            assert!(c.run(&args, 4).1.contains("local disk"));
        }
    }
}

#[test]
fn config_relative_mount_and_explicit_selection() {
    let c = Case::new();
    fs::create_dir(c.0.join("src")).unwrap();
    fs::write(c.0.join("src/top.lyk"), SOURCE).unwrap();
    fs::write(c.0.join("src/config"),r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"."}},"entry_root":"app","entry_file":"top.lyk","check_tops":["root:0"],"check_level":0,"resource_limits":{"steps":1}}"#).unwrap();
    c.run(&["build", "--config=src/config", "--check"], 2);
    let (out, _) = c.run(
        &[
            "--config",
            "src/config",
            "build",
            "--max-steps=100000",
            "--check",
            "--cache-dir=cache",
            "--out-dir=out",
            "--check-level=full",
            "--json",
        ],
        0,
    );
    assert!(out.contains("config_selected") && out.contains(r#""check_level":"full""#));
    c.run(&["assert", G, E, "--top=root:0", "--check-level=full", "--out", "other"], 0);
    c.run(&["report", "diff", C, "other"], 0);
}
#[test]
fn skipping_child_assertions_does_not_trigger_policy() {
    let source = SOURCE
        .replace("@entry", "@cell(name=\"WRAPPER\",tech=T)\ndef wrap():\n    place(top())\n@entry")
        .replace("def main():\n    place(top())", "def main():\n    place(wrap())");
    let c = design(&source);
    let (out, _) = c.run(
        &[
            "build",
            "top.lyk",
            "--check",
            "--check-level=0",
            "--fail-on=violation,unchecked",
            "--out-dir=out",
            "--json",
        ],
        0,
    );
    assert!(out.contains(r#""skipped_subcell_assertions":1"#));
    c.run(&["assert", G, E, "--check-level=full", "--fail-on=violation"], 5);
}

#[test]
fn cache_is_disjoint_even_on_hit_and_oversize_is_a_miss() {
    let c = design(SOURCE);
    c.run(&["build", "top.lyk", "--out-dir=out"], 0);
    let args = ["assert", G, E, "--top=root:0", "--cache-dir=cc", "--json"];
    c.run(&args, 0);
    let file = fs::read_dir(c.0.join("cc")).unwrap().next().unwrap().unwrap().path();
    let original = fs::read(&file).unwrap();
    let mut hit = args.to_vec();
    hit.extend(["--force", "--out", file.to_str().unwrap()]);
    c.run(&hit, 4);
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(c.run(&args, 0).0.contains("cache hit"));
    for (dir, out) in [("new", "new"), ("new", "new/next/report"), ("new/cache", "new")] {
        c.run(&["assert", G, E, "--top=root:0", "--cache-dir", dir, "--out", out, "--force"], 4);
        c.run(
            &[
                "build",
                "top.lyk",
                "--check",
                "--top=root:0",
                "--cache-dir",
                dir,
                "--out-dir",
                out,
                "--force",
            ],
            4,
        );
    }
    #[cfg(windows)]
    c.run(&["assert", G, E, "--top=root:0", "--cache-dir=NEW", "--out=new/x"], 4);
    assert!(!c.0.join("new").exists());
    fs::File::create(&file).unwrap().set_len(268_435_457).unwrap();
    assert!(c.run(&args, 0).0.contains("cache miss"));
    assert_eq!(file.metadata().unwrap().len(), 268_435_457);
}
#[test]
fn diff_matches_statement_identity_and_keeps_semantic_fields() {
    use laylark_evidence::{CheckReport, Value};
    let c = design(&SOURCE.replace("@entry", "    assert_width(A,3)\n@entry"));
    c.run(&["build", "top.lyk", "--check", "--out-dir=out"], 0);
    let original = fs::read(c.0.join(C)).unwrap();
    for variant in 0..4 {
        let mut doc = CheckReport::decode(&original, Default::default()).unwrap().into_fields();
        let Value::Array(tops) = doc.get_mut("tops").unwrap() else { panic!() };
        let Value::Object(top) = &mut tops[0] else { panic!() };
        if variant == 0 {
            let Value::Array(instances) = top.get_mut("instances").unwrap() else { panic!() };
            let Value::Object(instance) = &mut instances[0] else { panic!() };
            let Value::Array(units) = instance.get_mut("violations").unwrap() else { panic!() };
            let Value::Object(unit) = &mut units[0] else { panic!() };
            assert!(unit.remove("sort_key").is_some());
        } else {
            let Value::Array(rows) = top.get_mut("by_statement").unwrap() else { panic!() };
            assert_eq!(rows.len(), 2);
            rows.reverse();
            let Value::Object(row) = &mut rows[0] else { panic!() };
            if variant == 2 {
                assert!(row.remove("names").is_some());
            }
            if variant == 3 {
                row.insert("exec_count".into(), Value::Integer("2".into()));
            }
        }
        fs::write(
            c.0.join("-alt"),
            CheckReport::from_fields(doc, Default::default()).unwrap().encode(),
        )
        .unwrap();
        c.run(&["report", "diff", "--json", "--", C, "-alt"], if variant == 3 { 5 } else { 0 });
    }
    fs::copy(c.0.join(R), c.0.join("-eval")).unwrap();
    c.run(&["report", "show", "--", "-eval"], 0);
    c.run(&["report", "diff", R, "--", "-eval"], 0);
    c.run(&["report", "show", "-eval"], 4);
}

#[cfg(windows)]
#[test]
fn reject_config_junction_before_schema_validation() {
    let c = Case::new();
    fs::create_dir(c.0.join("real")).unwrap();
    fs::write(c.0.join("real/bad"), "!").unwrap();
    let setup=std::process::Command::new("powershell.exe").current_dir(&c.0)
        .args(["-NoProfile","-Command","New-Item -ItemType Junction -Path alias -Target (Resolve-Path real).Path -ErrorAction Stop"]).output().unwrap();
    assert!(setup.status.success());
    for args in [
        vec!["build", "--config=alias/bad"],
        vec!["build", "top.lyk", "--mode=lenient", "--lenient-config=alias/bad"],
    ] {
        assert!(c.run(&args, 4).1.contains("output link"));
    }
    fs::remove_dir(c.0.join("alias")).unwrap();
}

#[test]
fn diff_ignores_only_presentation_keys_on_suppressed_geometry() {
    use laylark_evidence::{CheckReport, Value};
    let c=design(&SOURCE.replace("@entry","    assert_width(A,3,name=\"width\")\n    waiver(\"review\",target=\"width\",max_hits=1)\n@entry"));
    c.run(&["build", "top.lyk", "--check", "--out-dir=out"], 0);
    let original = fs::read(c.0.join(C)).unwrap();
    for variant in 0..3 {
        let mut doc = CheckReport::decode(&original, Default::default()).unwrap().into_fields();
        let Value::Array(tops) = doc.get_mut("tops").unwrap() else { panic!() };
        let Value::Object(top) = &mut tops[0] else { panic!() };
        let Value::Array(waivers) = top.get_mut("waivers").unwrap() else { panic!() };
        let Value::Object(waiver) = &mut waivers[0] else { panic!() };
        let Value::Array(items) = waiver.get_mut("suppressed_geometry").unwrap() else { panic!() };
        let Value::Object(unit) = &mut items[0] else { panic!() };
        assert!(unit.remove("sort_key").is_some());
        if variant == 1 {
            unit.insert("sort_key".into(), Value::from("display"));
        }
        if variant == 2 {
            waiver.insert("reason".into(), Value::from("different"));
        }
        fs::write(
            c.0.join("alt"),
            CheckReport::from_fields(doc, Default::default()).unwrap().encode(),
        )
        .unwrap();
        c.run(&["report", "diff", C, "alt", "--json"], if variant == 2 { 5 } else { 0 });
    }
}

#[test]
fn diff_preserves_multiplicities_for_repeated_statement_identities() {
    use laylark_evidence::{CheckReport, Value};
    let c = design(&SOURCE.replace(
        "@entry",
        "    assert_count(sel.self(A),2)\n    assert_count(sel.self(A),2)\n@entry",
    ));
    c.run(&["build", "top.lyk", "--check", "--out-dir=out"], 0);
    let original = fs::read(c.0.join(C)).unwrap();
    for (name, counts) in
        [("a", ["1", "2", "2"]), ("b", ["2", "2", "1"]), ("changed", ["2", "1", "1"])]
    {
        let mut doc = CheckReport::decode(&original, Default::default()).unwrap().into_fields();
        let Value::Array(tops) = doc.get_mut("tops").unwrap() else { panic!() };
        let Value::Object(top) = &mut tops[0] else { panic!() };
        let Value::Array(rows) = top.get_mut("by_statement").unwrap() else { panic!() };
        let row = rows.pop().unwrap();
        rows.clear();
        for count in counts {
            let mut fields = row.as_object().unwrap().clone();
            fields.insert("exec_count".into(), Value::Integer(count.into()));
            rows.push(Value::Object(fields));
        }
        fs::write(
            c.0.join(name),
            CheckReport::from_fields(doc, Default::default()).unwrap().encode(),
        )
        .unwrap();
    }
    c.run(&["report", "diff", "a", "b", "--json"], 0);
    c.run(&["report", "diff", "a", "changed", "--json"], 5);
}

#[test]
fn sidecar_is_an_explicit_disjoint_artifact() {
    let c = design(SOURCE);
    let args = ["build", "top.lyk", "--record", "sidecar", "--out-dir=out", "--check", "--json"];
    assert_eq!(c.run(&args, 0).0.matches(r#""type":"artifact""#).count(), 6);
    let original = fs::read(c.0.join("sidecar")).unwrap();
    assert!(original.starts_with(b"LLRC"));
    c.run(&["build", "top.lyk", "--record=sidecar"], 4);
    for opt in ["--out=sidecar", "--out-dir=sidecar", "--out-dir=new"] {
        let record = if opt.ends_with("new") { "new/file" } else { "sidecar" };
        c.run(&["build", "top.lyk", "--record", record, opt, "--force"], 4);
    }
    assert_eq!(fs::read(c.0.join("sidecar")).unwrap(), original);
    assert!(!c.0.join("new").exists());
    fs::write(c.0.join("sidecar"), "old").unwrap();
    c.run(&["build", "top.lyk", "--record=sidecar", "--force"], 0);
    assert_eq!(fs::read(c.0.join("sidecar")).unwrap(), original);
    #[cfg(windows)]
    for path in [r"\\example.invalid\share\x", r"\\?\UNC\example.invalid\share\x"] {
        c.run(&["build", "top.lyk", "--record", path], 4);
        c.run(&["view", path, "--no-open"], 4);
    }
}
#[test]
fn trusted_ui_only_and_no_overlap() {
    let c = design(SOURCE);
    fs::create_dir(c.0.join("ui")).unwrap();
    fs::create_dir(c.0.join("src")).unwrap();
    fs::write(c.0.join("src/top.lyk"), SOURCE).unwrap();
    for cmd in ["view", "serve"] {
        for invalid in ["ui", "missing", "src/top.lyk"] {
            c.run(&[cmd, "--no-open", "src/top.lyk", "--ui-dir", invalid], 4);
        }
        c.run(&[cmd, "--no-open", "src/top.lyk", "--ui-dir"], 4);
    }
    fs::write(c.0.join("ui/index.html"), "trusted ui").unwrap();
    fs::write(c.0.join("ui/style.json"), "{}").unwrap();
    fs::write(c.0.join("ui/icon.svg"), "<svg/>").unwrap();
    c.run(&["serve", "top.lyk", "--ui-dir=ui"], 4);
    c.run(&["view", "--no-open", "src/top.lyk", "--mount", "lib=ui", "--ui-dir=ui"], 4);
    configured_view(&c, &["src/top.lyk", "--ui-dir=ui"]);
    let config = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"src"}},"entry_root":"app","entry_file":"top.lyk"}"#;
    fs::write(c.0.join("eval.json"), config).unwrap();
    configured_view(&c, &["--config=eval.json", "--ui-dir=ui"]);
}

#[test]
fn entry_grants_match_save_policy() {
    let c = design(SOURCE);
    fs::create_dir(c.0.join("app")).unwrap();
    fs::write(c.0.join("app/main.lyk"), SOURCE).unwrap();
    for extra in [&[][..], &["--gds-path", "app"], &["--mount", "mirror=app"]] {
        let mut args = vec!["app/main.lyk"];
        args.extend_from_slice(extra);
        configured_view(&c, &args);
    }
}

#[test]
fn view_launch_authentication_and_shutdown() {
    let c = design(SOURCE);
    c.run(&["view", "top.lyk", "--port=65536", "--no-open"], 4);
    replay_view(&c, "top.lyk");
}
#[test]
fn view_startup_distinguishes_language_and_resource_failures() {
    let c = design("invalid !!!");
    c.run(&["view", "top.lyk", "--no-open"], 1);
    fs::write(c.0.join("top.lyk"), SOURCE.replace("place(top())", "x=1 << 1000000")).unwrap();
    c.run(&["view", "top.lyk", "--no-open"], 2);
}
#[cfg(windows)]
#[test]
fn replay_preserves_native_entry_and_import_spellings() {
    let c = design(&SOURCE.replace(
        "A=layer(1,0)",
        "load('LIB.lyk','x')
A=layer(x,0)",
    ));
    fs::write(
        c.0.join("lib.lyk"),
        "from __future__ import laylark_0_2
x=1
",
    )
    .unwrap();
    replay_view(&c, "TOP.lyk");
}
fn replay_view(c: &Case, name: &str) {
    configured_view(c, &[name]);
}
pub(super) fn configured_view(c: &Case, args: &[&str]) {
    view_from(&c.0, args, None);
}
#[test]
fn watched_configuration_reloads_check_policy_and_both_counters() {
    let c = design(SOURCE);
    let config = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"."}},"entry_root":"app","entry_file":"top.lyk","check_level":"auto"}"#;
    fs::write(c.0.join("eval.json"), config).unwrap();
    view_from(&c.0, &["--config=eval.json"], Some(config));
}
#[test]
fn direct_gds_view_and_serve() {
    let c = Case::new();
    for name in ["chip.gds", "chip.GDSII", "chip.gds2"] {
        fs::write(c.0.join(name), super::library(1)).unwrap();
        view_from(&c.0, &[name], None);
    }
    view_from(
        &c.0,
        &["chip.gds2", "--workers", "2", "--cache-dir=cache", "--cache-max-mb=5"],
        None,
    );
    assert_eq!(laylark_serve::gds_cache_stats(&c.0.join("cache"), 5 << 20).unwrap().entries, 1);
    for option in [
        "--workers=0",
        "--workers=bad",
        "--cache-max-mb=12",
        "--cache-max-mb=-1",
        "--config=eval.json",
        "--entry=main",
        "--cell=TOP",
        "--gds-path=.",
        "--max-depth=1",
        "--mount=lib=.",
        "other.lyk",
    ] {
        c.run(&["serve", "chip.gds", option], 4);
    }
}

fn view_from(dir: &std::path::Path, args: &[&str], watch: Option<&str>) {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        process::{Child, Command, Stdio},
        time::Duration,
    };
    struct Viewer(Child);
    impl Drop for Viewer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let gds = args.first().is_some_and(|a| a.starts_with("chip."));
    let mut child = Viewer(
        Command::new(env!("CARGO_BIN_EXE_laylark"))
            .args([
                if args.iter().any(|a| a.starts_with("--config") || a.ends_with(".gds2")) {
                    "serve"
                } else {
                    "view"
                },
                "--no-open",
                "--port",
                "0",
            ])
            .args(args)
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    let mut stdout = BufReader::new(child.0.stdout.take().unwrap());
    stdout.read_line(&mut line).unwrap();
    let (url, launch) = line.trim().split_once("/#").unwrap();
    assert_eq!(launch.len(), 64);
    let addr = url.strip_prefix("http://").unwrap();
    assert!(addr.starts_with("127.0.0.1:"));
    let exchange = |method: &str, path: &str, token: &str, status: u16, body: &str| {
        let mut socket = TcpStream::connect(addr).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(socket,"{method} {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {url}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        let mut bytes = Vec::new();
        socket.read_to_end(&mut bytes).unwrap();
        let response = String::from_utf8_lossy(&bytes).into_owned();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{path}: {:?}",
            response.lines().next()
        );
        assert!(!response.contains(launch));
        response
    };
    let request = |method: &str, path: &str, token: &str, status: u16| {
        exchange(method, path, token, status, "")
    };
    let call = |path: &str, token: &str, status| {
        request(if path == "/" { "GET" } else { "POST" }, path, token, status)
    };
    let landing = call("/", &"0".repeat(64), 200);
    if args.contains(&"--ui-dir=ui") {
        assert!(landing.ends_with("trusted ui"));
        for (file, mime) in
            [("style.json", "application/json; charset=utf-8"), ("icon.svg", "image/svg+xml")]
        {
            let r = request("GET", &format!("/assets/{file}"), &"0".repeat(64), 200);
            assert!(r.contains(&format!("Content-Type: {mime}\r\n")));
            assert!(r.contains("default-src 'none'") && r.contains("img-src 'self' data: blob:"));
        }
    } else {
        assert!(landing.contains("script-src 'none'"));
    }
    for header in ["frame-ancestors 'none'", "nosniff", "no-store"] {
        assert!(landing.contains(header));
    }
    call("/shutdown", launch, 403);
    let reply = call("/exchange", launch, 200);
    let key = reply.split_once(r#"{"key":""#).unwrap().1.strip_suffix(r#""}"#).unwrap();
    call("/exchange", launch, 403);
    if args.first() == Some(&"app/main.lyk") {
        let readonly = args.len() > 1;
        let file = exchange("POST", "/file", key, 200, r#"{"root":"workspace","file":"main.lyk"}"#);
        assert!(file.contains(&format!(r#""readonly":{readonly}"#)), "{file}");
        let status = call("/status", key, 200);
        let base = status.split_once(r#""base":""#).unwrap().1.split('"').next().unwrap();
        let text = laylark_serve::ArgumentJson::String(SOURCE.into()).encode().unwrap();
        exchange(
            "POST",
            "/save",
            key,
            if readonly { 403 } else { 200 },
            &format!(r#"{{"base":"{base}","text":{text}}}"#),
        );
    }
    assert!(call("/status", key, 200).contains(r#""generation":"1""#));
    if gds {
        assert!(call("/load", key, 200).contains(r#""readonly_gds":true"#));
        call("/check", key, 404);
        call("/save", key, 403);
    } else {
        assert!(call("/replay", key, 200).contains(r#""verified":true"#));
        assert!(call("/check", key, 200).contains("laylark.check_report"));
    }
    for route in ["/manifest", "/evidence", "/report", "/load"] {
        let row = call(route, key, 200);
        assert!(!row.contains(&dir.to_string_lossy().replace('\\', "/")));
    }
    if args.iter().any(|s| s.ends_with("preview.json")) {
        assert!(call("/load", key, 200).contains(r#""readonly":true"#));
        call("/save", key, 403);
        exchange("POST", "/entry", key, 403, r#"{"entry_name":"main"}"#);
        assert!(call("/inventory", key, 200).contains("structs"));
    }
    if let Some(config) = watch {
        // Before I-07 open there is no client revision to invalidate.
        let open = r#"{"op":"open","request":"1","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{"connectivity":false,"assertions":false,"check_full":false},
            "viewport":{"op":"view","device_box":["0","0","32","32"],"credit":"200000","grid":{
            "center":[{"num":"16","den":1},{"num":"16","den":1}],"dbu_per_pixel":{"num":"1","den":1},
            "dpr":{"num":"1","den":1},"offset":[0,0],"cross_width":1,"halo":false,"k":1}}}"#;
        let reply = exchange("POST", "/control", key, 200, open);
        assert!(reply.contains(r#""revision":"1","view":"1""#));
        let miss =
            r#"{"op":"invalidate","revision":"1","files":[{"root":"app","file":"unrelated.lyk"}]}"#;
        assert!(
            exchange("POST", "/control", key, 200, miss).contains(r#""revision":"1","view":"1""#)
        );
        assert!(call("/check", key, 200).contains(r#""check_level":"auto""#));
        fs::write(dir.join("eval.json"), config.replace("auto", "full")).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let status = request("GET", "/status", key, 200);
            if status.contains(r#""generation":"2""#) {
                assert!(status.contains(r#""revision":"2","view":"1""#), "{status}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{status}");
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(call("/check", key, 200).contains(r#""check_level":"full""#));
    }
    if args.iter().any(|s| s.starts_with("--cell")) {
        request("GET", "/source", key, 404);
        call("/source", key, 404);
        call("/save", key, 403);
        exchange("POST", "/entry", key, 403, r#"{"entry_name":null}"#);
        assert!(call("/load", key, 200).contains(r#""entry_name":null"#));
        assert!(request("GET", "/status", key, 200).contains(r#""generation":"1""#));
        for route in ["/gds", "/record"] {
            assert!(!call(route, key, 200).split_once("\r\n\r\n").unwrap().1.is_empty());
        }
    }
    call("/shutdown", key, 200);
    assert!(child.0.wait().unwrap().success());
    let mut extra = String::new();
    stdout.read_to_string(&mut extra).unwrap();
    assert!(extra.is_empty());
    let mut stderr = String::new();
    child.0.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    if args.contains(&"--ui-dir=ui") {
        assert!(stderr.is_empty());
    } else {
        assert_eq!(stderr.lines().count(), 1);
        assert!(stderr.contains("viewer/ui") && stderr.contains("--ui-dir"));
    }
}

#[cfg(windows)]
#[test]
fn source_load_escape_is_a_language_error_but_cli_junction_is_a_host_error() {
    let c = Case::new();
    for dir in ["root", "outside"] {
        fs::create_dir(c.0.join(dir)).unwrap();
    }
    fs::write(c.0.join("outside/lib.lyk"), "from __future__ import laylark_0_2\nx=1\n").unwrap();
    fs::write(
        c.0.join("root/main.lyk"),
        SOURCE.replace("A=layer(1,0)", "load('linked/lib.lyk','x')\nA=layer(x,0)"),
    )
    .unwrap();
    let setup=std::process::Command::new("powershell.exe").current_dir(&c.0)
        .args(["-NoProfile","-Command","New-Item -ItemType Junction -Path root/linked -Target (Resolve-Path outside).Path -ErrorAction Stop"]).output().unwrap();
    assert!(setup.status.success());
    for command in ["check", "build", "view"] {
        let run = |file, code| {
            let mut args = vec![command, file];
            if command == "view" {
                args.push("--no-open");
            }
            c.run(&args, code)
        };
        assert!(run("root/main.lyk", 1).1.contains("E4-1"));
        run("root/linked/lib.lyk", 4);
    }
    fs::create_dir(c.0.join("root/libs")).unwrap();
    fs::write(c.0.join("root/top.lyk"), SOURCE).unwrap();
    c.run(&["view", "--no-open", "root/top.lyk", "--max-steps=1"], 2);
    for arg in [
        "--mount=lib=root/linked/../libs",
        "--gds-path=root/linked/../libs",
        "--workspace-root=root/linked/..",
    ] {
        c.run(&["view", "--no-open", "root/top.lyk", arg, "--max-steps=1"], 4);
    }
    c.run(&["view", "--no-open", "root/linked/../top.lyk", "--max-steps=1"], 4);
    fs::remove_dir(c.0.join("root/linked")).unwrap();
}

const W08: &str = include_str!("../../../../../conformance/checker/w08-unvisited.lyk");

#[test]
fn aborted_offline_report_binds_raw_bytes_and_never_enters_cache() {
    let c = design(W08);
    c.run(&["build", "top.lyk", "--out-dir=out"], 0);
    let mut raw = fs::read(c.0.join(E)).unwrap();
    raw.extend_from_slice(b"  ");
    fs::write(c.0.join(E), &raw).unwrap();
    let mut md5 = Md5State::new().unwrap();
    md5.update(&raw).unwrap();
    let mut digest = String::new();
    md5.finish().unwrap().write_hex(&mut digest).unwrap();
    let mut args = vec!["assert", G, E, "--check-level=full", "--max-occurrences", "1", "--out", C];
    let (human, _) = c.run(&args, 2);
    assert!(human.contains("INCOMPLETE") && human.contains("resource_abort"));
    let file = c.0.join(C);
    let first = fs::read_to_string(&file).unwrap();
    assert!(first.contains(&digest) && first.contains(r#""expected_instances":"unknown""#));
    fs::write(&file, "keep").unwrap();
    args.extend(["--top=root:0", "--cache-dir=cache", "--json"]);
    c.run(&args, 4);
    assert_eq!(fs::read(&file).unwrap(), b"keep");
    args.push("--force");
    let (json, _) = c.run(&args, 2);
    let report = fs::read_to_string(&file).unwrap();
    let result = json.lines().last().unwrap();
    assert!(
        result.contains(r#""status":"resource_abort","exit_code":2"#)
            && result.contains(report.trim())
    );
    assert!(report.contains(&digest) && report.contains(r#""completed":false"#));
    assert!(!c.0.join("cache").exists());
    c.run(
        &[
            "assert",
            G,
            E,
            "--max-occurrences=1",
            "--check-level=full",
            "--max-memory=16384",
            "--out=tiny",
        ],
        2,
    );
    assert!(!c.0.join("tiny").exists());
}

#[test]
fn selected_roots_share_budget_in_evidence_order() {
    let c = design(
        &W08.replace("    place(TOP())", "    place(TOP())\n    place(TOP())\n    place(TOP())"),
    );
    fs::create_dir(c.0.join("src")).unwrap();
    fs::rename(c.0.join("top.lyk"), c.0.join("src/top.lyk")).unwrap();
    let select = |ids: &str| {
        fs::write(c.0.join("cfg"),format!(r#"{{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"app","roots":{{"app":{{"path":"src"}}}},"entry_file":"top.lyk","check_level":"full","check_tops":[{ids}],"resource_limits":{{"max_occurrences":2}}}}"#)).unwrap();
    };
    let args = ["build", "--config=cfg", "--check", "--out-dir=out"];
    for invalid in ["", r#""root:0","root:0""#, r#""root:0","root:7""#] {
        select(invalid);
        c.run(&args, 4);
        assert!(!c.0.join("out").exists());
    }
    select(r#""root:2","root:0""#);
    assert!(
        c.run(&["build", "--config=cfg", "--check", "--cache-dir=cache"], 4)
            .1
            .contains("exactly one")
    );
    c.run(&["build", "--config=cfg", "--check", "--top=root:2"], 0);
    c.run(&args, 2);
    for name in [G, E, "out/structure-manifest.json", R, C] {
        assert!(c.0.join(name).is_file());
    }
    assert!(fs::read_to_string(c.0.join(R)).unwrap().contains(r#""completed":true"#));
    let doc =
        laylark_evidence::CheckReport::decode(&fs::read(c.0.join(C)).unwrap(), Default::default())
            .unwrap();
    let tops = doc.fields()["tops"].as_array().unwrap();
    assert_eq!(tops.len(), 2);
    for (t, id) in tops.iter().zip(["root:0", "root:2"]) {
        let top = t.get("check_top").unwrap();
        assert_eq!(top.get("logical_root_id").unwrap().as_str(), Some(id));
        assert_eq!(top.get("selection_mode").unwrap().as_str(), Some("config_selected"));
        assert_eq!(t.get("completed"), Some(&laylark_evidence::Value::Bool(id == "root:0")));
    }
    c.run(&["build", "--config=cfg", "--check", "--max-occurrences=4"], 0);
}

#[test]
fn unknown_roots_never_publish_or_replace_artifacts() {
    let c = design(&W08.replace("    place(TOP())", "    place(TOP())\n".repeat(3).as_str()));
    fs::create_dir(c.0.join("src")).unwrap();
    fs::write(c.0.join("src/top.lyk"), fs::read(c.0.join("top.lyk")).unwrap()).unwrap();
    fs::write(c.0.join("cfg"),r#"{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"app","roots":{"app":{"path":"src"}},"entry_file":"top.lyk","check_tops":["root:0","root:7"]}"#).unwrap();
    let config = ["build", "--config=cfg", "--check", "--out-dir=out"];
    let explicit =
        ["build", "top.lyk", "--check", "--top=root:7", "--out=bad.gds", "--record=bad.sidecar"];
    let files = [G, E, R, C, "out/structure-manifest.json", "bad.gds", "bad.sidecar"];
    for force in [false, true] {
        if force {
            fs::create_dir(c.0.join("out")).unwrap();
            for name in files {
                fs::write(c.0.join(name), "keep").unwrap();
            }
        }
        for args in [&config[..], &explicit[..]] {
            let mut args = args.to_vec();
            if force {
                args.push("--force");
            }
            let (_, human) = c.run(&args, 4);
            args.push("--json");
            let (json, err) = c.run(&args, 4);
            assert_eq!(human, err);
            assert!(
                json.contains("unknown logical root: root:7")
                    && !json.contains(r#""type":"artifact""#)
            );
        }
        if !force {
            assert!(!c.0.join("out").exists());
        }
        for name in files {
            let path = c.0.join(name);
            if force {
                assert_eq!(fs::read(path).unwrap(), b"keep");
            } else {
                assert!(!path.exists());
            }
        }
    }
    c.run(&["build", "top.lyk", "--top=root:7", "--out=bad.gds", "--force"], 4);
    assert_eq!(fs::read(c.0.join("bad.gds")).unwrap(), b"keep");
    c.run(&["build", "top.lyk", "--out-dir=valid"], 0);
    c.run(
        &[
            "assert",
            "valid/layout.gds",
            "valid/check-evidence.json",
            "--top=root:7",
            "--out",
            C,
            "--force",
        ],
        4,
    );
    assert_eq!(fs::read(c.0.join(C)).unwrap(), b"keep");
}

#[test]
fn workspace_envelope_cli() {
    let c = Case::new();
    let json = |s: &str| laylark_serve::ArgumentJson::String(s.to_owned()).encode().unwrap();
    let cfg = json(
        r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"r":{"path":"app"}},"entry_root":"r","entry_file":"m.lyk"}"#,
    );
    let save = |source: &str| {
        fs::write(c.0.join("preview.json"),format!(r#"{{"schema":"laylark.workspace_envelope","schema_version":"0.1","eval_config":{cfg},"directories":{{"app":{{"files":{{"m.lyk":{{"size":{},"sha256":"56533e52f7042e122265affb2e0252e0c62943703099e0fd912ef59d8cd320f0",{source}}}}}}}}}}}"#,SOURCE.len())).unwrap()
    };
    save(&format!(r#""text":{}"#, json(SOURCE)));
    c.run(&["check", "--config", "preview.json"], 0);
    c.run(&["check", "--config", "preview.json", "--deep", "--json"], 0);
    c.run(&["check", "--config", "preview.json", "--entry", "main"], 4);
    c.run(&["render", "preview.json", "--width=80", "-o", "preview.png", "--json"], 0);
    configured_view(&c, &["preview.json"]);
    configured_view(&c, &["--config=preview.json"]);
    save(r#""src":"https://example.org/m.lyk""#);
    let (_, err) = c.run(&["check", "--config", "preview.json"], 4);
    assert!(err.contains("offline"));
    c.run(
        &[
            "check",
            "--config",
            "preview.json",
            "--allow-remote",
            "--allow-origin",
            "https://other.org",
            "--allow-origin=https://second.org",
        ],
        4,
    );
    c.run(&["serve", "preview.json", "--allow-origin=http://example.org"], 4);
    save(r#""blob":"file1""#);
    assert!(c.run(&["check", "--deep", "--config", "preview.json"], 4).1.contains("blob"));
}

#[test]
fn streaming_gds_output_matches_memory_and_cleans_up_on_abort() {
    let c = design(SOURCE);
    // Stream directly into a nested nonexistent output directory with --record and --cache.
    c.run(
        &[
            "build",
            "top.lyk",
            "-o",
            "nested/dir/out.gds",
            "--record",
            "nested/dir/rec.llrc",
            "--cache",
            "--json",
        ],
        0,
    );
    let streamed = fs::read(c.0.join("nested/dir/out.gds")).unwrap();
    let recorded = fs::read(c.0.join("nested/dir/rec.llrc")).unwrap();
    // Compare byte-for-byte with in-memory laylark_eval::record.
    let mut host = laylark_host::MemHost::default();
    let root = host.add_root(laylark_host::RootKind::Workspace, "workspace");
    let entry = laylark_host::VPath::new(root, "top.lyk").unwrap();
    host.insert_file(&entry, SOURCE.as_bytes()).unwrap();
    let cfg = laylark_eval::Config::new(entry);
    let opts = laylark_eval::GenerateOptions { cache: true, ..Default::default() };
    let mem = laylark_eval::record(&host, &cfg, &opts).unwrap();
    assert_eq!(streamed, mem.generated.gds);
    assert_eq!(streamed.len() as u64, mem.generated.gds_length);
    assert!(recorded.starts_with(b"LLRC"));
    let mut md5_hex = String::new();
    laylark_evidence::Md5Digest::from_bytes(mem.generated.gds_md5).write_hex(&mut md5_hex).unwrap();
    assert!(String::from_utf8_lossy(&recorded).contains(&md5_hex));
    let mut streamed_buf = Vec::new();
    let streamed_rec = laylark_eval::record_to(&host, &cfg, &opts, &mut streamed_buf).unwrap();
    assert!(streamed_rec.generated.gds.is_empty());
    assert_eq!(streamed_buf, mem.generated.gds);
    assert_eq!(streamed_rec.generated.gds_md5, mem.generated.gds_md5);
    assert_eq!(streamed_rec.generated.gds_length, mem.generated.gds_length);
    assert_eq!(streamed_rec.sidecar, mem.sidecar);
    // No stray .laylark-*.tmp files remain in nested/dir.
    let leftover: Vec<_> = fs::read_dir(c.0.join("nested/dir"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftover.is_empty(), "leftover tmp files: {leftover:?}");
    // Resource abort never truncates an existing output or creates nonexistent parents.
    c.run(&["build", "top.lyk", "-o", "nested/dir/out.gds", "--force", "--max-steps=1"], 2);
    assert_eq!(fs::read(c.0.join("nested/dir/out.gds")).unwrap(), streamed);
    c.run(&["build", "top.lyk", "-o", "aborted/out.gds", "--max-steps=1"], 2);
    assert!(!c.0.join("aborted").exists());
}

#[test]
fn virtual_flatten_check_levels_sel_own_and_net_ownership() {
    let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="donor", tech=T)
def donor():
    place(pin("A", layer=M1, shape=box((0, 0), (2, 2)), label_pos=(1, 1)))
    place(box((4, 0), (6, 2)), layer=M1, net="DONOR_NET")
    assert_width(M1, 10)
@cell(name="top", tech=T)
def top():
    d = donor()
    place(d, x=0, flatten=True)
    place(d, x=10, flatten=True)
    place(box((0, 10), (4, 14)), layer=M1, net="OWN_NET")
    assert_width(sel.own(M1), 2)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let c = design(src);
    for (idx, level) in ["0", "auto", "full"].iter().enumerate() {
        let out_dir = format!("out_{idx}");
        c.run(&["build", "top.lyk", "--check", "--check-level", level, "--out-dir", &out_dir], 0);
        let report = fs::read_to_string(c.0.join(&out_dir).join("check-report.json")).unwrap();
        assert!(report.contains(r#""status":"satisfied""#), "level={level}: {report}");
        assert!(report.contains(r#""selected_exact":5"#), "level={level}: {report}");
        assert!(report.contains(r#""violation":0"#), "level={level}: {report}");
    }
}

#[test]
fn max_check_work_and_resource_abort_attribution() {
    let src = r#"from __future__ import laylark_0_2
A = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity([A])
@cell(name="SUB", tech=T)
def sub():
    place(box((0, 0), (4, 4)), layer=A)
    assert_width(A, 2, name="w_sub")
@cell(name="TOP", tech=T)
def top():
    place(sub())
    assert_count(sel.self(A), 1, name="cnt_top")
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let c = design(src);
    for cmd in ["build", "assert"] {
        let (help, _) = c.run(&[cmd, "--help"], 0);
        assert!(help.contains("--max-check-work N"), "{cmd}: {help}");
    }
    let (_, usage_err) = c.run(&["build", "top.lyk", "--max-check-work=10"], 4);
    assert!(usage_err.contains("--max-check-work requires build --check"), "{usage_err}");
    for bad in [
        vec!["build", "top.lyk", "--check", "--max-check-work=-1"],
        vec!["build", "top.lyk", "--check", "--max-check-work=abc"],
        vec!["build", "top.lyk", "--check", "--max-check-work"],
        vec!["check", "top.lyk", "--max-check-work=10"],
        vec!["assert", "a.gds", "b.json", "--max-check-work=-1"],
        vec!["assert", "a.gds", "b.json", "--max-check-work=abc"],
    ] {
        c.run(&bad, 4);
    }

    let (_, low_err) = c.run(
        &[
            "build",
            "top.lyk",
            "--check",
            "--check-level=full",
            "--max-check-work=5",
            "--out-dir=low",
        ],
        2,
    );
    assert!(
        low_err.contains("resource abort[limit:geometry-work]")
            && low_err.contains("limit: 5")
            && low_err.contains("stage: extraction"),
        "{low_err}"
    );
    let low_bytes = fs::read(c.0.join("low/check-report.json")).unwrap();
    let low_doc = laylark_evidence::CheckReport::decode(&low_bytes, Default::default()).unwrap();
    let top = &low_doc.fields()["tops"].as_array().unwrap()[0];
    let diag = &top.get("diagnostics").unwrap().as_array().unwrap()[0];
    let extra = diag.get("extra").unwrap();
    assert_eq!(diag.get("code").unwrap().as_str(), Some("resource_abort"));
    assert_eq!(extra.get("resource").unwrap().as_str(), Some("limit:geometry-work"));
    assert_eq!(extra.get("limit").unwrap().as_u64(), Some(5));
    assert_eq!(extra.get("stage").unwrap().as_str(), Some("extraction"));
    assert_eq!(extra.get("logical_root_id").unwrap().as_str(), Some("root:0"));

    let (low_json, _) = c.run(
        &["build", "top.lyk", "--check", "--check-level=full", "--max-check-work=5", "--json"],
        2,
    );
    assert!(
        low_json.lines().any(|line| line.starts_with(r#"{"type":"diag","diagnostic":{"#)
            && line.contains(r#""kind":"resource_abort""#)
            && line.contains(r#""code":"limit:geometry-work""#)
            && line.contains(r#""stage":"extraction""#)),
        "{low_json}"
    );

    c.run(
        &[
            "build",
            "top.lyk",
            "--check",
            "--check-level=full",
            "--max-check-work=100000",
            "--out-dir=high",
        ],
        0,
    );
    let high_bytes = fs::read(c.0.join("high/check-report.json")).unwrap();
    let high_doc = laylark_evidence::CheckReport::decode(&high_bytes, Default::default()).unwrap();
    assert_eq!(high_doc.fields()["completed"], laylark_evidence::Value::Bool(true));

    let (_, off_err) = c.run(
        &[
            "assert",
            "high/layout.gds",
            "high/check-evidence.json",
            "--check-level=full",
            "--max-check-work=5",
            "--out=off_low.json",
        ],
        2,
    );
    assert!(off_err.contains("resource abort[limit:geometry-work]"), "{off_err}");
    assert_eq!(fs::read(c.0.join("off_low.json")).unwrap(), low_bytes);

    let (off_json, _) = c.run(
        &[
            "assert",
            "high/layout.gds",
            "high/check-evidence.json",
            "--check-level=full",
            "--max-check-work=5",
            "--json",
        ],
        2,
    );
    assert!(off_json.contains(r#""code":"limit:geometry-work""#), "{off_json}");

    c.run(
        &[
            "assert",
            "high/layout.gds",
            "high/check-evidence.json",
            "--check-level=full",
            "--max-check-work=100000",
            "--out=off_high.json",
        ],
        0,
    );
    assert_eq!(fs::read(c.0.join("off_high.json")).unwrap(), high_bytes);

    let (vert_json, vert_err) = c.run(
        &[
            "assert",
            "high/layout.gds",
            "high/check-evidence.json",
            "--check-level=full",
            "--max-vertices=1",
            "--json",
        ],
        2,
    );
    assert!(vert_err.contains("resource abort[limit:geometry-vertices]"), "{vert_err}");
    assert!(vert_json.contains(r#""code":"limit:geometry-vertices""#), "{vert_json}");

    fs::write(
        c.0.join("cfg.json"),
        r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"."}},"entry_root":"app","entry_file":"top.lyk","check_level":"full","resource_limits":{"max_check_work":5}}"#,
    )
    .unwrap();
    c.run(&["build", "--config=cfg.json"], 0);
    let (_, cfg_err) = c.run(&["build", "--config=cfg.json", "--check"], 2);
    assert!(
        cfg_err.contains("resource abort[limit:geometry-work]") && cfg_err.contains("limit: 5"),
        "{cfg_err}"
    );
    c.run(&["build", "--config=cfg.json", "--check", "--max-check-work=100000"], 0);
}

#[test]
fn unmodeled_connectivity_warning_is_nonblocking_online_and_offline() {
    let src = r#"from __future__ import laylark_0_2
M1 = layer(10, 0)
UNMODELED = layer(30, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity([M1])
@cell(name="ROOT0_BAD", tech=T)
def root0_bad():
    place(box((0, 0), (4, 1)), layer=M1, net="A")
    place(pin("PA", layer=M1, shape=box((0, 0), (1, 1))))
    place(pin("PB", layer=M1, shape=box((3, 0), (4, 1))))
    # Unmodeled pin placed BEFORE unmodeled net declaration: earliest (gen_idx, exec_seq) is line 14!
    place(pin("P_AUX", layer=UNMODELED, shape=box((0, 4), (1, 5))))
    place(box((0, 2), (2, 3)), layer=UNMODELED, net="AUX")
    assert_connected("A", name="conn_a")
@cell(name="ROOT1_CLEAN", tech=T)
def root1_clean():
    place(box((0, 0), (4, 1)), layer=M1, net="B")
    place(pin("QB", layer=M1, shape=box((0, 0), (1, 1))))
    assert_connected("B", name="conn_b")
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(root0_bad())
    place(root1_clean())
"#;
    let c = design(src);
    let (_, build_err) = c.run(
        &["build", "top.lyk", "--out-dir", "out", "--check", "--fail-on", "violation,unchecked"],
        0,
    );
    assert!(build_err.contains("warning[warning:unmodeled-connectivity-layer]"), "{build_err}");
    assert!(build_err.contains("layer(30, 0)"), "{build_err}");
    assert!(build_err.contains("net 'AUX'; pin 'P_AUX'"), "{build_err}");
    assert!(build_err.contains("0:workspace/top.lyk:14:5"), "{build_err}");

    let (_, assert_err) = c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--fail-on",
            "violation,unchecked",
        ],
        0,
    );
    assert!(assert_err.contains("warning[warning:unmodeled-connectivity-layer]"), "{assert_err}");
    assert!(assert_err.contains("layer(30, 0)"), "{assert_err}");
    assert!(assert_err.contains("net 'AUX'; pin 'P_AUX'"), "{assert_err}");
    assert!(assert_err.contains("0:workspace/top.lyk:14:5"), "{assert_err}");

    // Top-scoped parity (`--top=root:1` omits root:0's unmodeled warning both online and offline;
    // `--top=root:0` emits it with identical Loc both online and offline).
    let (_, build_top1_err) =
        c.run(&["build", "top.lyk", "--check", "--top=root:1", "--fail-on=violation,unchecked"], 0);
    assert!(
        !build_top1_err.contains("warning:unmodeled-connectivity-layer"),
        "online --top=root:1 leaked root:0 warning: {build_top1_err}"
    );
    let (_, assert_top1_err) = c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--top=root:1",
            "--fail-on=violation,unchecked",
        ],
        0,
    );
    assert!(
        !assert_top1_err.contains("warning:unmodeled-connectivity-layer"),
        "offline --top=root:1 leaked root:0 warning: {assert_top1_err}"
    );

    let (_, build_top0_err) =
        c.run(&["build", "top.lyk", "--check", "--top=root:0", "--fail-on=violation,unchecked"], 0);
    let (_, assert_top0_err) = c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--top=root:0",
            "--fail-on=violation,unchecked",
        ],
        0,
    );
    assert!(build_top0_err.contains("0:workspace/top.lyk:14:5"), "{build_top0_err}");
    assert_eq!(build_top0_err, assert_top0_err);
}

#[test]
fn openpdk_deliver_separates_public_and_private_manifests_and_enforces_production() {
    let c = Case::new();
    for dir in ["app", "params", "mock_dev", "priv_secret_root"] {
        fs::create_dir_all(c.0.join(dir)).unwrap();
    }
    fs::write(
        c.0.join("params/spec.lyk"),
        r#"from __future__ import laylark_0_2
W_DEV = 150 * nm
RATIO = num("1/3")
"#,
    )
    .unwrap();
    fs::write(
        c.0.join("mock_dev/mos.lyk"),
        r#"from __future__ import laylark_0_2
@cell(tech=BaseTech, name="mos_mock")
def mos(w: num):
    place(box((0, 0), (w, 1)), layer=layer(1, 0))
"#,
    )
    .unwrap();
    fs::write(
        c.0.join("priv_secret_root/secret_mos.lyk"),
        r#"from __future__ import laylark_0_2
@cell(tech=BaseTech, name="mos_prod")
def real_mos(w: num):
    place(box((0, 0), (w, 2)), layer=layer(1, 0))
UNUSED_CONST = 99
"#,
    )
    .unwrap();
    fs::write(c.0.join("app/internal.lyk"), "from __future__ import laylark_0_2\nMULT = 10\n")
        .unwrap();
    fs::write(
        c.0.join("app/top.lyk"),
        r#"from __future__ import laylark_0_2
load("./internal.lyk", "MULT")
load("@params/spec.lyk", "W_DEV", "RATIO")
load("@dev/mos.lyk", "mos")
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(tech=T, name="TOP")
def top():
    if RATIO != num("1/3"):
        fail("bad ratio")
    place(mos(W_DEV * MULT))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();

    // 1. Open/mock config: succeeds normally, rejected under --production across check/build/deliver.
    fs::write(
        c.0.join("eval-open.json"),
        r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "app": {"path": "app", "mounts": {"params": "params", "dev": "mock_dev"}},
    "params": {"path": "params", "kind": "data"},
    "mock_dev": {"path": "mock_dev", "maturity": "placeholder"}
  },
  "entry_root": "app",
  "entry_file": "top.lyk"
}"#,
    )
    .unwrap();
    c.run(&["check", "--config=eval-open.json"], 0);
    let (_, chk_prod_err) = c.run(&["check", "--config=eval-open.json", "--production"], 1);
    assert!(
        chk_prod_err.contains("production mode rejects placeholder root 'mock_dev'")
            && chk_prod_err.contains("app/top.lyk -> mock_dev/mos.lyk"),
        "{chk_prod_err}"
    );
    let (_, bld_prod_err) = c.run(&["build", "--config=eval-open.json", "--production"], 1);
    assert!(bld_prod_err.contains("placeholder root 'mock_dev'"), "{bld_prod_err}");
    let (_, del_prod_err) =
        c.run(&["deliver", "--config=eval-open.json", "--out-dir=dist_fail", "--production"], 1);
    assert!(del_prod_err.contains("placeholder root 'mock_dev'"), "{del_prod_err}");

    // 2. Private production config overriding @dev/mos.lyk -> priv_secret_root/secret_mos.lyk:
    //    succeeds with --production and writes cleanly separated SHA-256 manifests.
    fs::write(
        c.0.join("eval-priv.json"),
        r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "app": {"path": "app", "allow_overrides": "slots", "mounts": {"params": "params", "dev": "mock_dev"}},
    "params": {"path": "params", "kind": "data"},
    "mock_dev": {"path": "mock_dev", "maturity": "placeholder"},
    "priv_secret_root": {"path": "priv_secret_root", "visibility": "private"}
  },
  "entry_root": "app",
  "entry_file": "top.lyk",
  "load_overrides": [
    {
      "caller_root": "app",
      "from_path": "@dev/mos.lyk",
      "from_symbol": "mos",
      "to_root": "priv_secret_root",
      "to_path": "secret_mos.lyk",
      "to_symbol": "real_mos"
    },
    {
      "caller_root": "app",
      "from_path": "@dev/mos.lyk",
      "from_symbol": "never_imported",
      "to_root": "priv_secret_root",
      "to_path": "secret_mos.lyk",
      "to_symbol": "UNUSED_CONST"
    }
  ]
}"#,
    )
    .unwrap();
    c.run(
        &[
            "deliver",
            "--config=eval-priv.json",
            "--out-dir=dist",
            "--production",
            "--public-root=app",
            "--public-root=params",
        ],
        0,
    );
    let pub_manifest = fs::read_to_string(c.0.join("dist/delivery-manifest.public.json")).unwrap();
    let priv_manifest =
        fs::read_to_string(c.0.join("dist/delivery-manifest.private.json")).unwrap();
    let host_root_str = c.0.to_string_lossy();

    // Public manifest contains public files & SHA-256 digests, and ZERO private names or host paths!
    assert!(pub_manifest.contains(r#""schema":"laylark.delivery_manifest.public""#));
    assert!(pub_manifest.contains(r#""production":true"#));
    assert!(pub_manifest.contains(r#""has_placeholders":false"#));
    assert!(pub_manifest.contains(r#""file":"top.lyk""#));
    assert!(pub_manifest.contains(r#""file":"spec.lyk""#));
    assert!(pub_manifest.contains(r#""private_closure_sha256":""#));
    assert!(!pub_manifest.contains("priv_secret_root"), "{pub_manifest}");
    assert!(!pub_manifest.contains("secret_mos"), "{pub_manifest}");
    assert!(!pub_manifest.contains("real_mos"), "{pub_manifest}");
    assert!(!pub_manifest.contains(host_root_str.as_ref()), "{pub_manifest}");

    // Private manifest records private files and edge-resolved active/inactive load_overrides!
    assert!(priv_manifest.contains(r#""schema":"laylark.delivery_manifest.private""#));
    assert!(priv_manifest.contains(r#""to_root":"priv_secret_root""#));
    assert!(priv_manifest.contains(r#""file":"secret_mos.lyk""#));
    assert!(priv_manifest.contains(r#""active":true"#), "{priv_manifest}");
    assert!(priv_manifest.contains(r#""active":false"#), "{priv_manifest}");
    assert!(
        pub_manifest.contains(r#""configured_override_count":2"#)
            && pub_manifest.contains(r#""active_override_count":1"#),
        "{pub_manifest}"
    );
    assert!(!priv_manifest.contains(host_root_str.as_ref()), "{priv_manifest}");

    // Changing a configured override symbol alters private_closure_sha256 even when private files stay identical!
    let extract_closure_sha = |doc_text: &str| -> String {
        let marker = r#""private_closure_sha256":""#;
        let start = doc_text.find(marker).unwrap() + marker.len();
        doc_text[start..start + 64].to_owned()
    };
    let sha_a = extract_closure_sha(&pub_manifest);
    let tweaked_cfg = fs::read_to_string(c.0.join("eval-priv.json"))
        .unwrap()
        .replace("never_imported", "never_imported_v2");
    fs::write(c.0.join("eval-priv-v2.json"), tweaked_cfg).unwrap();
    c.run(
        &[
            "deliver",
            "--config=eval-priv-v2.json",
            "--out-dir=dist_v2",
            "--production",
            "--public-root=app",
            "--public-root=params",
        ],
        0,
    );
    let pub_manifest_v2 =
        fs::read_to_string(c.0.join("dist_v2/delivery-manifest.public.json")).unwrap();
    let sha_b = extract_closure_sha(&pub_manifest_v2);
    assert_ne!(sha_a, sha_b, "private_closure_sha256 must bind normalized override fields");

    // 3. Unauthorized internal ./internal.lyk hijack on ANY effective public root (with or without
    //    `--public-root`, and with explicit `"visibility": "public"`) is blocked under `deliver`,
    //    while ordinary `build` remains compatible and explicit `"allow_overrides": "all"` authorizes it!
    fs::write(
        c.0.join("eval-hijack.json"),
        r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "app": {"path": "app", "mounts": {"params": "params", "dev": "mock_dev"}},
    "params": {"path": "params", "kind": "data"},
    "mock_dev": {"path": "mock_dev"},
    "priv_secret_root": {"path": "priv_secret_root", "visibility": "private"}
  },
  "entry_root": "app",
  "entry_file": "top.lyk",
  "load_overrides": [
    {
      "caller_root": "app",
      "from_path": "./internal.lyk",
      "from_symbol": "MULT",
      "to_root": "priv_secret_root",
      "to_path": "secret_mos.lyk",
      "to_symbol": "UNUSED_CONST"
    }
  ]
}"#,
    )
    .unwrap();
    let (_, hijack_default_err) =
        c.run(&["deliver", "--config=eval-hijack.json", "--out-dir=dist_hijack_def"], 1);
    assert!(hijack_default_err.contains("unauthorized load_override"), "{hijack_default_err}");
    c.run(&["build", "--config=eval-hijack.json", "-o", "legacy_build.gds"], 0);

    let (_, hijack_err) = c.run(
        &["deliver", "--config=eval-hijack.json", "--out-dir=dist_hijack", "--public-root=app"],
        1,
    );
    assert!(hijack_err.contains("unauthorized load_override"), "{hijack_err}");

    let vis_pub_cfg = fs::read_to_string(c.0.join("eval-hijack.json"))
        .unwrap()
        .replace(r#""path": "app","#, r#""path": "app", "visibility": "public","#);
    fs::write(c.0.join("eval-hijack-vis.json"), &vis_pub_cfg).unwrap();
    let (_, hijack_vis_err) = c.run(
        &[
            "deliver",
            "--config=eval-hijack-vis.json",
            "--out-dir=dist_hijack_vis",
            "--public-root=params",
        ],
        1,
    );
    assert!(hijack_vis_err.contains("unauthorized load_override"), "{hijack_vis_err}");

    let allow_all_cfg = vis_pub_cfg.replace(
        r#""visibility": "public","#,
        r#""visibility": "public", "allow_overrides": "all","#,
    );
    fs::write(c.0.join("eval-allow-all.json"), allow_all_cfg).unwrap();
    c.run(&["deliver", "--config=eval-allow-all.json", "--out-dir=dist_allow_all"], 0);
}

#[test]
fn assert_area_end_to_end_subcell_merge_window_opaque_and_offline_replay() {
    let src = r#"from __future__ import laylark_0_2
M1 = layer(10, 0)
M2 = layer(20, 0)
M3 = layer(30, 0)
M4 = layer(40, 0)
M5 = layer(50, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="PAD_CELL", tech=T)
def pad_cell():
    # 1 x 1 pad (area = 1 um^2, below min_area = 4 um^2 when isolated).
    place(box((0, 0), (1, 1)), layer=M1)
    assert_area(M1, min_area=4, name="pad_min")

@cell(name="SMALL_STUB", tech=T)
def small_stub():
    place(box((0, 0), (1, 1)), layer=M3)
    assert_area(M3, min_area=10, name="stub_prov")
    assert_area(M3, min_area=3, name="stub_unc")

@cell(name="TOP", tech=T)
def top():
    # 1. Subcell pad isolated at (0, 0) -> violation; second instance at (20, 0) merged into 10x1 wire -> satisfied!
    p_iso = place(pad_cell(), x=0, y=0)
    p_merged = place(pad_cell(), x=20, y=0)
    place(box((20, 0), (30, 1)), layer=M1)
    # Distant unrelated small scrap in parent must NOT trigger false positive on p_merged!
    place(box((100, 100), (100.5, 100.5)), layer=M1)
    # Waive p_iso's violation via class="area" waiver:
    waiver("known test pad", cls="area", params={"target": M1, "min_area": 4}, path=p_iso)

    # 2. max_area violation, min_area=0..max_area, min+max interval, and hole deduction:
    place(box((0, 20), (4, 23)), layer=M4)  # area = 12
    assert_area(sel.own(M4), min_area=0, max_area=10, name="max_only_viol")
    assert_area(sel.own(M4), min_area=10, max_area=15, expect=1, name="range_ok")

    # Ring with hole on M5: 4x4 (16) minus 3x3 hole (9) = net area 7
    place(box((0, 0), (4, 4)) - box((0.5, 0.5), (3.5, 3.5)), layer=M5)
    assert_area(M5, min_area=8, name="hole_deducted_viol")
    assert_area(M5, min_area=7, max_area=7, expect=1, name="hole_exact_ok")

    # 3. window anti-clipping: 10x2 bar (area = 20) touched by 1x1 window must measure full area 20, not clipped 1!
    assert_area(M1, min_area=8, window=box((20, 0), (20.5, 0.5)), name="win_no_clip_ok")
    assert_area(M1, max_area=8, window=box((20, 0), (20.5, 0.5)), name="win_no_clip_viol")

    # 4. Opaque self-intersecting bowtie on M2 (bbox 4x4, area <= 16, lower bound empty):
    place(boundary_rec([(0, 0), (4, 4), (4, 0), (0, 4), (0, 0)]), layer=M2)
    assert_area(M2, min_area=2, name="opaque_min_unc")
    assert_area(M2, max_area=10, name="opaque_max_unc")
    assert_area(M2, max_area=20, name="opaque_max_sat")

    # 5. Exact 1x1 subcell touching 2x2 opaque bowtie in parent (c_hi area <= 5):
    #    min_area=10 -> proven violation; min_area=3 -> unchecked!
    place(small_stub(), x=0, y=0)
    place(boundary_rec([(1, 0), (3, 2), (3, 0), (1, 2), (1, 0)]), layer=M3)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let c = design(src);
    c.run(&["build", "top.lyk", "--out-dir", "out", "--check", "--check-level=full"], 0);
    let online_bytes = fs::read(c.0.join("out/check-report.json")).unwrap();
    let report = laylark_evidence::CheckReport::decode(&online_bytes, Default::default()).unwrap();
    let instances = report.fields()["tops"].as_array().unwrap()[0]
        .get("instances")
        .unwrap()
        .as_array()
        .unwrap();

    let status_by_name = |want: &str| -> Vec<&str> {
        instances
            .iter()
            .filter(|i| i.get("name").and_then(laylark_evidence::Value::as_str) == Some(want))
            .map(|i| i.get("status").and_then(laylark_evidence::Value::as_str).unwrap())
            .collect()
    };

    // pad_min has 2 occurrences: p_iso (waived) and p_merged (satisfied)!
    assert_eq!(status_by_name("pad_min"), vec!["waived", "satisfied"]);
    assert_eq!(status_by_name("max_only_viol"), vec!["violation"]);
    assert_eq!(status_by_name("range_ok"), vec!["satisfied"]);
    assert_eq!(status_by_name("hole_deducted_viol"), vec!["violation"]);
    assert_eq!(status_by_name("hole_exact_ok"), vec!["satisfied"]);
    assert_eq!(status_by_name("win_no_clip_ok"), vec!["satisfied"]);
    assert_eq!(status_by_name("win_no_clip_viol"), vec!["violation"]);
    assert_eq!(status_by_name("opaque_min_unc"), vec!["unchecked"]);
    assert_eq!(status_by_name("opaque_max_unc"), vec!["unchecked"]);
    assert_eq!(status_by_name("opaque_max_sat"), vec!["satisfied"]);
    assert_eq!(status_by_name("stub_prov"), vec!["violation"]);
    assert_eq!(status_by_name("stub_unc"), vec!["unchecked"]);

    // Offline detached replay via `laylark assert` must match byte-for-byte!
    c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--out=out/offline-report.json",
            "--check-level=full",
            "--fail-on=violation",
        ],
        5,
    );
    let offline_bytes = fs::read(c.0.join("out/offline-report.json")).unwrap();
    assert_eq!(online_bytes, offline_bytes);
}

#[test]
fn place_render_pin_false_end_to_end_connectivity_dangling_and_offline_replay() {
    let c = Case::new();
    // 1. Build synthetic external GDS macro first:
    //    - Metal bar on (10, 0) from (0, 0) to (4, 1) + label "A" at (0, 0)
    //    - NO metal at (8, 0)..(9, 1) (to verify dangling unrendered pin B is caught!)
    fs::write(
        c.0.join("make_macro.lyk"),
        r#"from __future__ import laylark_0_2
M1 = layer(10, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="STD_INV", tech=T)
def std_inv():
    place(box((0, 0), (4, 1)), layer=M1)
    place(text((0, 0), "A"), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(std_inv())
"#,
    )
    .unwrap();
    c.run(&["build", "make_macro.lyk", "-o", "std_inv.gds"], 0);

    // 2. Wrap std_inv.gds with render_pin=False on external pins A (2 access points) and B (missing metal),
    //    plus a rendered host pin VDD (render_pin=True default).
    fs::write(
        c.0.join("top.lyk"),
        r#"from __future__ import laylark_0_2
M1 = layer(10, 0)

class WrapTech(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity([M1])
    def render_pin(self, p: Pin):
        if p.shape != None:
            place(p.shape, layer=p.layer)
        if p.label_pos != None:
            place(text(p.label_pos, p.name), layer=p.layer)

@cell(name="WRAP_INV", tech=WrapTech)
def wrap_inv():
    ext = gds_file("std_inv.gds", prefix="EXT_", layers={(10, 0): M1})
    place(ext)
    place(
        pin("A", layer=M1, shape=box((0, 0), (1, 1)), label_pos=(0, 0), direction="input", use="signal"),
        render_pin=False,
    )
    place(
        pin("A", layer=M1, shape=box((3, 0), (4, 1)), direction="input", use="signal"),
        render_pin=False,
    )
    place(
        pin("B_DANGLING", layer=M1, shape=box((8, 0), (9, 1)), direction="output", use="signal"),
        render_pin=False,
    )
    place(box((0, 4), (4, 5)), layer=M1, net="VDD")
    place(pin("VDD", layer=M1, shape=box((0, 4), (1, 5)), label_pos=(0, 4), direction="inout", use="power"))

@cell(name="TOP", tech=WrapTech)
def top():
    place(
        wrap_inv(),
        x=10,
        y=20,
        orient="MX",
        netmap={"A": "SIG_A", "B_DANGLING": "SIG_B", "VDD": "VDD_TOP"},
    )
    # Connect SIG_A[0] externally in TOP as well:
    place(box((10, 19), (14, 20)), layer=M1, net="SIG_A")
    assert_count(sel.self_pins(direction="input"), 2, name="cnt_in_pins")
    assert_count(sel.self_pins(use="power"), 1, name="cnt_pwr_pins")
    assert_connected("SIG_A", name="conn_sig_a")
    assert_connected("VDD_TOP", name="conn_vdd")
    assert_isolated(["SIG_A", "VDD_TOP"], name="iso_ok")
    assert_connected("SIG_B", name="conn_dangling_b")

@entry(tech=WrapTech, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();

    c.run(&["build", "top.lyk", "--out-dir", "out", "--check"], 0);

    let ev_text = fs::read_to_string(c.0.join("out/check-evidence.json")).unwrap();
    assert!(ev_text.contains(r#""pin_name":"A""#) && ev_text.contains(r#""rendered":false"#));

    let online_bytes = fs::read(c.0.join("out/check-report.json")).unwrap();
    let report = laylark_evidence::CheckReport::decode(&online_bytes, Default::default()).unwrap();
    let instances = report.fields()["tops"].as_array().unwrap()[0]
        .get("instances")
        .unwrap()
        .as_array()
        .unwrap();
    let find_inst = |want: &str| {
        instances
            .iter()
            .find(|i| i.get("name").and_then(laylark_evidence::Value::as_str) == Some(want))
            .unwrap()
    };
    assert_eq!(
        find_inst("cnt_in_pins").get("status").and_then(laylark_evidence::Value::as_str),
        Some("satisfied")
    );
    assert_eq!(
        find_inst("cnt_pwr_pins").get("status").and_then(laylark_evidence::Value::as_str),
        Some("satisfied")
    );
    assert_eq!(
        find_inst("conn_sig_a").get("status").and_then(laylark_evidence::Value::as_str),
        Some("satisfied")
    );
    assert_eq!(
        find_inst("conn_vdd").get("status").and_then(laylark_evidence::Value::as_str),
        Some("satisfied")
    );
    assert_eq!(
        find_inst("iso_ok").get("status").and_then(laylark_evidence::Value::as_str),
        Some("satisfied")
    );
    assert_eq!(
        find_inst("conn_dangling_b").get("status").and_then(laylark_evidence::Value::as_str),
        Some("violation")
    );
    assert_eq!(
        find_inst("conn_dangling_b")
            .get("dangling_declarations")
            .and_then(laylark_evidence::Value::as_u64),
        Some(1)
    );

    // Offline replay via `laylark assert`:
    c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--out=out/offline-report.json",
            "--fail-on=violation",
        ],
        5,
    );
    let offline_bytes = fs::read(c.0.join("out/offline-report.json")).unwrap();
    assert_eq!(online_bytes, offline_bytes);
}

#[test]
fn assert_area_uncertain_merging_spatial_waiver_expect_attribution_and_auto_level() {
    let src = r#"from __future__ import laylark_0_2
M_SEL = layer(11, 0)
M_MASK = layer(12, 0)
M_POS = layer(18, 0)
M_MERGE = layer(13, 0)
M_WAIVE = layer(14, 0)
M_EXP = layer(15, 0)
M_ALL = layer(16, 0)
M_AUTO = layer(17, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="POS_ONLY_CHILD", tech=T)
def pos_only_child():
    # Child only places an opaque bowtie at (0..3, 0..3), so sel.self(M_POS) has lo=empty, hi=3x3.
    place(boundary_rec([(0, 0), (3, 3), (3, 0), (0, 3), (0, 0)]), layer=M_POS)
    assert_area(M_POS, min_area=12, name="pos_only_lo_unc")

@cell(name="FAR_UNEXPANDED", tech=T)
def far_unexpanded():
    place(box((0, 0), (3, 3)), layer=M_AUTO)

@cell(name="TOP", tech=T)
def top():
    # (a1) Explicit selection intersecting opaque mask:
    place(box((0, 0), (1, 1)), layer=M_SEL)
    place(boundary_rec([(0, 0), (2, 2), (2, 0), (0, 2), (0, 0)]), layer=M_MASK)
    assert_area(sel.own(M_SEL) & sel.own(M_MASK), min_area=4, name="pos_sel_unc")

    # (a2) Child has opaque bowtie (sel.lo=empty, sel.hi=3x3), parent places disconnected exact 1x1 inside (0..1, 0..1)
    #      AND an exact 4x4 at (10..14, 0..4) plus opaque bridge at (3..10, 0..3) so c_hi has area >= 12 while pos_only_lo has area 1 < 12!
    place(pos_only_child(), x=0, y=0)
    place(box((0, 0), (1, 1)), layer=M_POS)
    place(box((10, 0), (14, 4)), layer=M_POS)
    place(boundary_rec([(3, 0), (10, 3), (10, 0), (3, 3), (3, 0)]), layer=M_POS)

    # (b1) Multi-fragment merge inside a single c_hi: two 4x4 exact blocks (area 16 > max_area 10)
    #      bridged by a 2x2 opaque bowtie between x=4 and x=6 -> must emit at most 1 confirmed violation unit!
    place(box((0, 0), (4, 4)), layer=M_MERGE)
    place(box((6, 0), (10, 4)), layer=M_MERGE)
    place(boundary_rec([(4, 1), (6, 3), (6, 1), (4, 3), (4, 1)]), layer=M_MERGE)
    assert_area(M_MERGE, max_area=10, name="merged_two_frags")

    # (b2) Spatial waiver conservatism on single block + opaque extension:
    #      exact 4x4 block at (0,0)..(4,4) (area 16 > max_area 10) + opaque bowtie at (4,0)..(8,4).
    #      - Waiver touching ONLY opaque extension (5,0)..(8,4) must NOT waive the violation -> "violation"!
    #      - Waiver touching ONLY c_lo (0,0)..(4,4) waives the confirmed core, leaving c_hi \ c_lo -> "unchecked" (NOT "waived")!
    place(box((0, 0), (4, 4)), layer=M_WAIVE)
    place(boundary_rec([(4, 0), (8, 4), (8, 0), (4, 4), (4, 0)]), layer=M_WAIVE)
    assert_area(M_WAIVE, max_area=10, name="waive_opaque_only")
    waiver("only touches opaque ext", target="waive_opaque_only", region=box((5, 0), (8, 4)))
    assert_area(M_WAIVE, max_area=10, name="waive_core_only")
    waiver("only covers proven core", target="waive_core_only", region=box((0, 0), (4, 4)))

    # (b3) Upper::AllExcept with >= 2 separate exact blocks (via negative-width path_rec):
    place(box((0, 0), (4, 4)), layer=M_ALL)
    place(box((10, 0), (14, 4)), layer=M_ALL)
    place(path_rec([(50, 50), (52, 50)], width=-1), layer=M_ALL)
    assert_area(M_ALL, max_area=10, window=box((0, 0), (15, 4)), name="allexcept_two_blocks")

    # (c) expect=N attribution when Selected::Unknown:
    place(box((0, 0), (3, 3)), layer=M_EXP)
    place(box((5, 0), (8, 3)), layer=M_EXP)
    place(boundary_rec([(3, 0), (5, 3), (5, 0), (3, 3), (3, 0)]), layer=M_EXP)
    place(boundary_rec([(200, 200), (204, 204), (204, 200), (200, 204), (200, 200)]), layer=M_EXP)
    w_pads = box((0, 0), (2, 2)) | box((6, 0), (8, 2))
    assert_area(M_EXP, min_area=4, window=w_pads, name="exp_none_sat")
    assert_area(M_EXP, min_area=4, expect=2, window=w_pads, name="exp_two_unc")

    # (d) --check-level auto localized hidden child:
    place(far_unexpanded(), x=500, y=500)
    place(box((0, 0), (3, 3)), layer=M_AUTO)
    assert_area(M_AUTO, min_area=4, window=box((0, 0), (5, 5)), name="auto_local_sat")
    assert_area(M_AUTO, min_area=4, window=box((499, 499), (505, 505)), name="auto_far_hidden")

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let c = design(src);
    c.run(&["build", "top.lyk", "--out-dir", "out", "--check", "--check-level=0"], 0);
    let bytes = fs::read(c.0.join("out/check-report.json")).unwrap();
    let report = laylark_evidence::CheckReport::decode(&bytes, Default::default()).unwrap();
    let instances = report.fields()["tops"].as_array().unwrap()[0]
        .get("instances")
        .unwrap()
        .as_array()
        .unwrap();
    let inst = |want: &str| {
        instances
            .iter()
            .find(|i| i.get("name").and_then(laylark_evidence::Value::as_str) == Some(want))
            .unwrap_or_else(|| panic!("missing assertion {want}"))
    };
    let status =
        |want: &str| inst(want).get("status").and_then(laylark_evidence::Value::as_str).unwrap();

    // (a1)
    assert_eq!(status("pos_sel_unc"), "unchecked");

    // (b1) Multi-fragment merge emits at most 1 confirmed violation unit!
    assert_eq!(status("merged_two_frags"), "violation");
    assert_eq!(
        inst("merged_two_frags")
            .get("confirmed_violation_count")
            .and_then(laylark_evidence::Value::as_u64),
        Some(1)
    );

    // (b2) Spatial waiver conservatism:
    assert_eq!(status("waive_opaque_only"), "violation");
    assert_eq!(status("waive_core_only"), "unchecked");
    assert_eq!(
        inst("waive_core_only")
            .get("unwaived_violation_count")
            .and_then(laylark_evidence::Value::as_u64),
        Some(0)
    );

    // (b3) Upper::AllExcept with >= 2 blocks:
    assert_eq!(status("allexcept_two_blocks"), "violation");
    assert_eq!(
        inst("allexcept_two_blocks")
            .get("selected_exact")
            .and_then(laylark_evidence::Value::as_str),
        Some("unknown")
    );
    assert_eq!(
        inst("allexcept_two_blocks")
            .get("confirmed_violation_count")
            .and_then(laylark_evidence::Value::as_u64),
        Some(1)
    );

    // (c) expect=N attribution scoped locally (no 200..204 pollution):
    assert_eq!(status("exp_none_sat"), "satisfied");
    assert_eq!(status("exp_two_unc"), "unchecked");
    let exp_scope = format!("{:?}", inst("exp_two_unc").get("unchecked_scope").unwrap());
    assert!(!exp_scope.contains("200"), "distant opaque polluted scope: {exp_scope}");
    assert!(
        inst("exp_two_unc")
            .get("unchecked_scope")
            .and_then(|s| s.get("region"))
            .and_then(laylark_evidence::Value::as_array)
            .is_some_and(|a| !a.is_empty()),
        "expected non-empty attributed region: {exp_scope}"
    );

    // (d) --check-level auto localized hidden dependency:
    assert_eq!(status("auto_local_sat"), "satisfied");
    assert_eq!(status("auto_far_hidden"), "unchecked");
    assert_eq!(
        inst("auto_far_hidden")
            .get("unchecked_scope")
            .and_then(|s| s.get("reason"))
            .and_then(laylark_evidence::Value::as_str),
        Some("child interface does not prove the required dependency")
    );

    // Offline replay at depth-0 boundary cut matches byte-for-byte!
    c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--check-level=0",
            "--out=out/offline.json",
        ],
        0,
    );
    assert_eq!(fs::read(c.0.join("out/offline.json")).unwrap(), bytes);

    // (a2) Also run --check-level=full to verify subcell `pos_only_lo_unc` is "unchecked" (NOT "satisfied"):
    c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--check-level=full",
            "--out=out/offline-full.json",
        ],
        0,
    );
    let full_doc = laylark_evidence::CheckReport::decode(
        &fs::read(c.0.join("out/offline-full.json")).unwrap(),
        Default::default(),
    )
    .unwrap();
    let full_insts = full_doc.fields()["tops"].as_array().unwrap()[0]
        .get("instances")
        .unwrap()
        .as_array()
        .unwrap();
    let pos_only = full_insts
        .iter()
        .find(|i| {
            i.get("name").and_then(laylark_evidence::Value::as_str) == Some("pos_only_lo_unc")
        })
        .unwrap();
    assert_eq!(pos_only.get("status").and_then(laylark_evidence::Value::as_str), Some("unchecked"));
}

#[test]
fn assert_out_overwrite_requires_force_or_overwrite_alias() {
    let src = r#"from __future__ import laylark_0_2
A = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="TOP", tech=T)
def top():
    place(box((0, 0), (4, 4)), layer=A)
    assert_width(A, 2, name="w")
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let c = design(src);
    let (help, _) = c.run(&["assert", "--help"], 0);
    assert!(help.contains("[--force|--overwrite]"), "{help}");

    c.run(&["build", "top.lyk", "--out-dir=out"], 0);

    // 1. Fresh --out succeeds.
    c.run(&["assert", "out/layout.gds", "out/check-evidence.json", "--out=rep.json"], 0);
    let initial = fs::read(c.0.join("rep.json")).unwrap();
    assert!(!initial.is_empty());

    // 2. Existing --out without --force/--overwrite fails with actionable hint and preserves file.
    fs::write(c.0.join("rep.json"), b"sentinel").unwrap();
    let (_, err) =
        c.run(&["assert", "out/layout.gds", "out/check-evidence.json", "--out=rep.json"], 4);
    assert!(
        err.contains("cannot overwrite existing file (pass --force to overwrite)"),
        "expected overwrite hint, got: {err}"
    );
    assert_eq!(fs::read(c.0.join("rep.json")).unwrap(), b"sentinel");

    // 3. --force replaces existing report.
    c.run(&["assert", "out/layout.gds", "out/check-evidence.json", "--out=rep.json", "--force"], 0);
    assert_eq!(fs::read(c.0.join("rep.json")).unwrap(), initial);

    // 4. --overwrite alias replaces existing report too.
    fs::write(c.0.join("rep.json"), b"sentinel2").unwrap();
    c.run(
        &["assert", "out/layout.gds", "out/check-evidence.json", "--out=rep.json", "--overwrite"],
        0,
    );
    assert_eq!(fs::read(c.0.join("rep.json")).unwrap(), initial);

    // 5. Passing both --force and --overwrite is rejected as duplicate, and --overwrite=1 fails.
    let (_, dup_err) = c.run(
        &[
            "assert",
            "out/layout.gds",
            "out/check-evidence.json",
            "--out=rep.json",
            "--force",
            "--overwrite",
        ],
        4,
    );
    assert!(dup_err.contains("duplicate --force"), "{dup_err}");
    c.run(
        &["assert", "out/layout.gds", "out/check-evidence.json", "--out=rep.json", "--overwrite=1"],
        4,
    );

    // 6. Unconditional report protection (e.g. truncated config with --force) must not suggest --force.
    fs::write(c.0.join("broken-cfg.json"), br#"{"roots":"#).unwrap();
    fs::write(c.0.join("out/eval-report.json"), b"keep-report").unwrap();
    let (_, protected_err) =
        c.run(&["build", "--config=broken-cfg.json", "--out-dir=out", "--force"], 4);
    assert!(protected_err.contains("cannot overwrite"), "{protected_err}");
    assert!(
        !protected_err.contains("pass --force to overwrite"),
        "must not suggest --force when report replacement is forbidden: {protected_err}"
    );
    assert_eq!(fs::read(c.0.join("out/eval-report.json")).unwrap(), b"keep-report");
}

#[test]
fn build_and_deliver_spill_options_and_help_grouping() {
    let src = r#"from __future__ import laylark_0_2
A = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="TOP", tech=T)
def top():
    for i in range(64):
        place(box((i * 2, 0), (i * 2 + 1, 1)), layer=A)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let c = design(src);

    for cmd in ["build", "deliver"] {
        let (help, _) = c.run(&[cmd, "--help"], 0);
        assert!(help.contains("Common options:"), "{cmd}: {help}");
        assert!(help.contains("Advanced / conformance options:"), "{cmd}: {help}");
        assert!(help.contains("--spill-dir DIR"), "{cmd}: {help}");
        assert!(help.contains("--no-spill"), "{cmd}: {help}");
    }

    // `check` does not accept spill flags.
    c.run(&["check", "top.lyk", "--no-spill"], 4);
    c.run(&["check", "top.lyk", "--spill-dir=spill"], 4);

    // `--no-spill` conflicts with `--spill-dir`, and `--no-spill=1` is rejected.
    let (_, conflict_err) =
        c.run(&["build", "top.lyk", "--no-spill", "--spill-dir=spill", "-o", "bad.gds"], 4);
    assert!(conflict_err.contains("--no-spill conflicts with --spill-dir"), "{conflict_err}");
    c.run(&["build", "top.lyk", "--no-spill=1", "-o", "bad2.gds"], 4);

    // `--spill-dir` overlapping `--out-dir`, `-o` target, or input directory is rejected
    // before any spill directory or file is created.
    c.run(&["build", "top.lyk", "--out-dir=out", "--spill-dir=out"], 4);
    c.run(&["build", "top.lyk", "--out-dir=out", "--spill-dir=."], 4);
    c.run(&["build", "top.lyk", "--spill-dir=tmp_overlap", "-o", "tmp_overlap/layout.gds"], 4);
    assert!(!c.0.join("tmp_overlap").exists(), "rejected --spill-dir must not be created");

    fs::create_dir_all(c.0.join("in_dir")).unwrap();
    c.run(
        &[
            "build",
            "top.lyk",
            "--mount=lib=in_dir",
            "--spill-dir=in_dir/sub_spill",
            "-o",
            "out_mount.gds",
        ],
        4,
    );
    assert!(
        !c.0.join("in_dir/sub_spill").exists(),
        "rejected mounted-input --spill-dir must not be created"
    );
    fs::write(
        c.0.join("cfg_overlap.json"),
        r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"."},"lib":{"path":"in_dir"}},"entry_root":"app","entry_file":"top.lyk","entry_name":"main"}"#,
    )
    .unwrap();
    c.run(
        &[
            "build",
            "--config=cfg_overlap.json",
            "--spill-dir=in_dir/cfg_spill",
            "-o",
            "out_cfg.gds",
        ],
        4,
    );
    assert!(
        !c.0.join("in_dir/cfg_spill").exists(),
        "rejected config-input --spill-dir must not be created"
    );

    // Build with `--spill-dir` vs `--no-spill` produces byte-identical GDS & sidecar and leaves spill dir clean.
    c.run(
        &[
            "build",
            "top.lyk",
            "-o",
            "spilled.gds",
            "--record",
            "spilled.llrec",
            "--spill-dir=spill_tmp",
        ],
        0,
    );
    c.run(&["build", "top.lyk", "-o", "nospill.gds", "--record", "nospill.llrec", "--no-spill"], 0);
    assert_eq!(
        fs::read(c.0.join("spilled.gds")).unwrap(),
        fs::read(c.0.join("nospill.gds")).unwrap()
    );
    assert_eq!(
        fs::read(c.0.join("spilled.llrec")).unwrap(),
        fs::read(c.0.join("nospill.llrec")).unwrap()
    );
    if c.0.join("spill_tmp").exists() {
        assert_eq!(fs::read_dir(c.0.join("spill_tmp")).unwrap().count(), 0);
    }

    // Deliver accepts `--spill-dir` and `--no-spill` cleanly.
    c.run(&["deliver", "top.lyk", "--out-dir=deliv_spill", "--spill-dir=spill_deliv"], 0);
    c.run(&["deliver", "top.lyk", "--out-dir=deliv_nospill", "--no-spill"], 0);
    assert_eq!(
        fs::read(c.0.join("deliv_spill/layout.gds")).unwrap(),
        fs::read(c.0.join("deliv_nospill/layout.gds")).unwrap()
    );
}
