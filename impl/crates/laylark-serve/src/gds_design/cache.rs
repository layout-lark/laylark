//! Optional content-addressed, disposable cache. The LLRC stays in its
//! native format. Additional columns describe on-disk placements and blobs.
use super::*;
use crate::planner::{CellInfo, Chunk, Stats, pack_layer_words, placed, real8_f64, union};
use laylark_evidence::Md5Digest;
use laylark_record::{Bounds, Layer, graph::PlacementTransform, sidecar::Sidecar};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

const CACHE_FORMAT_VERSION: u32 = 6;
static DIRECTORY: Mutex<()> = Mutex::new(());
static PENDING_WRITES: Mutex<Vec<Arc<PendingCacheWrite>>> = Mutex::new(Vec::new());
/// Leaf lock tracking per-canonical-directory clear epochs. Never holds or awaits any other lock.
static DIR_CLEAR_EPOCHS: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

fn dir_clear_epoch(dir: &Path) -> u64 {
    let map = DIR_CLEAR_EPOCHS.lock().unwrap_or_else(|e| e.into_inner());
    map.get(dir).copied().unwrap_or(0)
}

fn bump_dir_clear_epoch(dir: &Path) {
    let canon = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut map = DIR_CLEAR_EPOCHS.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(canon).or_insert(0);
    *entry = entry.wrapping_add(1);
}

pub(super) struct PendingCacheWrite {
    path: PathBuf,
    dir: PathBuf,
    cancel: AtomicBool,
    done: Mutex<bool>,
    cv: Condvar,
}

impl PendingCacheWrite {
    fn new(path: PathBuf, dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path,
            dir,
            cancel: AtomicBool::new(false),
            done: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    pub(super) fn wait(&self) {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = self.cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn wait_cancellable(&self, m: &Monitor<'_>) -> io::Result<()> {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            m.check()?;
            done = self
                .cv
                .wait_timeout(done, Duration::from_millis(5))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        Ok(())
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn finish(&self) {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        self.cv.notify_all();
    }
}

/// Drops cleanly by waiting for any still-running background `.llcache` write owned by
/// a `PreparedGds` or `GdsDesign`, preventing leaked file handles or half-written cache
/// races on close/temp-dir cleanup while keeping cold open itself completely non-blocking.
#[derive(Default)]
pub(super) struct PendingWriteDrop(Option<Arc<PendingCacheWrite>>);

impl PendingWriteDrop {
    pub(super) fn wait(&self) {
        if let Some(p) = &self.0 {
            p.wait();
        }
    }
}

impl Drop for PendingWriteDrop {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            p.wait();
        }
    }
}

struct PendingFinishGuard(Arc<PendingCacheWrite>);

impl Drop for PendingFinishGuard {
    fn drop(&mut self) {
        {
            let mut list = PENDING_WRITES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = list.iter().position(|entry| Arc::ptr_eq(entry, &self.0)) {
                list.swap_remove(pos);
            }
        }
        self.0.finish();
    }
}

fn wait_pending_for_path(path: &Path, m: &Monitor<'_>) -> io::Result<()> {
    let matching: Vec<Arc<PendingCacheWrite>> = {
        let list = PENDING_WRITES.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().filter(|p| p.path == path).cloned().collect()
    };
    for pending in matching {
        pending.wait_cancellable(m)?;
    }
    Ok(())
}

fn wait_pending_for_dir(dir: &Path, cancel_first: bool) {
    let canon = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let matching: Vec<Arc<PendingCacheWrite>> = {
        let list = PENDING_WRITES.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().filter(|p| p.dir == canon || p.dir == dir).cloned().collect()
    };
    if cancel_first {
        for pending in &matching {
            pending.cancel();
        }
    }
    for pending in matching {
        pending.wait();
    }
}

/// Wait for all currently in-flight background `.llcache` writes to finish cleanly.
pub fn wait_pending_gds_cache_writes() {
    loop {
        let snapshot: Vec<Arc<PendingCacheWrite>> = {
            let list = PENDING_WRITES.lock().unwrap_or_else(|e| e.into_inner());
            list.clone()
        };
        if snapshot.is_empty() {
            return;
        }
        for pending in snapshot {
            pending.wait();
        }
    }
}

fn entries(dir: &Path) -> io::Result<Vec<(SystemTime, PathBuf, u64)>> {
    let mut rows = Vec::new();
    let files = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(rows),
        other => other?,
    };
    for entry in files {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|s| s != "llcache")
            || !path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        let meta = entry.metadata()?;
        rows.push((meta.modified()?, path, meta.len()));
    }
    Ok(rows)
}
pub fn gds_cache_stats(dir: &Path, max_bytes: u64) -> io::Result<CacheStats> {
    wait_pending_for_dir(dir, false);
    let rows = entries(dir)?;
    Ok(CacheStats { entries: rows.len(), total_bytes: rows.iter().map(|r| r.2).sum(), max_bytes })
}
pub fn gds_cache_clear(dir: &Path) -> io::Result<CacheStats> {
    // Cancel and drain already-registered writers before acquiring DIRECTORY so we
    // never wait on a background writer while holding DIRECTORY (avoids AB-BA deadlock).
    wait_pending_for_dir(dir, true);
    let _guard = DIRECTORY.lock().map_err(|_| io::Error::other("cache directory busy"))?;
    // Advance this directory's clear epoch under DIRECTORY so any concurrent writer spawned
    // before this clear will observe the epoch bump under DIRECTORY and abort before fs::rename.
    bump_dir_clear_epoch(dir);
    for (_, p, _) in entries(dir)? {
        fs::remove_file(p)?;
    }
    let rows = entries(dir)?;
    Ok(CacheStats {
        entries: rows.len(),
        total_bytes: rows.iter().map(|r| r.2).sum(),
        max_bytes: 0,
    })
}
fn enforce_lru(dir: &Path, max: u64, keep: Option<&Path>) -> io::Result<()> {
    let mut rows = entries(dir)?;
    let mut total: u64 = rows.iter().map(|r| r.2).sum();
    rows.sort_unstable();
    for (_, path, size) in rows {
        if total <= max {
            break;
        }
        if Some(path.as_path()) != keep {
            fs::remove_file(path)?;
            total -= size;
        }
    }
    Ok(())
}
pub(super) struct Key {
    max_bytes: u64,
    dir: PathBuf,
    path: PathBuf,
    header: Vec<u8>,
    clear_epoch: u64,
}

