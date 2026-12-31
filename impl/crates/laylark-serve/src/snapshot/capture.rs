//! Record filesystem answers, including platform spelling and negative lookups.
//! The replay host has no path back to the live filesystem.
use super::*;
use laylark_host::{Entry, Root};
use std::sync::Mutex;

const ENTRIES: usize = 100_000;
// I-01 error details can include native symlink targets.
fn redacted(mut e: HostError) -> HostError {
    e.detail.clear();
    e
}
type Listing = Vec<(String, Entry)>;
#[derive(Default)]
pub(crate) struct Frozen {
    roots: Vec<Root>,
    pub(super) files: BTreeMap<VPath, Blob>,
    aliases: BTreeMap<VPath, Option<VPath>>,
    identities: BTreeMap<(VPath, VPath), bool>,
    stats: BTreeMap<VPath, Option<Entry>>,
    lists: BTreeMap<VPath, Listing>,
}
impl Host for Frozen {
    fn roots(&self) -> &[Root] {
        &self.roots
    }
    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        Ok(self.stats.get(p).copied().flatten())
    }
    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        Ok(self.aliases.get(p).cloned().flatten())
    }
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        self.identities.get(&(a.clone(), b.clone())).copied().ok_or_else(|| invalid(a))
    }
    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        Ok(self.canonical(p)?.and_then(|real| self.files.get(&real).cloned()))
    }
    fn list(&self, p: &VPath) -> Result<Option<Listing>, HostError> {
        Ok(self.canonical(p)?.and_then(|real| self.lists.get(&real).cloned()))
    }
}

