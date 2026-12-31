//! Fresh native roots, bounded directory enumeration, one snapshot per physical input.
use super::*;
use crate::import::mounts;
use laylark_evidence::Md5State;
use laylark_host::{
    Blob, Entry, FileSnapshot, Host, HostError, HostErrorKind, Root, RootKind, VPath,
};
use laylark_host_fs::FsHost;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const SPILL_COPY_CHUNK: usize = 4 << 20;
const MIN_INLINE_CAP: u64 = 1 << 20;
const MAX_INLINE_CAP: u64 = 16 << 20;

static SPILL_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Grants {
    host: FsHost,
    // Retain native spelling separately. Root.name is a display string.
    dirs: Vec<(String, PathBuf)>,
}

struct InlineSnapshot {
    bytes: Blob,
    md5_hex: OnceLock<String>,
    sha256: OnceLock<String>,
}

impl InlineSnapshot {
    fn new(bytes: Blob) -> Self {
        Self { bytes, md5_hex: OnceLock::new(), sha256: OnceLock::new() }
    }

    fn blob(&self) -> Blob {
        self.bytes.clone()
    }

    fn sha256_hex(&self) -> &str {
        self.sha256.get_or_init(|| sha256::sha256_hex(&self.bytes))
    }
}

impl FileSnapshot for InlineSnapshot {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, HostError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let Ok(start) = usize::try_from(offset) else {
            return Ok(0);
        };
        if start >= self.bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.bytes.len() - start);
        buf[..n].copy_from_slice(&self.bytes[start..start + n]);
        Ok(n)
    }

    fn as_slice(&self) -> Option<&[u8]> {
        Some(&self.bytes)
    }

    fn as_blob(&self) -> Option<Blob> {
        Some(self.bytes.clone())
    }

    fn md5_hex(&self) -> Option<&str> {
        let hex = self.md5_hex.get_or_init(|| {
            let mut state = Md5State::new().expect("MD5 state");
            state.update(&self.bytes).expect("MD5 update");
            let digest = state.finish().expect("MD5 finish");
            let mut out = String::with_capacity(32);
            digest.write_hex(&mut out).expect("MD5 hex");
            out
        });
        Some(hex.as_str())
    }
}

/// Immutable temporary file snapshot of a large input (e.g. > inline_cap external GDS).
///
/// Keeps zero persistent OS file handles open: each `read_at` opens, seeks, reads, and
/// closes immediately, and `Drop` unlinks the temporary file deterministically.
struct SpilledInputSnapshot {
    vpath: VPath,
    path: PathBuf,
    len: u64,
    md5_hex: String,
    cached_blob: OnceLock<Blob>,
}

impl Drop for SpilledInputSnapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl FileSnapshot for SpilledInputSnapshot {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, HostError> {
        if offset >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let want = usize::try_from((self.len - offset).min(buf.len() as u64)).unwrap_or(buf.len());
        let mut file = File::open(&self.path).map_err(|_| io_err(&self.vpath))?;
        file.seek(SeekFrom::Start(offset)).map_err(|_| io_err(&self.vpath))?;
        let mut filled = 0usize;
        while filled < want {
            match file.read(&mut buf[filled..want]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(io_err(&self.vpath)),
            }
        }
        Ok(filled)
    }

    fn md5_hex(&self) -> Option<&str> {
        Some(&self.md5_hex)
    }
}

struct UnlinkOnDrop(Option<PathBuf>);

impl UnlinkOnDrop {
    fn disarm(&mut self) -> PathBuf {
        self.0.take().expect("spill file path")
    }
}

impl Drop for UnlinkOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

enum CachedInput {
    Inline(Arc<InlineSnapshot>),
    Spilled { snapshot: Arc<SpilledInputSnapshot>, sha256: String, blob_charged: bool },
}

impl CachedInput {
    fn len(&self) -> u64 {
        match self {
            Self::Inline(s) => s.len(),
            Self::Spilled { snapshot, .. } => snapshot.len(),
        }
    }

