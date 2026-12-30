use super::*;
use laylark_record::Segment;
use laylark_view::{
    traverse::Visit,
    vector::{self, PageInput},
};

/// One occurrence of a W16 page. The host resolves visibility and placement
/// while traversing. Translations are in root dbu, before device projection.
#[derive(Clone, Copy)]
pub struct Page {
    pub node: u32,
    pub segment: Hash,
    pub page_hash: Hash,
    pub page: u32,
    pub transform: Orientation,
    pub offset: Point,
}

impl Page {
    /// Cull only known local bounds after projecting into the same global
    /// grid as the paint pass. Include border bands, diagonals and endpoint
    /// markers even when their centerline falls outside the half-open box.
    pub fn intersects(
        self,
        entry: &laylark_record::PageEntry,
        view: Viewport,
        layer: Layer,
        area: Bounds,
    ) -> Result<bool> {
        if entry.uncullable {
            return Ok(true);
        }
        let pad = i64::from(view.grid.style_pixel()?.max(view.grid.cross_width)) + 1;
        for row in entry.layer_bounds.iter().filter(|row| row.layer == layer) {
            let a = project(view, self.transform.apply(self.offset, row.bounds.min)?)?;
            let b = project(view, self.transform.apply(self.offset, row.bounds.max)?)?;
            if (0..2).all(|i| {
                a[i].max(b[i]).saturating_add(pad) >= area.min[i]
                    && a[i].min(b[i]).saturating_sub(pad) < area.max[i]
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn from_visit(event: &Visit<'_>, segment: Hash, offset: Point) -> Result<Self> {
        match *event {
            Visit::Page { node, page, hash } | Visit::MissingPage { node, page, hash } => {
                Ok(Self {
                    node,
                    page,
                    segment,
                    page_hash: hash,
                    transform: Orientation::default(),
                    offset,
                })
            }
            Visit::MissingSegment { node, hash } => Err(Error::Need(Need::Segment(node, hash))),
            Visit::MissingCompanion { node, page } => Err(Error::Need(Need::Companion(node, page))),
            _ => Err(BAD),
        }
    }

    pub(super) fn resolve(
        self,
        store: &dyn Store,
    ) -> Result<(&Segment, &laylark_record::PageEntry)> {
        let seg = store
            .segment(self.node, self.segment)
            .ok_or(Error::Need(Need::Segment(self.node, Some(self.segment))))?;
        if seg.hash() != self.segment {
            return Err(Error::Stale);
        }
        let entry = seg.directory().get(index(u64::from(self.page))?).ok_or(BAD)?;
        if entry.hash != self.page_hash {
            return Err(Error::Stale);
        }
        Ok((seg, entry))
    }
}

#[derive(Clone, Copy)]
pub enum Part<'s> {
    Page(Page),
    /// Complete W16 page batch, including all split geometry rows.
    Vectors(Page, &'s Batch<'s>),
    /// Already transformed coverage input bound to this view, including exact rings.
    Device(Stamp, Shape<'s>),
    Stamp {
        source: &'s Tile<'s>,
        footprint: Bounds,
        offset: Point,
    },
}
impl Part<'_> {
    pub(super) fn page(self) -> Option<Page> {
        match self {
            Self::Page(p) | Self::Vectors(p, _) => Some(p),
            _ => None,
        }
    }
}

pub(super) fn decode<'a>(
    tx: &mut Transaction<'a>,
    p: Page,
    store: &dyn Store,
    limits: vector::Limits,
    left: &mut u64,
) -> Result<vector::Contours<'a>> {
    decode_page(tx.budget(), p, store, limits, left, |input| {
        vector::decode_with_contours(tx, input, limits).map(|(_, contours)| contours)
    })
}

fn decode_page<'a, T>(
    budget: &'a Budget<'a>,
    p: Page,
    store: &dyn Store,
    limits: vector::Limits,
    left: &mut u64,
    decode: impl FnOnce(vector::Input<'_>) -> Result<T>,
) -> Result<T> {
    charge(left, 1)?;
    let (segment, e) = p.resolve(store)?;
    let bytes = store.bytes(e.hash).ok_or(Error::Need(Need::Page(p.node, p.page, e.hash)))?;
    charge(left, u64::from(e.byte_length))?;
    charge(left, limits.work)?;
    // External raw rows can dwarf the sealed page. Debit their full length
    // before W16 hashes or decodes them, including repeated references.
    let remaining = std::cell::Cell::new(Some(*left));
    let map_ord = |own: u64| store.gds_ordinal(p.node, p.segment, own);
    let input = vector::Input {
        node: p.node,
        segment,
        pages: &[PageInput { index: p.page, bytes }],
        provenance: store.origins(p.node).map(|o| o.0),
        map_ordinal: Some(&map_ord),
        external: &|h| {
            let bytes = store.bytes(h)?;
            let len = size(bytes.read(budget).ok()?.len()).ok()?;
            remaining.set(remaining.get()?.checked_sub(len));
            remaining.get().map(|_| bytes)
        },
    };
    let result = decode(input);
    *left = remaining.get().unwrap_or(0);
    remaining.get().ok_or(Error::Reduce)?;
    result
}

// Stream dense rectangle and anchor pages without building a vector mesh.
// Validate the entire page first. More complex pages go through the W16
// decoder for seam removal, text, PATH outlines and ordinal grouping.
/// Classify an entire source element before rasterizing any of its pieces.
/// A partially drawn mesh must never be split at triangle boundaries.
pub struct SizeFilter {
    pub skip: u32,
    pub split: Option<(u32, bool)>,
    pub deferred: bool,
}
impl SizeFilter {
    pub fn new(skip: u32) -> Self {
        Self { skip, split: None, deferred: false }
    }
    pub fn accepts(&mut self, span: u64) -> bool {
        if self.skip > 0 && span <= u64::from(self.skip) {
            return false;
        }
        if let Some((limit, detail)) = self.split {
            let small = span <= u64::from(limit);
            self.deferred |= small && !detail;
            return small == detail;
        }
        true
    }
}
fn simple(
    r: &mut Raster<'_>,
    view: Viewport,
    p: Page,
    store: &dyn Store,
    filter: &mut SizeFilter,
) -> Result<bool> {
    charge(&mut r.tile.work, 1)?;
    let (segment, e) = p.resolve(store)?;
    let s = r.spec();
    charge(&mut r.tile.work, size(e.layer_bounds.len())?)?;
    let area = Bounds {
        min: s.origin.map(i64::from),
        max: [
            i64::try_from(s.hi(0)).map_err(|_| Error::Reduce)?,
            i64::try_from(s.hi(1)).map_err(|_| Error::Reduce)?,
        ],
    };
    if !p.intersects(e, view, s.layer, area)? {
        return Ok(true);
    }
    if store.origins(p.node).is_some() {
        return Ok(false);
    }
    let budget = r.tile.budget;
    let bytes =
        store.bytes(e.hash).ok_or(Error::Need(Need::Page(p.node, p.page, e.hash)))?.read(budget)?;
    let len = u64::from(e.byte_length);
    charge(&mut r.tile.work, len)?;
    let _lease = budget.reserve(Class::Decoded, len)?;
    let page_idx = index(u64::from(p.page))?;
    // Decide simplicity strictly before painting any shape so `r.tile.work` is never
    // double-charged by a halfway fallback into the full W16 decoder.
    let owned_summary;
    let summary = match store
        .verified_page_summary(segment.hash(), e.hash)
        .filter(|summary| summary.matches(segment.hash(), e.hash))
    {
        Some(summary) => summary,
        None => {
            owned_summary = segment.validate_page(page_idx, bytes)?;
            &owned_summary
        }
    };
    charge(&mut r.tile.work, e.element_count)?;
    if !summary.is_simple(s.layer) {
        return Ok(false);
    }
    let page = segment.open_page_verified(page_idx, bytes)?;
    charge(&mut r.tile.work, e.element_count)?;
    let point = |xy| vectors::position(view, p, xy);
    let ef = r.element_filter();
    page.visit_simple_layer(
        s.layer,
        |elem| match elem {
            laylark_record::SimpleElement::Rectangle { min, max } => {
                if !ef.allows(false, false) {
                    return Ok(());
                }
                let a = point(min)?;
                let b = point(max)?;
                if !filter.accepts(a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1]))) {
                    return Ok(());
                }
                r.paint(vectors::rectangle(a, b, true))
            }
            laylark_record::SimpleElement::Text { origin } => {
                if !ef.allows(true, false) {
                    return Ok(());
                }
                if !filter.accepts(0) {
                    return Ok(());
                }
                r.paint(Shape::Text(point(origin)?))
            }
        },
        Error::from,
    )?;
    Ok(true)
}

