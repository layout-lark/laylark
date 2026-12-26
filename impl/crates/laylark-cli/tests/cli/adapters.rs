use super::{Case, Command, fs, library};
use laylark_evidence::Md5State;
use std::{io::Write, process::Stdio};

#[test]
fn raw_lsp_keeps_stdout_framed() {
    let c = Case::new();
    c.run(&["--json", "--config=x", "lsp"], 4);
    for arg in ["--config=absent", "--path", "unknown"] {
        assert_eq!(c.run(&["lsp", arg], 4).0, "");
    }
    let dir = c.0.to_str().unwrap();
    for flags in [
        vec!["--config", "file"],
        vec!["--package-path", dir],
        vec!["--workspace", "."],
        vec!["--workspace=."],
        vec!["--allow-root", dir],
        vec!["--workspace", dir, "--allow-root", "."],
    ] {
        let (out, err) = c.run(&[&["lsp"][..], &flags].concat(), 4);
        assert!(out.is_empty() && err.is_empty());
    }
    assert_eq!(c.run(&["lsp"], 1), ("".into(), "".into()));
    for graceful in [true, false] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_laylark"))
            .args(["--json", "lsp", "--workspace", dir, "--allow-root", dir, "--allow-root", dir])
            .current_dir(&c.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut messages = vec![
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
            r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        ];
        if graceful {
            messages.push(r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#);
        }
        messages.push(r#"{"jsonrpc":"2.0","method":"exit"}"#);
        for body in messages {
            write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(if graceful { 0 } else { 1 }));
        let mut text = std::str::from_utf8(&out.stdout).unwrap();
        for id in 1..=if graceful { 2 } else { 1 } {
            let (head, rest) = text.split_once("\r\n\r\n").unwrap();
            let n = head.strip_prefix("Content-Length: ").unwrap().parse().unwrap();
            let (json, tail) = rest.split_at(n);
            assert!(
                json.contains(&format!(r#""id":{id}"#)) && json.contains("\"result\""),
                "{json}"
            );
            text = tail;
        }
        assert!(text.is_empty());
    }
}

#[test]
fn verified_import_publishes_the_real_verdict_and_digest() {
    let c = Case::new();
    let mut src = library(1);
    for (dir, code, status) in
        [("same", 0, "equivalent"), ("different", 5, "different"), ("invalid", 1, "import_failed")]
    {
        if code == 5 {
            // A valid LIBDIRSIZE header cannot round-trip through @entry.
            src.splice(34..34, [0, 6, 0x39, 2, 0, 2]);
        }
        if code == 1 {
            src.pop();
        }
        fs::write(c.0.join("in.gds"), &src).unwrap();
        let (out, _) =
            c.run(&["import", "gds", "in.gds", "--out", dir, "--verify", "--json"], code);
        let bytes = fs::read(c.0.join(dir).join("import-report.json")).unwrap();
        let mut state = Md5State::new().unwrap();
        state.update(&bytes).unwrap();
        let mut hex = String::new();
        state.finish().unwrap().write_hex(&mut hex).unwrap();
        let report = std::str::from_utf8(&bytes).unwrap();
        assert!(report.contains(r#""comparator_b":{"name":"KLayout","status":"not_run""#));
        let result = out.lines().last().unwrap();
        assert!(result.contains(&hex) && result.contains(status), "{out}");
        assert!(out.lines().any(|s| s.contains("import-report.json") && s.contains(&hex)));
    }
}

#[test]
fn report_collision_stops_the_entire_package() {
    let c = Case::new();
    fs::write(c.0.join("a"), library(1)).unwrap();
    let dir = c.0.join("out");
    fs::create_dir(&dir).unwrap();
    let report = dir.join("import-report.json");
    fs::write(&report, "keep").unwrap();
    let args = ["import", "gds", "a", "--out=out", "--verify"];
    c.run(&args, 4);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(fs::read(&report).unwrap(), b"keep");
    let mut force = args.to_vec();
    force.push("--force");
    assert!(c.run(&force, 0).0.contains("equivalent"));
    fs::create_dir(c.0.join("alias")).unwrap();
    fs::write(c.0.join("alias/IMPORT-REPORT.JSON"), "keep").unwrap();
    c.run(&["import", "gds", "a", "--out=alias", "--verify", "--force"], 4);
    assert_eq!(fs::read_dir(c.0.join("alias")).unwrap().count(), 1);
}

const ARGS: [&str; 6] = [
    "import",
    "layer-names",
    "--interface",
    "@pdk/a/api.lyk:Demo",
    "--impl=@pdk/b/impl.lyk:Private",
    "--mount=pdk=packages",
];

fn packages(c: &Case) {
    let root = c.0.join("packages");
    fs::create_dir_all(root.join("a")).unwrap();
    fs::create_dir_all(root.join("b")).unwrap();
    fs::write(
        root.join("a/api.lyk"),
        r#"from __future__ import laylark_0_2
@abstract
class Demo(BaseTech):
    wire = ABSTRACT
    first = ABSTRACT
    alias = ABSTRACT
"#,
    )
    .unwrap();
    fs::write(
        root.join("b/impl.lyk"),
        r#"from __future__ import laylark_0_2
load("../a/api.lyk","Demo")
class Private(Demo):
    dbu = 0.001
    grid = 0.001
    wire = layer(903,9)
    first = layer(901,2)
    alias = first
"#,
    )
    .unwrap();
}

#[test]
fn private_draft_keeps_aliases_and_enforces_both_caps() {
    let c = Case::new();
    packages(&c);
    c.run(&[&ARGS[..], &["--max-probe-runs=1"]].concat(), 0);
    let (draft, notice) = c.run(&ARGS, 0);
    assert!(notice.contains("CONFIDENTIAL") && notice.contains("901"));
    assert!(
        draft.contains("laylark-layer-names/2") && draft.contains(r#""aliases":["alias","first"]"#)
    );
    for cap in ["--max-candidates=1", "--max-probe-runs=0"] {
        c.run(&[&ARGS[..], &[cap, "--json"]].concat(), 2);
    }
    let mut file = ARGS.to_vec();
    file.extend(["--out", "mapping.json", "--json"]);
    let out = c.run(&file, 0).0;
    assert!(out.contains("\"unresolved\":1") && out.contains("\"artifact\""));
    assert_eq!(fs::read_to_string(c.0.join("mapping.json")).unwrap(), draft);
    c.run(&file, 4);
    file.push("--force");
    c.run(&file, 0);
}

#[test]
fn bad_selectors_precede_host_access() {
    let c = Case::new();
    for id in ["bad", "@1", "a@", "a@b@c", "bad/name@2", "a@ 2"] {
        let mut args = ARGS;
        args[3] = id;
        assert!(c.run(&args, 4).1.contains("FILE.lyk:CLASS"));
    }
    #[cfg(windows)]
    for path in [
        r"--mount=pdk=\\example.invalid\share\path",
        r"--mount=pdk=\\?\UNC\example.invalid\share\path",
    ] {
        let mut args = ARGS;
        args[5] = path;
        assert!(c.run(&args, 4).1.contains("local disk"));
    }
}

#[test]
fn explicit_snapshot_roots_are_read_only() {
    let c = Case::new();
    packages(&c);
    let original = fs::read(c.0.join("packages/a/api.lyk")).unwrap();
    c.run(&[&ARGS[..], &["--out=packages/a/api.lyk", "--force"]].concat(), 4);
    assert_eq!(fs::read(c.0.join("packages/a/api.lyk")).unwrap(), original);
    let (json, _) = c.run(&[&ARGS[..], &["--json"]].concat(), 0);
    assert!(json.contains("laylark-layer-names/2"));
    fs::write(c.0.join("in.gds"), library(1)).unwrap();
    c.run(
        &[
            "import",
            "gds",
            "in.gds",
            "--verify",
            "--mount",
            "another=packages",
            "--out",
            "verified",
        ],
        0,
    );
    fs::create_dir(c.0.join("packages/.GiT")).unwrap();
    c.run(&ARGS, 4);
}

#[test]
fn repeated_roots_share_limits_and_all_protect_their_inputs() {
    let c = Case::new();
    packages(&c);
    fs::write(c.0.join("in.gds"), library(1)).unwrap();
    let expected = c.run(&ARGS, 0).0;
    assert_eq!(c.run(&[&ARGS[..], &["--mount", "another=packages"]].concat(), 0).0, expected);
    fs::create_dir(c.0.join("empty")).unwrap();
    for command in [
        vec![
            "import",
            "layer-names",
            "--interface=@pdk/a/api.lyk:Demo",
            "--impl=@pdk/b/impl.lyk:Private",
        ],
        vec!["import", "gds", "in.gds", "--verify"],
    ] {
        for out in [
            "packages",
            "packages/a/new-draft.json",
            "packages/new/deeper/file",
            "empty/new",
            c.0.to_str().unwrap(),
        ] {
            for force in [false, true] {
                let mut args = command.clone();
                args.extend(["--mount=extra=empty", "--mount=pdk=packages", "--out", out]);
                if force {
                    args.push("--force");
                }
                assert!(c.run(&args, 4).1.contains("overlaps"), "{args:?}");
            }
        }
        #[cfg(windows)]
        {
            let mut args = command.clone();
            args.extend(["--mount=pdk=packages", "--out=PACKAGES/child/new"]);
            assert!(c.run(&args, 4).1.contains("overlaps"));
        }
    }
    assert!(!c.0.join("packages/new").exists());
    assert!(!c.0.join("packages/a/new-draft.json").exists());
    assert!(!c.0.join("empty/new").exists());
    assert_eq!(c.run(&ARGS, 0).0, expected);
}

#[test]
fn unexpected_draft_path_is_never_echoed() {
    let c = Case::new();
    let draft = c.0.join("draft.json");
    let path = draft.to_str().unwrap();
    let prefix = c.0.file_name().unwrap().to_str().unwrap();
    for args in [
        [&ARGS[..], &[path, "--json"]].concat(),
        [&ARGS[..], &[path, "--force", "--json"]].concat(),
        vec!["import", "gds", "input.gds", path, "--json"],
        vec!["diag", "explain", path, "--json"],
        vec!["report", "diff", "a", "b", path, "--json"],
    ] {
        let (out, err) = c.run(&args, 4);
        assert!(!out.contains(prefix) && !err.contains(prefix), "{out} {err}");
        assert!(!out.contains("draft.json") && !err.contains("draft.json"));
    }
    assert!(!draft.exists());
}