    fn snapshot(&self) -> Arc<dyn FileSnapshot> {
        match self {
            Self::Inline(s) => s.clone(),
            Self::Spilled { snapshot, .. } => snapshot.clone(),
        }
    }

    fn sha256_hex(&self) -> String {
        match self {
            Self::Inline(s) => s.sha256_hex().to_owned(),
            Self::Spilled { sha256, .. } => sha256.clone(),
        }
    }
}

struct State {
    remaining: usize,
    bytes: u64,
    spill_bytes_used: u64,
    exhausted: bool,
    files: BTreeMap<VPath, CachedInput>,
    aliases: BTreeMap<VPath, VPath>,
    lists: BTreeMap<VPath, Vec<(String, Entry)>>,
}

pub(super) struct Inputs {
    grants: Mutex<Grants>,
    roots: Vec<Root>,
    base: PathBuf,
    inline_cap: u64,
    spill_cfg: laylark_eval::SpillConfig,
    state: Mutex<State>,
}

fn io_err(p: &VPath) -> HostError {
    HostError::new(HostErrorKind::Io, p, "cannot snapshot input")
}

fn cap(p: &VPath, s: &mut State) -> HostError {
    s.exhausted = true;
    io_err(p)
}

fn create_spill_file(dir: Option<&Path>, p: &VPath) -> Result<(File, PathBuf), HostError> {
    let base = match dir {
        Some(d) => {
            fs::create_dir_all(d).map_err(|_| io_err(p))?;
            d.to_path_buf()
        }
        None => std::env::temp_dir(),
    };
    let pid = std::process::id();
    for _ in 0..32 {
        let seq = SPILL_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let path = base.join(format!("laylark-input-{pid}-{seq}-{nanos}.bin"));
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(io_err(p)),
        }
    }
    Err(io_err(p))
}