pub(super) fn paint(
    r: &mut Raster<'_>,
    view: Viewport,
    part: Part<'_>,
    store: &dyn Store,
    limits: vector::Limits,
) -> Result<()> {
    let s = r.spec();
    let stamp = Stamp { revision: s.revision, view: s.view };
    match part {
        Part::Device(key, shape) if key == stamp => r.paint(shape),
        Part::Device(..) => Err(Error::Stale),
        Part::Stamp { source, footprint, offset } => {
            if !std::ptr::eq(source.budget, r.tile.budget) {
                return Err(BAD);
            }
            r.stamp(source, footprint, offset)
        }
        Part::Vectors(p, batch) => {
            if batch.begin.key.stamp != stamp || batch.grid != view.grid {
                return Err(Error::Stale);
            }
            vectors::paint(r, view, p, store, batch, None)
        }
        Part::Page(p) => {
            if simple(r, view, p, store, &mut SizeFilter::new(0))? {
                return Ok(());
            }
            // A private, single-page W16 scratch batch shares B but never
            // consumes transport credit or escapes under its internal stamp.
            let offer = Offer {
                lldb_version: 1,
                filter_groups: true,
                vectors: VECTOR_KINDS,
                planes: 0,
                electrical: Default::default(),
            };
            let mut scratch = Session::open(
                r.tile.budget,
                Viewport { credit: u64::MAX, ..view },
                offer,
                offer,
                VerifiedInputs::default(),
            )?;
            let key = Key { stamp: scratch.stamp(), request: 1, tx_id: 1 };
            let scope = Scope {
                layer: s.layer,
                group: s.group,
                step: 1,
                covered_box: view.device_box,
                target: Target::Page { node: p.node, page: p.page, kinds: VECTOR_KINDS },
            };
            scratch.begin(Begin { key, scope, expected: None })?;
            let tx = scratch.transaction(key)?;
            let contours = decode(tx, p, store, limits, &mut r.tile.work)?;
            let count = tx.count();
            charge(&mut r.tile.work, count)?;
            let batch = scratch.finish(key, End { count, complete: true })?;
            vectors::paint(r, view, p, store, &batch, Some(&contours))
        }
    }
}

