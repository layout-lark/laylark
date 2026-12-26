//! Sidecar descriptors and range-based access to blocks.

use std::io::Write;

use crate::blob::{COPY_CHUNK, RangeSource, ReadAt, read_exact_at};
use crate::chunks::RangeReader;
use crate::wire::{Reader, buffer_len, byte_buffer, index, size, u32_size};
use crate::{RecordError, Result};

use super::Header;

const VERSION: u32 = 1;
const MAGIC: &[u8; 4] = b"LLRC";
const PREFIX_BYTES: usize = 12;
const PREFIX: u64 = PREFIX_BYTES as u64;
const DESCRIPTOR: u64 = 24;
const TABLE_PREFIX_BYTES: usize = 8;
const TABLE_PREFIX: u64 = TABLE_PREFIX_BYTES as u64;
const OPTIONAL: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum BlockKind {
    Skeleton = 1,
    ContentIndex = 2,
    DefaultProvenance = 3,
    SourceText = 4,
    SegmentPack = 5,
    SourceTables = 6,
    ResidentProvenance = 7,
    PlacementCompanion = 8,
    CompanionIndex = 9,
    IdentityMap = 10,
    EventRoutes = 11,
}

impl BlockKind {
    fn known(value: u32) -> bool {
        matches!(value, 1..=11)
    }
}

pub struct Block<'a> {
    pub kind: u32,
    pub optional: bool,
    pub bytes: &'a dyn ReadAt,
}

impl<'a> Block<'a> {
    pub fn new(kind: BlockKind, optional: bool, bytes: &'a dyn ReadAt) -> Self {
        Self { kind: kind as u32, optional, bytes }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlockDescriptor {
    pub kind: u32,
    pub optional: bool,
    pub offset: u64,
    pub length: u64,
}

impl BlockDescriptor {
    pub fn is(self, kind: BlockKind) -> bool {
        self.kind == kind as u32
    }
}

/// A parsed sidecar index. Block payloads are fetched only on demand.
pub struct Sidecar<'a> {
    pub header: Header,
    source: &'a dyn ReadAt,
    blocks: Vec<BlockDescriptor>,
}

impl<'a> Sidecar<'a> {
    /// The limit covers the fixed header, JSON and binary descriptor table.
    pub fn open(source: &'a dyn ReadAt, max_metadata_bytes: u64) -> Result<Self> {
        let mut prefix = [0; PREFIX_BYTES];
        read_exact_at(source, 0, &mut prefix)?;
        let mut fields = Reader::new(&prefix);
        if &fields.array::<4>()? != MAGIC || fields.u32()? != VERSION {
            return Err(RecordError::Format("unsupported evaluation record container"));
        }
        let header_len = u64::from(fields.u32()?);
        let table = table_offset(header_len)?;
        let descriptors = checked_end(table, TABLE_PREFIX)?;
        check_metadata(source, descriptors, max_metadata_bytes)?;
        let mut header = byte_buffer(table - PREFIX)?;
        read_exact_at(source, PREFIX, &mut header)?;
        let (text, padding) = header.split_at(index(header_len)?);
        if padding.iter().any(|&byte| byte != 0) {
            return Err(RecordError::Format("nonzero sidecar padding"));
        }
        let header = Header::decode(
            std::str::from_utf8(text)
                .map_err(|_| RecordError::Format("sidecar header is not UTF-8"))?,
        )?;
        let mut status = [0; TABLE_PREFIX_BYTES];
        read_exact_at(source, table, &mut status)?;
        let mut status = Reader::new(&status);
        let block_count = u64::from(status.u32()?);
        if status.u32()? != 0 {
            return Err(RecordError::Format("unknown sidecar descriptor header flags"));
        }
        let table_length = block_count * DESCRIPTOR;
        let payload = checked_end(descriptors, table_length)?;
        check_metadata(source, payload, max_metadata_bytes)?;
        let mut bytes = byte_buffer(table_length)?;
        read_exact_at(source, descriptors, &mut bytes)?;
        let mut fields = Reader::new(&bytes);
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(index(block_count)?).map_err(|_| RecordError::Capacity)?;
        let mut next = payload;
        for _ in 0..block_count {
            let kind = fields.u32()?;
            let flags = fields.u32()?;
            let offset = fields.u64()?;
            let length = fields.u64()?;
            if flags & !OPTIONAL != 0 || offset != next {
                return Err(RecordError::Format("invalid sidecar descriptor layout"));
            }
            next = checked_end(offset, length)?;
            blocks.push(BlockDescriptor { kind, optional: flags != 0, offset, length });
        }
        if next != source.length() {
            return Err(RecordError::Format("sidecar payload length mismatch"));
        }
        validate_kinds(blocks.iter().map(|block| (block.kind, block.optional)))?;
        Ok(Self { header, source, blocks })
    }

    pub fn blocks(&self) -> &[BlockDescriptor] {
        &self.blocks
    }

    pub fn block_reader(&self, ordinal: usize) -> Result<RangeReader<'a>> {
        let block = self.descriptor(ordinal)?;
        RangeReader::new(self.source, block.offset..checked_end(block.offset, block.length)?)
    }

    pub fn block_bytes(&self, ordinal: usize, max_bytes: u64) -> Result<Vec<u8>> {
        let block = self.descriptor(ordinal)?;
        self.block_range(ordinal, 0, block.length, max_bytes)
    }

    pub(super) fn descriptor(&self, ordinal: usize) -> Result<BlockDescriptor> {
        self.blocks.get(ordinal).copied().ok_or(RecordError::Format("unknown sidecar block"))
    }

