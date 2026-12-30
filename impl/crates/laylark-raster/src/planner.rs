//! Shared physical planning and compact scene inventory for W15 and external GDS.
#![allow(
    clippy::float_arithmetic,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use crate::{
    Budget, Error, Result,
    engine::{Orientation, Page, Part, Plan},
    project,
};
use laylark_gds::record::RecordKind as K;
use laylark_num::Num;
use laylark_record::{
    Bounds, CompactElement, ElementData, Hash, Layer, Segment, Transform,
    cache::Admission,
    graph::{
        ArrayReference, Extent, Graph, GraphBuilder, NodeDraft, Placement, PlacementElements,
        PlacementOrigin, PlacementTransform,
    },
    sidecar::{ContentIndex, Sidecar},
};
use laylark_view::{
    budget::{Class, Lease},
    query,
    session::{Begin, Scope, Target, Viewport},
    traverse::{Inventory, page_candidate},
    vector::{Limits, raw},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

mod overview;
use overview::Occupancy;

// Only streaming can dispense with placement ordinals. Mixed SREF/AREF
// chunks share the same representation. Most placements in a chunk differ
// only by their origin, so intern the child, D4 and lattice together.
#[derive(Clone, Copy)]
pub struct Template {
    pub node: u32,
    pub linear: Orientation,
    pub dims: [u16; 2],
    pub steps: [[i64; 2]; 2],
}

#[derive(Default)]
pub struct SimpleRefs {
    pub entries: Vec<([i32; 2], u16)>,
    pub templates: Vec<Template>,
    pub bounds: Vec<Extent>,
}

impl SimpleRefs {
    pub const GROUP: usize = 32;
    pub fn bytes(count: usize) -> u64 {
        Self::size(count, count, count.div_ceil(Self::GROUP))
    }
    pub fn cost(&self) -> u64 {
        Self::size(self.entries.capacity(), self.templates.capacity(), self.bounds.capacity())
    }
    fn size(count: usize, templates: usize, groups: usize) -> u64 {
        (count * size_of::<([i32; 2], u16)>()
            + templates * size_of::<Template>()
            + groups * size_of::<Extent>()) as u64
            + 192
    }
    pub fn groups(&self) -> impl DoubleEndedIterator<Item = (Extent, &[([i32; 2], u16)])> {
        self.bounds.iter().copied().zip(self.entries.chunks(Self::GROUP))
    }
}

// A repeated member contributes identical OR bits when all coordinates
// along each axis it moves on snap to a single sample. Keep one actual
// member (including text, vertices and decoder errors), never a proxy box.
pub fn distinct_members(dims: &mut [u16; 2], steps: [[i64; 2]; 2], a: [i64; 2], b: [i64; 2]) {
    for i in 0..2 {
        if (0..2).all(|j| steps[i][j] == 0 || a[j] == b[j]) {
            dims[i] = 1;
        }
    }
}

pub trait Disk {
    fn simple_refs(&self, _chunk: &Chunk, _parent: Orientation) -> Result<Option<Arc<SimpleRefs>>> {
        Ok(None)
    }

    fn read_edges(&self, chunk: &Chunk) -> Result<Arc<Vec<Placement>>>;
}

/// Read-only physical hierarchy shared by the native display and image exporters.
/// Includes generated flatten projections and disk-backed GDS references.
pub struct PhysicalScene<'a>(pub Layout<'a>);

impl PhysicalScene<'_> {
    pub fn graph(&self) -> &Graph {
        self.0.graph
    }
    pub fn pages(&self, node: u32) -> Result<&[laylark_record::PageEntry]> {
        let hash = self.0.graph.node(node).and_then(|n| n.segment).ok_or(Error::Stale)?;
        Ok(self.0.store.segment(node, hash).ok_or(Error::Stale)?.directory())
    }
    pub fn segment_pages(&self, node: u32, hash: Hash) -> Result<&[laylark_record::PageEntry]> {
        Ok(self.0.store.segment(node, hash).ok_or(Error::Stale)?.directory())
    }
    pub fn references(
        &self,
        node: u32,
        mut emit: impl FnMut(&Placement) -> Result<()>,
    ) -> Result<()> {
        for edge in self.0.edges(node) {
            emit(edge)?;
        }
        for chunk in &self.0.cells.get(node as usize).ok_or(Error::Stale)?.chunks {
            for edge in self.0.disk.ok_or(Error::Stale)?.read_edges(chunk)?.iter() {
                emit(edge)?;
            }
        }
        Ok(())
    }
}

pub struct Layout<'s> {
    pub graph: &'s Graph,
    pub store: &'s dyn Inventory,
    pub index: &'s ContentIndex,
    pub cells: &'s [CellInfo],
    pub stats: &'s Stats,
    pub disk: Option<&'s dyn Disk>,
    pub sidecar: Option<&'s [u8]>,
}

#[derive(Default)]
pub struct Stats {
    pub non_d4: u64,
    pub max_array: u64,
    pub large_arrays: u64,
    pub fractional: u64,
}

impl Stats {
    pub fn record(&mut self, transform: Transform, array: Option<ArrayReference>) -> Result<u64> {
        if Orientation::default().child(transform).is_err() {
            self.non_d4 += 1;
        }
        let Some(a) = array else {
            return Ok(1);
        };
        if a.columns == 0 || a.rows == 0 {
            return Err(Error::Stale);
        }
        let n = u64::from(a.columns) * u64::from(a.rows);
        self.max_array = self.max_array.max(n);
        if n > 4096 {
            self.large_arrays += 1;
        }
        if [a.columns, a.rows].iter().enumerate().any(|(j, n)| {
            (0..2).any(|i| {
                (i64::from(a.points[j + 1][i]) - i64::from(a.points[0][i])) % i64::from(*n) != 0
            })
        }) {
            self.fractional += 1;
        }
        Ok(n)
    }
}

#[derive(Default)]
pub struct CellInfo {
    pub own: Extent,
    pub extent: Extent,
    /// Bounding box of non-`TEXT` geometry in this cell's subtree (`Extent::Empty` if pure text;
    /// equal to `extent` whenever `!has_subtree_text`).
    pub shape_extent: Extent,
    /// Bitset (aligned with `Graph::layers()`) of layers containing at least one non-`TEXT` shape
    /// in this cell's subtree. Populated (`Some`) only when `has_subtree_text` is true (zero extra
    /// heap bytes for text-free cells).
    pub shape_layer_words: Option<Box<[u64]>>,
    pub flatten_work: u64,
    pub reachable: bool,
    pub safe: bool,
    pub has_own_shapes: bool,
    pub has_own_text: bool,
    pub has_subtree_shapes: bool,
    pub has_subtree_text: bool,
    pub has_subtree_external: bool,
    pub has_children: bool,
    /// Upper bound of relative `TEXT` `MAG` (in um, pre-scaled by descendant SREF/AREF `MAG`)
    /// across this cell's subtree (`0.0` when no explicit-`MAG` text exists).
    pub max_text_mag_um: f32,
    /// Upper bound of relative child-placement scale applied to any default-size (no-`MAG`)
    /// `TEXT` in this cell's subtree (`0.0` when `!has_default_text`, `>= 1.0` for own default text).
    pub max_default_text_scale: f32,
    /// True if this cell or any descendant contains a `TEXT` element without explicit `MAG`.
    pub has_default_text: bool,
    /// True if this cell or any descendant contains an `abs_mag` `TEXT`, an `abs_mag` placement
    /// with text, or unindexed text metadata (conservative: never height-prune).
    pub has_abs_mag_text: bool,
    pub layers: BTreeSet<Layer>,
    pub own_layers: BTreeSet<Layer>,
    pub disk_layers: BTreeSet<Layer>,
    // A mixed page contributes its size to each touched layer (an upper bound).
    pub own_elements: BTreeMap<Layer, u64>,
    pub expanded_elements: BTreeMap<Layer, u64>,
    pub expanded: BTreeMap<Layer, u64>,
    pub own_expanded: BTreeMap<Layer, u64>,
    pub virtual_expanded: BTreeMap<Layer, u64>,
    pub virtual_elements: BTreeMap<Layer, u64>,
    pub page_spans: Vec<u64>,
    pub chunks: Vec<Chunk>,
}

/// Convert a `laylark_num::Num` positive rational to finite `f64`.
pub fn num_to_f64(n: &laylark_num::Num) -> Option<f64> {
    let num: f64 = n.numerator().to_string().parse().ok()?;
    let den: f64 = n.denominator().to_string().parse().ok()?;
    let val = num / den;
    (val.is_finite() && val > 0.0).then_some(val)
}

/// Decode an 8-byte GDSII Real8 floating-point value to finite `f64` using
/// [`laylark_gds::ReadPolicy::TapeoutCompat`] so non-normalized zero words decode consistently.
pub fn real8_f64(bytes: [u8; 8]) -> Option<f64> {
    let r = laylark_gds::real8::Real8::from_bytes_with_policy(
        bytes,
        laylark_gds::ReadPolicy::TapeoutCompat,
    )
    .ok()?;
    let [head, a, b, c, d, e, f, g] = r.bytes();
    let mant = u64::from_be_bytes([0, a, b, c, d, e, f, g]);
    if mant == 0 {
        return Some(0.0);
    }
    let sign = if head & 0x80 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from(head & 0x7f) - 64;
    let val = sign * (mant as f64) * 16.0_f64.powi(exp - 14);
    val.is_finite().then_some(val)
}

/// True when every graph root represents an imported external GDS structure.
pub fn is_standalone_gds(graph: &Graph) -> bool {
    let roots = graph.roots();
    !roots.is_empty() && roots.iter().all(|&r| graph.node(r).is_some_and(|n| n.external.is_some()))
}

/// Pack a set of layers into a `Graph::layers()`-aligned bitset.
pub fn pack_layer_words(graph: &Graph, layers: &BTreeSet<Layer>) -> Box<[u64]> {
    let mut words = vec![0u64; graph.layers().len().div_ceil(64)];
    for layer in layers {
        if let Ok(i) = graph.layers().binary_search(layer) {
            words[i / 64] |= 1u64 << (i % 64);
        }
    }
    words.into_boxed_slice()
}

/// True when `cell` should be folded/filtered using its pure-shape summary (`shape_extent` and
/// `shape_layer_words`) instead of full `extent`/`layer_words`.
#[inline]
pub fn use_shape_summary(cell: &CellInfo, filter: query::ObjectFilter) -> bool {
    !filter.text && cell.has_subtree_text && cell.shape_layer_words.is_some()
}

/// Effective subtree extent for folding and shape-only traversal under `filter`.
#[inline]
pub fn fold_extent(cell: &CellInfo, full_extent: Extent, filter: query::ObjectFilter) -> Extent {
    if use_shape_summary(cell, filter) { cell.shape_extent } else { full_extent }
}

/// Effective subtree layer bitmask for folding and shape-only traversal under `filter`.
#[inline]
pub fn fold_layer_words<'a>(
    cell: &'a CellInfo,
    full_words: &'a [u64],
    filter: query::ObjectFilter,
) -> &'a [u64] {
    if !filter.text
        && cell.has_subtree_text
        && let Some(words) = cell.shape_layer_words.as_deref()
    {
        words
    } else {
        full_words
    }
}

/// Shared subpixel cell-folding gate used identically by Mode A, Mode B, and Reference.
/// Allows folding both text-free cells and text-bearing cells that carry a verified
/// pure-shape summary (`shape_layer_words.is_some()`), while preventing false fold boxes when a
/// filtered subtree has unindexed text, hidden shapes/pins, external macros, or depth cutoff.
pub fn can_fold_cell(cell: &CellInfo, filter: query::ObjectFilter, max_depth: Option<u32>) -> bool {
    let subtree_all_full = !cell.has_children
        || (filter.cells == query::CellDisplay::Full
            && (filter.external_gds == query::CellDisplay::Full || !cell.has_subtree_external));
    let text_safe = filter.text || !cell.has_subtree_text || cell.shape_layer_words.is_some();
    filter.shapes
        && filter.pins
        && subtree_all_full
        && text_safe
        && (max_depth.is_none() || !cell.has_children)
}

/// Shared helper deciding whether a `CellAction::Frame` array collapses along dense axes (or
/// altogether when the entire array fits within `fold_px`) instead of enumerating individual
/// members. Evaluated on the unclipped array so band seams stay identical across Mode A, Mode B,
/// and Reference.
#[expect(clippy::too_many_arguments, reason = "shared pure array collapse helper")]
pub fn collapse_frame_array(
    mut member_b: Bounds,
    mut dims: [u16; 2],
    mut steps: [[i64; 2]; 2],
    member_span_px: u64,
    array_span_px: u64,
    dbu_per_px: laylark_view::session::Ratio,
    precision_px: u8,
    ks: u32,
) -> Result<(Bounds, [u16; 2], [[i64; 2]; 2])> {
    let fold = u64::from(fold_px(precision_px, ks));
    let fold_whole = fold > 0 && array_span_px <= fold;
    let ks_u64 = u64::from(ks);
    let den = u128::from(dbu_per_px.den);
    let num = dbu_per_px.num as u128;
    for axis in 0..2 {
        if dims[axis] <= 1 {
            continue;
        }
        if steps[axis] == [0, 0] {
            dims[axis] = 1;
            continue;
        }
        let step_dbu = steps[axis][0].unsigned_abs().max(steps[axis][1].unsigned_abs());
        let step_px = ((u128::from(step_dbu) * den).div_ceil(num)).min(u128::from(u64::MAX)) as u64;
        let axis_aligned = steps[axis][0] == 0 || steps[axis][1] == 0;
        let dense = axis_aligned
            && member_span_px <= 2 * ks_u64
            && step_px <= member_span_px.saturating_add(2 * ks_u64);
        if fold_whole || dense {
            let n = i64::from(dims[axis] - 1);
            for (i, &step_i) in steps[axis].iter().enumerate() {
                let d = step_i.checked_mul(n).ok_or(Error::Reduce)?;
                member_b.min[i] = member_b.min[i].checked_add(d.min(0)).ok_or(Error::Reduce)?;
                member_b.max[i] = member_b.max[i].checked_add(d.max(0)).ok_or(Error::Reduce)?;
            }
            dims[axis] = 1;
            steps[axis] = [0, 0];
        }
    }
    Ok((member_b, dims, steps))
}

#[derive(Default)]
pub struct Chunk {
    pub max_span: u64,
    pub range: Range<u64>,
    pub ordinal: u64,
    pub extent: Extent,
    pub children: Vec<u32>,
    pub count: usize,
}

impl Chunk {
    // With integral D4 transforms snapping both ends of an interval
    // produces at most ceil(span / dbu_per_px) pixels. Include whole
    // array envelopes so no visible array block can be culled here.
    pub fn invisible_at(&self, view: Viewport, mode: u8) -> bool {
        let limit = skip_px(mode, view.grid.style_pixel().unwrap_or(1));
        if limit == 0 {
            return false;
        }
        let scale = view.grid.dbu_per_pixel;
        u128::from(self.max_span) * u128::from(scale.den) <= u128::from(limit) * scale.num as u128
    }
}

pub const FILL_8: u8 = 254;

// The fine tier is one physical sample. Overview thresholds use the
// same integral device scale as the stipple and stroke grid.
pub fn skip_px(mode: u8, ks: u32) -> u32 {
    if hide_block(mode) { u32::from(mode).saturating_mul(ks) } else { 0 }
}

pub fn fold_px(mode: u8, ks: u32) -> u32 {
    match mode {
        FILL_8 => 8u32.saturating_mul(ks),
        16 | 64 => skip_px(mode, ks),
        _ => u32::from(mode),
    }
}

