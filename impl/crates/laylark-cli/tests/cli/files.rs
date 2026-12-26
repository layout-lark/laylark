use super::{Case, Command, fs, library};
use laylark_evidence::Md5State;
use std::{io::Write, process::Stdio};

const DIRTY: &str = "from __future__ import laylark_0_2\nx=1\n";
const CLEAN: &str = "from __future__ import laylark_0_2\nx = 1\n";

#[test]
fn format_only_replaces_changed_files_after_all_sources_pass() {
    let c = Case::new();
    let path = c.0.join("a.lyk");
    fs::write(&path, DIRTY).unwrap();
    fs::write(c.0.join("bad.lyk"), "from __future__ import laylark_0_2\nx = (\n").unwrap();
    c.run(&["fmt", "a.lyk"], 5);
    c.run(&["fmt", "--check", "a.lyk", "--json"], 5);
    let (out, _) = c.run(&["fmt", "--write", "a.lyk", "bad.lyk", "--json"], 1);
    assert!(out.contains("\"diagnostic\""), "{out}");
    assert_eq!(fs::read_to_string(&path).unwrap(), DIRTY);
    assert_eq!(fs::read_dir(&c.0).unwrap().count(), 2);
    let (out, _) = c.run(&["fmt", "--write", "a.lyk", "--json"], 0);
    assert!(out.contains("\"artifact\""));
    assert_eq!(fs::read_to_string(&path).unwrap(), CLEAN);
    c.run(&["fmt", "--check", "a.lyk"], 0);
    assert!(c.run(&["fmt", "--in-place", "a.lyk"], 0).0.is_empty());
    for flag in ["--config=a", "--width=-1", "--stdin", "--unknown"] {
        c.run(&["fmt", "a.lyk", flag], 4);
    }
    c.run(&["fmt", "a.lyk/."], 4);
    fs::File::create(&path).unwrap().set_len(16 * 1024 * 1024 + 1).unwrap();
    let (out, _) = c.run(&["fmt", "--write", "a.lyk", "--json"], 2);
    assert!(out.contains("\"kind\":\"resource_abort\""));
    assert_eq!(fs::metadata(&path).unwrap().len(), 16 * 1024 * 1024 + 1);
}

