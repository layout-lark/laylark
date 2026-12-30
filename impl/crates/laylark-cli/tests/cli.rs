//! Black-box checks of I-14, including the real process exit status and stream split.
#![cfg(not(target_arch = "wasm32"))]

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Case(PathBuf);

impl Case {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "laylark-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str], expected: i32) -> (String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_laylark"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap();
        let out = String::from_utf8(output.stdout).unwrap();
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(expected), "{args:?}: {out} {err}");
        if args.contains(&"--json") {
            let lines = out.lines().collect::<Vec<_>>();
            assert!(lines.last().unwrap().starts_with(r#"{"type":"result","#), "{out}");
            assert_eq!(lines.iter().filter(|l| l.starts_with(r#"{"type":"result","#)).count(), 1);
            assert!(lines.iter().all(|l| l.starts_with('{') && l.ends_with('}')));
        }
        (out, err)
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn record(out: &mut Vec<u8>, tag: u16, payload: &[u8]) {
    out.extend(u16::try_from(payload.len() + 4).unwrap().to_be_bytes());
    out.extend(tag.to_be_bytes());
    out.extend(payload);
}

// One top with a rectangle. Vary its layer independently of its timestamp.
fn library(layer: u16) -> Vec<u8> {
    let mut data = Vec::new();
    record(&mut data, 0x0002, &600u16.to_be_bytes());
    record(&mut data, 0x0102, &[0; 24]);
    record(&mut data, 0x0206, b"test");
    record(
        &mut data,
        0x0305,
        &[
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ],
    );
    record(&mut data, 0x0502, &[0; 24]);
    record(&mut data, 0x0606, b"TOP\0");
    record(&mut data, 0x0800, &[]);
    record(&mut data, 0x0d02, &layer.to_be_bytes());
    record(&mut data, 0x0e02, &[0, 0]);
    let points = [0i32, 0, 10, 0, 10, 10, 0, 10, 0, 0];
    let xy: Vec<_> = points.into_iter().flat_map(i32::to_be_bytes).collect();
    record(&mut data, 0x1003, &xy);
    record(&mut data, 0x1100, &[]);
    record(&mut data, 0x0700, &[]);
    record(&mut data, 0x0400, &[]);
    data
}

#[test]
fn no_implicit_io_for_help_or_pending_tools() {
    let c = Case::new();
    assert!(c.run(&["--help"], 0).0.contains("compare"));
    assert_eq!(
        c.run(&["--version"], 0).0.trim(),
        format!("laylark {} (language 0.2)", env!("CARGO_PKG_VERSION"))
    );
    assert!(c.run(&["compare", "--help", "--json"], 0).0.contains("geometry"));
    let (out, err) = c.run(&["--json", "run", "absent.lyk"], 3);
    assert!(out.contains("not_implemented") && err.contains("not implemented"));
    c.run(&["check", "absent.lyk"], 4);
    c.run(&["view", "absent.lyk", "--no-open"], 4);
    assert_eq!(fs::read_dir(&c.0).unwrap().count(), 0);
}

#[test]
fn command_errors_precede_io_and_never_pollute_json() {
    let c = Case::new();
    for args in [
        vec!["--json"],
        vec!["unknown", "--json"],
        vec!["compare", "a", "b", "--mode", "other", "--json"],
        vec!["compare", "--mode", "--json"],
        vec!["compare", "--mode=flat", "--mode=record", "a", "b", "--json"],
        vec!["compare", "--max-memory=-1", "a", "b", "--json"],
        vec!["compare", "a", "b", "--json", "--bad\"option"],
    ] {
        let (out, err) = c.run(&args, 4);
        assert!(out.starts_with(r#"{"type":"diag","#) && !err.contains("file not found"));
        assert_eq!(out.lines().count(), 2);
    }
    let (out, err) = c.run(&["compare", "missing", "other"], 4);
    assert!(out.is_empty() && err.contains("missing"));
}

#[test]
fn directory_spellings_do_not_open_regular_files() {
    let c = Case::new();
    fs::write(c.0.join("a.gds"), library(1)).unwrap();
    let check = |path: &str| {
        for args in [["compare", path, "a.gds", "--json"], ["gds", "dump", path, "--json"]] {
            let (_, err) = c.run(&args, 4);
            assert!(err.contains("expected a file path"), "{err}");
        }
    };
    check("a.gds/");
    check("a.gds/.");
    #[cfg(windows)]
    {
        check("a.gds\\");
        check("C:a.gds");
        check(r"a.gds\.");
        check("c:dir\\a.gds");
    }
}

#[test]
fn input_limit_and_strict_invalid_input_have_distinct_codes() {
    let c = Case::new();
    fs::write(c.0.join("ok"), library(1)).unwrap();
    fs::write(c.0.join("bad"), [0, 4, 0xff, 0]).unwrap();
    let (out, err) = c.run(&["compare", "ok", "bad", "--json"], 1);
    assert!(out.contains(r#""offset":0"#) && out.contains(r#""kind":"error""#), "{out}");
    assert!(err.contains("bad"));
    let (out, _) = c.run(&["compare", "--max-memory", "1", "ok", "ok", "--json"], 2);
    assert!(out.contains("resource_abort"));
}

#[test]
fn all_modes_report_the_actual_difference_and_preserve_inputs() {
    let c = Case::new();
    let a = library(1);
    let b = library(2);
    for (path, bytes) in [("a", &a), ("b", &b), ("-left", &a)] {
        fs::write(c.0.join(path), bytes).unwrap();
    }
    assert_eq!(c.run(&["compare", "--", "-left", "a"], 0).0, "record: equivalent\n");
    for mode in ["record", "geometry", "flat"] {
        let (out, err) = c.run(&["--json", "compare", "a", "a", "--mode", mode], 0);
        assert!(err.is_empty() && out.contains(r#""status":"equivalent""#));
        assert_eq!(out.lines().count(), 1);
        let (out, err) = c.run(&["compare", "--mode", mode, "a", "b", "--json"], 5);
        assert!(err.is_empty() && out.contains(r#""status":"different""#));
        assert!(out.contains(&format!(r#""mode":"{mode}""#)));
        assert!(out.contains(r#""difference":{"#));
        assert!(c.run(&["compare", "a", "b", "--mode", mode], 5).0.contains("different at"));
    }
    assert_eq!(fs::read(c.0.join("a")).unwrap(), a);
    assert_eq!(fs::read(c.0.join("b")).unwrap(), b);
    assert_eq!(fs::read_dir(&c.0).unwrap().count(), 3);
}

#[test]
fn dump_streams_records_and_preserves_absolute_error_offsets() {
    let c = Case::new();
    let mut bytes = library(1);
    bytes.extend([0; 8]);
    fs::write(c.0.join("a"), &bytes).unwrap();
    let (text, err) = c.run(&["gds", "dump", "a"], 0);
    assert!(
        err.is_empty()
            && text.lines().count() == 14
            && text.contains("HEADER")
            && text.contains("0258")
    );
    let (out, _) = c.run(&["gds", "dump", "--max-records=13", "--json", "--", "a"], 0);
    assert_eq!(out.lines().count(), 15);
    assert!(out.contains(r#""event":"padding""#) && out.contains(r#""records":13"#));
    for limit in ["--max-memory=1", "--max-records=12", "--max-records=0"] {
        let (out, _) = c.run(&["gds", "dump", "a", limit, "--json"], 2);
        assert!(out.contains("resource_abort"));
    }
    bytes[8] = 255;
    fs::write(c.0.join("bad"), &bytes).unwrap();
    let (out, err) = c.run(&["--json", "gds", "dump", "bad"], 1);
    assert_eq!(out.lines().count(), 3);
    assert!(out.lines().nth(1).unwrap().contains(r#""offset":6"#) && err.contains("bad"), "{out}");
    for args in [
        vec!["gds", "dump", "--max-records", "-1", "a"],
        vec!["gds", "dump", "a", "a"],
        vec!["gds", "dump", "a", "--max-memory=2", "--max-memory", "4"],
    ] {
        c.run(&args, 4);
    }
}

#[test]
fn diagnostic_queries_cover_the_whole_registry() {
    let c = Case::new();
    let (list, err) = c.run(&["diag", "list", "--json"], 0);
    assert!(err.is_empty());
    let mut lines = list.lines();
    for code in laylark_diag::ErrorCode::all() {
        let row = lines.next().unwrap();
        assert!(row.contains(&format!(r#""code":"{}""#, code.id())));
        assert_eq!(row.contains(r#""status":"retired""#), code.is_retired());
    }
    assert_eq!(lines.count(), 1);
    let (text, _) = c.run(&["diag", "explain", "E8-1"], 0);
    assert!(
        text.contains("coordinate off grid")
            && text.contains("8.2.2")
            && text.contains("Suggestion:")
    );
    let retired = laylark_diag::ErrorCode::all().find(|code| code.is_retired()).unwrap();
    let (out, _) = c.run(&["diag", "explain", retired.id(), "--json"], 0);
    assert!(out.contains("retired"));
    c.run(&["diag", "explain", "not-a-code", "--json"], 4);
    c.run(&["diag", "list", "extra"], 4);
}

#[test]
fn reservations_and_migration_hints() {
    let c = Case::new();
    for (old, new) in [("run", "build"), ("cell", "build --cell")] {
        assert!(c.run(&[old], 3).1.contains(new));
    }
    for name in ["build", "assert"] {
        assert!(c.run(&[name, "--help"], 0).0.contains("--check-level 0|<k>|auto|full"));
    }
    c.run(&["compare", "--rename-map", "missing"], 3);
}

#[test]
fn suite_reports_counts_without_claiming_unsupported_success() {
    let c = Case::new();
    let dir = c.0.join("-suite");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("module.lyk"), "from __future__ import laylark_0_2\nx = 1\n").unwrap();
    let manifest = dir.join("manifest.json");
    let pass = r#"{"suite_version":"test","cases":[{"id":"a","file":"module.lyk","stage":"module","expect":{"result":"success"}}]}"#;
    fs::write(&manifest, pass).unwrap();
    let args = ["conformance", "run", "--role", "interpreter", "--json", "--", "-suite"];
    let (out, err) = c.run(&args, 0);
    assert!(
        err.is_empty()
            && out.contains(r#""verdict":"pass","observation":{"#)
            && out.contains(r#""passed":1"#),
        "{out}"
    );
    fs::write(&manifest, pass.replace("success", "error")).unwrap();
    let (out, _) = c.run(&args, 5);
    assert!(out.contains(r#""verdict":"fail""#) && out.contains(r#""failed":1"#));
    fs::write(&manifest,r#"{"cases":[{"id":"b","file":"m","role":"checker"},{"id":"c","file":"v","role":"viewer"}]}"#).unwrap();
    let (out, _) =
        c.run(&["conformance", "run", "./-suite/manifest.json", "--role=full", "--json"], 0);
    assert!(
        out.contains(r#""verdict":"unsupported","reason":"#)
            && out.contains(r#""unsupported":1,"not_applicable":1"#)
            && out.contains(r#""suite_version":null"#)
    );
    let (text, _) = c.run(&["conformance", "run", "./-suite", "--role=checker"], 0);
    assert!(
        text.contains("unsupported=1")
            && text.contains("not_applicable=1")
            && !text.contains("all passed")
    );
    fs::create_dir(dir.join("z")).unwrap();
    fs::write(dir.join("z/manifest.json"), "bad").unwrap();
    let (partial, _) = c.run(&args, 4);
    assert!(partial.contains(r#""event":"case""#) && !partial.contains("suite_version"));
}

#[test]
fn suite_usage_and_missing_files() {
    let c = Case::new();
    for tail in [
        vec!["absent", "--role=full"],
        vec!["absent", "--role=full", "--role=checker"],
        vec!["absent", "--role=other"],
        vec!["absent"],
        vec!["--role=full"],
        vec!["absent", "--bogus", "--role=full"],
        vec!["a.json/.", "--role=full"],
        vec!["a.json/", "--role=full"],
        vec!["a", "b", "--role=full"],
    ] {
        let mut args = vec!["conformance", "run", "--json"];
        args.extend(tail);
        let (out, _) = c.run(&args, 4);
        assert!(!out.contains("suite_version"));
    }
}

#[test]
fn evaluation_config_is_validated_before_loading() {
    let c = Case::new();
    let valid = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"."}},"entry_root":"app","entry_file":"top.lyk","extensions":{"unknown":{"x":true}}}"#;
    fs::write(c.0.join("config"), valid).unwrap();
    fs::File::create(c.0.join("big")).unwrap().set_len(4 * 1024 * 1024 + 1).unwrap();
    fs::write(c.0.join("bad"), valid.replace("extensions", "unexpected")).unwrap();
    fs::write(c.0.join("relax"), r#"{"rounding":"floor"}"#).unwrap();
    fs::write(c.0.join("top.lyk"), delivery::SOURCE).unwrap();
    c.run(&["build", "--config=config", "--check-level=full", "--json"], 0);
    c.run(&["--config", "config", "check", "other.lyk"], 4);
    c.run(&["build", "--config", "config", "--mode=lenient", "--lenient-config", "relax"], 0);
    assert!(c.run(&["build", "--config", "bad", "--json"], 1).0.contains("E4-10"));
    for args in [
        vec!["check", "--config=missing"],
        vec!["build", "--config=big"],
        vec!["report", "--path=a"],
        vec!["check", "--config=config/."],
        vec!["build", "--config=config", "--config", "config"],
        vec!["build", "--config=config", "--entry=a", "--entry=b"],
        vec!["build", "--config=config", "--check-level=all"],
        vec!["build", "--config=config", "--max-steps=-1"],
        vec!["check", "--config=config", "--lenient-config=relax"],
        vec!["compare", "a", "b", "--config=config"],
        vec!["--config", "absent", "diag", "list"],
        vec!["gds", "dump", "a", "--config=config"],
        vec!["conformance", "run", "suite", "--role=full", "--config=config"],
    ] {
        let mut args = args;
        args.push("--json");
        c.run(&args, 4);
    }
}

#[test]
fn conservative_mode_rejects_relaxations_before_reading_them() {
    let c = Case::new();
    fs::write(c.0.join("bad"), "!").unwrap();
    for file in ["missing", "bad"] {
        let (_, err) =
            c.run(&["build", "a.lyk", "--mode=conservative", "--lenient-config", file], 4);
        assert!(err.contains("--lenient-config requires lenient mode"), "{err}");
    }
}

#[cfg(windows)]
#[test]
fn drive_relative_workspace_precedes_config_io() {
    let c = Case::new();
    fs::write(c.0.join("bad"), "!").unwrap();
    for file in ["missing", "bad"] {
        let (_, err) = c.run(&["build", "--config", file, "--workspace-root=C:root"], 4);
        assert!(err.contains("drive-relative path"), "{err}");
    }
}

#[test]
fn build_cache_flags_default_no_cache_and_verify_cache() {
    let c = Case::new();
    let src = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    M1 = layer(1, 0)
    def render_pin(self, p): pass
@cell(name="leaf_{arg_hash()}", tech=T)
def Leaf(w):
    place(box((0, 0), (w, 1)), layer=T.M1)
@cell(name="TOP", tech=T)
def Top():
    for i in range(6):
        place(Leaf(1), x=i * 2, y=0)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(Top())
"#;
    fs::write(c.0.join("top.lyk"), src).unwrap();
    c.run(&["build", "top.lyk", "-o", "default.gds"], 0);
    c.run(&["build", "top.lyk", "--cache", "-o", "cached.gds"], 0);
    c.run(&["build", "top.lyk", "--no-cache", "-o", "nocache.gds"], 0);
    c.run(&["build", "top.lyk", "--verify-cache", "--out-dir", "verified"], 0);
    let g_default = fs::read(c.0.join("default.gds")).unwrap();
    assert_eq!(g_default, fs::read(c.0.join("cached.gds")).unwrap());
    assert_eq!(g_default, fs::read(c.0.join("nocache.gds")).unwrap());
    assert_eq!(g_default, fs::read(c.0.join("verified/layout.gds")).unwrap());
    let (_, err1) = c.run(&["build", "top.lyk", "--cache", "--no-cache"], 4);
    assert!(err1.contains("--cache conflicts with --no-cache"), "{err1}");
    let (_, err2) = c.run(&["build", "top.lyk", "--no-cache", "--verify-cache"], 4);
    assert!(err2.contains("--no-cache conflicts with --verify-cache"), "{err2}");
}

fn large_external_macro(
    strname: &[u8],
    rect_count: i32,
    include_drop_and_special: bool,
) -> Vec<u8> {
    let mut data = Vec::with_capacity((rect_count as usize) * 64 + 256);
    record(&mut data, 0x0002, &600u16.to_be_bytes());
    record(&mut data, 0x0102, &[0; 24]);
    record(&mut data, 0x0206, b"MACLIB");
    // 1 nm DBU, 1 um user unit (same as library() above).
    record(
        &mut data,
        0x0305,
        &[
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ],
    );
    record(&mut data, 0x0502, &[0; 24]);
    let mut padded = strname.to_vec();
    if padded.len() % 2 != 0 {
        padded.push(0);
    }
    record(&mut data, 0x0606, &padded);
    for i in 0..rect_count {
        let x0 = i * 20;
        let pts = [x0, 0, x0 + 10, 0, x0 + 10, 10, x0, 10, x0, 0];
        let mut xy = [0u8; 40];
        for (slot, val) in xy.chunks_exact_mut(4).zip(pts) {
            slot.copy_from_slice(&val.to_be_bytes());
        }
        record(&mut data, 0x0800, &[]);
        record(&mut data, 0x0d02, &1u16.to_be_bytes());
        record(&mut data, 0x0e02, &0u16.to_be_bytes());
        record(&mut data, 0x1003, &xy);
        record(&mut data, 0x1100, &[]);
    }
    if include_drop_and_special {
        let pts = [0i32, 20, 10, 20, 10, 30, 0, 30, 0, 20];
        let mut xy = [0u8; 40];
        for (slot, val) in xy.chunks_exact_mut(4).zip(pts) {
            slot.copy_from_slice(&val.to_be_bytes());
        }
        // Dropped layer (9, 0) with trailing PROPATTR/PROPVALUE.
        record(&mut data, 0x0800, &[]);
        record(&mut data, 0x0d02, &9u16.to_be_bytes());
        record(&mut data, 0x0e02, &0u16.to_be_bytes());
        record(&mut data, 0x1003, &xy);
        record(&mut data, 0x2b02, &1u16.to_be_bytes());
        record(&mut data, 0x2c06, b"drop_val");
        record(&mut data, 0x1100, &[]);
        // Special layer source (2, 0).
        record(&mut data, 0x0800, &[]);
        record(&mut data, 0x0d02, &2u16.to_be_bytes());
        record(&mut data, 0x0e02, &0u16.to_be_bytes());
        record(&mut data, 0x1003, &xy);
        record(&mut data, 0x1100, &[]);
    }
    record(&mut data, 0x0700, &[]);
    record(&mut data, 0x0400, &[]);
    data
}

#[test]
fn external_gds_spilled_passthrough_reencode_record_verify_and_deliver() {
    let c = Case::new();
    let ws = c.0.join("ws");
    let macros = c.0.join("macros");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&macros).unwrap();

    // Each macro is ~1.6 MiB (> 1 MiB inline_cap at 64 MiB memory_bytes), forcing
    // real spilled input snapshots and exercising verbatim passthrough + streaming re-encode.
    let macro_a = large_external_macro(b"MACRO_A", 25_000, false);
    let macro_b = large_external_macro(b"MACRO_B", 25_000, true);
    assert!(macro_a.len() > (1 << 20));
    assert!(macro_b.len() > (1 << 20));
    fs::write(macros.join("a.gds"), &macro_a).unwrap();
    fs::write(macros.join("b.gds"), &macro_b).unwrap();

    let src = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    M1 = layer(1, 0)
    M2 = layer(12, 3)
    SP = layer(-4, 0)
    def render_pin(self, p): pass

@cell(name="TOP", tech=T)
def Top():
    a1 = gds_file("a.gds", layers={(1, 0): T.M1})
    a2 = gds_file("a.gds", layers={(1, 0): T.M1})
    b = gds_file("b.gds", prefix="P_", layers={(1, 0): T.M2, (2, 0): T.SP, (9, 0): None})
    place(a1, x=0, y=0)
    place(a2, x=1000, y=0)
    place(b, x=0, y=100)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(Top())
"#;
    fs::write(ws.join("top.lyk"), src).unwrap();

    let cfg = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "workspace": { "path": "ws" } },
  "gds_search_paths": ["macros"],
  "entry_root": "workspace",
  "entry_file": "top.lyk",
  "resource_limits": { "memory_bytes": 67108864 }
}"#;
    fs::write(c.0.join("eval-config.json"), cfg).unwrap();

    // 1. Spilled build with --verify-cache and --record (checks passthrough/re-encode ==
    //    cached == materialized sidecar segment byte-for-byte!).
    let spill1 = c.0.join("spill1");
    c.run(
        &[
            "build",
            "--config",
            "eval-config.json",
            "--spill-dir",
            "spill1",
            "--verify-cache",
            "--record",
            "out.llrc",
            "--out-dir",
            "out_build",
        ],
        0,
    );
    assert_eq!(fs::read_dir(&spill1).unwrap().count(), 0, "spill1 must have zero leftover files");

    // 2. --no-spill build must produce byte-for-byte identical GDS.
    c.run(&["build", "--config", "eval-config.json", "--no-spill", "-o", "nospill.gds"], 0);
    let gds_spilled = fs::read(c.0.join("out_build/layout.gds")).unwrap();
    let gds_nospill = fs::read(c.0.join("nospill.gds")).unwrap();
    assert_eq!(gds_spilled, gds_nospill);

    // 3. Deliver with spilled macros: manifests must record exact precomputed SHA-256 & sizes
    //    and report must include layer_details + skipped special layer.
    let spill2 = c.0.join("spill2");
    c.run(
        &[
            "deliver",
            "--config",
            "eval-config.json",
            "--spill-dir",
            "spill2",
            "--out-dir",
            "out_deliver",
        ],
        0,
    );
    assert_eq!(fs::read_dir(&spill2).unwrap().count(), 0, "spill2 must have zero leftover files");
    assert_eq!(fs::read(c.0.join("out_deliver/layout.gds")).unwrap(), gds_spilled);
    let priv_manifest =
        fs::read_to_string(c.0.join("out_deliver/delivery-manifest.private.json")).unwrap();
    assert!(priv_manifest.contains("a.gds") && priv_manifest.contains("b.gds"));
    assert!(priv_manifest.contains(&macro_a.len().to_string()));
    assert!(priv_manifest.contains(&macro_b.len().to_string()));
    let eval_report = fs::read_to_string(c.0.join("out_deliver/eval-report.json")).unwrap();
    assert!(eval_report.contains("explicit_none"));
    assert!(eval_report.contains("MACRO_A") && eval_report.contains("MACRO_B"));
    let check_ev = fs::read_to_string(c.0.join("out_deliver/check-evidence.json")).unwrap();
    assert!(check_ev.contains("special_layer_shapes"));
}

fn sref_bomb_macro(sref_count: i32) -> Vec<u8> {
    let mut data = Vec::with_capacity((sref_count as usize) * 32 + 256);
    record(&mut data, 0x0002, &600u16.to_be_bytes());
    record(&mut data, 0x0102, &[0; 24]);
    record(&mut data, 0x0206, b"BOMBLB");
    record(
        &mut data,
        0x0305,
        &[
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ],
    );
    record(&mut data, 0x0502, &[0; 24]);
    record(&mut data, 0x0606, b"LEAF");
    let pts = [0i32, 0, 10, 0, 10, 10, 0, 10, 0, 0];
    let mut xy = [0u8; 40];
    for (slot, val) in xy.chunks_exact_mut(4).zip(pts) {
        slot.copy_from_slice(&val.to_be_bytes());
    }
    record(&mut data, 0x0800, &[]);
    record(&mut data, 0x0d02, &1u16.to_be_bytes());
    record(&mut data, 0x0e02, &0u16.to_be_bytes());
    record(&mut data, 0x1003, &xy);
    record(&mut data, 0x1100, &[]);
    record(&mut data, 0x0700, &[]);

    record(&mut data, 0x0502, &[0; 24]);
    record(&mut data, 0x0606, b"TOP\0");
    for i in 0..sref_count {
        record(&mut data, 0x0a00, &[]);
        record(&mut data, 0x1206, b"LEAF");
        let mut pt = [0u8; 8];
        pt[0..4].copy_from_slice(&(i * 20).to_be_bytes());
        record(&mut data, 0x1003, &pt);
        record(&mut data, 0x1100, &[]);
    }
    record(&mut data, 0x0700, &[]);
    record(&mut data, 0x0400, &[]);
    data
}

#[test]
fn external_gds_no_spill_preread_limit_sref_bomb_and_root_cache_key() {
    let c = Case::new();
    let ws = c.0.join("ws");
    let macros = c.0.join("macros");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&macros).unwrap();

    // 1. --no-spill with small memory_bytes must fail pre-read with limit:memory (exit 2).
    let big = large_external_macro(b"BIGMAC", 36_000, false);
    assert!(big.len() > (2 << 20));
    fs::write(macros.join("big.gds"), &big).unwrap();
    let src_big = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    M1 = layer(1, 0)
    def render_pin(self, p): pass
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(gds_file("big.gds", layers={(1, 0): T.M1}))
"#;
    fs::write(ws.join("big.lyk"), src_big).unwrap();
    let cfg_nospill = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "workspace": { "path": "ws" } },
  "gds_search_paths": ["macros"],
  "entry_root": "workspace",
  "entry_file": "big.lyk",
  "resource_limits": { "memory_bytes": 1048576 }
}"#;
    fs::write(c.0.join("cfg_nospill.json"), cfg_nospill).unwrap();
    let (out, err) = c.run(&["build", "--config", "cfg_nospill.json", "--no-spill", "--json"], 2);
    assert!(
        out.contains("limit:memory") || err.contains("limit:memory"),
        "expected limit:memory, stdout={out}, stderr={err}"
    );

    // 2. Spilled SREF bomb (>1 MiB, 45_000 SREFs -> ~5.5 MiB index > 2 MiB budget) must
    //    abort incrementally during indexing with limit:memory and leave 0 spill files.
    let bomb = sref_bomb_macro(45_000);
    assert!(bomb.len() > (1 << 20));
    fs::write(macros.join("bomb.gds"), &bomb).unwrap();
    let src_bomb = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    M1 = layer(1, 0)
    def render_pin(self, p): pass
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(gds_file("bomb.gds", layers={(1, 0): T.M1}))
"#;
    fs::write(ws.join("bomb.lyk"), src_bomb).unwrap();
    let cfg_bomb = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "workspace": { "path": "ws" } },
  "gds_search_paths": ["macros"],
  "entry_root": "workspace",
  "entry_file": "bomb.lyk",
  "resource_limits": { "memory_bytes": 2097152 }
}"#;
    fs::write(c.0.join("cfg_bomb.json"), cfg_bomb).unwrap();
    let spill_bomb = c.0.join("spill_bomb");
    let (out, err) =
        c.run(&["build", "--config", "cfg_bomb.json", "--spill-dir", "spill_bomb", "--json"], 2);
    assert!(
        out.contains("limit:memory") || err.contains("limit:memory"),
        "expected limit:memory on SREF bomb, stdout={out}, stderr={err}"
    );
    assert_eq!(
        fs::read_dir(&spill_bomb).unwrap().count(),
        0,
        "spill_bomb must have zero leftover files after resource abort"
    );

    // 3. root=None followed by root="" under default --cache must NOT falsely cache-hit;
    //    the second mount must diagnose E12-3 (absent root structure "").
    let tiny = large_external_macro(b"TINY", 1, false);
    fs::write(macros.join("tiny.gds"), &tiny).unwrap();
    let src_root = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    M1 = layer(1, 0)
    def render_pin(self, p): pass
@entry(tech=T, dbu=nm, grid=nm)
def main():
    a = gds_file("tiny.gds", layers={(1, 0): T.M1})
    b = gds_file("tiny.gds", root="", layers={(1, 0): T.M1})
    place(a)
    place(b)
"#;
    fs::write(ws.join("root_key.lyk"), src_root).unwrap();
    let cfg_root = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "workspace": { "path": "ws" } },
  "gds_search_paths": ["macros"],
  "entry_root": "workspace",
  "entry_file": "root_key.lyk"
}"#;
    fs::write(c.0.join("cfg_root.json"), cfg_root).unwrap();
    let (out, err) = c.run(&["build", "--config", "cfg_root.json", "--json"], 1);
    assert!(
        out.contains("E12-3") || err.contains("E12-3"),
        "expected E12-3 for root=\"\", stdout={out}, stderr={err}"
    );
}

#[test]
fn wave_c_record_and_verify_cache_with_spill_dir_clean() {
    let c = Case::new();
    let ws = c.0.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    M1 = layer(1, 0)

@cell(name="Leaf_{k}", tech=T)
def Leaf(k):
    for j in range(16):
        place(box((j * 2, 0), (j * 2 + 1, 2)), layer=T.M1)
    place(pin("A", layer=T.M1, shape=box((0, 0), (1, 1)), label_pos=(0, 0)))

@cell(name="Top", tech=T)
def Top():
    for i in range(60):
        place(Leaf(i), x=i * 40, y=0)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(Top())
"#;
    fs::write(ws.join("top.lyk"), src).unwrap();
    let cfg = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "workspace": { "path": "ws" } },
  "entry_root": "workspace",
  "entry_file": "top.lyk",
  "resource_limits": { "memory_bytes": 4194304 }
}"#;
    fs::write(c.0.join("eval-config.json"), cfg).unwrap();

    // 1. Bare --record with --spill-dir (no --out-dir, skips unused E.2/E.3/E.4 JSON).
    let spill_rec = c.0.join("spill_rec");
    fs::create_dir_all(&spill_rec).unwrap();
    let rec_path = c.0.join("design.llrc");
    let gds_path = c.0.join("design.gds");
    c.run(
        &[
            "build",
            "--config",
            "eval-config.json",
            "-o",
            gds_path.to_str().unwrap(),
            "--record",
            rec_path.to_str().unwrap(),
            "--spill-dir",
            spill_rec.to_str().unwrap(),
        ],
        0,
    );
    let rec_bytes = fs::read(&rec_path).unwrap();
    assert!(rec_bytes.starts_with(b"LLRC"), "expected LLRC sidecar magic");
    let gds_bytes = fs::read(&gds_path).unwrap();
    assert!(gds_bytes.ends_with(&[0x00, 0x04, 0x04, 0x00]), "expected GDS ENDLIB");
    assert_eq!(
        fs::read_dir(&spill_rec).unwrap().count(),
        0,
        "spill_rec must have zero leftover files after --record"
    );

    // 2. --verify-cache with --out-dir and --spill-dir.
    let spill_vc = c.0.join("spill_vc");
    fs::create_dir_all(&spill_vc).unwrap();
    let out_vc = c.0.join("out_vc");
    c.run(
        &[
            "build",
            "--config",
            "eval-config.json",
            "--verify-cache",
            "--out-dir",
            out_vc.to_str().unwrap(),
            "--spill-dir",
            spill_vc.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(fs::read(out_vc.join("layout.gds")).unwrap(), gds_bytes);
    assert!(out_vc.join("structure-manifest.json").exists());
    assert!(out_vc.join("check-evidence.json").exists());
    assert!(out_vc.join("eval-report.json").exists());
    assert_eq!(
        fs::read_dir(&spill_vc).unwrap().count(),
        0,
        "spill_vc must have zero leftover files after --verify-cache"
    );
}

#[path = "cli/files.rs"]
mod files;

#[path = "cli/adapters.rs"]
mod adapters;

#[path = "cli/delivery.rs"]
mod delivery;

#[path = "cli/bindings.rs"]
mod bindings;

#[path = "cli/assembly.rs"]
mod assembly;

#[path = "cli/cell.rs"]
mod cell;

#[path = "cli/render.rs"]
mod render;