/// Subpixel micro-rasterization threshold in physical pixels.
/// Tracks `fold_px(FILL_8, ks)` (`8 * ks`) in HD mode (`precision_px == 254`), and preserves
/// `2 * ks` across all other precision tiers (`0`, `1`, `2`, `16`, `64`).
#[inline]
pub fn subpixel_limit_px(precision_px: u8, ks: u32) -> u64 {
    if precision_px == FILL_8 { u64::from(fold_px(precision_px, ks)) } else { 2 * u64::from(ks) }
}

pub fn hide_block(mode: u8) -> bool {
    matches!(mode, 16 | 64)
}

impl CellInfo {
    pub fn skip_page(&self, i: usize, view: Viewport, mode: u8) -> bool {
        let limit = skip_px(mode, view.grid.style_pixel().unwrap_or(1));
        if limit == 0 {
            return false;
        }
        let scale = view.grid.dbu_per_pixel;
        self.page_spans.get(i).is_some_and(|&span| {
            u128::from(span) * u128::from(scale.den) <= u128::from(limit) * scale.num as u128
        })
    }
    pub fn local(segment: &Segment) -> Self {
        let mut info = Self { reachable: true, safe: true, ..Default::default() };
        info.layers.extend(segment.layers());
        info.own_layers.extend(segment.layers());
        let has_any = !info.own_layers.is_empty();
        // Conservative defaults when own element counts are not explicitly supplied.
        info.has_own_shapes = has_any;
        info.has_own_text = has_any;
        info.has_subtree_shapes = has_any;
        info.has_subtree_text = has_any;
        info.has_subtree_external = true;
        info.has_abs_mag_text = has_any;
        for page in segment.directory() {
            if page.uncullable {
                info.own = Extent::Unknown;
                info.safe = false;
            }
            for row in &page.layer_bounds {
                info.own = union(info.own, Extent::Known(row.bounds));
                info.safe &= !row.has_absolute_width;
                *info.expanded.entry(row.layer).or_default() += 1;
                *info.own_expanded.entry(row.layer).or_default() += 1;
                let count = info.own_elements.entry(row.layer).or_default();
                *count = count.saturating_add(page.element_count);
            }
        }
        info.expanded_elements.clone_from(&info.own_elements);
        info.extent = info.own;
        info.shape_extent = info.own;
        info
    }
    pub fn set_own_counts(&mut self, counts: [u64; 7], is_external: bool) {
        let shapes =
            counts[0].saturating_add(counts[1]).saturating_add(counts[3]).saturating_add(counts[4])
                > 0;
        let text = counts[2] > 0;
        self.has_own_shapes = shapes;
        self.has_own_text = text;
        self.has_subtree_shapes = shapes;
        self.has_subtree_text = text;
        self.has_subtree_external = is_external;
        if !text {
            self.max_text_mag_um = 0.0;
            self.max_default_text_scale = 0.0;
            self.has_default_text = false;
            self.has_abs_mag_text = false;
        } else {
            // Conservative until `set_own_text_heights` supplies exact scanned metadata.
            self.has_abs_mag_text = true;
        }
    }
    pub fn set_own_text_heights(
        &mut self,
        max_text_mag_um: f32,
        has_default_text: bool,
        has_abs_mag_text: bool,
    ) {
        if max_text_mag_um.is_finite() && max_text_mag_um > 0.0 {
            self.max_text_mag_um = max_text_mag_um;
        } else {
            self.max_text_mag_um = 0.0;
        }
        self.has_default_text = has_default_text;
        self.max_default_text_scale = if has_default_text { 1.0 } else { 0.0 };
        self.has_abs_mag_text = has_abs_mag_text;
    }
    pub fn include_text_heights(&mut self, child: &CellInfo, scale: f64, abs_mag: bool) {
        if !child.has_subtree_text {
            return;
        }
        if abs_mag || child.has_abs_mag_text || !scale.is_finite() || scale <= 0.0 {
            self.has_abs_mag_text = true;
            self.has_default_text |= child.has_default_text;
            self.max_text_mag_um = self.max_text_mag_um.max(child.max_text_mag_um);
            self.max_default_text_scale =
                self.max_default_text_scale.max(child.max_default_text_scale);
            return;
        }
        if child.max_text_mag_um > 0.0 {
            let scaled = (f64::from(child.max_text_mag_um) * scale) as f32;
            let upper = if scaled.is_finite() { scaled.next_up() } else { f32::INFINITY };
            if upper.is_finite() {
                self.max_text_mag_um = self.max_text_mag_um.max(upper);
            } else {
                self.has_abs_mag_text = true;
            }
        }
        if child.has_default_text {
            self.has_default_text = true;
            let base = if child.max_default_text_scale > 0.0 {
                f64::from(child.max_default_text_scale)
            } else {
                1.0
            };
            let scaled = (base * scale) as f32;
            let upper = if scaled.is_finite() { scaled.next_up() } else { f32::INFINITY };
            if upper.is_finite() {
                self.max_default_text_scale = self.max_default_text_scale.max(upper);
            } else {
                self.has_abs_mag_text = true;
            }
        }
    }
    pub fn include(&mut self, child: &CellInfo, times: u64) {
        self.layers.extend(&child.layers);
        self.disk_layers.extend(&child.disk_layers);
        self.safe &= child.safe;
        if times > 0 {
            self.has_children = true;
            self.has_subtree_shapes |= child.has_subtree_shapes;
            self.has_subtree_text |= child.has_subtree_text;
            self.has_subtree_external |= child.has_subtree_external;
        }
        self.flatten_work =
            self.flatten_work.saturating_add(times.saturating_mul(child.flatten_work));
        for (&layer, &count) in &child.expanded_elements {
            let sum = self.expanded_elements.entry(layer).or_default();
            *sum = sum.saturating_add(count.saturating_mul(times));
        }
        for (&layer, &count) in &child.expanded {
            let sum = self.expanded.entry(layer).or_default();
            *sum = sum.saturating_add(count.saturating_mul(times));
        }
    }
}

/// Scan packed pages of `seg` to compute conservative upper bounds on text heights
/// `(max_mag_um, has_default_text, has_abs_mag_text)`.
pub fn scan_segment_text_heights(
    seg: &Segment,
    expected_texts: u64,
    index: &ContentIndex,
    side: &Sidecar<'_>,
) -> (f32, bool, bool) {
    if expected_texts == 0 {
        return (0.0, false, false);
    }
    const MAX_SCAN_PAGES: usize = 256;
    let mut max_mag_um = 0.0f32;
    let mut has_default = false;
    let mut seen = 0u64;
    for (page_idx, entry) in seg.directory().iter().enumerate() {
        if page_idx >= MAX_SCAN_PAGES {
            return (max_mag_um, has_default, true);
        }
        let Ok(page_bytes) = index.packed_bytes(side, entry.hash, u64::from(entry.byte_length))
        else {
            return (max_mag_um, has_default, true);
        };
        let Ok(opened) = seg.open_page(page_idx, &page_bytes) else {
            return (max_mag_um, has_default, true);
        };
        for elem in opened.elements() {
            let Ok(elem) = elem else {
                return (max_mag_um, has_default, true);
            };
            match elem.data {
                ElementData::Compact(CompactElement::Text { .. }) => {
                    has_default = true;
                    seen += 1;
                }
                ElementData::Raw(raw_bytes) => {
                    let Ok(parsed) = raw::parse(raw_bytes, || Ok(())) else {
                        return (max_mag_um, has_default, true);
                    };
                    if parsed.kind == K::Text {
                        seen += 1;
                        match parsed.text_attrs {
                            Some(a) if a.abs_mag => return (max_mag_um, has_default, true),
                            Some(a) => {
                                if let Some(m) = a.mag
                                    && m.is_finite()
                                    && m > 0.0
                                {
                                    let upper = (m as f32).next_up();
                                    if upper.is_finite() {
                                        max_mag_um = max_mag_um.max(upper);
                                    } else {
                                        return (max_mag_um, has_default, true);
                                    }
                                } else {
                                    has_default = true;
                                }
                            }
                            None => has_default = true,
                        }
                    }
                }
                ElementData::External { hash, length } => {
                    let Ok(raw_bytes) = index.packed_bytes(side, hash, length) else {
                        return (max_mag_um, has_default, true);
                    };
                    let Ok(parsed) = raw::parse(&raw_bytes, || Ok(())) else {
                        return (max_mag_um, has_default, true);
                    };
                    if parsed.kind == K::Text {
                        seen += 1;
                        match parsed.text_attrs {
                            Some(a) if a.abs_mag => return (max_mag_um, has_default, true),
                            Some(a) => {
                                if let Some(m) = a.mag
                                    && m.is_finite()
                                    && m > 0.0
                                {
                                    let upper = (m as f32).next_up();
                                    if upper.is_finite() {
                                        max_mag_um = max_mag_um.max(upper);
                                    } else {
                                        return (max_mag_um, has_default, true);
                                    }
                                } else {
                                    has_default = true;
                                }
                            }
                            None => has_default = true,
                        }
                    }
                }
                _ => {}
            }
        }
        if seen >= expected_texts {
            break;
        }
    }
    if seen < expected_texts {
        return (max_mag_um, has_default, true);
    }
    (max_mag_um, has_default, false)
}

fn placed_d4_extent(extent: Extent, orient: u8, offset_dbu: [i64; 2]) -> Extent {
    let Extent::Known(b) = extent else { return extent };
    let Ok(linear) = Orientation::new(laylark_record::graph::d4_matrix(orient)) else {
        return Extent::Unknown;
    };
    let (Ok(p0), Ok(p1)) = (linear.apply(offset_dbu, b.min), linear.apply(offset_dbu, b.max))
    else {
        return Extent::Unknown;
    };
    Extent::Known(Bounds {
        min: [p0[0].min(p1[0]), p0[1].min(p1[1])],
        max: [p0[0].max(p1[0]), p0[1].max(p1[1])],
    })
}

fn points_bounds(points: &[[i32; 2]]) -> Option<Bounds> {
    let first = *points.first()?;
    let mut min = [i64::from(first[0]), i64::from(first[1])];
    let mut max = min;
    for &p in &points[1..] {
        min[0] = min[0].min(i64::from(p[0]));
        min[1] = min[1].min(i64::from(p[1]));
        max[0] = max[0].max(i64::from(p[0]));
        max[1] = max[1].max(i64::from(p[1]));
    }
    Some(Bounds { min, max })
}

fn scan_segment_shapes(
    seg: &Segment,
    index: &ContentIndex,
    side: &Sidecar<'_>,
) -> Option<(Extent, BTreeSet<Layer>)> {
    const MAX_SCAN_PAGES: usize = 256;
    let mut shape_extent = Extent::Empty;
    let mut shape_layers = BTreeSet::new();
    for (page_idx, entry) in seg.directory().iter().enumerate() {
        if page_idx >= MAX_SCAN_PAGES {
            return None;
        }
        if entry.layer_bounds.is_empty() && !entry.uncullable {
            continue;
        }
        let page_bytes = index.packed_bytes(side, entry.hash, u64::from(entry.byte_length)).ok()?;
        let opened = seg.open_page(page_idx, &page_bytes).ok()?;
        for elem in opened.elements() {
            let elem = elem.ok()?;
            match elem.data {
                ElementData::Rectangle { min, max, .. } => {
                    if let Some(layer) = elem.layer {
                        shape_extent = union(
                            shape_extent,
                            Extent::Known(Bounds {
                                min: [i64::from(min[0]), i64::from(min[1])],
                                max: [i64::from(max[0]), i64::from(max[1])],
                            }),
                        );
                        shape_layers.insert(layer);
                    }
                }
                ElementData::Polygon(points) => {
                    if let Some(layer) = elem.layer
                        && let Some(bounds) = points_bounds(points)
                    {
                        shape_extent = union(shape_extent, Extent::Known(bounds));
                        shape_layers.insert(layer);
                    }
                }
                ElementData::Compact(c) => match c {
                    CompactElement::Boundary { .. } | CompactElement::Path { .. } => {
                        if let Some(lb) = c.bounds() {
                            shape_extent = union(shape_extent, Extent::Known(lb.bounds));
                            shape_layers.insert(lb.layer);
                        }
                    }
                    CompactElement::Text { .. }
                    | CompactElement::SRef { .. }
                    | CompactElement::ARef { .. } => {}
                },
                ElementData::Raw(raw_bytes) => {
                    match laylark_record::gds_element_shape_bounds(raw_bytes).ok()? {
                        Some(Some(lb)) => {
                            shape_extent = union(shape_extent, Extent::Known(lb.bounds));
                            shape_layers.insert(lb.layer);
                        }
                        Some(None) => return None,
                        None => {}
                    }
                }
                ElementData::External { hash, length } => {
                    let raw_bytes = index.packed_bytes(side, hash, length).ok()?;
                    match laylark_record::gds_element_shape_bounds(&raw_bytes).ok()? {
                        Some(Some(lb)) => {
                            shape_extent = union(shape_extent, Extent::Known(lb.bounds));
                            shape_layers.insert(lb.layer);
                        }
                        Some(None) => return None,
                        None => {}
                    }
                }
            }
        }
    }
    Some((shape_extent, shape_layers))
}

