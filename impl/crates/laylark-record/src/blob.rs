//! Immutable byte sources and application-owned content-addressed storage.

use std::{
    collections::BTreeMap,
    io::{self, Write},
    sync::{Arc, Mutex, MutexGuard},
};

use crate::{
    Hash, RecordError, Result, verify_hash,
    wire::{index, size},
};

/// Range reads on a single immutable snapshot. A successful zero-length read is EOF
/// (or an empty buffer). Implementations may return short reads.
pub trait ReadAt {
    fn length(&self) -> u64;
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize>;
}

/// A range of an immutable source, presented at local offsets.
pub struct RangeSource<'a> {
    source: &'a dyn ReadAt,
    start: u64,
    length: u64,
}

impl<'a> RangeSource<'a> {
    pub fn new(source: &'a dyn ReadAt, start: u64, length: u64) -> Result<Self> {
        if start.checked_add(length).is_none_or(|end| end > source.length()) {
            return Err(RecordError::Format("slice outside byte source"));
        }
        Ok(Self { source, start, length })
    }
}

impl ReadAt for RangeSource<'_> {
    fn length(&self) -> u64 {
        self.length
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        if offset >= self.length {
            return Ok(0);
        }
        let count = index((self.length - offset).min(size(buffer.len())?))?;
        let got = self.source.read_at(self.start + offset, &mut buffer[..count])?;
        if got > count {
            return Err(RecordError::Format("source exceeded requested range"));
        }
        Ok(got)
    }
}

impl ReadAt for &[u8] {
    fn length(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        let start = index(offset).unwrap_or(usize::MAX).min(self.len());
        let n = buffer.len().min(self.len() - start);
        buffer[..n].copy_from_slice(&self[start..start + n]);
        Ok(n)
    }
}

impl ReadAt for Arc<[u8]> {
    fn length(&self) -> u64 {
        self.as_ref().length()
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        self.as_ref().read_at(offset, buffer)
    }
}

/// Fill a range without converting its absolute offset to platform-sized indexing.
pub(crate) fn read_exact_at(
    source: &dyn ReadAt,
    mut offset: u64,
    mut buffer: &mut [u8],
) -> Result<()> {
    while !buffer.is_empty() {
        let n = source.read_at(offset, buffer)?;
        if n == 0 || n > buffer.len() {
            return Err(RecordError::Format("truncated or invalid range read"));
        }
        offset = offset.checked_add(size(n)?).ok_or(RecordError::Limit)?;
        buffer = &mut buffer[n..];
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobInfo {
    pub hash: Hash,
    pub length: u64,
}

/// A private, disposable output. Dropping without commit discards the new bytes.
/// Commit publishes the complete bytes atomically. Existing equal blobs can be reused.
pub trait BlobStage: Write {
    fn commit(self: Box<Self>, info: BlobInfo) -> Result<()>;
}

/// The storage capability used by the record layer. A returned reader keeps its snapshot
/// even if the address is subsequently removed. A staged write can coexist with reads.
pub trait BlobStore {
    fn get(&self, hash: Hash) -> Result<Option<Box<dyn ReadAt + '_>>>;
    fn stage(&self) -> Result<Box<dyn BlobStage + '_>>;
    fn delete(&self, hash: Hash) -> Result<()>;
    fn list(&self) -> Result<Vec<BlobInfo>>;

    fn put(&self, hash: Hash, bytes: &[u8]) -> Result<()> {
        verify_hash(hash, bytes)?;
        let mut stage = self.stage()?;
        stage.write_all(bytes)?;
        stage.commit(BlobInfo { hash, length: size(bytes.len())? })
    }
}

/// An in-memory adapter for tests and hosts that can retain all blob bytes.
#[derive(Default)]
pub struct MemoryBlobStore(Mutex<BTreeMap<Hash, Arc<[u8]>>>);

impl MemoryBlobStore {
    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<Hash, Arc<[u8]>>>> {
        self.0.lock().map_err(|_| io::Error::other("blob store lock poisoned").into())
    }
}

impl BlobStore for MemoryBlobStore {
    fn get(&self, hash: Hash) -> Result<Option<Box<dyn ReadAt + '_>>> {
        Ok(self.lock()?.get(&hash).map(|blob| Box::new(blob.clone()) as Box<dyn ReadAt>))
    }

    fn stage(&self) -> Result<Box<dyn BlobStage + '_>> {
        Ok(Box::new(MemoryStage { store: self, bytes: Vec::new() }))
    }

    fn delete(&self, hash: Hash) -> Result<()> {
        self.lock()?.remove(&hash);
        Ok(())
    }

    fn list(&self) -> Result<Vec<BlobInfo>> {
        Ok(self
            .lock()?
            .iter()
            .map(|(&hash, bytes)| BlobInfo { hash, length: bytes.length() })
            .collect())
    }
}

struct MemoryStage<'a> {
    store: &'a MemoryBlobStore,
    bytes: Vec<u8>,
}

impl Write for MemoryStage<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl BlobStage for MemoryStage<'_> {
    fn commit(self: Box<Self>, info: BlobInfo) -> Result<()> {
        if self.bytes.as_slice().length() != info.length {
            return Err(RecordError::Format("wrong staged blob length"));
        }
        verify_hash(info.hash, &self.bytes)?;
        self.store.lock()?.entry(info.hash).or_insert_with(|| Arc::from(self.bytes));
        Ok(())
    }
}

pub(crate) const COPY_CHUNK: usize = 64 * 1024;

/// Verify the complete immutable snapshot before any bytes reach the output sink.
pub(crate) fn copy_verified(
    source: &dyn ReadAt,
    info: BlobInfo,
    sink: &mut impl Write,
) -> Result<()> {
    if source.length() != info.length {
        return Err(RecordError::Format("wrong external element length"));
    }
    let mut buffer = vec![0; index(info.length.min(COPY_CHUNK as u64))?];
    let mut hash = blake3::Hasher::new();
    for pass in 0..2 {
        let mut offset = 0;
        while offset < info.length {
            let n = index((info.length - offset).min(size(buffer.len())?))?;
            let chunk = &mut buffer[..n];
            read_exact_at(source, offset, chunk)?;
            if pass == 0 {
                hash.update(chunk);
            } else {
                sink.write_all(chunk)?;
            }
            offset += size(n)?;
        }
        if pass == 0 {
            if source.read_at(info.length, &mut [0])? != 0 {
                return Err(RecordError::Format("extra bytes after external element"));
            }
            let actual = Hash(*hash.finalize().as_bytes());
            if actual != info.hash {
                return Err(RecordError::HashMismatch { expected: info.hash, actual });
            }
        }
    }
    Ok(())
}
