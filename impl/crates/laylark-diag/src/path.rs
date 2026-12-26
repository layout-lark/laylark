//! Logical paths: the only paths the core ever sees (toolchain.md 2.3).
//!
//! A [`VPath`] names a file or directory inside one root the host was given: the workspace
//! root, a package search root, a GDS search directory (spec 0.4.1 item 5). It is a relative
//! POSIX path with no `.`, `..` or empty segment, so it can never leave its root; resolving a
//! path written in a source file (`load`, `gds_file`) goes through [`VPath::resolve`], which
//! applies `.` and `..` lexically and refuses to climb above the root. Symbolic links are the
//! host's business (laylark-host). The loader checks the written path for `.git` before resolving
//! and checks the resulting path with [`VPath::touches_git`] (spec 4.2.3, 4.3.2, 12.2.2).

use std::fmt;
use std::sync::Arc;

/// One root of an evaluation, numbered by the host in the order of the evaluation configuration.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct RootId(pub u32);

/// A logical path: a root and a relative POSIX path in it.
///
/// Ordered by root, then by the UTF-8 bytes of the relative path (the order of spec 4.2.3).
/// Cloning shares the text.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VPath {
    root: RootId,
    rel: Arc<str>,
}

/// Why a path was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum PathErrorKind {
    /// Starts with `/`.
    Absolute,
    /// Starts with a drive prefix such as `C:`.
    Drive,
    /// Contains `\`, which is not a separator here.
    Backslash,
    /// Contains a NUL byte.
    Nul,
    /// Has an empty segment: `a//b`, a trailing `/`, or is empty where a path is required.
    Empty,
    /// Has a `.` or `..` segment where only plain segments are allowed.
    Dot,
    /// Climbs above its root.
    Escapes,
}

/// A path that was refused, with the text as given.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PathError {
    pub kind: PathErrorKind,
    pub path: String,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.kind {
            PathErrorKind::Absolute => "is absolute",
            PathErrorKind::Drive => "starts with a drive prefix",
            PathErrorKind::Backslash => "contains a backslash",
            PathErrorKind::Nul => "contains a NUL byte",
            PathErrorKind::Empty => "has an empty segment",
            PathErrorKind::Dot => "has a . or .. segment",
            PathErrorKind::Escapes => "leaves its root",
        };
        write!(f, "path {:?} {why}", self.path)
    }
}

impl std::error::Error for PathError {}

impl VPath {
    /// The root directory itself.
    pub fn root_dir(root: RootId) -> VPath {
        VPath { root, rel: Arc::from("") }
    }

    /// `rel` in `root`. `rel` is `""` for the root itself, or segments separated by `/`, none of
    /// them empty, `.` or `..`.
    pub fn new(root: RootId, rel: &str) -> Result<VPath, PathError> {
        if !rel.is_empty() {
            check_form(rel)?;
            for seg in rel.split('/') {
                plain(seg, rel)?;
            }
        }
        Ok(VPath { root, rel: Arc::from(rel) })
    }

    /// The root this path is in.
    pub fn root(&self) -> RootId {
        self.root
    }

    /// The relative path, `""` for the root itself.
    pub fn rel(&self) -> &str {
        &self.rel
    }

    /// Whether this is the root itself.
    pub fn is_root(&self) -> bool {
        self.rel.is_empty()
    }