fn scan_segment_text_and_shapes(
    seg: &Segment,
    expected_texts: u64,
    has_own_shapes: bool,
    index: &ContentIndex,
    side: &Sidecar<'_>,
) -> ((f32, bool, bool), Option<(Extent, BTreeSet<Layer>)>) {
    if expected_texts == 0 {
        return ((0.0, false, false), None);
    }
    if !has_own_shapes {
        return (
            scan_segment_text_heights(seg, expected_texts, index, side),
            Some((Extent::Empty, BTreeSet::new())),
        );
    }
    const MAX_SCAN_PAGES: usize = 256;
    let mut max_mag_um = 0.0f32;
    let mut has_default = false;
    let mut has_abs = false;
    let mut seen = 0u64;
    let mut shape_extent = Extent::Empty;
    let mut shape_layers = BTreeSet::new();
    let mut shapes_ok = true;
    for (page_idx, entry) in seg.directory().iter().enumerate() {
        if page_idx >= MAX_SCAN_PAGES {
            has_abs = true;
            shapes_ok = false;
            break;
        }
        if entry.layer_bounds.is_empty() && !entry.uncullable {
            continue;
        }
        let Ok(page_bytes) = index.packed_bytes(side, entry.hash, u64::from(entry.byte_length))
        else {
            has_abs = true;
            shapes_ok = false;
            break;
        };
        let Ok(opened) = seg.open_page(page_idx, &page_bytes) else {
            has_abs = true;
            shapes_ok = false;
            break;
        };
        for elem in opened.elements() {
            let Ok(elem) = elem else {
                has_abs = true;
                shapes_ok = false;
                break;
            };
            match elem.data {
                ElementData::Rectangle { min, max, .. } => {
                    if let Some(layer) = elem.layer {
                        shape_extent = union(
                            shape_extent,
                            Extent::Known(Bounds {
                                min: [i64::from(min[0]), i64::from(min[1])],
                                max: [i64::from(max[0]), i64::from(max[1])],
                            }),
                        );
                        shape_layers.insert(layer);
                    }
                }
                ElementData::Polygon(points) => {
                    if let Some(layer) = elem.layer
                        && let Some(bounds) = points_bounds(points)
                    {
                        shape_extent = union(shape_extent, Extent::Known(bounds));
                        shape_layers.insert(layer);
                    }
                }
                ElementData::Compact(c) => match c {
                    CompactElement::Text { .. } => {
                        has_default = true;
                        seen += 1;
                    }
                    CompactElement::Boundary { .. } | CompactElement::Path { .. } => {
                        if let Some(lb) = c.bounds() {
                            shape_extent = union(shape_extent, Extent::Known(lb.bounds));
                            shape_layers.insert(lb.layer);
                        }
                    }
                    CompactElement::SRef { .. } | CompactElement::ARef { .. } => {}
                },
                ElementData::Raw(raw_bytes) => {
                    match laylark_record::gds_element_shape_bounds(raw_bytes) {
                        Ok(Some(Some(lb))) => {
                            shape_extent = union(shape_extent, Extent::Known(lb.bounds));
                            shape_layers.insert(lb.layer);
                        }
                        Ok(Some(None)) => {
                            shape_extent = Extent::Unknown;
                            shapes_ok = false;
                        }
                        Ok(None) => {
                            let Ok(parsed) = raw::parse(raw_bytes, || Ok(())) else {
                                has_abs = true;
                                continue;
                            };
                            if parsed.kind == K::Text {
                                seen += 1;
                                match parsed.text_attrs {
                                    Some(a) if a.abs_mag => has_abs = true,
                                    Some(a) => {
                                        if let Some(m) = a.mag
                                            && m.is_finite()
                                            && m > 0.0
                                        {
                                            let upper = (m as f32).next_up();
                                            if upper.is_finite() {
                                                max_mag_um = max_mag_um.max(upper);
                                            } else {
                                                has_abs = true;
                                            }
                                        } else {
                                            has_default = true;
                                        }
                                    }
                                    None => has_default = true,
                                }
                            }
                        }
                        Err(_) => {
                            has_abs = true;
                            shapes_ok = false;
                        }
                    }
                }
                ElementData::External { hash, length } => {
                    let Ok(raw_bytes) = index.packed_bytes(side, hash, length) else {
                        has_abs = true;
                        shapes_ok = false;
                        break;
                    };
                    match laylark_record::gds_element_shape_bounds(&raw_bytes) {
                        Ok(Some(Some(lb))) => {
                            shape_extent = union(shape_extent, Extent::Known(lb.bounds));
                            shape_layers.insert(lb.layer);
                        }
                        Ok(Some(None)) => {
                            shape_extent = Extent::Unknown;
                            shapes_ok = false;
                        }
                        Ok(None) => {
                            let Ok(parsed) = raw::parse(&raw_bytes, || Ok(())) else {
                                has_abs = true;
                                continue;
                            };
                            if parsed.kind == K::Text {
                                seen += 1;
                                match parsed.text_attrs {
                                    Some(a) if a.abs_mag => has_abs = true,
                                    Some(a) => {
                                        if let Some(m) = a.mag
                                            && m.is_finite()
                                            && m > 0.0
                                        {
                                            let upper = (m as f32).next_up();
                                            if upper.is_finite() {
                                                max_mag_um = max_mag_um.max(upper);
                                            } else {
                                                has_abs = true;
                                            }
                                        } else {
                                            has_default = true;
                                        }
                                    }
                                    None => has_default = true,
                                }
                            }
                        }
                        Err(_) => {
                            has_abs = true;
                            shapes_ok = false;
                        }
                    }
                }
            }
        }
    }
    if seen < expected_texts {
        has_abs = true;
    }
    ((max_mag_um, has_default, has_abs), shapes_ok.then_some((shape_extent, shape_layers)))
}

/// Physical projection built from a sidecar's logical graph and packed segments.
pub struct PhysicalProjection<'a> {
    pub graph: Arc<Graph>,
    pub cells: Arc<Vec<CellInfo>>,
    pub stats: Arc<Stats>,
    pub charges: Vec<Lease<'a>>,
}

/// Build the shared physical projection (`Graph`, `CellInfo`, `Stats`) and load all reachable
/// segments (including virtual-flatten `flat_segment`s) from a sidecar.
pub fn build_physical_projection<'a>(
    side: &Sidecar<'_>,
    limit: u64,
    index: &ContentIndex,
    budget: &'a Budget<'a>,
    segments: &mut BTreeMap<Hash, (Arc<Segment>, Lease<'a>)>,
) -> Result<PhysicalProjection<'a>> {
    let stored = side.load_graph(limit)?;
    let graph = stored.graph();
    let mut charges = Vec::new();
    let mut cells: Vec<_> = (0..graph.node_count()).map(|_| CellInfo::default()).collect();
    let mut own_shape_extents = vec![Extent::Empty; graph.node_count()];
    let mut own_shape_layers: Vec<Option<BTreeSet<Layer>>> = vec![None; graph.node_count()];
    let mut virtual_shape_extents = vec![Extent::Empty; graph.node_count()];
    let mut virtual_shape_layers: Vec<Option<BTreeSet<Layer>>> = vec![None; graph.node_count()];
    let mut sub_shape_layers: Vec<Option<BTreeSet<Layer>>> = vec![None; graph.node_count()];
    let mut shape_summary_valid = vec![true; graph.node_count()];
    let mut rows: BTreeMap<u32, Vec<Placement>> = BTreeMap::new();
    let mut stats = Stats::default();
    let mut stack: Vec<_> = graph.roots().iter().map(|&node| (node, false)).collect();
    while let Some((node, finish)) = stack.pop() {
        if cells[node as usize].reachable {
            continue;
        }
        let hash = graph.node(node).and_then(|n| n.segment).ok_or(Error::Stale)?;
        let (seg, _) = match segments.entry(hash) {
            std::collections::btree_map::Entry::Vacant(v) => {
                let len = index.packed.get(&hash).ok_or(Error::Stale)?.length;
                let lease = budget.reserve(Class::Decoded, 256 + 64 * len)?;
                v.insert((index.load_segment(side, hash, limit)?.into(), lease))
            }
            std::collections::btree_map::Entry::Occupied(v) => v.into_mut(),
        };
        if !finish {
            if rows.contains_key(&node) {
                return Err(Error::Stale);
            }
            let mut edges = Vec::new();
            let mut flattened = 0u64;
            let vspans = graph.virtual_flattens(node);
            for edge in graph.placements(node).ok_or(Error::Stale)? {
                match edge.elements {
                    PlacementElements::Reference { .. } => edges.push(edge.clone()),
                    PlacementElements::Flatten { first, count } => {
                        flattened += 1;
                        if vspans
                            .binary_search_by_key(&first, |v| v.first)
                            .ok()
                            .is_some_and(|i| vspans[i].count == count)
                        {
                            edges.push(edge.clone());
                        }
                    }
                }
            }
            cells[node as usize].flatten_work = flattened;
            for page in graph.reference_pages(node).ok_or(Error::Stale)? {
                charges.push(budget.reserve(
                    Class::Decoded,
                    page.count.checked_mul(256).ok_or(Error::Capacity)?,
                )?);
                edges.extend(stored.placements(node, page.page, seg, limit)?.ok_or(Error::Stale)?);
            }
            stack.push((node, true));
            for span in vspans.iter().rev() {
                if let Some(flat_h) = span.flat_segment
                    && !segments.contains_key(&flat_h)
                {
                    let len = index.packed.get(&flat_h).ok_or(Error::Stale)?.length;
                    let lease = budget.reserve(Class::Decoded, 256 + 64 * len)?;
                    let flat_seg = index.load_segment(side, flat_h, limit)?;
                    segments.insert(flat_h, (flat_seg.into(), lease));
                }
                stack.push((span.donor, false));
            }
            stack.extend(edges.iter().rev().filter_map(|e| match e.elements {
                PlacementElements::Reference { .. } => Some((e.child, false)),
                PlacementElements::Flatten { .. } => None,
            }));
            rows.insert(node, edges);
            continue;
        }
        let n = graph.node(node).ok_or(Error::Stale)?;
        let mut info = CellInfo::local(seg);
        info.set_own_counts(*n.counts, n.external.is_some());
        let mut summary_ok = true;
        let mut node_own_shape_ext = info.own;
        let mut node_own_shape_layers: Option<BTreeSet<Layer>> = None;
        if n.counts[2] > 0 {
            let ((max_mag, has_def, has_abs), shape_sum) =
                scan_segment_text_and_shapes(seg, n.counts[2], info.has_own_shapes, index, side);
            info.set_own_text_heights(max_mag, has_def, has_abs);
            if let Some((se, sl)) = shape_sum {
                node_own_shape_ext = se;
                node_own_shape_layers = Some(sl);
            } else {
                summary_ok = false;
                node_own_shape_ext = Extent::Unknown;
            }
        }
        let mut node_virt_shape_ext = Extent::Empty;
        let mut node_virt_shape_layers: Option<BTreeSet<Layer>> = None;
        info.flatten_work = cells[node as usize].flatten_work;
        for span in graph.virtual_flattens(node) {
            let donor = &cells[span.donor as usize];
            if donor.has_subtree_text && node_own_shape_layers.is_none() {
                node_own_shape_layers = Some(info.own_layers.clone());
            }
            if (donor.has_subtree_text || info.has_own_text) && node_virt_shape_layers.is_none() {
                node_virt_shape_layers = Some(info.virtual_expanded.keys().copied().collect());
            }
            info.has_own_shapes |= donor.has_subtree_shapes;
            info.has_own_text |= donor.has_subtree_text;
            info.has_subtree_shapes |= donor.has_subtree_shapes;
            info.has_subtree_text |= donor.has_subtree_text;
            info.has_subtree_external |= donor.has_subtree_external;
            info.include_text_heights(donor, 1.0, false);
            info.own = union(info.own, span.extent);
            info.extent = union(info.extent, span.extent);
            if !donor.has_subtree_text {
                node_own_shape_ext = union(node_own_shape_ext, span.extent);
                node_virt_shape_ext = union(node_virt_shape_ext, span.extent);
            } else if !shape_summary_valid[span.donor as usize] {
                summary_ok = false;
                node_own_shape_ext = Extent::Unknown;
                node_virt_shape_ext = Extent::Unknown;
            }
            if let Some(flat_h) = span.flat_segment {
                if let Some((flat_seg, _)) = segments.get(&flat_h) {
                    for &layer in flat_seg.layers() {
                        info.layers.insert(layer);
                        info.own_layers.insert(layer);
                    }
                    if !donor.has_subtree_text {
                        if let Some(sl) = &mut node_own_shape_layers {
                            sl.extend(flat_seg.layers().iter().copied());
                        }
                        if let Some(vl) = &mut node_virt_shape_layers {
                            vl.extend(flat_seg.layers().iter().copied());
                        }
                    } else if summary_ok {
                        if let Some((fe, fl)) = scan_segment_shapes(flat_seg, index, side) {
                            let pfe = placed_d4_extent(fe, span.orient, span.offset_dbu);
                            let pve = placed_d4_extent(
                                virtual_shape_extents[span.donor as usize],
                                span.orient,
                                span.offset_dbu,
                            );
                            let combined = union(pfe, pve);
                            node_own_shape_ext = union(node_own_shape_ext, combined);
                            node_virt_shape_ext = union(node_virt_shape_ext, combined);
                            if let Some(sl) = &mut node_own_shape_layers {
                                sl.extend(fl.iter().copied());
                                if let Some(dvl) = &virtual_shape_layers[span.donor as usize] {
                                    sl.extend(dvl.iter().copied());
                                } else {
                                    sl.extend(donor.virtual_expanded.keys().copied());
                                }
                            }
                            if let Some(vl) = &mut node_virt_shape_layers {
                                vl.extend(fl.iter().copied());
                                if let Some(dvl) = &virtual_shape_layers[span.donor as usize] {
                                    vl.extend(dvl.iter().copied());
                                } else {
                                    vl.extend(donor.virtual_expanded.keys().copied());
                                }
                            }
                        } else {
                            summary_ok = false;
                            node_own_shape_ext = Extent::Unknown;
                            node_virt_shape_ext = Extent::Unknown;
                        }
                    }
                    for page in flat_seg.directory() {
                        for row in &page.layer_bounds {
                            *info.expanded.entry(row.layer).or_default() += 1;
                            *info.own_expanded.entry(row.layer).or_default() += 1;
                            *info.virtual_expanded.entry(row.layer).or_default() += 1;
                            let c = info.own_elements.entry(row.layer).or_default();
                            *c = c.saturating_add(page.element_count);
                            let ce = info.expanded_elements.entry(row.layer).or_default();
                            *ce = ce.saturating_add(page.element_count);
                            let cv = info.virtual_elements.entry(row.layer).or_default();
                            *cv = cv.saturating_add(page.element_count);
                        }
                    }
                }
                for (&layer, &count) in &donor.virtual_expanded {
                    info.layers.insert(layer);
                    info.own_layers.insert(layer);
                    *info.expanded.entry(layer).or_default() += count;
                    *info.own_expanded.entry(layer).or_default() += count;
                    *info.virtual_expanded.entry(layer).or_default() += count;
                    if !donor.has_subtree_text {
                        if let Some(sl) = &mut node_own_shape_layers {
                            sl.insert(layer);
                        }
                        if let Some(vl) = &mut node_virt_shape_layers {
                            vl.insert(layer);
                        }
                    }
                }
                for (&layer, &count) in &donor.virtual_elements {
                    let c = info.own_elements.entry(layer).or_default();
                    *c = c.saturating_add(count);
                    let ce = info.expanded_elements.entry(layer).or_default();
                    *ce = ce.saturating_add(count);
                    let cv = info.virtual_elements.entry(layer).or_default();
                    *cv = cv.saturating_add(count);
                }
            } else {
                for &layer in &donor.own_layers {
                    info.layers.insert(layer);
                    info.own_layers.insert(layer);
                }
                if !donor.has_subtree_text {
                    if let Some(sl) = &mut node_own_shape_layers {
                        sl.extend(donor.own_layers.iter().copied());
                    }
                    if let Some(vl) = &mut node_virt_shape_layers {
                        vl.extend(donor.own_layers.iter().copied());
                    }
                } else if summary_ok {
                    let pde = placed_d4_extent(
                        own_shape_extents[span.donor as usize],
                        span.orient,
                        span.offset_dbu,
                    );
                    node_own_shape_ext = union(node_own_shape_ext, pde);
                    node_virt_shape_ext = union(node_virt_shape_ext, pde);
                    let donor_sl =
                        own_shape_layers[span.donor as usize].as_ref().unwrap_or(&donor.own_layers);
                    if let Some(sl) = &mut node_own_shape_layers {
                        sl.extend(donor_sl.iter().copied());
                    }
                    if let Some(vl) = &mut node_virt_shape_layers {
                        vl.extend(donor_sl.iter().copied());
                    }
                }
                for (&layer, &count) in &donor.own_expanded {
                    *info.expanded.entry(layer).or_default() += count;
                    *info.own_expanded.entry(layer).or_default() += count;
                    *info.virtual_expanded.entry(layer).or_default() += count;
                }
                for (&layer, &count) in &donor.own_elements {
                    let c = info.own_elements.entry(layer).or_default();
                    *c = c.saturating_add(count);
                    let ce = info.expanded_elements.entry(layer).or_default();
                    *ce = ce.saturating_add(count);
                    let cv = info.virtual_elements.entry(layer).or_default();
                    *cv = cv.saturating_add(count);
                }
            }
            info.safe &= donor.safe;
        }
        let mut shape_extent = node_own_shape_ext;
        let node_edges = rows.get_mut(&node).ok_or(Error::Stale)?;
        for edge in node_edges.iter_mut() {
            if matches!(edge.elements, PlacementElements::Flatten { .. }) {
                if matches!(edge.origin, PlacementOrigin::Call(_)) {
                    edge.origin = PlacementOrigin::External;
                }
                continue;
            }
            let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                return Err(Error::Stale);
            };
            let child = &cells[edge.child as usize];
            edge.extent = placed(child.extent, origin, transform, array).unwrap_or(Extent::Unknown);
            info.extent = union(info.extent, edge.extent);
            if child.has_subtree_text {
                if !shape_summary_valid[edge.child as usize] {
                    summary_ok = false;
                }
                let child_shape_ext =
                    placed(child.shape_extent, origin, transform, array).unwrap_or(Extent::Unknown);
                shape_extent = union(shape_extent, child_shape_ext);
            } else {
                shape_extent = union(shape_extent, edge.extent);
            }
            let times = stats.record(transform, array)?;
            info.include(child, times);
            let edge_abs_mag = (transform.flags & 0x0004) != 0;
            let edge_mag = transform.mag.and_then(real8_f64).filter(|&v| v > 0.0).unwrap_or(1.0);
            info.include_text_heights(child, edge_mag, edge_abs_mag);
            // Physical traversal only uses sequence and flatten-copy IDs.
            if matches!(edge.origin, PlacementOrigin::Call(_)) {
                edge.origin = PlacementOrigin::External;
            }
        }
        info.safe &= info.extent != Extent::Unknown;
        if !info.has_subtree_text {
            info.shape_extent = info.extent;
            sub_shape_layers[node as usize] = None;
            shape_summary_valid[node as usize] = true;
        } else if summary_ok {
            info.shape_extent = shape_extent;
            let mut sl: BTreeSet<Layer> =
                node_own_shape_layers.as_ref().unwrap_or(&info.own_layers).clone();
            for edge in node_edges.iter() {
                if matches!(edge.elements, PlacementElements::Flatten { .. }) {
                    continue;
                }
                let child_sl = sub_shape_layers[edge.child as usize]
                    .as_ref()
                    .unwrap_or(&cells[edge.child as usize].layers);
                sl.extend(child_sl.iter().copied());
            }
            sub_shape_layers[node as usize] = Some(sl);
            shape_summary_valid[node as usize] = true;
        } else {
            info.shape_extent = Extent::Unknown;
            sub_shape_layers[node as usize] = None;
            shape_summary_valid[node as usize] = false;
        }
        own_shape_extents[node as usize] = node_own_shape_ext;
        own_shape_layers[node as usize] = node_own_shape_layers;
        virtual_shape_extents[node as usize] = node_virt_shape_ext;
        virtual_shape_layers[node as usize] = node_virt_shape_layers;
        cells[node as usize] = info;
    }
    let mut builder = GraphBuilder::new(usize::MAX);
    for (id, cell) in cells.iter().enumerate().skip(1) {
        let n = graph.node(u32::try_from(id).map_err(|_| Error::Capacity)?).ok_or(Error::Stale)?;
        builder.add_node(NodeDraft {
            name: n.name.to_vec(),
            external: n.external.cloned(),
            segment: n.segment,
            counts: *n.counts,
            local_extent: cell.own,
            local_layers: cell.layers.iter().copied().collect(),
            ..Default::default()
        })?;
    }
    for (node, edges) in rows {
        for edge in edges {
            builder.place(node, edge)?;
        }
    }
    for &root in graph.roots() {
        builder.commit_root(root)?;
    }
    let (phys_graph, _) = builder.finish()?;
    for (id, sl) in sub_shape_layers.into_iter().enumerate() {
        if let Some(set) = sl {
            cells[id].shape_layer_words = Some(pack_layer_words(&phys_graph, &set));
        }
    }
    Ok(PhysicalProjection {
        graph: phys_graph.into(),
        cells: cells.into(),
        stats: stats.into(),
        charges,
    })
}