pub(super) struct SaveSnapshot {
    pub(super) file: Arc<FileSource>,
    pub(super) bytes: Arc<Vec<u8>>,
    pub(super) cells: Arc<Vec<CellInfo>>,
    pub(super) stats: Arc<Stats>,
    pub(super) base: Hash,
    pub(super) md5: Md5Digest,
    pub(super) docs: [String; 3],
}
fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid GDS cache")
}
fn number(out: &mut Vec<u8>, n: u64) {
    out.extend(n.to_le_bytes());
}
fn bytes(out: &mut Vec<u8>, b: &[u8]) {
    number(out, b.len() as u64);
    out.extend(b);
}
fn extent(out: &mut Vec<u8>, e: Extent) {
    match e {
        Extent::Unknown => out.push(0),
        Extent::Empty => out.push(1),
        Extent::Known(b) => {
            out.push(2);
            for v in b.min.into_iter().chain(b.max) {
                out.extend(v.to_le_bytes());
            }
        }
    }
}
fn layer(out: &mut Vec<u8>, l: Layer) {
    out.extend(l.0.to_le_bytes());
    out.extend(l.1.to_le_bytes());
}

impl Key {
    pub(super) fn new(
        cfg: &GdsCacheConfig,
        file: &FileSource,
        assets: Option<&Path>,
        policy: laylark_gds::ReadPolicy,
    ) -> io::Result<Self> {
        if cfg.max_bytes == 0 {
            return Err(bad());
        }
        fs::create_dir_all(&cfg.dir)?;
        let dir = cfg.dir.canonicalize()?;
        let clear_epoch = dir_clear_epoch(&dir);
        if assets.is_some_and(|a| dir.starts_with(a)) {
            return Err(bad());
        }
        let (len, time) = file.stamp;
        let policy_tag: u8 = match policy {
            laylark_gds::ReadPolicy::Strict => 0,
            laylark_gds::ReadPolicy::TapeoutCompat => 1,
        };
        let mut header = b"LLIX".to_vec();
        header.extend(CACHE_FORMAT_VERSION.to_le_bytes());
        header.push(policy_tag);
        number(&mut header, len);
        header.extend(
            time.duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_nanos().to_le_bytes(),
        );
        let mut hash = blake3::Hasher::new();
        hash.update(&header);
        let mut buf = vec![0; usize::try_from(len.min(65536)).map_err(io::Error::other)?];
        for start in [0, len.saturating_sub(65536) / 2, len.saturating_sub(65536)] {
            let mut at = 0;
            while at < buf.len() {
                let n = file.fetch(start + at as u64, &mut buf[at..])?;
                if n == 0 {
                    return Err(bad());
                }
                at += n;
            }
            hash.update(&buf);
        }
        let fingerprint = hash.finalize();
        header.extend(fingerprint.as_bytes());
        let path = dir.join(format!("{fingerprint}.llcache"));
        Ok(Self { max_bytes: cfg.max_bytes, dir, path, header, clear_epoch })
    }

