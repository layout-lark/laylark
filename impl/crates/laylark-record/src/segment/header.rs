use super::*;

use crate::page::{PAGE_SIZE, Page, PageSummary, VerifiedPage};
use crate::wire::{Reader, index, put_var, size};
use crate::{Bounds, Hash, LayerBounds, RecordError, Result, verify_hash};

const VERSION: u32 = 1;
const MIN_DIRECTORY_ENTRY: usize = 8 * 3 + 4 + 1 + 8;
const BOUNDS_ENTRY: usize = 4 + 1 + 8 * 4;

/// A page's location and conservative culling data.
#[derive(Debug, Eq, PartialEq)]
pub struct PageEntry {
    pub first_element: u64,
    pub element_count: u64,
    pub byte_offset: u64,
    pub byte_length: u32,
    pub hash: Hash,
    pub layer_bounds: Vec<LayerBounds>,
    /// At least one geometric element lacks a reliable bound. Keep this page eligible.
    pub uncullable: bool,
}

/// Immutable segment header, independent of the residency of its pages.
pub struct Segment {
    pub(super) tables: Tables,
    directory: Vec<PageEntry>,
    element_count: u64,
    hash: Hash,
}

impl Segment {
    pub(super) fn new(
        mut tables: Tables,
        mut directory: Vec<PageEntry>,
        element_count: u64,
    ) -> Result<Self> {
        tables.layers.shrink_to_fit();
        tables.names.shrink_to_fit();
        tables.strings.shrink_to_fit();
        for entry in &mut directory {
            entry.layer_bounds.shrink_to_fit();
        }
        directory.shrink_to_fit();
        let mut segment = Self { tables, directory, element_count, hash: Hash([0; 32]) };
        segment.hash = Hash::of(&segment.encode_header()?);
        Ok(segment)
    }

    /// Assemble contiguous [`SealedSlice`]s encoded against the same [`SegmentTables`]
    /// into a single canonical [`Segment`] header.
    pub fn assemble_slices(tables: SegmentTables, slices: Vec<SealedSlice>) -> Result<Self> {
        let expected_digest = tables.0.digest();
        let total_pages: usize = slices.iter().map(|s| s.directory.len()).sum();
        let mut directory = Vec::with_capacity(total_pages);
        let mut elem_offset = 0u64;
        let mut byte_offset = 0u64;
        for slice in slices {
            if !slice.tables_unchanged || slice.tables_digest != expected_digest {
                return Err(RecordError::Format(
                    "slice segment tables do not match pre-populated tables",
                ));
            }
            let mut slice_elems = 0u64;
            let mut slice_bytes = 0u64;
            for mut entry in slice.directory {
                if entry.first_element != slice_elems
                    || entry.byte_offset != slice_bytes
                    || entry.element_count == 0
                    || !(1..=PAGE_SIZE).contains(&index(u64::from(entry.byte_length))?)
                {
                    return Err(RecordError::Format("nonconsecutive or invalid slice page range"));
                }
                entry.first_element =
                    elem_offset.checked_add(entry.first_element).ok_or(RecordError::Limit)?;
                entry.byte_offset =
                    byte_offset.checked_add(entry.byte_offset).ok_or(RecordError::Limit)?;
                slice_elems =
                    slice_elems.checked_add(entry.element_count).ok_or(RecordError::Limit)?;
                slice_bytes = slice_bytes
                    .checked_add(u64::from(entry.byte_length))
                    .ok_or(RecordError::Limit)?;
                directory.push(entry);
            }
            if slice_elems != slice.element_count {
                return Err(RecordError::Format(
                    "slice directory element total does not match slice element count",
                ));
            }
            elem_offset = elem_offset.checked_add(slice_elems).ok_or(RecordError::Limit)?;
            byte_offset = byte_offset.checked_add(slice_bytes).ok_or(RecordError::Limit)?;
        }
        Self::new(tables.0, directory, elem_offset)
    }

    pub fn hash(&self) -> Hash {
        self.hash
    }

    pub fn element_count(&self) -> u64 {
        self.element_count
    }

    pub fn directory(&self) -> &[PageEntry] {
        &self.directory
    }

    pub fn layers(&self) -> &[Layer] {
        &self.tables.layers
    }

    /// Find the page index containing an element ordinal.
    pub fn page_for_element(&self, ordinal: u64) -> Option<usize> {
        if ordinal >= self.element_count {
            return None;
        }
        self.directory.partition_point(|page| page.first_element <= ordinal).checked_sub(1)
    }

