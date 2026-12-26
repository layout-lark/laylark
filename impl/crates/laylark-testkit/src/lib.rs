//! Helpers for the tests of this workspace. Use it as a dev-dependency only; `cargo xtask ci`
//! refuses it as a normal dependency.
//!
//! - [`repo_path`] finds a file of this repository (the spec, the prototype, the conformance
//!   suite) the same way natively and under `wasm32-wasip1`, where `xtask/wasi-run.mjs` maps the
//!   repository root to `/repo`; [`read_text`], [`read_bytes`] and [`files_under`] read them,
//!   for the tests of the pure crates, which may not touch files themselves.
//! - [`record_equal!`] keeps bytes a test produced for the comparison of the native and the
//!   WebAssembly builds: `cargo xtask ci` runs the tests once natively and once on
//!   `wasm32-wasip1`, then requires the two sets of recorded files to be byte for byte the same
//!   (toolchain.md 1, 11). The corpus is whatever the packages' own tests record.
//!
//! ```no_run
//! # fn main() -> std::io::Result<()> {
//! let bytes = b"canonical output of something".to_vec();
//! laylark_testkit::record_equal!("examples/one", &bytes)?;
//! # Ok(())
//! # }
//! ```

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The environment variable naming the directory recorded bytes go to. Unset, recording does
/// nothing, so a plain `cargo test` leaves no files behind.
pub const EQUALITY_DIR_ENV: &str = "LAYLARK_EQ_DIR";

/// The root of this repository (the directory that holds `impl/`, `docs/`, `prototype/`).
pub fn repo_root() -> PathBuf {
    if cfg!(target_os = "wasi") {
        // xtask/wasi-run.mjs preopens the repository root under this name.
        PathBuf::from("/repo")
    } else {
        // impl/crates/laylark-testkit -> impl/crates -> impl -> the repository
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        here.ancestors().nth(3).map_or_else(|| here.to_path_buf(), Path::to_path_buf)
    }
}

/// A file or directory of this repository, by its path relative to the root with `/` between
/// segments, for example `repo_path("docs/spec/20-errors.md")`.
pub fn repo_path(rel: &str) -> PathBuf {
    let mut p = repo_root();
    p.extend(rel.split('/').filter(|s| !s.is_empty()));
    p
}

/// Like [`read_bytes`], returning `None` when the file is absent (for example in a stripped
/// public repository checkout without `prototype/`).
pub fn try_read_bytes(rel: &str) -> Option<Vec<u8>> {
    let p = repo_path(rel);
    match std::fs::read(&p) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => panic!("cannot read {}: {e}", p.display()),
    }
}

/// The bytes of a file of this repository. The pure crates may not touch files, not even in
/// their tests (impl/clippy.toml), so their tests read through here. Panics, naming the file,
/// when it cannot be read.
pub fn read_bytes(rel: &str) -> Vec<u8> {
    let p = repo_path(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()))
}

/// Like [`read_text`], returning `None` when the file is absent.
pub fn try_read_text(rel: &str) -> Option<String> {
    let bytes = try_read_bytes(rel)?;
    let text = String::from_utf8(bytes).unwrap_or_else(|_| panic!("{rel} is not UTF-8"));
    Some(text.replace("\r\n", "\n"))
}

/// The text of a file of this repository, with `\r\n` turned into `\n`: a Windows checkout
/// may have CRLF line ends where the repository has LF. Panics, naming the file, when it cannot
/// be read or is not UTF-8.
pub fn read_text(rel: &str) -> String {
    let bytes = read_bytes(rel);
    let text = String::from_utf8(bytes).unwrap_or_else(|_| panic!("{rel} is not UTF-8"));
    text.replace("\r\n", "\n")
}

/// The environment variable naming the list of the repository's files that `cargo xtask
/// test32` writes: Node's WASI cannot list directories on Windows (`fd_readdir` is not
/// implemented there), so under `wasm32-wasip1` [`files_under`] reads this list instead.
pub const REPO_FILES_ENV: &str = "LAYLARK_REPO_FILES";

/// The files under a directory of this repository whose names end in `suffix` (`""` for all),
/// as repository-relative paths with `/` between segments, sorted. Directories named `target`,
/// `.git` or `node_modules` are skipped. A missing directory gives no files.
pub fn files_under(rel_dir: &str, suffix: &str) -> Vec<String> {
    let rel_dir = rel_dir.trim_end_matches('/');
    let mut out = if cfg!(target_os = "wasi") { listed(rel_dir) } else { walk(rel_dir) };
    out.retain(|f| f.ends_with(suffix));
    out.sort();
    out
}