impl Layout<'_> {
    pub fn edges(&self, node: u32) -> impl Iterator<Item = &Placement> {
        self.graph
            .placements(node)
            .into_iter()
            .flatten()
            .filter(|e| matches!(e.elements, PlacementElements::Reference { .. }))
            .chain(
                self.graph.reference_pages(node).into_iter().flatten().flat_map(move |page| {
                    self.store.companion(node, page.page).into_iter().flatten()
                }),
            )
    }

    pub fn select(&self, pick: query::Pick<'_>, budget: &Budget<'_>) -> Result<Option<Selection>> {
        let depth = pick
            .max_depth
            .min(pick.stop_depth.unwrap_or(u32::MAX))
            .min(if pick.mode == query::Mode::Level { 1 } else { u32::MAX });
        if depth == 0 {
            return Ok(None);
        }
        let mut words = vec![0u64; self.graph.layers().len().div_ceil(64)];
        for layer in pick.layers {
            if let Ok(i) = self.graph.layers().binary_search(layer) {
                words[i / 64] |= 1 << (i % 64);
            }
        }
        let mut picker = PickSelect {
            data: self,
            selected: Selection::new(),
            resident_roots: BTreeSet::new(),
            disk_hit: false,
            remaining: 1_000_000,
            disk_left: 2_000_000,
            depth,
            words,
        };
        picker.walk_visible(pick.root, pick.window, budget)?;
        // If this window did not touch deferred placements, query the
        // original graph directly.
        if !picker.disk_hit {
            return Ok(None);
        }
        picker.expand_resident(pick.layers)?;
        Ok(Some(picker.selected))
    }
}

struct PickLinear {
    swap: bool,
    sign: [bool; 2],
    rel_scale: Num,
    child_orient: Orientation,
    child_scale: Num,
}

impl PickLinear {
    fn new(t: Transform, parent_orient: Orientation, parent_scale: &Num) -> Result<Self> {
        if t.flags & !0x8006 != 0 {
            return Err(Error::Unsupported { ordinal: 0, reason: "unsupported STRANS flags" });
        }
        let mag = match t.mag {
            None => Num::ONE,
            Some(bits) => laylark_gds::real8::Real8::from_bytes_with_policy(
                bits,
                laylark_gds::ReadPolicy::TapeoutCompat,
            )
            .and_then(|r| r.to_num())
            .map_err(|_| Error::Stale)?,
        };
        if !mag.is_positive() {
            return Err(Error::Unsupported { ordinal: 0, reason: "non-positive MAG" });
        }
        let angle = match t.angle {
            None => 0,
            Some(bits) => laylark_gds::real8::Real8::from_bytes_with_policy(
                bits,
                laylark_gds::ReadPolicy::TapeoutCompat,
            )
            .and_then(|r| r.to_num())
            .map_err(|_| Error::Stale)?
            .rem(&Num::from(360))
            .map_err(|_| Error::Unsupported { ordinal: 0, reason: "fractional rotation" })?
            .to_i64()
            .ok_or(Error::Unsupported { ordinal: 0, reason: "fractional rotation" })?
            .rem_euclid(360),
        };
        let (cos, sin): (i8, i8) = match angle {
            0 => (1, 0),
            90 => (0, 1),
            180 => (-1, 0),
            270 => (0, -1),
            _ => return Err(Error::Unsupported { ordinal: 0, reason: "non-orthogonal rotation" }),
        };
        let mirror: i8 = if t.flags & 0x8000 != 0 { -1 } else { 1 };
        let child_orient = if t.flags & 2 != 0 {
            let parity = if parent_orient.reflected() { -mirror } else { mirror };
            Orientation::new([cos, -sin * parity, sin, cos * parity])?
        } else {
            let [a, b, c, d] = parent_orient.matrix();
            Orientation::new([
                a * cos + b * sin,
                (b * cos - a * sin) * mirror,
                c * cos + d * sin,
                (d * cos - c * sin) * mirror,
            ])?
        };
        let [pa, pb, pc, pd] = parent_orient.matrix();
        let [ca, cb, cc, cd] = child_orient.matrix();
        let rel = [pa * ca + pc * cc, pa * cb + pc * cd, pb * ca + pd * cc, pb * cb + pd * cd];
        let swap = rel[0] == 0;
        let sign = if swap { [rel[1] < 0, rel[2] < 0] } else { [rel[0] < 0, rel[3] < 0] };
        let (rel_scale, child_scale) = if t.flags & 4 != 0 {
            let rel_scale = mag.div(parent_scale).map_err(|_| Error::Reduce)?;
            (rel_scale, mag)
        } else {
            let child_scale = parent_scale * &mag;
            (mag, child_scale)
        };
        if rel_scale.bit_size().max(child_scale.bit_size()) > 512 {
            return Err(Error::Reduce);
        }
        Ok(Self { swap, sign, rel_scale, child_orient, child_scale })
    }

    fn forward_box(&self, b: Bounds) -> ([Num; 2], [Num; 2]) {
        let mut lo = b.min.map(Num::from);
        let mut hi = b.max.map(Num::from);
        if self.swap {
            lo.swap(0, 1);
            hi.swap(0, 1);
        }
        for i in 0..2 {
            if self.sign[i] {
                (lo[i], hi[i]) = (-&hi[i], -&lo[i]);
            }
            lo[i] = &lo[i] * &self.rel_scale;
            hi[i] = &hi[i] * &self.rel_scale;
        }
        (lo, hi)
    }

    fn inverse_bounds(&self, w: Bounds, offset: &[Num; 2]) -> Option<Bounds> {
        let mut lo = [Num::ZERO, Num::ZERO];
        let mut hi = [Num::ZERO, Num::ZERO];
        for i in 0..2 {
            let a = (&Num::from(w.min[i]) - &offset[i]).div(&self.rel_scale).ok()?;
            let b = (&Num::from(w.max[i]) - &offset[i]).div(&self.rel_scale).ok()?;
            (lo[i], hi[i]) = if self.sign[i] { (-&b, -&a) } else { (a, b) };
            if lo[i].bit_size().max(hi[i].bit_size()) > 512 {
                return None;
            }
        }
        if self.swap {
            lo.swap(0, 1);
            hi.swap(0, 1);
        }
        Some(Bounds {
            min: [lo[0].floor().to_i64()?, lo[1].floor().to_i64()?],
            max: [hi[0].ceil().to_i64()?, hi[1].ceil().to_i64()?],
        })
    }
}

struct PickFrame {
    depth: u32,
    node: u32,
    orient: Orientation,
    scale: Num,
    window: Option<Bounds>,
}

struct PickSelect<'s> {
    data: &'s Layout<'s>,
    selected: Selection,
    resident_roots: BTreeSet<(u32, u32)>,
    depth: u32,
    words: Vec<u64>,
    disk_hit: bool,
    remaining: usize,
    disk_left: usize,
}

impl PickSelect<'_> {
    fn contains(&self, node: u32) -> Result<bool> {
        let info = self.data.graph.node(node).ok_or(Error::Stale)?;
        Ok(info.layer_words.iter().zip(&self.words).any(|(a, b)| a & b != 0))
    }
    fn extent_visible(extent: Extent, window: Option<Bounds>, scale: &Num) -> bool {
        let Extent::Known(b) = extent else { return extent != Extent::Empty };
        let Some(w) = window else { return true };
        if *scale < Num::ONE {
            return true;
        }
        (0..2).all(|i| b.max[i] >= w.min[i] && b.min[i] <= w.max[i])
    }

    fn insert_edge(&mut self, owner: u32, element: u64, edge: &Placement) -> Result<()> {
        if !self.selected.contains_key(&(owner, element)) {
            if self.selected.len() >= 50_000 {
                return Err(Error::Reduce);
            }
            self.selected.insert((owner, element), edge.clone());
        }
        Ok(())
    }

    fn walk_visible(&mut self, root: u32, window: Bounds, budget: &Budget<'_>) -> Result<()> {
        let mut stack = Storage::new(budget);
        stack.push(
            &mut self.remaining,
            PickFrame {
                node: root,
                depth: 0,
                orient: Orientation::default(),
                scale: Num::ONE,
                window: Some(window),
            },
        )?;
        while let Some(frame) = stack.rows.pop() {
            let cell = self.data.cells.get(frame.node as usize).ok_or(Error::Stale)?;
            if !self.contains(frame.node)? {
                continue;
            }
            let info = self.data.graph.node(frame.node).ok_or(Error::Stale)?;
            if !Self::extent_visible(info.extent, frame.window, &frame.scale) {
                continue;
            }
            for chunk in cell.chunks.iter().rev() {
                if !chunk.children.iter().any(|&n| self.contains(n).unwrap_or(true))
                    || !Self::extent_visible(chunk.extent, frame.window, &frame.scale)
                {
                    continue;
                }
                self.disk_left = self.disk_left.checked_sub(chunk.count).ok_or(Error::Reduce)?;
                let _lease = budget.reserve(Class::Scratch, chunk.count as u64 * 256 + 65536)?;
                let edges = self.data.disk.ok_or(Error::Stale)?.read_edges(chunk)?;
                self.visit_edges(frame.node, &edges, &frame, true, &mut stack)?;
            }
            for page in
                self.data.graph.reference_pages(frame.node).ok_or(Error::Stale)?.iter().rev()
            {
                let edges = self.data.store.companion(frame.node, page.page).ok_or(Error::Stale)?;
                self.visit_edges(frame.node, edges, &frame, false, &mut stack)?;
            }
            let placements = self.data.graph.placements(frame.node).ok_or(Error::Stale)?;
            self.visit_edges(frame.node, placements, &frame, false, &mut stack)?;
        }
        Ok(())
    }

    fn visit_edges(
        &mut self,
        owner: u32,
        edges: &[Placement],
        frame: &PickFrame,
        on_disk: bool,
        stack: &mut Storage<'_, PickFrame>,
    ) -> Result<()> {
        for edge in edges.iter().rev() {
            let PlacementElements::Reference { element, .. } = edge.elements else {
                continue;
            };
            if !self.contains(edge.child)? {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1).ok_or(Error::Reduce)?;
            if !Self::extent_visible(edge.extent, frame.window, &frame.scale) {
                continue;
            }
            self.insert_edge(owner, element, edge)?;
            if on_disk {
                self.disk_hit = true;
            }
            if frame.depth + 1 >= self.depth {
                continue;
            }
            // Non-disk resident subtrees never hold deferred chunks: skip transform
            // inversion so scaled/rotated/fractional resident branches never fail selection.
            if self.data.cells[edge.child as usize].disk_layers.is_empty() {
                self.resident_roots.insert((edge.child, frame.depth + 1));
                continue;
            }
            let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                stack.push(
                    &mut self.remaining,
                    PickFrame {
                        node: edge.child,
                        depth: frame.depth + 1,
                        orient: Orientation::default(),
                        scale: Num::ONE,
                        window: None,
                    },
                )?;
                continue;
            };
            let Ok(linear) = PickLinear::new(transform, frame.orient, &frame.scale) else {
                stack.push(
                    &mut self.remaining,
                    PickFrame {
                        node: edge.child,
                        depth: frame.depth + 1,
                        orient: Orientation::default(),
                        scale: Num::ONE,
                        window: None,
                    },
                )?;
                continue;
            };
            let origin_num = origin.map(Num::from);
            let Some(a) = array else {
                let child_window = frame.window.and_then(|w| linear.inverse_bounds(w, &origin_num));
                stack.push(
                    &mut self.remaining,
                    PickFrame {
                        node: edge.child,
                        depth: frame.depth + 1,
                        orient: linear.child_orient,
                        scale: linear.child_scale,
                        window: child_window,
                    },
                )?;
                continue;
            };
            if a.columns == 0 || a.rows == 0 {
                return Err(Error::Stale);
            }
            let child_extent = self.data.graph.node(edge.child).ok_or(Error::Stale)?.extent;
            if child_extent == Extent::Empty {
                continue;
            }
            let Some(w) = frame.window else {
                stack.push(
                    &mut self.remaining,
                    PickFrame {
                        node: edge.child,
                        depth: frame.depth + 1,
                        orient: linear.child_orient,
                        scale: linear.child_scale,
                        window: None,
                    },
                )?;
                continue;
            };
            let mut pitch = [[Num::ZERO, Num::ZERO], [Num::ZERO, Num::ZERO]];
            for (i, n) in [a.columns, a.rows].into_iter().enumerate() {
                for j in 0..2 {
                    pitch[i][j] = Num::ratio(
                        i64::from(a.points[i + 1][j]) - i64::from(origin[j]),
                        i64::from(n),
                    )
                    .map_err(|_| Error::Stale)?;
                }
            }
            let allowed = if let Extent::Known(b) = child_extent
                && linear.child_scale >= Num::ONE
            {
                let (clo, chi) = linear.forward_box(b);
                Some((
                    std::array::from_fn::<Num, 2, _>(|i| &Num::from(w.min[i]) - &chi[i]),
                    std::array::from_fn::<Num, 2, _>(|i| &Num::from(w.max[i]) - &clo[i]),
                ))
            } else {
                None
            };
            let offset_of = |c: u16, r: u16| -> [Num; 2] {
                std::array::from_fn(|i| {
                    &(&origin_num[i] + &(&pitch[0][i] * &Num::from(i64::from(c))))
                        + &(&pitch[1][i] * &Num::from(i64::from(r)))
                })
            };
            if allowed.is_none() && u64::from(a.columns) * u64::from(a.rows) > 64 {
                stack.push(
                    &mut self.remaining,
                    PickFrame {
                        node: edge.child,
                        depth: frame.depth + 1,
                        orient: linear.child_orient,
                        scale: linear.child_scale,
                        window: None,
                    },
                )?;
                continue;
            }
            let mut blocks = vec![([0u16, 0u16], [a.columns - 1, a.rows - 1])];
            while let Some((lo, hi)) = blocks.pop() {
                self.remaining = self.remaining.checked_sub(1).ok_or(Error::Reduce)?;
                let off0 = offset_of(lo[0], lo[1]);
                if let Some((alo, ahi)) = &allowed {
                    let mut hlo = off0.clone();
                    let mut hhi = off0.clone();
                    for other in [hi, [lo[0], hi[1]], [hi[0], lo[1]]] {
                        let p = offset_of(other[0], other[1]);
                        for i in 0..2 {
                            if p[i] < hlo[i] {
                                hlo[i] = p[i].clone();
                            }
                            if p[i] > hhi[i] {
                                hhi[i] = p[i].clone();
                            }
                        }
                    }
                    if !(0..2).all(|i| alo[i] <= hhi[i] && ahi[i] >= hlo[i]) {
                        continue;
                    }
                }
                if lo != hi {
                    let axis = usize::from(hi[1] - lo[1] > hi[0] - lo[0]);
                    let mid = lo[axis] + (hi[axis] - lo[axis]) / 2;
                    let (mut low_hi, mut high_lo) = (hi, lo);
                    low_hi[axis] = mid;
                    high_lo[axis] = mid + 1;
                    blocks.push((high_lo, hi));
                    blocks.push((lo, low_hi));
                    continue;
                }
                let child_window = linear.inverse_bounds(w, &off0);
                stack.push(
                    &mut self.remaining,
                    PickFrame {
                        node: edge.child,
                        depth: frame.depth + 1,
                        orient: linear.child_orient,
                        scale: linear.child_scale.clone(),
                        window: child_window,
                    },
                )?;
            }
        }
        Ok(())
    }

    fn expand_resident(&mut self, layers: &[Layer]) -> Result<()> {
        let indices: Vec<usize> =
            layers.iter().filter_map(|l| self.data.graph.layers().binary_search(l).ok()).collect();
        if indices.is_empty() {
            return Ok(());
        }
        let mut visited = BTreeSet::new();
        let mut queue: Vec<_> = self.resident_roots.iter().copied().collect();
        while let Some((node, depth)) = queue.pop() {
            if depth >= self.depth || !visited.insert((node, depth)) {
                continue;
            }
            for edge in self.data.edges(node) {
                let PlacementElements::Reference { element, .. } = edge.elements else {
                    continue;
                };
                let info = self.data.graph.node(edge.child).ok_or(Error::Stale)?;
                let matches_any = indices.iter().any(|&i| {
                    info.layer_words.get(i / 64).is_some_and(|w| w & (1u64 << (i % 64)) != 0)
                });
                if !matches_any {
                    continue;
                }
                self.insert_edge(node, element, edge)?;
                if depth + 1 < self.depth {
                    queue.push((edge.child, depth + 1));
                }
            }
        }
        Ok(())
    }
}

