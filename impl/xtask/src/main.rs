//! The local CI of the Laylark workspace (impl/README.md "CI").
//!
//! `cargo xtask ci` runs every check in order and sums up; `cargo xtask ci --only lint,test`,
//! `cargo xtask ci --skip doc` or `cargo xtask test` run some. A failed check does not stop the
//! others unless `--fail-fast` is given; the exit code is 0 only when every check run passed.

mod cmd;
mod crates;
mod deps;
mod equality;
mod rules;

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use cmd::{Ctx, output, run};
use crates::CRATES;

/// The environment variable laylark-testkit records into.
const EQ_ENV: &str = "LAYLARK_EQ_DIR";

/// The checks, in the order `ci` runs them: name and what it checks.
const STEPS: &[(&str, &str)] = &[
    ("fmt", "formatting (cargo fmt --check)"),
    (
        "rules",
        "crate rules clippy cannot see: inherited lints, forbid(unsafe_code), no lifted bans in base and language crates",
    ),
    ("deps", "layer rules and the bans of the pure crates, on cargo tree"),
    ("licenses", "cargo deny: the license allow list, banned crates (HTTP, TLS), crates.io only"),
    ("lint", "cargo clippy -D warnings, with the float, hash container and I/O bans"),
    ("test", "native tests; recording bytes for the comparison"),
    ("wasm", "the pure crates build for wasm32-unknown-unknown"),
    ("test32", "the pure crates' tests on wasm32-wasip1 (32-bit) under Node; recording bytes"),
    ("equality", "the bytes recorded natively and on wasm32 are the same"),
    ("doc", "rustdoc without warnings"),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args) {
        Ok(None) => {
            help();
            ExitCode::SUCCESS
        }
        Ok(Some((steps, fail_fast))) => ci(&steps, fail_fast),
        Err(e) => {
            eprintln!("xtask: {e}\n");
            help();
            ExitCode::from(2)
        }
    }
}

/// The steps to run and whether to stop at the first failure; None asks for help.
fn parse(args: &[String]) -> Result<Option<(Vec<&'static str>, bool)>, String> {
    let known = |name: &str| STEPS.iter().find(|(n, _)| *n == name).map(|(n, _)| *n);
    let list = |v: Option<&String>| -> Result<Vec<&'static str>, String> {
        let v = v.ok_or("a list of checks is missing")?;
        v.split(',').map(|s| known(s.trim()).ok_or(format!("no check named {s:?}"))).collect()
    };
    let mut it = args.iter();
    let mut steps: Vec<&'static str> = match it.next().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => return Ok(None),
        Some("ci") => STEPS.iter().map(|(n, _)| *n).collect(),
        Some(one) => vec![known(one).ok_or(format!("unknown command {one:?}"))?],
    };
    let mut fail_fast = false;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--only" => steps = list(it.next())?,
            "--skip" => {
                let skip = list(it.next())?;
                steps.retain(|s| !skip.contains(s));
            }
            "--fail-fast" => fail_fast = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    // Keep the order of STEPS whatever order the list was given in.
    steps.sort_by_key(|s| STEPS.iter().position(|(n, _)| n == s));
    steps.dedup();
    Ok(Some((steps, fail_fast)))
}

fn help() {
    println!("usage: cargo xtask ci [--only CHECKS] [--skip CHECKS] [--fail-fast]");
    println!("       cargo xtask CHECK");
    println!("CHECKS is a comma-separated list of:");
    for (name, what) in STEPS {
        println!("  {name:<9} {what}");
    }
}