/// The files under `rel_dir` in the list of [`REPO_FILES_ENV`].
fn listed(rel_dir: &str) -> Vec<String> {
    let list = std::env::var(REPO_FILES_ENV).unwrap_or_else(|_| {
        panic!("{REPO_FILES_ENV} is not set: run the wasm32-wasip1 tests with `cargo xtask test32`")
    });
    let text = std::fs::read_to_string(&list).unwrap_or_else(|e| panic!("cannot read {list}: {e}"));
    let prefix = format!("{rel_dir}/");
    text.lines().filter(|l| l.starts_with(&prefix)).map(str::to_string).collect()
}

fn walk(rel_dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![rel_dir.to_string()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(repo_path(&dir)) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let rel = format!("{dir}/{name}");
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if !SKIPPED_DIRS.contains(&name.as_str()) {
                    stack.push(rel);
                }
            } else {
                out.push(rel);
            }
        }
    }
    out
}

/// Directories [`files_under`] does not enter; xtask skips the same when it writes the list.
pub const SKIPPED_DIRS: &[&str] = &["target", ".git", "node_modules"];

/// Records `bytes` under the case name `case` for the calling crate; see [`equality::record`].
#[macro_export]
macro_rules! record_equal {
    ($case:expr, $bytes:expr) => {
        $crate::equality::record(env!("CARGO_PKG_NAME"), $case, $bytes)
    };
}

/// Bytes kept for the comparison of the native and the WebAssembly builds.
pub mod equality {
    use super::{EQUALITY_DIR_ENV, OpenOptions, Path, PathBuf, Write, io};

    /// Writes `bytes` to `$LAYLARK_EQ_DIR/<krate>/<case>`, or does nothing when the variable is
    /// unset. `case` is one or more segments of `A-Z a-z 0-9 . _ -` separated by `/`; `.` and
    /// `..` are not segments. Recording the same case twice in one run is an error, because the
    /// second would hide the first.
    pub fn record(krate: &str, case: &str, bytes: &[u8]) -> io::Result<()> {
        let Some(dir) = std::env::var_os(EQUALITY_DIR_ENV) else {
            return Ok(());
        };
        let path = case_path(Path::new(&dir), krate, case)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                io::Error::new(e.kind(), format!("case {krate}/{case} recorded twice in one run"))
            } else {
                e
            }
        })?;
        f.write_all(bytes)?;
        f.flush()
    }

    pub(crate) fn case_path(dir: &Path, krate: &str, case: &str) -> io::Result<PathBuf> {
        let mut path = dir.join(krate);
        for seg in case.split('/') {
            let ok = !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            if !ok {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("bad equality case name {case:?}: use segments of A-Z a-z 0-9 . _ -"),
                ));
            }
            path.push(seg);
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_repository_is_found() {
        assert!(repo_path("impl/Cargo.toml").is_file());
        assert!(repo_path("docs/spec/20-errors.md").is_file());
        assert!(read_text("impl/Cargo.toml").starts_with('#'));
        assert!(try_read_text("impl/Cargo.toml").is_some_and(|s| s.starts_with('#')));
        assert!(try_read_bytes("impl/no-such-file.txt").is_none());
        assert!(try_read_text("impl/no-such-file.txt").is_none());
        let files = files_under("impl/crates/laylark-testkit", ".rs");
        assert_eq!(files, ["impl/crates/laylark-testkit/src/lib.rs"]);
        assert!(files_under("impl/no-such-dir", "").is_empty());
    }

    #[test]
    fn case_names_are_checked() {
        let dir = Path::new("d");
        assert!(equality::case_path(dir, "k", "a/b-1.c_d").is_ok());
        for bad in ["", "a//b", "../x", "a/./b", "a b", "a\\b", "é"] {
            assert!(equality::case_path(dir, "k", bad).is_err(), "{bad:?}");
        }
    }

    /// A case of its own, so the comparison in `cargo xtask ci` always has one file to compare.
    #[test]
    fn records_a_case() -> io::Result<()> {
        let mut bytes = Vec::new();
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..64 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            bytes.extend_from_slice(&x.to_le_bytes());
        }
        record_equal!("selftest/xorshift", &bytes)
    }
}
