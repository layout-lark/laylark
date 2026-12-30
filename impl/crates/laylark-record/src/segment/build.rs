use super::*;

use std::collections::{BTreeMap, BTreeSet};

use crate::blob::{BlobInfo, BlobStore};
use crate::gds::GdsElement;
use crate::graph::Extent;
use crate::page::{PageBuffer, Row};
use crate::wire::{size, u32_size};
use crate::{Bounds, CompactElement, Hash, LayerBounds, Point, RecordError, Result};

fn union_extent(a: Extent, b: Extent) -> Extent {
    match (a, b) {
        (Extent::Unknown, _) | (_, Extent::Unknown) => Extent::Unknown,
        (Extent::Empty, x) | (x, Extent::Empty) => x,
        (Extent::Known(x), Extent::Known(y)) => Extent::Known(Bounds {
            min: [x.min[0].min(y.min[0]), x.min[1].min(y.min[1])],
            max: [x.max[0].max(y.max[0]), x.max[1].max(y.max[1])],
        }),
    }
}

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
    shape_layer_bits: Vec<u64>,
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
        self.shape_layer_bits.clear();
    }
}

/// One contiguous slice of sealed pages built against pre-populated [`SegmentTables`].
#[derive(Debug)]
pub struct SealedSlice {
    pub(super) directory: Vec<PageEntry>,
    pub(super) element_count: u64,
    pub(super) tables_unchanged: bool,
    pub(super) tables_digest: Hash,
}

impl SealedSlice {
    pub fn directory(&self) -> &[PageEntry] {
        &self.directory
    }

    pub fn element_count(&self) -> u64 {
        self.element_count
    }

    /// Whether no element in this slice diverged from the pre-populated tables.
    pub fn tables_unchanged(&self) -> bool {
        self.tables_unchanged
    }

    /// Content digest of the exact tables used to encode this slice's pages.
    pub fn tables_digest(&self) -> Hash {
        self.tables_digest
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
    shape_extent: Extent,
    scratch: SegmentScratch,
}

impl<S: FnMut(Hash, &[u8]) -> Result<()>> SegmentBuilder<S> {
    pub fn new(sink: S) -> Self {
        Self::with_scratch(sink, SegmentScratch::default())
    }

    /// Number of completed pages flushed to the sink so far.
    pub fn pages_flushed(&self) -> usize {
        self.directory.len()
    }

