use super::*;
use laylark_record::display::{DisplayBlock, Payload, Primitive};
use std::ops::Range;

struct Row {
    source: Source,
    kind: Primitive,
    points: [Point; 3],
    text: Range<usize>,
    text_attrs: Option<raw::TextAttrs>,
    sequence: u64,
}

/// Complete local fill boundaries retained under the decoder's scratch lease.
/// Intact rectangles remain implicit in the vector stream.
pub struct Contours<'a>(Rows<'a, Edge>);

impl Contours<'_> {
    /// Original sides by element ordinal, including bridges and suppressed seams.
    pub fn layered_sides(&self) -> impl Iterator<Item = (Layer, u64, Point, Point)> + '_ {
        self.0.data.iter().map(|e| (e.source.layer, e.source.ordinal, e.a, e.b))
    }

    pub fn sides(&self) -> impl ExactSizeIterator<Item = (u64, Point, Point)> + '_ {
        self.0.data.iter().map(|e| (e.source.ordinal, e.a, e.b))
    }
}

#[derive(Clone, Copy)]
struct Edge {
    source: Source,
    a: Point,
    b: Point,
    rect: Option<usize>,
    removed: bool,
}

impl Edge {
    fn key(&self) -> ((Layer, bool, u64), Point, Point) {
        let group = match self.source.placement {
            Some(seq) => (self.source.layer, true, seq),
            None => (self.source.layer, false, self.source.ordinal),
        };
        (group, self.a.min(self.b), self.a.max(self.b))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MeshMode {
    VectorTriangles,
    BitmapCoverage,
}

pub(super) struct Mesh<'a> {
    pub budget: &'a Budget<'a>,
    pub limits: Limits,
    pub mode: MeshMode,
    pub stats: DecodeStats,
    rows: Rows<'a, Row>,
    edges: Rows<'a, Edge>,
    text: Rows<'a, u8>,
}

impl<'a> Mesh<'a> {
    #[cfg(test)]
    pub(super) fn new(budget: &'a Budget<'a>, limits: Limits) -> Self {
        Self::new_with_mode(budget, limits, MeshMode::VectorTriangles)
    }

    pub(super) fn new_with_mode(budget: &'a Budget<'a>, limits: Limits, mode: MeshMode) -> Self {
        Self {
            budget,
            limits,
            mode,
            stats: DecodeStats::default(),
            rows: Rows::new(budget, 96),
            edges: Rows::new(budget, 96),
            text: Rows::new(budget, 1),
        }
    }

    pub(super) fn consume(&mut self, work: u64) -> Result<()> {
        self.limits.work = self.limits.work.checked_sub(work).ok_or(Error::Reduce)?;
        Ok(())
    }

    fn row(
        &mut self,
        source: Source,
        kind: Primitive,
        points: [Point; 3],
        text: Range<usize>,
    ) -> Result<()> {
        let sequence = size(self.rows.data.len())?;
        self.rows.push(Row { source, kind, points, text, text_attrs: None, sequence })
    }

    pub(super) fn text(&mut self, source: Source, origin: Point, text: &[u8]) -> Result<()> {
        self.text_with_attrs(source, origin, text, None)
    }

    pub(super) fn text_with_attrs(
        &mut self,
        source: Source,
        origin: Point,
        text: &[u8],
        attrs: Option<raw::TextAttrs>,
    ) -> Result<()> {
        let start = self.text.data.len();
        let mut n = size(text.len())?;
        // Charge every dictionary reference before even writing its length.
        let prefix = u64::from((n.max(1).ilog2() + 1).div_ceil(7));
        self.consume(n.checked_add(prefix).ok_or(Error::Reduce)?)?;
        while n >= 128 {
            self.text.push(n.to_le_bytes()[0] | 128)?;
            n >>= 7;
        }
        self.text.push(n.to_le_bytes()[0])?;
        self.text.room(text.len())?;
        self.text.data.extend_from_slice(text);
        let sequence = size(self.rows.data.len())?;
        self.rows.push(Row {
            source,
            kind: Primitive::Text,
            points: [origin; 3],
            text: start..self.text.data.len(),
            text_attrs: attrs.filter(|a| !a.is_empty()),
            sequence,
        })
    }

    pub(super) fn rectangle(&mut self, source: Source, min: Point, max: Point) -> Result<()> {
        let index = self.rows.data.len();
        self.row(source, Primitive::Rect, [min, max, max], 0..0)?;
        // One stroked element can split into several parts even without provenance.
        let corners = [min, [max[0], min[1]], max, [min[0], max[1]]];
        for i in 0..4 {
            self.edges.push(Edge {
                source,
                a: corners[i],
                b: corners[(i + 1) % 4],
                rect: Some(index),
                removed: false,
            })?;
        }
        Ok(())
    }

    pub(super) fn polygon(&mut self, source: Source, points: &[Point]) -> Result<()> {
        triangles::polygon(self, source, points)
    }

    pub(super) fn edge(&mut self, source: Source, a: Point, b: Point) -> Result<()> {
        self.edges.push(Edge { source, a, b, rect: None, removed: false })
    }

