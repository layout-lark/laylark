use super::*;

use std::{io::Write, sync::Arc};

use crate::blob::{BlobInfo, BlobStore, copy_verified};
use crate::segment::Tables;
use crate::wire::{Reader, index, size};
use crate::{CompactElement, Hash, Layer, PathEnds, RecordError, Result, Transform, verify_hash};

/// Borrowed data for one element. Rectangles retain their original start corner and winding.
#[derive(Debug)]
pub enum ElementData<'a> {
    Rectangle { min: Point, max: Point, orientation: u8 },
    Polygon(&'a [Point]),
    Compact(CompactElement<'a>),
    Raw(&'a [u8]),
    External { hash: Hash, length: u64 },
}

/// One element in sealing order. A reference may have no layer.
#[derive(Debug)]
pub struct ElementView<'a> {
    pub ordinal: u64,
    pub layer: Option<Layer>,
    pub data: ElementData<'a>,
}

impl ElementView<'_> {
    /// Export with a bounded external-blob reader. Verification reads the same immutable
    /// snapshot twice, so a length or digest mismatch never reaches the output sink.
    pub fn write_gds_stream(&self, sink: &mut impl Write, store: &dyn BlobStore) -> Result<()> {
        if let ElementData::External { hash, length } = self.data {
            let blob = store.get(hash)?.ok_or(RecordError::MissingBlob(hash))?;
            copy_verified(blob.as_ref(), BlobInfo { hash, length }, sink)
        } else {
            self.write_gds(sink, |_| Ok(None))
        }
    }

    /// Write the original GDS element, resolving an external raw element only when needed.
    pub fn write_gds(
        &self,
        sink: &mut impl Write,
        mut get_blob: impl FnMut(Hash) -> Result<Option<Arc<[u8]>>>,
    ) -> Result<()> {
        match self.data {
            ElementData::Raw(bytes) => sink.write_all(bytes)?,
            ElementData::External { hash, length } => {
                let bytes = get_blob(hash)?.ok_or(RecordError::MissingBlob(hash))?;
                if size(bytes.len())? != length {
                    return Err(RecordError::Format("wrong external element length"));
                }
                verify_hash(hash, &bytes)?;
                sink.write_all(&bytes)?;
            }
            ElementData::Rectangle { min, max, orientation } => {
                let points = rectangle_points(min, max, orientation);
                write_compact(
                    CompactElement::Boundary {
                        layer: required_layer(self.layer)?,
                        points: &points,
                    },
                    sink,
                )?;
            }
            ElementData::Polygon(vertices) => {
                let first = vertices.first().ok_or(RecordError::Format("empty polygon"))?;
                let mut points = Vec::with_capacity(vertices.len() + 1);
                points.extend_from_slice(vertices);
                points.push(*first);
                write_compact(
                    CompactElement::Boundary {
                        layer: required_layer(self.layer)?,
                        points: &points,
                    },
                    sink,
                )?;
            }
            ElementData::Compact(element) => write_compact(element, sink)?,
        }
        Ok(())
    }
}

fn write_compact(element: CompactElement<'_>, sink: &mut impl Write) -> Result<()> {
    let mut bytes = Vec::new();
    element.write_records(&mut bytes)?;
    sink.write_all(&bytes)?;
    Ok(())
}

#[derive(Clone)]
struct Columns<'a> {
    tags: &'a [u8],
    layers: Reader<'a>,
    fields: Reader<'a>,
    raw: Reader<'a>,
    wide_layer: bool,
}

/// A validated page. The byte columns borrow the caller's buffer. Coordinates are decoded once
/// into aligned integer storage, then borrowed by element views.
pub struct Page<'a> {
    columns: Columns<'a>,
    points: Vec<Point>,
    first: u64,
    tables: &'a Tables,
}

