//! I-11 sees only logical paths, even in adapter diagnostics and late
//! expression errors. Each logical netlist gets its own virtual root. Its
//! search directories are named netlist_0, netlist_1, ... . Keep the same
//! Snapshots instance so aliases across logical names share their first read.
use super::*;
use laylark_diag::RootId;
use laylark_host::{Blob, Entry, Host, HostError, HostErrorKind, Root, RootKind};
use std::sync::{Mutex, OnceLock};

type Io<T> = std::result::Result<T, HostError>;

#[derive(Default)]
struct Lookups {
    resolved: BTreeMap<VPath, nl::FileId>,
    failed: Option<nl::FileId>,
    last_miss: Option<nl::FileId>,
}

impl Lookups {
    fn miss(&mut self, id: nl::FileId) {
        // I-11 tries the including directory, then grants 0..N in order.
        // Grant zero starts a search. Its immediately preceding miss, if
        // any, is the include site. A hit cancels this candidate, even if
        // later grants miss and the cache skips Host::read.
        if id.0 == 0 {
            self.failed = Some(self.last_miss.take().unwrap_or_else(|| id.clone()));
        }
        self.last_miss = Some(id);
    }
}

pub(super) struct Grants<'a> {
    host: &'a dyn Host,
    roots: Vec<Root>,
    dirs: Vec<OnceLock<Vec<VPath>>>,
    lookups: Mutex<Lookups>,
}

fn denied(path: &VPath) -> HostError {
    HostError::new(HostErrorKind::Escapes, path, "outside authorized netlist root")
}

impl<'a> Grants<'a> {
    pub(super) fn new(host: &'a dyn Host, nets: &[(String, NetInput)]) -> Result<Self> {
        let roots = nets
            .iter()
            .enumerate()
            .map(|(i, (name, _))| {
                Ok(Root::new(
                    RootId(i.try_into().map_err(|_| limit("memory"))?),
                    RootKind::NetlistSearch,
                    name,
                ))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            host,
            roots,
            dirs: (0..nets.len()).map(|_| OnceLock::new()).collect(),
            lookups: Mutex::default(),
        })
    }
    pub(super) fn mount(&self, logical: usize, dirs: Vec<VPath>) -> Result<Vec<VPath>> {
        let paths = (0..dirs.len())
            .map(|i| {
                VPath::new(self.roots[logical].id, &format!("netlist_{i}")).map_err(|_| invalid())
            })
            .collect::<Result<_>>()?;
        self.dirs[logical].set(dirs).map_err(|_| invalid())?;
        *self.lookups.lock().map_err(|_| invalid())? = Lookups::default();
        Ok(paths)
    }
    fn path(&self, p: &VPath) -> Io<(&VPath, usize, VPath)> {
        let (slot, rel) = p.rel().split_once('/').unwrap_or((p.rel(), ""));
        let i = slot
            .strip_prefix("netlist_")
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| denied(p))?;
        let dir = self
            .dirs
            .get(p.root().0 as usize)
            .and_then(OnceLock::get)
            .and_then(|dirs| dirs.get(i))
            .ok_or_else(|| denied(p))?;
        Ok((dir, i, dir.join(rel).map_err(|_| denied(p))?))
    }
    fn relative(&self, p: &VPath, real: &VPath) -> Io<(VPath, nl::FileId)> {
        let (dir, i, _) = self.path(p)?;
        if real.touches_git() || !real.starts_with(dir) {
            return Err(denied(p));
        }
        let rel = real.rel()[dir.rel().len()..].trim_start_matches('/');
        let base = VPath::new(p.root(), &format!("netlist_{i}")).map_err(|_| denied(p))?;
        Ok((base.join(rel).map_err(|_| denied(p))?, (i, rel.into())))
    }
    // The diagnostic location points at the include site, not its target.
    // Match the full canonical locator, even if its filename itself contains
    // " in netlist_N/". Prefer the longest matching resolved suffix.
    pub(super) fn section_argument<'m>(&self, tail: &'m str) -> Option<&'m str> {
        self.lookups
            .lock()
            .ok()?
            .resolved
            .values()
            .filter_map(|(index, path)| {
                tail.strip_suffix(path.as_str())?.strip_suffix(&format!(" in netlist_{index}/"))
            })
            .min_by_key(|section| section.len())
    }
    /// Preserve this logical input's partial inventory, including files
    /// already in the first-read cache under another grant or spelling.
    pub(super) fn inventory(&self, snapshots: &nl::Snapshots<'_>, diagnostic: &V) -> Result<V> {
        let log = self.lookups.lock().map_err(|_| invalid())?;
        let mut files = BTreeMap::new();
        // Snapshots::reads has exactly one row per physical file. Prefer
        // the actual first read. For an alias cached under a prior logical
        // name, select the first matching grant in this input's search list.
        for (original, md5) in snapshots.reads() {
            let id = log.resolved.get(original).or_else(|| {
                log.resolved
                    .iter()
                    .filter_map(|(lookup, id)| {
                        (self.same_file(original, lookup) == Ok(true)).then_some(id)
                    })
                    .min()
            });
            if let Some(id) = id {
                files.insert(
                    id.clone(),
                    obj([
                        ("root_index", int(id.0)),
                        ("rel_path", text(&id.1)),
                        ("md5", text(hex(&md5.bytes())?)),
                    ]),
                );
            }
        }
        if let Some(id) = &log.failed
            && !id.1.is_empty()
        {
            files.entry(id.clone()).or_insert_with(|| {
                obj([
                    ("root_index", int(id.0)),
                    ("rel_path", text(&id.1)),
                    ("md5", text("read_failed")),
                    ("diagnostic", diagnostic.clone()),
                ])
            });
        }
        Ok(arr(files.into_values()))
    }
}

