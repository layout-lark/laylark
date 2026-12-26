//! Static chunk manifests and bounded readers over a host.

use std::{
    cell::RefCell,
    io::{self, Read},
    ops::Range,
};

use laylark_host::{Blob, Host, VPath};

use crate::blob::{ReadAt, read_exact_at};
use crate::wire::{buffer_len, byte_buffer, index, size};
use crate::{Hash, RecordError, Result, verify_hash};

pub const DEFAULT_CHUNK_SIZE: u32 = 1024 * 1024;

/// BLAKE3 addresses of a byte stream cut at fixed offsets. Only the last chunk can be short.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkManifest {
    length: u64,
    chunk_size: u32,
    hashes: Vec<Hash>,
}

impl ChunkManifest {
    pub fn new(length: u64, chunk_size: u32, hashes: Vec<Hash>) -> Result<Self> {
        if chunk_size == 0 || length.div_ceil(u64::from(chunk_size)) != size(hashes.len())? {
            return Err(RecordError::Format("chunk count or chunk size does not match the stream"));
        }
        Ok(Self { length, chunk_size, hashes })
    }

    pub fn length(&self) -> u64 {
        self.length
    }
    pub fn chunk_size(&self) -> u32 {
        self.chunk_size
    }
    pub fn hashes(&self) -> &[Hash] {
        &self.hashes
    }
}

/// The filename inside a parts directory, zero-padded to at least six digits.
pub fn chunk_name(number: u64) -> String {
    format!("{number:06}")
}

/// Export a static stream with the standard 1 MiB part size.
pub fn write_static_chunks(
    source: &dyn ReadAt,
    write: impl FnMut(u64, &[u8]) -> Result<()>,
) -> Result<ChunkManifest> {
    write_chunks(source, DEFAULT_CHUNK_SIZE, write)
}

/// Export either a GDS stream or a sidecar as ordered chunks. The sink stages the overall
/// export if it needs all-or-nothing publication across multiple files.
pub fn write_chunks(
    source: &dyn ReadAt,
    chunk_size: u32,
    mut write: impl FnMut(u64, &[u8]) -> Result<()>,
) -> Result<ChunkManifest> {
    if chunk_size == 0 {
        return Err(RecordError::Format("zero static chunk size"));
    }
    let length = source.length();
    let width = u64::from(chunk_size);
    let mut buffer = byte_buffer(length.min(width))?;
    let mut hashes = Vec::new();
    let mut offset = 0;
    while offset < length {
        let count = index((length - offset).min(width))?;
        let part = &mut buffer[..count];
        read_exact_at(source, offset, part)?;
        hashes.try_reserve(1).map_err(|_| RecordError::Capacity)?;
        write(offset / width, part)?;
        hashes.push(Hash::of(part));
        offset += size(count)?;
    }
    ChunkManifest::new(length, chunk_size, hashes)
}

/// Verified reads from an I-01 parts directory. Sequential reads share the most recent chunk.
pub struct ChunkedSource<'a> {
    host: &'a dyn Host,
    directory: VPath,
    manifest: &'a ChunkManifest,
    current: RefCell<Option<(u64, Chunk)>>,
}

// Keep the host's allocation on the usual one-read path. Fragmented reads use one
// fallibly allocated buffer, without copying it again into an Arc.
enum Chunk {
    Whole(Blob),
    Joined(Vec<u8>),
}

impl Chunk {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Whole(blob) => blob,
            Self::Joined(bytes) => bytes,
        }
    }
}

impl<'a> ChunkedSource<'a> {
    pub fn new(host: &'a dyn Host, directory: VPath, manifest: &'a ChunkManifest) -> Self {
        Self { host, directory, manifest, current: RefCell::new(None) }
    }

    fn load(&self, number: u64) -> Result<Chunk> {
        let path = self.directory.join(&chunk_name(number)).map_err(io::Error::other)?;
        let expected = self.manifest.hashes[index(number)?];
        let width = u64::from(self.manifest.chunk_size);
        let length = (self.manifest.length - number * width).min(width);
        buffer_len(length)?;
        let read = |offset, count| {
            self.host
                .read_range(&path, offset, count)
                .map_err(io::Error::other)?
                .ok_or(RecordError::MissingBlob(expected))
        };
        let first = read(0, length)?;
        let chunk = if first.length() == length {
            Chunk::Whole(first)
        } else {
            if first.is_empty() || first.length() > length {
                return Err(RecordError::Format("wrong static chunk length"));
            }
            let mut bytes = byte_buffer(length)?;
            let mut filled = first.len();
            bytes[..filled].copy_from_slice(&first);
            drop(first);
            while filled < bytes.len() {
                let rest = &mut bytes[filled..];
                let part = read(size(filled)?, size(rest.len())?)?;
                if part.is_empty() || part.len() > rest.len() {
                    return Err(RecordError::Format("wrong static chunk length"));
                }
                rest[..part.len()].copy_from_slice(&part);
                filled += part.len();
            }
            Chunk::Joined(bytes)
        };
        // Only an empty read proves EOF. A short successful read need not reach it.
        if !read(length, 1)?.is_empty() {
            return Err(RecordError::Format("wrong static chunk length"));
        }
        verify_hash(expected, chunk.bytes())?;
        Ok(chunk)
    }
}

impl ReadAt for ChunkedSource<'_> {
    fn length(&self) -> u64 {
        self.manifest.length
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        if buffer.is_empty() || offset >= self.length() {
            return Ok(0);
        }
        let width = u64::from(self.manifest.chunk_size);
        let number = offset / width;
        let mut current = self.current.borrow_mut();
        if let Some((resident, chunk)) = &*current
            && *resident == number
        {
            return chunk.bytes().read_at(offset % width, buffer);
        }
        let chunk = self.load(number)?;
        let n = chunk.bytes().read_at(offset % width, buffer)?;
        *current = Some((number, chunk));
        Ok(n)
    }
}

/// Single-file access over I-01. The caller keeps the file immutable and supplies its length.
/// A bounded-memory host overrides the whole-file default of `Host::read_range`.
pub struct HostSource<'a> {
    pub host: &'a dyn Host,
    pub path: VPath,
    pub length: u64,
}

impl ReadAt for HostSource<'_> {
    fn length(&self) -> u64 {
        self.length
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        if buffer.is_empty() || offset >= self.length {
            return Ok(0);
        }
        let count = size(buffer.len())?.min(self.length - offset);
        let bytes = self
            .host
            .read_range(&self.path, offset, count)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "static file is missing"))?;
        if bytes.length() > count {
            return Err(RecordError::Format("host exceeded the requested range"));
        }
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

/// A bounded sequential window retaining absolute offsets in the original source.
pub struct RangeReader<'a> {
    source: &'a dyn ReadAt,
    remaining: Range<u64>,
}

impl<'a> RangeReader<'a> {
    pub fn new(source: &'a dyn ReadAt, range: Range<u64>) -> Result<Self> {
        if range.start > range.end || range.end > source.length() {
            return Err(RecordError::Format("range outside the byte source"));
        }
        Ok(Self { source, remaining: range })
    }
}

impl Read for RangeReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = (self.remaining.end - self.remaining.start).min(buffer.len() as u64);
        if n == 0 {
            return Ok(0);
        }
        let n = usize::try_from(n).map_err(io::Error::other)?;
        let got = self
            .source
            .read_at(self.remaining.start, &mut buffer[..n])
            .map_err(io::Error::other)?;
        if got == 0 || got > n {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short byte source"));
        }
        self.remaining.start += got as u64;
        Ok(got)
    }
}
