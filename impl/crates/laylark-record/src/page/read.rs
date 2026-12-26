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