    /// The segments, outermost first; none for the root.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.rel.split('/').filter(|s| !s.is_empty())
    }

    /// The last segment, or None for the root.
    pub fn file_name(&self) -> Option<&str> {
        self.segments().last()
    }

    /// The directory holding this path, or None for the root.
    pub fn parent(&self) -> Option<VPath> {
        if self.is_root() {
            return None;
        }
        let rel = self.rel.rsplit_once('/').map_or("", |(dir, _)| dir);
        Some(VPath { root: self.root, rel: Arc::from(rel) })
    }

    /// `self/rel`, where `rel` is a plain relative path as for [`VPath::new`] (or `""`).
    pub fn join(&self, rel: &str) -> Result<VPath, PathError> {
        let tail = VPath::new(self.root, rel)?;
        Ok(match (self.is_root(), tail.is_root()) {
            (_, true) => self.clone(),
            (true, false) => tail,
            (false, false) => {
                VPath { root: self.root, rel: Arc::from(format!("{}/{rel}", self.rel)) }
            }
        })
    }

    /// A path as written in a source file, relative to the directory `self`: a non-empty
    /// relative POSIX path whose `.` and `..` segments are applied lexically. Refused when it is
    /// absolute, has a backslash, a NUL, an empty segment, or climbs above the root. Both the
    /// written and normalized paths must be free of leading drive prefixes. Loaders must
    /// check the written segments for `.git` before this lexical step
    /// can remove one, as in `.git/../x.lyk`. Check the resolved path with `touches_git`.
    pub fn resolve(&self, rel: &str) -> Result<VPath, PathError> {
        if rel.is_empty() {
            return Err(PathError { kind: PathErrorKind::Empty, path: rel.to_string() });
        }
        check_form(rel)?;
        let mut segs: Vec<&str> = self.segments().collect();
        for seg in rel.split('/') {
            match seg {
                "" => return Err(PathError { kind: PathErrorKind::Empty, path: rel.to_string() }),
                "." => {}
                ".." => {
                    if segs.pop().is_none() {
                        return Err(PathError {
                            kind: PathErrorKind::Escapes,
                            path: rel.to_string(),
                        });
                    }
                }
                s => segs.push(s),
            }
        }
        if segs.first().is_some_and(|seg| has_drive_prefix(seg)) {
            return Err(PathError { kind: PathErrorKind::Drive, path: rel.to_string() });
        }
        Ok(VPath { root: self.root, rel: Arc::from(segs.join("/")) })
    }

    /// Whether `self` is `dir` or lies inside it (same root).
    pub fn starts_with(&self, dir: &VPath) -> bool {
        self.root == dir.root
            && (dir.is_root()
                || self.rel == dir.rel
                || self.rel.strip_prefix(&*dir.rel).is_some_and(|rest| rest.starts_with('/')))
    }

    /// Whether some segment is exactly `.git` (spec 4.2.3, 4.3.2, 12.2.2).
    pub fn touches_git(&self) -> bool {
        self.segments().any(|s| s == ".git")
    }
}

/// Refusals that concern the whole text.
fn check_form(rel: &str) -> Result<(), PathError> {
    let err = |kind| Err(PathError { kind, path: rel.to_string() });
    if rel.starts_with('/') {
        return err(PathErrorKind::Absolute);
    }
    if has_drive_prefix(rel) {
        return err(PathErrorKind::Drive);
    }
    if rel.contains('\\') {
        return err(PathErrorKind::Backslash);
    }
    if rel.contains('\0') {
        return err(PathErrorKind::Nul);
    }
    Ok(())
}

fn has_drive_prefix(rel: &str) -> bool {
    matches!(rel.as_bytes(), [first, b':', ..] if first.is_ascii_alphabetic())
}

fn plain(seg: &str, rel: &str) -> Result<(), PathError> {
    let kind = match seg {
        "" => PathErrorKind::Empty,
        "." | ".." => PathErrorKind::Dot,
        _ => return Ok(()),
    };
    Err(PathError { kind, path: rel.to_string() })
}

