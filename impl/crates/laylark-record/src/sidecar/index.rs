//! Bind the sidecar block table and the exact GDS element intervals.

use std::{collections::BTreeMap, io::Write, ops::Range};

use crate::blob::{BlobInfo, BlobStore, RangeSource, ReadAt, copy_verified};
use crate::chunks::RangeReader;
use crate::graph::NodeId;
use crate::prov::FileId;
use crate::wire::{Reader, index, u32_size};
use crate::{Hash, RecordError, Result, Segment, verify_hash};

use super::{BlockDescriptor, BlockKind, Sidecar};

const VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GdsStructure {
    pub segment: Hash,
    pub bgnstr: u64,
    /// Each half-open absolute byte range includes element openers through the final ENDEL.
    pub pages: Vec<Range<u64>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackedBlob {
    pub block: u32,
    pub offset: u64,
    pub length: u64,
}

/// Lookups beyond the resident skeleton. Packed blobs carry segment headers and payloads not
/// available from GDS, including those of trial generations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContentIndex {
    pub structures: BTreeMap<NodeId, GdsStructure>,
    pub provenance: BTreeMap<NodeId, u32>,
    pub sources: BTreeMap<FileId, u32>,
    pub packed: BTreeMap<Hash, PackedBlob>,
}

impl ContentIndex {
    pub fn provenance_reader<'a>(
        &self,
        sidecar: &Sidecar<'a>,
        node: NodeId,
    ) -> Result<Option<RangeReader<'a>>> {
        indexed_reader(sidecar, self.provenance.get(&node), BlockKind::DefaultProvenance)
    }

    pub fn source_reader<'a>(
        &self,
        sidecar: &Sidecar<'a>,
        file: FileId,
    ) -> Result<Option<RangeReader<'a>>> {
        indexed_reader(sidecar, self.sources.get(&file), BlockKind::SourceText)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = VERSION.to_le_bytes().to_vec();
        put_count(self.structures.len(), &mut out)?;
        for (&node, structure) in &self.structures {
            out.extend(node.to_le_bytes());
            out.extend(structure.segment.0);
            out.extend(structure.bgnstr.to_le_bytes());
            put_count(structure.pages.len(), &mut out)?;
            for range in &structure.pages {
                out.extend(range.start.to_le_bytes());
                out.extend(range.end.to_le_bytes());
            }
        }
        for rows in [&self.provenance, &self.sources] {
            put_count(rows.len(), &mut out)?;
            for (&id, &block) in rows {
                out.extend(id.to_le_bytes());
                out.extend(block.to_le_bytes());
            }
        }
        put_count(self.packed.len(), &mut out)?;
        for (hash, blob) in &self.packed {
            out.extend(hash.0);
            out.extend(blob.block.to_le_bytes());
            out.extend(blob.offset.to_le_bytes());
            out.extend(blob.length.to_le_bytes());
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader::new(bytes);
        if reader.u32()? != VERSION {
            return Err(RecordError::Format("unknown sidecar index version"));
        }
        let structures = rows(&mut reader, 48, |r| {
            let node = r.u32()?;
            let segment = Hash(r.array()?);
            let bgnstr = r.u64()?;
            let pages =
                (0..read_count(r, 16)?).map(|_| Ok(r.u64()?..r.u64()?)).collect::<Result<_>>()?;
            Ok((node, GdsStructure { segment, bgnstr, pages }))
        })?;
        let provenance = rows(&mut reader, 8, |r| Ok((r.u32()?, r.u32()?)))?;
        let sources = rows(&mut reader, 8, |r| Ok((r.u32()?, r.u32()?)))?;
        let packed = rows(&mut reader, 52, |r| {
            Ok((
                Hash(r.array()?),
                PackedBlob { block: r.u32()?, offset: r.u64()?, length: r.u64()? },
            ))
        })?;
        reader.finish()?;
        Ok(Self { structures, provenance, sources, packed })
    }

    /// Validate descriptor references and GDS ranges against the opened container.
    pub fn validate(&self, sidecar: &Sidecar<'_>) -> Result<()> {
        for (&hash, &blob) in &self.packed {
            self.packed_source(sidecar, hash, blob)?;
        }
        for (&block, kind) in self
            .provenance
            .values()
            .map(|refno| (refno, BlockKind::DefaultProvenance))
            .chain(self.sources.values().map(|refno| (refno, BlockKind::SourceText)))
        {
            if !sidecar.descriptor(index(u64::from(block))?)?.is(kind) {
                return Err(RecordError::Format("sidecar index references the wrong block kind"));
            }
        }
        for structure in self.structures.values() {
            if !self.packed.contains_key(&structure.segment)
                || structure.bgnstr >= sidecar.header.gds_length
            {
                return Err(RecordError::Format("missing GDS segment header or structure offset"));
            }
            let mut previous = None;
            for range in &structure.pages {
                if range.start <= structure.bgnstr
                    || range.start >= range.end
                    || range.end > sidecar.header.gds_length
                    || previous.is_some_and(|end| end != range.start)
                {
                    return Err(RecordError::Format("invalid GDS page interval"));
                }
                previous = Some(range.end);
            }
        }
        Ok(())
    }

    pub fn load_segment(&self, sidecar: &Sidecar<'_>, hash: Hash, limit: u64) -> Result<Segment> {
        let blob = self.packed.get(&hash).copied().ok_or(RecordError::MissingBlob(hash))?;
        let source = self.packed_source(sidecar, hash, blob)?;
        if source.length() > limit {
            return Err(RecordError::Limit);
        }
        let bytes =
            sidecar.block_range(index(u64::from(blob.block))?, blob.offset, blob.length, limit)?;
        Segment::decode_header(hash, &bytes)
    }

    /// Fetch an embedded blob small enough for the caller's budget.
    pub fn packed_bytes(&self, sidecar: &Sidecar<'_>, hash: Hash, limit: u64) -> Result<Vec<u8>> {
        let blob = self.packed.get(&hash).copied().ok_or(RecordError::MissingBlob(hash))?;
        self.packed_source(sidecar, hash, blob)?;
        let bytes =
            sidecar.block_range(index(u64::from(blob.block))?, blob.offset, blob.length, limit)?;
        verify_hash(hash, &bytes)?;
        Ok(bytes)
    }

    /// Fetch a validated packed blob directly from a `ReadAt` source using cached
    /// `BlockDescriptor` offsets, avoiding repeated `Sidecar::open` metadata parses.
    pub fn packed_bytes_at(
        &self,
        source: &dyn ReadAt,
        blocks: &[BlockDescriptor],
        hash: Hash,
        limit: u64,
    ) -> Result<Vec<u8>> {
        let blob = self.packed.get(&hash).copied().ok_or(RecordError::MissingBlob(hash))?;
        if blob.length > limit {
            return Err(RecordError::Limit);
        }
        let desc = blocks
            .get(index(u64::from(blob.block))?)
            .copied()
            .ok_or(RecordError::Format("unknown sidecar block"))?;
        if !desc.is(BlockKind::SegmentPack) {
            return Err(RecordError::Format("packed blob references wrong block kind"));
        }
        let end = blob.offset.checked_add(blob.length).ok_or(RecordError::Limit)?;
        if end > desc.length {
            return Err(RecordError::Format("packed blob outside sidecar block"));
        }
        let abs = desc.offset.checked_add(blob.offset).ok_or(RecordError::Limit)?;
        let len = index(blob.length)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| RecordError::Capacity)?;
        bytes.resize(len, 0);
        crate::blob::read_exact_at(source, abs, &mut bytes)?;
        verify_hash(hash, &bytes)?;
        Ok(bytes)
    }

    /// Export a packed blob, including an oversized raw element, without materializing it.
    pub fn copy_packed(
        &self,
        sidecar: &Sidecar<'_>,
        hash: Hash,
        out: &mut impl Write,
    ) -> Result<()> {
        let blob = self.packed.get(&hash).copied().ok_or(RecordError::MissingBlob(hash))?;
        let source = self.packed_source(sidecar, hash, blob)?;
        copy_verified(&source, BlobInfo { hash, length: blob.length }, out)
    }

    fn packed_source<'a>(
        &self,
        sidecar: &Sidecar<'a>,
        hash: Hash,
        blob: PackedBlob,
    ) -> Result<RangeSource<'a>> {
        let ordinal = index(u64::from(blob.block))?;
        if !sidecar.descriptor(ordinal)?.is(BlockKind::SegmentPack) {
            return Err(RecordError::MissingBlob(hash));
        }
        sidecar.block_source(ordinal, blob.offset, blob.length)
    }

    pub fn rebuild_gds_page(
        &self,
        node: NodeId,
        page: usize,
        segment: &Segment,
        gds: &dyn ReadAt,
        store: &dyn BlobStore,
    ) -> Result<Vec<u8>> {
        self.rebuild_gds_page_with_summary(node, page, segment, gds, store).map(|(bytes, _)| bytes)
    }

    pub fn rebuild_gds_page_with_summary(
        &self,
        node: NodeId,
        page: usize,
        segment: &Segment,
        gds: &dyn ReadAt,
        store: &dyn BlobStore,
    ) -> Result<(Vec<u8>, crate::PageSummary)> {
        let structure =
            self.structures.get(&node).ok_or(RecordError::Format("node has no GDS backing"))?;
        if segment.hash() != structure.segment || segment.directory().len() != structure.pages.len()
        {
            return Err(RecordError::Format("GDS page directory does not match the segment"));
        }
        let range = structure.pages.get(page).ok_or(RecordError::Format("unknown GDS page"))?;
        segment.rebuild_page_with_summary(page, RangeReader::new(gds, range.clone())?, store)
    }
}

