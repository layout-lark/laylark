use super::*;

use std::collections::BTreeMap;

use crate::blob::{BlobInfo, BlobStore};
use crate::gds::GdsElement;
use crate::page::{PageBuffer, Row};
use crate::wire::{size, u32_size};
use crate::{CompactElement, Hash, LayerBounds, Point, RecordError, Result};

/// Reusable scratch buffers for [`SegmentBuilder`] so persistent scan workers avoid
/// per-element, per-page, and per-structure heap allocations.
#[derive(Default)]
pub struct SegmentScratch {
    layer_index: BTreeMap<Layer, u32>,
    name_index: BTreeMap<Arc<[u8]>, u32>,
    string_index: BTreeMap<Arc<[u8]>, u32>,
    page: PageBuffer,
    scratch: Vec<u8>,
    points: Vec<Point>,
    encoded_page: Vec<u8>,
}

impl SegmentScratch {
    pub fn clear(&mut self) {
        self.layer_index.clear();
        self.name_index.clear();
        self.string_index.clear();
        self.page.clear();
        self.scratch.clear();
        self.points.clear();
        self.encoded_page.clear();
    }
}

/// Seal elements in order. The sink receives each page or external element with its content
/// address. It may keep the bytes in memory or spill them through an application capability.
/// A sink error stops the builder, so a failed append cannot be committed accidentally.
pub struct SegmentBuilder<S> {
    sink: S,
    tables: Tables,
    directory: Vec<PageEntry>,
    element_count: u64,
    page_offset: u64,
    failed: bool,
    scratch: SegmentScratch,
}

impl<S: FnMut(Hash, &[u8]) -> Result<()>> SegmentBuilder<S> {
    pub fn new(sink: S) -> Self {
        Self::with_scratch(sink, SegmentScratch::default())
    }

    /// Construct a builder reusing previously allocated page and element scratch buffers.
    pub fn with_scratch(sink: S, mut scratch: SegmentScratch) -> Self {
        scratch.clear();
        Self {
            sink,
            tables: Tables::default(),
            directory: Vec::new(),
            element_count: 0,
            page_offset: 0,
            failed: false,
            scratch,
        }
    }

    /// Append a complete, validated GDS element, including its opener and the final ENDEL.
    pub fn push_gds_element(&mut self, bytes: &[u8]) -> Result<()> {
        self.push_gds_with_store(bytes, None)
    }

