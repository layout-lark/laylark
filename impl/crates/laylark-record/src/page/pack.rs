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
    pub(crate) fn rect(layer: u32, min: Point, max: Point, orientation: u8) -> Self {
        Self {
            tag: RECT | (orientation << 3),
            layer,
            fields: InlineFields::new(),
            points: Points::Inline([min, max, [0, 0]], 2),
            raw: &[],
        }
    }

    pub(crate) fn compact(
        element: CompactElement<'a>,
        layer: u32,
        dictionary: u32,
    ) -> Result<Self> {
        let mut fields = InlineFields::new();
        let (tag, points) = match element {
            CompactElement::Boundary { points, .. } => {
                if let Some((min, max, orientation)) = detect_rectangle(points) {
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

pub(crate) fn detect_rectangle(points: &[Point]) -> Option<(Point, Point, u8)> {
    let &[p0, p1, p2, p3, p4] = points else {
        return None;
    };
    if p0 != p4 {
        return None;
    }
    let min_x = p0[0].min(p1[0]).min(p2[0]).min(p3[0]);
    let max_x = p0[0].max(p1[0]).max(p2[0]).max(p3[0]);
    let min_y = p0[1].min(p1[1]).min(p2[1]).min(p3[1]);
    let max_y = p0[1].max(p1[1]).max(p2[1]).max(p3[1]);
    if min_x == max_x || min_y == max_y {
        return None;
    }
    let corner = |p: Point| -> Option<u8> {
        if p[0] == min_x && p[1] == min_y {
            Some(0)
        } else if p[0] == max_x && p[1] == min_y {
            Some(1)
        } else if p[0] == max_x && p[1] == max_y {
            Some(2)
        } else if p[0] == min_x && p[1] == max_y {
            Some(3)
        } else {
            None
        }
    };
    let c0 = corner(p0)?;
    let c1 = corner(p1)?;
    let c2 = corner(p2)?;
    let c3 = corner(p3)?;
    let min = [min_x, min_y];
    let max = [max_x, max_y];
    if c1 == ((c0 + 1) & 3) && c2 == ((c0 + 2) & 3) && c3 == ((c0 + 3) & 3) {
        Some((min, max, c0))
    } else if c1 == ((c0 + 3) & 3) && c2 == ((c0 + 2) & 3) && c3 == ((c0 + 1) & 3) {
        Some((min, max, c0 | 4))
    } else {
        None
    }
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