    pub(super) fn load(
        &self,
        budget: &Budget<'_>,
        source: &FileSource,
        m: &Monitor<'_>,
    ) -> io::Result<Cached> {
        wait_pending_for_path(&self.path, m)?;
        let _guard = DIRECTORY.lock().map_err(|_| bad())?;
        enforce_lru(self.path.parent().ok_or_else(bad)?, self.max_bytes, None)?;
        let meta = fs::symlink_metadata(&self.path)?;
        if !meta.is_file() {
            return Err(bad());
        }
        let mut f = fs::File::open(&self.path)?;
        let size = meta.len();
        let _scratch = budget
            .reserve(Class::Scratch, size)
            .map_err(|_| io::Error::other("cache too large"))?;
        let mut buf = Vec::new();
        buf.try_reserve_exact(usize::try_from(size).map_err(|_| bad())?)
            .map_err(io::Error::other)?;
        let data = (|| {
            while (buf.len() as u64) < size {
                m.check()?;
                let n = (size - buf.len() as u64).min(1 << 20);
                let at = buf.len();
                buf.resize(at + usize::try_from(n).map_err(|_| bad())?, 0);
                f.read_exact(&mut buf[at..])?;
            }
            let mut input = Decoder(buf.strip_prefix(self.header.as_slice()).ok_or_else(bad)?);
            let checksum = Hash(input.array()?);
            if Hash::of(input.0) != checksum {
                return Err(bad());
            }
            input.decode(budget, source, m)
        })();
        drop(f);
        if data.is_ok() {
            if let Ok(f) = fs::File::options().write(true).open(&self.path) {
                let _ = f.set_modified(SystemTime::now());
            }
        } else if m.check().is_ok()
            && !matches!(&data, Err(e) if e.kind() == io::ErrorKind::OutOfMemory)
        {
            let _ = fs::remove_file(&self.path);
        }
        data
    }
    pub(super) fn save_async(self, snap: SaveSnapshot) -> PendingWriteDrop {
        let pending = {
            let mut list = PENDING_WRITES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) =
                list.iter().find(|p| p.path == self.path && !p.cancel.load(Ordering::Acquire))
            {
                return PendingWriteDrop(Some(Arc::clone(existing)));
            }
            let p = PendingCacheWrite::new(self.path.clone(), self.dir.clone());
            list.push(Arc::clone(&p));
            p
        };
        let handle_ref = Arc::clone(&pending);
        let spawned =
            std::thread::Builder::new().name("laylark-llcache-write".into()).spawn(move || {
                let _guard = PendingFinishGuard(Arc::clone(&pending));
                let _ = self.write_snapshot(&snap, &pending.cancel);
            });
        if spawned.is_err() {
            {
                let mut list = PENDING_WRITES.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = list.iter().position(|entry| Arc::ptr_eq(entry, &handle_ref)) {
                    list.swap_remove(pos);
                }
            }
            handle_ref.finish();
            return PendingWriteDrop(None);
        }
        PendingWriteDrop(Some(handle_ref))
    }

    fn write_snapshot(&self, snap: &SaveSnapshot, cancel: &AtomicBool) -> io::Result<()> {
        let check = || -> io::Result<()> {
            if cancel.load(Ordering::Acquire) || dir_clear_epoch(&self.dir) != self.clear_epoch {
                Err(io::Error::new(io::ErrorKind::Interrupted, "cache write cancelled"))
            } else {
                Ok(())
            }
        };
        check()?;
        let mut out = snap.base.0.to_vec();
        out.extend(snap.md5.bytes());
        bytes(&mut out, &snap.bytes);
        for doc in &snap.docs {
            bytes(&mut out, doc.as_bytes());
        }
        let s = &snap.stats;
        for n in [s.non_d4, s.max_array, s.large_arrays, s.fractional] {
            number(&mut out, n);
        }
        let ranges = snap.file.blob_ranges()?;
        number(&mut out, ranges.len() as u64);
        for (h, (a, b)) in ranges {
            out.extend(h.0);
            number(&mut out, a);
            number(&mut out, b);
        }
        number(&mut out, snap.cells.len() as u64);
        for c in snap.cells.iter() {
            check()?;
            extent(&mut out, c.own);
            extent(&mut out, c.extent);
            out.extend([u8::from(c.safe), u8::from(c.reachable)]);
            for set in [&c.layers, &c.disk_layers] {
                number(&mut out, set.len() as u64);
                for &l in set {
                    layer(&mut out, l);
                }
            }
            number(&mut out, c.expanded.len() as u64);
            for (&l, &n) in &c.expanded {
                layer(&mut out, l);
                number(&mut out, n);
            }
            number(&mut out, c.chunks.len() as u64);
            for chunk in &c.chunks {
                for v in [chunk.range.start, chunk.range.end, chunk.ordinal, chunk.count as u64] {
                    number(&mut out, v);
                }
                extent(&mut out, chunk.extent);
                number(&mut out, chunk.children.len() as u64);
                for child in &chunk.children {
                    out.extend(child.to_le_bytes());
                }
            }
        }
        // Only offloaded placements lack in-memory multiplicities on a warm open.
        for c in snap.cells.iter().filter(|c| !c.chunks.is_empty()) {
            number(&mut out, c.expanded_elements.len() as u64);
            for (&l, &n) in &c.expanded_elements {
                layer(&mut out, l);
                number(&mut out, n);
            }
        }
        // Additional overview columns follow the exact index. This keeps
        // the original directory and chunk records contiguous.
        for c in snap.cells.iter() {
            check()?;
            number(&mut out, c.page_spans.len() as u64);
            for &span in &c.page_spans {
                number(&mut out, span);
            }
            for chunk in &c.chunks {
                number(&mut out, chunk.max_span);
                number(&mut out, 0); // Legacy sample count.
            }
        }
        // Per-cell physical text-height summary (9 bytes/cell) for O(1) subtree pruning.
        for c in snap.cells.iter() {
            out.extend(c.max_text_mag_um.to_bits().to_le_bytes());
            out.extend(c.max_default_text_scale.to_bits().to_le_bytes());
            let flags = u8::from(c.has_default_text) | (u8::from(c.has_abs_mag_text) << 1);
            out.push(flags);
        }
        // Per-cell pure-shape summary for safe subpixel folding when text origins are hidden
        // (1 byte for text-free cells; extent + bitset only for text-bearing subtrees).
        for c in snap.cells.iter() {
            if let Some(words) = &c.shape_layer_words {
                out.push(1);
                extent(&mut out, c.shape_extent);
                number(&mut out, words.len() as u64);
                for &w in words.iter() {
                    number(&mut out, w);
                }
            } else {
                out.push(0);
            }
        }
        let limit = self.max_bytes;
        let size = (out.len() + self.header.len() + 32) as u64;
        if size > limit {
            return Ok(());
        }
        let checksum = Hash::of(&out);
        let tmp = self.path.with_extension(format!("{}.tmp", Hash(crate::secret()?)));
        let mut f = fs::File::options().write(true).create_new(true).open(&tmp)?;
        let result = (|| {
            f.write_all(&self.header)?;
            f.write_all(&checksum.0)?;
            for chunk in out.chunks(1 << 20) {
                check()?;
                f.write_all(chunk)?;
            }
            f.sync_all()?;
            drop(f);
            let _guard = DIRECTORY.lock().map_err(|_| bad())?;
            check()?;
            snap.file.check()?;
            fs::rename(&tmp, &self.path)?;
            enforce_lru(self.path.parent().ok_or_else(bad)?, limit, Some(&self.path))
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

pub(super) struct Cached {
    decoded_charge: u64,
    graph: Graph,
    payloads: GraphPayloads,
    skeleton: Hash,
    segments: BTreeMap<Hash, Segment>,
    bytes: Vec<u8>,
    index: ContentIndex,
    cells: Vec<CellInfo>,
    stats: Stats,
    dbu: Num,
    md5: Md5Digest,
    base: Hash,
}
impl Cached {
    pub(super) fn finish(
        self,
        file: FileSource,
    ) -> io::Result<(PreparedData, Num, Md5Digest, Hash)> {
        let mut names = BTreeMap::new();
        for &id in self.index.structures.keys() {
            let node = self.graph.node(id).ok_or_else(bad)?;
            names.insert(node.name.to_vec(), (id, node.extent));
        }
        Ok((
            PreparedData {
                file: Arc::new(file),
                graph: self.graph,
                payloads: self.payloads,
                skeleton: self.skeleton,
                segments: self.segments,
                bytes: Arc::new(self.bytes),
                index: self.index,
                decoded_charge: Some(self.decoded_charge),
                cells: Arc::new(self.cells),
                names,
                stats: Arc::new(self.stats),
                warm_pages: Vec::new(),
                #[cfg(test)]
                flat_split_slices: 0,
            },
            self.dbu,
            self.md5,
            self.base,
        ))
    }
}
struct Decoder<'s>(&'s [u8]);
impl<'s> Decoder<'s> {
    fn take(&mut self, n: usize) -> io::Result<&'s [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or_else(bad)?;
        self.0 = b;
        Ok(a)
    }
    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| bad())
    }
    fn n(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn count(&mut self) -> io::Result<usize> {
        let n = usize::try_from(self.n()?).map_err(|_| bad())?;
        if n > self.0.len() {
            return Err(bad());
        }
        Ok(n)
    }
    fn bytes(&mut self) -> io::Result<&'s [u8]> {
        let n = self.count()?;
        self.take(n)
    }
    fn flag(&mut self) -> io::Result<bool> {
        match self.array()? {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(bad()),
        }
    }
    fn extent(&mut self) -> io::Result<Extent> {
        match self.array()? {
            [0] => Ok(Extent::Unknown),
            [1] => Ok(Extent::Empty),
            [2] => {
                let mut pair = || {
                    Ok::<_, io::Error>([
                        i64::from_le_bytes(self.array()?),
                        i64::from_le_bytes(self.array()?),
                    ])
                };
                let b = Bounds { min: pair()?, max: pair()? };
                if (0..2).any(|i| b.min[i] > b.max[i]) {
                    return Err(bad());
                }
                Ok(Extent::Known(b))
            }
            _ => Err(bad()),
        }
    }
    fn layer(&mut self) -> io::Result<Layer> {
        Ok(Layer(u16::from_le_bytes(self.array()?), u16::from_le_bytes(self.array()?)))
    }
    fn decode(
        &mut self,
        budget: &Budget<'_>,
        file: &FileSource,
        m: &Monitor<'_>,
    ) -> io::Result<Cached> {
        let decoded_charge = (self.0.len() as u64).saturating_mul(5);
        let _decoded = budget
            .reserve(Class::Decoded, decoded_charge)
            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        let base = Hash(self.array()?);
        let md5 = Md5Digest::from_bytes(self.array()?);
        let raw = self.bytes()?;
        let _pin = budget
            .reserve(Class::Pinned, raw.len() as u64)
            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        let limit = raw.len() as u64;
        let side = Sidecar::open(&raw, limit).map_err(io::Error::other)?;
        side.header.check_gds(file.stamp.0, md5.bytes()).map_err(io::Error::other)?;
        let dbu = side.header.dbu_um.clone().ok_or_else(bad)?;
        let index = side.content_index(limit).map_err(io::Error::other)?.ok_or_else(bad)?;
        index.validate(&side).map_err(io::Error::other)?;
        let stored = side.load_graph(limit).map_err(io::Error::other)?;
        let skeleton_bytes = side.block_bytes(0, limit).map_err(io::Error::other)?;
        let skeleton = Hash::of(&skeleton_bytes);
        let mut segments = BTreeMap::new();
        let mut payloads =
            GraphPayloads { placements: Default::default(), arguments: Default::default() };
        if stored.graph().node_count() != index.structures.len() + 1 {
            return Err(bad());
        }
        for (&id, s) in &index.structures {
            m.check()?;
            if stored.graph().node(id).and_then(|n| n.segment) != Some(s.segment) {
                return Err(bad());
            }
            if let std::collections::btree_map::Entry::Vacant(slot) = segments.entry(s.segment) {
                slot.insert(index.load_segment(&side, s.segment, limit).map_err(io::Error::other)?);
            }
            let seg = &segments[&s.segment];
            if seg.directory().len() != s.pages.len() {
                return Err(bad());
            }
            for p in stored.graph().reference_pages(id).ok_or_else(bad)? {
                let edges = stored
                    .placements(id, p.page, seg, limit)
                    .map_err(io::Error::other)?
                    .ok_or_else(bad)?;
                payloads.placements.insert((id, p.page), edges);
            }
        }
        drop(stored);
        let graph = Graph::decode_skeleton(&skeleton_bytes, limit).map_err(io::Error::other)?;
        // Regenerate the JSON projections below so a renamed source gets
        // its current basename even if the content fingerprint is unchanged.
        for _ in 0..3 {
            std::str::from_utf8(self.bytes()?).map_err(|_| bad())?;
        }
        let stats = Stats {
            non_d4: self.n()?,
            max_array: self.n()?,
            large_arrays: self.n()?,
            fractional: self.n()?,
        };
        let mut ranges = BTreeMap::new();
        for _ in 0..self.count()? {
            let h = Hash(self.array()?);
            let at = self.n()?;
            let len = self.n()?;
            if len == 0 || at < 4 || at.checked_add(len).is_none_or(|n| n > file.stamp.0) {
                return Err(bad());
            }
            ranges.insert(h, (at, len));
        }
        let count = self.count()?;
        if count != graph.node_count() || count == 0 {
            return Err(bad());
        }
        let mut cells = Vec::with_capacity(count);
        for id in 0..count {
            m.check()?;
            let mut c = CellInfo {
                own: self.extent()?,
                extent: self.extent()?,
                safe: self.flag()?,
                reachable: self.flag()?,
                ..Default::default()
            };
            for set in [&mut c.layers, &mut c.disk_layers] {
                for _ in 0..self.count()? {
                    set.insert(self.layer()?);
                }
            }
            for _ in 0..self.count()? {
                c.expanded.insert(self.layer()?, self.n()?);
            }
            for _ in 0..self.count()? {
                let range = self.n()?..self.n()?;
                let ordinal = self.n()?;
                let n = usize::try_from(self.n()?).map_err(|_| bad())?;
                if range.is_empty() || range.end > file.stamp.0 || n == 0 || n > 1024 {
                    return Err(bad());
                }
                let extent = self.extent()?;
                let mut children = Vec::new();
                for _ in 0..self.count()? {
                    let child = u32::from_le_bytes(self.array()?);
                    if child == 0 || child as usize >= id {
                        return Err(bad());
                    }
                    children.push(child);
                }
                c.chunks.push(Chunk {
                    range,
                    ordinal,
                    count: n,
                    extent,
                    children,
                    ..Default::default()
                });
            }
            cells.push(c);
        }
        for c in cells.iter_mut().filter(|c| !c.chunks.is_empty()) {
            for _ in 0..self.count()? {
                c.expanded_elements.insert(self.layer()?, self.n()?);
            }
        }
        for (id, c) in cells.iter_mut().enumerate() {
            m.check()?;
            let pages = self.count()?;
            if pages != index.structures.get(&(id as u32)).map_or(0, |s| s.pages.len()) {
                return Err(bad());
            }
            for _ in 0..pages {
                c.page_spans.push(self.n()?);
            }
            for chunk in &mut c.chunks {
                chunk.max_span = self.n()?;
                let samples = self.count()?;
                if samples > chunk.count.div_ceil(128) {
                    return Err(bad());
                }
                for _ in 0..samples {
                    let child = u32::from_le_bytes(self.array()?);
                    let Extent::Known(b) = self.extent()? else { return Err(bad()) };
                    if let Extent::Known(all) = chunk.extent
                        && (0..2).any(|j| {
                            b.min[j] < all.min[j]
                                || b.max[j] > all.max[j]
                                || b.min[j].abs_diff(b.max[j]) > chunk.max_span
                        })
                    {
                        return Err(bad());
                    }
                    if chunk.children.binary_search(&child).is_err() {
                        return Err(bad());
                    }
                }
            }
        }
        for c in &mut cells {
            let max_mag = f32::from_bits(u32::from_le_bytes(self.array()?));
            let max_def_scale = f32::from_bits(u32::from_le_bytes(self.array()?));
            let [flags] = self.array()?;
            if !max_mag.is_finite()
                || max_mag < 0.0
                || !max_def_scale.is_finite()
                || max_def_scale < 0.0
                || (flags & !0b11) != 0
            {
                return Err(bad());
            }
            c.max_text_mag_um = max_mag;
            c.max_default_text_scale = max_def_scale;
            c.has_default_text = (flags & 1) != 0;
            c.has_abs_mag_text = (flags & 2) != 0;
        }
        let expected_word_len = graph.layers().len().div_ceil(64);
        for c in &mut cells {
            if self.flag()? {
                c.shape_extent = self.extent()?;
                let nwords = self.count()?;
                if nwords != expected_word_len {
                    return Err(bad());
                }
                let mut words = Vec::with_capacity(nwords);
                for _ in 0..nwords {
                    words.push(self.n()?);
                }
                c.shape_layer_words = Some(words.into_boxed_slice());
            } else {
                c.shape_extent = c.extent;
                c.shape_layer_words = None;
            }
        }
        if !self.0.is_empty() {
            return Err(bad());
        }

        // Cross-validate every derived metadata column against the decoded Graph & Segments
        // so a checksum-valid but semantically tampered .llcache is rejected and rebuilt.
        validate_cached_metadata(
            &graph,
            &payloads,
            &segments,
            &index,
            &mut cells,
            &stats,
            file.stamp.0,
        )?;

        file.restore_ranges(ranges)?;
        Ok(Cached {
            decoded_charge,
            graph,
            payloads,
            skeleton,
            segments,
            bytes: raw.to_vec(),
            index,
            cells,
            stats,
            dbu,
            md5,
            base,
        })
    }
}