impl<'a> Page<'a> {
    pub(crate) fn open(
        bytes: &'a [u8],
        first: u64,
        count: u64,
        tables: &'a Tables,
    ) -> Result<Self> {
        if bytes.len() > PAGE_SIZE {
            return Err(RecordError::Format("page exceeds the size limit"));
        }
        let mut bytes = Reader::new(bytes);
        let rows = index(u64::from(bytes.u32()?))?;
        let fields = index(u64::from(bytes.u32()?))?;
        let points = bytes.u32()?;
        let raw = index(u64::from(bytes.u32()?))?;
        let flags = bytes.byte()?;
        if flags & !WIDE_LAYER != 0 || rows == 0 || size(rows)? != count {
            return Err(RecordError::Format("invalid page flags or element count"));
        }
        let wide_layer = flags & WIDE_LAYER != 0;
        let width = if wide_layer { 4 } else { 2 };
        let columns = Columns {
            tags: bytes.take(rows)?,
            layers: Reader::new(bytes.take(rows.checked_mul(width).ok_or(RecordError::Limit)?)?),
            fields: Reader::new(bytes.take(fields)?),
            raw: Reader::new(&[]),
            wide_layer,
        };
        let points = bytes.take_wire(u64::from(points) * 8)?;
        let points = points
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&[a, b, c, d, e, f, g, h]| {
                [i32::from_le_bytes([a, b, c, d]), i32::from_le_bytes([e, f, g, h])]
            })
            .collect();
        let columns = Columns { raw: Reader::new(bytes.take(raw)?), ..columns };
        bytes.finish()?;
        let page = Self { columns, points, first, tables };
        let mut elements = page.rows();
        for element in elements.by_ref() {
            element?;
        }
        elements.finish()?;
        Ok(page)
    }

    fn rows(&self) -> Rows<'_> {
        Rows {
            columns: self.columns.clone(),
            points: &self.points,
            ordinal: self.first,
            tables: self.tables,
        }
    }

    /// Borrow elements and their coordinate slices in sealing order.
    pub fn elements(&self) -> impl Iterator<Item = Result<ElementView<'_>>> {
        self.rows()
    }
}

struct Rows<'a> {
    columns: Columns<'a>,
    points: &'a [Point],
    ordinal: u64,
    tables: &'a Tables,
}

impl<'a> Rows<'a> {
    fn finish(self) -> Result<()> {
        self.columns.layers.finish()?;
        self.columns.fields.finish()?;
        self.columns.raw.finish()?;
        if self.points.is_empty() {
            Ok(())
        } else {
            Err(RecordError::Format("trailing coordinates"))
        }
    }

    fn points(&mut self, count: usize) -> Result<&'a [Point]> {
        let (head, tail) =
            self.points.split_at_checked(count).ok_or(RecordError::Format("truncated points"))?;
        self.points = tail;
        Ok(head)
    }

    fn layer(&mut self, kind: u8, has_layer: bool) -> Result<Option<Layer>> {
        let layer = if self.columns.wide_layer {
            self.columns.layers.u32()?
        } else {
            u32::from(self.columns.layers.u16()?)
        };
        if matches!(kind, SREF | AREF) || !has_layer {
            if layer != 0 {
                return Err(RecordError::Format("layer index on a layerless row"));
            }
            return Ok(None);
        }
        self.tables
            .layers
            .get(index(u64::from(layer))?)
            .copied()
            .map(Some)
            .ok_or(RecordError::Format("unknown layer index"))
    }

    fn field_bytes(&mut self, dictionary: &'a [Arc<[u8]>]) -> Result<&'a [u8]> {
        dictionary
            .get(crate::wire::bounded(self.columns.fields.var()?, dictionary.len())?)
            .map(AsRef::as_ref)
            .ok_or(RecordError::Format("unknown string index"))
    }

    fn element(&mut self, tag: u8, ordinal: u64) -> Result<ElementView<'a>> {
        let kind = tag & KIND_MASK;
        let raw = matches!(kind, RAW | EXTERNAL);
        let flags = match kind {
            RECT => 0x38,
            RAW | EXTERNAL => RAW_HAS_LAYER,
            _ => 0,
        };
        if tag & !(KIND_MASK | flags) != 0 {
            return Err(RecordError::Format("unknown element flags"));
        }
        let layer = self.layer(kind, !raw || tag & RAW_HAS_LAYER != 0)?;
        let data = match kind {
            RECT => {
                let [min, max] = self.fixed_points()?;
                if min[0] >= max[0] || min[1] >= max[1] {
                    return Err(RecordError::Format("invalid rectangle bounds"));
                }
                ElementData::Rectangle { min, max, orientation: tag >> 3 }
            }
            POLYGON => {
                let count = self.columns.fields.var()?;
                if !(3..=8190).contains(&count) {
                    return Err(RecordError::Format("invalid polygon point count"));
                }
                let points = self.points(index(count)?)?;
                ElementData::Polygon(points)
            }
            PATH => {
                let count = self.columns.fields.var()?;
                if !(2..=8191).contains(&count) {
                    return Err(RecordError::Format("invalid path point count"));
                }
                let width = i32::from_le_bytes(self.columns.fields.array()?);
                let code = self.columns.fields.byte()?;
                let (start, end) = if code == 4 {
                    (
                        i32::from_le_bytes(self.columns.fields.array()?),
                        i32::from_le_bytes(self.columns.fields.array()?),
                    )
                } else {
                    (0, 0)
                };
                let ends = PathEnds::parse(u16::from(code), start, end)
                    .ok_or(RecordError::Format("unknown path type"))?;
                let points = self.points(index(count)?)?;
                ElementData::Compact(CompactElement::Path {
                    layer: required_layer(layer)?,
                    points,
                    width,
                    ends,
                })
            }
            SREF => {
                let name = self.field_bytes(&self.tables.names)?;
                let transform = read_transform(&mut self.columns.fields)?;
                let [origin] = self.fixed_points()?;
                ElementData::Compact(CompactElement::SRef { name, origin, transform })
            }
            AREF => {
                let name = self.field_bytes(&self.tables.names)?;
                let columns = self.columns.fields.u16()?;
                let rows = self.columns.fields.u16()?;
                let transform = read_transform(&mut self.columns.fields)?;
                let points = self.fixed_points()?;
                ElementData::Compact(CompactElement::ARef {
                    name,
                    points,
                    columns,
                    rows,
                    transform,
                })
            }
            TEXT => {
                let text = self.field_bytes(&self.tables.strings)?;
                let [origin] = self.fixed_points()?;
                ElementData::Compact(CompactElement::Text {
                    layer: required_layer(layer)?,
                    origin,
                    text,
                })
            }
            RAW => ElementData::Raw(self.columns.raw.take_wire(self.columns.fields.var()?)?),
            EXTERNAL => {
                let length = self.columns.fields.var()?;
                let hash = Hash(self.columns.fields.array()?);
                ElementData::External { hash, length }
            }
            _ => return Err(RecordError::Format("unknown element kind")),
        };
        Ok(ElementView { ordinal, layer, data })
    }

    fn fixed_points<const N: usize>(&mut self) -> Result<[Point; N]> {
        self.points(N)?.try_into().map_err(|_| RecordError::Format("truncated points"))
    }
}