    pub(super) fn triangle(&mut self, source: Source, points: [Point; 3]) -> Result<()> {
        self.row(source, Primitive::Triangle, points, 0..0)
    }

    fn outlines(&mut self) -> Result<()> {
        self.edges.data.sort_unstable_by_key(|e| (e.key(), e.a > e.b, e.source.ordinal));
        for group in self.edges.data.chunk_by_mut(|a, b| a.key() == b.key()) {
            let split = group.partition_point(|e| e.a < e.b);
            let (forward, reverse) = group.split_at_mut(split);
            for (a, b) in forward.iter_mut().zip(reverse) {
                a.removed = true;
                b.removed = true;
                self.stats.removed_edges += 2;
            }
        }
        // A rect with a suppressed side cannot use the frontend's implicit full border.
        for i in 0..self.edges.data.len() {
            let edge = &self.edges.data[i];
            if edge.removed
                && let Some(index) = edge.rect
            {
                let row = &mut self.rows.data[index];
                if row.kind == Primitive::Rect {
                    let [min, max, _] = row.points;
                    let source = row.source;
                    row.kind = Primitive::Triangle;
                    row.points = [min, [max[0], min[1]], max];
                    self.triangle(source, [min, max, [min[0], max[1]]])?;
                }
            }
        }
        // Keep the complete contours for bitmap consumers. Only visible
        // sides become Edge rows. Reuse the existing charged allocation.
        let mut kept = 0;
        for i in 0..self.edges.data.len() {
            let e = self.edges.data[i];
            if e.rect.is_some_and(|r| self.rows.data[r].kind == Primitive::Rect) {
                continue;
            }
            self.edges.data[kept] = e;
            kept += 1;
            if !e.removed {
                self.row(e.source, Primitive::Edge, [e.a, e.b, e.b], 0..0)?;
            }
        }
        self.edges.data.truncate(kept);
        Ok(())
    }

    // Evaluate the original element, not individual triangles or PATH segments.
    pub(super) fn filter(
        &mut self,
        mut keep: impl FnMut(Point, Point) -> Result<bool>,
    ) -> Result<()> {
        self.filter_shapes(|_, lo, hi| keep(lo, hi))
    }

    pub(super) fn filter_shapes(
        &mut self,
        mut keep: impl FnMut(bool, Point, Point) -> Result<bool>,
    ) -> Result<()> {
        self.filter_elements(|is_text, _, lo, hi| keep(is_text, lo, hi))
    }