impl fmt::Debug for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VPath({}:{:?})", self.root.0, &*self.rel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: RootId = RootId(0);

    fn p(rel: &str) -> VPath {
        VPath::new(R, rel).unwrap()
    }

    #[test]
    fn plain_paths_are_accepted_and_the_rest_refused() {
        assert_eq!(p("a/b.lyk").rel(), "a/b.lyk");
        assert!(p("").is_root());
        assert_eq!(p(".rules.lyk").file_name(), Some(".rules.lyk"));
        let kind = |rel| VPath::new(R, rel).unwrap_err().kind;
        assert_eq!(kind("/a"), PathErrorKind::Absolute);
        assert_eq!(kind("C:/a"), PathErrorKind::Drive);
        assert_eq!(kind("c:a"), PathErrorKind::Drive);
        assert_eq!(kind("a\\b"), PathErrorKind::Backslash);
        assert_eq!(kind("a\0b"), PathErrorKind::Nul);
        assert_eq!(kind("a//b"), PathErrorKind::Empty);
        assert_eq!(kind("a/"), PathErrorKind::Empty);
        assert_eq!(kind("./a"), PathErrorKind::Dot);
        assert_eq!(kind("a/../b"), PathErrorKind::Dot);
    }

    #[test]
    fn parents_joins_and_containment() {
        assert_eq!(p("a/b/c").parent(), Some(p("a/b")));
        assert_eq!(p("a").parent(), Some(p("")));
        assert_eq!(p("").parent(), None);
        assert_eq!(p("").join("a/b").unwrap(), p("a/b"));
        assert_eq!(p("a").join("b").unwrap(), p("a/b"));
        assert_eq!(p("a").join("").unwrap(), p("a"));
        assert!(p("a").join("../b").is_err());
        assert!(p("ab/c").starts_with(&p("ab")));
        assert!(!p("abc").starts_with(&p("ab")));
        assert!(p("ab").starts_with(&p("")));
        assert!(!p("ab").starts_with(&VPath::root_dir(RootId(1))));
    }

    /// spec 4.3.2, 12.2.2: relative POSIX paths, `..` applied lexically, never above the root.
    #[test]
    fn resolving_written_paths() {
        assert_eq!(
            p("chip/blocks").resolve("../common/macro.gds").unwrap(),
            p("chip/common/macro.gds")
        );
        assert_eq!(p("a").resolve("./b/./c.lyk").unwrap(), p("a/b/c.lyk"));
        assert_eq!(p("a").resolve("..").unwrap(), p(""));
        let kind = |dir: &str, rel| p(dir).resolve(rel).unwrap_err().kind;
        assert_eq!(kind("a", "../../x"), PathErrorKind::Escapes);
        assert_eq!(kind("", ".."), PathErrorKind::Escapes);
        assert_eq!(kind("a", ""), PathErrorKind::Empty);
        assert_eq!(kind("a", "b//c"), PathErrorKind::Empty);
        assert_eq!(kind("a", "/etc/x"), PathErrorKind::Absolute);
        assert_eq!(kind("a", "D:/x"), PathErrorKind::Drive);
        assert!(p("a").resolve(".git/config").unwrap().touches_git());
        assert!(!p("a").resolve("x.git/config").unwrap().touches_git());
    }

    #[test]
    fn resolved_paths_obey_the_constructor_rules() {
        for (base, written) in [("", "./C:notes"), ("a", "../c:/x"), ("", "a/../D:x/y")] {
            let error = p(base).resolve(written).unwrap_err();
            assert_eq!(error.kind, PathErrorKind::Drive);
            assert_eq!(error.path, written);
        }
        for (base, written, expected) in [
            ("a", "./C:notes", "a/C:notes"),
            ("a", "b/../../other/d:x", "other/d:x"),
            ("a", "../.", ""),
        ] {
            let resolved = p(base).resolve(written).unwrap();
            assert_eq!(resolved, p(expected));
            assert_eq!(VPath::new(R, resolved.rel()).unwrap(), resolved);
        }
    }

    #[test]
    fn order_is_by_root_then_bytes() {
        let mut v = [VPath::new(RootId(1), "a").unwrap(), p("b"), p("B"), p("a/b"), p("a")];
        v.sort();
        let got: Vec<_> = v.iter().map(|x| (x.root().0, x.rel())).collect();
        assert_eq!(got, [(0, "B"), (0, "a"), (0, "a/b"), (0, "b"), (1, "a")]);
    }
}