    pub(super) fn push_gds_with_store(
        &mut self,
        bytes: &[u8],
        store: Option<&dyn BlobStore>,
    ) -> Result<()> {
        self.check_live()?;
        let gds = GdsElement::read(bytes)?;
        if gds.compact_points_into(&mut self.scratch.points) {
            let compact_row = if let Some(compact) = gds.compact(&self.scratch.points) {
                self.scratch.scratch.clear();
                if compact.write_records(&mut self.scratch.scratch).is_ok()
                    && self.scratch.scratch == bytes
                {
                    let bounds = compact.bounds();
                    let layer = match bounds {
                        Some(bounds) => intern(
                            &mut self.tables.layers,
                            &mut self.scratch.layer_index,
                            bounds.layer,
                        )?,
                        None => 0,
                    };
                    let dictionary = match compact {
                        CompactElement::SRef { name, .. } | CompactElement::ARef { name, .. } => {
                            intern_bytes(
                                &mut self.tables.names,
                                &mut self.scratch.name_index,
                                name,
                            )?
                        }
                        CompactElement::Text { text, .. } => intern_bytes(
                            &mut self.tables.strings,
                            &mut self.scratch.string_index,
                            text,
                        )?,
                        _ => 0,
                    };
                    let row = Row::compact(compact, layer, dictionary)?;
                    Some((row, bounds))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((row, bounds)) = compact_row {
                let count = self.element_count.checked_add(1).ok_or(RecordError::Limit)?;
                if !self.scratch.page.fits(&row) {
                    // `row` borrows `self.scratch.points`; flush_page only touches `page`,
                    // `encoded_page`, `sink`, `directory`, `page_offset`, `failed`.
                    flush_page_parts(
                        &mut self.sink,
                        &mut self.scratch.page,
                        &mut self.scratch.encoded_page,
                        &mut self.directory,
                        &mut self.page_offset,
                        self.element_count,
                        &mut self.failed,
                    )?;
                }
                if !self.scratch.page.fits(&row) {
                    return Err(RecordError::Limit);
                }
                self.scratch.page.push(row, bounds, false);
                self.element_count = count;
                return Ok(());
            }
        }

        let bounds = gds.bounds();
        let layer = gds
            .layer()
            .map(|layer| intern(&mut self.tables.layers, &mut self.scratch.layer_index, layer))
            .transpose()?;
        let mut row = Row::raw(layer, bytes)?;
        if row.exceeds_page() {
            let hash = Hash::of(bytes);
            if let Some(store) = store {
                store.put(hash, bytes)?;
            } else {
                self.store(hash, bytes)?;
            }
            row.externalize(hash);
        }
        self.push_row(row, bounds, bounds.is_none() && !gds.reference())
    }

    pub(super) fn push_external(
        &mut self,
        info: BlobInfo,
        geometry: &GdsElement<'_>,
    ) -> Result<()> {
        self.check_live()?;
        let layer = geometry
            .layer()
            .map(|layer| intern(&mut self.tables.layers, &mut self.scratch.layer_index, layer))
            .transpose()?;
        let bounds = geometry.bounds();
        self.push_row(
            Row::external(layer, info.length, info.hash),
            bounds,
            bounds.is_none() && !geometry.reference(),
        )
    }

    pub(super) fn with_tables(mut self, tables: &Tables) -> Result<Self> {
        self.scratch.layer_index = indexed(&tables.layers)?;
        self.scratch.name_index = indexed(&tables.names)?;
        self.scratch.string_index = indexed(&tables.strings)?;
        self.tables = tables.clone();
        Ok(self)
    }

    /// Append a typed compact element with canonical GDS record ordering and field presence.
    pub fn push_compact(&mut self, element: CompactElement<'_>) -> Result<()> {
        self.check_live()?;
        self.scratch.scratch.clear();
        element.write_records(&mut self.scratch.scratch)?;
        self.push_validated_compact(element)
    }

    fn push_validated_compact(&mut self, element: CompactElement<'_>) -> Result<()> {
        let bounds = element.bounds();
        let layer = match bounds {
            Some(bounds) => {
                intern(&mut self.tables.layers, &mut self.scratch.layer_index, bounds.layer)?
            }
            None => 0,
        };
        let dictionary = match element {
            CompactElement::SRef { name, .. } | CompactElement::ARef { name, .. } => {
                intern_bytes(&mut self.tables.names, &mut self.scratch.name_index, name)?
            }
            CompactElement::Text { text, .. } => {
                intern_bytes(&mut self.tables.strings, &mut self.scratch.string_index, text)?
            }
            _ => 0,
        };
        let row = Row::compact(element, layer, dictionary)?;
        self.push_row(row, bounds, false)
    }

    fn push_row(
        &mut self,
        row: Row<'_>,
        bounds: Option<LayerBounds>,
        uncullable: bool,
    ) -> Result<()> {
        let count = self.element_count.checked_add(1).ok_or(RecordError::Limit)?;
        if !self.scratch.page.fits(&row) {
            self.flush_page()?;
        }
        if !self.scratch.page.fits(&row) {
            return Err(RecordError::Limit);
        }
        self.scratch.page.push(row, bounds, uncullable);
        self.element_count = count;
        Ok(())
    }

    pub(super) fn check_live(&self) -> Result<()> {
        if self.failed { Err(RecordError::FailedBuilder) } else { Ok(()) }
    }

    fn store(&mut self, hash: Hash, bytes: &[u8]) -> Result<()> {
        let result = (self.sink)(hash, bytes);
        self.failed |= result.is_err();
        result
    }

    pub(super) fn flush_page(&mut self) -> Result<()> {
        flush_page_parts(
            &mut self.sink,
            &mut self.scratch.page,
            &mut self.scratch.encoded_page,
            &mut self.directory,
            &mut self.page_offset,
            self.element_count,
            &mut self.failed,
        )
    }

    /// Flush the last page and return the header. Its address covers all sealed page hashes.
    pub fn finish(self) -> Result<Segment> {
        self.finish_with_scratch().map(|(seg, _)| seg)
    }

    /// Flush the last page, returning both the sealed segment header and cleared scratch buffers.
    pub fn finish_with_scratch(mut self) -> Result<(Segment, SegmentScratch)> {
        self.check_live()?;
        self.flush_page()?;
        let segment = Segment::new(self.tables, self.directory, self.element_count)?;
        self.scratch.clear();
        Ok((segment, self.scratch))
    }
}

fn flush_page_parts<S: FnMut(Hash, &[u8]) -> Result<()>>(
    sink: &mut S,
    page: &mut PageBuffer,
    encoded: &mut Vec<u8>,
    directory: &mut Vec<PageEntry>,
    page_offset: &mut u64,
    element_count: u64,
    failed: &mut bool,
) -> Result<()> {
    if page.count() == 0 {
        return Ok(());
    }
    page.encode_into(encoded)?;
    let hash = Hash::of(encoded);
    let byte_length = u32_size(encoded.len())?;
    let next_offset = page_offset.checked_add(u64::from(byte_length)).ok_or(RecordError::Limit)?;
    let count = size(page.count())?;
    let result = sink(hash, encoded);
    *failed |= result.is_err();
    result?;
    let (layer_bounds, uncullable) = page.reset_and_take_bounds();
    directory.push(PageEntry {
        first_element: element_count - count,
        element_count: count,
        byte_offset: *page_offset,
        byte_length,
        hash,
        layer_bounds,
        uncullable,
    });
    *page_offset = next_offset;
    Ok(())
}

fn indexed<T: Ord + Clone>(values: &[T]) -> Result<BTreeMap<T, u32>> {
    values.iter().enumerate().map(|(i, value)| Ok((value.clone(), u32_size(i)?))).collect()
}

fn intern<T: Ord + Clone>(
    values: &mut Vec<T>,
    indices: &mut BTreeMap<T, u32>,
    value: T,
) -> Result<u32> {
    use std::collections::btree_map::Entry;
    match indices.entry(value) {
        Entry::Occupied(entry) => Ok(*entry.get()),
        Entry::Vacant(entry) => {
            let index = u32_size(values.len())?;
            values.push(entry.key().clone());
            entry.insert(index);
            Ok(index)
        }
    }
}

fn intern_bytes(
    values: &mut Vec<Arc<[u8]>>,
    indices: &mut BTreeMap<Arc<[u8]>, u32>,
    value: &[u8],
) -> Result<u32> {
    if let Some(&index) = indices.get(value) {
        return Ok(index);
    }
    intern(values, indices, Arc::from(value))
}