    /// Validate and borrow a page, including its relation to this segment's dictionaries.
    pub fn open_page<'a>(&'a self, page: usize, bytes: &'a [u8]) -> Result<Page<'a>> {
        let entry = self.directory.get(page).ok_or(RecordError::Format("unknown page index"))?;
        if size(bytes.len())? != u64::from(entry.byte_length) {
            return Err(RecordError::Format("wrong page length"));
        }
        verify_hash(entry.hash, bytes)?;
        Page::open(bytes, entry.first_element, entry.element_count, &self.tables)
    }

    /// Validate a page's byte length, BLAKE3 digest, and full column/row structure in a single
    /// zero-copy pass (no point-vector heap allocation) and return its per-layer summary.
    pub fn validate_page(&self, page: usize, bytes: &[u8]) -> Result<PageSummary> {
        let entry = self.directory.get(page).ok_or(RecordError::Format("unknown page index"))?;
        if size(bytes.len())? != u64::from(entry.byte_length) {
            return Err(RecordError::Format("wrong page length"));
        }
        verify_hash(entry.hash, bytes)?;
        let verified =
            VerifiedPage::parse(bytes, entry.first_element, entry.element_count, &self.tables)?;
        verified.validate_and_summarize(self.hash, entry.hash)
    }

    /// Compute the per-layer [`PageSummary`] of immutable page bytes whose digest was already
    /// verified (e.g., freshly emitted by [`SegmentBuilder`]) without re-hashing BLAKE3.
    pub fn summarize_verified_page(&self, page: usize, bytes: &[u8]) -> Result<PageSummary> {
        let entry = self.directory.get(page).ok_or(RecordError::Format("unknown page index"))?;
        if size(bytes.len())? != u64::from(entry.byte_length) {
            return Err(RecordError::Format("wrong page length"));
        }
        let verified =
            VerifiedPage::parse(bytes, entry.first_element, entry.element_count, &self.tables)?;
        verified.validate_and_summarize(self.hash, entry.hash)
    }

    /// Borrow a page without re-hashing or re-allocating its coordinate buffer.
    ///
    /// Callers must only supply immutable bytes that have already passed [`Segment::validate_page`]
    /// against this segment.
    pub fn open_page_verified<'a>(
        &'a self,
        page: usize,
        bytes: &'a [u8],
    ) -> Result<VerifiedPage<'a>> {
        let entry = self.directory.get(page).ok_or(RecordError::Format("unknown page index"))?;
        if size(bytes.len())? != u64::from(entry.byte_length) {
            return Err(RecordError::Format("wrong page length"));
        }
        VerifiedPage::parse(bytes, entry.first_element, entry.element_count, &self.tables)
    }

    /// Encode the segment header followed by the ordered page hashes. The BLAKE3 hash
    /// of this entire byte sequence is the segment address.
    pub fn encode_header(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        out.extend(VERSION.to_le_bytes());
        out.extend(self.element_count.to_le_bytes());
        out.extend(size(self.tables.layers.len())?.to_le_bytes());
        for &layer in &self.tables.layers {
            write_layer(layer, &mut out);
        }
        write_strings(&self.tables.names, &mut out)?;
        write_strings(&self.tables.strings, &mut out)?;
        out.extend(size(self.directory.len())?.to_le_bytes());
        for entry in &self.directory {
            out.extend(entry.first_element.to_le_bytes());
            out.extend(entry.element_count.to_le_bytes());
            out.extend(entry.byte_offset.to_le_bytes());
            out.extend(entry.byte_length.to_le_bytes());
            out.push(u8::from(entry.uncullable));
            out.extend(size(entry.layer_bounds.len())?.to_le_bytes());
            for bounds in &entry.layer_bounds {
                write_layer(bounds.layer, &mut out);
                out.push(u8::from(bounds.has_absolute_width));
                for point in [bounds.bounds.min, bounds.bounds.max] {
                    for coordinate in point {
                        out.extend(coordinate.to_le_bytes());
                    }
                }
            }
        }
        for entry in &self.directory {
            out.extend(entry.hash.0);
        }
        Ok(out)
    }

    /// Open and verify an encoded segment header. Pages can be supplied later, in any order.
    pub fn decode_header(expected: Hash, bytes: &[u8]) -> Result<Self> {
        verify_hash(expected, bytes)?;
        let mut input = Reader::new(bytes);
        if input.u32()? != VERSION {
            return Err(RecordError::Format("unsupported segment version"));
        }
        let element_count = input.u64()?;
        let layer_count = count(&mut input, 4)?;
        let mut layers =
            (0..layer_count).map(|_| read_layer(&mut input)).collect::<Result<Vec<_>>>()?;
        let mut names = read_strings(&mut input)?;
        let mut strings = read_strings(&mut input)?;
        let page_count = count(&mut input, MIN_DIRECTORY_ENTRY + 32)?;
        let mut directory = read_directory(&mut input, page_count, element_count)?;
        input.finish()?;
        layers.shrink_to_fit();
        names.shrink_to_fit();
        strings.shrink_to_fit();
        for entry in &mut directory {
            entry.layer_bounds.shrink_to_fit();
        }
        directory.shrink_to_fit();
        Ok(Self {
            tables: Tables { layers, names, strings },
            directory,
            element_count,
            hash: expected,
        })
    }
}