/// Stream one already placed occurrence directly into a mask. Discard the
/// raster on failure. Missing external bytes are reported before painting.
pub fn paint_part(
    r: &mut Raster<'_>,
    layer: Layer,
    view: Viewport,
    part: Part<'_>,
    store: &dyn Store,
    limits: vector::Limits,
) -> Result<()> {
    paint_filtered(r, layer, view, part, store, limits, 0)
}
pub fn paint_filtered(
    r: &mut Raster<'_>,
    layer: Layer,
    view: Viewport,
    part: Part<'_>,
    store: &dyn Store,
    limits: vector::Limits,
    skip: u32,
) -> Result<()> {
    paint_sizes(r, layer, view, part, store, limits, &mut SizeFilter::new(skip))
}
pub fn paint_sizes(
    r: &mut Raster<'_>,
    layer: Layer,
    view: Viewport,
    part: Part<'_>,
    store: &dyn Store,
    limits: vector::Limits,
    filter: &mut SizeFilter,
) -> Result<()> {
    r.tile.spec.layer = layer;
    let Part::Page(p) = part else { return paint(r, view, part, store, limits) };
    if simple(r, view, p, store, filter)? {
        return Ok(());
    }
    let layer = r.spec().layer;
    let initial = r.tile.work;
    let mut work = initial;
    let unused = decode_page(r.tile.budget, p, store, limits, &mut work, |input| {
        vector::stream_mask(r.tile.budget, input, limits, layer, |mut chunk| {
            let micro_limit = r.subpixel_limit();
            let ef = r.element_filter();
            if filter.skip > 0 || filter.split.is_some() || micro_limit > 0 || !ef.is_all() {
                chunk.filter_elements(|is_text, is_pin, lo, hi| {
                    if !ef.allows(is_text, is_pin) {
                        return Ok(false);
                    }
                    let a = vectors::position(view, p, lo)?;
                    let b = vectors::position(view, p, hi)?;
                    let dx = a[0].abs_diff(b[0]);
                    let dy = a[1].abs_diff(b[1]);
                    if !filter.accepts(dx.max(dy)) {
                        return Ok(false);
                    }
                    if !is_text && micro_limit > 0 && dx <= micro_limit && dy <= micro_limit {
                        r.paint_micro(a, b)?;
                        return Ok(false);
                    }
                    Ok(true)
                })?;
            }
            let contours = chunk.visit(|_, kind, points, whole| {
                vectors::primitive(r, view, p, kind, points, whole)
            })?;
            vectors::fill_contours(r, view, p, &contours)
        })
    })?;
    // The decoder and painter share one bounded account.
    charge(&mut r.tile.work, initial.checked_sub(work + unused).ok_or(Error::Reduce)?)
}

