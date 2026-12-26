//! I-10 builds lexical locations from the lookup VPath. Give each mount
//! a distinct root even when several mounts share a workspace directory.
//! Only storage access and the navigation path use physical coordinates.
use super::*;
use laylark_host::{Blob, Entry, HostError, HostErrorKind, Root, RootId};

pub(in crate::evaluation) struct LoadHost<'a> {
    workspace: &'a MemHost,
    roots: Vec<Root>,
    dirs: Vec<VPath>,
}

impl<'a> LoadHost<'a> {
    pub(in crate::evaluation) fn new(workspace: &'a MemHost, cfg: &mut Config) -> Result<Self> {
        // Root zero stays reserved for the submitted workspace. Diagnostics
        // use the same one-based, sorted root table as recording.
        let mut roots = workspace.roots().to_vec();
        let mut dirs = vec![VPath::root_dir(RootId(0))];
        for (name, mount) in &mut cfg.roots {
            let id = RootId(roots.len().try_into().map_err(|_| Failure::Reduce)?);
            roots.push(Root::new(id, RootKind::Mounted, name));
            dirs.push(std::mem::replace(&mut mount.host_root, VPath::root_dir(id)));
        }
        Ok(Self { workspace, roots, dirs })
    }

    pub(in crate::evaluation) fn physical(
        &self,
        path: &VPath,
    ) -> std::result::Result<VPath, HostError> {
        usize::try_from(path.root().0)
            .ok()
            .and_then(|i| self.dirs.get(i))
            .and_then(|dir| dir.join(path.rel()).ok())
            .ok_or_else(|| HostError::new(HostErrorKind::NoSuchRoot, path, "unknown mount"))
    }
}

impl Host for LoadHost<'_> {
    fn roots(&self) -> &[Root] {
        &self.roots
    }

    fn stat(&self, path: &VPath) -> std::result::Result<Option<Entry>, HostError> {
        self.workspace.stat(&self.physical(path)?)
    }

    fn read(&self, path: &VPath) -> std::result::Result<Option<Blob>, HostError> {
        self.workspace.read(&self.physical(path)?)
    }

    fn list(&self, path: &VPath) -> std::result::Result<Option<Vec<(String, Entry)>>, HostError> {
        self.workspace.list(&self.physical(path)?)
    }

    fn canonical(&self, path: &VPath) -> std::result::Result<Option<VPath>, HostError> {
        // Uploaded workspaces contain only files and directories, never links.
        Ok(self.stat(path)?.map(|_| path.clone()))
    }

    fn same_file(&self, a: &VPath, b: &VPath) -> std::result::Result<bool, HostError> {
        self.workspace.same_file(&self.physical(a)?, &self.physical(b)?)
    }
}