#[test]
fn format_stdin() {
    for json in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_laylark"));
        cmd.args(["fmt", "--stdin", "--width", "80"]);
        if json {
            cmd.arg("--json");
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(DIRTY.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let out = String::from_utf8(output.stdout).unwrap();
        if json {
            assert!(
                out.contains(r#""source":"from __future__ import laylark_0_2\nx = 1\n""#),
                "{out}"
            );
        } else {
            assert_eq!(out, CLEAN);
        }
    }
}

#[test]
fn import_levels_publish_matching_digests_and_respect_force() {
    let c = Case::new();
    let source = library(1);
    fs::write(c.0.join("in.gds"), &source).unwrap();
    for level in ["L0", "L1", "L2"] {
        let args = ["import", "gds", "in.gds", "--level", level, "--out", level, "--json"];
        let (out, _) = c.run(&args, 0);
        assert!(out.contains("CONFIDENTIAL") && out.contains("raw_layers="));
        let dir = c.0.join(level);
        assert!(dir.join("main.lyk").is_file() && dir.join("import-manifest.json").is_file());
        if level == "L0" {
            assert_eq!(fs::read(dir.join("source.gds")).unwrap(), source);
        }
        let mut count = 0;
        for file in fs::read_dir(&dir).unwrap() {
            let path = file.unwrap().path();
            let mut digest = Md5State::new().unwrap();
            digest.update(&fs::read(&path).unwrap()).unwrap();
            let mut hex = String::new();
            digest.finish().unwrap().write_hex(&mut hex).unwrap();
            assert!(out.lines().any(|row| row.contains("\"artifact\"")
                && row.contains(&hex)
                && row.contains(path.file_name().unwrap().to_str().unwrap())));
            count += 1;
        }
        assert_eq!(out.matches("\"artifact\"").count(), count);
        fs::write(dir.join("main.lyk"), "keep").unwrap();
        c.run(&args, 4);
        assert_eq!(fs::read(dir.join("main.lyk")).unwrap(), b"keep");
        let mut force = args.to_vec();
        force.push("--force");
        c.run(&force, 0);
        assert_ne!(fs::read(dir.join("main.lyk")).unwrap(), b"keep");
    }
}

#[test]
fn import_preflights_before_writes() {
    let c = Case::new();
    fs::write(c.0.join("in.gds"), library(1)).unwrap();
    c.run(&["import", "virtuoso"], 3);
    c.run(&["import", "layer-names"], 4);
    c.run(&["import", "gds", "missing", "--out=out", "--verify"], 4);
    c.run(&["import", "gds", "missing", "--verify"], 4);
    c.run(&["import", "gds", "missing", "--out=out", "--reference-threshold=1", "--verify"], 4);
    for flag in [
        "--config=a",
        "--level=L3",
        "--level=1",
        "--threshold=1",
        "--out=other",
        "--unknown",
        "--reference-threshold=-1",
    ] {
        c.run(&["import", "gds", "in.gds", "--out=out", flag, "--verify"], 4);
    }
    c.run(&["import", "gds", "in.gds", "--out=out", "--max-memory=1"], 2);
    c.run(&["import", "gds", "in.gds", "--out=out", "--no-raw-layers"], 1);
    c.run(&["import", "gds", "in.gds", "--out=out/.GiT/bin", "--force"], 4);
    assert!(!c.0.join("out").exists());
    let dir = c.0.join("out");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("import-manifest.json"), "keep").unwrap();
    c.run(&["import", "gds", "in.gds", "--out=out"], 4);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    fs::write(c.0.join("source.gds"), library(1)).unwrap();
    c.run(&["import", "gds", "source.gds", "--out=.", "--level=L0", "--force"], 4);
    assert!(!c.0.join("main.lyk").exists());
}

#[cfg(windows)]
#[test]
fn reject_network_paths_before_verification_or_first_input() {
    let c = Case::new();
    for path in [r"\\example.invalid\share\out", r"\\?\UNC\example.invalid\share\out"] {
        let (_, err) = c.run(&["import", "gds", "missing", "--out", path, "--verify"], 4);
        assert!(err.contains("local disk"), "{err}");
        // The missing first file also prevents reaching the share on regression.
        for mode in ["--check", "--write"] {
            let (_, err) = c.run(&["fmt", mode, "missing", path], 4);
            assert!(err.contains("local disk"), "{err}");
        }
    }
}

#[test]
#[cfg(any(windows, unix))]
fn import_refuses_redirected_output_even_with_force() {
    let c = Case::new();
    fs::write(c.0.join("in.gds"), library(1)).unwrap();
    fs::create_dir(c.0.join("outside")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("outside", c.0.join("redirect")).unwrap();
    #[cfg(windows)]
    {
        let setup=Command::new("powershell.exe").current_dir(&c.0)
            .args(["-NoProfile","-NonInteractive","-Command","New-Item -ItemType Junction -Path redirect -Target (Resolve-Path outside).Path -ErrorAction Stop"]).output().unwrap();
        assert!(setup.status.success(), "{}", String::from_utf8_lossy(&setup.stderr));
    }
    c.run(&["import", "gds", "in.gds", "--out=redirect/nested", "--force"], 4);
    c.run(&["import", "gds", "in.gds", "--out=redirect/nested", "--verify", "--force"], 4);
    c.run(
        &[
            "import",
            "layer-names",
            "--mount=r=redirect",
            "--interface=@r/api.lyk:A",
            "--impl=@r/impl.lyk:B",
        ],
        4,
    );
    assert_eq!(fs::read_dir(c.0.join("outside")).unwrap().count(), 0);
    #[cfg(windows)]
    fs::remove_dir(c.0.join("redirect")).unwrap();
}
