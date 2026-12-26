use super::*;

use std::collections::BTreeMap;

use crate::blob::{BlobInfo, BlobStore};
use crate::gds::GdsElement;
use crate::page::{PageBuffer, Row};
use crate::wire::{size, u32_size};
use crate::{CompactElement, Hash, LayerBounds, RecordError, Result};

/// Seal elements in order. The sink receives each page or external element with its content
/// address. It may keep the bytes in memory or spill them through an application capability.
/// A sink error stops the builder, so a failed append cannot be committed accidentally.
pub struct SegmentBuilder<S> {
    sink: S,
    tables: Tables,
    layer_index: BTreeMap<Layer, u32>,
    name_index: BTreeMap<Arc<[u8]>, u32>,
    string_index: BTreeMap<Arc<[u8]>, u32>,
    page: PageBuffer,
    directory: Vec<PageEntry>,
    element_count: u64,
    page_offset: u64,
    failed: bool,
    scratch: Vec<u8>,
}

impl<S: FnMut(Hash, &[u8]) -> Result<()>> SegmentBuilder<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            tables: Tables::default(),
            layer_index: BTreeMap::new(),
            name_index: BTreeMap::new(),
            string_index: BTreeMap::new(),
            page: PageBuffer::default(),
            directory: Vec::new(),
            element_count: 0,
            page_offset: 0,
            failed: false,
            scratch: Vec::new(),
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
        if let Some(points) = gds.compact_points()
            && let Some(compact) = gds.compact(&points)
        {
            self.scratch.clear();
            if compact.write_records(&mut self.scratch).is_ok() && self.scratch == bytes {
                return self.push_validated_compact(compact);
            }
        }

        let bounds = gds.bounds();
        let layer = gds
            .layer()
            .map(|layer| intern(&mut self.tables.layers, &mut self.layer_index, layer))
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
            .map(|layer| intern(&mut self.tables.layers, &mut self.layer_index, layer))
            .transpose()?;
        let bounds = geometry.bounds();
        self.push_row(
            Row::external(layer, info.length, info.hash),
            bounds,
            bounds.is_none() && !geometry.reference(),
        )
    }

    pub(super) fn with_tables(mut self, tables: &Tables) -> Result<Self> {
        self.layer_index = indexed(&tables.layers)?;
        self.name_index = indexed(&tables.names)?;
        self.string_index = indexed(&tables.strings)?;
        self.tables = tables.clone();
        Ok(self)
    }

    /// Append a typed compact element with canonical GDS record ordering and field presence.
    pub fn push_compact(&mut self, element: CompactElement<'_>) -> Result<()> {
        self.check_live()?;
        self.scratch.clear();
        element.write_records(&mut self.scratch)?;
        self.push_validated_compact(element)
    }

    fn push_validated_compact(&mut self, element: CompactElement<'_>) -> Result<()> {
        let bounds = element.bounds();
        let layer = match bounds {
            Some(bounds) => intern(&mut self.tables.layers, &mut self.layer_index, bounds.layer)?,
            None => 0,
        };
        let dictionary = match element {
            CompactElement::SRef { name, .. } | CompactElement::ARef { name, .. } => {
                intern_bytes(&mut self.tables.names, &mut self.name_index, name)?
            }
            CompactElement::Text { text, .. } => {
                intern_bytes(&mut self.tables.strings, &mut self.string_index, text)?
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
        if !self.page.fits(&row) {
            self.flush_page()?;
        }
        if !self.page.fits(&row) {
            return Err(RecordError::Limit);
        }
        self.page.push(row, bounds, uncullable);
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
        if self.page.count() == 0 {
            return Ok(());
        }
        let bytes = self.page.encode()?;
        let hash = Hash::of(&bytes);
        let byte_length = u32_size(bytes.len())?;
        let next_offset =
            self.page_offset.checked_add(u64::from(byte_length)).ok_or(RecordError::Limit)?;
        let count = size(self.page.count())?;
        self.store(hash, &bytes)?;
        let page = std::mem::take(&mut self.page);
        self.directory.push(PageEntry {
            first_element: self.element_count - count,
            element_count: count,
            byte_offset: self.page_offset,
            byte_length,
            hash,
            layer_bounds: page.bounds.into_values().collect(),
            uncullable: page.uncullable,
        });
        self.page_offset = next_offset;
        Ok(())
    }

    /// Flush the last page and return the header. Its address covers all sealed page hashes.
    pub fn finish(mut self) -> Result<Segment> {
        self.check_live()?;
        self.flush_page()?;
        Segment::new(self.tables, self.directory, self.element_count)
    }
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
