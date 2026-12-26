use super::{
    Case,
    delivery::{SOURCE, configured_view},
    fs,
};

fn project() -> Case {
    let c = Case::new();
    fs::create_dir(c.0.join("src")).unwrap();
    fs::write(c.0.join("src/main.lyk"), SOURCE).unwrap();
    c
}

fn config(c: &Case, more: &str) {
    fs::write(c.0.join("src/eval.json"),format!(r#"{{"schema":"laylark.eval_config","schema_version":"0.2","roots":{{"app":{{"path":"."}}}},"entry_root":"app","entry_file":"main.lyk",{more}}}"#)).unwrap();
}

const CFG: &str = "--config=src/eval.json";

#[test]
fn preflight_retains_wire_order_depth_and_duplicate_pointers() {
    let c = project();
    for (extra, code, pointer) in [
        (r#""entry_file":"bad.lyk""#, "E4-10", "/entry_file"),
        (
            r#""netlist_map":{"unused":{"path":"a","path":"b"}}"#,
            "E4-10",
            "/netlist_map/unused/path",
        ),
        (r#""extensions":{"tool":{"z":1e2,"a":-0}}"#, "E4-10", "/extensions/tool/z"),
        (r#""netlist_map":null"#, "E14-1", "/netlist_map"),
        (
            r#""netlist_map":{"unused":{"path":"a","roots":["missing"]}}"#,
            "E14-1",
            "/netlist_map/unused/roots/0",
        ),
        (r#""gds_search_paths":["missing"]"#, "E4-10", "/gds_search_paths/0"),
    ] {
        config(&c, extra);
        let (json, err) =
            c.run(&["build", CFG, "--max-steps=50000", "--json", "--out-dir=out", "--force"], 1);
        let report = fs::read_to_string(c.0.join("out/eval-report.json")).unwrap();
        for result in [json, err, report, c.run(&["serve", CFG], 1).1] {
            assert!(result.contains(code) && result.contains(pointer), "{result}");
        }
        assert!(!c.0.join("out/layout.gds").exists());
    }
    for n in [93, 94] {
        config(
            &c,
            &format!(r#""extensions":{{"tool":{{"nested":{}0{}}}}}"#, "[".repeat(n), "]".repeat(n)),
        );
        if n == 93 {
            c.run(&["build", CFG, "--max-steps=100000", "--record=sidecar"], 0);
            configured_view(&c, &[CFG]);
        } else {
            for command in ["build", "serve"] {
                assert!(c.run(&[command, CFG], 1).1.contains("E4-10"));
            }
        }
    }
}

#[test]
fn mounts_and_overrides_work_in_load_generation_record_and_view() {
    let c = project();
    let source = SOURCE.replace("A=layer(1,0)", "load(\"@lib/layers.lyk\", \"A\")");
    fs::write(c.0.join("src/main.lyk"), source).unwrap();
    fs::create_dir(c.0.join("lib")).unwrap();
    fs::write(c.0.join("lib/layers.lyk"), "from __future__ import laylark_0_2\nA=layer(1,0)\n")
        .unwrap();
    let file = "src/main.lyk";
    assert!(c.run(&["check", file], 1).1.contains("E4-9"));
    c.run(&["check", file, "--mount", "lib=lib"], 0);
    c.run(&["build", file, "--mount=lib=lib", "--cache", "--record=record", "--out-dir=out"], 0);
    c.run(&["build", file, "--mount=lib=lib", "--out=lib/overlap"], 4);
    configured_view(&c, &[file, "--mount=lib=lib"]);
    config(
        &c,
        r#""load_overrides":[{"caller_root":"app","from_path":"@lib/layers.lyk","from_symbol":"A","to_root":"app","to_path":"other.lyk","to_symbol":"B"}]"#,
    );
    fs::write(c.0.join("src/other.lyk"), "from __future__ import laylark_0_2\nB=layer(1,0)\n")
        .unwrap();
    c.run(&["check", CFG], 0);
    c.run(&["build", CFG, "--record=override", "--out=other.gds"], 0);
    assert_eq!(
        fs::read(c.0.join("other.gds")).unwrap(),
        fs::read(c.0.join("out/layout.gds")).unwrap()
    );
    configured_view(&c, &[CFG]);
    for opts in [
        vec!["--mount=-bad=lib"],
        vec!["--mount=x="],
        vec!["--mount=x=a", "--mount=x=b"],
        vec!["--map-netlist=a=x", "--map-netlist=a=y"],
        vec!["--map-netlist=a"],
    ] {
        c.run(&[&["check", file][..], &opts].concat(), 4);
    }
}

#[test]
fn netlist_mapping_replaces_whole_row_and_resolves_from_cwd() {
    let c = project();
    fs::write(
        c.0.join("src/main.lyk"),
        include_str!("../../../../../conformance/checker/h04-devmap.lyk"),
    )
    .unwrap();
    fs::create_dir(c.0.join("bench")).unwrap();
    fs::write(
        c.0.join("bench/actual.sp"),
        include_bytes!("../../../../../conformance/checker/pair.spi"),
    )
    .unwrap();
    config(&c, r#""netlist_map":{"sch":{"path":"missing.sp","roots":["missing"]}}"#);
    let map = "--map-netlist=sch=bench/actual.sp";
    c.run(&["check", CFG], 0);
    assert!(c.run(&["check", "--deep", CFG], 1).1.contains("E14-1"));
    c.run(&["build", CFG, map, "--check", "--out-dir=out", "--record=record"], 0);
    configured_view(&c, &[CFG, map]);
    c.run(&["build", "src/main.lyk", map, "--out=bench/o"], 4);
    let evidence = fs::read_to_string(c.0.join("out/check-evidence.json")).unwrap();
    assert!(evidence.contains("actual.sp") && !evidence.contains("bench/"));
}

#[test]
fn deferred_abort_and_invalid_evidence_produce_distinct_reports() {
    let c = Case::new();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../conformance/v02/offline")
        .canonicalize()
        .unwrap();
    for (file, code) in [
        ("unresolved.json", "E14-6"),
        ("dialect.json", "E14-7"),
        ("count.json", "spice:bad-multiplier"),
    ] {
        let config = dir.join(file);
        let (rows, build_err) = c.run(
            &[
                "build",
                "--config",
                config.to_str().unwrap(),
                "--check",
                "--out-dir=out",
                "--json",
                "--force",
            ],
            1,
        );
        assert!(
            rows.lines()
                .any(|s| s.starts_with(r#"{"type":"diag","diagnostic":{"#) && s.contains(code))
        );
        let (json, assert_err) = c.run(
            &[
                "assert",
                "out/layout.gds",
                "out/check-evidence.json",
                "--check-level=full",
                "--out=detached",
                "--force",
                "--json",
            ],
            1,
        );
        assert!(json.contains(code) && !json.contains("invalid_evidence"));
        assert!(
            json.lines()
                .any(|s| s.starts_with(r#"{"type":"diag","diagnostic":{"#) && s.contains(code))
        );
        let (_, human_err) = c
            .run(&["assert", "out/layout.gds", "out/check-evidence.json", "--check-level=full"], 1);
        let (_, human_build_err) =
            c.run(&["build", "--config", config.to_str().unwrap(), "--check"], 1);
        let stem = file.strip_suffix(".json").unwrap();
        for err in [build_err, assert_err, human_err, human_build_err] {
            for detail in [
                code,
                "pair/m1",
                "check_parameter:",
                "triggering assert_param_match",
                &format!("{stem}.sp:3:"),
                &format!("{stem}.lyk:8:"),
            ] {
                assert!(err.contains(detail), "{detail} absent from {err}");
            }
        }
        assert_eq!(
            fs::read(c.0.join("out/check-report.json")).unwrap(),
            fs::read(c.0.join("detached")).unwrap()
        );
    }
    for corrupt in ["out/layout.gds", "out/check-evidence.json"] {
        fs::write(c.0.join(corrupt), b"{}").unwrap();
        let (out, _) = c.run(
            &[
                "assert",
                "out/layout.gds",
                "out/check-evidence.json",
                "--out=invalid",
                "--force",
                "--json",
            ],
            4,
        );
        let report = fs::read_to_string(c.0.join("invalid")).unwrap();
        assert!(out.contains("invalid_evidence") && out.contains(report.trim_end()));
        let (cached, _) = c.run(
            &[
                "assert",
                "out/layout.gds",
                "out/check-evidence.json",
                "--cache-dir=cache",
                "--top=root:0",
                "--out=invalid_cached",
                "--force",
                "--json",
            ],
            4,
        );
        let report = fs::read_to_string(c.0.join("invalid_cached")).unwrap();
        assert!(cached.contains("invalid_evidence") && cached.contains(report.trim_end()));
        assert!(!c.0.join("cache").exists());
    }
}

#[test]
fn retired_options_are_rejected_before_io() {
    let c = Case::new();
    for cmd in ["build", "check", "view", "serve"] {
        for flag in [
            "--package-path=lib",
            "--path=lib",
            "--lock=ignored",
            "--map-pkg=a@1=b@1",
            "--pkg-pin=a",
        ] {
            c.run(&[cmd, "missing.lyk", flag], 4);
        }
    }
    c.run(&["pkg", "lock"], 4);
}

#[test]
fn native_paths_do_not_escape_in_events_diagnostics_or_artifacts() {
    let c = project();
    let file = c.0.join("src/main.lyk");
    let out = c.0.join("out");
    let (json, err) = c.run(
        &["build", file.to_str().unwrap(), "--out-dir", out.to_str().unwrap(), "--json", "--check"],
        0,
    );
    let mut results = vec![json, err];
    for name in ["eval-report", "check-report", "structure-manifest", "check-evidence"] {
        results.push(fs::read_to_string(out.join(format!("{name}.json"))).unwrap());
    }
    for args in [
        vec!["fmt", file.to_str().unwrap(), "--json"],
        vec!["build", file.to_str().unwrap(), "--out-dir", out.to_str().unwrap(), "--json"],
    ] {
        let (stdout, stderr) = c.run(&args, if args[0] == "fmt" { 5 } else { 4 });
        results.extend([stdout, stderr]);
    }
    for result in results {
        assert!(!result.contains(c.0.file_name().unwrap().to_str().unwrap()), "{result}");
    }
}

#[test]
fn frozen_suite_smoke() {
    let c = Case::new();
    let suite =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../conformance/v02/offline");
    let (json, _) =
        c.run(&["conformance", "run", suite.to_str().unwrap(), "--role=full", "--json"], 0);
    assert!(
        json.contains("2026.12-r1")
            && json.contains("laylark_0_2/")
            && json.contains(r#""failed":0"#)
            && json.contains(r#""verdict":"pass""#)
    );
}

#[test]
fn config_failures_keep_w15_codes_and_redact_absolute_keys() {
    let c = project();
    config(&c, r#""resource_limits":{"steps":1}"#);
    for cmd in ["build", "view", "serve"] {
        assert!(c.run(&[cmd, CFG], 2).1.contains("limit:steps"));
    }
    let file = c.0.join("src/eval.json");
    let raw = fs::read_to_string(&file)
        .unwrap()
        .replace(r#""path":".""#, r#""path":".","gds_names":[{"pattern":"*","template":"{"}]"#);
    fs::write(&file, raw).unwrap();
    for cmd in ["build", "check", "view", "serve"] {
        let (_, err) = c.run(&[cmd, CFG], 1);
        assert!(err.contains("E11-5") && err.contains("/roots/app/gds_names/0/template"), "{err}");
    }
    let name = c.0.to_string_lossy().replace('\\', "/");
    config(&c, &format!(r#""extensions":{{"tool":{{"{name}":1,"{name}":2}}}}"#));
    let (json, err) = c.run(&["build", CFG, "--json", "--out-dir=out"], 1);
    let report = fs::read_to_string(c.0.join("out/eval-report.json")).unwrap();
    for row in [json, err, report, c.run(&["serve", CFG], 1).1] {
        assert!(
            row.contains("[redacted]") && !row.contains(c.0.file_name().unwrap().to_str().unwrap()),
            "{row}"
        );
    }
}

#[test]
fn invalid_map_never_preempts_loading_or_disables_cli_limits() {
    let c = project();
    config(
        &c,
        r#""extensions":{"test":{"nested":"},\"","netlist_map":true}},"netlist_\u006dap":{"bad":[{"x":null},1]}"#,
    );
    c.run(&["check", CFG], 0);
    assert!(c.run(&["build", CFG, "--max-steps=1"], 2).1.contains("limit:steps"));
    assert!(c.run(&["build", CFG, "--max-steps=50000"], 1).1.contains("E14-1"));
    fs::write(c.0.join("src/main.lyk"), "from __future__ import wrong\n").unwrap();
    assert!(c.run(&["build", CFG, "--max-steps=50000"], 1).1.contains("E1-1"));
}

#[test]
fn early_failure_cannot_publish_over_a_declared_netlist() {
    let c = project();
    fs::write(
        c.0.join("src/main.lyk"),
        include_str!("../../../../../conformance/checker/h04-devmap.lyk"),
    )
    .unwrap();
    fs::create_dir(c.0.join("bench")).unwrap();
    let target = c.0.join("bench/eval-report.json");
    let original = include_bytes!("../../../../../conformance/checker/pair.spi");
    fs::write(&target, original).unwrap();
    config(
        &c,
        r#""netlist_map":{"sch":{"path":"eval-report.json","roots":["../bench"],"format":"spice"}}"#,
    );
    for input in [&["src/main.lyk", "--map-netlist=sch=bench/eval-report.json"][..], &[CFG]] {
        let command = [&["build"][..], input, &["--force", "--max-steps=1", "--json"]].concat();
        // A disjoint report is still published with the original diagnostic.
        assert!(c.run(&[&command[..], &["--out-dir=safe"]].concat(), 2).0.contains("limit:steps"));
        let (out, err) = c.run(&[&command[..], &["--out-dir=bench"]].concat(), 4);
        assert!(err.contains("overlap") && !out.contains(r#""type":"artifact""#));
        assert_eq!(fs::read(&target).unwrap(), original);
        assert_eq!(fs::read_dir(c.0.join("bench")).unwrap().count(), 1);
    }
    // Even a withheld step-6 table can contain valid, escaped directory declarations.
    config(
        &c,
        r#""netlist_\u006dap":{"bad":null,"sch:1":{"path":"eval-report.json","roots":["../b\u0065nch"]}}"#,
    );
    c.run(&["build", CFG, "--max-steps=1", "--out-dir=bench", "--force"], 4);
    assert_eq!(fs::read(target).unwrap(), original);
}

#[test]
fn early_failure_protects_unvisited_roots_and_single_cell_inputs() {
    let c = project();
    fs::create_dir(c.0.join("bench")).unwrap();
    let target = c.0.join("bench/eval-report.json");
    fs::write(&target, b"keep").unwrap();
    let config = c.0.join("assembly.json");
    // The first root fails before W15 can grant the second one.
    fs::write(&config,r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"a":{"path":"missing"},"z":{"path":"bench"}},"entry_root":"z","entry_file":"main.lyk"}"#).unwrap();
    let args = ["build", "--config=assembly.json", "--out-dir=bench", "--force"];
    c.run(&args, 4);
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    // A rejected declaration has no typed assembly but still names an input.
    fs::write(&config,r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"bench"}},"single_cell":{"root":"app","file":"main.lyk","cell":"chip","tech":{"root":"app","file":"main.lyk","class":"T"},"netlists":{"sch":{"path":"eval-report.json"}}}}"#).unwrap();
    c.run(&args, 4);
    assert_eq!(fs::read(target).unwrap(), b"keep");
}

#[test]
fn invalid_evidence_status_survives_exhausted_report_budget() {
    let c = Case::new();
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../conformance/checker/h04-devmap.lyk");
    c.run(&["build", src.to_str().unwrap(), "--out-dir=out"], 0);
    let gds = "out/layout.gds";
    let evidence = "out/check-evidence.json";
    let mut bytes = fs::read(c.0.join(gds)).unwrap();
    bytes[10] ^= 1;
    fs::write(c.0.join("wrong.gds"), bytes).unwrap();
    fs::write(c.0.join("malformed"), b"{}").unwrap();
    // Change every reference to the same logical digest. The E.3 joins
    // remain valid, so only replaying the embedded files reveals the mismatch.
    let raw = fs::read_to_string(c.0.join(evidence)).unwrap();
    let doc = laylark_evidence::CheckEvidence::decode(raw.as_bytes(), Default::default()).unwrap();
    let digest = doc.fields()["netlist_snapshots"].as_array().unwrap()[0]
        .get("h_nl_md5")
        .unwrap()
        .as_str()
        .unwrap();
    fs::write(c.0.join("corrupt"), raw.replace(digest, &"0".repeat(32))).unwrap();
    for (g, e, reason) in [
        ("wrong.gds", evidence, "GDS MD5"),
        (gds, "malformed", "schema"),
        (gds, "corrupt", "netlist snapshot replay"),
    ] {
        let (rows, err) =
            c.run(&["assert", g, e, "--max-memory=16384", "--json", "--out=report"], 4);
        assert!(err.contains(reason), "{err}");
        assert_eq!(
            rows.lines().last(),
            Some(r#"{"type":"result","status":"invalid_evidence","exit_code":4}"#)
        );
        assert!(!c.0.join("report").exists());
    }
    let (usage, _) = c.run(&["assert", "missing", evidence, "--json"], 4);
    assert!(usage.lines().last().unwrap().contains(r#""status":"error""#));
}

#[test]
fn blocked_netlist_directory_does_not_mask_the_w15_failure() {
    let c = project();
    fs::write(c.0.join("src/blocked"), "file").unwrap();
    config(&c, r#""netlist_map":{"sch":{"path":"n.spi","roots":["blocked/subdir"]}}"#);
    for (limit, exit, code) in
        [("--max-steps=1", 2, "limit:steps"), ("--max-steps=50000", 1, "E14-1")]
    {
        let (rows, stderr) =
            c.run(&["build", CFG, limit, "--json", "--out-dir=out", "--force"], exit);
        assert!(rows.contains(code) && stderr.contains(code));
        assert!(fs::read_to_string(c.0.join("out/eval-report.json")).unwrap().contains(code));
    }
}

#[cfg(windows)]
#[test]
fn input_junction_reserves_its_target_even_before_netlist_preflight() {
    let c = project();
    fs::write(
        c.0.join("src/main.lyk"),
        include_bytes!("../../../../../conformance/checker/h04-devmap.lyk"),
    )
    .unwrap();
    fs::create_dir(c.0.join("bench")).unwrap();
    let target = c.0.join("bench/eval-report.json");
    let original = include_bytes!("../../../../../conformance/checker/pair.spi");
    fs::write(&target, original).unwrap();
    let setup=std::process::Command::new("powershell.exe").current_dir(&c.0)
        .args(["-NoProfile","-Command","New-Item -ItemType Junction -Path alias -Target (Resolve-Path bench).Path -ErrorAction Stop"])
        .output().unwrap();
    assert!(setup.status.success(), "{setup:?}");

    config(&c, r#""netlist_map":{"sch":{"path":"eval-report.json","roots":["../alias"]}}"#);
    for selection in [
        &["src/main.lyk", "--map-netlist=sch=alias/eval-report.json"][..],
        &[CFG],
        // A missing suffix must still resolve the junction in the existing prefix.
        &["src/main.lyk", "--map-netlist=sch=alias/missing/n.spi"],
    ] {
        let args = [&["build"][..], selection, &["--force", "--max-steps=1", "--json"]].concat();
        let (rows, err) = c.run(&[&args[..], &["--out-dir=bench"]].concat(), 4);
        assert!(err.contains("overlap") && !rows.contains(r#""type":"artifact""#));
        assert_eq!(fs::read(&target).unwrap(), original);
        c.run(&[&args[..], &["--out-dir=safe"]].concat(), 2);
    }
    fs::write(c.0.join("assembly"),r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"alias"}},"entry_root":"app","entry_file":"main.lyk"}"#).unwrap();
    c.run(&["build", "--config=assembly", "--out-dir=bench", "--force"], 4);
    c.run(&["build", "src/main.lyk", "--out-dir=alias", "--force"], 4);
    assert_eq!(fs::read(target).unwrap(), original);
    fs::remove_dir(c.0.join("alias")).unwrap();
}

#[test]
fn malformed_assembly_never_replaces_a_mapped_input() {
    let c = project();
    fs::create_dir(c.0.join("bench")).unwrap();
    let target = c.0.join("bench/eval-report.json");
    let original = include_bytes!("../../../../../conformance/checker/pair.spi");
    fs::write(&target, original).unwrap();
    let ordinary = r#""roots":{"app":{"path":"src"}},"entry_root":"app","entry_file":"main.lyk""#;
    let mapped = r#""netlist_map":{"sch":{"path":"eval-report.json","roots":["b\u0065nch"]}}"#;
    let rooted = r#""roots":{"app":{"path":"bench"}},"entry_root":"app","entry_file":"main.lyk""#;
    let cell = r#""roots":{"app":{"path":"bench"}},"single_cell":{"root":"app","file":"chip.lyk","cell":"chip","tech":{"root":"app","file":"t.lyk","class":"T"},"dbu":{"num":"1","den":"1000","text":"0.001"},"grid":{"num":"1","den":"1000","text":"0.001"},"netlists":{"sch":{"path":"eval-report.json"}}}"#;
    let trailing =
        [format!("{ordinary},{mapped}}}!"), format!("{rooted}}}!"), format!("{cell}}}!")];
    for (index, tail) in trailing
        .iter()
        .chain(
            [
                format!("{ordinary},!,{mapped}}}"),
                format!("{ordinary},{mapped},\"unfinished\":["),
                format!("{ordinary}}}!{{{mapped}}}"),
            ]
            .iter(),
        )
        .enumerate()
    {
        let raw = format!(r#"{{"schema":"laylark.eval_config","schema_version":"0.2",{tail}"#);
        fs::write(c.0.join("assembly"), raw).unwrap();
        let args = ["build", "--config=assembly", "--force", "--json"];
        let (rows, _) = c.run(&[&args[..], &["--out-dir=bench"]].concat(), 4);
        assert!(!rows.contains(r#""type":"artifact""#));
        assert_eq!(fs::read(&target).unwrap(), original);
        if index < trailing.len() {
            // Recovery protects the declared tree even for a new destination.
            let (_, err) = c.run(&[&args[..], &["--out-dir=bench/new"]].concat(), 4);
            assert!(err.contains("overlap"));
            assert!(!c.0.join("bench/new").exists());
        }
        let dir = format!("safe{index}");
        fs::create_dir(c.0.join(&dir)).unwrap();
        let layout = c.0.join(&dir).join("layout.gds");
        fs::write(&layout, b"prior layout").unwrap();
        let (out, err) = c.run(&[&args[..], &["--out-dir", &dir]].concat(), 1);
        assert!(out.contains("E4-10") && err.contains("E4-10"));
        assert_eq!(fs::read(layout).unwrap(), b"prior layout");
        assert!(
            fs::read_to_string(c.0.join(dir).join("eval-report.json")).unwrap().contains("E4-10")
        );
    }
}

#[cfg(windows)]
#[test]
fn unavailable_input_drive_preserves_w15_diagnostics_for_disjoint_outputs() {
    // Use a free letter without touching mapped drives.
    let names = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", "[Environment]::GetLogicalDrives()"])
        .output()
        .unwrap();
    assert!(names.status.success());
    let used = String::from_utf8(names.stdout).unwrap().to_ascii_uppercase();
    let Some(letter) = ('D'..='Z').rev().find(|l| !used.contains(&format!("{l}:"))) else { return };
    let c = project();
    let missing = format!("{letter}:/missing");
    let key = "--config=assembly";
    let output = ["build", key, "--out-dir=out", "--force", "--json"];
    let check = |args: &[&str], exit, code: &str, pointer: &str| {
        let (rows, err) = c.run(args, exit);
        let report = fs::read_to_string(c.0.join("out/eval-report.json")).unwrap();
        for text in [rows, err, report] {
            assert!(text.contains(code) && text.contains(pointer), "{text}");
            assert!(!text.contains("missing output root") && !text.contains(&missing));
        }
    };
    fs::write(c.0.join("assembly"),format!(r#"{{"schema":"laylark.eval_config","schema_version":"0.2","roots":{{"app":{{"path":"{missing}"}}}},"entry_root":"app","entry_file":"main.lyk"}}"#)).unwrap();
    check(&output, 1, "E4-10", "/roots/app/path");
    config(&c, &format!(r#""netlist_map":{{"sch":{{"path":"n.sp","roots":["{missing}"]}}}}"#));
    let args = ["build", CFG, "--out-dir=out", "--force", "--json"];
    check(&args, 1, "E14-1", "/netlist_map/sch/roots/0");
    check(&[&args[..], &["--max-steps=1"]].concat(), 2, "limit:steps", "");
    c.run(&["build", "src/main.lyk", "--out-dir", &missing, "--json"], 4);
}
