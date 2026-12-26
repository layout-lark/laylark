//! Rules on the crates' files that clippy cannot see (impl/README.md "Conventions"):
//!
//! - the crate table of `crates.rs` and the `members` of impl/Cargo.toml agree;
//! - every crate inherits the workspace lints and license;
//! - base and language crates (`Kind::Strict`) write `#![forbid(unsafe_code)]`, have no
//!   clippy.toml of their own and never allow a float, type, method or macro ban away (a
//!   `build.rs` may allow the method and macro bans: it runs on the build machine);
//! - a pure crate that has its own clippy.toml keeps the method and macro bans.
//!
//! It also lists where the float ban is lifted, for the review of every PR.

use std::fs;
use std::path::{Path, PathBuf};

use crate::crates::{CRATES, Kind, Krate, members};

/// Lints a base or language crate may not allow or expect away.
const GUARDED_LINTS: &[&str] = &[
    "unsafe_code",
    "clippy::float_arithmetic",
    "clippy::float_cmp",
    "clippy::float_cmp_const",
    "clippy::lossy_float_literal",
    "clippy::cast_precision_loss",
    "clippy::disallowed_types",
    "clippy::disallowed_methods",
    "clippy::disallowed_macros",
];

/// The outcome: problems found, and the crates that lift the float ban.
pub(crate) struct Report {
    pub(crate) problems: Vec<String>,
    pub(crate) floats_lifted: Vec<String>,
}

pub(crate) fn check(root: &Path) -> Report {
    let mut r = Report { problems: Vec::new(), floats_lifted: Vec::new() };
    match fs::read_to_string(root.join("Cargo.toml")) {
        Ok(toml) => {
            let listed = members(&toml);
            for m in &listed {
                if !CRATES.iter().any(|c| c.dir == m) {
                    r.problems.push(format!("member {m} is missing from xtask/src/crates.rs"));
                }
            }
            for c in CRATES {
                if !listed.iter().any(|m| m == c.dir) {
                    r.problems.push(format!("{} is not a member in Cargo.toml", c.dir));
                }
            }
        }
        Err(e) => r.problems.push(format!("cannot read Cargo.toml: {e}")),
    }
    for c in CRATES {
        check_crate(root, c, &mut r);
    }
    r
}

fn check_crate(root: &Path, c: &Krate, r: &mut Report) {
    let dir = root.join(c.dir);
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let flat: String = manifest.split_whitespace().collect::<Vec<_>>().join(" ");
    if !flat.contains("[lints] workspace = true") {
        r.problems.push(format!(
            "{}: Cargo.toml must inherit the lints ([lints] workspace = true)",
            c.name
        ));
    }
    if !flat.contains("license.workspace = true") {
        r.problems.push(format!("{}: Cargo.toml must inherit the license", c.name));
    }

    if c.kind == Kind::Dev {
        return;
    }
    let clippy = fs::read_to_string(dir.join("clippy.toml")).ok();
    let sources = rust_files(&dir);
    let float_allowed = sources.iter().any(|(_, text)| allows(text, "clippy::float_arithmetic"));
    let floats_lifted = clippy.as_deref().is_some_and(|t| !t.contains("\"f64\"")) || float_allowed;
    if floats_lifted {
        r.floats_lifted.push(c.name.to_string());
    }

    match c.kind {
        Kind::Strict => {
            let lib = fs::read_to_string(dir.join("src/lib.rs")).unwrap_or_default();
            if !lib.contains("#![forbid(unsafe_code)]") {
                r.problems.push(format!("{}: src/lib.rs must say #![forbid(unsafe_code)]", c.name));
            }
            if clippy.is_some() {
                r.problems.push(format!(
                    "{}: a base or language crate keeps the workspace clippy.toml; remove its own",
                    c.name
                ));
            }
            for (path, text) in &sources {
                // A build script runs on the build machine and may read and write files there.
                let build_script = path == &dir.join("build.rs");
                for lint in GUARDED_LINTS {
                    let io =
                        matches!(*lint, "clippy::disallowed_methods" | "clippy::disallowed_macros");
                    if allows(text, lint) && !(build_script && io) {
                        r.problems.push(format!(
                            "{}: allows `{lint}`, which base and language crates may not",
                            path.strip_prefix(root)
                                .unwrap_or(path)
                                .to_string_lossy()
                                .replace('\\', "/")
                        ));
                    }
                }
            }
        }
        Kind::Pure => {
            if let Some(t) = &clippy {
                for key in ["disallowed-methods", "disallowed-macros"] {
                    if !t.contains(key) {
                        r.problems.push(format!(
                            "{}: its clippy.toml must keep the `{key}` of impl/clippy.toml",
                            c.name
                        ));
                    }
                }
            }
        }
        Kind::Io | Kind::Dev => {}
    }
}

/// Whether some `allow(...)` or `expect(...)` attribute in `text` names `lint`. Attributes may
/// span lines (rustfmt breaks long ones); line comments are skipped.
fn allows(text: &str, lint: &str) -> bool {
    let code: String =
        text.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let mut rest = code.as_str();
    while let Some(at) = rest.find('#') {
        rest = &rest[at + 1..];
        let body = rest.strip_prefix('!').unwrap_or(rest);
        let Some(body) = body.trim_start().strip_prefix('[') else { continue };
        let mut depth = 1usize;
        let end = body
            .char_indices()
            .find(|&(_, ch)| {
                match ch {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
            .map_or(body.len(), |(i, _)| i);
        let attr = &body[..end];
        if (attr.contains("allow(") || attr.contains("expect(")) && names(attr, lint) {
            return true;
        }
    }
    false
}

/// Whether `code` names `lint` as a whole path, not as part of a longer name.
fn names(code: &str, lint: &str) -> bool {
    code.match_indices(lint).any(|(at, _)| {
        let before = code[..at].chars().next_back();
        let after = code[at + lint.len()..].chars().next();
        let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':');
        !part(before) && !part(after)
    })
}

/// Every `.rs` file under a crate directory, with its text, skipping build output.
fn rust_files(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "target") {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|e| e == "rs")
                && let Ok(text) = fs::read_to_string(&p)
            {
                out.push((p, text));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_attributes_are_found() {
        assert!(allows("#![allow(clippy::float_arithmetic)]", "clippy::float_arithmetic"));
        assert!(allows("#[cfg_attr(x, expect(unsafe_code))]", "unsafe_code"));
        assert!(allows("#[allow(dead_code, clippy::float_cmp)]", "clippy::float_cmp"));
        assert!(!allows("#[allow(clippy::float_cmp_const)]", "clippy::float_cmp"));
        assert!(!allows("// #[allow(unsafe_code)]", "unsafe_code"));
        assert!(!allows("#[deny(unsafe_code)]", "unsafe_code"));
        assert!(allows(
            "#[allow(\n    dead_code,\n    clippy::float_arithmetic,\n)]",
            "clippy::float_arithmetic"
        ));
        assert!(!allows("let a = b[c]; // allow(unsafe_code)", "unsafe_code"));
    }
}