    pub(super) fn filter_elements(
        &mut self,
        mut keep: impl FnMut(bool, bool, Point, Point) -> Result<bool>,
    ) -> Result<()> {
        let mut skipped = std::collections::BTreeSet::new();
        for rows in self.rows.data.chunk_by(|a, b| a.source.ordinal == b.source.ordinal) {
            let is_text = rows.len() == 1 && rows[0].kind == Primitive::Text;
            let is_pin = rows[0].source.is_pin;
            let mut lo = rows[0].points[0];
            let mut hi = lo;
            for p in rows.iter().flat_map(|r| r.points) {
                for i in 0..2 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
            if !keep(is_text, is_pin, lo, hi)? {
                skipped.insert(rows[0].source.ordinal);
            }
        }
        if !skipped.is_empty() {
            let mut indices = vec![0; self.rows.data.len()];
            let mut n = 0;
            for (i, row) in self.rows.data.iter().enumerate() {
                indices[i] = n;
                if !skipped.contains(&row.source.ordinal) {
                    n += 1;
                }
            }
            self.rows.data.retain(|r| !skipped.contains(&r.source.ordinal));
            self.edges.data.retain_mut(|e| {
                if skipped.contains(&e.source.ordinal) {
                    return false;
                }
                if let Some(i) = e.rect {
                    e.rect = Some(indices[i]);
                }
                true
            });
        }
        Ok(())
    }

    pub(super) fn visit(
        &mut self,
        mut visit: impl FnMut(Layer, Primitive, [Point; 3], bool) -> Result<()>,
    ) -> Result<()> {
        self.visit_ordinals(|layer, _, kind, points, whole| visit(layer, kind, points, whole))
    }

    pub(super) fn visit_ordinals(
        &mut self,
        mut visit: impl FnMut(Layer, u64, Primitive, [Point; 3], bool) -> Result<()>,
    ) -> Result<()> {
        self.outlines()?;
        self.rows.data.sort_unstable_by_key(|r| r.source.ordinal);
        for group in self.rows.data.chunk_by(|a, b| a.source.ordinal == b.source.ordinal) {
            for row in group {
                if row.kind != Primitive::Triangle {
                    visit(
                        row.source.layer,
                        row.source.ordinal,
                        row.kind,
                        row.points,
                        group.len() == 1,
                    )?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn contours(self) -> Contours<'a> {
        Contours(self.edges)
    }

    pub(super) fn emit(&mut self, tx: &mut Transaction<'_>, node: u32) -> Result<()> {
        self.outlines()?;
        let scope = tx.scope();
        self.rows
            .data
            .sort_unstable_by_key(|r| (r.source.page, r.kind as u8, r.source.ordinal, r.sequence));
        let limit = u64::from(self.limits.frame_bytes);
        for group in
            self.rows.data.chunk_by(|a, b| a.source.page == b.source.page && a.kind == b.kind)
        {
            let page = group[0].source.page;
            let kind = group[0].kind;
            if let Target::Page { page: wanted, kinds, .. } = scope.target
                && (page != wanted || kinds & (1 << kind as u8) == 0)
            {
                continue;
            }
            let points = match kind {
                Primitive::Text => 1,
                Primitive::Rect | Primitive::Edge => 2,
                Primitive::Triangle => 3,
            };
            let mut remaining = group;
            while !remaining.is_empty() {
                let mut bytes = 0u64;
                let mut count = 0usize;
                let mut has_text_attrs = false;
                for row in remaining {
                    let next_attrs =
                        has_text_attrs || (kind == Primitive::Text && row.text_attrs.is_some());
                    let length = 8 + 8 * size(points)? + size(row.text.len())?;
                    let attr_bytes = if next_attrs { 4 + 20 * size(count + 1)? } else { 0 };
                    if bytes + length + attr_bytes + 56 > limit {
                        break;
                    }
                    bytes += length;
                    count += 1;
                    has_text_attrs = next_attrs;
                }
                if count == 0 {
                    return Err(Error::Backpressure);
                }
                let total_bytes = bytes + if has_text_attrs { 4 + 20 * size(count)? } else { 0 };
                let (batch, tail) = remaining.split_at(count);
                // Build the columns, then stage the LLDB header and payload.
                // The frame limit above bounds total_bytes by u32::MAX.
                self.limits.work =
                    self.limits.work.checked_sub(2 * total_bytes + 56).ok_or(Error::Reduce)?;
                let _scratch = self.budget.reserve(Class::Scratch, total_bytes)?;
                let mut data =
                    crate::buffer(usize::try_from(total_bytes).map_err(|_| Error::Capacity)?)?;
                for row in batch {
                    data.extend(row.source.ordinal.to_le_bytes());
                }
                for row in batch {
                    for coord in row.points[..points].iter().flatten() {
                        data.extend(coord.to_le_bytes());
                    }
                }
                for row in batch {
                    data.extend_from_slice(&self.text.data[row.text.clone()]);
                }
                if has_text_attrs {
                    data.extend_from_slice(b"TXA1");
                    for row in batch {
                        if let Some(attrs) = row.text_attrs {
                            attrs.encode_wire(&mut data);
                        } else {
                            data.extend_from_slice(&[0u8; 20]);
                        }
                    }
                }
                let stamp = tx.key().stamp;
                tx.stage(
                    tx.count(),
                    DisplayBlock {
                        revision: stamp.revision,
                        view: stamp.view,
                        layer: scope.layer,
                        group: scope.group,
                        payload: Payload::Vectors {
                            node,
                            page,
                            kind,
                            count: u32::try_from(count).map_err(|_| Error::Capacity)?,
                            data: &data,
                        },
                    },
                )?;
                remaining = tail;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Usage;

    #[test]
    fn coincident_edges_on_different_layers_survive() -> Result<()> {
        let budget = Budget::new(Usage { limit: 16384, ..Default::default() }, None)?;
        let mut mesh = Mesh::new(
            &budget,
            Limits { unit_scale: true, frame_bytes: 128, path_scratch: 0, work: 100 },
        );
        let a =
            Source { layer: Layer(1, 0), page: 0, ordinal: 1, placement: Some(7), is_pin: false };
        mesh.rectangle(a, [0, 0], [3, 3])?;
        mesh.rectangle(Source { layer: Layer(2, 0), ordinal: 2, ..a }, [3, 0], [6, 3])?;
        mesh.outlines()?;
        assert_eq!(mesh.stats.removed_edges, 0);
        Ok(())
    }

    #[test]
    fn split_path_parts_share_an_ordinal_without_provenance() -> Result<()> {
        let budget = Budget::new(Usage { limit: 16_384, ..Default::default() }, None)?;
        let mut mesh = Mesh::new(
            &budget,
            Limits { unit_scale: true, frame_bytes: 88, path_scratch: 0, work: 100 },
        );
        let source =
            Source { layer: Layer(1, 0), page: 0, ordinal: 7, placement: None, is_pin: false };
        // Two adjacent boundaries from a single outline, represented without a huge path.
        mesh.rectangle(source, [0, 0], [5, 5])?;
        mesh.polygon(source, &[[5, 0], [10, 2], [5, 5]])?;
        mesh.outlines()?;
        assert_eq!(mesh.stats.removed_edges, 2);
        let mut counts = [0; 4];
        for row in &mesh.rows.data {
            counts[row.kind as usize] += 1;
            if row.kind == Primitive::Edge {
                assert_ne!((row.points[0][0], row.points[1][0]), (5, 5));
            }
        }
        assert_eq!(counts, [0, 3, 5, 0]);
        Ok(())
    }
}
