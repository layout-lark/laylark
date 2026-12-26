//! The comparison of the bytes the tests recorded natively and on `wasm32-wasip1`
//! (laylark-testkit `record_equal!`; toolchain.md 1, 11).

use std::fs;
use std::path::{Path, PathBuf};

/// What a comparison found.
pub(crate) struct Outcome {
    pub(crate) compared: usize,
    pub(crate) problems: Vec<String>,
}

/// Compares two trees of recorded files: the same names, the same bytes.
pub(crate) fn compare(native: &Path, wasm: &Path) -> Result<Outcome, String> {
    let a = files(native)?;
    let b = files(wasm)?;
    let mut problems = Vec::new();
    let mut compared = 0;
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) if x == y => {
                compared += 1;
                let (bx, by) = (read(&native.join(x))?, read(&wasm.join(y))?);
                if let Some(at) = first_difference(&bx, &by) {
                    problems.push(format!(
                        "{}: differs at byte {at} (native {} bytes, wasm32 {} bytes)",
                        slash(x),
                        bx.len(),
                        by.len()
                    ));
                }
                i += 1;
                j += 1;
            }
            (Some(x), y) if y.is_none_or(|y| x < y) => {
                problems.push(format!("{}: recorded natively only", slash(x)));
                i += 1;
            }
            (_, Some(y)) => {
                problems.push(format!("{}: recorded on wasm32 only", slash(y)));
                j += 1;
            }
            // Only reached when both lists are used up, which ends the loop.
            (_, None) => break,
        }
    }
    Ok(Outcome { compared, problems })
}

fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let n = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    (n < a.len() || n < b.len()).then_some(n)
}

/// A relative path with `/` between segments, the same on every platform.
fn slash(p: &Path) -> String {
    p.iter().map(|s| s.to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn read(p: &Path) -> Result<Vec<u8>, String> {
    fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))
}

/// The files under `root`, as sorted paths relative to it.
fn files(root: &Path) -> Result<Vec<PathBuf>, String> {
    if !root.is_dir() {
        return Err(format!(
            "{} does not exist: run the test and test32 steps first",
            root.display()
        ));
    }
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries = fs::read_dir(&d).map_err(|e| format!("cannot list {}: {e}", d.display()))?;
        for e in entries {
            let p = e.map_err(|e| format!("cannot list {}: {e}", d.display()))?.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Empties a directory the tests record into, so a case removed from the tests disappears.
pub(crate) fn reset(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("cannot clear {}: {e}", dir.display()))?;
    }
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_are_located() {
        assert_eq!(first_difference(b"abc", b"abc"), None);
        assert_eq!(first_difference(b"abc", b"abd"), Some(2));
        assert_eq!(first_difference(b"ab", b"abc"), Some(2));
        assert_eq!(first_difference(b"", b""), None);
    }
}