impl<'a> Iterator for Rows<'a> {
    type Item = Result<ElementView<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let (&tag, tail) = self.columns.tags.split_first()?;
        self.columns.tags = tail;
        let ordinal = self.ordinal;
        self.ordinal += 1;
        Some(self.element(tag, ordinal))
    }
}

fn required_layer(layer: Option<Layer>) -> Result<Layer> {
    layer.ok_or(RecordError::Format("missing layer"))
}

fn read_transform(fields: &mut Reader<'_>) -> Result<Transform> {
    let flags = fields.u16()?;
    let mask = fields.byte()?;
    if mask & !3 != 0 {
        return Err(RecordError::Format("unknown transform flags"));
    }
    let mag = (mask & 1 != 0).then(|| fields.array()).transpose()?;
    let angle = (mask & 2 != 0).then(|| fields.array()).transpose()?;
    Ok(Transform { flags, mag, angle })
}

/// Per-layer element statistics recorded while validating a W16 page.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PageLayerStats {
    pub rect_count: u32,
    pub text_count: u32,
    pub complex: bool,
}

impl PageLayerStats {
    /// True when this layer contains only `Rectangle` and compact `Text` elements.
    pub fn is_simple(self) -> bool {
        !self.complex
    }
}

/// Immutable per-layer summary bound to a verified `(segment, page)` digest pair.
///
/// Only `Segment::validate_page` constructs a `PageSummary`, so holding a matching summary
/// certifies that length, BLAKE3 digest, and full column/row structure have already passed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageSummary {
    segment_hash: Hash,
    page_hash: Hash,
    layers: Box<[(Layer, PageLayerStats)]>,
}

impl PageSummary {
    pub fn matches(&self, segment_hash: Hash, page_hash: Hash) -> bool {
        self.segment_hash == segment_hash && self.page_hash == page_hash
    }

    pub fn layers(&self) -> &[(Layer, PageLayerStats)] {
        &self.layers
    }

    pub fn layer_stats(&self, layer: Layer) -> Option<PageLayerStats> {
        self.layers.binary_search_by_key(&layer, |&(l, _)| l).ok().map(|idx| self.layers[idx].1)
    }

    pub fn is_simple(&self, layer: Layer) -> bool {
        self.layer_stats(layer).is_none_or(PageLayerStats::is_simple)
    }

    pub fn allocated_bytes(&self) -> usize {
        self.layers.len() * std::mem::size_of::<(Layer, PageLayerStats)>()
    }
}

