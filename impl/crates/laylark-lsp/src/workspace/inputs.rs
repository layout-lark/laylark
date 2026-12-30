//! Present each mounted directory as a separate I-01 root. Keep the
//! logical-to-physical map even when I-10 fails before returning a Project.
use super::{Assembly, Document, Workspace};
use laylark_host::{Blob, Entry, Host, HostError, HostErrorKind, Overlay, Root, VPath};
use std::{collections::BTreeMap, sync::Mutex};

pub(super) struct Inputs<'a> {
    host: &'a Overlay,
    workspace: &'a Workspace,
    assembly: &'a Assembly,
    docs: &'a [Document],
    paths: Mutex<BTreeMap<VPath, VPath>>,
}

impl<'a> Inputs<'a> {
    pub(super) fn new(
        host: &'a Overlay,
        workspace: &'a Workspace,
        assembly: &'a Assembly,
        docs: &'a [Document],
    ) -> Self {
        Self { host, workspace, assembly, docs, paths: Mutex::new(BTreeMap::new()) }
    }

    pub(super) fn finish(self) -> crate::Result<BTreeMap<VPath, VPath>> {
        self.paths.into_inner().map_err(|_| crate::LIMIT)
    }

    fn base(&self, path: &VPath) -> Result<&VPath, HostError> {
        self.assembly
            .dirs
            .get(path.root().0 as usize)
            .map(|d| &d.physical)
            .ok_or_else(|| HostError::new(HostErrorKind::NoSuchRoot, path, "unknown mount"))
    }

    fn lookup(&self, path: &VPath) -> Result<VPath, HostError> {
        let base = self.base(path)?;
        let denied = || HostError::new(HostErrorKind::Escapes, path, "outside mounted directory");
        let written = base.join(path.rel()).map_err(|_| denied())?;
        // Resolve junctions in the lower host before selecting a buffer.
        // A host refusal must never fall through to an unsaved file.
        let physical = match self.workspace.host.canonical(&written)? {
            Some(real) => real,
            None => self.workspace.missing_path(&written)?,
        };
        if !physical.starts_with(base) || physical.touches_git() {
            return Err(denied());
        }
        let mut real = physical.clone();
        if self.workspace.windows(physical.root()) {
            for doc in self.docs.iter().flat_map(|d| &d.paths) {
                if self.workspace.affects(&physical, doc) {
                    // Missing Windows ancestors use the spelling shared by
                    // their open descendants, including the final segment.
                    if let Some(prefix) = doc.rel().get(..physical.rel().len()) {
                        real = VPath::new(doc.root(), prefix).map_err(|_| denied())?;
                        break;
                    }
                }
            }
        }
        Ok(real)
    }
}

impl Host for Inputs<'_> {
    fn roots(&self) -> &[Root] {
        &self.assembly.roots
    }
    fn stat(&self, path: &VPath) -> Result<Option<Entry>, HostError> {
        self.host.stat(&self.lookup(path)?)
    }
    fn list(&self, path: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        self.host.list(&self.lookup(path)?)
    }
    fn read(&self, path: &VPath) -> Result<Option<Blob>, HostError> {
        self.host.read(&self.lookup(path)?)
    }
    fn read_range(&self, path: &VPath, offset: u64, len: u64) -> Result<Option<Blob>, HostError> {
        self.host.read_range(&self.lookup(path)?, offset, len)
    }
    fn snapshot(
        &self,
        path: &VPath,
    ) -> Result<Option<std::sync::Arc<dyn laylark_host::FileSnapshot>>, HostError> {
        self.host.snapshot(&self.lookup(path)?)
    }
    fn spills_snapshot(&self, len: u64) -> bool {
        self.host.spills_snapshot(len)
    }
    fn canonical(&self, path: &VPath) -> Result<Option<VPath>, HostError> {
        Ok(self.resolve_entry(path)?.map(|(p, _)| p))
    }
    fn resolve_entry(&self, path: &VPath) -> Result<Option<(VPath, Entry)>, HostError> {
        let physical = self.lookup(path)?;
        let entry = self.host.stat(&physical)?;
        // Track files and missing prefixes, never every successful ancestor:
        // an unrelated sibling edit must not clear another file's diagnostics.
        if !matches!(entry, Some(Entry::Dir)) {
            // Group diagnostics and dependencies at the open buffer's
            // primary key even when I-10 read it through another grant.
            let key = self
                .docs
                .iter()
                .find(|doc| doc.paths.contains(&physical))
                .and_then(|doc| doc.paths.first())
                .unwrap_or(&physical);
            self.paths
                .lock()
                .map_err(|_| HostError::new(HostErrorKind::Io, path, "lost snapshot"))?
                .insert(path.clone(), key.clone());
        }
        let Some(entry) = entry else { return Ok(None) };
        let base = self.base(path)?;
        let rel = physical
            .rel()
            .strip_prefix(base.rel())
            .ok_or_else(|| HostError::new(HostErrorKind::Escapes, path, "outside mount"))?;
        let real = VPath::new(path.root(), rel.trim_start_matches('/'))
            .map_err(|_| HostError::new(HostErrorKind::Escapes, path, "invalid path"))?;
        Ok(Some((real, entry)))
    }
}