fn ci(steps: &[&'static str], fail_fast: bool) -> ExitCode {
    let ctx = match Ctx::detect() {
        Ok(ctx) => ctx,
        Err(e) => {
            eprintln!("xtask: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "workspace {}\ntoolchain {}",
        ctx.root.display(),
        ctx.toolchain.as_deref().unwrap_or(cmd::RUST)
    );
    let mut results = Vec::new();
    for &name in steps {
        let what = STEPS.iter().find(|(n, _)| *n == name).map_or("", |(_, w)| *w);
        println!("\n==> {name}: {what}");
        let start = Instant::now();
        let result = step(&ctx, name);
        let took = start.elapsed();
        match &result {
            Ok(note) if !note.is_empty() => println!("{note}"),
            Ok(_) => {}
            Err(e) => eprintln!("FAILED {name}:\n{e}"),
        }
        let failed = result.is_err();
        results.push((name, result, took));
        if failed && fail_fast {
            break;
        }
    }
    println!("\nsummary");
    for (name, result, took) in &results {
        let (status, note) = match result {
            Ok(note) => ("ok", note.lines().next().unwrap_or("")),
            Err(_) => ("FAILED", ""),
        };
        println!("  {name:<9} {status:<6} {:>8}  {note}", seconds(*took));
    }
    if results.iter().all(|(_, r, _)| r.is_ok()) { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// "12.3 s", without floats.
fn seconds(d: Duration) -> String {
    let ms = d.as_millis();
    format!("{}.{} s", ms / 1000, ms % 1000 / 100)
}

/// One check. Ok holds a note for the log (first line goes in the summary).
fn step(ctx: &Ctx, name: &str) -> Result<String, String> {
    let root = &ctx.root;
    let eq_native = root.join("target/equality/native");
    let eq_wasm = root.join("target/equality/wasm32-wasip1");
    let pure: Vec<&str> =
        CRATES.iter().filter(|c| c.is_pure()).flat_map(|c| ["-p", c.name]).collect();
    match name {
        "fmt" => run(&mut ctx.cargo(["fmt", "--all", "--check"])).map(|()| String::new()),
        "rules" => {
            let r = rules::check(root);
            if !r.problems.is_empty() {
                return Err(r.problems.join("\n"));
            }
            let lifted =
                if r.floats_lifted.is_empty() { "none".into() } else { r.floats_lifted.join(", ") };
            Ok(format!("float ban lifted in: {lifted}"))
        }
        "deps" => {
            let tree = output(&mut ctx.cargo([
                "tree",
                "--workspace",
                "--locked",
                "-e",
                "normal,build",
                "--target",
                "all",
                "--prefix",
                "depth",
                "-f",
                "{p}",
            ]))?;
            let graph = deps::parse_tree(&tree);
            let mut problems = deps::check(&graph);
            for c in CRATES {
                if !graph.contains_key(c.name) {
                    problems.push(format!("{} is missing from the output of cargo tree", c.name));
                }
            }
            if !problems.is_empty() {
                return Err(problems.join("\n"));
            }
            Ok(format!("{} packages in the graph", graph.len()))
        }
        "licenses" => {
            output(&mut ctx.cargo(["deny", "--version"])).map_err(|_| {
                "cargo-deny is missing: cargo install --locked cargo-deny".to_string()
            })?;
            run(&mut ctx.cargo(["deny", "--locked", "check", "licenses", "bans", "sources"]))
                .map(|()| String::new())
        }
        "lint" => run(&mut ctx.cargo([
            "clippy",
            "--workspace",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ]))
        .map(|()| String::new()),
        "test" => {
            equality::reset(&eq_native)?;
            run(ctx
                .cargo(["test", "--workspace", "--locked", "--no-fail-fast"])
                .env(EQ_ENV, &eq_native))
            .map(|()| String::new())
        }
        "wasm" => {
            need_targets(ctx)?;
            let mut c = ctx.cargo(["build", "--locked", "--target", "wasm32-unknown-unknown"]);
            run(c.args(&pure)).map(|()| String::new())
        }
        "test32" => {
            need_targets(ctx)?;
            output(ctx.command("node").arg("--version"))
                .map_err(|_| "Node is missing; the 32-bit tests run under node:wasi".to_string())?;
            equality::reset(&eq_wasm)?;
            let script = forward(&root.join("xtask/wasi-run.mjs"));
            let runner = format!(
                "target.wasm32-wasip1.runner=['node','--disable-warning=ExperimentalWarning','{script}']"
            );
            let mut c =
                ctx.cargo(["test", "--locked", "--no-fail-fast", "--target", "wasm32-wasip1"]);
            c.arg("--tests");
            c.args(["--config", &runner]).args(&pure).args(["-p", "laylark-testkit"]);
            // The repository root is /repo inside the runner.
            let impl_dir =
                root.file_name().map_or("impl".into(), |n| n.to_string_lossy().into_owned());
            c.env(EQ_ENV, format!("/repo/{impl_dir}/target/equality/wasm32-wasip1"));
            // Node's WASI cannot list directories on Windows: hand the tests a list of files.
            let listed = write_repo_files(root)?;
            c.env("LAYLARK_REPO_FILES", format!("/repo/{impl_dir}/target/wasi/repo-files.txt"));
            println!("{listed} repository files listed for laylark-testkit::files_under");
            // A failed test ends its whole binary on wasm (panic = abort), before libtest would
            // show the captured panic message: let it print at once.
            c.args(["--", "--nocapture"]);
            run(&mut c).map(|()| String::new())
        }
        "equality" => {
            let out = equality::compare(&eq_native, &eq_wasm)?;
            if !out.problems.is_empty() {
                return Err(out.problems.join("\n"));
            }
            Ok(format!("{} recorded cases are the same", out.compared))
        }
        "doc" => run(ctx
            .cargo(["doc", "--workspace", "--no-deps", "--locked"])
            .env("RUSTDOCFLAGS", "-D warnings"))
        .map(|()| String::new()),
        other => Err(format!("no check named {other}")),
    }
}

/// Writes `target/wasi/repo-files.txt`: every file of the repository, as a `/`-separated path
/// relative to its root, sorted, skipping the directories laylark-testkit skips (`target`,
/// `.git`, `node_modules`). Returns how many.
fn write_repo_files(root: &Path) -> Result<usize, String> {
    let repo = root.parent().ok_or("the workspace has no parent directory")?;
    let mut files = Vec::new();
    let mut stack = vec![(repo.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if !["target", ".git", "node_modules"].contains(&name.as_str()) {
                    stack.push((e.path(), path));
                }
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    let out = root.join("target/wasi");
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let mut text = files.join("\n");
    text.push('\n');
    std::fs::write(out.join("repo-files.txt"), text)
        .map_err(|e| format!("cannot write the file list: {e}"))?;
    Ok(files.len())
}

/// Fails with the command that adds the wasm targets when one is missing.
fn need_targets(ctx: &Ctx) -> Result<(), String> {
    let missing = ctx.missing_targets();
    if missing.is_empty() {
        return Ok(());
    }
    let tc = ctx.toolchain.as_deref().unwrap_or(cmd::RUST);
    Err(format!(
        "missing targets; add them with\n  rustup target add {} --toolchain {tc}",
        missing.join(" ")
    ))
}

/// A path with forward slashes, for a TOML string in `--config`.
fn forward(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}