/// Zero-copy borrowed element data decoded directly from an immutable verified W16 page.
#[derive(Debug)]
pub enum VerifiedElementData<'a> {
    Rectangle { min: Point, max: Point, orientation: u8 },
    Polygon { points_le: &'a [u8] },
    Path { layer: Layer, points_le: &'a [u8], width: i32, ends: PathEnds },
    SRef { name: &'a [u8], origin: Point, transform: Transform },
    ARef { name: &'a [u8], points: [Point; 3], columns: u16, rows: u16, transform: Transform },
    Text { layer: Layer, origin: Point, text: &'a [u8] },
    Raw(&'a [u8]),
    External { hash: Hash, length: u64 },
}

/// One element yielded by [`VerifiedPage::elements`].
#[derive(Debug)]
pub struct VerifiedElement<'a> {
    pub ordinal: u64,
    pub layer: Option<Layer>,
    pub data: VerifiedElementData<'a>,
}

/// Simple geometry yielded by [`VerifiedPage::visit_simple_layer`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimpleElement {
    Rectangle { min: Point, max: Point },
    Text { origin: Point },
}

/// Zero-copy borrowed view of an immutable W16 page whose BLAKE3 digest and row layout
/// have already been validated against its segment header.
pub struct VerifiedPage<'a> {
    columns: Columns<'a>,
    points: &'a [u8],
    first: u64,
    tables: &'a Tables,
}

#[inline]
fn decode_point_le(bytes: &[u8]) -> Point {
    let x = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let y = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    [x, y]
}

impl<'a> VerifiedPage<'a> {
    pub(crate) fn parse(
        bytes: &'a [u8],
        first: u64,
        count: u64,
        tables: &'a Tables,
    ) -> Result<Self> {
        if bytes.len() > PAGE_SIZE {
            return Err(RecordError::Format("page exceeds the size limit"));
        }
        let mut bytes = Reader::new(bytes);
        let rows = index(u64::from(bytes.u32()?))?;
        let fields = index(u64::from(bytes.u32()?))?;
        let points = bytes.u32()?;
        let raw = index(u64::from(bytes.u32()?))?;
        let flags = bytes.byte()?;
        if flags & !WIDE_LAYER != 0 || rows == 0 || size(rows)? != count {
            return Err(RecordError::Format("invalid page flags or element count"));
        }
        let wide_layer = flags & WIDE_LAYER != 0;
        let width = if wide_layer { 4 } else { 2 };
        let columns = Columns {
            tags: bytes.take(rows)?,
            layers: Reader::new(bytes.take(rows.checked_mul(width).ok_or(RecordError::Limit)?)?),
            fields: Reader::new(bytes.take(fields)?),
            raw: Reader::new(&[]),
            wide_layer,
        };
        let points = bytes.take_wire(u64::from(points) * 8)?;
        let columns = Columns { raw: Reader::new(bytes.take(raw)?), ..columns };
        bytes.finish()?;
        Ok(Self { columns, points, first, tables })
    }

    pub(crate) fn validate_and_summarize(
        &self,
        segment_hash: Hash,
        page_hash: Hash,
    ) -> Result<PageSummary> {
        let mut per_layer = vec![PageLayerStats::default(); self.tables.layers.len()];
        let mut rows = self.rows();
        while let Some((tag, layer_idx, element)) = rows.next_with_index()? {
            let _ = element;
            if let Some(idx) = layer_idx {
                let stats = &mut per_layer[idx];
                match tag & KIND_MASK {
                    RECT => stats.rect_count = stats.rect_count.saturating_add(1),
                    TEXT => stats.text_count = stats.text_count.saturating_add(1),
                    POLYGON | PATH | RAW | EXTERNAL => stats.complex = true,
                    _ => {}
                }
            }
        }
        rows.finish()?;
        let mut layers: Vec<(Layer, PageLayerStats)> = self
            .tables
            .layers
            .iter()
            .copied()
            .zip(per_layer)
            .filter(|(_, s)| s.rect_count > 0 || s.text_count > 0 || s.complex)
            .collect();
        layers.sort_unstable_by_key(|&(l, _)| l);
        let mut merged: Vec<(Layer, PageLayerStats)> = Vec::with_capacity(layers.len());
        for (layer, stats) in layers {
            if let Some((last_layer, last_stats)) = merged.last_mut()
                && *last_layer == layer
            {
                last_stats.rect_count = last_stats.rect_count.saturating_add(stats.rect_count);
                last_stats.text_count = last_stats.text_count.saturating_add(stats.text_count);
                last_stats.complex |= stats.complex;
            } else {
                merged.push((layer, stats));
            }
        }
        Ok(PageSummary { segment_hash, page_hash, layers: merged.into_boxed_slice() })
    }

    fn rows(&self) -> VerifiedRows<'a> {
        VerifiedRows {
            columns: self.columns.clone(),
            points: self.points,
            ordinal: self.first,
            tables: self.tables,
        }
    }

    /// Borrow all elements in sealing order without allocating a point buffer.
    pub fn elements(&self) -> impl Iterator<Item = Result<VerifiedElement<'a>>> + 'a {
        self.rows()
    }

    /// Fast zero-allocation pass over a single layer that is already known to contain
    /// only `Rectangle` and compact `Text` elements. Non-matching rows skip point decoding.
    pub fn visit_simple_layer<E>(
        &self,
        target: Layer,
        mut visit: impl FnMut(SimpleElement) -> std::result::Result<(), E>,
        map_record: impl Fn(RecordError) -> E,
    ) -> std::result::Result<(), E> {
        if !self.tables.layers.contains(&target) {
            return Ok(());
        }
        let mut rows = self.rows();
        while let Some((&tag, tail)) = rows.columns.tags.split_first() {
            rows.columns.tags = tail;
            let kind = tag & KIND_MASK;
            let raw = matches!(kind, RAW | EXTERNAL);
            let has_layer = !raw || tag & RAW_HAS_LAYER != 0;
            let raw_layer = if rows.columns.wide_layer {
                rows.columns.layers.u32().map_err(&map_record)?
            } else {
                u32::from(rows.columns.layers.u16().map_err(&map_record)?)
            };
            let matches_target = !matches!(kind, SREF | AREF)
                && has_layer
                && usize::try_from(raw_layer)
                    .ok()
                    .and_then(|idx| self.tables.layers.get(idx))
                    .copied()
                    == Some(target);
            match kind {
                RECT => {
                    let bytes = rows.take_point_bytes(2).map_err(&map_record)?;
                    if matches_target {
                        visit(SimpleElement::Rectangle {
                            min: decode_point_le(&bytes[0..8]),
                            max: decode_point_le(&bytes[8..16]),
                        })?;
                    }
                }
                TEXT => {
                    let _ = rows.columns.fields.var().map_err(&map_record)?;
                    let bytes = rows.take_point_bytes(1).map_err(&map_record)?;
                    if matches_target {
                        visit(SimpleElement::Text { origin: decode_point_le(&bytes[0..8]) })?;
                    }
                }
                POLYGON => {
                    if matches_target {
                        return Err(map_record(RecordError::Format(
                            "unexpected polygon on simple layer",
                        )));
                    }
                    let count = rows.columns.fields.var().map_err(&map_record)?;
                    let count = index(count).map_err(&map_record)?;
                    let _ = rows.take_point_bytes(count).map_err(&map_record)?;
                }
                PATH => {
                    if matches_target {
                        return Err(map_record(RecordError::Format(
                            "unexpected path on simple layer",
                        )));
                    }
                    let count = rows.columns.fields.var().map_err(&map_record)?;
                    let _ = rows.columns.fields.array::<4>().map_err(&map_record)?;
                    let code = rows.columns.fields.byte().map_err(&map_record)?;
                    if code == 4 {
                        let _ = rows.columns.fields.array::<8>().map_err(&map_record)?;
                    }
                    let count = index(count).map_err(&map_record)?;
                    let _ = rows.take_point_bytes(count).map_err(&map_record)?;
                }
                SREF => {
                    let _ = rows.columns.fields.var().map_err(&map_record)?;
                    let _ = read_transform(&mut rows.columns.fields).map_err(&map_record)?;
                    let _ = rows.take_point_bytes(1).map_err(&map_record)?;
                }
                AREF => {
                    let _ = rows.columns.fields.var().map_err(&map_record)?;
                    let _ = rows.columns.fields.array::<4>().map_err(&map_record)?;
                    let _ = read_transform(&mut rows.columns.fields).map_err(&map_record)?;
                    let _ = rows.take_point_bytes(3).map_err(&map_record)?;
                }
                RAW => {
                    if matches_target {
                        return Err(map_record(RecordError::Format(
                            "unexpected raw element on simple layer",
                        )));
                    }
                    let len = rows.columns.fields.var().map_err(&map_record)?;
                    let _ = rows.columns.raw.take_wire(len).map_err(&map_record)?;
                }
                EXTERNAL => {
                    if matches_target {
                        return Err(map_record(RecordError::Format(
                            "unexpected external element on simple layer",
                        )));
                    }
                    let _ = rows.columns.fields.var().map_err(&map_record)?;
                    let _ = rows.columns.fields.array::<32>().map_err(&map_record)?;
                }
                _ => return Err(map_record(RecordError::Format("unknown element kind"))),
            }
        }
        Ok(())
    }
}

struct VerifiedRows<'a> {
    columns: Columns<'a>,
    points: &'a [u8],
    ordinal: u64,
    tables: &'a Tables,
}