struct State {
    fs: FsHost,
    roots: Vec<PathBuf>,
    frozen: Frozen,
    bytes: u64,
    entries: usize,
}
pub(crate) struct Capture {
    public: Vec<Root>,
    state: Mutex<State>,
}
impl Capture {
    pub(super) fn new(fs: FsHost, roots: Vec<PathBuf>, planned: &[Root]) -> Self {
        // Descriptors are stable across W15 validation. The native
        // capability itself is granted only when its resolver is invoked.
        let public = fs
            .roots()
            .iter()
            .chain(planned)
            .map(|r| Root::new(r.id, r.kind, format!("grant_{}", r.id.0)))
            .collect();
        Self {
            public,
            state: Mutex::new(State {
                fs,
                roots,
                frozen: Frozen::default(),
                bytes: CAP,
                entries: ENTRIES,
            }),
        }
    }
    pub(crate) fn grant(&self, path: &VPath, dir: PathBuf) -> io::Result<()> {
        let mut s = self.state.lock().map_err(|_| io::Error::other("snapshot failed"))?;
        let root = self.public.get(path.root().0 as usize).ok_or(io::ErrorKind::InvalidData)?;
        if s.fs.add_root(root.kind, &dir).map_err(io_error)? != root.id {
            return Err(io::Error::other("unexpected grant order"));
        }
        s.roots.push(dir);
        Ok(())
    }
    pub(super) fn finish(self) -> io::Result<(Frozen, FsHost, Vec<PathBuf>)> {
        let mut s = self.state.into_inner().map_err(|_| io::Error::other("snapshot failed"))?;
        if s.roots.len() != self.public.len() {
            return Err(io::Error::other("incomplete root table"));
        }
        s.frozen.roots = self.public;
        Ok((s.frozen, s.fs, s.roots))
    }
}
fn listing(
    fs: &FsHost,
    roots: &[PathBuf],
    p: &VPath,
    remaining: &mut usize,
) -> Result<Listing, HostError> {
    let root = roots.get(p.root().0 as usize).ok_or_else(|| invalid(p))?;
    let path = p.segments().fold(root.clone(), |dir, name| dir.join(name));
    let dir = crate::files::root(&path).map_err(|_| invalid(p))?;
    let mut rows = Vec::new();
    for row in fs::read_dir(dir).map_err(|_| invalid(p))? {
        *remaining = remaining.checked_sub(1).ok_or_else(|| invalid(p))?;
        let name =
            row.map_err(|_| invalid(p))?.file_name().into_string().map_err(|_| invalid(p))?;
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let child = p.join(&name).map_err(|_| invalid(p))?;
        let entry = fs.stat(&child)?.ok_or_else(|| invalid(p))?;
        if entry == Entry::Link {
            return Err(invalid(&child));
        }
        rows.try_reserve(1).map_err(|_| invalid(p))?;
        rows.push((name, entry));
    }
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(rows)
}
impl Frozen {
    pub(super) fn relisted(&self, fs: &FsHost, roots: &[PathBuf]) -> bool {
        // A higher-priority candidate can appear, change target or become
        // a regular file. Ignore file sizes here: active digests cover edits.
        if self.identities.iter().any(|((a, b), same)| fs.same_file(a, b).ok() != Some(*same))
            || self.aliases.iter().any(|(p, real)| fs.canonical(p).ok().as_ref() != Some(real))
            || self.stats.iter().any(|(p, old)| match fs.stat(p) {
                Ok(now) => {
                    now.as_ref().map(std::mem::discriminant)
                        != old.as_ref().map(std::mem::discriminant)
                }
                Err(_) => true,
            })
        {
            return true;
        }
        let mut remaining = ENTRIES;
        self.lists.iter().any(|(p, old)| {
            let Ok(new) = listing(fs, roots, p, &mut remaining) else { return true };
            // Content changes are tracked by digest for active inputs only.
            old.len() != new.len()
                || old.iter().zip(new).any(|((a, x), (b, y))| {
                    *a != b || std::mem::discriminant(x) != std::mem::discriminant(&y)
                })
        })
    }
}
impl Host for Capture {
    fn roots(&self) -> &[Root] {
        &self.public
    }
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        let mut s = self.state.lock().map_err(|_| invalid(a))?;
        let key = (a.clone(), b.clone());
        if let Some(&answer) = s.frozen.identities.get(&key) {
            return Ok(answer);
        }
        let answer = s.fs.same_file(a, b).map_err(redacted)?;
        s.entries = s.entries.checked_sub(1).ok_or_else(|| invalid(a))?;
        s.frozen.identities.insert(key, answer);
        Ok(answer)
    }
    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        let mut s = self.state.lock().map_err(|_| invalid(p))?;
        if let Some(old) = s.frozen.stats.get(p) {
            return Ok(*old);
        }
        let entry = s.fs.stat(p).map_err(redacted)?;
        s.frozen.stats.insert(p.clone(), entry);
        Ok(entry)
    }
    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        let mut s = self.state.lock().map_err(|_| invalid(p))?;
        if let Some(old) = s.frozen.aliases.get(p) {
            return Ok(old.clone());
        }
        let real = s.fs.canonical(p).map_err(redacted)?;
        if let Some(path) = &real {
            s.frozen.aliases.insert(path.clone(), real.clone());
        }
        s.frozen.aliases.insert(p.clone(), real.clone());
        Ok(real)
    }
    fn list(&self, p: &VPath) -> Result<Option<Listing>, HostError> {
        let Some(real) = self.canonical(p)? else { return Ok(None) };
        let mut s = self.state.lock().map_err(|_| invalid(p))?;
        if let Some(rows) = s.frozen.lists.get(&real) {
            return Ok(Some(rows.clone()));
        }
        let State { fs, roots, entries, .. } = &mut *s;
        let rows = listing(fs, roots, &real, entries).map_err(redacted)?;
        s.frozen.lists.insert(real, rows.clone());
        Ok(Some(rows))
    }
    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        let Some(real) = self.canonical(p)? else { return Ok(None) };
        let mut s = self.state.lock().map_err(|_| invalid(p))?;
        if let Some(b) = s.frozen.files.get(&real) {
            return Ok(Some(b.clone()));
        }
        let data = disk(&s.fs, &real, s.bytes).map_err(redacted)?;
        s.bytes = s.bytes.checked_sub(data.len() as u64).ok_or_else(|| invalid(p))?;
        s.frozen.stats.entry(real.clone()).or_insert(Some(Entry::File { len: data.len() as u64 }));
        s.frozen.files.insert(real, data.clone());
        Ok(Some(data))
    }
}

fn remap_to_ext(sealed_count: u32, p: &VPath) -> Result<VPath, HostError> {
    let raw = p.root().0.checked_sub(sealed_count).ok_or_else(|| invalid(p))?;
    VPath::new(RootId(raw), p.rel()).map_err(|_| invalid(p))
}

fn remap_from_ext(sealed_count: u32, ext: VPath, orig: &VPath) -> Result<VPath, HostError> {
    let raw = ext.root().0.checked_add(sealed_count).ok_or_else(|| invalid(orig))?;
    VPath::new(RootId(raw), ext.rel()).map_err(|_| invalid(orig))
}

