use super::*;

use std::collections::BTreeMap;

use crate::wire::{size, u32_size};
use crate::{CompactElement, Hash, Layer, LayerBounds, PathEnds, Result, Transform};

/// Inline stack buffer for per-row encoded metadata fields.
/// Largest encoded row metadata is `EXTERNAL` (10-byte varint + 32-byte hash = 42 bytes) or
/// `AREF` (10-byte varint + 4-byte colrow + 19-byte transform = 33 bytes); 48 bytes fits all.
struct InlineFields {
    buf: [u8; 48],
    len: usize,
}

impl InlineFields {
    const fn new() -> Self {
        Self { buf: [0; 48], len: 0 }
    }

    fn push(&mut self, byte: u8) {
        self.buf[self.len] = byte;
        self.len += 1;
    }

    fn extend_from_slice(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }

    fn put_var(&mut self, mut value: u64) {
        while value >= 128 {
            self.push(value.to_le_bytes()[0] | 0x80);
            value >>= 7;
        }
        self.push(value.to_le_bytes()[0]);
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    const fn len(&self) -> usize {
        self.len
    }
}

enum Points<'a> {
    Borrowed(&'a [Point]),
    Inline([Point; 3], usize),
}

impl Points<'_> {
    fn as_slice(&self) -> &[Point] {
        match self {
            Self::Borrowed(points) => points,
            Self::Inline(points, count) => &points[..*count],
        }
    }
}

pub(crate) struct Row<'a> {
    tag: u8,
    layer: u32,
    fields: InlineFields,
    points: Points<'a>,
    raw: &'a [u8],
}

impl<'a> Row<'a> {
    pub(crate) fn compact(
        element: CompactElement<'a>,
        layer: u32,
        dictionary: u32,
    ) -> Result<Self> {
        let mut fields = InlineFields::new();
        let (tag, points) = match element {
            CompactElement::Boundary { points, .. } => {
                if let Some((min, max, orientation)) = rectangle(points) {
                    (RECT | orientation << 3, Points::Inline([min, max, [0, 0]], 2))
                } else {
                    let open = &points[..points.len() - 1];
                    fields.put_var(size(open.len())?);
                    (POLYGON, Points::Borrowed(open))
                }
            }
            CompactElement::Path { points, width, ends, .. } => {
                fields.put_var(size(points.len())?);
                fields.extend_from_slice(&width.to_le_bytes());
                fields.push(ends.code());
                if let PathEnds::Extended { start, end } = ends {
                    fields.extend_from_slice(&start.to_le_bytes());
                    fields.extend_from_slice(&end.to_le_bytes());
                }
                (PATH, Points::Borrowed(points))
            }
            CompactElement::SRef { origin, transform, .. } => {
                fields.put_var(u64::from(dictionary));
                put_transform(transform, &mut fields);
                (SREF, Points::Inline([origin, [0, 0], [0, 0]], 1))
            }
            CompactElement::ARef { points, columns, rows, transform, .. } => {
                fields.put_var(u64::from(dictionary));
                fields.extend_from_slice(&columns.to_le_bytes());
                fields.extend_from_slice(&rows.to_le_bytes());
                put_transform(transform, &mut fields);
                (AREF, Points::Inline(points, 3))
            }
            CompactElement::Text { origin, .. } => {
                fields.put_var(u64::from(dictionary));
                (TEXT, Points::Inline([origin, [0, 0], [0, 0]], 1))
            }
        };
        Ok(Self { tag, layer, fields, points, raw: &[] })
    }

    pub(crate) fn raw(layer: Option<u32>, raw: &'a [u8]) -> Result<Self> {
        let mut fields = InlineFields::new();
        fields.put_var(size(raw.len())?);
        let tag = RAW | if layer.is_some() { RAW_HAS_LAYER } else { 0 };
        Ok(Self { tag, layer: layer.unwrap_or(0), fields, points: Points::Borrowed(&[]), raw })
    }

    pub(crate) fn externalize(&mut self, hash: Hash) {
        self.tag = EXTERNAL | (self.tag & RAW_HAS_LAYER);
        self.fields.extend_from_slice(&hash.0);
        self.raw = &[];
    }

    pub(crate) fn external(layer: Option<u32>, length: u64, hash: Hash) -> Self {
        let mut fields = InlineFields::new();
        fields.put_var(length);
        fields.extend_from_slice(&hash.0);
        let tag = EXTERNAL | if layer.is_some() { RAW_HAS_LAYER } else { 0 };
        Self { tag, layer: layer.unwrap_or(0), fields, points: Points::Borrowed(&[]), raw: &[] }
    }

    pub(crate) fn exceeds_page(&self) -> bool {
        HEADER_SIZE + 1 + layer_width(self.needs_wide_layer()) + self.payload_size() > PAGE_SIZE
    }

