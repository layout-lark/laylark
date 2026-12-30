//! One host laid over another: unsaved editor buffers over the disk.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{Blob, Entry, FileSnapshot, Host, HostError, HostErrorKind, Root, VPath};

/// Answers from `upper` where it has something, otherwise from `lower`.
///
/// The roots and how paths are shown are `lower`'s; `upper` uses the same root numbers and may
/// leave roots out (a missing root there counts as nothing there). A path is looked up in
/// `upper` first, whole: links are followed within one layer, never from one into the other.
/// A directory lists the entries of both, `upper`'s winning on a name in both. There are no
/// whiteouts: `upper` can replace a file below it but not hide one. Nothing is copied; each
/// call costs one or two calls on the layers.
#[derive(Clone)]
pub struct Overlay {
    upper: Arc<dyn Host>,
    lower: Arc<dyn Host>,
}

impl Overlay {
    pub fn new(upper: Arc<dyn Host>, lower: Arc<dyn Host>) -> Overlay {
        Overlay { upper, lower }
    }

    fn upper_first<T>(
        &self,
        f: impl Fn(&dyn Host) -> Result<Option<T>, HostError>,
    ) -> Result<Option<T>, HostError> {
        match f(&*self.upper) {
            Ok(Some(v)) => Ok(Some(v)),
            Ok(None) => f(&*self.lower),
            Err(e) if e.kind == HostErrorKind::NoSuchRoot => f(&*self.lower),
            Err(e) => Err(e),
        }
    }
}

impl Host for Overlay {
    fn roots(&self) -> &[Root] {
        self.lower.roots()
    }

    fn stat(&self, path: &VPath) -> Result<Option<Entry>, HostError> {
        self.upper_first(|h| h.stat(path))
    }

    fn read(&self, path: &VPath) -> Result<Option<Blob>, HostError> {
        self.upper_first(|h| h.read(path))
    }

    fn list(&self, path: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        let upper = match self.upper.list(path) {
            Err(e) if e.kind == HostErrorKind::NoSuchRoot => None,
            other => other?,
        };
        let lower = match self.lower.list(path) {
            // Only directories contribute entries. An upper directory already won this path.
            Err(e) if upper.is_some() && e.kind == HostErrorKind::NotADirectory => None,
            other => other?,
        };
        Ok(match (upper, lower) {
            (None, lower) => lower,
            (upper, None) => upper,
            (Some(upper), Some(lower)) => {
                let mut all: BTreeMap<String, Entry> = lower.into_iter().collect();
                all.extend(upper);
                Some(all.into_iter().collect())
            }
        })
    }

    fn resolve_entry(&self, path: &VPath) -> Result<Option<(VPath, Entry)>, HostError> {
        self.upper_first(|h| h.resolve_entry(path))
    }

    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        // Resolve both operands even across layers so a forbidden link cannot
        // be mistaken for a distinct file. Dangling links fall through as in read.
        let layer = |p: &VPath| {
            match self.upper.canonical(p) {
                Ok(Some(_)) => return Ok(Some(&self.upper)),
                Ok(None) => {}
                Err(e) if e.kind == HostErrorKind::NoSuchRoot => {}
                Err(e) => return Err(e),
            }
            Ok(self.lower.canonical(p)?.map(|_| &self.lower))
        };
        match (layer(a)?, layer(b)?) {
            (Some(x), Some(y)) if Arc::ptr_eq(x, y) => x.same_file(a, b),
            _ => Ok(false),
        }
    }

    fn canonical(&self, path: &VPath) -> Result<Option<VPath>, HostError> {
        self.upper_first(|h| h.canonical(path))
    }

    fn read_range(&self, path: &VPath, offset: u64, len: u64) -> Result<Option<Blob>, HostError> {
        self.upper_first(|h| h.read_range(path, offset, len))
    }

    fn snapshot(&self, path: &VPath) -> Result<Option<Arc<dyn FileSnapshot>>, HostError> {
        self.upper_first(|h| h.snapshot(path))
    }

    fn spills_snapshot(&self, len: u64) -> bool {
        self.upper.spills_snapshot(len) && self.lower.spills_snapshot(len)
    }

    fn display(&self, path: &VPath) -> String {
        self.lower.display(path)
    }
}
