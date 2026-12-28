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