// Keep the plan charged while the engine borrows it. During growth both
// the previous allocation and its replacement must fit.
pub struct Storage<'a, T> {
    pub rows: Vec<T>,
    budget: &'a Budget<'a>,
    lease: Option<Lease<'a>>,
}

impl<'a, T> Storage<'a, T> {
    pub fn new(budget: &'a Budget<'a>) -> Self {
        Self { rows: Vec::new(), budget, lease: None }
    }
    pub fn push(&mut self, left: &mut usize, item: T) -> Result<()> {
        *left = left.checked_sub(1).ok_or(Error::Reduce)?;
        if self.rows.len() == self.rows.capacity() {
            let n = self.rows.len().max(4) * 2;
            let lease =
                self.budget.reserve(Class::Scratch, (n * std::mem::size_of::<T>()) as u64)?;
            self.rows.try_reserve_exact(n - self.rows.len()).map_err(|_| Error::Capacity)?;
            self.lease = Some(lease);
        }
        self.rows.push(item);
        Ok(())
    }
}

pub fn union(a: Extent, b: Extent) -> Extent {
    match (a, b) {
        (Extent::Unknown, _) | (_, Extent::Unknown) => Extent::Unknown,
        (Extent::Empty, v) | (v, Extent::Empty) => v,
        (Extent::Known(a), Extent::Known(b)) => Extent::Known(Bounds {
            min: std::array::from_fn(|i| a.min[i].min(b.min[i])),
            max: std::array::from_fn(|i| a.max[i].max(b.max[i])),
        }),
    }
}

pub fn placed(
    extent: Extent,
    origin: [i32; 2],
    t: Transform,
    array: Option<ArrayReference>,
) -> Option<Extent> {
    if array.is_some_and(|a| a.columns == 0 || a.rows == 0) {
        return None;
    }
    let Extent::Known(b) = extent else { return Some(extent) };
    let offset = origin.map(i64::from);
    let (a, b) = if let Ok(linear) = Orientation::default().child(t) {
        if t.flags & 2 == 0 {
            (linear.apply(offset, b.min).ok()?, linear.apply(offset, b.max).ok()?)
        } else {
            // Absolute-angle unit D4 can assume any D4 orientation relative to an
            // ancestor's local frame; the L_inf square is D4-invariant so deep
            // nesting never suffers exponential bbox inflation.
            let m = [b.min[0], b.max[0], b.min[1], b.max[1]]
                .into_iter()
                .try_fold(0i64, |acc, v| Some(acc.max(v.checked_abs()?)))?;
            let identity = Orientation::default();
            (identity.apply(offset, [-m; 2]).ok()?, identity.apply(offset, [m; 2]).ok()?)
        }
    } else {
        // Under any rotation each component is bounded by the L1 radius.
        // Keep absolute-width geometry covered even under magnification < 1.
        let mag = match t.mag {
            Some(raw) => laylark_gds::real8::Real8::from_bytes_with_policy(
                raw,
                laylark_gds::ReadPolicy::TapeoutCompat,
            )
            .ok()?
            .to_num()
            .ok()?
            .max(Num::ONE),
            None => Num::ONE,
        };
        let radius = |i: usize| Some(b.min[i].checked_abs()?.max(b.max[i].checked_abs()?));
        let r = (&Num::from(radius(0)?.checked_add(radius(1)?)?) * &mag).ceil().to_i64()?;
        let identity = Orientation::default();
        (identity.apply(offset, [-r; 2]).ok()?, identity.apply(offset, [r; 2]).ok()?)
    };
    let mut bounds = Bounds { min: a, max: b };
    for i in 0..2 {
        bounds.min[i] = a[i].min(b[i]);
        bounds.max[i] = a[i].max(b[i]);
        if let Some(array) = array {
            for (p, n) in [(array.points[1], array.columns), (array.points[2], array.rows)] {
                let span = i64::from(p[i]) - i64::from(origin[i]);
                // Round the last member outwards for fractional array pitches.
                let delta = span - span / i64::from(n);
                bounds.min[i] = bounds.min[i].checked_add(delta.min(0))?;
                bounds.max[i] = bounds.max[i].checked_add(delta.max(0))?;
            }
        }
    }
    Some(Extent::Known(bounds))
}

pub type Selection = BTreeMap<(u32, u64), Placement>;

#[derive(Default)]
pub struct Visible {
    pub local: bool,
    pub disk: bool,
    pub raw: u64,
    pub unique: BTreeSet<(u32, u32)>,
    generated: bool,
}

impl Visible {
    pub fn render<'s>(&self, parts: &'s [Part<'static>], content: Hash, side: u16) -> Plan<'s> {
        Plan {
            parts,
            content,
            tile_samples: [side; 2],
            steps: if self.local { &[] } else { &[1, 2, 4, 8, 16] },
            admission: if self.bitmap(parts.len()) { Admission::Bitmap } else { Admission::Cached },
            work: 5_000_000_000,
            limits: Limits {
                frame_bytes: 65536,
                path_scratch: 1 << 20,
                unit_scale: true,
                work: 1_000_000,
            },
            preview: None,
        }
    }
    fn bitmap(&self, count: usize) -> bool {
        // Existing generated scenes often reuse a handful of tiny pages.
        // Allow more such instances before paying the coverage cost.
        let (pages, instances) = if self.generated { (64, 4096) } else { (32, 256) };
        !self.local
            && (self.disk || self.raw > 4 << 20 || self.unique.len() > pages || count > instances)
    }
}

#[derive(Default)]
pub struct PlanStats {
    pub approximate: bool,
    pub unique_pages: usize,
    pub reduce_reason: Option<&'static str>,
}

const MAX_PARTS: usize = 200_000;
type Instance = (u32, Orientation, [i64; 2]);

pub enum StreamEvent {
    Part(Part<'static>),
    CellStamp { node: u32, linear: Orientation, offset: [i64; 2] },
}

impl Layout<'_> {
    pub fn plan<'a>(
        &self,
        begin: Begin,
        view: Viewport,
        parts: &mut Storage<'a, Part<'static>>,
        budget: &'a Budget<'a>,
    ) -> Result<Visible> {
        self.plan_inner(begin, view, parts, budget, None, None)
    }
    pub fn plan_with_cancel<'a>(
        &self,
        begin: Begin,
        view: Viewport,
        parts: &mut Storage<'a, Part<'static>>,
        budget: &'a Budget<'a>,
        cancel: &std::sync::atomic::AtomicBool,
        stats: &mut PlanStats,
    ) -> Result<Visible> {
        self.plan_inner(begin, view, parts, budget, Some((cancel, false)), Some(stats))
    }
    pub fn whole_vectors<'a>(
        &self,
        begin: Begin,
        view: Viewport,
        parts: &mut Storage<'a, Part<'static>>,
        budget: &'a Budget<'a>,
        cancel: &std::sync::atomic::AtomicBool,
        stats: &mut PlanStats,
    ) -> Result<Visible> {
        self.plan_inner(begin, view, parts, budget, Some((cancel, true)), Some(stats))
    }
    /// The only retained work is the traversal stack. Each page is consumed
    /// before the next occurrence can pin more geometry.
    #[allow(clippy::too_many_arguments)]
    pub fn stream<'a>(
        &self,
        begin: Begin,
        view: Viewport,
        budget: &'a Budget<'a>,
        cancel: &std::sync::atomic::AtomicBool,
        precision: u8,
        root: Option<u32>,
        max_depth: Option<u32>,
        object_filter: query::ObjectFilter,
        chunk_done: &mut dyn FnMut(),
        emit: &mut dyn FnMut(Part<'static>) -> Result<()>,
    ) -> Result<u64> {
        self.stream_with_stamps(
            begin,
            view,
            budget,
            cancel,
            precision,
            root,
            max_depth,
            object_filter,
            None,
            chunk_done,
            &mut |ev| match ev {
                StreamEvent::Part(p) => {
                    emit(p)?;
                    Ok(false)
                }
                StreamEvent::CellStamp { .. } => Ok(false),
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stream_with_stamps<'a>(
        &self,
        begin: Begin,
        view: Viewport,
        budget: &'a Budget<'a>,
        cancel: &std::sync::atomic::AtomicBool,
        precision: u8,
        root: Option<u32>,
        max_depth: Option<u32>,
        object_filter: query::ObjectFilter,
        stamp_eligible: Option<&[bool]>,
        chunk_done: &mut dyn FnMut(),
        emit: &mut dyn FnMut(StreamEvent) -> Result<bool>,
    ) -> Result<u64> {
        if self.stats.non_d4 != 0 || self.stats.fractional != 0 {
            return Err(Error::Unsupported {
                ordinal: 0,
                reason: "non-integral instance transform",
            });
        }
        let standalone_gds = is_standalone_gds(self.graph);
        let object_filter = object_filter.normalize_for_standalone_gds(standalone_gds);
        let mut parts = Storage::new(budget);
        let mut walk = Walk {
            stream: Some(Stream {
                chunk_done,
                precision,
                fold_root: true,
                max_depth,
                object_filter,
                standalone_gds,
                stamp: begin.key.stamp,
                folded: 0,
                stamp_eligible,
                emit,
            }),
            occupancy: None,
            cancel: Some(cancel),
            data: self,
            clip: true,
            layer_index: self.graph.layers().binary_search(&begin.scope.layer).ok(),
            scope: begin.scope,
            view,
            parts: &mut parts,
            stack: Storage::new(budget),
            // Streaming consumes instances immediately. Its work cap is
            // independent of the materialized vector plan's storage bound.
            remaining: match precision {
                0 => 1_024_000_000,
                _ => 128_000_000,
            },
            visible: Default::default(),
            disk_left: 64_000_000,
            reduce_reason: None,
        };
        walk.world(root.as_ref().map(std::slice::from_ref).unwrap_or_else(|| self.graph.roots()))?;
        Ok(walk.stream.unwrap().folded)
    }

    /// Stream one cell subtree rooted at `(node, linear, [0, 0])` honoring `precision_px`
    /// subcell/array folding for descendants while never folding or re-stamping the root itself
    /// (used to rasterize a single canonical `CellStamp` tile).
    #[allow(clippy::too_many_arguments)]
    pub fn stream_subtree<'a>(
        &self,
        node: u32,
        linear: Orientation,
        begin: Begin,
        view: Viewport,
        budget: &'a Budget<'a>,
        cancel: &std::sync::atomic::AtomicBool,
        precision_px: u8,
        object_filter: query::ObjectFilter,
        emit: &mut dyn FnMut(Part<'static>) -> Result<()>,
    ) -> Result<()> {
        let standalone_gds = is_standalone_gds(self.graph);
        let object_filter = object_filter.normalize_for_standalone_gds(standalone_gds);
        let mut parts = Storage::new(budget);
        let mut noop = || {};
        let mut walk = Walk {
            stream: Some(Stream {
                chunk_done: &mut noop,
                precision: precision_px,
                fold_root: false,
                max_depth: None,
                object_filter,
                standalone_gds,
                stamp: begin.key.stamp,
                folded: 0,
                stamp_eligible: None,
                emit: &mut |ev| {
                    if let StreamEvent::Part(p) = ev {
                        emit(p)?;
                    }
                    Ok(false)
                },
            }),
            occupancy: None,
            cancel: Some(cancel),
            data: self,
            clip: false,
            layer_index: self.graph.layers().binary_search(&begin.scope.layer).ok(),
            scope: begin.scope,
            view,
            parts: &mut parts,
            stack: Storage::new(budget),
            remaining: 1_000_000,
            visible: Default::default(),
            disk_left: 0,
            reduce_reason: None,
        };
        walk.stack.push(&mut walk.remaining, ((node, linear, [0, 0]), 0))?;
        walk.drain_stack(0, 0)
    }

    fn plan_inner<'a>(
        &self,
        begin: Begin,
        view: Viewport,
        parts: &mut Storage<'a, Part<'static>>,
        budget: &'a Budget<'a>,
        parallel: Option<(&std::sync::atomic::AtomicBool, bool)>,
        stats: Option<&mut PlanStats>,
    ) -> Result<Visible> {
        let cancel = parallel.map(|(cancel, _)| cancel);
        let whole = parallel.is_some_and(|(_, whole)| whole);
        let scope = begin.scope;
        if scope.group != 0 {
            return Err(Error::Protocol("no filter installed"));
        }
        if let Target::Page { node, page, kinds } = scope.target {
            if kinds != laylark_view::session::VECTOR_KINDS || scope.step != 1 {
                return Err(Error::Protocol("unsupported page request"));
            }
            if !self.cells.get(node as usize).is_some_and(|c| c.reachable) {
                return Err(Error::Stale);
            }
            let hash = self.graph.node(node).and_then(|n| n.segment).ok_or(Error::Stale)?;
            let seg = self.store.segment(node, hash).ok_or(Error::Stale)?;
            let entry = seg
                .directory()
                .get(usize::try_from(page).map_err(|_| Error::Stale)?)
                .ok_or(Error::Stale)?;
            let mut remaining = 1usize;
            parts.push(
                &mut remaining,
                Part::Page(Page {
                    node,
                    transform: Orientation::default(),
                    offset: [0, 0],
                    segment: hash,
                    page_hash: entry.hash,
                    page,
                }),
            )?;
            let mut visible =
                Visible { local: true, generated: self.disk.is_none(), ..Default::default() };
            visible.unique.insert((node, page));
            return Ok(visible);
        }

        // Small generated vector transactions prefetch the whole layer,
        // including off-screen pages. Keep that contract when even the
        // uncropped traversal fits the vector thresholds.
        let prefetch = !whole
            && self.disk.is_none()
            && scope.target == Target::Vectors
            && self.graph.roots().iter().fold(0u64, |n, &root| {
                n.saturating_add(
                    self.cells[root as usize].expanded.get(&scope.layer).copied().unwrap_or(0),
                )
            }) <= 4096
            && self.index.structures.values().map(|s| s.pages.len()).sum::<usize>() <= 64
            && self
                .index
                .structures
                .values()
                .flat_map(|s| &s.pages)
                .map(|r| r.end - r.start)
                .sum::<u64>()
                <= 4 << 20;
        // Only the fixed-step, parallel GDS producer can consume device-only parts.
        let overview = stats.is_some()
            && self.disk.is_some()
            && scope.step > 1
            && matches!(scope.target, Target::Tiles { .. })
            && self.stats.non_d4 == 0
            && self.stats.fractional == 0;
        let mut walk = Walk {
            stream: None,
            occupancy: if overview {
                Some(Occupancy::new(scope, begin.key.stamp, budget)?)
            } else {
                None
            },
            cancel,
            data: self,
            clip: !whole && !prefetch,
            layer_index: self.graph.layers().binary_search(&scope.layer).ok(),
            scope,
            view,
            parts,
            stack: Storage::new(budget),
            remaining: 1_000_000,
            visible: Default::default(),
            disk_left: 2_000_000,
            reduce_reason: None,
        };
        let result = if whole { walk.whole_vectors() } else { walk.collect() };
        if let Some(stats) = stats {
            stats.unique_pages = walk.visible.unique.len();
            stats.approximate = walk.occupancy.as_ref().is_some_and(|o| o.used);
            if matches!(result, Err(Error::Reduce)) {
                stats.reduce_reason = Some(walk.reduce_reason.unwrap_or(if walk.remaining == 0 {
                    "work_limit"
                } else {
                    "budget"
                }));
            }
        } else if matches!(result, Err(Error::Unsupported { .. })) {
            return Err(Error::Reduce);
        }
        result?;
        Ok(walk.visible)
    }
}

