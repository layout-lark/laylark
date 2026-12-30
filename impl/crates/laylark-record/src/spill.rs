//! Bounded-memory spillable byte storage and LRU page pooling.
//!
//! Workspaces below `SpillConfig::memory_threshold_bytes` stay completely in RAM
//! with zero temporary files and zero disk I/O. Larger workspaces spill
//! sequentially in coarse chunks to an RAII-managed temporary file up to
//! `SpillConfig::max_disk_bytes`, supporting positional range reads
//! (`ReadAt + Send + Sync`) and deterministic cleanup on drop.

use std::{
    collections::BTreeMap,
    fmt,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(not(target_arch = "wasm32"))]
use crate::verify_hash;
use crate::{
    Hash, RecordError, Result,
    blob::ReadAt,
    wire::{index, size},
};

/// Default threshold below which recordings stay purely in RAM (64 MiB).
pub const DEFAULT_MEMORY_THRESHOLD_BYTES: u64 = 64 << 20;
/// Default ceiling for temporary spill files on disk (2 GiB).
pub const DEFAULT_MAX_DISK_BYTES: u64 = 2 << 30;
/// Default ceiling for memory-budget-scaled temporary spill files (16 GiB).
pub const DEFAULT_SCALED_MAX_DISK_BYTES: u64 = 16 << 30;
/// Default sequential flush chunk size for spilled data (16 MiB).
pub const DEFAULT_CHUNK_BYTES: usize = 16 << 20;
/// Default bounded LRU cache budget for lazy page reads (32 MiB).
pub const DEFAULT_PAGE_CACHE_BYTES: u64 = 32 << 20;

const MIN_CHUNK_BYTES: usize = 64 * 1024;
const MAX_CHUNK_BYTES: usize = 64 << 20;
const HASH_CHUNK_BYTES: usize = 64 * 1024;

/// Structured error returned inside `io::Error` / `RecordError::Io` when a spill
/// would exceed `SpillConfig::max_disk_bytes`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpillDiskLimit {
    pub attempted: u64,
    pub limit: u64,
}

impl fmt::Display for SpillDiskLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "temporary spill storage limit exceeded ({} bytes requested, limit {} bytes)",
            self.attempted, self.limit
        )
    }
}

impl std::error::Error for SpillDiskLimit {}

/// Extract a structured `SpillDiskLimit` from a `RecordError`, if present.
pub fn spill_disk_limit(err: &RecordError) -> Option<SpillDiskLimit> {
    let RecordError::Io(io_err) = err else {
        return None;
    };
    io_err.get_ref()?.downcast_ref::<SpillDiskLimit>().copied()
}

/// Extract a structured `SpillDiskLimit` from an `io::Error`, if present.
pub fn io_spill_disk_limit(err: &io::Error) -> Option<SpillDiskLimit> {
    err.get_ref()?.downcast_ref::<SpillDiskLimit>().copied()
}

fn disk_limit_io(attempted: u64, limit: u64) -> io::Error {
    io::Error::other(SpillDiskLimit { attempted, limit })
}

/// Configuration for automatic RAM-to-disk spilling.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpillConfig {
    /// Cumulative bytes kept in RAM before transitioning to a temporary spill file.
    pub memory_threshold_bytes: u64,
    /// Hard upper bound on temporary spill file size.
    pub max_disk_bytes: u64,
    /// Sequential write buffer chunk size once spilled.
    pub chunk_bytes: usize,
    /// Bounded LRU cache capacity for lazy page/range reads.
    pub page_cache_bytes: u64,
    /// Optional directory for temporary spill files (defaults to `std::env::temp_dir()`).
    pub dir: Option<PathBuf>,
}

impl Default for SpillConfig {
    fn default() -> Self {
        Self {
            memory_threshold_bytes: DEFAULT_MEMORY_THRESHOLD_BYTES,
            max_disk_bytes: DEFAULT_MAX_DISK_BYTES,
            chunk_bytes: DEFAULT_CHUNK_BYTES,
            page_cache_bytes: DEFAULT_PAGE_CACHE_BYTES,
            dir: None,
        }
    }
}

impl SpillConfig {
    /// Pure in-memory mode that never creates temporary files.
    pub fn disabled() -> Self {
        Self {
            memory_threshold_bytes: u64::MAX,
            max_disk_bytes: u64::MAX,
            chunk_bytes: DEFAULT_CHUNK_BYTES,
            page_cache_bytes: DEFAULT_PAGE_CACHE_BYTES,
            dir: None,
        }
    }

    /// Derive proportional spill thresholds from an effective memory budget `M`.
    ///
    /// - `memory_threshold_bytes = clamp(M / 4, 4 MiB, 1 GiB)`
    /// - `page_cache_bytes       = clamp(M / 8, 4 MiB, 256 MiB)`
    /// - `chunk_bytes            = clamp(M / 16, 1 MiB, 16 MiB)`
    /// - `max_disk_bytes         = 16 GiB`
    pub fn for_memory_budget(memory_bytes: u64, dir: Option<PathBuf>) -> Self {
        let memory_threshold_bytes = (memory_bytes / 4).clamp(4 << 20, 1 << 30);
        let page_cache_bytes = (memory_bytes / 8).clamp(4 << 20, 256 << 20);
        let chunk_u64 = (memory_bytes / 16).clamp(1 << 20, 16 << 20);
        let chunk_bytes = usize::try_from(chunk_u64).unwrap_or(16 << 20);
        Self {
            memory_threshold_bytes,
            max_disk_bytes: DEFAULT_SCALED_MAX_DISK_BYTES,
            chunk_bytes,
            page_cache_bytes,
            dir,
        }
    }