/// Composite host for workspace envelopes with externally mounted unbound slots or netlists:
/// sealed `RootId(0..sealed_count)` always read from immutable `MemHost`; external grants
/// `RootId(sealed_count..)` capture local disk reads into a `Frozen` host.
pub(crate) struct HybridCapture {
    sealed: laylark_host::MemHost,
    sealed_count: u32,
    external: Capture,
    public: Vec<Root>,
}

impl HybridCapture {
    pub(crate) fn new(
        sealed: laylark_host::MemHost,
        fs: FsHost,
        roots: Vec<PathBuf>,
    ) -> io::Result<Self> {
        let sealed_count = u32::try_from(sealed.roots().len())
            .map_err(|_| io::Error::other("envelope root table overflow"))?;
        let external = Capture::new(fs, roots, &[]);
        let mut public = sealed.roots().to_vec();
        for r in external.roots() {
            let shifted = r
                .id
                .0
                .checked_add(sealed_count)
                .ok_or_else(|| io::Error::other("envelope root table overflow"))?;
            public.push(Root::new(RootId(shifted), r.kind, format!("grant_{shifted}")));
        }
        Ok(Self { sealed, sealed_count, external, public })
    }

    pub(crate) fn finish(self) -> io::Result<(HybridFrozen, FsHost, Vec<PathBuf>)> {
        let (external, fs, roots) = self.external.finish()?;
        Ok((
            HybridFrozen {
                sealed: self.sealed,
                sealed_count: self.sealed_count,
                external,
                public: self.public,
            },
            fs,
            roots,
        ))
    }
}

impl Host for HybridCapture {
    fn roots(&self) -> &[Root] {
        &self.public
    }
    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.stat(p)
        } else {
            self.external.stat(&remap_to_ext(self.sealed_count, p)?)
        }
    }
    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.canonical(p)
        } else {
            self.external
                .canonical(&remap_to_ext(self.sealed_count, p)?)?
                .map(|r| remap_from_ext(self.sealed_count, r, p))
                .transpose()
        }
    }
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        match (a.root().0 < self.sealed_count, b.root().0 < self.sealed_count) {
            (true, true) => self.sealed.same_file(a, b),
            (false, false) => self
                .external
                .same_file(&remap_to_ext(self.sealed_count, a)?, &remap_to_ext(self.sealed_count, b)?),
            _ => Ok(false),
        }
    }
    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.read(p)
        } else {
            self.external.read(&remap_to_ext(self.sealed_count, p)?)
        }
    }
    fn list(&self, p: &VPath) -> Result<Option<Listing>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.list(p)
        } else {
            self.external.list(&remap_to_ext(self.sealed_count, p)?)
        }
    }
}

pub(crate) struct HybridFrozen {
    sealed: laylark_host::MemHost,
    sealed_count: u32,
    external: Frozen,
    public: Vec<Root>,
}

impl HybridFrozen {
    pub(crate) fn sealed_only(sealed: laylark_host::MemHost) -> Self {
        let sealed_count = sealed.roots().len() as u32;
        let public = sealed.roots().to_vec();
        Self { sealed, sealed_count, external: Frozen::default(), public }
    }
    pub(crate) fn sealed_count(&self) -> u32 {
        self.sealed_count
    }
    pub(crate) fn sealed(&self) -> &laylark_host::MemHost {
        &self.sealed
    }
}

impl Host for HybridFrozen {
    fn roots(&self) -> &[Root] {
        &self.public
    }
    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.stat(p)
        } else {
            self.external.stat(&remap_to_ext(self.sealed_count, p)?)
        }
    }
    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.canonical(p)
        } else {
            self.external
                .canonical(&remap_to_ext(self.sealed_count, p)?)?
                .map(|r| remap_from_ext(self.sealed_count, r, p))
                .transpose()
        }
    }
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        match (a.root().0 < self.sealed_count, b.root().0 < self.sealed_count) {
            (true, true) => self.sealed.same_file(a, b),
            (false, false) => self
                .external
                .same_file(&remap_to_ext(self.sealed_count, a)?, &remap_to_ext(self.sealed_count, b)?),
            _ => Ok(false),
        }
    }
    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.read(p)
        } else {
            self.external.read(&remap_to_ext(self.sealed_count, p)?)
        }
    }
    fn list(&self, p: &VPath) -> Result<Option<Listing>, HostError> {
        if p.root().0 < self.sealed_count {
            self.sealed.list(p)
        } else {
            self.external.list(&remap_to_ext(self.sealed_count, p)?)
        }
    }
}
