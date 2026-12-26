//! Fresh native roots, bounded directory enumeration, one snapshot per physical input.
use super::*;
use crate::import::mounts;
use laylark_host::{Blob, Entry, Host, HostError, HostErrorKind, Root, RootKind, VPath};
use laylark_host_fs::FsHost;
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

#[derive(Default)]
struct Grants {
    host: FsHost,
    // Retain native spelling separately. Root.name is a display string.
    dirs: Vec<(String, PathBuf)>,
}

struct State {
    remaining: usize,
    bytes: u64,
    exhausted: bool,
    files: BTreeMap<VPath, Blob>,
    lists: BTreeMap<VPath, Vec<(String, Entry)>>,
}
pub(super) struct Inputs {
    grants: Mutex<Grants>,
    roots: Vec<Root>,
    base: PathBuf,
    state: Mutex<State>,
}
fn io(p: &VPath) -> HostError {
    HostError::new(HostErrorKind::Io, p, "cannot snapshot input")
}
fn cap(p: &VPath, s: &mut State) -> HostError {
    s.exhausted = true;
    io(p)
}

impl Inputs {
    pub(super) fn new(doc: &config::Document) -> Self {
        // Plan the root kinds in the traversal order of I-10a. No path
        // resolution until W15 requests each directory, including step 6.
        let mut roots = Vec::new();
        let mut reserve = |kind, name: &str| {
            let id = laylark_host::RootId(
                u32::try_from(roots.len()).expect("I-05 bounds the node count"),
            );
            roots.push(Root::new(id, kind, name));
        };
        if let Some(rows) = doc.fields.get("roots").and_then(Value::as_object) {
            for name in rows.keys() {
                reserve(RootKind::Mounted, name);
            }
        }
        for _ in array(&doc.fields, "gds_search_paths") {
            reserve(RootKind::GdsSearch, "");
        }
        if let Some(rows) = doc.fields.get("netlist_map").and_then(Value::as_object) {
            for row in rows.values() {
                for _ in row.get("roots").and_then(Value::as_array).unwrap_or_default() {
                    reserve(RootKind::NetlistSearch, "");
                }
            }
        }
        Self {
            grants: Mutex::new(Grants::default()),
            roots,
            base: doc.base.clone(),
            state: Mutex::new(State {
                remaining: mounts::MAX_ENTRIES,
                bytes: DEFAULT_BYTES,
                exhausted: false,
                files: BTreeMap::new(),
                lists: BTreeMap::new(),
            }),
        }
    }
    pub(super) fn grant(&self, name: &str) -> Option<VPath> {
        let dir = laylark_serve::resolve_grant(&self.base.join(config::validate_path(name).ok()?))
            .ok()?;
        let mut grants = self.grants.lock().ok()?;
        let kind = self.roots.get(grants.dirs.len()).map_or(RootKind::Other, |r| r.kind);
        let id = grants.host.add_root(kind, &dir).ok()?;
        grants.dirs.push((name.into(), dir));
        Some(VPath::root_dir(id))
    }
    pub(super) fn captured(
        &self,
    ) -> Result<impl FnMut(&str) -> Result<VPath, Failure> + '_, Failure> {
        let grants = self.grants.lock().map_err(|_| Failure::usage("directory state"))?;
        let mut roots = self.roots.iter().enumerate();
        Ok(move |name: &str| {
            let (i, root) = roots.next().ok_or_else(|| Failure::usage("missing captured grant"))?;
            if grants.dirs.get(i).is_none_or(|(s, _)| s != name) {
                return Err(Failure::usage("configured grant order changed"));
            }
            Ok(VPath::root_dir(root.id))
        })
    }
    fn grants(&self, p: &VPath) -> Result<std::sync::MutexGuard<'_, Grants>, HostError> {
        self.grants.lock().map_err(|_| io(p))
    }
    fn native(&self, p: &VPath) -> Result<PathBuf, HostError> {
        let grants = self.grants(p)?;
        let (_, dir) = grants.dirs.get(p.root().0 as usize).ok_or_else(|| io(p))?;
        Ok(dir.join(p.rel()))
    }
    pub(super) fn finish(&self, outputs: &mut paths::Outputs) -> Result<(), Failure> {
        let state = self.state.lock().map_err(|_| Failure::usage("snapshot state"))?;
        if state.exhausted {
            return Err(Failure::new(ExitCode::ResourceAbort, "input snapshot limit exceeded"));
        }
        for p in state.files.keys() {
            outputs.protect_path(mounts::folded(
                self.native(p).map_err(|e| Failure::usage(e.to_string()))?,
            ))?;
        }
        Ok(())
    }

    pub(super) fn snapshot_files(&self) -> Result<Vec<manifest::SnapshotFile>, Failure> {
        let state = self.state.lock().map_err(|_| Failure::usage("snapshot state"))?;
        let mut out = Vec::with_capacity(state.files.len());
        for (vpath, blob) in &state.files {
            let ord = vpath.root().0 as usize;
            let (root_kind, root_name) = match self.roots.get(ord) {
                Some(r) => (r.kind, r.name.clone()),
                None => (RootKind::Other, String::new()),
            };
            out.push(manifest::SnapshotFile {
                root_ordinal: ord,
                root_kind,
                root_name,
                rel_path: vpath.rel().to_owned(),
                blob: blob.clone(),
            });
        }
        Ok(out)
    }
}
impl Host for Inputs {
    fn roots(&self) -> &[Root] {
        &self.roots
    }
    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        self.grants(p)?.host.stat(p)
    }
    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        self.grants(p)?.host.canonical(p)
    }
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        self.grants(a)?.host.same_file(a, b)
    }
    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        let Some(real) = self.canonical(p)? else { return Ok(None) };
        let mut state = self.state.lock().map_err(|_| io(p))?;
        if let Some(data) = state.files.get(&real) {
            return Ok(Some(data.clone()));
        }
        let Some(Entry::File { len }) = self.stat(&real)? else {
            return Err(HostError::new(HostErrorKind::NotAFile, p, "expected file"));
        };
        state.bytes = state.bytes.checked_sub(len).ok_or_else(|| cap(p, &mut state))?;
        let data = self
            .grants(p)?
            .host
            .read_range(&real, 0, len.saturating_add(1))?
            .ok_or_else(|| io(p))?;
        if data.len() as u64 != len {
            return Err(io(p));
        }
        state.files.insert(real, data.clone());
        Ok(Some(data))
    }
    fn list(&self, p: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        let Some(real) = self.canonical(p)? else { return Ok(None) };
        let mut state = self.state.lock().map_err(|_| io(p))?;
        if let Some(rows) = state.lists.get(&real) {
            return Ok(Some(rows.clone()));
        }
        let mut names = mounts::names(&self.native(&real)?, &mut state.remaining)
            .map_err(|e| if e.is_limit() { cap(p, &mut state) } else { io(p) })?;
        names.sort_unstable();
        let mut rows = Vec::new();
        rows.try_reserve(names.len()).map_err(|_| cap(p, &mut state))?;
        for name in names {
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let child = real.join(&name).map_err(|_| io(p))?;
            let entry = self.stat(&child)?.ok_or_else(|| io(p))?;
            rows.push((name, entry));
        }
        state.lists.insert(real, rows.clone());
        Ok(Some(rows))
    }
}