fn clean(p: &VPath, e: HostError) -> HostError {
    HostError::new(e.kind, p, "netlist lookup failed")
}

impl Host for Grants<'_> {
    fn roots(&self) -> &[Root] {
        &self.roots
    }
    fn stat(&self, p: &VPath) -> Io<Option<Entry>> {
        let entry = self.host.stat(&self.path(p)?.2).map_err(|e| clean(p, e))?;
        if matches!(entry, Some(Entry::Link)) {
            // I-11 checks stat after a miss to diagnose a dangling link.
            let mut log = self.lookups.lock().map_err(|_| denied(p))?;
            log.failed = log.last_miss.take();
        }
        Ok(entry)
    }
    fn canonical(&self, p: &VPath) -> Io<Option<VPath>> {
        Ok(self.resolve_entry(p)?.map(|(real, _)| real))
    }
    fn resolve_entry(&self, p: &VPath) -> Io<Option<(VPath, Entry)>> {
        let (_, _, lookup) = self.path(p)?;
        let mut log = self.lookups.lock().map_err(|_| denied(p))?;
        let candidate = self.relative(p, &lookup)?.1;
        let resolved = self.host.resolve_entry(&lookup).map_err(|e| {
            log.failed = Some(candidate.clone());
            clean(p, e)
        })?;
        let Some((real, entry)) = resolved else {
            log.miss(candidate);
            return Ok(None);
        };
        log.last_miss = None;
        log.failed = Some(candidate);
        let (logical, id) = self.relative(p, &real)?;
        if matches!(entry, Entry::File { .. }) {
            log.resolved.insert(p.clone(), id);
            log.failed = None;
        } else if id.1.is_empty() {
            log.failed = None;
        }
        Ok(Some((logical, entry)))
    }
    fn read(&self, p: &VPath) -> Io<Option<Blob>> {
        let data = self.host.read(&self.path(p)?.2).map_err(|e| clean(p, e));
        let mut log = self.lookups.lock().map_err(|_| denied(p))?;
        log.failed = if matches!(data, Ok(Some(_))) { None } else { log.resolved.get(p).cloned() };
        data
    }
    fn same_file(&self, a: &VPath, b: &VPath) -> Io<bool> {
        self.host.same_file(&self.path(a)?.2, &self.path(b)?.2).map_err(|e| clean(a, e))
    }
    fn list(&self, p: &VPath) -> Io<Option<Vec<(String, Entry)>>> {
        self.host.list(&self.path(p)?.2).map_err(|e| clean(p, e))
    }
}