use laylark_record::display::Primitive;
// Keep a bounded set of small leaf pages in local DBU. Reproject each
// occurrence exactly (including reflections), without revalidating the same
// immutable bytes or constructing another vector mesh. Large pages and
// external elements still take the regular streaming path.
type Local = [i32; 2];
type Row = (Layer, u64, Primitive, [Local; 3], bool);
type Side = (Layer, u64, Local, Local);
type ComplexBounds = (Layer, u64, Local, Local);
pub struct LocalPage {
    rows: Vec<Row>,
    sides: Vec<Side>,
    complex_bounds: Vec<ComplexBounds>,
}

impl LocalPage {
    pub fn prepare(budget: &Budget<'_>, page: Page, store: &dyn Store) -> Result<Self> {
        Self::bounded(budget, page, store, 64)
    }
    /// Decode one mixed page once for all visible strokes. Unsupported,
    /// external or oversize pages can still take the streaming path.
    pub fn mixed(budget: &Budget<'_>, page: Page, store: &dyn Store) -> Result<Self> {
        Self::bounded(budget, page, store, 4096)
    }
    pub fn allocated_bytes(&self) -> usize {
        self.rows.capacity() * size_of::<Row>()
            + self.sides.capacity() * size_of::<Side>()
            + self.complex_bounds.capacity() * size_of::<ComplexBounds>()
    }
    fn bounded(budget: &Budget<'_>, page: Page, store: &dyn Store, cap: usize) -> Result<Self> {
        let (segment, entry) = page.resolve(store)?;
        let bytes = store.bytes(entry.hash).ok_or(Error::Stale)?;
        let map_ord = |own: u64| store.gds_ordinal(page.node, page.segment, own);
        let input = vector::Input {
            node: page.node,
            segment,
            pages: &[PageInput { index: page.page, bytes }],
            provenance: store.origins(page.node).map(|o| o.0),
            map_ordinal: Some(&map_ord),
            external: &|_| None,
        };
        let limits = vector::Limits {
            unit_scale: true,
            frame_bytes: 65536,
            path_scratch: 1 << 20,
            work: 1_000_000,
        };
        let mut rows = Vec::new();
        let contours = vector::decode_mask_ordinals(
            budget,
            input,
            limits,
            None,
            |layer, ordinal, kind, points, whole| {
                if rows.len() >= cap {
                    return Err(Error::Capacity);
                }
                rows.push((layer, ordinal, kind, points, whole));
                Ok(())
            },
        )?;
        if contours.sides().len() > cap {
            return Err(Error::Capacity);
        }
        rows.sort_unstable_by_key(|v| (v.0, v.1));
        let mut sides: Vec<_> = contours.layered_sides().collect();
        sides.sort_unstable_by_key(|v| (v.0, v.1));
        let has_complex = !sides.is_empty()
            || rows.iter().any(|&(_, _, kind, _, whole)| {
                kind == Primitive::Edge || (kind == Primitive::Rect && !whole)
            });
        let complex_bounds = if has_complex {
            let mut map: std::collections::BTreeMap<(Layer, u64), (Local, Local)> =
                std::collections::BTreeMap::new();
            let mut include = |key: (Layer, u64), pt: Local| {
                map.entry(key)
                    .and_modify(|(lo, hi)| {
                        lo[0] = lo[0].min(pt[0]);
                        lo[1] = lo[1].min(pt[1]);
                        hi[0] = hi[0].max(pt[0]);
                        hi[1] = hi[1].max(pt[1]);
                    })
                    .or_insert((pt, pt));
            };
            for &(layer, ord, a, b) in &sides {
                include((layer, ord), a);
                include((layer, ord), b);
            }
            for &(layer, ord, kind, pts, whole) in &rows {
                if kind == Primitive::Edge || (kind == Primitive::Rect && !whole) {
                    include((layer, ord), pts[0]);
                    include((layer, ord), pts[1]);
                }
            }
            map.into_iter().map(|((l, o), (lo, hi))| (l, o, lo, hi)).collect()
        } else {
            Vec::new()
        };
        Ok(Self { rows, sides, complex_bounds })
    }

