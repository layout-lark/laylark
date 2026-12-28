use super::*;
use laylark_gds::reader::ByteSource;
use laylark_record::blob::{BlobInfo, BlobStage, RangeSource, ReadAt};
use std::sync::Mutex;

/// Keep the handle open across renames. A rebuilt page must still match
/// its original hash before it can enter the cache.
pub(crate) struct FileSource {
    file: fs::File,
    #[cfg(windows)]
    readers: Vec<fs::File>,
    #[cfg(windows)]
    next_reader: std::sync::atomic::AtomicUsize,
    opened: std::time::Instant,
    checked_ms: AtomicU64,
    pub(super) stamp: Stamp,
    window: Mutex<Window>,
    blobs: Mutex<BTreeMap<Hash, (u64, u64)>>,
    id: u64,
}
struct Window {
    start: u64,
    len: usize,
    bytes: Vec<u8>,
}

impl FileSource {
    pub(super) fn open(path: &std::path::Path) -> io::Result<Self> {
        let file = fs::File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > build::LIMITS.max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a GDS file of up to 16 GiB",
            ));
        }
        let observed = stamp(meta)?;
        // Separate opens avoid the shared FILE_OBJECT lock of duplicated handles.
        // Never reopen by path during rendering: the source can be renamed.
        #[cfg(windows)]
        let extra_handles = if observed.0 >= (1 << 20) { 15 } else { 3 };
        #[cfg(windows)]
        let readers = (0..extra_handles)
            .map_while(|_| {
                let reader = fs::File::open(path).ok()?;
                (stamp(reader.metadata().ok()?).ok()? == observed).then_some(reader)
            })
            .collect();
        Ok(Self {
            stamp: observed,
            #[cfg(windows)]
            readers,
            #[cfg(windows)]
            next_reader: std::sync::atomic::AtomicUsize::new(0),
            opened: std::time::Instant::now(),
            checked_ms: AtomicU64::new(0),
            file,
            blobs: Default::default(),
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            window: Mutex::new(Window { start: 0, len: 0, bytes: Vec::new() }),
        })
    }
    pub(super) fn fetch(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            let i = self.next_reader.fetch_add(1, Ordering::Relaxed) % (self.readers.len() + 1);
            let reader = self.readers.get(i).unwrap_or(&self.file);
            std::os::windows::fs::FileExt::seek_read(reader, buf, offset)
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::FileExt::read_at(&self.file, buf, offset)
        }
        #[cfg(not(any(unix, windows)))]
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = &self.file;
            f.seek(SeekFrom::Start(offset))?;
            f.read(buf)
        }
    }
    pub(super) fn check(&self) -> io::Result<()> {
        if stamp(self.file.metadata()?)? != self.stamp {
            return Err(io::Error::other("GDS changed while reading"));
        }
        self.checked_ms.store(self.opened.elapsed().as_millis() as u64, Ordering::Relaxed);
        Ok(())
    }
    fn check_throttled(&self) -> io::Result<()> {
        let now = self.opened.elapsed().as_millis() as u64;
        if now.saturating_sub(self.checked_ms.load(Ordering::Relaxed)) >= 200 {
            self.check()?;
        }
        Ok(())
    }
    pub(super) fn with_chunk<T>(
        &self,
        range: Range<u64>,
        cancel: &AtomicBool,
        decode: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let len = usize::try_from(range.end.checked_sub(range.start).ok_or(Error::Stale)?)
            .map_err(|_| Error::Capacity)?;
        if range.end > self.stamp.0 {
            return Err(Error::Stale);
        }
        self.check_throttled().map_err(|_| Error::Stale)?;
        CHUNK.with_borrow_mut(|buf| {
            if buf.len() < len {
                buf.try_reserve_exact(len - buf.len()).map_err(|_| Error::Capacity)?;
                buf.resize(len, 0);
            }
            let mut at = 0;
            while at < len {
                if cancel.load(Ordering::Relaxed) {
                    return Err(Error::Stale);
                }
                let n = self
                    .fetch(range.start + at as u64, &mut buf[at..len])
                    .map_err(|_| Error::Stale)?;
                if n == 0 {
                    return Err(Error::Stale);
                }
                at += n;
            }
            decode(&buf[..len])
        })
    }
    pub(super) fn digests(
        &self,
        monitor: &Monitor<'_>,
    ) -> io::Result<(laylark_evidence::Md5Digest, Hash)> {
        let mut md5 = Md5State::new().map_err(io::Error::other)?;
        let mut base = blake3::Hasher::new();
        let buf_len = usize::try_from(self.stamp.0.clamp(4096, 4 << 20)).unwrap_or(4 << 20);
        let mut buf = vec![0; buf_len];
        let mut at = 0;
        while at < self.stamp.0 {
            monitor.check()?;
            let n = self.fetch(at, &mut buf)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            md5.update(&buf[..n]).map_err(io::Error::other)?;
            base.update(&buf[..n]);
            if monitor.workers() == 1 {
                monitor.advance(OpenStage::Digesting, n as u64, 0)?;
            }
            at += n as u64;
        }
        self.check()?;
        Ok((md5.finish().map_err(io::Error::other)?, Hash(*base.finalize().as_bytes())))
    }
    pub(super) fn download(&self) -> std::result::Result<Vec<u8>, u16> {
        if self.stamp.0 > 256 << 20 {
            return Err(413);
        }

        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(usize::try_from(self.stamp.0).map_err(|_| 413u16)?)
            .map_err(|_| 503u16)?;
        bytes.resize(usize::try_from(self.stamp.0).map_err(|_| 413u16)?, 0);
        let mut at = 0;
        while at < bytes.len() {
            let n = ByteSource::read_at(self, at as u64, &mut bytes[at..]).map_err(|_| 500u16)?;
            if n == 0 {
                return Err(409);
            }
            at += n;
        }

        Ok(bytes)
    }
    pub(super) fn read_at_checked(
        &self,
        offset: u64,
        buf: &mut [u8],
        check: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<usize> {
        check()?;
        if offset >= self.stamp.0 {
            return Ok(0);
        }
        let mut w = self.window.lock().map_err(|_| io::Error::other("GDS reader lock"))?;
        if w.bytes.is_empty() || offset < w.start || offset - w.start >= w.len as u64 {
            // Align the window so reverse array traversal and adjacent
            // structure reads share a single physical read.
            self.check()?;
            if w.bytes.is_empty() {
                let win_len = usize::try_from(self.stamp.0.clamp(1, 2 << 20)).unwrap_or(2 << 20);
                w.bytes.resize(win_len, 0);
            }
            let start = offset & !((2u64 << 20) - 1);
            let mut n = self.fetch(start, &mut w.bytes)?;
            while n as u64 <= offset - start {
                // Note: a single synchronous seek_read/read_at OS call cannot be
                // interrupted mid-syscall, but every refill iteration checks immediately.
                check()?;
                let more = self.fetch(start + n as u64, &mut w.bytes[n..])?;
                if more == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                n += more;
            }
            w.len = n;
            w.start = start;
        }
        let from = usize::try_from(offset - w.start).map_err(io::Error::other)?;
        let n = buf.len().min(w.len - from);
        buf[..n].copy_from_slice(&w.bytes[from..from + n]);
        Ok(n)
    }
}
impl ByteSource for FileSource {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.read_at_checked(offset, buf, &|| Ok(()))
    }
}
impl ReadAt for FileSource {
    fn length(&self) -> u64 {
        self.stamp.0
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> laylark_record::Result<usize> {
        Ok(ByteSource::read_at(self, offset, buf)?)
    }
}

// SegmentBuilder streams oversized rows to a BlobStage. Its verified
// content hash identifies the original element range, so no second copy
// of the element is required, even when rebuilding a page.
impl FileSource {
    pub(super) fn indexing(&self, at: Option<u64>) {
        BLOB_AT.set(at);
    }
    pub(super) fn blob_ranges(&self) -> io::Result<BTreeMap<Hash, (u64, u64)>> {
        Ok(self.ranges()?.clone())
    }
    pub(super) fn restore_ranges(&self, ranges: BTreeMap<Hash, (u64, u64)>) -> io::Result<()> {
        *self.ranges()? = ranges;
        Ok(())
    }
    fn ranges(&self) -> io::Result<std::sync::MutexGuard<'_, BTreeMap<Hash, (u64, u64)>>> {
        self.blobs.lock().map_err(|_| io::Error::other("GDS blob index"))
    }
}
struct Stage<'a>(&'a FileSource, u64);
impl io::Write for Stage<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.1 += b.len() as u64;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl BlobStage for Stage<'_> {
    fn commit(self: Box<Self>, info: BlobInfo) -> laylark_record::Result<()> {
        if self.1 != info.length {
            return Err(laylark_record::RecordError::Format("bad external length"));
        }
        let at = BLOB_AT.get();
        let mut ranges = self.0.ranges()?;
        if let Some(at) = at {
            ranges.entry(info.hash).and_modify(|v| v.0 = v.0.min(at)).or_insert((at, info.length));
        } else if !ranges.contains_key(&info.hash) {
            return Err(laylark_record::RecordError::MissingBlob(info.hash));
        }
        Ok(())
    }
}
impl BlobStore for FileSource {
    fn stage(&self) -> laylark_record::Result<Box<dyn BlobStage + '_>> {
        Ok(Box::new(Stage(self, 0)))
    }
    fn get(&self, h: Hash) -> laylark_record::Result<Option<Box<dyn ReadAt + '_>>> {
        let Some(&(at, len)) = self.ranges()?.get(&h) else { return Ok(None) };
        Ok(Some(Box::new(RangeSource::new(self, at, len)?)))
    }
    fn delete(&self, _: Hash) -> laylark_record::Result<()> {
        Err(laylark_record::RecordError::Format("read-only GDS"))
    }
    fn list(&self) -> laylark_record::Result<Vec<BlobInfo>> {
        Ok(self.ranges()?.iter().map(|(&hash, &(_, length))| BlobInfo { hash, length }).collect())
    }
}