impl<'a> VerifiedRows<'a> {
    fn finish(self) -> Result<()> {
        self.columns.layers.finish()?;
        self.columns.fields.finish()?;
        self.columns.raw.finish()?;
        if self.points.is_empty() {
            Ok(())
        } else {
            Err(RecordError::Format("trailing coordinates"))
        }
    }

    #[inline]
    fn take_point_bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let byte_len = count.checked_mul(8).ok_or(RecordError::Limit)?;
        let (head, tail) = self
            .points
            .split_at_checked(byte_len)
            .ok_or(RecordError::Format("truncated points"))?;
        self.points = tail;
        Ok(head)
    }

    #[inline]
    fn fixed_points<const N: usize>(&mut self) -> Result<[Point; N]> {
        let bytes = self.take_point_bytes(N)?;
        Ok(std::array::from_fn(|i| decode_point_le(&bytes[i * 8..i * 8 + 8])))
    }

    fn layer_index(&mut self, kind: u8, has_layer: bool) -> Result<Option<usize>> {
        let layer = if self.columns.wide_layer {
            self.columns.layers.u32()?
        } else {
            u32::from(self.columns.layers.u16()?)
        };
        if matches!(kind, SREF | AREF) || !has_layer {
            if layer != 0 {
                return Err(RecordError::Format("layer index on a layerless row"));
            }
            return Ok(None);
        }
        let idx = index(u64::from(layer))?;
        if idx < self.tables.layers.len() {
            Ok(Some(idx))
        } else {
            Err(RecordError::Format("unknown layer index"))
        }
    }

    fn field_bytes(&mut self, dictionary: &'a [Arc<[u8]>]) -> Result<&'a [u8]> {
        dictionary
            .get(crate::wire::bounded(self.columns.fields.var()?, dictionary.len())?)
            .map(AsRef::as_ref)
            .ok_or(RecordError::Format("unknown string index"))
    }

    fn next_with_index(&mut self) -> Result<Option<(u8, Option<usize>, VerifiedElement<'a>)>> {
        let Some((&tag, tail)) = self.columns.tags.split_first() else {
            return Ok(None);
        };
        self.columns.tags = tail;
        let ordinal = self.ordinal;
        self.ordinal += 1;
        let kind = tag & KIND_MASK;
        let raw = matches!(kind, RAW | EXTERNAL);
        let flags = match kind {
            RECT => 0x38,
            RAW | EXTERNAL => RAW_HAS_LAYER,
            _ => 0,
        };
        if tag & !(KIND_MASK | flags) != 0 {
            return Err(RecordError::Format("unknown element flags"));
        }
        let layer_idx = self.layer_index(kind, !raw || tag & RAW_HAS_LAYER != 0)?;
        let layer = layer_idx.map(|idx| self.tables.layers[idx]);
        let data = match kind {
            RECT => {
                let [min, max] = self.fixed_points()?;
                if min[0] >= max[0] || min[1] >= max[1] {
                    return Err(RecordError::Format("invalid rectangle bounds"));
                }
                VerifiedElementData::Rectangle { min, max, orientation: tag >> 3 }
            }
            POLYGON => {
                let count = self.columns.fields.var()?;
                if !(3..=8190).contains(&count) {
                    return Err(RecordError::Format("invalid polygon point count"));
                }
                let points_le = self.take_point_bytes(index(count)?)?;
                VerifiedElementData::Polygon { points_le }
            }
            PATH => {
                let count = self.columns.fields.var()?;
                if !(2..=8191).contains(&count) {
                    return Err(RecordError::Format("invalid path point count"));
                }
                let width = i32::from_le_bytes(self.columns.fields.array()?);
                let code = self.columns.fields.byte()?;
                let (start, end) = if code == 4 {
                    (
                        i32::from_le_bytes(self.columns.fields.array()?),
                        i32::from_le_bytes(self.columns.fields.array()?),
                    )
                } else {
                    (0, 0)
                };
                let ends = PathEnds::parse(u16::from(code), start, end)
                    .ok_or(RecordError::Format("unknown path type"))?;
                let points_le = self.take_point_bytes(index(count)?)?;
                VerifiedElementData::Path { layer: required_layer(layer)?, points_le, width, ends }
            }
            SREF => {
                let name = self.field_bytes(&self.tables.names)?;
                let transform = read_transform(&mut self.columns.fields)?;
                let [origin] = self.fixed_points()?;
                VerifiedElementData::SRef { name, origin, transform }
            }
            AREF => {
                let name = self.field_bytes(&self.tables.names)?;
                let columns = self.columns.fields.u16()?;
                let rows = self.columns.fields.u16()?;
                let transform = read_transform(&mut self.columns.fields)?;
                let points = self.fixed_points()?;
                VerifiedElementData::ARef { name, points, columns, rows, transform }
            }
            TEXT => {
                let text = self.field_bytes(&self.tables.strings)?;
                let [origin] = self.fixed_points()?;
                VerifiedElementData::Text { layer: required_layer(layer)?, origin, text }
            }
            RAW => {
                VerifiedElementData::Raw(self.columns.raw.take_wire(self.columns.fields.var()?)?)
            }
            EXTERNAL => {
                let length = self.columns.fields.var()?;
                let hash = Hash(self.columns.fields.array()?);
                VerifiedElementData::External { hash, length }
            }
            _ => return Err(RecordError::Format("unknown element kind")),
        };
        Ok(Some((tag, layer_idx, VerifiedElement { ordinal, layer, data })))
    }
}