    /// Construct defaults with optional environment variable overrides:
    /// - `LAYLARK_SPILL_THRESHOLD_BYTES`
    /// - `LAYLARK_SPILL_MAX_BYTES`
    /// - `LAYLARK_SPILL_CHUNK_BYTES`
    /// - `LAYLARK_SPILL_CACHE_BYTES`
    /// - `LAYLARK_SPILL_DIR`
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Ok(v) = std::env::var("LAYLARK_SPILL_THRESHOLD_BYTES")
            && let Ok(n) = v.trim().parse::<u64>()
        {
            cfg.memory_threshold_bytes = n;
        }
        if let Ok(v) = std::env::var("LAYLARK_SPILL_MAX_BYTES")
            && let Ok(n) = v.trim().parse::<u64>()
        {
            cfg.max_disk_bytes = n;
        }
        if let Ok(v) = std::env::var("LAYLARK_SPILL_CHUNK_BYTES")
            && let Ok(n) = v.trim().parse::<usize>()
        {
            cfg.chunk_bytes = n.clamp(MIN_CHUNK_BYTES, MAX_CHUNK_BYTES);
        }
        if let Ok(v) = std::env::var("LAYLARK_SPILL_CACHE_BYTES")
            && let Ok(n) = v.trim().parse::<u64>()
        {
            cfg.page_cache_bytes = n;
        }
        if let Ok(v) = std::env::var("LAYLARK_SPILL_DIR") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.dir = Some(PathBuf::from(trimmed));
            }
        }
        cfg
    }

    pub fn effective_chunk_bytes(&self) -> usize {
        self.chunk_bytes.clamp(MIN_CHUNK_BYTES, MAX_CHUNK_BYTES)
    }

    pub fn is_enabled(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.memory_threshold_bytes < u64::MAX
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::{
        fs::{self, File, OpenOptions},
        io::{Seek, SeekFrom},
        sync::atomic::{AtomicU64, AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    pub(super) struct SpilledFile {
        file: Option<File>,
        #[cfg(windows)]
        readers: Vec<File>,
        #[cfg(windows)]
        next_reader: AtomicUsize,
        #[cfg(not(unix))]
        io_lock: Mutex<()>,
        path: PathBuf,
        len: AtomicU64,
    }

    impl fmt::Debug for SpilledFile {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("SpilledFile")
                .field("path", &self.path)
                .field("len", &self.len())
                .finish()
        }
    }

    impl SpilledFile {
        pub(super) fn create(dir: Option<&Path>) -> io::Result<Self> {
            let base = match dir {
                Some(d) => {
                    fs::create_dir_all(d)?;
                    d.to_path_buf()
                }
                None => std::env::temp_dir(),
            };
            let pid = std::process::id();
            let mut last_err = None;
            for _ in 0..32 {
                let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
                let nanos =
                    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                let path = base.join(format!("laylark-spill-{pid}-{seq}-{nanos}.bin"));
                let mut opts = OpenOptions::new();
                opts.read(true).write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                match opts.open(&path) {
                    Ok(file) => {
                        // On Windows, open a dedicated read-only handle immediately so
                        // concurrent reads never share the write handle's FILE_OBJECT pointer
                        // during appendable `SpillPagePool` operations.
                        #[cfg(windows)]
                        let readers = File::open(&path).into_iter().collect();
                        return Ok(Self {
                            file: Some(file),
                            #[cfg(windows)]
                            readers,
                            #[cfg(windows)]
                            next_reader: AtomicUsize::new(0),
                            #[cfg(not(unix))]
                            io_lock: Mutex::new(()),
                            path,
                            len: AtomicU64::new(0),
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        last_err = Some(e);
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(last_err.unwrap_or_else(|| io::Error::other("failed to allocate spill file")))
        }

        /// Append bytes sequentially to the end of the spill file.
        /// Callers must serialize concurrent writers (e.g. via `&mut` or a mutex).
        pub(super) fn append_all(&self, data: &[u8]) -> io::Result<u64> {
            let cur = self.len.load(Ordering::Acquire);
            if data.is_empty() {
                return Ok(cur);
            }
            let next = cur
                .checked_add(data.len() as u64)
                .ok_or_else(|| io::Error::other("spill file length overflow"))?;
            let mut file =
                self.file.as_ref().ok_or_else(|| io::Error::other("spill file closed"))?;
            #[cfg(not(unix))]
            let _guard =
                self.io_lock.lock().map_err(|_| io::Error::other("spill io lock poisoned"))?;
            file.seek(SeekFrom::Start(cur))?;
            file.write_all(data)?;
            self.len.store(next, Ordering::Release);
            Ok(next)
        }

        pub(super) fn flush_file(&self) -> io::Result<()> {
            if let Some(mut file) = self.file.as_ref() {
                file.flush()?;
            }
            Ok(())
        }

        pub(super) fn seal_for_reads(&mut self) -> io::Result<()> {
            self.flush_file()?;
            #[cfg(windows)]
            while self.readers.len() < 4 {
                if let Ok(reader) = File::open(&self.path) {
                    self.readers.push(reader);
                } else {
                    break;
                }
            }
            Ok(())
        }

        pub(super) fn len(&self) -> u64 {
            self.len.load(Ordering::Acquire)
        }

        pub(super) fn path(&self) -> &Path {
            &self.path
        }

        pub(super) fn read_at_bytes(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
            let len = self.len();
            if offset >= len || buf.is_empty() {
                return Ok(0);
            }
            let count = index((len - offset).min(size(buf.len())?))?;
            let slice = &mut buf[..count];
            #[cfg(windows)]
            let n = {
                if !self.readers.is_empty() {
                    let idx = self.next_reader.fetch_add(1, Ordering::Relaxed) % self.readers.len();
                    std::os::windows::fs::FileExt::seek_read(&self.readers[idx], slice, offset)?
                } else {
                    let _guard = self
                        .io_lock
                        .lock()
                        .map_err(|_| io::Error::other("spill io lock poisoned"))?;
                    let handle =
                        self.file.as_ref().ok_or_else(|| io::Error::other("spill file closed"))?;
                    std::os::windows::fs::FileExt::seek_read(handle, slice, offset)?
                }
            };
            #[cfg(unix)]
            let n = {
                let handle =
                    self.file.as_ref().ok_or_else(|| io::Error::other("spill file closed"))?;
                std::os::unix::fs::FileExt::read_at(handle, slice, offset)?
            };
            #[cfg(not(any(unix, windows)))]
            let n = {
                use std::io::Read;
                let _guard =
                    self.io_lock.lock().map_err(|_| io::Error::other("spill io lock poisoned"))?;
                let mut handle =
                    self.file.as_ref().ok_or_else(|| io::Error::other("spill file closed"))?;
                handle.seek(SeekFrom::Start(offset))?;
                handle.read(slice)?
            };
            Ok(n)
        }
    }

    impl Drop for SpilledFile {
        fn drop(&mut self) {
            // Release every open handle before unlinking so Windows deletes cleanly.
            #[cfg(windows)]
            self.readers.clear();
            self.file.take();
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Clone, Debug)]
enum Inner {
    Memory(Arc<[u8]>),
    #[cfg(not(target_arch = "wasm32"))]
    Spilled(Arc<native::SpilledFile>),
}

/// Immutable byte storage backed either by RAM or an RAII-managed temporary spill file.
///
/// Implements `ReadAt + Send + Sync` so `Sidecar::open` and parallel renderers can read
/// exact byte ranges lazily without loading the whole container into memory.
#[derive(Clone, Debug)]
pub struct SpillStore(Inner);

impl Default for SpillStore {
    fn default() -> Self {
        Self(Inner::Memory(Arc::from([])))
    }
}

impl SpillStore {
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self(Inner::Memory(Arc::from(bytes)))
    }

    pub fn from_arc(bytes: Arc<[u8]>) -> Self {
        Self(Inner::Memory(bytes))
    }

    pub fn is_spilled(&self) -> bool {
        match &self.0 {
            Inner::Memory(_) => false,
            #[cfg(not(target_arch = "wasm32"))]
            Inner::Spilled(_) => true,
        }
    }

    /// Borrow contiguous bytes if resident in RAM; returns `None` when spilled to disk.
    pub fn as_slice(&self) -> Option<&[u8]> {
        match &self.0 {
            Inner::Memory(bytes) => Some(bytes.as_ref()),
            #[cfg(not(target_arch = "wasm32"))]
            Inner::Spilled(_) => None,
        }
    }

    pub fn len(&self) -> u64 {
        match &self.0 {
            Inner::Memory(bytes) => bytes.len() as u64,
            #[cfg(not(target_arch = "wasm32"))]
            Inner::Spilled(file) => file.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bytes currently occupied on disk (0 for pure in-memory stores).
    pub fn disk_bytes(&self) -> u64 {
        match &self.0 {
            Inner::Memory(_) => 0,
            #[cfg(not(target_arch = "wasm32"))]
            Inner::Spilled(file) => file.len(),
        }
    }

    /// Path of the backing temporary file when spilled (for diagnostics and cleanup tests).
    pub fn spill_path(&self) -> Option<&Path> {
        match &self.0 {
            Inner::Memory(_) => None,
            #[cfg(not(target_arch = "wasm32"))]
            Inner::Spilled(file) => Some(file.path()),
        }
    }

    /// Stream-compute the BLAKE3 digest without materializing spilled bytes into RAM.
    pub fn hash(&self) -> Result<Hash> {
        if let Some(bytes) = self.as_slice() {
            return Ok(Hash::of(bytes));
        }
        let mut hasher = blake3::Hasher::new();
        let total = self.len();
        let mut buf = vec![0u8; HASH_CHUNK_BYTES];
        let mut offset = 0u64;
        while offset < total {
            let n = index((total - offset).min(HASH_CHUNK_BYTES as u64))?;
            crate::blob::read_exact_at(self, offset, &mut buf[..n])?;
            hasher.update(&buf[..n]);
            offset += n as u64;
        }
        Ok(Hash(*hasher.finalize().as_bytes()))
    }

    /// Read an exact byte range into a newly allocated `Vec<u8>`.
    pub fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>> {
        if offset.checked_add(length).is_none_or(|end| end > self.len()) {
            return Err(RecordError::Format("spill range outside store bounds"));
        }
        let n = index(length)?;
        let mut out = Vec::new();
        out.try_reserve_exact(n).map_err(|_| RecordError::Capacity)?;
        out.resize(n, 0);
        crate::blob::read_exact_at(self, offset, &mut out)?;
        Ok(out)
    }

    /// Materialize the full byte payload (only for rare explicit export endpoints).
    pub fn read_all(&self) -> Result<Vec<u8>> {
        self.read_range(0, self.len())
    }

    /// Streaming byte-for-byte equality comparison without loading spilled files into RAM.
    pub fn eq_store(&self, other: &Self) -> Result<bool> {
        if self.len() != other.len() {
            return Ok(false);
        }
        if let (Some(a), Some(b)) = (self.as_slice(), other.as_slice()) {
            return Ok(a == b);
        }
        let total = self.len();
        let mut a = vec![0u8; HASH_CHUNK_BYTES];
        let mut b = vec![0u8; HASH_CHUNK_BYTES];
        let mut offset = 0u64;
        while offset < total {
            let n = index((total - offset).min(HASH_CHUNK_BYTES as u64))?;
            crate::blob::read_exact_at(self, offset, &mut a[..n])?;
            crate::blob::read_exact_at(other, offset, &mut b[..n])?;
            if a[..n] != b[..n] {
                return Ok(false);
            }
            offset += n as u64;
        }
        Ok(true)
    }

    /// Streaming equality against an in-memory byte slice.
    pub fn eq_slice(&self, other: &[u8]) -> Result<bool> {
        if self.len() != other.len() as u64 {
            return Ok(false);
        }
        if let Some(a) = self.as_slice() {
            return Ok(a == other);
        }
        let total = self.len();
        let mut a = vec![0u8; HASH_CHUNK_BYTES];
        let mut offset = 0u64;
        while offset < total {
            let n = index((total - offset).min(HASH_CHUNK_BYTES as u64))?;
            crate::blob::read_exact_at(self, offset, &mut a[..n])?;
            let start = index(offset)?;
            if a[..n] != other[start..start + n] {
                return Ok(false);
            }
            offset += n as u64;
        }
        Ok(true)
    }

    /// Create an owned sub-range `ReadAt` view into this store.
    pub fn slice(&self, start: u64, length: u64) -> Result<SpillSlice> {
        if start.checked_add(length).is_none_or(|end| end > self.len()) {
            return Err(RecordError::Format("spill slice outside store bounds"));
        }
        Ok(SpillSlice { store: self.clone(), start, length })
    }
}

impl ReadAt for SpillStore {
    fn length(&self) -> u64 {
        self.len()
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        match &self.0 {
            Inner::Memory(bytes) => bytes.read_at(offset, buffer),
            #[cfg(not(target_arch = "wasm32"))]
            Inner::Spilled(file) => file.read_at_bytes(offset, buffer),
        }
    }
}

impl ReadAt for &SpillStore {
    fn length(&self) -> u64 {
        (*self).length()
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        (*self).read_at(offset, buffer)
    }
}

/// Owned sub-range reader over a `SpillStore`, usable as a `Block` byte source.
#[derive(Clone, Debug)]
pub struct SpillSlice {
    store: SpillStore,
    start: u64,
    length: u64,
}

impl SpillSlice {
    pub fn from_arc(bytes: Arc<[u8]>) -> Self {
        let length = bytes.len() as u64;
        Self { store: SpillStore::from_arc(bytes), start: 0, length }
    }
}

impl ReadAt for SpillSlice {
    fn length(&self) -> u64 {
        self.length
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        if offset >= self.length {
            return Ok(0);
        }
        let count = index((self.length - offset).min(size(buffer.len())?))?;
        self.store.read_at(self.start + offset, &mut buffer[..count])
    }
}

enum WriterState {
    Memory(Vec<u8>),
    #[cfg(not(target_arch = "wasm32"))]
    Spilled {
        file: native::SpilledFile,
        pending: Vec<u8>,
    },
}

/// Sequential writer that stays purely in RAM up to `memory_threshold_bytes`, then
/// spills in coarse `chunk_bytes` writes up to `max_disk_bytes`.
pub struct SpillWriter {
    config: SpillConfig,
    #[cfg(not(target_arch = "wasm32"))]
    chunk_bytes: usize,
    written: u64,
    state: WriterState,
}

/// Finalized output of `SpillWriter::finish_split`, preserving the actual
/// backing without an extra copy when writes stayed in RAM.
#[derive(Debug)]
pub enum FinishedSpill {
    Memory(Vec<u8>),
    Spilled(SpillStore),
}

impl SpillWriter {
    pub fn new(config: SpillConfig) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let chunk_bytes = config.effective_chunk_bytes();
        Self {
            config,
            #[cfg(not(target_arch = "wasm32"))]
            chunk_bytes,
            written: 0,
            state: WriterState::Memory(Vec::new()),
        }
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn is_spilled(&self) -> bool {
        match &self.state {
            WriterState::Memory(_) => false,
            #[cfg(not(target_arch = "wasm32"))]
            WriterState::Spilled { .. } => true,
        }
    }

    /// Finalize writes and return the actual backing (`Memory` or `Spilled`).
    pub fn finish_split(self) -> Result<FinishedSpill> {
        match self.state {
            WriterState::Memory(bytes) => Ok(FinishedSpill::Memory(bytes)),
            #[cfg(not(target_arch = "wasm32"))]
            WriterState::Spilled { mut file, pending } => {
                if !pending.is_empty() {
                    file.append_all(&pending)?;
                }
                drop(pending);
                file.seal_for_reads()?;
                Ok(FinishedSpill::Spilled(SpillStore(Inner::Spilled(Arc::new(file)))))
            }
        }
    }

    /// Finalize writes and return the immutable `SpillStore`.
    pub fn finish(self) -> Result<SpillStore> {
        match self.finish_split()? {
            FinishedSpill::Memory(bytes) => Ok(SpillStore::from_vec(bytes)),
            FinishedSpill::Spilled(store) => Ok(store),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn transition_to_disk(&mut self, incoming: u64) -> io::Result<()> {
        let attempted = self
            .written
            .checked_add(incoming)
            .ok_or_else(|| disk_limit_io(u64::MAX, self.config.max_disk_bytes))?;
        if attempted > self.config.max_disk_bytes {
            return Err(disk_limit_io(attempted, self.config.max_disk_bytes));
        }
        let file = native::SpilledFile::create(self.config.dir.as_deref())?;
        let existing = match &mut self.state {
            WriterState::Memory(buf) => std::mem::take(buf),
            WriterState::Spilled { .. } => return Ok(()),
        };
        if !existing.is_empty() {
            file.append_all(&existing)?;
        }
        drop(existing);
        self.state = WriterState::Spilled { file, pending: Vec::new() };
        Ok(())
    }
}

impl Write for SpillWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let incoming = buf.len() as u64;
        let next_total = self
            .written
            .checked_add(incoming)
            .ok_or_else(|| disk_limit_io(u64::MAX, self.config.max_disk_bytes))?;

        match &mut self.state {
            WriterState::Memory(mem) => {
                #[cfg(not(target_arch = "wasm32"))]
                if self.config.is_enabled() && next_total > self.config.memory_threshold_bytes {
                    self.transition_to_disk(incoming)?;
                    return self.write(buf);
                }
                mem.try_reserve(buf.len())
                    .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
                mem.extend_from_slice(buf);
                self.written = next_total;
                Ok(buf.len())
            }
            #[cfg(not(target_arch = "wasm32"))]
            WriterState::Spilled { file, pending } => {
                if next_total > self.config.max_disk_bytes {
                    return Err(disk_limit_io(next_total, self.config.max_disk_bytes));
                }
                if pending.len().saturating_add(buf.len()) >= self.chunk_bytes {
                    if !pending.is_empty() {
                        file.append_all(pending)?;
                        pending.clear();
                    }
                    if buf.len() >= self.chunk_bytes {
                        file.append_all(buf)?;
                    } else {
                        pending
                            .try_reserve(buf.len())
                            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
                        pending.extend_from_slice(buf);
                    }
                } else {
                    pending
                        .try_reserve(buf.len())
                        .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
                    pending.extend_from_slice(buf);
                }
                self.written = next_total;
                Ok(buf.len())
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if let WriterState::Spilled { file, pending } = &mut self.state {
            if !pending.is_empty() {
                file.append_all(pending)?;
                pending.clear();
            }
            file.flush_file()?;
        }
        Ok(())
    }
}

/// Deterministic bounded-byte LRU cache for content-addressed page/blob payloads.
#[derive(Debug)]
pub struct ByteLru {
    entries: BTreeMap<Hash, (u64, Arc<[u8]>)>,
    age: BTreeMap<u64, Hash>,
    clock: u64,
    used: u64,
    cap: u64,
    hits: u64,
    misses: u64,
}

impl ByteLru {
    pub fn new(cap: u64) -> Self {
        Self {
            entries: BTreeMap::new(),
            age: BTreeMap::new(),
            clock: 0,
            used: 0,
            cap,
            hits: 0,
            misses: 0,
        }
    }

    pub fn used_bytes(&self) -> u64 {
        self.used
    }

    pub fn cap_bytes(&self) -> u64 {
        self.cap
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn get(&mut self, key: Hash) -> Option<Arc<[u8]>> {
        let Some((stamp, value)) = self.entries.get_mut(&key) else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        self.clock = self.clock.wrapping_add(1);
        self.age.remove(stamp);
        *stamp = self.clock;
        self.age.insert(*stamp, key);
        Some(Arc::clone(value))
    }

    pub fn insert(&mut self, key: Hash, value: Arc<[u8]>) {
        let len = value.len() as u64;
        if self.cap == 0 || len > self.cap {
            return;
        }
        if let Some((old_stamp, old_val)) = self.entries.remove(&key) {
            self.age.remove(&old_stamp);
            self.used = self.used.saturating_sub(old_val.len() as u64);
        }
        while self.used.saturating_add(len) > self.cap {
            let Some((_, victim)) = self.age.pop_first() else {
                break;
            };
            if let Some((_, evicted)) = self.entries.remove(&victim) {
                self.used = self.used.saturating_sub(evicted.len() as u64);
            }
        }
        self.clock = self.clock.wrapping_add(1);
        self.used = self.used.saturating_add(len);
        self.entries.insert(key, (self.clock, value));
        self.age.insert(self.clock, key);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.age.clear();
        self.used = 0;
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct SpilledPoolState {
    file: Arc<native::SpilledFile>,
    pending: Vec<u8>,
    /// Start offset in the logical stream of `pending[0]`.
    flushed_len: u64,
    total_len: u64,
    index: BTreeMap<Hash, (u64, u32)>,
}

enum PoolBacking {
    Memory {
        pages: BTreeMap<Hash, Arc<[u8]>>,
        bytes: u64,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Spilled(SpilledPoolState),
}

struct PoolInner {
    backing: PoolBacking,
    #[cfg(not(target_arch = "wasm32"))]
    lru: ByteLru,
}

/// Content-addressed page pool used during evaluation.
///
/// Uses interior locking so cell freezing can stream completed pages directly
/// into the pool while reading earlier donor pages. Stays purely in RAM while
/// cumulative unique page bytes do not exceed `SpillConfig::memory_threshold_bytes`.
pub struct SpillPagePool {
    config: SpillConfig,
    #[cfg(not(target_arch = "wasm32"))]
    chunk_bytes: usize,
    inner: Mutex<PoolInner>,
}

impl fmt::Debug for SpillPagePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpillPagePool")
            .field("spilled", &self.is_spilled())
            .field("disk_bytes", &self.disk_bytes())
            .finish()
    }
}

impl Default for SpillPagePool {
    fn default() -> Self {
        Self::new(SpillConfig::disabled())
    }
}

impl SpillPagePool {
    pub fn new(config: SpillConfig) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let chunk_bytes = config.effective_chunk_bytes();
        #[cfg(not(target_arch = "wasm32"))]
        let lru_cap = config.page_cache_bytes;
        Self {
            config,
            #[cfg(not(target_arch = "wasm32"))]
            chunk_bytes,
            inner: Mutex::new(PoolInner {
                backing: PoolBacking::Memory { pages: BTreeMap::new(), bytes: 0 },
                #[cfg(not(target_arch = "wasm32"))]
                lru: ByteLru::new(lru_cap),
            }),
        }
    }

    pub fn is_spill_enabled(&self) -> bool {
        self.config.is_enabled()
    }

    pub fn config(&self) -> &SpillConfig {
        &self.config
    }

    pub fn is_spilled(&self) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        match &guard.backing {
            PoolBacking::Memory { .. } => false,
            #[cfg(not(target_arch = "wasm32"))]
            PoolBacking::Spilled(_) => true,
        }
    }

    pub fn disk_bytes(&self) -> u64 {
        let Ok(guard) = self.inner.lock() else {
            return 0;
        };
        match &guard.backing {
            PoolBacking::Memory { .. } => 0,
            #[cfg(not(target_arch = "wasm32"))]
            PoolBacking::Spilled(state) => state.total_len,
        }
    }

    pub fn spill_path(&self) -> Option<PathBuf> {
        let guard = self.inner.lock().ok()?;
        match &guard.backing {
            PoolBacking::Memory { .. } => None,
            #[cfg(not(target_arch = "wasm32"))]
            PoolBacking::Spilled(state) => Some(state.file.path().to_path_buf()),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, PoolInner>> {
        self.inner.lock().map_err(|_| io::Error::other("spill page pool lock poisoned").into())
    }

    pub fn insert(&self, hash: Hash, bytes: &[u8]) -> Result<()> {
        self.insert_delta(hash, bytes).map(|_| ())
    }

    pub fn insert_arc(&self, hash: Hash, bytes: Arc<[u8]>) -> Result<()> {
        self.insert_arc_delta(hash, bytes).map(|_| ())
    }

    /// Logical RAM footprint currently accounted for this pool (unique page bytes
    /// while resident in RAM, or 64 bytes per index entry once spilled to disk).
    pub fn resident_bytes(&self) -> u64 {
        let Ok(guard) = self.inner.lock() else {
            return 0;
        };
        Self::backing_resident_bytes(&guard.backing)
    }

    /// Positive RAM bytes that inserting `(hash, len)` is expected to add before
    /// the write occurs. Returns `0` on deduplication hits or when transitioning
    /// resident pages to disk lowers RAM usage.
    pub fn predicted_ram_charge(&self, hash: Hash, len: u64) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        const SPILLED_ENTRY_BYTES: u64 = 64;
        let Ok(guard) = self.inner.lock() else {
            return len;
        };
        match &guard.backing {
            PoolBacking::Memory { pages, bytes } => {
                let _ = bytes;
                if pages.contains_key(&hash) {
                    return 0;
                }
                #[cfg(not(target_arch = "wasm32"))]
                if self.config.is_enabled()
                    && bytes.saturating_add(len) > self.config.memory_threshold_bytes
                {
                    let next_entries = (pages.len() as u64).saturating_add(1);
                    let spilled_ram = next_entries.saturating_mul(SPILLED_ENTRY_BYTES);
                    return spilled_ram.saturating_sub(*bytes);
                }
                len
            }
            #[cfg(not(target_arch = "wasm32"))]
            PoolBacking::Spilled(state) => {
                if state.index.contains_key(&hash) {
                    0
                } else {
                    SPILLED_ENTRY_BYTES
                }
            }
        }
    }

    /// Insert a page and return the signed change in logical resident RAM bytes:
    /// - `0` for duplicate hashes
    /// - `+(bytes.len())` while staying in RAM
    /// - negative when the insert triggers transitioning resident pages to disk
    /// - `+64` for a new index entry once spilled
    pub fn insert_delta(&self, hash: Hash, bytes: &[u8]) -> Result<i64> {
        let mut guard = self.lock()?;
        self.insert_locked(&mut guard, hash, bytes, None)
    }

    /// Insert an `Arc<[u8]>` page and return the signed change in logical resident RAM bytes.
    pub fn insert_arc_delta(&self, hash: Hash, bytes: Arc<[u8]>) -> Result<i64> {
        let mut guard = self.lock()?;
        let slice_ref = Arc::clone(&bytes);
        self.insert_locked(&mut guard, hash, &slice_ref, Some(bytes))
    }

    fn backing_resident_bytes(backing: &PoolBacking) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        const SPILLED_ENTRY_BYTES: u64 = 64;
        match backing {
            PoolBacking::Memory { bytes, .. } => *bytes,
            #[cfg(not(target_arch = "wasm32"))]
            PoolBacking::Spilled(state) => {
                (state.index.len() as u64).saturating_mul(SPILLED_ENTRY_BYTES)
            }
        }
    }

    fn signed_delta(before: u64, after: u64) -> i64 {
        if after >= before {
            i64::try_from(after - before).unwrap_or(i64::MAX)
        } else {
            let diff = before - after;
            i64::try_from(diff).map_or(i64::MIN, |v| -v)
        }
    }

    fn insert_locked(
        &self,
        guard: &mut PoolInner,
        hash: Hash,
        bytes: &[u8],
        owned: Option<Arc<[u8]>>,
    ) -> Result<i64> {
        let len = bytes.len() as u64;
        let _len32 = u32::try_from(bytes.len()).map_err(|_| RecordError::Limit)?;
        let before = Self::backing_resident_bytes(&guard.backing);
        match &mut guard.backing {
            PoolBacking::Memory { pages, bytes: total } => {
                if pages.contains_key(&hash) {
                    return Ok(0);
                }
                let next_total = total.checked_add(len).ok_or(RecordError::Limit)?;
                #[cfg(not(target_arch = "wasm32"))]
                if self.config.is_enabled() && next_total > self.config.memory_threshold_bytes {
                    self.transition_to_disk_locked(guard, len)?;
                    self.insert_locked(guard, hash, bytes, None)?;
                    let after = Self::backing_resident_bytes(&guard.backing);
                    return Ok(Self::signed_delta(before, after));
                }
                let arc = match owned {
                    Some(arc) => arc,
                    None => {
                        let mut copy = Vec::new();
                        copy.try_reserve_exact(bytes.len()).map_err(|_| RecordError::Capacity)?;
                        copy.extend_from_slice(bytes);
                        Arc::from(copy)
                    }
                };
                pages.insert(hash, arc);
                *total = next_total;
                Ok(Self::signed_delta(before, next_total))
            }
            #[cfg(not(target_arch = "wasm32"))]
            PoolBacking::Spilled(state) => {
                if state.index.contains_key(&hash) {
                    return Ok(0);
                }
                let next_total = state.total_len.checked_add(len).ok_or_else(|| {
                    RecordError::Io(disk_limit_io(u64::MAX, self.config.max_disk_bytes))
                })?;
                if next_total > self.config.max_disk_bytes {
                    return Err(RecordError::Io(disk_limit_io(
                        next_total,
                        self.config.max_disk_bytes,
                    )));
                }
                let offset = state.total_len;
                if state.pending.len().saturating_add(bytes.len()) >= self.chunk_bytes {
                    if !state.pending.is_empty() {
                        state.flushed_len = state.file.append_all(&state.pending)?;
                        state.pending.clear();
                    }
                    if bytes.len() >= self.chunk_bytes {
                        state.flushed_len = state.file.append_all(bytes)?;
                    } else {
                        state
                            .pending
                            .try_reserve(bytes.len())
                            .map_err(|_| RecordError::Capacity)?;
                        state.pending.extend_from_slice(bytes);
                    }
                } else {
                    state.pending.try_reserve(bytes.len()).map_err(|_| RecordError::Capacity)?;
                    state.pending.extend_from_slice(bytes);
                }
                state.total_len = next_total;
                state.index.insert(hash, (offset, _len32));
                let after = Self::backing_resident_bytes(&guard.backing);
                Ok(Self::signed_delta(before, after))
            }
        }
    }

    pub fn get(&self, hash: Hash) -> Result<Option<Arc<[u8]>>> {
        #[cfg(not(target_arch = "wasm32"))]
        let disk_read: Option<(Arc<native::SpilledFile>, u64, usize)>;
        {
            #[cfg(not(target_arch = "wasm32"))]
            let mut guard = self.lock()?;
            #[cfg(target_arch = "wasm32")]
            let guard = self.lock()?;
            #[cfg(not(target_arch = "wasm32"))]
            let PoolInner { backing, lru } = &mut *guard;
            #[cfg(target_arch = "wasm32")]
            let PoolInner { backing } = &*guard;
            match backing {
                PoolBacking::Memory { pages, .. } => return Ok(pages.get(&hash).cloned()),
                #[cfg(not(target_arch = "wasm32"))]
                PoolBacking::Spilled(state) => {
                    let Some(&(offset, len)) = state.index.get(&hash) else {
                        return Ok(None);
                    };
                    if let Some(hit) = lru.get(hash) {
                        return Ok(Some(hit));
                    }
                    let len_usize = len as usize;
                    if offset >= state.flushed_len {
                        let start = index(offset - state.flushed_len)?;
                        let end = start.checked_add(len_usize).ok_or(RecordError::Limit)?;
                        let slice = state
                            .pending
                            .get(start..end)
                            .ok_or(RecordError::Format("spilled page offset out of range"))?;
                        let mut buf = Vec::new();
                        buf.try_reserve_exact(len_usize).map_err(|_| RecordError::Capacity)?;
                        buf.extend_from_slice(slice);
                        verify_hash(hash, &buf)?;
                        let arc: Arc<[u8]> = Arc::from(buf);
                        lru.insert(hash, Arc::clone(&arc));
                        return Ok(Some(arc));
                    }
                    disk_read = Some((Arc::clone(&state.file), offset, len_usize));
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some((file, offset, len_usize)) = disk_read else {
                return Ok(None);
            };
            let mut buf = Vec::new();
            buf.try_reserve_exact(len_usize).map_err(|_| RecordError::Capacity)?;
            buf.resize(len_usize, 0);
            let mut got = 0usize;
            while got < len_usize {
                let n = file.read_at_bytes(offset + got as u64, &mut buf[got..])?;
                if n == 0 {
                    return Err(RecordError::Format("truncated spilled page read"));
                }
                got += n;
            }
            verify_hash(hash, &buf)?;
            let arc: Arc<[u8]> = Arc::from(buf);
            if let Ok(mut guard) = self.inner.lock() {
                guard.lru.insert(hash, Arc::clone(&arc));
            }
            Ok(Some(arc))
        }
    }

    /// Flush any buffered spilled pages to disk so `open_slice` can stream them
    /// directly without holding the pool lock.
    pub fn flush(&self) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut guard = self.lock()?;
            if let PoolBacking::Spilled(state) = &mut guard.backing {
                if !state.pending.is_empty() {
                    state.flushed_len = state.file.append_all(&state.pending)?;
                    state.pending.clear();
                    state.pending.shrink_to_fit();
                }
                state.file.flush_file()?;
            }
        }
        Ok(())
    }

    /// Return an owned `SpillSlice` (`ReadAt`) for streaming a page without copying
    /// its bytes into RAM.
    pub fn open_slice(&self, hash: Hash) -> Result<Option<SpillSlice>> {
        let mut guard = self.lock()?;
        match &mut guard.backing {
            PoolBacking::Memory { pages, .. } => {
                Ok(pages.get(&hash).map(|b| SpillSlice::from_arc(Arc::clone(b))))
            }
            #[cfg(not(target_arch = "wasm32"))]
            PoolBacking::Spilled(state) => {
                let Some(&(offset, len)) = state.index.get(&hash) else {
                    return Ok(None);
                };
                if offset >= state.flushed_len && !state.pending.is_empty() {
                    state.flushed_len = state.file.append_all(&state.pending)?;
                    state.pending.clear();
                }
                let store = SpillStore(Inner::Spilled(Arc::clone(&state.file)));
                Ok(Some(store.slice(offset, u64::from(len))?))
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn transition_to_disk_locked(&self, guard: &mut PoolInner, incoming: u64) -> Result<()> {
        let PoolBacking::Memory { pages, bytes } = &mut guard.backing else {
            return Ok(());
        };
        let attempted = bytes
            .checked_add(incoming)
            .ok_or_else(|| RecordError::Io(disk_limit_io(u64::MAX, self.config.max_disk_bytes)))?;
        if attempted > self.config.max_disk_bytes {
            return Err(RecordError::Io(disk_limit_io(attempted, self.config.max_disk_bytes)));
        }
        let file = Arc::new(native::SpilledFile::create(self.config.dir.as_deref())?);
        let mut index = BTreeMap::new();
        let mut pending = Vec::new();
        let mut total_len = 0u64;
        let existing = std::mem::take(pages);
        for (hash, data) in existing {
            let len32 = u32::try_from(data.len()).map_err(|_| RecordError::Limit)?;
            let offset = total_len;
            if pending.len().saturating_add(data.len()) >= self.chunk_bytes {
                if !pending.is_empty() {
                    file.append_all(&pending)?;
                    pending.clear();
                }
                if data.len() >= self.chunk_bytes {
                    file.append_all(&data)?;
                } else {
                    pending.try_reserve(data.len()).map_err(|_| RecordError::Capacity)?;
                    pending.extend_from_slice(&data);
                }
            } else {
                pending.try_reserve(data.len()).map_err(|_| RecordError::Capacity)?;
                pending.extend_from_slice(&data);
            }
            total_len = total_len.checked_add(data.len() as u64).ok_or(RecordError::Limit)?;
            index.insert(hash, (offset, len32));
        }
        if !pending.is_empty() {
            file.append_all(&pending)?;
            pending.clear();
        }
        let flushed_len = file.len();
        guard.backing =
            PoolBacking::Spilled(SpilledPoolState { file, pending, flushed_len, total_len, index });
        Ok(())
    }
}

/// Append-only temporary spill log for fixed- or variable-size binary blocks.
///
/// Backed by an RAII temporary file on native targets; automatically deleted on drop.
/// Never created when spilling is disabled or on `wasm32`.
pub struct SpillBlockLog {
    #[cfg(not(target_arch = "wasm32"))]
    file: native::SpilledFile,
    #[cfg(not(target_arch = "wasm32"))]
    max_disk_bytes: u64,
    #[cfg(not(target_arch = "wasm32"))]
    len: u64,
}

impl fmt::Debug for SpillBlockLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpillBlockLog").field("disk_bytes", &self.disk_bytes()).finish()
    }
}

impl SpillBlockLog {
    pub fn create(config: &SpillConfig) -> Result<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = config;
            Err(RecordError::Capacity)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let file = native::SpilledFile::create(config.dir.as_deref())?;
            Ok(Self { file, max_disk_bytes: config.max_disk_bytes, len: 0 })
        }
    }

    /// Append `bytes` to the log and return the byte offset where they start.
    pub fn append(&mut self, bytes: &[u8]) -> Result<u64> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = bytes;
            Err(RecordError::Capacity)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let add = bytes.len() as u64;
            let next = self
                .len
                .checked_add(add)
                .ok_or_else(|| RecordError::Io(disk_limit_io(u64::MAX, self.max_disk_bytes)))?;
            if next > self.max_disk_bytes {
                return Err(RecordError::Io(disk_limit_io(next, self.max_disk_bytes)));
            }
            let offset = self.len;
            self.len = self.file.append_all(bytes)?;
            Ok(offset)
        }
    }

    /// Read exactly `buf.len()` bytes starting at `offset`.
    pub fn read_exact(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (offset, buf);
            Err(RecordError::Capacity)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut got = 0usize;
            while got < buf.len() {
                let n = self.file.read_at_bytes(offset + got as u64, &mut buf[got..])?;
                if n == 0 {
                    return Err(RecordError::Format("truncated spilled block read"));
                }
                got += n;
            }
            Ok(())
        }
    }

    pub fn disk_bytes(&self) -> u64 {
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.len
        }
    }

    pub fn spill_path(&self) -> Option<&Path> {
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Some(self.file.path())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "laylark-spill-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn small_writer_stays_in_memory_without_temp_files() {
        let dir = temp_dir("mem");
        let cfg = SpillConfig {
            memory_threshold_bytes: 1024,
            max_disk_bytes: 8192,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: Some(dir.clone()),
        };
        let mut writer = SpillWriter::new(cfg);
        writer.write_all(&vec![0xAB; 512]).unwrap();
        assert!(!writer.is_spilled());
        let store = writer.finish().unwrap();
        assert!(!store.is_spilled());
        assert_eq!(store.disk_bytes(), 0);
        assert!(store.spill_path().is_none());
        assert_eq!(store.as_slice().unwrap().len(), 512);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn large_writer_spills_and_cleans_up_on_drop() {
        let dir = temp_dir("disk");
        let cfg = SpillConfig {
            memory_threshold_bytes: 1024,
            max_disk_bytes: 256 * 1024,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: Some(dir.clone()),
        };
        let mut expected = Vec::new();
        let mut writer = SpillWriter::new(cfg);
        for i in 0u8..16 {
            let chunk = vec![i.wrapping_mul(17); 10_000];
            writer.write_all(&chunk).unwrap();
            expected.extend_from_slice(&chunk);
        }
        assert!(writer.is_spilled());
        let store = writer.finish().unwrap();
        assert!(store.is_spilled());
        assert_eq!(store.len(), expected.len() as u64);
        assert_eq!(store.disk_bytes(), expected.len() as u64);
        let path = store.spill_path().unwrap().to_path_buf();
        assert!(path.exists());
        assert_eq!(store.hash().unwrap(), Hash::of(&expected));
        assert_eq!(store.read_range(12_345, 7_777).unwrap(), expected[12_345..12_345 + 7_777]);
        assert!(store.eq_store(&SpillStore::from_vec(expected.clone())).unwrap());
        drop(store);
        assert!(!path.exists(), "spill file must be deleted when SpillStore drops");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn writer_enforces_disk_limit_and_leaves_zero_orphans() {
        let dir = temp_dir("limit");
        let cfg = SpillConfig {
            memory_threshold_bytes: 512,
            max_disk_bytes: 2048,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: Some(dir.clone()),
        };
        let mut writer = SpillWriter::new(cfg);
        writer.write_all(&vec![1u8; 1024]).unwrap();
        assert!(writer.is_spilled());
        let err = writer.write_all(&vec![2u8; 2048]).unwrap_err();
        let limit = io_spill_disk_limit(&err).expect("structured disk limit error");
        assert_eq!(limit.limit, 2048);
        assert_eq!(limit.attempted, 3072);
        drop(writer);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn page_pool_spills_reads_lazily_and_cleans_up() {
        let dir = temp_dir("pool");
        let cfg = SpillConfig {
            memory_threshold_bytes: 2048,
            max_disk_bytes: 256 * 1024,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: Some(dir.clone()),
        };
        let pool = SpillPagePool::new(cfg);
        let mut pages = Vec::new();
        for i in 0u32..32 {
            let data: Vec<u8> = (0..1024).map(|j| ((i * 31 + j) & 0xff) as u8).collect();
            let h = Hash::of(&data);
            pool.insert(h, &data).unwrap();
            pages.push((h, data));
        }
        assert!(pool.is_spilled());
        let path = pool.spill_path().unwrap();
        assert!(path.exists());
        for (h, expected) in &pages {
            assert_eq!(pool.get(*h).unwrap().unwrap().as_ref(), expected.as_slice());
            let slice = pool.open_slice(*h).unwrap().unwrap();
            let mut buf = vec![0u8; expected.len()];
            assert_eq!(slice.read_at(0, &mut buf).unwrap(), expected.len());
            assert_eq!(buf, *expected);
        }
        drop(pool);
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn page_pool_concurrent_append_and_reads_preserve_data() {
        let dir = temp_dir("concurrent");
        let cfg = SpillConfig {
            memory_threshold_bytes: 2048,
            max_disk_bytes: 4 << 20,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: Some(dir.clone()),
        };
        let pool = Arc::new(SpillPagePool::new(cfg));
        let mut seed = Vec::new();
        for i in 0u32..48 {
            let data: Vec<u8> = (0..1024).map(|j| ((i * 29 + j * 7) & 0xff) as u8).collect();
            let h = Hash::of(&data);
            pool.insert(h, &data).unwrap();
            seed.push((h, data));
        }
        pool.flush().unwrap();
        assert!(pool.is_spilled());
        let seed = Arc::new(seed);
        let mut readers = Vec::new();
        for t in 0..4 {
            let p = Arc::clone(&pool);
            let s = Arc::clone(&seed);
            readers.push(std::thread::spawn(move || {
                for round in 0..20 {
                    for (idx, (h, expected)) in s.iter().enumerate() {
                        if (idx + round + t) % 2 == 0 {
                            let got = p.get(*h).unwrap().unwrap();
                            assert_eq!(got.as_ref(), expected.as_slice());
                        }
                    }
                }
            }));
        }
        let mut appended = Vec::new();
        for i in 48u32..240 {
            let data: Vec<u8> = (0..2048).map(|j| ((i * 53 + j * 11) & 0xff) as u8).collect();
            let h = Hash::of(&data);
            pool.insert(h, &data).unwrap();
            appended.push((h, data));
        }
        for r in readers {
            r.join().unwrap();
        }
        for (h, expected) in &appended {
            assert_eq!(pool.get(*h).unwrap().unwrap().as_ref(), expected.as_slice());
        }
        drop(pool);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn for_memory_budget_scales_and_clamps_proportionally() {
        let small = SpillConfig::for_memory_budget(4 << 20, None);
        assert_eq!(small.memory_threshold_bytes, 4 << 20);
        assert_eq!(small.page_cache_bytes, 4 << 20);
        assert_eq!(small.chunk_bytes, 1 << 20);
        assert_eq!(small.max_disk_bytes, 16 << 30);

        let default_m = SpillConfig::for_memory_budget(256 << 20, None);
        assert_eq!(default_m.memory_threshold_bytes, 64 << 20);
        assert_eq!(default_m.page_cache_bytes, 32 << 20);
        assert_eq!(default_m.chunk_bytes, 16 << 20);

        let four_gb = SpillConfig::for_memory_budget(4 << 30, Some(PathBuf::from("/tmp/spill")));
        assert_eq!(four_gb.memory_threshold_bytes, 1 << 30);
        assert_eq!(four_gb.page_cache_bytes, 256 << 20);
        assert_eq!(four_gb.chunk_bytes, 16 << 20);
        assert_eq!(four_gb.dir, Some(PathBuf::from("/tmp/spill")));

        let huge = SpillConfig::for_memory_budget(64 << 30, None);
        assert_eq!(huge.memory_threshold_bytes, 1 << 30);
        assert_eq!(huge.page_cache_bytes, 256 << 20);
        assert_eq!(huge.chunk_bytes, 16 << 20);
    }

    #[test]
    fn page_pool_insert_delta_tracks_dedup_and_spill_release() {
        let dir = temp_dir("delta");
        let cfg = SpillConfig {
            memory_threshold_bytes: 2048,
            max_disk_bytes: 256 * 1024,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: Some(dir.clone()),
        };
        let pool = SpillPagePool::new(cfg);
        let p0 = vec![1u8; 1024];
        let h0 = Hash::of(&p0);
        assert_eq!(pool.predicted_ram_charge(h0, 1024), 1024);
        assert_eq!(pool.insert_delta(h0, &p0).unwrap(), 1024);
        assert_eq!(pool.resident_bytes(), 1024);
        // Duplicate insert in RAM charges 0.
        assert_eq!(pool.predicted_ram_charge(h0, 1024), 0);
        assert_eq!(pool.insert_delta(h0, &p0).unwrap(), 0);
        assert_eq!(pool.resident_bytes(), 1024);

        let p1 = vec![2u8; 1024];
        let h1 = Hash::of(&p1);
        assert_eq!(pool.insert_delta(h1, &p1).unwrap(), 1024);
        assert_eq!(pool.resident_bytes(), 2048);

        // Next unique page exceeds 2048 threshold -> transitions to disk and frees prior RAM.
        let p2 = vec![3u8; 1024];
        let h2 = Hash::of(&p2);
        assert_eq!(pool.predicted_ram_charge(h2, 1024), 0);
        let delta = pool.insert_delta(h2, &p2).unwrap();
        assert!(pool.is_spilled());
        // 3 index entries * 64 = 192 bytes vs 2048 bytes before -> -1856 bytes.
        assert_eq!(delta, 3 * 64 - 2048);
        assert_eq!(pool.resident_bytes(), 3 * 64);

        // Duplicate insert after spill charges 0.
        assert_eq!(pool.predicted_ram_charge(h2, 1024), 0);
        assert_eq!(pool.insert_delta(h2, &p2).unwrap(), 0);

        // New unique page after spill charges 64 (index entry).
        let p3 = vec![4u8; 1024];
        let h3 = Hash::of(&p3);
        assert_eq!(pool.predicted_ram_charge(h3, 1024), 64);
        assert_eq!(pool.insert_delta(h3, &p3).unwrap(), 64);
        assert_eq!(pool.resident_bytes(), 4 * 64);

        drop(pool);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }
}