use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(1);
thread_local! {
    static BLOB_AT:Cell<Option<u64>>=const{Cell::new(None)};
    static CHUNK: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static LOCAL: RefCell<[(u64,Window);4]> = RefCell::new(std::array::from_fn(|_| (0,Window{start:0,len:0,bytes:vec![0;256<<10]})));
}
// ByteSource requires Sync. The mutable cursor belongs exclusively to
// this worker, even when several readers borrow the same file handle.
pub(super) struct LocalReader<'a> {
    pub file: &'a FileSource,
    pub cancel: Option<&'a AtomicBool>,
    pub abort: Option<&'a AtomicBool>,
}
impl LocalReader<'_> {
    fn check_stopped(&self) -> io::Result<()> {
        if self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
            || self.abort.is_some_and(|a| a.load(Ordering::Relaxed))
        {
            Err(io::Error::new(io::ErrorKind::Interrupted, "open cancelled"))
        } else {
            Ok(())
        }
    }
}
impl ByteSource for LocalReader<'_> {
    fn read_at(&self, at: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.check_stopped()?;
        if at >= self.file.stamp.0 {
            return Ok(0);
        }
        LOCAL.with_borrow_mut(|slots| {
            let start = at & !((256u64 << 10) - 1);
            let index = slots.iter().position(|(id, w)| {
                *id == self.file.id && w.start == start && at - start < w.len as u64
            });
            // MRU first; rotate only descriptors, never the buffers.
            slots[..=index.unwrap_or(3)].rotate_right(1);
            let (id, w) = &mut slots[0];
            if index.is_none() {
                self.file.check_throttled()?;
                *id = 0;
                w.len = 0;
                while w.len as u64 <= at - start {
                    // Check cancel/abort between refill iterations (a single synchronous
                    // OS seek_read/read_at call cannot be interrupted mid-syscall).
                    self.check_stopped()?;
                    let n = self.file.fetch(start + w.len as u64, &mut w.bytes[w.len..])?;
                    if n == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    w.len += n;
                }
                w.start = start;
                *id = self.file.id;
            }
            let from = usize::try_from(at - w.start).map_err(io::Error::other)?;
            let n = buf.len().min(w.len - from);
            buf[..n].copy_from_slice(&w.bytes[from..from + n]);
            Ok(n)
        })
    }
}
impl ReadAt for LocalReader<'_> {
    fn length(&self) -> u64 {
        self.file.stamp.0
    }
    fn read_at(&self, at: u64, b: &mut [u8]) -> laylark_record::Result<usize> {
        Ok(ByteSource::read_at(self, at, b)?)
    }
}
/// Direct sequential reader for large (> 1 MiB) structures during cold open,
/// bypassing the 256 KiB thread-local MRU slots to avoid cache thrash and double copies.
pub(super) struct DirectSeqReader<'a> {
    pub file: &'a FileSource,
    pub cancel: Option<&'a AtomicBool>,
    pub abort: Option<&'a AtomicBool>,
}
impl DirectSeqReader<'_> {
    fn check_stopped(&self) -> io::Result<()> {
        if self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
            || self.abort.is_some_and(|a| a.load(Ordering::Relaxed))
        {
            Err(io::Error::new(io::ErrorKind::Interrupted, "open cancelled"))
        } else {
            Ok(())
        }
    }
}
impl ByteSource for DirectSeqReader<'_> {
    fn read_at(&self, at: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.check_stopped()?;
        if at >= self.file.stamp.0 {
            return Ok(0);
        }
        self.file.check_throttled()?;
        self.file.fetch(at, buf)
    }
}
pub(super) struct Counting<'a> {
    pub file: &'a FileSource,
    pub monitor: &'a Monitor<'a>,
}
impl ByteSource for Counting<'_> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = if self.file.stamp.0 <= (2 << 20) {
            self.file.read_at_checked(offset, buf, &|| self.monitor.check())?
        } else {
            self.monitor.check()?;
            if offset >= self.file.stamp.0 {
                return Ok(0);
            }
            self.file.check()?;
            self.file.fetch(offset, buf)?
        };
        self.monitor.advance(OpenStage::Indexing, n as u64, 0)?;
        Ok(n)
    }
}