    fn needs_wide_layer(&self) -> bool {
        self.layer > u32::from(u16::MAX)
    }

    fn payload_size(&self) -> usize {
        self.fields.len() + 8 * self.points.as_slice().len() + self.raw.len()
    }
}

fn rectangle(points: &[Point]) -> Option<(Point, Point, u8)> {
    if points.len() != 5 {
        return None;
    }
    let mut min = points[0];
    let mut max = min;
    for &[x, y] in &points[1..4] {
        min = [min[0].min(x), min[1].min(y)];
        max = [max[0].max(x), max[1].max(y)];
    }
    if min[0] == max[0] || min[1] == max[1] {
        return None;
    }
    let orientation = (0..8).find(|&value| rectangle_points(min, max, value) == points)?;
    Some((min, max, orientation))
}

fn put_transform(transform: Transform, out: &mut InlineFields) {
    let Transform { flags, mag, angle } = transform.canonical();
    out.extend_from_slice(&flags.to_le_bytes());
    out.push(u8::from(mag.is_some()) | (u8::from(angle.is_some()) << 1));
    for bytes in mag.into_iter().chain(angle) {
        out.extend_from_slice(&bytes);
    }
}

const fn layer_width(wide: bool) -> usize {
    if wide { 4 } else { 2 }
}

#[derive(Default)]
pub(crate) struct PageBuffer {
    tags: Vec<u8>,
    layers: Vec<u32>,
    fields: Vec<u8>,
    points: Vec<Point>,
    raw: Vec<u8>,
    wide_layer: bool,
    pub(crate) bounds: BTreeMap<Layer, LayerBounds>,
    pub(crate) uncullable: bool,
}

impl PageBuffer {
    pub(crate) fn count(&self) -> usize {
        self.tags.len()
    }

    pub(crate) fn clear(&mut self) {
        self.tags.clear();
        self.layers.clear();
        self.fields.clear();
        self.points.clear();
        self.raw.clear();
        self.wide_layer = false;
        self.bounds.clear();
        self.uncullable = false;
    }

    pub(crate) fn reset_and_take_bounds(&mut self) -> (Vec<LayerBounds>, bool) {
        self.tags.clear();
        self.layers.clear();
        self.fields.clear();
        self.points.clear();
        self.raw.clear();
        self.wide_layer = false;
        let uncullable = std::mem::take(&mut self.uncullable);
        let bounds = std::mem::take(&mut self.bounds).into_values().collect();
        (bounds, uncullable)
    }

    pub(crate) fn fits(&self, row: &Row<'_>) -> bool {
        let width = layer_width(self.wide_layer || row.needs_wide_layer());
        HEADER_SIZE
            + (self.count() + 1) * (1 + width)
            + self.fields.len()
            + self.points.len() * 8
            + self.raw.len()
            + row.payload_size()
            <= PAGE_SIZE
    }

    pub(crate) fn push(&mut self, row: Row<'_>, bounds: Option<LayerBounds>, uncullable: bool) {
        self.wide_layer |= row.needs_wide_layer();
        self.tags.push(row.tag);
        self.layers.push(row.layer);
        self.fields.extend_from_slice(row.fields.as_slice());
        self.points.extend_from_slice(row.points.as_slice());
        self.raw.extend_from_slice(row.raw);
        if let Some(entry) = bounds {
            self.bounds
                .entry(entry.layer)
                .and_modify(|current| {
                    current.bounds = current.bounds.union(entry.bounds);
                    current.has_absolute_width |= entry.has_absolute_width;
                })
                .or_insert(entry);
        }
        self.uncullable |= uncullable;
    }

    pub(crate) fn encode_into(&self, bytes: &mut Vec<u8>) -> Result<()> {
        let total = HEADER_SIZE
            + self.count() * (1 + layer_width(self.wide_layer))
            + self.fields.len()
            + self.points.len() * 8
            + self.raw.len();
        bytes.clear();
        bytes.reserve(total);
        for length in [self.count(), self.fields.len(), self.points.len(), self.raw.len()] {
            bytes.extend(u32_size(length)?.to_le_bytes());
        }
        bytes.push(if self.wide_layer { WIDE_LAYER } else { 0 });
        bytes.extend_from_slice(&self.tags);
        for &layer in &self.layers {
            if self.wide_layer {
                bytes.extend(layer.to_le_bytes());
            } else {
                bytes.extend(
                    u16::try_from(layer).map_err(|_| crate::RecordError::Limit)?.to_le_bytes(),
                );
            }
        }
        bytes.extend_from_slice(&self.fields);
        for &[x, y] in &self.points {
            bytes.extend(x.to_le_bytes());
            bytes.extend(y.to_le_bytes());
        }
        bytes.extend_from_slice(&self.raw);
        Ok(())
    }
}