impl<'a> Iterator for VerifiedRows<'a> {
    type Item = Result<VerifiedElement<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_with_index() {
            Ok(Some((_, _, elem))) => Some(Ok(elem)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

#[cfg(test)]
mod verified_tests {
    use super::*;
    use crate::segment::SegmentBuilder;

    fn rect_pts(x0: i32, y0: i32, x1: i32, y1: i32) -> [Point; 5] {
        [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
    }

    #[test]
    fn validate_page_and_verified_page_match_open_page_and_detect_corruption() {
        let mut pages = Vec::new();
        let mut builder = SegmentBuilder::new(|_, bytes: &[u8]| {
            pages.push(bytes.to_vec());
            Ok(())
        });
        let l1 = Layer(1, 0);
        let l2 = Layer(2, 0);
        let l3 = Layer(3, 0);
        let l4 = Layer(4, 0);
        // Layer 1: pure rectangles.
        for i in 0..8i32 {
            let pts = rect_pts(i * 10, 0, i * 10 + 6, 8);
            builder.push_compact(CompactElement::Boundary { layer: l1, points: &pts }).unwrap();
        }
        // Layer 2: rectangles + compact text (still simple).
        let pts = rect_pts(0, 20, 12, 30);
        builder.push_compact(CompactElement::Boundary { layer: l2, points: &pts }).unwrap();
        builder
            .push_compact(CompactElement::Text { layer: l2, origin: [5, 25], text: b"PIN_A" })
            .unwrap();
        // Layer 3: polygon (complex).
        let poly = [[0, 0], [10, 0], [10, 5], [5, 5], [5, 10], [0, 10], [0, 0]];
        builder.push_compact(CompactElement::Boundary { layer: l3, points: &poly }).unwrap();
        // Layer 4: path (complex).
        let path = [[0, 0], [20, 0], [20, 20]];
        builder
            .push_compact(CompactElement::Path {
                layer: l4,
                points: &path,
                width: 4,
                ends: PathEnds::Flush,
            })
            .unwrap();
        let segment = builder.finish().unwrap();
        assert_eq!(pages.len(), 1);
        let entry = &segment.directory()[0];

        let summary = segment.validate_page(0, &pages[0]).unwrap();
        assert!(summary.matches(segment.hash(), entry.hash));
        assert!(!summary.matches(Hash([1; 32]), entry.hash));
        assert!(!summary.matches(segment.hash(), Hash([2; 32])));
        assert!(summary.is_simple(l1));
        assert!(summary.is_simple(l2));
        assert!(!summary.is_simple(l3));
        assert!(!summary.is_simple(l4));
        assert!(summary.is_simple(Layer(99, 0)));
        assert_eq!(
            summary.layer_stats(l1),
            Some(PageLayerStats { rect_count: 8, text_count: 0, complex: false })
        );
        assert_eq!(
            summary.layer_stats(l2),
            Some(PageLayerStats { rect_count: 1, text_count: 1, complex: false })
        );
        assert_eq!(
            summary.layer_stats(l3),
            Some(PageLayerStats { rect_count: 0, text_count: 0, complex: true })
        );
        assert_eq!(
            summary.layer_stats(l4),
            Some(PageLayerStats { rect_count: 0, text_count: 0, complex: true })
        );

        // VerifiedPage::elements and visit_simple_layer match open_page bit-for-bit.
        let opened = segment.open_page(0, &pages[0]).unwrap();
        let verified = segment.open_page_verified(0, &pages[0]).unwrap();
        let open_rows: Vec<_> = opened.elements().map(|r| r.unwrap()).collect();
        let ver_rows: Vec<_> = verified.elements().map(|r| r.unwrap()).collect();
        assert_eq!(open_rows.len(), ver_rows.len());
        for (a, b) in open_rows.iter().zip(&ver_rows) {
            assert_eq!(a.ordinal, b.ordinal);
            assert_eq!(a.layer, b.layer);
            match (&a.data, &b.data) {
                (
                    ElementData::Rectangle { min: m0, max: x0, orientation: o0 },
                    VerifiedElementData::Rectangle { min: m1, max: x1, orientation: o1 },
                ) => assert_eq!((m0, x0, o0), (m1, x1, o1)),
                (
                    ElementData::Compact(CompactElement::Text { origin: p0, text: t0, .. }),
                    VerifiedElementData::Text { origin: p1, text: t1, .. },
                ) => assert_eq!((p0, t0), (p1, t1)),
                (ElementData::Polygon(pts0), VerifiedElementData::Polygon { points_le }) => {
                    assert_eq!(pts0.len() * 8, points_le.len());
                }
                (
                    ElementData::Compact(CompactElement::Path { points: pts0, width: w0, .. }),
                    VerifiedElementData::Path { points_le, width: w1, .. },
                ) => {
                    assert_eq!(pts0.len() * 8, points_le.len());
                    assert_eq!(w0, w1);
                }
                other => panic!("unexpected element pair: {other:?}"),
            }
        }

        let mut visited_l2 = Vec::new();
        verified
            .visit_simple_layer(
                l2,
                |el| {
                    visited_l2.push(el);
                    Ok::<_, RecordError>(())
                },
                |e| e,
            )
            .unwrap();
        assert_eq!(
            visited_l2,
            vec![
                SimpleElement::Rectangle { min: [0, 20], max: [12, 30] },
                SimpleElement::Text { origin: [5, 25] },
            ]
        );

        // Tamper detection matches open_page.
        let mut flipped = pages[0].clone();
        flipped[0] ^= 0xff;
        assert!(segment.validate_page(0, &flipped).is_err());
        let mut truncated = pages[0].clone();
        truncated.pop();
        assert!(segment.validate_page(0, &truncated).is_err());
    }

    #[test]
    fn duplicate_layer_dictionary_entries_coalesce_and_visit_all_slots() {
        let mut pages = Vec::new();
        let mut builder = SegmentBuilder::new(|_, bytes: &[u8]| {
            pages.push(bytes.to_vec());
            Ok(())
        });
        let l1 = Layer(1, 0);
        let l2 = Layer(2, 0);
        builder
            .push_compact(CompactElement::Boundary { layer: l1, points: &rect_pts(0, 0, 10, 10) })
            .unwrap();
        builder
            .push_compact(CompactElement::Boundary { layer: l2, points: &rect_pts(20, 0, 30, 10) })
            .unwrap();
        builder
            .push_compact(CompactElement::Text { layer: l2, origin: [25, 5], text: b"DUP" })
            .unwrap();
        let segment = builder.finish().unwrap();
        let entry = &segment.directory()[0];

        // Remap both raw layer indices (0 and 1) onto the same physical Layer(1, 0).
        let dup_tables =
            Tables { layers: vec![l1, l1], names: vec![], strings: vec![Arc::from(&b"DUP"[..])] };
        let verified = VerifiedPage::parse(&pages[0], 0, entry.element_count, &dup_tables).unwrap();
        let summary = verified.validate_and_summarize(segment.hash(), entry.hash).unwrap();
        assert_eq!(summary.layers().len(), 1);
        assert_eq!(
            summary.layer_stats(l1),
            Some(PageLayerStats { rect_count: 2, text_count: 1, complex: false })
        );
        assert!(summary.is_simple(l1));

        let mut visited = Vec::new();
        verified
            .visit_simple_layer(
                l1,
                |el| {
                    visited.push(el);
                    Ok::<_, RecordError>(())
                },
                |e| e,
            )
            .unwrap();
        assert_eq!(
            visited,
            vec![
                SimpleElement::Rectangle { min: [0, 0], max: [10, 10] },
                SimpleElement::Rectangle { min: [20, 0], max: [30, 10] },
                SimpleElement::Text { origin: [25, 5] },
            ]
        );

        // If either duplicate slot contains a complex element, the coalesced layer is non-simple.
        let mut cpages = Vec::new();
        let mut cbuilder = SegmentBuilder::new(|_, bytes: &[u8]| {
            cpages.push(bytes.to_vec());
            Ok(())
        });
        cbuilder
            .push_compact(CompactElement::Boundary { layer: l1, points: &rect_pts(0, 0, 10, 10) })
            .unwrap();
        let poly = [[0, 0], [10, 0], [10, 5], [5, 5], [5, 10], [0, 10], [0, 0]];
        cbuilder.push_compact(CompactElement::Boundary { layer: l2, points: &poly }).unwrap();
        let cseg = cbuilder.finish().unwrap();
        let centry = &cseg.directory()[0];
        let cdup = Tables { layers: vec![l1, l1], names: vec![], strings: vec![] };
        let cver = VerifiedPage::parse(&cpages[0], 0, centry.element_count, &cdup).unwrap();
        let csum = cver.validate_and_summarize(cseg.hash(), centry.hash).unwrap();
        assert_eq!(csum.layers().len(), 1);
        assert!(!csum.is_simple(l1));
        assert_eq!(
            csum.layer_stats(l1),
            Some(PageLayerStats { rect_count: 1, text_count: 0, complex: true })
        );
    }
}