    /// Return the accumulated non-`TEXT` shape bounding box and touched shape layers
    /// observed across all elements pushed into this builder so far.
    pub fn shape_summary(&self) -> (Extent, Vec<Layer>) {
        let mut layers = Vec::new();
        for (word_idx, &word) in self.scratch.shape_layer_bits.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let idx = word_idx * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if let Some(&layer) = self.tables.layers.get(idx) {
                    layers.push(layer);
                }
            }
        }
        (self.shape_extent, layers)
    }

    #[inline]
    fn record_shape(&mut self, layer_idx: Option<u32>, bounds: Option<LayerBounds>) {
        if let Some(idx) = layer_idx {
            let idx = idx as usize;
            let word = idx / 64;
            if word >= self.scratch.shape_layer_bits.len() {
                self.scratch.shape_layer_bits.resize(word + 1, 0);
            }
            self.scratch.shape_layer_bits[word] |= 1u64 << (idx % 64);
        }
        let ext = match bounds {
            Some(b) => Extent::Known(b.bounds),
            None => Extent::Unknown,
        };
        self.shape_extent = union_extent(self.shape_extent, ext);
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
            shape_extent: Extent::Empty,
            scratch,
        }
    }

    /// Construct a builder pre-seeded with [`SegmentTables`] and reusable scratch buffers.
    pub fn with_tables_and_scratch(
        sink: S,
        tables: &SegmentTables,
        mut scratch: SegmentScratch,
    ) -> Result<Self> {
        scratch.clear();
        scratch.layer_index = indexed(&tables.0.layers)?;
        scratch.name_index = indexed(&tables.0.names)?;
        scratch.string_index = indexed(&tables.0.strings)?;
        Ok(Self {
            sink,
            tables: tables.0.clone(),
            directory: Vec::new(),
            element_count: 0,
            page_offset: 0,
            failed: false,
            shape_extent: Extent::Empty,
            scratch,
        })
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
        // Fast path for canonical closed BOUNDARY records (especially 5-point axis-aligned
        // rectangles, which dominate chip layouts): skip `GdsElement::read`, `write_records`
        // re-serialization, and full byte-slice comparison whenever the framing matches
        // `CompactElement::Boundary::write_records` byte-for-byte.
        if bytes.len() == 64
            && bytes[0..8] == [0x00, 0x04, 0x08, 0x00, 0x00, 0x06, 0x0d, 0x02]
            && bytes[10..14] == [0x00, 0x06, 0x0e, 0x02]
            && bytes[16..20] == [0x00, 0x2c, 0x10, 0x03]
            && bytes[60..64] == [0x00, 0x04, 0x11, 0x00]
            && bytes[20..28] == bytes[52..60]
        {
            let pts: [Point; 5] = std::array::from_fn(|i| {
                let off = 20 + i * 8;
                [
                    i32::from_be_bytes([
                        bytes[off],
                        bytes[off + 1],
                        bytes[off + 2],
                        bytes[off + 3],
                    ]),
                    i32::from_be_bytes([
                        bytes[off + 4],
                        bytes[off + 5],
                        bytes[off + 6],
                        bytes[off + 7],
                    ]),
                ]
            });
            if let Some((min, max, orientation)) = crate::page::detect_rectangle(&pts) {
                let layer_val = Layer(
                    u16::from_be_bytes([bytes[8], bytes[9]]),
                    u16::from_be_bytes([bytes[14], bytes[15]]),
                );
                let layer =
                    intern(&mut self.tables.layers, &mut self.scratch.layer_index, layer_val)?;
                let bounds = LayerBounds {
                    layer: layer_val,
                    bounds: Bounds {
                        min: [i64::from(min[0]), i64::from(min[1])],
                        max: [i64::from(max[0]), i64::from(max[1])],
                    },
                    has_absolute_width: false,
                };
                self.record_shape(Some(layer), Some(bounds));
                return self.push_row(Row::rect(layer, min, max, orientation), Some(bounds), false);
            }
        } else if bytes.len() >= 56
            && bytes[0..8] == [0x00, 0x04, 0x08, 0x00, 0x00, 0x06, 0x0d, 0x02]
            && bytes[10..14] == [0x00, 0x06, 0x0e, 0x02]
            && bytes[18] == 0x10
            && bytes[19] == 0x03
            && bytes[bytes.len() - 4..] == [0x00, 0x04, 0x11, 0x00]
        {
            let xy_len = usize::from(u16::from_be_bytes([bytes[16], bytes[17]]));
            if xy_len + 20 == bytes.len()
                && xy_len >= 36
                && (xy_len - 4).is_multiple_of(8)
                && bytes[20..28] == bytes[bytes.len() - 12..bytes.len() - 4]
            {
                let layer_val = Layer(
                    u16::from_be_bytes([bytes[8], bytes[9]]),
                    u16::from_be_bytes([bytes[14], bytes[15]]),
                );
                self.scratch.points.clear();
                let xy_bytes = &bytes[20..bytes.len() - 4];
                let mut min = [i64::MAX; 2];
                let mut max = [i64::MIN; 2];
                for &[a, b, c, d, e, f, g, h] in xy_bytes.as_chunks::<8>().0 {
                    let pt = [i32::from_be_bytes([a, b, c, d]), i32::from_be_bytes([e, f, g, h])];
                    min[0] = min[0].min(i64::from(pt[0]));
                    min[1] = min[1].min(i64::from(pt[1]));
                    max[0] = max[0].max(i64::from(pt[0]));
                    max[1] = max[1].max(i64::from(pt[1]));
                    self.scratch.points.push(pt);
                }
                let layer =
                    intern(&mut self.tables.layers, &mut self.scratch.layer_index, layer_val)?;
                let bounds = LayerBounds {
                    layer: layer_val,
                    bounds: Bounds { min, max },
                    has_absolute_width: false,
                };
                let compact =
                    CompactElement::Boundary { layer: layer_val, points: &self.scratch.points };
                let row = Row::compact(compact, layer, 0)?;
                let count = self.element_count.checked_add(1).ok_or(RecordError::Limit)?;
                if !self.scratch.page.fits(&row) {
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
                self.scratch.page.push(row, Some(bounds), false);
                self.element_count = count;
                self.record_shape(Some(layer), Some(bounds));
                return Ok(());
            }
        }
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
                    let is_shape = matches!(
                        compact,
                        CompactElement::Boundary { .. } | CompactElement::Path { .. }
                    );
                    let row = Row::compact(compact, layer, dictionary)?;
                    Some((row, bounds, is_shape, layer))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((row, bounds, is_shape, layer)) = compact_row {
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
                if is_shape {
                    self.record_shape(Some(layer), bounds);
                }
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
        if !gds.reference() && !gds.is_text() {
            self.record_shape(layer, bounds);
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
        if !geometry.reference() && !geometry.is_text() {
            self.record_shape(layer, bounds);
        }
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
        let is_shape =
            matches!(element, CompactElement::Boundary { .. } | CompactElement::Path { .. });
        let row = Row::compact(element, layer, dictionary)?;
        if is_shape {
            self.record_shape(Some(layer), bounds);
        }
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

    /// Flush the final page of a slice built against `expected` pre-populated tables and return
    /// its page directory plus cleared scratch buffers.
    pub fn finish_slice_with_scratch(
        mut self,
        expected: &SegmentTables,
    ) -> Result<(SealedSlice, SegmentScratch)> {
        self.check_live()?;
        self.flush_page()?;
        let tables_unchanged = self.tables == expected.0;
        let tables_digest = self.tables.digest();
        self.scratch.clear();
        Ok((
            SealedSlice {
                directory: self.directory,
                element_count: self.element_count,
                tables_unchanged,
                tables_digest,
            },
            self.scratch,
        ))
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

pub(super) fn validate_unique<T: Ord>(values: &[T]) -> Result<()> {
    u32_size(values.len())?;
    let mut seen = BTreeSet::new();
    for value in values {
        if !seen.insert(value) {
            return Err(RecordError::Format("duplicate segment dictionary entry"));
        }
    }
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

#[cfg(test)]
mod fast_path_tests {
    use super::*;
    use crate::Layer;

    fn gds_rec(code: u8, ty: u8, payload: &[u8]) -> Vec<u8> {
        let len = u16::try_from(4 + payload.len()).unwrap();
        let mut out = Vec::with_capacity(usize::from(len));
        out.extend(len.to_be_bytes());
        out.extend([code, ty]);
        out.extend_from_slice(payload);
        out
    }

    fn gds_xy(pts: &[Point]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(pts.len() * 8);
        for &[x, y] in pts {
            payload.extend(x.to_be_bytes());
            payload.extend(y.to_be_bytes());
        }
        gds_rec(0x10, 3, &payload)
    }

    fn canonical_boundary(layer: Layer, pts: &[Point]) -> Vec<u8> {
        [
            gds_rec(0x08, 0, &[]),
            gds_rec(0x0d, 2, &layer.0.to_be_bytes()),
            gds_rec(0x0e, 2, &layer.1.to_be_bytes()),
            gds_xy(pts),
            gds_rec(0x11, 0, &[]),
        ]
        .concat()
    }

    #[test]
    fn canonical_boundary_fast_path_matches_compact_and_preserves_noncanonical_raw() {
        // 1. All 8 rectangle orientations + multi-vertex closed polygon must match `push_compact`
        //    byte-for-byte in encoded W16 pages, segment hash, and GDS export roundtrip.
        let corners = [[-10, -20], [30, -20], [30, 50], [-10, 50]];
        let mut all_shapes: Vec<(Layer, Vec<Point>)> = Vec::new();
        for orient in 0..8u8 {
            let start = usize::from(orient & 3);
            let step = if orient & 4 == 0 { 1 } else { 3 };
            let pts: Vec<Point> = (0..5).map(|i| corners[(start + step * i) % 4]).collect();
            all_shapes.push((Layer(1 + u16::from(orient), u16::from(orient % 3)), pts));
        }
        // L-shape closed polygon (7 vertices) + degenerate bowtie 5-point closed boundary.
        all_shapes.push((
            Layer(10, 0),
            vec![[0, 0], [40, 0], [40, 15], [15, 15], [15, 40], [0, 40], [0, 0]],
        ));
        all_shapes.push((Layer(11, 0), vec![[0, 0], [20, 20], [20, 0], [0, 20], [0, 0]]));

        let mut fast_pages = Vec::new();
        let mut fast_builder = SegmentBuilder::new(|_, b: &[u8]| {
            fast_pages.push(b.to_vec());
            Ok(())
        });
        let mut ref_pages = Vec::new();
        let mut ref_builder = SegmentBuilder::new(|_, b: &[u8]| {
            ref_pages.push(b.to_vec());
            Ok(())
        });

        let mut raw_expected = Vec::new();
        for (layer, pts) in &all_shapes {
            let wire = canonical_boundary(*layer, pts);
            raw_expected.push(wire.clone());
            fast_builder.push_gds_element(&wire).unwrap();
            ref_builder
                .push_compact(CompactElement::Boundary { layer: *layer, points: pts })
                .unwrap();
        }
        let fast_seg = fast_builder.finish().unwrap();
        let ref_seg = ref_builder.finish().unwrap();
        assert_eq!(fast_seg.hash(), ref_seg.hash());
        assert_eq!(fast_pages, ref_pages);

        // Verify exact GDS roundtrip + `summarize_verified_page` matches `validate_page`.
        let summary_fast = fast_seg.summarize_verified_page(0, &fast_pages[0]).unwrap();
        let summary_full = fast_seg.validate_page(0, &fast_pages[0]).unwrap();
        assert_eq!(summary_fast.layers(), summary_full.layers());

        let opened = fast_seg.open_page(0, &fast_pages[0]).unwrap();
        for (elem, want) in opened.elements().zip(&raw_expected) {
            let mut out = Vec::new();
            elem.unwrap().write_gds(&mut out, |_| Ok(None)).unwrap();
            assert_eq!(&out, want);
        }

        // 2. Non-canonical boundaries (reordered DATATYPE before LAYER, ELFLAGS, PROPATTR)
        //    must still roundtrip verbatim via raw fallback without lossy re-encoding.
        let reordered = [
            gds_rec(0x08, 0, &[]),
            gds_rec(0x0e, 2, &0u16.to_be_bytes()),
            gds_rec(0x0d, 2, &1u16.to_be_bytes()),
            gds_xy(&[[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]]),
            gds_rec(0x11, 0, &[]),
        ]
        .concat();
        let with_prop = [
            gds_rec(0x08, 0, &[]),
            gds_rec(0x0d, 2, &1u16.to_be_bytes()),
            gds_rec(0x0e, 2, &0u16.to_be_bytes()),
            gds_xy(&[[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]]),
            gds_rec(0x2b, 2, &7u16.to_be_bytes()),
            gds_rec(0x2c, 6, b"P1"),
            gds_rec(0x11, 0, &[]),
        ]
        .concat();
        let mut raw_pages = Vec::new();
        let mut rb = SegmentBuilder::new(|_, b: &[u8]| {
            raw_pages.push(b.to_vec());
            Ok(())
        });
        rb.push_gds_element(&reordered).unwrap();
        rb.push_gds_element(&with_prop).unwrap();
        let rseg = rb.finish().unwrap();
        let ropen = rseg.open_page(0, &raw_pages[0]).unwrap();
        let got: Vec<Vec<u8>> = ropen
            .elements()
            .map(|e| {
                let mut o = Vec::new();
                e.unwrap().write_gds(&mut o, |_| Ok(None)).unwrap();
                o
            })
            .collect();
        assert_eq!(got, vec![reordered, with_prop]);
    }

    #[test]
    fn prepopulated_tables_and_assemble_slices_roundtrip_and_reject_mutation() {
        use std::sync::Arc;

        let plain_text = |layer: Layer, pt: Point, text: &[u8]| {
            let mut payload = text.to_vec();
            if payload.len() % 2 == 1 {
                payload.push(0);
            }
            [
                gds_rec(0x0c, 0, &[]),
                gds_rec(0x0d, 2, &layer.0.to_be_bytes()),
                gds_rec(0x16, 2, &layer.1.to_be_bytes()),
                gds_xy(&[pt]),
                gds_rec(0x19, 6, &payload),
                gds_rec(0x11, 0, &[]),
            ]
            .concat()
        };

        // Construct 3 slices of mixed elements spanning multiple pages per slice.
        let mut slice_inputs: Vec<Vec<Vec<u8>>> = vec![Vec::new(), Vec::new(), Vec::new()];
        for (si, bucket) in slice_inputs.iter_mut().enumerate() {
            for i in 0..450i32 {
                let l = Layer((i % 3) as u16 + 1, (si as u16) % 2);
                let x = (si as i32) * 10000 + i * 20;
                bucket.push(canonical_boundary(
                    l,
                    &[[x, 0], [x + 10, 0], [x + 10, 10], [x, 10], [x, 0]],
                ));
                if i == 100 {
                    bucket.push(plain_text(Layer(5, 0), [x, 50], b"VDD"));
                    bucket.push(plain_text(Layer(5, 0), [x + 5, 50], b"GND_1"));
                }
            }
        }
        let layers = vec![
            Layer(1, 0),
            Layer(2, 0),
            Layer(3, 0),
            Layer(5, 0),
            Layer(1, 1),
            Layer(2, 1),
            Layer(3, 1),
        ];
        let strings = vec![Arc::from(&b"VDD"[..]), Arc::from(&b"GND_1"[..])];
        let tables = SegmentTables::new(layers.clone(), Vec::new(), strings.clone()).unwrap();

        // Duplicate dictionary entries are rejected upfront.
        assert!(
            SegmentTables::new(vec![Layer(1, 0), Layer(1, 0)], Vec::new(), Vec::new()).is_err()
        );

        let mut all_page_bytes = Vec::new();
        let mut sealed_slices = Vec::new();
        let mut scratch = SegmentScratch::default();
        for bucket in &slice_inputs {
            let mut slice_pages = Vec::new();
            let mut builder = SegmentBuilder::with_tables_and_scratch(
                |_, bytes: &[u8]| {
                    slice_pages.push(bytes.to_vec());
                    Ok(())
                },
                &tables,
                scratch,
            )
            .unwrap();
            for el in bucket {
                builder.push_gds_element(el).unwrap();
            }
            let (sealed, next_scratch) = builder.finish_slice_with_scratch(&tables).unwrap();
            assert!(sealed.tables_unchanged());
            assert_eq!(sealed.element_count(), bucket.len() as u64);
            assert_eq!(sealed.directory().len(), slice_pages.len());
            scratch = next_scratch;
            sealed_slices.push(sealed);
            all_page_bytes.extend(slice_pages);
        }

        let assembled = Segment::assemble_slices(tables.clone(), sealed_slices).unwrap();
        let expected_elems: Vec<&[u8]> =
            slice_inputs.iter().flat_map(|b| b.iter().map(|v| v.as_slice())).collect();
        assert_eq!(assembled.element_count(), expected_elems.len() as u64);
        assert_eq!(assembled.directory().len(), all_page_bytes.len());

        // Header encode/decode roundtrip + per-page validation + GDS element roundtrip.
        let hdr = assembled.encode_header().unwrap();
        let decoded = Segment::decode_header(assembled.hash(), &hdr).unwrap();
        assert_eq!(decoded.hash(), assembled.hash());
        let mut roundtripped = Vec::new();
        for (page_idx, page_bytes) in all_page_bytes.iter().enumerate() {
            let s1 = decoded.validate_page(page_idx, page_bytes).unwrap();
            let s2 = decoded.summarize_verified_page(page_idx, page_bytes).unwrap();
            assert_eq!(s1.layers(), s2.layers());
            let page = decoded.open_page(page_idx, page_bytes).unwrap();
            for elem in page.elements() {
                let mut out = Vec::new();
                elem.unwrap().write_gds(&mut out, |_| Ok(None)).unwrap();
                roundtripped.push(out);
            }
        }
        let got_refs: Vec<&[u8]> = roundtripped.iter().map(|v| v.as_slice()).collect();
        assert_eq!(got_refs, expected_elems);

        // Mutating tables inside a slice marks `tables_unchanged == false` and fails assembly.
        let mut bad_builder = SegmentBuilder::with_tables_and_scratch(
            |_, _: &[u8]| Ok(()),
            &tables,
            SegmentScratch::default(),
        )
        .unwrap();
        bad_builder
            .push_gds_element(&canonical_boundary(
                Layer(99, 0),
                &[[0, 0], [5, 0], [5, 5], [0, 5], [0, 0]],
            ))
            .unwrap();
        let (bad_slice, _) = bad_builder.finish_slice_with_scratch(&tables).unwrap();
        assert!(!bad_slice.tables_unchanged());
        assert!(Segment::assemble_slices(tables, vec![bad_slice]).is_err());

        // Same-length tables with different content/order must be rejected by both
        // `finish_slice_with_scratch` (exact equality) and `Segment::assemble_slices` (digest).
        assert_eq!(
            SegmentTables::default().digest(),
            SegmentTables::new(Vec::new(), Vec::new(), Vec::new()).unwrap().digest()
        );
        let tables_ab = SegmentTables::new(
            vec![Layer(1, 0), Layer(2, 0)],
            Vec::new(),
            vec![Arc::from(&b"VDD"[..]), Arc::from(&b"GND"[..])],
        )
        .unwrap();
        let tables_ba_strings = SegmentTables::new(
            vec![Layer(1, 0), Layer(2, 0)],
            Vec::new(),
            vec![Arc::from(&b"GND"[..]), Arc::from(&b"VDD"[..])],
        )
        .unwrap();
        let tables_ba_layers = SegmentTables::new(
            vec![Layer(2, 0), Layer(1, 0)],
            Vec::new(),
            vec![Arc::from(&b"VDD"[..]), Arc::from(&b"GND"[..])],
        )
        .unwrap();
        assert_ne!(tables_ab.digest(), tables_ba_strings.digest());
        assert_ne!(tables_ab.digest(), tables_ba_layers.digest());

        let sample_text = plain_text(Layer(1, 0), [0, 0], b"VDD");
        // (a) `finish_slice_with_scratch` detects wrong same-length expected tables.
        let mut b1 = SegmentBuilder::with_tables_and_scratch(
            |_, _: &[u8]| Ok(()),
            &tables_ab,
            SegmentScratch::default(),
        )
        .unwrap();
        b1.push_gds_element(&sample_text).unwrap();
        let (mismatch_finish, _) = b1.finish_slice_with_scratch(&tables_ba_strings).unwrap();
        assert!(!mismatch_finish.tables_unchanged());
        assert_eq!(mismatch_finish.tables_digest(), tables_ab.digest());
        assert!(
            Segment::assemble_slices(tables_ba_strings.clone(), vec![mismatch_finish]).is_err()
        );

        // (b) Even when finalized cleanly against `tables_ab`, assembling against same-length
        //     `tables_ba_strings` or `tables_ba_layers` fails digest verification.
        let mut b2 = SegmentBuilder::with_tables_and_scratch(
            |_, _: &[u8]| Ok(()),
            &tables_ab,
            SegmentScratch::default(),
        )
        .unwrap();
        b2.push_gds_element(&sample_text).unwrap();
        let (clean_ab, _) = b2.finish_slice_with_scratch(&tables_ab).unwrap();
        assert!(clean_ab.tables_unchanged());
        assert!(Segment::assemble_slices(tables_ba_strings, vec![clean_ab]).is_err());

        let mut b3 = SegmentBuilder::with_tables_and_scratch(
            |_, _: &[u8]| Ok(()),
            &tables_ab,
            SegmentScratch::default(),
        )
        .unwrap();
        b3.push_gds_element(&sample_text).unwrap();
        let (clean_ab2, _) = b3.finish_slice_with_scratch(&tables_ab).unwrap();
        assert!(Segment::assemble_slices(tables_ba_layers, vec![clean_ab2]).is_err());
    }
}
