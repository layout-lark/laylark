use super::*;

use std::collections::BTreeMap;

use crate::wire::{put_var, size, u32_size};
use crate::{CompactElement, Hash, Layer, LayerBounds, PathEnds, Result, Transform};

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
    fields: Vec<u8>,
    points: Points<'a>,
    raw: &'a [u8],
}

impl<'a> Row<'a> {
    pub(crate) fn compact(
        element: CompactElement<'a>,
        layer: u32,
        dictionary: u32,
    ) -> Result<Self> {
        let mut fields = Vec::new();
        let (tag, points) = match element {
            CompactElement::Boundary { points, .. } => {
                if let Some((min, max, orientation)) = rectangle(points) {
                    (RECT | orientation << 3, Points::Inline([min, max, [0, 0]], 2))
                } else {
                    let open = &points[..points.len() - 1];
                    put_var(size(open.len())?, &mut fields);
                    (POLYGON, Points::Borrowed(open))
                }
            }
            CompactElement::Path { points, width, ends, .. } => {
                put_var(size(points.len())?, &mut fields);
                fields.extend(width.to_le_bytes());
                fields.push(ends.code());
                if let PathEnds::Extended { start, end } = ends {
                    fields.extend(start.to_le_bytes());
                    fields.extend(end.to_le_bytes());
                }
                (PATH, Points::Borrowed(points))
            }
            CompactElement::SRef { origin, transform, .. } => {
                put_var(u64::from(dictionary), &mut fields);
                put_transform(transform, &mut fields);
                (SREF, Points::Inline([origin, [0, 0], [0, 0]], 1))
            }
            CompactElement::ARef { points, columns, rows, transform, .. } => {
                put_var(u64::from(dictionary), &mut fields);
                fields.extend(columns.to_le_bytes());
                fields.extend(rows.to_le_bytes());
                put_transform(transform, &mut fields);
                (AREF, Points::Inline(points, 3))
            }
            CompactElement::Text { origin, .. } => {
                put_var(u64::from(dictionary), &mut fields);
                (TEXT, Points::Inline([origin, [0, 0], [0, 0]], 1))
            }
        };
        Ok(Self { tag, layer, fields, points, raw: &[] })
    }

    pub(crate) fn raw(layer: Option<u32>, raw: &'a [u8]) -> Result<Self> {
        let mut fields = Vec::new();
        put_var(size(raw.len())?, &mut fields);
        let tag = RAW | if layer.is_some() { RAW_HAS_LAYER } else { 0 };
        Ok(Self { tag, layer: layer.unwrap_or(0), fields, points: Points::Borrowed(&[]), raw })
    }

    pub(crate) fn externalize(&mut self, hash: Hash) {
        self.tag = EXTERNAL | (self.tag & RAW_HAS_LAYER);
        self.fields.extend(hash.0);
        self.raw = &[];
    }

    pub(crate) fn external(layer: Option<u32>, length: u64, hash: Hash) -> Self {
        let mut fields = Vec::new();
        put_var(length, &mut fields);
        fields.extend(hash.0);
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

fn put_transform(transform: Transform, out: &mut Vec<u8>) {
    let Transform { flags, mag, angle } = transform.canonical();
    out.extend(flags.to_le_bytes());
    out.push(u8::from(mag.is_some()) | (u8::from(angle.is_some()) << 1));
    for bytes in mag.into_iter().chain(angle) {
        out.extend(bytes);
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
        self.fields.extend(row.fields);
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

    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(
            HEADER_SIZE
                + self.count() * (1 + layer_width(self.wide_layer))
                + self.fields.len()
                + self.points.len() * 8
                + self.raw.len(),
        );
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
        Ok(bytes)
    }
}