impl Inputs {
    pub(super) fn new(
        doc: &config::Document,
        memory_bytes: u64,
        spill_cfg: laylark_eval::SpillConfig,
    ) -> Self {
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
        let inline_cap = (memory_bytes / 64).clamp(MIN_INLINE_CAP, MAX_INLINE_CAP);
        Self {
            grants: Mutex::new(Grants::default()),
            roots,
            base: doc.base.clone(),
            inline_cap,
            spill_cfg,
            state: Mutex::new(State {
                remaining: mounts::MAX_ENTRIES,
                bytes: memory_bytes.max(DEFAULT_BYTES),
                spill_bytes_used: 0,
                exhausted: false,
                files: BTreeMap::new(),
                aliases: BTreeMap::new(),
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
        self.grants.lock().map_err(|_| io_err(p))
    }

    fn native(&self, p: &VPath) -> Result<PathBuf, HostError> {
        let grants = self.grants(p)?;
        let (_, dir) = grants.dirs.get(p.root().0 as usize).ok_or_else(|| io_err(p))?;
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
        for (vpath, cached) in &state.files {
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
                len: cached.len(),
                sha256: cached.sha256_hex(),
            });
        }
        Ok(out)
    }

    fn capture_inline(
        &self,
        p: &VPath,
        real: &VPath,
        len: u64,
        state: &mut State,
    ) -> Result<Arc<InlineSnapshot>, HostError> {
        state.bytes = state.bytes.checked_sub(len).ok_or_else(|| cap(p, state))?;
        let data = self
            .grants(p)?
            .host
            .read_range(real, 0, len.saturating_add(1))?
            .ok_or_else(|| io_err(p))?;
        if data.len() as u64 != len {
            return Err(io_err(p));
        }
        let snap = Arc::new(InlineSnapshot::new(data));
        state.files.insert(real.clone(), CachedInput::Inline(snap.clone()));
        state.aliases.insert(p.clone(), real.clone());
        state.aliases.insert(real.clone(), real.clone());
        Ok(snap)
    }

    fn capture_spilled(
        &self,
        p: &VPath,
        real: &VPath,
        len: u64,
        state: &mut State,
    ) -> Result<Arc<SpilledInputSnapshot>, HostError> {
        let budget = self.spill_cfg.max_disk_bytes.saturating_sub(state.spill_bytes_used);
        if len > budget {
            return Err(cap(p, state));
        }
        let native_path = self.native(real)?;
        let mut src = File::open(&native_path).map_err(|_| io_err(p))?;
        // Declare unlink guard BEFORE `dst` so any early `?` return drops/closes `dst`
        // first before unlinking (required for deterministic cleanup on Windows).
        let mut guard = UnlinkOnDrop(None);
        let (mut dst, spill_path) = create_spill_file(self.spill_cfg.dir.as_deref(), p)?;
        guard.0 = Some(spill_path);
        let mut buf = vec![0u8; SPILL_COPY_CHUNK];
        let mut md5 = Md5State::new().map_err(|_| io_err(p))?;
        let mut sha = sha256::Sha256::new();
        let mut copied = 0u64;
        loop {
            let n = match src.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(io_err(p)),
            };
            let next = copied.saturating_add(n as u64);
            if next > budget {
                return Err(cap(p, state));
            }
            dst.write_all(&buf[..n]).map_err(|_| io_err(p))?;
            md5.update(&buf[..n]).map_err(|_| io_err(p))?;
            sha.update(&buf[..n]);
            copied = next;
        }
        dst.flush().map_err(|_| io_err(p))?;
        drop(dst);
        drop(src);
        if copied != len {
            return Err(io_err(p));
        }
        let digest = md5.finish().map_err(|_| io_err(p))?;
        let mut md5_hex = String::with_capacity(32);
        digest.write_hex(&mut md5_hex).map_err(|_| io_err(p))?;
        let sha256 = sha.finish_hex();
        let path = guard.disarm();
        let snap = Arc::new(SpilledInputSnapshot {
            vpath: real.clone(),
            path,
            len: copied,
            md5_hex,
            cached_blob: OnceLock::new(),
        });
        state.spill_bytes_used = state.spill_bytes_used.saturating_add(copied);
        state.files.insert(
            real.clone(),
            CachedInput::Spilled { snapshot: snap.clone(), sha256, blob_charged: false },
        );
        state.aliases.insert(p.clone(), real.clone());
        state.aliases.insert(real.clone(), real.clone());
        Ok(snap)
    }
}