#[derive(Clone)]
enum LocalFrame {
    D4(Orientation, [i64; 2]),
    /// Exact orthogonal orientation + positive rational scale + world offset.
    Scaled(Orientation, Num, [Num; 2]),
    /// Conservative L1 envelope around an exact world origin (e.g. non-90 deg rotation).
    Radial(Num, [Num; 2]),
    Unclipped,
}

fn orient_num(orient: Orientation, p: [Num; 2]) -> [Num; 2] {
    let [a, b, c, d] = orient.matrix();
    let row = |u: i8, v: i8| -> Num {
        let mut out = Num::ZERO;
        if u == 1 {
            out = &out + &p[0];
        } else if u == -1 {
            out = &out - &p[0];
        }
        if v == 1 {
            out = &out + &p[1];
        } else if v == -1 {
            out = &out - &p[1];
        }
        out
    };
    [row(a, b), row(c, d)]
}

impl LocalFrame {
    fn world_point(&self, local: [Num; 2]) -> Option<[Num; 2]> {
        match self {
            Self::D4(linear, offset) => {
                let r = orient_num(*linear, local);
                Some([&Num::from(offset[0]) + &r[0], &Num::from(offset[1]) + &r[1]])
            }
            Self::Scaled(orient, scale, offset) => {
                let r = orient_num(*orient, local);
                Some([&offset[0] + &(&r[0] * scale), &offset[1] + &(&r[1] * scale)])
            }
            Self::Radial(_, offset) if local[0].is_zero() && local[1].is_zero() => {
                Some(offset.clone())
            }
            Self::Radial(..) | Self::Unclipped => None,
        }
    }

    fn compose(&self, origin: [i32; 2], t: Transform) -> Self {
        if matches!(self, Self::Unclipped) {
            return Self::Unclipped;
        }
        if let Self::D4(linear, offset) = self
            && let Ok(child_linear) = linear.child(t)
            && let Ok(child_offset) = linear.apply(*offset, origin.map(i64::from))
        {
            return Self::D4(child_linear, child_offset);
        }
        if t.flags & !0x8006 != 0 {
            return Self::Unclipped;
        }
        let Some(world_off) = self.world_point(origin.map(Num::from)) else {
            return Self::Unclipped;
        };
        if world_off[0].bit_size().max(world_off[1].bit_size()) > 512 {
            return Self::Unclipped;
        }
        if let Self::D4(orient, _) | Self::Scaled(orient, _, _) = self {
            let parent_scale = match self {
                Self::D4(..) => Num::ONE,
                Self::Scaled(_, s, _) => s.clone(),
                _ => unreachable!(),
            };
            if let Ok(linear) = PickLinear::new(t, *orient, &parent_scale) {
                return Self::Scaled(linear.child_orient, linear.child_scale, world_off);
            }
        }
        let mag = match t.mag {
            None => Num::ONE,
            Some(bits) => {
                match laylark_gds::real8::Real8::from_bytes_with_policy(
                    bits,
                    laylark_gds::ReadPolicy::TapeoutCompat,
                )
                .and_then(|r| r.to_num())
                {
                    Ok(v) if v.is_positive() => v,
                    _ => return Self::Unclipped,
                }
            }
        };
        let parent_scale = match self {
            Self::D4(..) => Num::ONE,
            Self::Scaled(_, s, _) | Self::Radial(s, _) => s.clone(),
            Self::Unclipped => return Self::Unclipped,
        };
        let child_scale = if t.flags & 4 != 0 { mag } else { &parent_scale * &mag };
        if child_scale.bit_size() > 512 {
            return Self::Unclipped;
        }
        Self::Radial(child_scale, world_off)
    }

    fn shift_world(&self, delta: [Num; 2]) -> Self {
        match self {
            Self::D4(linear, offset) => {
                let next = [&Num::from(offset[0]) + &delta[0], &Num::from(offset[1]) + &delta[1]];
                if next[0].bit_size().max(next[1].bit_size()) > 512 {
                    Self::Unclipped
                } else {
                    Self::Scaled(*linear, Num::ONE, next)
                }
            }
            Self::Scaled(orient, scale, offset) => {
                let next = [&offset[0] + &delta[0], &offset[1] + &delta[1]];
                if next[0].bit_size().max(next[1].bit_size()) > 512 {
                    Self::Unclipped
                } else {
                    Self::Scaled(*orient, scale.clone(), next)
                }
            }
            Self::Radial(scale, offset) => {
                let next = [&offset[0] + &delta[0], &offset[1] + &delta[1]];
                if next[0].bit_size().max(next[1].bit_size()) > 512 {
                    Self::Unclipped
                } else {
                    Self::Radial(scale.clone(), next)
                }
            }
            Self::Unclipped => Self::Unclipped,
        }
    }
}

struct Stream<'s> {
    chunk_done: &'s mut dyn FnMut(),
    max_depth: Option<u32>,
    object_filter: query::ObjectFilter,
    standalone_gds: bool,
    precision: u8,
    fold_root: bool,
    stamp: laylark_view::session::Stamp,
    folded: u64,
    stamp_eligible: Option<&'s [bool]>,
    emit: &'s mut dyn FnMut(StreamEvent) -> Result<bool>,
}

struct Walk<'s, 'a> {
    stream: Option<Stream<'s>>,
    occupancy: Option<Occupancy<'a>>,
    cancel: Option<&'s std::sync::atomic::AtomicBool>,
    data: &'s Layout<'s>,
    scope: Scope,
    clip: bool,
    layer_index: Option<usize>,
    view: Viewport,
    parts: &'s mut Storage<'a, Part<'static>>,
    stack: Storage<'a, (Instance, u32)>,
    remaining: usize,
    visible: Visible,
    disk_left: usize,
    reduce_reason: Option<&'static str>,
}

impl Walk<'_, '_> {
    // Inventory carries placements. Emit each reachable page once, in cell
    // coordinates, with no world walk, instance expansion or viewport filter.
    fn whole_vectors(&mut self) -> Result<()> {
        self.visible.local = true;
        for (node, cell) in (0u32..).zip(self.data.cells) {
            self.check_cancel()?;
            if cell.reachable && cell.layers.contains(&self.scope.layer) {
                self.pages((node, Orientation::default(), [0, 0]), false)?;
            }
        }
        Ok(())
    }