pub(in crate::gds_design) fn validate_cached_metadata(
    graph: &Graph,
    payloads: &GraphPayloads,
    segments: &BTreeMap<Hash, Segment>,
    index: &ContentIndex,
    cells: &mut [CellInfo],
    stats: &Stats,
    file_len: u64,
) -> io::Result<()> {
    let count = graph.node_count();
    if cells.len() != count || count == 0 {
        return Err(bad());
    }
    let c0 = &cells[0];
    if c0.reachable
        || c0.safe
        || !c0.chunks.is_empty()
        || !c0.layers.is_empty()
        || !c0.disk_layers.is_empty()
        || !c0.expanded.is_empty()
        || c0.shape_extent != Extent::Empty
        || c0.shape_layer_words.is_some()
        || c0.max_text_mag_um != 0.0
        || c0.max_default_text_scale != 0.0
        || c0.has_default_text
        || c0.has_abs_mag_text
    {
        return Err(bad());
    }

    let expected_word_len = graph.layers().len().div_ceil(64);

    let mut resident_stats = Stats::default();
    let mut total_library_refs: u64 = 0;
    let mut total_library_arefs: u64 = 0;

    // Precompute each structure's exact byte ceiling from the sorted `bgnstr` offsets (O(V log V),
    // zero disk I/O) so tampered chunks cannot escape into another structure's byte range.
    let mut bgnstr_sorted: Vec<u64> = index.structures.values().map(|s| s.bgnstr).collect();
    bgnstr_sorted.sort_unstable();

    for id in 1..count {
        let node_id = u32::try_from(id).map_err(|_| bad())?;
        let node = graph.node(node_id).ok_or_else(bad)?;
        let gds_struct = index.structures.get(&node_id).ok_or_else(bad)?;
        let pos = bgnstr_sorted.partition_point(|&off| off <= gds_struct.bgnstr);
        let struct_end = bgnstr_sorted.get(pos).copied().unwrap_or(file_len).min(file_len);
        let seg_hash = node.segment.ok_or_else(bad)?;
        let seg = segments.get(&seg_hash).ok_or_else(bad)?;
        let local = CellInfo::local(seg);
        cells[id].own_elements = local.own_elements.clone();
        cells[id].own_layers = local.own_layers.clone();
        cells[id].own_expanded = local.own_expanded.clone();
        let own_shapes = node.counts[0]
            .saturating_add(node.counts[1])
            .saturating_add(node.counts[3])
            .saturating_add(node.counts[4])
            > 0;
        let own_text = node.counts[2] > 0;
        let mut sub_shapes = own_shapes;
        let mut sub_text = own_text;
        let mut sub_ext = node.external.is_some();
        let c = &cells[id];
        if c.own != local.own {
            return Err(bad());
        }

        let mut resident_edges: Vec<&Placement> =
            graph.placements(node_id).ok_or_else(bad)?.iter().collect();
        let ref_pages = graph.reference_pages(node_id).ok_or_else(bad)?;
        for p in ref_pages {
            let edges = payloads.placements.get(&(node_id, p.page)).ok_or_else(bad)?;
            resident_edges.extend(edges.iter());
        }
        let declared_refs = node.counts[5].checked_add(node.counts[6]).ok_or_else(bad)?;
        let total_elements =
            node.counts.iter().try_fold(0u64, |acc, &v| acc.checked_add(v)).ok_or_else(bad)?;
        total_library_refs = total_library_refs.saturating_add(declared_refs);
        total_library_arefs = total_library_arefs.saturating_add(node.counts[6]);

        if !resident_edges.is_empty() && !c.chunks.is_empty() {
            return Err(bad());
        }
        if declared_refs == 0 && (!resident_edges.is_empty() || !c.chunks.is_empty()) {
            return Err(bad());
        }
        if !resident_edges.is_empty() && resident_edges.len() as u64 != declared_refs {
            return Err(bad());
        }
        if declared_refs > 0 && resident_edges.is_empty() && c.chunks.is_empty() {
            return Err(bad());
        }

        let mut expected_layers = local.layers.clone();
        let mut expected_disk_layers = BTreeSet::new();
        let mut expected_extent = local.own;
        let mut expected_safe = local.safe;

        let mut min_sub_mag_um = 0.0f32;
        let mut min_sub_def_scale = 0.0f32;
        let mut req_def_text = false;
        let mut req_abs_text = false;
        let mut resident_expanded_elements: Option<BTreeMap<Layer, u64>> = None;
        let mut resident_child_shape_extent = Extent::Empty;
        let mut min_shape_words = vec![0u64; expected_word_len];
        let mut has_resident_shape_exact = false;

        if !resident_edges.is_empty() {
            let mut expected_expanded = local.expanded.clone();
            let mut expected_expanded_elements = local.own_elements.clone();
            has_resident_shape_exact = true;
            for edge in &resident_edges {
                if edge.child == 0 || edge.child as usize >= id {
                    return Err(bad());
                }
                let child = &cells[edge.child as usize];
                let child_node = graph.node(edge.child).ok_or_else(bad)?;
                let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                    return Err(bad());
                };
                let times = resident_stats.record(transform, array).map_err(|_| bad())?;
                expected_layers.extend(&child.layers);
                expected_disk_layers.extend(&child.disk_layers);
                expected_safe &= child.safe;
                sub_shapes |= child.has_subtree_shapes;
                sub_text |= child.has_subtree_text;
                sub_ext |= child.has_subtree_external;
                if child.has_subtree_text {
                    let edge_abs = (transform.flags & 0x0004) != 0;
                    let edge_mag =
                        transform.mag.and_then(real8_f64).filter(|&v| v > 0.0).unwrap_or(1.0);
                    req_def_text |= child.has_default_text;
                    if edge_abs || child.has_abs_mag_text {
                        req_abs_text = true;
                    } else {
                        if child.max_text_mag_um > 0.0 {
                            let scaled = (f64::from(child.max_text_mag_um) * edge_mag) as f32;
                            if scaled.is_finite() {
                                min_sub_mag_um = min_sub_mag_um.max(scaled);
                            } else {
                                req_abs_text = true;
                            }
                        }
                        if child.has_default_text {
                            let base = if child.max_default_text_scale > 0.0 {
                                f64::from(child.max_default_text_scale)
                            } else {
                                1.0
                            };
                            let scaled = (base * edge_mag) as f32;
                            if scaled.is_finite() {
                                min_sub_def_scale = min_sub_def_scale.max(scaled);
                            } else {
                                req_abs_text = true;
                            }
                        }
                    }
                }
                expected_extent = union(expected_extent, edge.extent);
                let child_shape_ext = if child.has_subtree_text {
                    placed(child.shape_extent, origin, transform, array).unwrap_or(Extent::Unknown)
                } else {
                    edge.extent
                };
                resident_child_shape_extent = union(resident_child_shape_extent, child_shape_ext);
                let child_shape_words =
                    child.shape_layer_words.as_deref().unwrap_or(child_node.layer_words);
                for (dst, &src) in min_shape_words.iter_mut().zip(child_shape_words.iter()) {
                    *dst |= src;
                }
                for (&layer, &cnt) in &child.expanded {
                    let sum = expected_expanded.entry(layer).or_default();
                    *sum = sum.saturating_add(cnt.saturating_mul(times));
                }
                for (&layer, &cnt) in &child.expanded_elements {
                    let sum = expected_expanded_elements.entry(layer).or_default();
                    *sum = sum.saturating_add(cnt.saturating_mul(times));
                }
            }
            if c.expanded != expected_expanded {
                return Err(bad());
            }
            resident_expanded_elements = Some(expected_expanded_elements);
        } else if !c.chunks.is_empty() {
            let mut prev_range_end = gds_struct.bgnstr;
            let mut prev_ordinal_end = 0u64;
            let mut chunk_refs = 0u64;
            let mut min_expanded = local.expanded.clone();
            let mut min_expanded_elements = local.own_elements.clone();
            for chunk in &c.chunks {
                if chunk.range.start < prev_range_end
                    || chunk.range.start >= chunk.range.end
                    || chunk.range.end > struct_end
                    || chunk.count == 0
                    || chunk.count > 1024
                    || chunk.children.is_empty()
                    || chunk.children.len() > chunk.count
                    || chunk.range.end - chunk.range.start < (chunk.count as u64).saturating_mul(16)
                    || chunk.ordinal < prev_ordinal_end
                {
                    return Err(bad());
                }
                let next_ord = chunk.ordinal.checked_add(chunk.count as u64).ok_or_else(bad)?;
                if next_ord > total_elements {
                    return Err(bad());
                }
                if chunk.children.windows(2).any(|w| w[0] >= w[1]) {
                    return Err(bad());
                }
                prev_range_end = chunk.range.end;
                prev_ordinal_end = next_ord;
                chunk_refs = chunk_refs.checked_add(chunk.count as u64).ok_or_else(bad)?;
                expected_extent = union(expected_extent, chunk.extent);
                for &child_id in &chunk.children {
                    if child_id == 0 || child_id as usize >= id {
                        return Err(bad());
                    }
                    let child = &cells[child_id as usize];
                    let child_node = graph.node(child_id).ok_or_else(bad)?;
                    expected_layers.extend(&child.layers);
                    expected_disk_layers.extend(&child.layers);
                    expected_safe &= child.safe;
                    sub_shapes |= child.has_subtree_shapes;
                    sub_text |= child.has_subtree_text;
                    sub_ext |= child.has_subtree_external;
                    if child.has_subtree_text {
                        req_def_text |= child.has_default_text;
                        req_abs_text |= child.has_abs_mag_text;
                    }
                    let child_shape_words =
                        child.shape_layer_words.as_deref().unwrap_or(child_node.layer_words);
                    for (dst, &src) in min_shape_words.iter_mut().zip(child_shape_words.iter()) {
                        *dst |= src;
                    }
                    for (&layer, &cnt) in &child.expanded {
                        let sum = min_expanded.entry(layer).or_default();
                        *sum = sum.saturating_add(cnt);
                    }
                    for (&layer, &cnt) in &child.expanded_elements {
                        let sum = min_expanded_elements.entry(layer).or_default();
                        *sum = sum.saturating_add(cnt);
                    }
                }
            }
            if chunk_refs != declared_refs {
                return Err(bad());
            }
            if c.expanded.iter().any(|(l, &cnt)| cnt == 0 || !expected_layers.contains(l))
                || c.expanded_elements
                    .iter()
                    .any(|(l, &cnt)| cnt == 0 || !expected_layers.contains(l))
            {
                return Err(bad());
            }
            for (&layer, &min_cnt) in &min_expanded {
                if c.expanded.get(&layer).copied().unwrap_or(0) < min_cnt {
                    return Err(bad());
                }
            }
            for (&layer, &min_cnt) in &min_expanded_elements {
                if c.expanded_elements.get(&layer).copied().unwrap_or(0) < min_cnt {
                    return Err(bad());
                }
            }
        } else {
            if c.expanded != local.expanded {
                return Err(bad());
            }
            resident_expanded_elements = Some(local.own_elements.clone());
        }

        if !sub_text {
            if c.max_text_mag_um != 0.0
                || c.max_default_text_scale != 0.0
                || c.has_default_text
                || c.has_abs_mag_text
                || c.shape_layer_words.is_some()
                || c.shape_extent != expected_extent
            {
                return Err(bad());
            }
        } else {
            if (own_text && !c.has_default_text && c.max_text_mag_um == 0.0 && !c.has_abs_mag_text)
                || (req_def_text && !c.has_default_text)
                || (req_abs_text && !c.has_abs_mag_text)
                || (!c.has_abs_mag_text
                    && (c.max_text_mag_um < min_sub_mag_um
                        || c.max_default_text_scale < min_sub_def_scale))
            {
                return Err(bad());
            }
            let Some(words) = c.shape_layer_words.as_deref() else {
                return Err(bad());
            };
            if words.len() != expected_word_len
                || node.layer_words.len() > expected_word_len
                || (0..expected_word_len).any(|i| {
                    let nw = node.layer_words.get(i).copied().unwrap_or(0);
                    (words[i] & !nw) != 0
                })
            {
                return Err(bad());
            }
            if !sub_shapes {
                if c.shape_extent != Extent::Empty || words.iter().any(|&w| w != 0) {
                    return Err(bad());
                }
            } else {
                if c.shape_extent == Extent::Empty || words.iter().all(|&w| w == 0) {
                    return Err(bad());
                }
                if !extent_contained_in(c.shape_extent, expected_extent) {
                    return Err(bad());
                }
                if !own_text {
                    let own_words = pack_layer_words(graph, &local.own_layers);
                    for (dst, &src) in min_shape_words.iter_mut().zip(own_words.iter()) {
                        *dst |= src;
                    }
                    if has_resident_shape_exact {
                        let expected_shape_ext = union(local.own, resident_child_shape_extent);
                        if c.shape_extent != expected_shape_ext
                            || words != min_shape_words.as_slice()
                        {
                            return Err(bad());
                        }
                    } else if words
                        .iter()
                        .zip(min_shape_words.iter())
                        .any(|(&sw, &mw)| (mw & !sw) != 0)
                    {
                        return Err(bad());
                    }
                } else {
                    if has_resident_shape_exact
                        && !extent_contained_in(resident_child_shape_extent, c.shape_extent)
                    {
                        return Err(bad());
                    }
                    if words.iter().zip(min_shape_words.iter()).any(|(&sw, &mw)| (mw & !sw) != 0) {
                        return Err(bad());
                    }
                }
            }
        }

        expected_safe &= expected_extent != Extent::Unknown;
        if c.layers != expected_layers
            || c.disk_layers != expected_disk_layers
            || c.extent != expected_extent
            || c.extent != node.extent
            || c.safe != expected_safe
        {
            return Err(bad());
        }
        let has_children = !resident_edges.is_empty() || !c.chunks.is_empty();
        if let Some(exp_elems) = resident_expanded_elements {
            cells[id].expanded_elements = exp_elems;
        }
        cells[id].has_own_shapes = own_shapes;
        cells[id].has_own_text = own_text;
        cells[id].has_subtree_shapes = sub_shapes;
        cells[id].has_subtree_text = sub_text;
        cells[id].has_subtree_external = sub_ext;
        cells[id].has_children = has_children;
    }

    // Verify exact reachability from graph.roots() across resident edges and disk chunks.
    let mut actual_reachable = vec![false; count];
    let mut stack: Vec<u32> = graph.roots().to_vec();
    while let Some(u) = stack.pop() {
        let idx = u as usize;
        if idx == 0 || idx >= count || actual_reachable[idx] {
            continue;
        }
        actual_reachable[idx] = true;
        if let Some(edges) = graph.placements(u) {
            for e in edges {
                stack.push(e.child);
            }
        }
        if let Some(pages) = graph.reference_pages(u) {
            for p in pages {
                if let Some(edges) = payloads.placements.get(&(u, p.page)) {
                    for e in edges {
                        stack.push(e.child);
                    }
                }
            }
        }
        for chunk in &cells[idx].chunks {
            for &ch in &chunk.children {
                stack.push(ch);
            }
        }
    }
    for (id, c) in cells.iter().enumerate() {
        if c.reachable != actual_reachable[id] {
            return Err(bad());
        }
    }

    // Cross-validate summary stats against resident placements (exact when no disk chunks exist).
    let has_disk_chunks = cells.iter().any(|c| !c.chunks.is_empty());
    if !has_disk_chunks {
        if stats.non_d4 != resident_stats.non_d4
            || stats.max_array != resident_stats.max_array
            || stats.large_arrays != resident_stats.large_arrays
            || stats.fractional != resident_stats.fractional
        {
            return Err(bad());
        }
    } else if stats.non_d4 < resident_stats.non_d4
        || stats.max_array < resident_stats.max_array
        || stats.large_arrays < resident_stats.large_arrays
        || stats.fractional < resident_stats.fractional
        || stats.non_d4 > total_library_refs
        || stats.large_arrays > total_library_arefs
        || stats.fractional > total_library_arefs
        || (total_library_arefs == 0 && stats.max_array != 0)
        || (total_library_arefs > 0 && stats.max_array == 0)
        || (stats.large_arrays > 0 && stats.max_array <= 4096)
        || (stats.large_arrays == 0 && stats.max_array > 4096)
    {
        return Err(bad());
    }

    Ok(())
}

fn extent_contained_in(inner: Extent, outer: Extent) -> bool {
    match (inner, outer) {
        (Extent::Empty, _) => true,
        (_, Extent::Unknown) => true,
        (Extent::Known(a), Extent::Known(b)) => {
            a.min[0] >= b.min[0]
                && a.min[1] >= b.min[1]
                && a.max[0] <= b.max[0]
                && a.max[1] <= b.max[1]
        }
        _ => false,
    }
}