fn write_layer(Layer(number, ty): Layer, out: &mut Vec<u8>) {
    out.extend(number.to_le_bytes());
    out.extend(ty.to_le_bytes());
}

fn read_layer(input: &mut Reader<'_>) -> Result<Layer> {
    Ok(Layer(input.u16()?, input.u16()?))
}

fn count(input: &mut Reader<'_>, min_item_size: usize) -> Result<usize> {
    crate::wire::bounded(input.u64()?, input.len() / min_item_size)
}

fn write_strings(strings: &[Arc<[u8]>], out: &mut Vec<u8>) -> Result<()> {
    out.extend(size(strings.len())?.to_le_bytes());
    for string in strings {
        put_var(size(string.len())?, out);
        out.extend_from_slice(string);
    }
    Ok(())
}

fn read_strings(input: &mut Reader<'_>) -> Result<Vec<Arc<[u8]>>> {
    (0..count(input, 1)?).map(|_| Ok(Arc::from(input.bytes()?))).collect()
}

fn flag(input: &mut Reader<'_>) -> Result<bool> {
    match input.byte()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(RecordError::Format("unknown directory flags")),
    }
}

fn read_directory(
    input: &mut Reader<'_>,
    pages: usize,
    total_elements: u64,
) -> Result<Vec<PageEntry>> {
    let mut directory = Vec::new();
    let mut next_element = 0u64;
    let mut next_offset = 0u64;
    for _ in 0..pages {
        let first_element = input.u64()?;
        let element_count = input.u64()?;
        let byte_offset = input.u64()?;
        let byte_length = input.u32()?;
        let uncullable = flag(input)?;
        if first_element != next_element
            || byte_offset != next_offset
            || element_count == 0
            || !(1..=PAGE_SIZE).contains(&index(u64::from(byte_length))?)
        {
            return Err(RecordError::Format("nonconsecutive or invalid page range"));
        }
        next_element = next_element.checked_add(element_count).ok_or(RecordError::Limit)?;
        next_offset = next_offset.checked_add(u64::from(byte_length)).ok_or(RecordError::Limit)?;
        directory.push(PageEntry {
            first_element,
            element_count,
            byte_offset,
            byte_length,
            hash: Hash([0; 32]),
            layer_bounds: read_bounds(input)?,
            uncullable,
        });
    }
    if next_element != total_elements {
        return Err(RecordError::Format("directory element total does not match the header"));
    }
    for page in &mut directory {
        page.hash = Hash(input.array()?);
    }
    Ok(directory)
}

fn read_bounds(input: &mut Reader<'_>) -> Result<Vec<LayerBounds>> {
    let mut bounds = Vec::<LayerBounds>::new();
    for _ in 0..count(input, BOUNDS_ENTRY)? {
        let layer = read_layer(input)?;
        let has_absolute_width = flag(input)?;
        let min = [i64::from_le_bytes(input.array()?), i64::from_le_bytes(input.array()?)];
        let max = [i64::from_le_bytes(input.array()?), i64::from_le_bytes(input.array()?)];
        if min[0] > max[0]
            || min[1] > max[1]
            || bounds.last().is_some_and(|last| last.layer >= layer)
        {
            return Err(RecordError::Format("unordered layer bounds"));
        }
        bounds.push(LayerBounds { layer, bounds: Bounds { min, max }, has_absolute_width });
    }
    Ok(bounds)
}