    pub(super) fn block_range(
        &self,
        ordinal: usize,
        offset: u64,
        length: u64,
        max_bytes: u64,
    ) -> Result<Vec<u8>> {
        if length > max_bytes {
            return Err(RecordError::Limit);
        }
        let source = self.block_source(ordinal, offset, length)?;
        let mut bytes = byte_buffer(length)?;
        read_exact_at(&source, 0, &mut bytes)?;
        Ok(bytes)
    }

    pub(super) fn block_source(
        &self,
        ordinal: usize,
        offset: u64,
        length: u64,
    ) -> Result<RangeSource<'a>> {
        let block = self.descriptor(ordinal)?;
        if checked_end(offset, length)? > block.length {
            return Err(RecordError::Format("slice outside sidecar block"));
        }
        RangeSource::new(self.source, checked_end(block.offset, offset)?, length)
    }
}

/// Write the header, descriptor table, and block payloads in order. Each block is streamed
/// from its own byte source. The caller controls publication of the output file.
pub fn write(header: &Header, blocks: &[Block<'_>], out: &mut impl Write) -> Result<()> {
    validate_kinds(blocks.iter().map(|block| (block.kind, block.optional)))?;
    let json = header.encode()?;
    let header_len = u32_size(json.len())?;
    let table = table_offset(u64::from(header_len))?;
    let count = u32_size(blocks.len())?;
    let mut next = checked_end(table, TABLE_PREFIX + u64::from(count) * DESCRIPTOR)?;
    let mut table_bytes = Vec::new();
    table_bytes
        .try_reserve_exact(buffer_len(TABLE_PREFIX + u64::from(count) * DESCRIPTOR)?)
        .map_err(|_| RecordError::Capacity)?;
    table_bytes.extend(count.to_le_bytes());
    table_bytes.extend(0u32.to_le_bytes());
    for block in blocks {
        let length = block.bytes.length();
        table_bytes.extend(block.kind.to_le_bytes());
        table_bytes.extend(u32::from(block.optional).to_le_bytes());
        table_bytes.extend(next.to_le_bytes());
        table_bytes.extend(length.to_le_bytes());
        next = checked_end(next, length)?;
    }
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    out.write_all(&header_len.to_le_bytes())?;
    out.write_all(json.as_bytes())?;
    out.write_all(&[0; 7][..index(table - PREFIX - u64::from(header_len))?])?;
    out.write_all(&table_bytes)?;
    let mut buffer = byte_buffer(COPY_CHUNK as u64)?;
    for block in blocks {
        let mut offset = 0;
        while offset < block.bytes.length() {
            let count = index((block.bytes.length() - offset).min(COPY_CHUNK as u64))?;
            read_exact_at(block.bytes, offset, &mut buffer[..count])?;
            out.write_all(&buffer[..count])?;
            offset += size(count)?;
        }
    }
    Ok(())
}

fn validate_kinds(mut kinds: impl Iterator<Item = (u32, bool)>) -> Result<()> {
    if kinds.next() != Some((BlockKind::Skeleton as u32, false)) {
        return Err(RecordError::Format("sidecar requires a leading skeleton"));
    }
    let singleton = [
        BlockKind::Skeleton,
        BlockKind::ContentIndex,
        BlockKind::SourceTables,
        BlockKind::ResidentProvenance,
        BlockKind::CompanionIndex,
        BlockKind::IdentityMap,
        BlockKind::EventRoutes,
    ];
    let mut seen = singleton.map(|_| false);
    seen[0] = true;
    for (kind, optional) in kinds {
        if let Some(i) = singleton.iter().position(|&tag| tag as u32 == kind)
            && std::mem::replace(&mut seen[i], true)
        {
            return Err(RecordError::Format("duplicate singleton sidecar block"));
        }
        if !optional && !BlockKind::known(kind) {
            return Err(RecordError::Format("unrecognized required sidecar block"));
        }
    }
    Ok(())
}

fn check_metadata(source: &dyn ReadAt, end: u64, limit: u64) -> Result<()> {
    if end > source.length() {
        return Err(RecordError::Format("truncated sidecar metadata"));
    }
    if end > limit {
        return Err(RecordError::Limit);
    }
    Ok(())
}

fn table_offset(header_len: u64) -> Result<u64> {
    Ok(checked_end(PREFIX, checked_end(header_len, 7)?)? & !7)
}

fn checked_end(start: u64, length: u64) -> Result<u64> {
    start.checked_add(length).ok_or(RecordError::Limit)
}

#[test]
fn large_streams_distinguish_caller_budget_from_contiguous_capacity() -> Result<()> {
    // A virtual payload needs no backing allocation. Range reads remain available.
    struct Zeros(u64);
    impl ReadAt for Zeros {
        fn length(&self) -> u64 {
            self.0
        }
        fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize> {
            let n = index(self.0.saturating_sub(offset).min(size(dst.len())?))?;
            dst[..n].fill(0);
            Ok(n)
        }
    }
    let length = (isize::MAX as u64) + 1;
    let source = Zeros(length);
    let sidecar = Sidecar {
        source: &source,
        header: Header::default(),
        blocks: vec![BlockDescriptor {
            kind: BlockKind::Skeleton as u32,
            optional: false,
            offset: 0,
            length,
        }],
    };
    assert!(matches!(sidecar.block_bytes(0, length - 1), Err(RecordError::Limit)));
    assert!(matches!(sidecar.block_bytes(0, length), Err(RecordError::Capacity)));
    let mut first = [1; 8];
    std::io::Read::read_exact(&mut sidecar.block_reader(0)?, &mut first)?;
    assert_eq!(first, [0; 8]);
    #[cfg(target_pointer_width = "32")]
    assert!(matches!(
        crate::chunks::write_chunks(&source, u32::MAX, |_, _| Ok(())),
        Err(RecordError::Capacity)
    ));
    Ok(())
}