impl Sidecar<'_> {
    pub fn content_index(&self, limit: u64) -> Result<Option<ContentIndex>> {
        let Some(ordinal) = self.blocks().iter().position(|b| b.is(BlockKind::ContentIndex)) else {
            return Ok(None);
        };
        let index = ContentIndex::decode(&self.block_bytes(ordinal, limit)?)?;
        index.validate(self)?;
        Ok(Some(index))
    }
}

fn put_count(count: usize, out: &mut Vec<u8>) -> Result<()> {
    out.extend(u32_size(count)?.to_le_bytes());
    Ok(())
}

fn indexed_reader<'a>(
    sidecar: &Sidecar<'a>,
    block: Option<&u32>,
    kind: BlockKind,
) -> Result<Option<RangeReader<'a>>> {
    let Some(&block) = block else { return Ok(None) };
    let block = index(u64::from(block))?;
    if !sidecar.descriptor(block)?.is(kind) {
        return Err(RecordError::Format("sidecar index references the wrong block kind"));
    }
    Ok(Some(sidecar.block_reader(block)?))
}

fn read_count(reader: &mut Reader<'_>, item_size: usize) -> Result<usize> {
    let count = index(u64::from(reader.u32()?))?;
    if count > reader.len() / item_size {
        return Err(RecordError::Format("truncated sidecar index"));
    }
    Ok(count)
}

fn rows<K: Ord, V>(
    reader: &mut Reader<'_>,
    item_size: usize,
    mut read: impl FnMut(&mut Reader<'_>) -> Result<(K, V)>,
) -> Result<BTreeMap<K, V>> {
    let mut rows = BTreeMap::new();
    for _ in 0..read_count(reader, item_size)? {
        let (key, value) = read(reader)?;
        if rows.last_key_value().is_some_and(|(previous, _)| previous >= &key) {
            return Err(RecordError::Format("duplicate or out-of-order sidecar index key"));
        }
        rows.insert(key, value);
    }
    Ok(rows)
}
