//! The host interface: every input of an evaluation reaches the core through a [`Host`]
//! (toolchain.md 2.3; spec 0.4.1, 3.6.1). This is interface I-01
//! (`impl/interfaces/I-01-host.md`).
//!
//! The core never opens a file. It asks a host for logical paths ([`VPath`]) inside the roots
//! of the evaluation configuration, and a host answers from wherever it keeps them: the native
//! file system (`laylark-host-fs`, applications only), memory ([`MemHost`]: the browser, tests,
//! embedding), or one host laid over another ([`Overlay`]: unsaved editor buffers over the
//! disk). So the same core runs in the command line, the language server and WebAssembly.
//!
//! Rules every host keeps:
//!
//! - **Missing is not an error.** [`Host::read`] and [`Host::stat`] answer `Ok(None)` for a
//!   path that does not exist; the core decides which language error that is (`E4-1`,
//!   `E12-1`, `E14-1`). A [`HostError`] means the host could not answer.
//! - **Two lines of defence.** The core refuses `..`, absolute paths and `.git` (spec 4.3.2,
//!   12.2.2) and judges links by the spec (4.2.3); the host refuses on its own any path that
//!   touches `.git` and any link it would follow out of the root.
//! - **Links are shown, then followed.** [`Host::stat`] and [`Host::list`] report a symbolic
//!   link as [`Entry::Link`] without following it, and [`Host::canonical`] gives the real path
//!   it leads to, so the core can judge it by the spec (mounted root, `.git`, cycles: 4.1.2).
//!   [`Host::read`] and [`Host::list`] follow links on the way, the physical way (`..` in a
//!   link's text goes up from where the link really is), and only inside the root.
//! - **Deterministic.** Listings are sorted by the UTF-8 bytes of the names.
//! - **Read-only.** Writing (the segment store of the evaluation record) will be added to this
//!   interface, backward-compatibly, when `laylark-record` defines it.
//!
//! Memory and parallelism: a host is `Send + Sync` and every method takes `&self`, so parallel
//! generations share one host. File contents are [`Blob`]s (`Arc<[u8]>`): shared, never copied.
//! [`Host::read_range`] reads a part of a large file (an external GDS being hashed or streamed)
//! without holding all of it.

#![forbid(unsafe_code)]

use std::fmt;
use std::sync::Arc;

pub use laylark_diag::{RootId, VPath};

mod mem;
mod overlay;

pub use mem::MemHost;
pub use overlay::Overlay;

/// The contents of a file, shared without copying.
pub type Blob = Arc<[u8]>;

/// What a root is for (spec 0.4.1 item 5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum RootKind {
    /// The root design workspace (spec 4.1.1).
    Workspace,
    /// Explicitly mounted module tree (4.1.1).
    Mounted,
    /// Authorized netlist search directory (14.6.1).
    NetlistSearch,
    /// Legacy 0.1 package search root, retained for existing hosts.
    PackageSearch,
    /// An external GDS search directory (spec 12.2.1).
    GdsSearch,
    /// Anything else an application hands in.
    Other,
}

/// One root of an evaluation.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct Root {
    pub id: RootId,
    pub kind: RootKind,
    /// How the root is shown in diagnostics and reports, e.g. the directory as the user gave
    /// it. May be empty.
    pub name: String,
}

impl Root {
    pub fn new(id: RootId, kind: RootKind, name: impl Into<String>) -> Root {
        Root { id, kind, name: name.into() }
    }
}

/// What is at a path, without following a link there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Entry {
    /// A regular file of `len` bytes.
    File {
        len: u64,
    },
    Dir,
    /// A symbolic link; [`Host::canonical`] says where it leads.
    Link,
}

/// Why a host could not answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum HostErrorKind {
    /// The path's root is not one of this host's roots.
    NoSuchRoot,
    /// The path touches `.git`, or a link leads into it.
    Git,
    /// A link would lead out of the root.
    Escapes,
    /// Too many links in a row, or a cycle.
    LinkLoop,
    /// A directory where a file was asked for.
    NotAFile,
    /// A file where a directory was asked for.
    NotADirectory,
    /// Anything the platform reports: permissions, I/O, a name that is not UTF-8.
    Io,
}

/// A host could not answer for `path`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HostError {
    pub kind: HostErrorKind,
    pub path: VPath,
    pub detail: String,
}