    pub fn layers(&self) -> impl Iterator<Item = Layer> + '_ {
        self.rows.chunk_by(|a, b| a.0 == b.0).map(|r| r[0].0).chain(
            self.sides
                .chunk_by(|a, b| a.0 == b.0)
                .map(|r| r[0].0)
                .filter(|layer| self.rows.binary_search_by_key(layer, |r| r.0).is_err()),
        )
    }

    pub fn paint(&self, r: &mut Raster<'_>, view: Viewport, p: Page, layer: Layer) -> Result<()> {
        self.paint_filtered(r, view, p, layer, &mut SizeFilter::new(0))
    }

    /// Paint a single layer of this cached local page using the exact same `SizeFilter`
    /// (`skip`, `split`, `deferred`) and `subpixel_limit` semantics as `paint_sizes`.
    pub fn paint_filtered(
        &self,
        r: &mut Raster<'_>,
        view: Viewport,
        p: Page,
        layer: Layer,
        filter: &mut SizeFilter,
    ) -> Result<()> {
        let ef = r.element_filter();
        let draw_shapes = ef.shapes;
        let draw_text = ef.text;
        if !draw_shapes && !draw_text {
            return Ok(());
        }
        let limit = r.subpixel_limit();
        let has_filter = filter.skip > 0 || filter.split.is_some();
        let mut skip_ords = Vec::new();
        if draw_shapes && (limit > 0 || has_filter) && !self.complex_bounds.is_empty() {
            let start = self.complex_bounds.partition_point(|v| v.0 < layer);
            for &(_, ord, lo, hi) in
                self.complex_bounds[start..].iter().take_while(|v| v.0 == layer)
            {
                let a = vectors::position(view, p, lo)?;
                let b = vectors::position(view, p, hi)?;
                let dx = a[0].abs_diff(b[0]);
                let dy = a[1].abs_diff(b[1]);
                if has_filter && !filter.accepts(dx.max(dy)) {
                    skip_ords.push(ord);
                } else if limit > 0 && dx <= limit && dy <= limit {
                    r.paint_micro(a, b)?;
                    skip_ords.push(ord);
                }
            }
        }
        let start = self.rows.partition_point(|v| v.0 < layer);
        for &(_, ord, kind, points, whole) in self.rows[start..].iter().take_while(|v| v.0 == layer)
        {
            if kind == Primitive::Text {
                if !draw_text {
                    continue;
                }
                if has_filter && !filter.accepts(0) {
                    continue;
                }
                vectors::primitive(r, view, p, kind, points, whole)?;
            } else if kind == Primitive::Rect && whole {
                if !draw_shapes {
                    continue;
                }
                if has_filter {
                    let a = vectors::position(view, p, points[0])?;
                    let b = vectors::position(view, p, points[1])?;
                    if !filter.accepts(a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1]))) {
                        continue;
                    }
                    r.paint(vectors::rectangle(a, b, true))?;
                } else {
                    vectors::primitive(r, view, p, kind, points, whole)?;
                }
            } else {
                if !draw_shapes {
                    continue;
                }
                if !skip_ords.is_empty() && skip_ords.binary_search(&ord).is_ok() {
                    continue;
                }
                vectors::primitive(r, view, p, kind, points, whole)?;
            }
        }
        if !draw_shapes {
            return Ok(());
        }
        let start = self.sides.partition_point(|v| v.0 < layer);
        let rest = &self.sides[start..];
        let n = rest.partition_point(|v| v.0 == layer);
        if n > 0 {
            if skip_ords.is_empty() {
                let sides = rest[..n].iter().map(|&(_, ord, a, b)| (ord, a, b));
                vectors::fill_sides(r, view, p, sides, n)?;
            } else {
                let kept = rest[..n]
                    .iter()
                    .filter(|(_, ord, _, _)| skip_ords.binary_search(ord).is_err())
                    .count();
                if kept > 0 {
                    let sides = rest[..n]
                        .iter()
                        .filter(|(_, ord, _, _)| skip_ords.binary_search(ord).is_err())
                        .map(|&(_, ord, a, b)| (ord, a, b));
                    vectors::fill_sides(r, view, p, sides, kept)?;
                }
            }
        }
        Ok(())
    }
}