impl Host for Inputs {
    fn roots(&self) -> &[Root] {
        &self.roots
    }

    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        // Canonical snapshotted regular files preserve their immutable §12.1.4 length
        // even if the source file on disk is modified or removed later in the same run.
        if let Some(cached) = self.state.lock().map_err(|_| io_err(p))?.files.get(p) {
            return Ok(Some(Entry::File { len: cached.len() }));
        }
        let entry = self.grants(p)?.host.stat(p)?;
        // Preserve leaf symlink `Entry::Link` (I-01); for regular files or paths whose target
        // was deleted/replaced after capture, return the frozen snapshot length if aliased.
        if matches!(entry, Some(Entry::File { .. }) | None) {
            let state = self.state.lock().map_err(|_| io_err(p))?;
            if let Some(real) = state.aliases.get(p)
                && let Some(cached) = state.files.get(real)
            {
                return Ok(Some(Entry::File { len: cached.len() }));
            }
        }
        Ok(entry)
    }

    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        {
            let state = self.state.lock().map_err(|_| io_err(p))?;
            if state.files.contains_key(p) {
                return Ok(Some(p.clone()));
            }
            if let Some(real) = state.aliases.get(p)
                && state.files.contains_key(real)
            {
                return Ok(Some(real.clone()));
            }
        }
        let resolved = self.grants(p)?.host.canonical(p)?;
        if let Some(real) = &resolved {
            let mut state = self.state.lock().map_err(|_| io_err(p))?;
            state.aliases.insert(p.clone(), real.clone());
        }
        Ok(resolved)
    }

    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        self.grants(a)?.host.same_file(a, b)
    }

    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        let Some(real) = self.canonical(p)? else { return Ok(None) };
        let spilled_to_load = {
            let mut state = self.state.lock().map_err(|_| io_err(p))?;
            let action = match state.files.get(&real) {
                Some(CachedInput::Inline(s)) => {
                    let blob = s.blob();
                    state.aliases.insert(p.clone(), real.clone());
                    return Ok(Some(blob));
                }
                Some(CachedInput::Spilled { snapshot, blob_charged, .. }) => {
                    if let Some(blob) = snapshot.cached_blob.get() {
                        let blob = blob.clone();
                        state.aliases.insert(p.clone(), real.clone());
                        return Ok(Some(blob));
                    }
                    Some((snapshot.clone(), !*blob_charged))
                }
                None => None,
            };
            if let Some((snap, needs_charge)) = action {
                state.aliases.insert(p.clone(), real.clone());
                if needs_charge {
                    let len = snap.len();
                    state.bytes = state.bytes.checked_sub(len).ok_or_else(|| cap(p, &mut state))?;
                    if let Some(CachedInput::Spilled { blob_charged, .. }) =
                        state.files.get_mut(&real)
                    {
                        *blob_charged = true;
                    }
                }
                snap
            } else {
                let Some(Entry::File { len }) = self.grants(p)?.host.stat(&real)? else {
                    return Err(HostError::new(HostErrorKind::NotAFile, p, "expected file"));
                };
                let snap = self.capture_inline(p, &real, len, &mut state)?;
                return Ok(Some(snap.blob()));
            }
        };
        if let Some(blob) = spilled_to_load.cached_blob.get() {
            return Ok(Some(blob.clone()));
        }
        let len = spilled_to_load.len();
        let cap_len = usize::try_from(len).map_err(|_| io_err(p))?;
        let mut out = vec![0u8; cap_len];
        let mut off = 0usize;
        while off < cap_len {
            let n = spilled_to_load.read_at(off as u64, &mut out[off..])?;
            if n == 0 {
                return Err(io_err(p));
            }
            off += n;
        }
        let blob: Blob = out.into();
        let _ = spilled_to_load.cached_blob.set(blob.clone());
        Ok(Some(blob))
    }

    fn read_range(&self, p: &VPath, offset: u64, len: u64) -> Result<Option<Blob>, HostError> {
        let Some(snap) = self.snapshot(p)? else { return Ok(None) };
        let total = snap.len();
        if len == 0 || offset >= total {
            return Ok(Some(Blob::from([])));
        }
        let want = usize::try_from(len.min(total - offset)).map_err(|_| io_err(p))?;
        let mut buf = vec![0u8; want];
        let mut filled = 0usize;
        while filled < want {
            let n = snap.read_at(offset + filled as u64, &mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok(Some(buf.into()))
    }

    fn snapshot(&self, p: &VPath) -> Result<Option<Arc<dyn FileSnapshot>>, HostError> {
        let Some(real) = self.canonical(p)? else { return Ok(None) };
        let mut state = self.state.lock().map_err(|_| io_err(p))?;
        if let Some(existing) = state.files.get(&real) {
            let snap = existing.snapshot();
            state.aliases.insert(p.clone(), real.clone());
            return Ok(Some(snap));
        }
        let Some(Entry::File { len }) = self.grants(p)?.host.stat(&real)? else {
            return Err(HostError::new(HostErrorKind::NotAFile, p, "expected file"));
        };
        if !self.spill_cfg.is_enabled() || len <= self.inline_cap {
            let snap = self.capture_inline(p, &real, len, &mut state)?;
            Ok(Some(snap))
        } else {
            let snap = self.capture_spilled(p, &real, len, &mut state)?;
            Ok(Some(snap))
        }
    }

    fn spills_snapshot(&self, len: u64) -> bool {
        self.spill_cfg.is_enabled() && len > self.inline_cap
    }

    fn list(&self, p: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        let Some(real) = self.canonical(p)? else { return Ok(None) };
        let mut state = self.state.lock().map_err(|_| io_err(p))?;
        if let Some(rows) = state.lists.get(&real) {
            return Ok(Some(rows.clone()));
        }
        let mut names = mounts::names(&self.native(&real)?, &mut state.remaining)
            .map_err(|e| if e.is_limit() { cap(p, &mut state) } else { io_err(p) })?;
        names.sort_unstable();
        let mut rows = Vec::new();
        rows.try_reserve(names.len()).map_err(|_| cap(p, &mut state))?;
        for name in names {
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let child = real.join(&name).map_err(|_| io_err(p))?;
            let entry = if let Some(cached) = state.files.get(&child) {
                Entry::File { len: cached.len() }
            } else {
                self.grants(p)?.host.stat(&child)?.ok_or_else(|| io_err(p))?
            };
            rows.push((name, entry));
        }
        state.lists.insert(real, rows.clone());
        Ok(Some(rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_evidence::Object;
    use std::sync::atomic::AtomicUsize;

    fn temp_case_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "laylark-host-test-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn dummy_doc(base: PathBuf) -> config::Document {
        config::Document {
            base,
            bytes: Vec::new(),
            fields: Object::new(),
            source: config::Source::Document,
            input_dirs: Default::default(),
            can_replace_report: true,
            viewer: Default::default(),
        }
    }

    #[test]
    fn spilled_input_snapshot_immutability_and_cleanup() {
        let dir = temp_case_dir("immut");
        let root_dir = dir.join("root");
        let spill_dir = dir.join("spill");
        fs::create_dir_all(&root_dir).unwrap();
        fs::create_dir_all(&spill_dir).unwrap();

        let original_len = (1536 * 1024usize) + 17; // 1.5 MiB + 17 B (> 1 MiB inline_cap)
        let original: Vec<u8> = (0..original_len).map(|i| ((i * 31 + 7) & 0xff) as u8).collect();
        let file_path = root_dir.join("macro.gds");
        fs::write(&file_path, &original).unwrap();

        let expected_sha = sha256::sha256_hex(&original);
        let mut md5 = Md5State::new().unwrap();
        md5.update(&original).unwrap();
        let mut expected_md5 = String::new();
        md5.finish().unwrap().write_hex(&mut expected_md5).unwrap();

        let memory_bytes = 64 << 20; // inline_cap = 1 MiB
        let spill_cfg =
            laylark_eval::SpillConfig::for_memory_budget(memory_bytes, Some(spill_dir.clone()));
        let inputs = Inputs::new(&dummy_doc(dir.clone()), memory_bytes, spill_cfg);
        let root_vp = inputs.grant("root").expect("grant root");
        let vp = root_vp.join("macro.gds").unwrap();

        let snap = inputs.snapshot(&vp).unwrap().expect("snapshot present");
        assert!(snap.as_slice().is_none(), "file > inline_cap must spill to disk");
        assert!(snap.as_blob().is_none());
        assert_eq!(snap.len(), original_len as u64);
        assert_eq!(snap.md5_hex(), Some(expected_md5.as_str()));

        // Verify positional range read matches original bytes.
        let slice_range = inputs.read_range(&vp, 123_456, 4096).unwrap().unwrap();
        assert_eq!(slice_range.as_ref(), &original[123_456..123_456 + 4096]);

        // §12.1.4 immutability: mutate the source file on disk mid-run!
        fs::write(&file_path, b"MODIFIED_AFTER_FIRST_READ").unwrap();

        // Subsequent stat, snapshot, read_range, and manifest snapshot_files must reflect first read.
        assert_eq!(inputs.stat(&vp).unwrap(), Some(Entry::File { len: original_len as u64 }));
        let snap2 = inputs.snapshot(&vp).unwrap().expect("second snapshot");
        assert_eq!(snap2.len(), original_len as u64);
        assert_eq!(snap2.md5_hex(), Some(expected_md5.as_str()));
        let mut probe = vec![0u8; 256];
        assert_eq!(snap2.read_at(0, &mut probe).unwrap(), 256);
        assert_eq!(&probe[..], &original[..256]);
        let files = match inputs.snapshot_files() {
            Ok(files) => files,
            Err(_) => panic!("snapshot_files failed"),
        };
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].len, original_len as u64);
        assert_eq!(files[0].sha256, expected_sha);

        // Dropping all handles must remove temporary spill files deterministically.
        drop(snap2);
        drop(snap);
        drop(inputs);
        assert_eq!(fs::read_dir(&spill_dir).unwrap().count(), 0, "leftover spill files found");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn spilled_input_disk_cap_aborts_and_unlinks() {
        let dir = temp_case_dir("diskcap");
        let root_dir = dir.join("root");
        let spill_dir = dir.join("spill");
        fs::create_dir_all(&root_dir).unwrap();
        fs::create_dir_all(&spill_dir).unwrap();

        let payload = vec![0x5a_u8; 1536 * 1024]; // 1.5 MiB
        fs::write(root_dir.join("big.gds"), &payload).unwrap();

        let memory_bytes = 64 << 20; // inline_cap = 1 MiB
        let mut spill_cfg =
            laylark_eval::SpillConfig::for_memory_budget(memory_bytes, Some(spill_dir.clone()));
        spill_cfg.max_disk_bytes = 512 * 1024; // 512 KiB < 1.5 MiB

        let inputs = Inputs::new(&dummy_doc(dir.clone()), memory_bytes, spill_cfg);
        let root_vp = inputs.grant("root").expect("grant root");
        let vp = root_vp.join("big.gds").unwrap();
        assert!(inputs.snapshot(&vp).is_err());

        let mut outputs = paths::Outputs::default();
        let err = match inputs.finish(&mut outputs) {
            Err(err) => err,
            Ok(()) => panic!("expected ResourceAbort"),
        };
        assert!(err.is_limit());
        drop(inputs);
        assert_eq!(fs::read_dir(&spill_dir).unwrap().count(), 0, "partial spill file leaked");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn deleted_source_and_dir_link_preserve_frozen_snapshot() {
        let dir = temp_case_dir("deleted-alias");
        let root_dir = dir.join("root");
        let real_dir = root_dir.join("real_dir");
        let link_dir = root_dir.join("link_dir");
        let spill_dir = dir.join("spill");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&spill_dir).unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink("real_dir", &link_dir).unwrap();
        #[cfg(windows)]
        {
            let setup = std::process::Command::new("powershell.exe")
                .current_dir(&root_dir)
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "New-Item -ItemType Junction -Path link_dir -Target (Resolve-Path real_dir).Path -ErrorAction Stop",
                ])
                .output()
                .unwrap();
            assert!(setup.status.success(), "{}", String::from_utf8_lossy(&setup.stderr));
        }

        let original_len = (1536 * 1024usize) + 23; // 1.5 MiB + 23 B (> 1 MiB inline_cap)
        let original: Vec<u8> = (0..original_len).map(|i| ((i * 19 + 3) & 0xff) as u8).collect();
        let file_path = real_dir.join("macro.gds");
        fs::write(&file_path, &original).unwrap();

        let mut md5 = Md5State::new().unwrap();
        md5.update(&original).unwrap();
        let mut expected_md5 = String::new();
        md5.finish().unwrap().write_hex(&mut expected_md5).unwrap();

        let memory_bytes = 64 << 20;
        let spill_cfg =
            laylark_eval::SpillConfig::for_memory_budget(memory_bytes, Some(spill_dir.clone()));
        let inputs = Inputs::new(&dummy_doc(dir.clone()), memory_bytes, spill_cfg);
        let root_vp = inputs.grant("root").expect("grant root");
        let link_vp = root_vp.join("link_dir/macro.gds").unwrap();
        let real_vp = root_vp.join("real_dir/macro.gds").unwrap();

        // Resolve via directory symlink/junction first, then capture spilled snapshot.
        assert_eq!(inputs.canonical(&link_vp).unwrap(), Some(real_vp.clone()));
        let snap1 = inputs.snapshot(&real_vp).unwrap().expect("snapshot captured");
        assert!(snap1.as_slice().is_none(), "expected spilled snapshot");
        assert_eq!(snap1.len(), original_len as u64);
        assert_eq!(snap1.md5_hex(), Some(expected_md5.as_str()));

        // Delete the source file on disk mid-run!
        fs::remove_file(&file_path).unwrap();

        // Both the directory-link path and canonical path must remain consistent with first read.
        assert_eq!(inputs.canonical(&link_vp).unwrap(), Some(real_vp.clone()));
        assert_eq!(inputs.canonical(&real_vp).unwrap(), Some(real_vp.clone()));
        assert_eq!(inputs.stat(&link_vp).unwrap(), Some(Entry::File { len: original_len as u64 }));
        assert_eq!(inputs.stat(&real_vp).unwrap(), Some(Entry::File { len: original_len as u64 }));

        let snap2 = inputs.snapshot(&link_vp).unwrap().expect("snapshot via link after delete");
        assert_eq!(snap2.len(), original_len as u64);
        assert_eq!(snap2.md5_hex(), Some(expected_md5.as_str()));
        let range = inputs.read_range(&link_vp, 1024, 512).unwrap().expect("range after delete");
        assert_eq!(range.as_ref(), &original[1024..1536]);

        let blob = inputs.read(&link_vp).unwrap().expect("read via link after delete");
        assert_eq!(blob.as_ref(), original.as_slice());

        drop(snap2);
        drop(snap1);
        drop(inputs);
        assert_eq!(fs::read_dir(&spill_dir).unwrap().count(), 0, "leftover spill files found");
        #[cfg(windows)]
        fs::remove_dir(&link_dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn repeated_read_on_spilled_snapshot_charges_bytes_once() {
        let dir = temp_case_dir("read-once");
        let root_dir = dir.join("root");
        let spill_dir = dir.join("spill");
        fs::create_dir_all(&root_dir).unwrap();
        fs::create_dir_all(&spill_dir).unwrap();

        let original_len = (1536 * 1024usize) + 11; // > 1 MiB inline_cap
        let original: Vec<u8> = (0..original_len).map(|i| ((i * 13 + 5) & 0xff) as u8).collect();
        fs::write(root_dir.join("big.gds"), &original).unwrap();

        let memory_bytes = 64 << 20;
        let spill_cfg =
            laylark_eval::SpillConfig::for_memory_budget(memory_bytes, Some(spill_dir.clone()));
        let inputs = Inputs::new(&dummy_doc(dir.clone()), memory_bytes, spill_cfg);
        let root_vp = inputs.grant("root").expect("grant root");
        let vp = root_vp.join("big.gds").unwrap();

        let snap = inputs.snapshot(&vp).unwrap().expect("spilled snapshot");
        assert!(snap.as_slice().is_none());

        // Restrict remaining byte budget so only ONE read() charge fits (not two).
        let slack = 1024u64;
        inputs.state.lock().unwrap().bytes = (original_len as u64) + slack;

        let b1 = inputs.read(&vp).unwrap().expect("first read");
        assert_eq!(b1.as_ref(), original.as_slice());
        assert_eq!(inputs.state.lock().unwrap().bytes, slack);

        let b2 = inputs.read(&vp).unwrap().expect("second read must reuse cached blob");
        assert_eq!(b2.as_ref(), original.as_slice());
        assert_eq!(inputs.state.lock().unwrap().bytes, slack, "must not double-charge state.bytes");

        drop(snap);
        drop(inputs);
        assert_eq!(fs::read_dir(&spill_dir).unwrap().count(), 0, "leftover spill files found");
        fs::remove_dir_all(&dir).unwrap();
    }
}