impl HostError {
    pub fn new(kind: HostErrorKind, path: &VPath, detail: impl Into<String>) -> HostError {
        HostError { kind, path: path.clone(), detail: detail.into() }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.kind {
            HostErrorKind::NoSuchRoot => "no such root",
            HostErrorKind::Git => "touches .git",
            HostErrorKind::Escapes => "a link leads out of the root",
            HostErrorKind::LinkLoop => "too many links",
            HostErrorKind::NotAFile => "not a file",
            HostErrorKind::NotADirectory => "not a directory",
            HostErrorKind::Io => "cannot be read",
        };
        write!(f, "{:?}: {what}", self.path)?;
        if !self.detail.is_empty() {
            write!(f, " ({})", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for HostError {}

/// Where the core reads its inputs.
pub trait Host: Send + Sync {
    /// The roots, in the order of the evaluation configuration.
    fn roots(&self) -> &[Root];

    /// What is at `path`, not following a link at `path` itself; `None` if nothing.
    fn stat(&self, path: &VPath) -> Result<Option<Entry>, HostError>;

    /// The bytes of the file at `path`, following links; `None` if there is none.
    fn read(&self, path: &VPath) -> Result<Option<Blob>, HostError>;

    /// The entries of the directory at `path`, following links to it, sorted by name; `None`
    /// if there is no such directory. Links among the entries are not followed. Package
    /// enumeration skips every entry named `.git` before it examines the entry.
    fn list(&self, path: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError>;

    /// The real path of `path`: every link on the way and at the end followed, so no link is
    /// left in it. `None` if something on the way does not exist, a dangling link included.
    /// Fails with [`HostErrorKind::Escapes`], [`HostErrorKind::Git`] or
    /// [`HostErrorKind::LinkLoop`] when following leads out of the root, into `.git` or round.
    fn canonical(&self, path: &VPath) -> Result<Option<VPath>, HostError>;

    /// Follow links and inspect the target in the same layer. The returned
    /// canonical name is for containment and provenance. Keep using the original
    /// path for reads and physical identity comparisons, even on overlays.
    fn resolve_entry(&self, path: &VPath) -> Result<Option<(VPath, Entry)>, HostError> {
        let Some(real) = self.canonical(path)? else { return Ok(None) };
        Ok(self.stat(&real)?.map(|entry| (real, entry)))
    }

    /// Compare physical files across authorized roots. Hosts with overlapping
    /// mounts or hard links override this using file identity, never content.
    /// Two absent paths do not denote the same file.
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        Ok(matches!((self.canonical(a)?,self.canonical(b)?),(Some(x),Some(y)) if x==y))
    }

    /// Up to `len` bytes of the file at `path` from `offset`. Returns `Ok(None)` for a missing
    /// file and `Ok(Some(empty))` at or beyond an existing file's end.
    ///
    /// The default calls `read` for the whole file and copies the slice. The length argument
    /// bounds the returned bytes. Hosts that require bounded memory supply a range reader.
    fn read_range(&self, path: &VPath, offset: u64, len: u64) -> Result<Option<Blob>, HostError> {
        let Some(all) = self.read(path)? else { return Ok(None) };
        let start = usize::try_from(offset).unwrap_or(usize::MAX).min(all.len());
        let end = start.saturating_add(usize::try_from(len).unwrap_or(usize::MAX)).min(all.len());
        Ok(Some(Arc::from(&all[start..end])))
    }

    /// How `path` is shown in diagnostics and reports: the root's name, then the relative path.
    fn display(&self, path: &VPath) -> String {
        let name =
            self.roots().iter().find(|r| r.id == path.root()).map_or("", |r| r.name.as_str());
        match (name.is_empty(), path.is_root()) {
            (true, true) => ".".to_string(),
            (true, false) => path.rel().to_string(),
            (false, true) => name.to_string(),
            (false, false) => format!("{}/{}", name.trim_end_matches('/'), path.rel()),
        }
    }
}

impl<H: Host + ?Sized> Host for Arc<H> {
    fn resolve_entry(&self, path: &VPath) -> Result<Option<(VPath, Entry)>, HostError> {
        (**self).resolve_entry(path)
    }
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        (**self).same_file(a, b)
    }
    fn roots(&self) -> &[Root] {
        (**self).roots()
    }
    fn stat(&self, path: &VPath) -> Result<Option<Entry>, HostError> {
        (**self).stat(path)
    }
    fn read(&self, path: &VPath) -> Result<Option<Blob>, HostError> {
        (**self).read(path)
    }
    fn list(&self, path: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        (**self).list(path)
    }
    fn canonical(&self, path: &VPath) -> Result<Option<VPath>, HostError> {
        (**self).canonical(path)
    }
    fn read_range(&self, path: &VPath, offset: u64, len: u64) -> Result<Option<Blob>, HostError> {
        (**self).read_range(path, offset, len)
    }
    fn display(&self, path: &VPath) -> String {
        (**self).display(path)
    }
}
