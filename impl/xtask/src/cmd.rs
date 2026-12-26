//! Running cargo and the other tools on the pinned Rust toolchain.
//!
//! The workspace is built with one exact Rust release, [`RUST`]. It is not pinned with a
//! `rust-toolchain.toml`: rustup completes a bare version with its default host, which on a
//! Windows machine set to MSVC but working with the GNU toolchain names a toolchain that cannot
//! link. xtask instead runs every tool as `RUSTUP_TOOLCHAIN=<RUST>-<host>`, the host taken from
//! the toolchain that started it (impl/README.md "Toolchain").

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The Rust release every check runs on.
pub(crate) const RUST: &str = "1.97.1";

/// The targets the checks build for besides the host.
pub(crate) const TARGETS: &[&str] = &["wasm32-unknown-unknown", "wasm32-wasip1"];

/// Where xtask runs things.
pub(crate) struct Ctx {
    /// impl/, the workspace root.
    pub(crate) root: PathBuf,
    /// The value of RUSTUP_TOOLCHAIN for every child, or None without rustup.
    pub(crate) toolchain: Option<String>,
}

impl Ctx {
    /// Finds the workspace and the pinned toolchain; says how to install what is missing.
    pub(crate) fn detect() -> Result<Ctx, String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .ok_or("xtask is not inside the workspace")?
            .to_path_buf();
        let host = output(Command::new("rustc").arg("-vV"))
            .ok()
            .and_then(|out| out.lines().find_map(|l| l.strip_prefix("host: ").map(str::to_string)))
            .ok_or("cannot run `rustc -vV`; is Rust installed?")?;
        let have_rustup = output(Command::new("rustup").arg("--version")).is_ok();
        let name = format!("{RUST}-{host}");
        let toolchain = have_rustup.then(|| name.clone());
        let ctx = Ctx { root, toolchain };
        let install = install_command(&name);
        let version = output(ctx.command("rustc").arg("-V")).map_err(|_| {
            format!("the toolchain {name} is not installed; install it with\n  {install}")
        })?;
        if !version.starts_with(&format!("rustc {RUST} ")) {
            let found = version.trim();
            return Err(if have_rustup {
                format!(
                    "the toolchain {name} runs {found}, not Rust {RUST}; \
                     reinstall it with\n  rustup toolchain uninstall {name}\n  {install}"
                )
            } else {
                format!(
                    "the workspace is checked on Rust {RUST}, but rustup is not installed and \
                     the rustc on PATH is {found}; install rustup (https://rustup.rs), then\n  \
                     {install}"
                )
            });
        }
        for (tool, component) in [("fmt", "rustfmt"), ("clippy", "clippy")] {
            if output(&mut ctx.cargo([tool, "--version"])).is_err() {
                return Err(format!(
                    "{component} is missing from the toolchain {name}; add it with\n  \
                     rustup component add {component} --toolchain {name}"
                ));
            }
        }
        Ok(ctx)
    }

    /// A command run in the workspace root on the pinned toolchain.
    pub(crate) fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut c = Command::new(program);
        c.current_dir(&self.root);
        if let Some(t) = &self.toolchain {
            // Never let rustup download a missing toolchain on its own.
            c.env("RUSTUP_TOOLCHAIN", t).env("RUSTUP_AUTO_INSTALL", "0");
        }
        c
    }

    /// `cargo <args>` in the workspace root on the pinned toolchain.
    pub(crate) fn cargo<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut c = self.command("cargo");
        c.args(args);
        c
    }

    /// The targets installed for the pinned toolchain, when rustup can say.
    pub(crate) fn missing_targets(&self) -> Vec<&'static str> {
        let Some(t) = &self.toolchain else { return Vec::new() };
        let Ok(list) = output(Command::new("rustup").args([
            "target",
            "list",
            "--installed",
            "--toolchain",
            t,
        ])) else {
            return Vec::new();
        };
        TARGETS.iter().copied().filter(|want| !list.lines().any(|l| l.trim() == *want)).collect()
    }
}

/// The rustup command that installs `toolchain` with everything the checks need.
fn install_command(toolchain: &str) -> String {
    format!(
        "rustup toolchain install {toolchain} --profile minimal --component rustfmt,clippy \
         --target {}",
        TARGETS.join(",")
    )
}

/// Runs a command with its output going to the terminal; Err says what failed.
pub(crate) fn run(c: &mut Command) -> Result<(), String> {
    println!("$ {}", show(c));
    match c.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("`{}` failed ({s})", show(c))),
        Err(e) => Err(format!("cannot run `{}`: {e}", show(c))),
    }
}

/// Runs a command and returns its standard output; Err when it cannot run or fails.
pub(crate) fn output(c: &mut Command) -> Result<String, String> {
    let out = c
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("cannot run `{}`: {e}", show(c)))?;
    if !out.status.success() {
        return Err(format!(
            "`{}` failed ({}):\n{}",
            show(c),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| format!("`{}` wrote no UTF-8", show(c)))
}

/// The command line, for the log.
pub(crate) fn show(c: &Command) -> String {
    let mut s = c.get_program().to_string_lossy().into_owned();
    for a in c.get_args() {
        s.push(' ');
        s.push_str(&a.to_string_lossy());
    }
    s
}