    fn collect(&mut self) -> Result<()> {
        let roots = self.data.graph.roots();
        match self.world(roots) {
            Ok(()) => {
                if let Some(o) = &self.occupancy {
                    o.emit(self.parts, &mut self.remaining, self.cancel)?;
                }
                self.visible.generated = self.data.disk.is_none();
                Ok(())
            }
            Err(Error::Unsupported { .. } | Error::Reduce)
                if self.scope.target == Target::Vectors =>
            {
                let Some(local_nodes) = self.local_nodes(roots)? else {
                    self.reduce_reason.get_or_insert("work_limit");
                    return Err(Error::Reduce);
                };
                // Each physical structure is reachable and was indexed exactly
                // once in postorder. Instances are applied by the client.
                self.stack = Storage::new(self.parts.budget);
                self.parts.rows.clear();
                self.remaining = 1_000_000;
                self.visible = Visible::default();
                self.reduce_reason = None;
                for node in local_nodes {
                    self.pages((node, Orientation::default(), [0, 0]), true)?;
                }
                self.visible.local = true;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            Err(Error::Stale)
        } else {
            Ok(())
        }
    }

    // The I-06 skeleton stores the transitive layer mask. Resolve the
    // physical pair once per walk, then do a single word test per child.
    fn contains(&self, node: u32) -> Result<bool> {
        self.check_cancel()?;
        let Some(i) = self.layer_index else { return Ok(false) };
        let info = self.data.graph.node(node).ok_or(Error::Stale)?;
        let words = match &self.stream {
            Some(s) => fold_layer_words(
                self.data.cells.get(node as usize).ok_or(Error::Stale)?,
                info.layer_words,
                s.object_filter,
            ),
            None => info.layer_words,
        };
        Ok(words.get(i / 64).is_some_and(|word| word & (1u64 << (i % 64)) != 0))
    }

    #[inline]
    fn stream_extent(&self, cell: &CellInfo, full_extent: Extent) -> Extent {
        match &self.stream {
            Some(s) => fold_extent(cell, full_extent, s.object_filter),
            None => full_extent,
        }
    }

    fn visible_in_frame(&self, extent: Extent, frame: &LocalFrame) -> Result<bool> {
        self.check_cancel()?;
        if !self.clip {
            return Ok(true);
        }
        let Extent::Known(b) = extent else { return Ok(extent != Extent::Empty) };
        match frame {
            LocalFrame::Unclipped => Ok(true),
            LocalFrame::D4(linear, offset) => self.visible(extent, *linear, *offset),
            LocalFrame::Scaled(orient, scale, offset) => {
                if *scale < Num::ONE {
                    return Ok(true);
                }
                let p0 = orient_num(*orient, b.min.map(Num::from));
                let p1 = orient_num(*orient, b.max.map(Num::from));
                let world_bounds = (|| -> Option<Bounds> {
                    let mut min = [0i64; 2];
                    let mut max = [0i64; 2];
                    for i in 0..2 {
                        let a = &offset[i] + &(&p0[i] * scale);
                        let c = &offset[i] + &(&p1[i] * scale);
                        let (lo, hi) = if a <= c { (a, c) } else { (c, a) };
                        min[i] = lo.floor().to_i64()?;
                        max[i] = hi.ceil().to_i64()?;
                    }
                    Some(Bounds { min, max })
                })();
                let Some(wb) = world_bounds else {
                    return Ok(true);
                };
                self.visible(Extent::Known(wb), Orientation::default(), [0, 0])
            }
            LocalFrame::Radial(scale, offset) => {
                if *scale < Num::ONE {
                    return Ok(true);
                }
                let world_bounds = (|| -> Option<Bounds> {
                    let rx = b.min[0].checked_abs()?.max(b.max[0].checked_abs()?);
                    let ry = b.min[1].checked_abs()?.max(b.max[1].checked_abs()?);
                    let r = &Num::from(rx.checked_add(ry)?) * scale;
                    let mut min = [0i64; 2];
                    let mut max = [0i64; 2];
                    for i in 0..2 {
                        min[i] = (&offset[i] - &r).floor().to_i64()?;
                        max[i] = (&offset[i] + &r).ceil().to_i64()?;
                    }
                    Some(Bounds { min, max })
                })();
                let Some(wb) = world_bounds else {
                    return Ok(true);
                };
                self.visible(Extent::Known(wb), Orientation::default(), [0, 0])
            }
        }
    }

    fn collect_resident(
        &self,
        seed: u32,
        nodes: &mut BTreeSet<u32>,
        resident_done: &mut BTreeSet<u32>,
    ) -> Result<()> {
        if !resident_done.insert(seed) {
            return Ok(());
        }
        let mut queue = vec![seed];
        while let Some(node) = queue.pop() {
            if !self.contains(node)? {
                continue;
            }
            nodes.insert(node);
            for edge in self.data.edges(node) {
                if !matches!(edge.elements, PlacementElements::Reference { .. })
                    || !self.contains(edge.child)?
                {
                    continue;
                }
                if resident_done.insert(edge.child) {
                    queue.push(edge.child);
                }
            }
        }
        Ok(())
    }

    fn local_nodes(&self, roots: &[u32]) -> Result<Option<BTreeSet<u32>>> {
        let mut nodes = BTreeSet::new();
        if self.data.disk.is_none() {
            for node in
                1..u32::try_from(self.data.graph.node_count()).map_err(|_| Error::Capacity)?
            {
                if self.data.cells[node as usize].reachable && self.contains(node)? {
                    nodes.insert(node);
                }
            }
            return Ok(Some(nodes));
        }
        let mut resident_done = BTreeSet::new();
        let mut remaining = 200_000usize;
        let mut stack: Vec<(u32, LocalFrame)> = Vec::new();
        for &root in roots.iter().rev() {
            if !self.contains(root)? {
                continue;
            }
            let info = self.data.graph.node(root).ok_or(Error::Stale)?;
            let frame = LocalFrame::D4(Orientation::default(), [0, 0]);
            if !self.visible_in_frame(info.extent, &frame)? {
                continue;
            }
            stack.push((root, frame));
        }
        while let Some((node, frame)) = stack.pop() {
            let Some(next_rem) = remaining.checked_sub(1) else {
                return Ok(None);
            };
            remaining = next_rem;
            if !self.contains(node)? {
                continue;
            }
            let cell = self.data.cells.get(node as usize).ok_or(Error::Stale)?;
            if !cell.disk_layers.contains(&self.scope.layer) {
                self.collect_resident(node, &mut nodes, &mut resident_done)?;
                continue;
            }
            let info = self.data.graph.node(node).ok_or(Error::Stale)?;
            if !self.visible_in_frame(info.extent, &frame)? {
                continue;
            }
            // Only reject local vector fallback when an on-disk chunk on this layer
            // actually intersects the active viewport under the current transform frame.
            for chunk in &cell.chunks {
                if chunk
                    .children
                    .iter()
                    .any(|&n| self.data.cells[n as usize].layers.contains(&self.scope.layer))
                    && self.visible_in_frame(chunk.extent, &frame)?
                {
                    return Ok(None);
                }
            }
            nodes.insert(node);
            for edge in self.data.edges(node) {
                if !matches!(edge.elements, PlacementElements::Reference { .. })
                    || !self.contains(edge.child)?
                {
                    continue;
                }
                let Some(next_rem) = remaining.checked_sub(1) else {
                    return Ok(None);
                };
                remaining = next_rem;
                if !self.visible_in_frame(edge.extent, &frame)? {
                    continue;
                }
                if !self.data.cells[edge.child as usize].disk_layers.contains(&self.scope.layer) {
                    self.collect_resident(edge.child, &mut nodes, &mut resident_done)?;
                    continue;
                }
                let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                    stack.push((edge.child, LocalFrame::Unclipped));
                    continue;
                };
                let base_frame = frame.compose(origin, transform);
                let Some(a) = array else {
                    stack.push((edge.child, base_frame));
                    continue;
                };
                if a.columns == 0 || a.rows == 0 {
                    return Err(Error::Stale);
                }
                let child_extent = self.data.graph.node(edge.child).ok_or(Error::Stale)?.extent;
                if let LocalFrame::D4(parent_lin, _) = &frame
                    && let LocalFrame::D4(child_lin, child_off) = &base_frame
                    && let Some(steps) = Self::d4_aref_steps(origin, a, *parent_lin)
                {
                    if !self.push_local_d4_aref(
                        edge.child,
                        *child_lin,
                        *child_off,
                        child_extent,
                        [a.columns, a.rows],
                        steps,
                        &mut remaining,
                        &mut stack,
                    )? {
                        return Ok(None);
                    }
                    continue;
                }
                let total = u64::from(a.columns) * u64::from(a.rows);
                if total <= 64
                    && let LocalFrame::D4(parent_lin, _) | LocalFrame::Scaled(parent_lin, _, _) =
                        &frame
                {
                    let parent_scale = match &frame {
                        LocalFrame::D4(..) => Num::ONE,
                        LocalFrame::Scaled(_, s, _) => s.clone(),
                        _ => unreachable!(),
                    };
                    let mut pitch = [[Num::ZERO, Num::ZERO], [Num::ZERO, Num::ZERO]];
                    for (i, n) in [a.columns, a.rows].into_iter().enumerate() {
                        for j in 0..2 {
                            pitch[i][j] = Num::ratio(
                                i64::from(a.points[i + 1][j]) - i64::from(origin[j]),
                                i64::from(n),
                            )
                            .map_err(|_| Error::Stale)?;
                        }
                    }
                    for r in 0..a.rows {
                        for c in 0..a.columns {
                            self.check_cancel()?;
                            let local_delta = [
                                &(&pitch[0][0] * &Num::from(i64::from(c)))
                                    + &(&pitch[1][0] * &Num::from(i64::from(r))),
                                &(&pitch[0][1] * &Num::from(i64::from(c)))
                                    + &(&pitch[1][1] * &Num::from(i64::from(r))),
                            ];
                            let rot = orient_num(*parent_lin, local_delta);
                            let world_delta = [&rot[0] * &parent_scale, &rot[1] * &parent_scale];
                            let mf = base_frame.shift_world(world_delta);
                            if self.visible_in_frame(child_extent, &mf)? {
                                stack.push((edge.child, mf));
                            }
                        }
                    }
                } else {
                    stack.push((edge.child, LocalFrame::Unclipped));
                }
            }
        }
        Ok(Some(nodes))
    }

    fn d4_aref_steps(
        origin: [i32; 2],
        a: ArrayReference,
        parent_lin: Orientation,
    ) -> Option<[[i64; 2]; 2]> {
        let dims = [a.columns, a.rows];
        let mut steps = [[0i64; 2]; 2];
        for (i, step) in steps.iter_mut().enumerate() {
            let n = i64::from(dims[i]);
            for (axis, x) in step.iter_mut().enumerate() {
                let span = i64::from(a.points[i + 1][axis]) - i64::from(origin[axis]);
                if n == 0 || span % n != 0 {
                    return None;
                }
                *x = span / n;
            }
            *step = parent_lin.apply([0; 2], *step).ok()?;
        }
        Some(steps)
    }

    #[expect(clippy::too_many_arguments, reason = "internal bisection helper")]
    fn push_local_d4_aref(
        &self,
        child: u32,
        linear: Orientation,
        offset: [i64; 2],
        extent: Extent,
        dims: [u16; 2],
        steps: [[i64; 2]; 2],
        remaining: &mut usize,
        out: &mut Vec<(u32, LocalFrame)>,
    ) -> Result<bool> {
        let mut pending = vec![(offset, dims)];
        while let Some((off, d)) = pending.pop() {
            self.check_cancel()?;
            let Some(next_rem) = remaining.checked_sub(1) else {
                return Ok(false);
            };
            *remaining = next_rem;
            if let Extent::Known(b) = extent {
                let block_bounds = (|| -> Option<Bounds> {
                    let a = linear.apply(off, b.min).ok()?;
                    let b = linear.apply(off, b.max).ok()?;
                    let mut bounds = Bounds { min: a, max: b };
                    for i in 0..2 {
                        bounds.min[i] = a[i].min(b[i]);
                        bounds.max[i] = a[i].max(b[i]);
                        for j in 0..2 {
                            let delta = steps[j][i].checked_mul(i64::from(d[j] - 1))?;
                            bounds.min[i] = bounds.min[i].checked_add(delta.min(0))?;
                            bounds.max[i] = bounds.max[i].checked_add(delta.max(0))?;
                        }
                    }
                    Some(bounds)
                })();
                if let Some(bounds) = block_bounds
                    && !self.visible(Extent::Known(bounds), Orientation::default(), [0; 2])?
                {
                    continue;
                }
            }
            if d == [1, 1] {
                out.push((child, LocalFrame::D4(linear, off)));
                continue;
            }
            let axis = usize::from(d[1] > d[0]);
            let half = d[axis] / 2;
            let Some(dx) = steps[axis][0].checked_mul(i64::from(half)) else {
                out.push((child, LocalFrame::Unclipped));
                continue;
            };
            let Some(dy) = steps[axis][1].checked_mul(i64::from(half)) else {
                out.push((child, LocalFrame::Unclipped));
                continue;
            };
            let Ok(next_off) = Orientation::default().apply(off, [dx, dy]) else {
                out.push((child, LocalFrame::Unclipped));
                continue;
            };
            let mut hi_dims = d;
            hi_dims[axis] -= half;
            let mut lo_dims = d;
            lo_dims[axis] = half;
            pending.push((next_off, hi_dims));
            pending.push((off, lo_dims));
        }
        Ok(true)
    }

    fn stream_child_mode(&self, node: u32) -> query::CellDisplay {
        let Some(s) = &self.stream else {
            return query::CellDisplay::Full;
        };
        let is_ext =
            !s.standalone_gds && self.data.graph.node(node).is_some_and(|n| n.external.is_some());
        s.object_filter.child_mode(is_ext)
    }

    fn stream_cell_action(&self, node: u32, level: u32) -> query::CellAction {
        let Some(s) = &self.stream else {
            return query::CellAction::Expand;
        };
        let mode = if level > 0 { self.stream_child_mode(node) } else { query::CellDisplay::Full };
        query::resolve_cell_action(level, s.max_depth, mode)
    }

    fn stream_has_subtree_work(&self, cell: &CellInfo) -> bool {
        let Some(s) = &self.stream else {
            return true;
        };
        let allow_shapes = s.object_filter.shapes || s.object_filter.pins;
        let allow_text = s.object_filter.text;
        (allow_shapes && cell.has_subtree_shapes) || (allow_text && cell.has_subtree_text)
    }

    fn stream_has_own_work(&self, cell: &CellInfo) -> bool {
        let Some(s) = &self.stream else {
            return true;
        };
        let allow_shapes = s.object_filter.shapes || s.object_filter.pins;
        let allow_text = s.object_filter.text;
        (allow_shapes && cell.has_own_shapes) || (allow_text && cell.has_own_text)
    }

    // Both callers have already checked transitive layer membership, D4
    // orientation, integral pitch and visibility. Test the whole block.
    fn aggregate(
        &mut self,
        node: u32,
        extent: Extent,
        linear: Orientation,
        offset: [i64; 2],
    ) -> Result<bool> {
        let cell = &self.data.cells[node as usize];
        if self.occupancy.is_none()
            && self.stream.as_ref().is_none_or(|s| {
                s.precision == 0 || !can_fold_cell(cell, s.object_filter, s.max_depth)
            })
        {
            return Ok(false);
        }
        let Extent::Known(bounds) = extent else {
            return Ok(false);
        };
        if !cell.safe || !matches!(self.stream_extent(cell, cell.extent), Extent::Known(_)) {
            return Ok(false);
        }
        let a = project(self.view, linear.apply(offset, bounds.min)?)?;
        let b = project(self.view, linear.apply(offset, bounds.max)?)?;
        if let Some(stream) = &mut self.stream {
            let size = a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1]));
            if size > u64::from(fold_px(stream.precision, self.view.grid.style_pixel()?)) {
                return Ok(false);
            }
            self.remaining = self.remaining.checked_sub(1).ok_or(Error::Reduce)?;
            if hide_block(stream.precision) {
                return Ok(true);
            }
            let min = [a[0].min(b[0]), a[1].min(b[1])];
            let max = std::array::from_fn(|i| a[i].max(b[i]).max(min[i].saturating_add(1)));
            let _ = (stream.emit)(StreamEvent::Part(Part::Device(
                stream.stamp,
                crate::Shape::Rect(min, max),
            )))?;
            stream.folded += 1;
            return Ok(true);
        }
        Ok(self.occupancy.as_mut().is_some_and(|o| o.add(a, b)))
    }

    fn world(&mut self, roots: &[u32]) -> Result<()> {
        for &root in roots.iter().rev() {
            self.stack.push(&mut self.remaining, ((root, Orientation::default(), [0, 0]), 0))?;
        }
        self.drain_stack(0, 0)
    }

    // Consume each deferred chunk before retaining the next one. The depth
    // bound keeps very deep hierarchies on the original iterative stack.
    fn drain_stack(&mut self, base: usize, depth: usize) -> Result<()> {
        let data = self.data;
        while self.stack.rows.len() > base {
            let (instance @ (node, linear, offset), level) = self.stack.rows.pop().unwrap();
            if self.stream_cell_action(node, level) != query::CellAction::Expand {
                continue;
            }
            let cell = data.cells.get(node as usize).ok_or(Error::Stale)?;
            if !self.stream_has_subtree_work(cell) || !self.contains(node)? {
                continue;
            }
            let info = data.graph.node(node).ok_or(Error::Stale)?;
            let extent = self.stream_extent(cell, info.extent);
            if !self.visible(extent, linear, offset)? {
                continue;
            }
            let allow_agg = self.stream.as_ref().is_none_or(|s| level > 0 || s.fold_root);
            if allow_agg && self.aggregate(node, extent, linear, offset)? {
                continue;
            }
            if let Some(s) = &mut self.stream
                && s.stamp_eligible.is_some_and(|e| e.get(node as usize).copied().unwrap_or(false))
                && (s.emit)(StreamEvent::CellStamp { node, linear, offset })?
            {
                continue;
            }
            // Exact traversal must reject a fully visible oversized subtree.
            // Overview can still collapse its descendants during bisection.
            if self.stream.is_none()
                && self.occupancy.is_none()
                && cell.expanded.get(&self.scope.layer).copied().unwrap_or(0) > MAX_PARTS as u64
                && let Extent::Known(b) = info.extent
                && let (Ok(a), Ok(b)) = (
                    linear.apply(offset, b.min).and_then(|p| project(self.view, p)),
                    linear.apply(offset, b.max).and_then(|p| project(self.view, p)),
                )
            {
                let area = self.scope.covered_box;
                if (0..2).all(|i| a[i].min(b[i]) >= area.min[i] && a[i].max(b[i]) <= area.max[i]) {
                    self.reduce_reason = Some("parts_limit");
                    return Err(Error::Reduce);
                }
            }
            if self.stream_has_own_work(cell) {
                self.pages(instance, false)?;
            }
            if !data.graph.virtual_flattens(node).is_empty() {
                self.virtual_pages(node, linear, offset, false)?;
            }
            if !cell.has_children {
                continue;
            }
            if let Some(s) = &self.stream {
                if s.max_depth.is_some_and(|m| level + 1 >= m) {
                    continue;
                }
                if s.object_filter.cells != query::CellDisplay::Full
                    && (s.object_filter.external_gds != query::CellDisplay::Full
                        || !cell.has_subtree_external)
                {
                    continue;
                }
            }
            // In a partially visible parent, disjoint fully visible child
            // occurrences give a lower bound on exact page contributions.
            // Stop before filling the stack if that alone exceeds MAX_PARTS.
            let mut visible_parts = (self.stream.is_none()
                && self.occupancy.is_none()
                && self.data.disk.is_some()
                && self.data.stats.non_d4 == 0
                && self.data.stats.fractional == 0
                && cell.expanded.get(&self.scope.layer).is_some_and(|&n| n > MAX_PARTS as u64))
            .then_some(0u64);
            // Independent layer walks OR into masks. Stagger their starting
            // points to build distinct cold chunks in parallel instead of
            // queuing every worker behind the same single flight.
            let split = if self.stream.is_some() {
                (self.layer_index.unwrap_or(0) * 40503 % 65536) * cell.chunks.len() / 65536
            } else {
                0
            };
            let (head, tail) = cell.chunks.split_at(split);
            for chunk in head.iter().rev().chain(tail.iter().rev()) {
                if let Some(s) = &self.stream
                    && s.max_depth.is_none()
                    && cell.safe
                    && chunk.invisible_at(self.view, s.precision)
                {
                    continue;
                }
                self.check_cancel()?;
                if !chunk.children.iter().any(|&n| {
                    let c = &data.cells[n as usize];
                    self.contains(n).unwrap_or(false) && self.stream_has_subtree_work(c)
                }) || !self.visible(chunk.extent, linear, offset)?
                {
                    continue;
                }
                self.disk_left = self.disk_left.checked_sub(chunk.count).ok_or_else(|| {
                    self.reduce_reason = Some("work_limit");
                    Error::Reduce
                })?;
                let _lease =
                    self.stack.budget.reserve(Class::Scratch, chunk.count as u64 * 256 + 65536)?;
                let disk = data.disk.ok_or(Error::Stale)?;
                let before = self.stack.rows.len();
                if self.stream.is_some()
                    && let Some(refs) = disk.simple_refs(chunk, linear)?
                {
                    for (bounds, entries) in refs.groups().rev() {
                        let first = refs.templates[entries[0].1 as usize].node;
                        let same =
                            first == refs.templates[entries[entries.len() - 1].1 as usize].node;
                        if (same
                            && (!self.contains(first)?
                                || !self.stream_has_subtree_work(&data.cells[first as usize])))
                            || !self.visible(bounds, linear, offset)?
                        {
                            continue;
                        }
                        for &(origin, id) in entries.iter().rev() {
                            // Many small arrays in one reference chunk can
                            // accumulate a large stack even when no individual
                            // array reaches the bisection drain threshold.
                            if depth < 6 && self.stack.rows.len() >= before + 1024 {
                                self.drain_stack(before, depth + 1)?;
                            }
                            let Template { node: child, linear: orientation, dims, steps } =
                                refs.templates[id as usize];
                            if self.stream_cell_action(child, level + 1)
                                != query::CellAction::Expand
                                || (!same
                                    && (!self.contains(child)?
                                        || !self
                                            .stream_has_subtree_work(&data.cells[child as usize])))
                            {
                                continue;
                            }
                            let pos = linear.apply(offset, origin.map(i64::from))?;
                            let full_extent = data.graph.node(child).ok_or(Error::Stale)?.extent;
                            let extent =
                                self.stream_extent(&data.cells[child as usize], full_extent);
                            if dims != [1, 1] {
                                self.array(
                                    (child, orientation, pos),
                                    extent,
                                    dims,
                                    steps,
                                    depth,
                                    level + 1,
                                )?;
                            } else if self.visible(extent, orientation, pos)?
                                && !self.aggregate(child, extent, orientation, pos)?
                            {
                                self.stack.push(
                                    &mut self.remaining,
                                    ((child, orientation, pos), level + 1),
                                )?;
                            }
                        }
                    }
                } else {
                    let edges = disk.read_edges(chunk)?;
                    self.children(&edges, linear, offset, &mut visible_parts, depth, level + 1)?;
                }
                if let Some(s) = &mut self.stream {
                    (s.chunk_done)();
                }
                drop(_lease);
                if before != self.stack.rows.len() {
                    self.visible.disk = true;
                    if self.stream.is_some() && depth < 8 {
                        self.drain_stack(before, depth + 1)?;
                    }
                }
            }
            for page in data.graph.reference_pages(node).ok_or(Error::Stale)?.iter().rev() {
                let edges = data.store.companion(node, page.page).ok_or(Error::Stale)?;
                self.children(edges, linear, offset, &mut visible_parts, depth, level + 1)?;
            }
            self.children(
                data.graph.placements(node).ok_or(Error::Stale)?,
                linear,
                offset,
                &mut visible_parts,
                depth,
                level + 1,
            )?;
        }
        Ok(())
    }

    fn pages(&mut self, (node, transform, offset): Instance, local: bool) -> Result<()> {
        let hash = self.data.graph.node(node).and_then(|n| n.segment).ok_or(Error::Stale)?;
        self.pages_for_segment(node, hash, transform, offset, local)
    }

    fn virtual_pages(
        &mut self,
        owner: u32,
        linear: Orientation,
        offset: [i64; 2],
        local: bool,
    ) -> Result<()> {
        let mut stack = vec![(owner, linear, offset)];
        while let Some((cur_owner, cur_linear, cur_offset)) = stack.pop() {
            let vspans = self.data.graph.virtual_flattens(cur_owner);
            let mut next = Vec::new();
            for span in vspans {
                self.check_cancel()?;
                if !local && !self.visible(span.extent, cur_linear, cur_offset)? {
                    continue;
                }
                let [a, b, c, d] = cur_linear.matrix();
                let [e, f, g, h] = laylark_record::graph::d4_matrix(span.orient);
                let child_linear =
                    Orientation::new([a * e + b * g, a * f + b * h, c * e + d * g, c * f + d * h])?;
                let child_offset = cur_linear.apply(cur_offset, span.offset_dbu)?;
                let seg_hash = span
                    .flat_segment
                    .or_else(|| self.data.graph.node(span.donor).and_then(|n| n.segment))
                    .ok_or(Error::Stale)?;
                let donor_cell = &self.data.cells[span.donor as usize];
                if self.stream_has_own_work(donor_cell) {
                    self.pages_for_segment(
                        span.donor,
                        seg_hash,
                        child_linear,
                        child_offset,
                        local,
                    )?;
                }
                if !self.data.graph.virtual_flattens(span.donor).is_empty() {
                    next.push((span.donor, child_linear, child_offset));
                }
            }
            for item in next.into_iter().rev() {
                stack.push(item);
            }
        }
        Ok(())
    }

    fn pages_for_segment(
        &mut self,
        node: u32,
        hash: Hash,
        transform: Orientation,
        offset: [i64; 2],
        local: bool,
    ) -> Result<()> {
        let seg = self.data.store.segment(node, hash).ok_or(Error::Stale)?;
        for (i, p) in seg.directory().iter().enumerate() {
            self.check_cancel()?;
            if self.stream.as_ref().is_some_and(|s| {
                self.data.cells[node as usize].skip_page(i, self.view, s.precision)
            }) {
                continue;
            }
            if !page_candidate(p, None, Some(self.scope.layer)) {
                continue;
            }
            let page = Page {
                node,
                transform,
                offset,
                segment: hash,
                page_hash: p.hash,
                page: u32::try_from(i).map_err(|_| Error::Capacity)?,
            };
            if !local
                && self.clip
                && !page.intersects(p, self.view, self.scope.layer, self.scope.covered_box)?
            {
                continue;
            }
            if let Some(stream) = &mut self.stream {
                if hide_block(stream.precision) && !p.uncullable {
                    let mut keep = false;
                    for row in &p.layer_bounds {
                        if row.layer != self.scope.layer {
                            continue;
                        }
                        let a = project(self.view, transform.apply(offset, row.bounds.min)?)?;
                        let b = project(self.view, transform.apply(offset, row.bounds.max)?)?;
                        if row.has_absolute_width
                            || (0..2).any(|i| {
                                a[i].abs_diff(b[i])
                                    > u64::from(skip_px(
                                        stream.precision,
                                        self.view.grid.style_pixel().unwrap_or(1),
                                    ))
                            })
                        {
                            keep = true;
                            break;
                        }
                    }
                    if !keep {
                        continue;
                    }
                }
                self.remaining = self.remaining.checked_sub(1).ok_or(Error::Reduce)?;
                let _ = (stream.emit)(StreamEvent::Part(Part::Page(page)))?;
                continue;
            }
            if self.visible.unique.insert((node, page.page)) {
                self.visible.raw += self
                    .data
                    .index
                    .structures
                    .get(&node)
                    .and_then(|s| s.pages.get(i))
                    .map_or(u64::from(p.byte_length), |range| range.end - range.start);
            }
            if self.parts.rows.len() >= MAX_PARTS
                || (local && (self.visible.raw > 32 << 20 || self.parts.rows.len() >= 4096))
            {
                self.reduce_reason = Some("parts_limit");
                return Err(Error::Reduce);
            }
            self.parts.push(&mut self.remaining, Part::Page(page))?;
        }
        Ok(())
    }

    fn visible(&self, extent: Extent, linear: Orientation, offset: [i64; 2]) -> Result<bool> {
        self.check_cancel()?;
        if !self.clip {
            return Ok(true);
        }
        let Extent::Known(b) = extent else { return Ok(extent != Extent::Empty) };
        // Same style halo and half-open device box as Page::intersects.
        // Treat overflow on conservative world envelopes as uncullable rather than Reduce.
        let pad = i64::from(self.view.grid.style_pixel()?.max(self.view.grid.cross_width)) + 1;
        let (Ok(a), Ok(b)) = (
            linear.apply(offset, b.min).and_then(|p| project(self.view, p)),
            linear.apply(offset, b.max).and_then(|p| project(self.view, p)),
        ) else {
            return Ok(true);
        };
        let area = self.scope.covered_box;
        Ok((0..2).all(|i| {
            a[i].max(b[i]).saturating_add(pad) >= area.min[i]
                && a[i].min(b[i]).saturating_sub(pad) < area.max[i]
        }))
    }

    fn children(
        &mut self,
        edges: &[Placement],
        linear: Orientation,
        parent: [i64; 2],
        visible_parts: &mut Option<u64>,
        depth: usize,
        level: u32,
    ) -> Result<()> {
        let base = self.stack.rows.len();
        for edge in edges.iter().rev() {
            if self.stream.is_some() && depth < 6 && self.stack.rows.len() >= base + 1024 {
                self.drain_stack(base, depth + 1)?;
            }
            if !matches!(edge.elements, PlacementElements::Reference { .. }) {
                continue;
            }
            if self.stream_cell_action(edge.child, level) != query::CellAction::Expand
                || !self.stream_has_subtree_work(&self.data.cells[edge.child as usize])
                || !self.contains(edge.child)?
            {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1).ok_or(Error::Reduce)?;
            if !self.visible(edge.extent, linear, parent)? {
                continue;
            }
            let unsupported = Error::Unsupported { ordinal: 0, reason: "non-D4 GDS placement" };
            let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                return Err(Error::Reduce);
            };
            let Ok(child) = linear.child(transform) else { return Err(unsupported) };
            if let Some(total) = visible_parts
                && let Extent::Known(b) = edge.extent
                && let (Ok(a), Ok(b)) = (
                    linear.apply(parent, b.min).and_then(|p| project(self.view, p)),
                    linear.apply(parent, b.max).and_then(|p| project(self.view, p)),
                )
            {
                let area = self.scope.covered_box;
                if (0..2).all(|i| a[i].min(b[i]) >= area.min[i] && a[i].max(b[i]) < area.max[i]) {
                    let copies = array.map_or(1, |r| u64::from(r.columns) * u64::from(r.rows));
                    let pages = self.data.cells[edge.child as usize]
                        .expanded
                        .get(&self.scope.layer)
                        .copied()
                        .unwrap_or(0);
                    *total = total.saturating_add(copies.saturating_mul(pages));
                    if *total > MAX_PARTS as u64 {
                        self.reduce_reason = Some("parts_limit");
                        return Err(Error::Reduce);
                    }
                }
            }
            let offset = linear.apply(parent, origin.map(i64::from))?;
            let Some(array) = array else {
                self.stack.push(&mut self.remaining, ((edge.child, child, offset), level))?;
                continue;
            };
            let dims = [array.columns, array.rows];
            let mut steps = [[0; 2]; 2];
            for (i, step) in steps.iter_mut().enumerate() {
                let n = i64::from(dims[i]);
                for (axis, x) in step.iter_mut().enumerate() {
                    let span = i64::from(array.points[i + 1][axis]) - i64::from(origin[axis]);
                    if n == 0 || span % n != 0 {
                        return Err(unsupported);
                    }
                    *x = span / n;
                }
                *step = linear.apply([0; 2], *step)?;
            }
            let full_extent = self.data.graph.node(edge.child).ok_or(Error::Stale)?.extent;
            let extent = self.stream_extent(&self.data.cells[edge.child as usize], full_extent);
            self.array((edge.child, child, offset), extent, dims, steps, depth, level)?;
        }
        Ok(())
    }

    // Bisect the longer axis before enumerating members. At most 32
    // splits, independent of the depth of the (iterative) hierarchy walk.
    fn array(
        &mut self,
        instance: Instance,
        extent: Extent,
        mut dims: [u16; 2],
        steps: [[i64; 2]; 2],
        depth: usize,
        level: u32,
    ) -> Result<()> {
        self.check_cancel()?;
        let (node, linear, offset) = instance;
        if let Extent::Known(b) = extent {
            let block_bounds = (|| -> Option<Bounds> {
                let a = linear.apply(offset, b.min).ok()?;
                let b = linear.apply(offset, b.max).ok()?;
                let mut bounds = Bounds { min: a, max: b };
                for i in 0..2 {
                    bounds.min[i] = a[i].min(b[i]);
                    bounds.max[i] = a[i].max(b[i]);
                    for j in 0..2 {
                        let delta = steps[j][i].checked_mul(i64::from(dims[j] - 1))?;
                        bounds.min[i] = bounds.min[i].checked_add(delta.min(0))?;
                        bounds.max[i] = bounds.max[i].checked_add(delta.max(0))?;
                    }
                }
                Some(bounds)
            })();
            if let Some(bounds) = block_bounds
                && dims != [1, 1]
                && self.stream.as_ref().is_some_and(|s| s.precision == 0)
                && self.data.cells[node as usize].safe
            {
                distinct_members(
                    &mut dims,
                    steps,
                    project(self.view, bounds.min)?,
                    project(self.view, bounds.max)?,
                );
            }
            if let Some(bounds) = block_bounds
                && (!self.visible(Extent::Known(bounds), Orientation::default(), [0; 2])?
                    || self.aggregate(
                        node,
                        Extent::Known(bounds),
                        Orientation::default(),
                        [0; 2],
                    )?)
            {
                return Ok(());
            }
        }
        if dims == [1, 1] {
            return self.stack.push(&mut self.remaining, (instance, level));
        }
        let axis = usize::from(dims[1] > dims[0]);
        let half = dims[axis] / 2;
        let delta = steps[axis].map(|x| x * i64::from(half));
        let next = Orientation::default().apply(offset, delta)?;
        let base = self.stack.rows.len();
        dims[axis] -= half;
        self.array((node, linear, next), extent, dims, steps, depth, level)?;
        dims[axis] = half;
        self.array(instance, extent, dims, steps, depth, level)?;
        if self.stream.is_some() && depth < 6 && self.stack.rows.len() >= base + 1024 {
            self.drain_stack(base, depth + 1)?;
        }
        Ok(())
    }
}

#[test]
fn expanded_element_counts_saturate_without_changing_local_counts() {
    let layer = Layer(1, 0);
    let mut leaf = CellInfo::default();
    leaf.expanded_elements.insert(layer, 4);
    let mut parent = CellInfo::default();
    parent.include(&leaf, 5);
    assert_eq!(parent.expanded_elements[&layer], 20);
    parent.include(&leaf, u64::MAX);
    assert_eq!(parent.expanded_elements[&layer], u64::MAX);
    assert!(parent.own_elements.is_empty());
}
