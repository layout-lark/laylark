//! OS-free viewport-visible TEXT query shared by Desktop and Web/Wasm RGBA overlays.
//!
//! Uses `CellInfo::has_subtree_text` O(1) pruning, supports packed/spilled/disk sources
//! and Virtual Flatten, and honors `ObjectFilter`, `max_depth`, enabled/visible layers,
//! physical height pruning, result limits, and cancellation.
#![allow(
    clippy::float_arithmetic,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use crate::{
    Error, Layer, Result,
    planner::{CellInfo, Chunk, is_standalone_gds, real8_f64},
};
use laylark_gds::record::RecordKind as K;
use laylark_record::{
    Bounds, CompactElement, ElementData, Hash, Segment, Transform,
    graph::{Extent, Graph, Placement, PlacementElements, PlacementOrigin, PlacementTransform, d4_matrix},
    prov::{DefaultProvenance, OriginKind},
};
use laylark_view::{
    query::{CellAction, CellDisplay, ObjectFilter, resolve_cell_action},
    vector::{TextAttrs, raw},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_VISIT_BUDGET: usize = 250_000;
const MAX_PATH_STEP_BUDGET: usize = 500_000;
const MAX_HIERARCHY_DEPTH: usize = 64;
const MAX_VF_DEPTH: usize = 32;
const HARD_LIMIT: usize = 4_000;
const MAX_PAGE_CACHE_ENTRIES: usize = 2_048;
const MAX_PAGE_SCANS: usize = 8_192;

#[derive(Clone, Debug)]
pub struct ViewportTextRequest {
    pub root: Option<u32>,
    pub max_depth: Option<u32>,
    pub window: Bounds,
    pub layers: Vec<Layer>,
    pub object_filter: ObjectFilter,
    pub limit: usize,
    /// Optional minimum rendered height in world DBU (typically `2.0 / scale` in physical mode,
    /// `None` in fixed-size mode). Subtrees and elements guaranteed smaller than this are skipped.
    pub min_height_dbu: Option<f64>,
    /// Optional default physical height in world DBU for `TEXT` elements without explicit `MAG`.
    pub default_text_height_dbu: Option<f64>,
    /// Visible layers whose style specifies a fixed screen-pixel `text.size` (`unit: "px"`).
    /// Non-`MAG` texts on these layers bypass `min_height_dbu` pruning.
    pub fixed_px_layers: Vec<Layer>,
    /// Per-layer physical default text heights in world DBU for visible layers whose style
    /// specifies an explicit `text.size` in `um`.
    pub layer_default_height_dbu: Vec<(Layer, f64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewportTextStep {
    pub owner: u32,
    pub child: u32,
    pub element: u64,
    pub place_seq: Option<u64>,
    pub flatten_copy: Option<u64>,
    pub col: Option<u16>,
    pub row: Option<u16>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewportTextItem {
    pub root: usize,
    pub node: u32,
    pub ordinal: u64,
    pub layer: Layer,
    pub text: String,
    pub local: [i32; 2],
    pub world: [f64; 2],
    /// Column-major affine matrix `[a, b, c, d, tx, ty]` placing `local` into world DBU.
    pub matrix: [f64; 6],
    pub attrs: Option<TextAttrs>,
    pub path: Vec<ViewportTextStep>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewportTextReply {
    pub items: Vec<ViewportTextItem>,
    pub truncated: bool,
}

/// Read-only scene source for OS-free `query_viewport_texts`.
pub trait ViewportTextSource {
    fn graph(&self) -> &Graph;
    fn cells(&self) -> &[CellInfo];
    fn segment(&self, hash: Hash) -> Option<&Segment>;
    fn load_raw_bytes(
        &self,
        hash: Hash,
        len: u64,
        page: Option<(u32, usize)>,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>>;
    fn load_provenance(&self, node: u32) -> Result<Option<DefaultProvenance>>;
    fn companion(&self, _node: u32, _page: u32) -> Option<&[Placement]> {
        None
    }
    fn read_chunk_edges(
        &self,
        _chunk: &Chunk,
        _cancel: &AtomicBool,
    ) -> Result<Option<Vec<Placement>>> {
        Ok(None)
    }
}

#[derive(Clone)]
struct DecodedText {
    own_ordinal: u64,
    layer: Layer,
    local: [i32; 2],
    text: String,
    attrs: Option<TextAttrs>,
}

const IDENT: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[inline]
fn apply(m: [f64; 6], x: f64, y: f64) -> [f64; 2] {
    [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
}

#[inline]
fn mul(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

fn cos_sin_deg(deg: f64) -> (f64, f64) {
    let norm = deg.rem_euclid(360.0);
    if (norm - 0.0).abs() < 1e-12 || (norm - 360.0).abs() < 1e-12 {
        (1.0, 0.0)
    } else if (norm - 90.0).abs() < 1e-12 {
        (0.0, 1.0)
    } else if (norm - 180.0).abs() < 1e-12 {
        (-1.0, 0.0)
    } else if (norm - 270.0).abs() < 1e-12 {
        (0.0, -1.0)
    } else {
        let rad = deg.to_radians();
        (rad.cos(), rad.sin())
    }
}

fn compose_ref(
    parent: [f64; 6],
    origin: [i32; 2],
    t: Transform,
    dc: [f64; 2],
    dr: [f64; 2],
    col: u16,
    row: u16,
) -> [f64; 6] {
    let tx = f64::from(origin[0]) + f64::from(col) * dc[0] + f64::from(row) * dr[0];
    let ty = f64::from(origin[1]) + f64::from(col) * dc[1] + f64::from(row) * dr[1];
    let mag = t.mag.and_then(real8_f64).filter(|&v| v > 0.0).unwrap_or(1.0);
    let deg = t.angle.and_then(real8_f64).unwrap_or(0.0);
    let ry = if (t.flags & 0x8000) != 0 { -1.0 } else { 1.0 };
    let (c, s) = cos_sin_deg(deg);
    let abs_mag = (t.flags & 0x0004) != 0;
    let abs_angle = (t.flags & 0x0002) != 0;
    if !abs_mag && !abs_angle {
        let local = [mag * c, mag * s, -mag * s * ry, mag * c * ry, tx, ty];
        return mul(parent, local);
    }
    let [wx, wy] = apply(parent, tx, ty);
    let p_scale = parent[0].hypot(parent[1]);
    let p_det = parent[0] * parent[3] - parent[1] * parent[2];
    let out_ry = if p_det < 0.0 { -ry } else { ry };
    let out_mag = if abs_mag { mag } else { p_scale * mag };
    let out_deg = if abs_angle {
        deg
    } else {
        let p_deg = parent[1].atan2(parent[0]).to_degrees();
        if p_det < 0.0 { p_deg - deg } else { p_deg + deg }
    };
    let (oc, os) = cos_sin_deg(out_deg);
    [out_mag * oc, out_mag * os, -out_mag * os * out_ry, out_mag * oc * out_ry, wx, wy]
}

fn xbox(m: [f64; 6], b: Bounds) -> [f64; 4] {
    let x0 = b.min[0] as f64;
    let y0 = b.min[1] as f64;
    let x1 = b.max[0] as f64;
    let y1 = b.max[1] as f64;
    let p0 = apply(m, x0, y0);
    let p1 = apply(m, x1, y0);
    let p2 = apply(m, x0, y1);
    let p3 = apply(m, x1, y1);
    [
        p0[0].min(p1[0]).min(p2[0]).min(p3[0]),
        p0[1].min(p1[1]).min(p2[1]).min(p3[1]),
        p0[0].max(p1[0]).max(p2[0]).max(p3[0]),
        p0[1].max(p1[1]).max(p2[1]).max(p3[1]),
    ]
}

#[inline]
fn overlaps_window(box4: [f64; 4], w: [f64; 4]) -> bool {
    box4[0] <= w[2] && box4[2] >= w[0] && box4[1] <= w[3] && box4[3] >= w[1]
}

fn extent_overlaps_window(extent: Extent, m: [f64; 6], w: [f64; 4]) -> bool {
    match extent {
        Extent::Empty => false,
        Extent::Unknown => true,
        Extent::Known(b) => overlaps_window(xbox(m, b), w),
    }
}

fn solve_lattice(
    cols: u16,
    rows: u16,
    dcx: f64,
    dcy: f64,
    drx: f64,
    dry: f64,
    q: [f64; 4],
) -> (i64, i64, i64, i64) {
    let eps = 1e-9;
    let mut i0 = 0i64;
    let mut i1 = i64::from(cols) - 1;
    let mut j0 = 0i64;
    let mut j1 = i64::from(rows) - 1;
    let det = dcx * dry - drx * dcy;
    let corners = [[q[0], q[1]], [q[2], q[1]], [q[0], q[3]], [q[2], q[3]]];
    if det.abs() > 1e-12 {
        let mut min_i = f64::INFINITY;
        let mut max_i = f64::NEG_INFINITY;
        let mut min_j = f64::INFINITY;
        let mut max_j = f64::NEG_INFINITY;
        for [x, y] in corners {
            let iv = (x * dry - y * drx) / det;
            let jv = (dcx * y - dcy * x) / det;
            min_i = min_i.min(iv);
            max_i = max_i.max(iv);
            min_j = min_j.min(jv);
            max_j = max_j.max(jv);
        }
        i0 = i0.max((min_i - eps).ceil() as i64);
        i1 = i1.min((max_i + eps).floor() as i64);
        j0 = j0.max((min_j - eps).ceil() as i64);
        j1 = j1.min((max_j + eps).floor() as i64);
    } else {
        let along = |dx: f64, dy: f64, n: u16| -> (i64, i64) {
            let l2 = dx * dx + dy * dy;
            if l2 == 0.0 {
                return (0, i64::from(n) - 1);
            }
            let mut mn = f64::INFINITY;
            let mut mx = f64::NEG_INFINITY;
            for [x, y] in corners {
                let tv = (x * dx + y * dy) / l2;
                mn = mn.min(tv);
                mx = mx.max(tv);
            }
            (0i64.max((mn - eps).ceil() as i64), (i64::from(n) - 1).min((mx + eps).floor() as i64))
        };
        if rows == 1 {
            (i0, i1) = along(dcx, dcy, cols);
        }
        if cols == 1 {
            (j0, j1) = along(drx, dry, rows);
        }
    }
    (i0, i1, j0, j1)
}

type VfMap<'a> = &'a dyn Fn(u64) -> Option<(u64, u32, u64)>;

struct QueueNode {
    root_idx: usize,
    node: u32,
    m: [f64; 6],
    depth: usize,
    path: Vec<ViewportTextStep>,
}

struct TextQuery<'s> {
    source: &'s dyn ViewportTextSource,
    standalone_gds: bool,
    filter: ObjectFilter,
    max_depth: Option<u32>,
    window: [f64; 4],
    layers: BTreeSet<Layer>,
    limit: usize,
    dbu_um: f64,
    min_height_dbu: Option<f64>,
    default_text_height_dbu: f64,
    fixed_px_layers: BTreeSet<Layer>,
    layer_default_height_dbu: BTreeMap<Layer, f64>,
    cancel: &'s AtomicBool,
    visits: usize,
    enqueued: usize,
    queued_path_steps: usize,
    page_scans: usize,
    page_cache: BTreeMap<(Hash, usize), Arc<[DecodedText]>>,
    page_cache_order: VecDeque<(Hash, usize)>,
    provenance_cache: BTreeMap<u32, Option<DefaultProvenance>>,
    queue: VecDeque<QueueNode>,
    out: Vec<ViewportTextItem>,
    truncated: bool,
    enqueue_capped: bool,
    stop_consuming: bool,
}

impl TextQuery<'_> {
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) { Err(Error::Stale) } else { Ok(()) }
    }

    /// O(1) conservative check: returns true only when every text in `cell`'s entire subtree
    /// is guaranteed strictly shorter than `min_height_dbu` at `parent_scale`.
    /// Never prunes subtrees containing `abs_mag` text or `abs_mag` placements.
    fn subtree_below_min_height(&self, cell: &CellInfo, parent_scale: f64) -> bool {
        let Some(min_h) = self.min_height_dbu else {
            return false;
        };
        if !min_h.is_finite() || min_h <= 0.0 || cell.has_abs_mag_text {
            return false;
        }
        if !parent_scale.is_finite() || parent_scale <= 0.0 {
            return false;
        }
        let max_mag_dbu = if cell.max_text_mag_um > 0.0 {
            let base = if self.dbu_um > 0.0 {
                f64::from(cell.max_text_mag_um) / self.dbu_um
            } else {
                f64::from(cell.max_text_mag_um)
            };
            base * parent_scale
        } else {
            0.0
        };
        let max_default_dbu = if cell.has_default_text {
            if !self.fixed_px_layers.is_empty()
                && cell.layers.iter().any(|l| self.fixed_px_layers.contains(l))
            {
                return false;
            }
            let layer_default = cell
                .layers
                .iter()
                .filter(|l| self.layers.contains(l))
                .map(|l| {
                    self.layer_default_height_dbu
                        .get(l)
                        .copied()
                        .unwrap_or(self.default_text_height_dbu)
                })
                .fold(0.0_f64, f64::max);
            let base_default =
                if layer_default > 0.0 { layer_default } else { self.default_text_height_dbu };
            let scale_mult = if cell.max_default_text_scale > 0.0 {
                f64::from(cell.max_default_text_scale)
            } else {
                1.0
            };
            base_default * scale_mult * parent_scale
        } else {
            0.0
        };
        let upper = max_mag_dbu.max(max_default_dbu);
        upper < min_h * 0.999
    }

    /// Exact per-element physical height check matching frontend `resolveTextRenderSpec`.
    fn text_below_min_height(
        &self,
        layer: Layer,
        attrs: Option<&TextAttrs>,
        parent_scale: f64,
    ) -> bool {
        let Some(min_h) = self.min_height_dbu else {
            return false;
        };
        if !min_h.is_finite() || min_h <= 0.0 {
            return false;
        }
        let height_dbu = if let Some(a) = attrs
            && let Some(mag_um) = a.mag
            && mag_um.is_finite()
            && mag_um > 0.0
        {
            let base = if self.dbu_um > 0.0 { mag_um / self.dbu_um } else { mag_um };
            if a.abs_mag { base } else { base * parent_scale }
        } else {
            if self.fixed_px_layers.contains(&layer) {
                return false;
            }
            let layer_default = self
                .layer_default_height_dbu
                .get(&layer)
                .copied()
                .unwrap_or(self.default_text_height_dbu);
            layer_default * parent_scale
        };
        height_dbu < min_h
    }

    fn is_pin(&mut self, node: u32, gds_ordinal: u64) -> Result<bool> {
        if self.standalone_gds || self.filter.pins {
            return Ok(false);
        }
        if !self.provenance_cache.contains_key(&node) {
            let loaded = self.source.load_provenance(node)?;
            self.provenance_cache.insert(node, loaded);
        }
        let Some(Some(prov)) = self.provenance_cache.get(&node) else {
            return Ok(false);
        };
        Ok(prov
            .origins(gds_ordinal)
            .is_some_and(|o| matches!(o.kind, OriginKind::RenderPin { .. })))
    }

    fn decode_page_texts(
        &mut self,
        node: u32,
        seg_hash: Hash,
        page_idx: usize,
    ) -> Result<Arc<[DecodedText]>> {
        let key = (seg_hash, page_idx);
        if let Some(cached) = self.page_cache.get(&key) {
            return Ok(Arc::clone(cached));
        }
        self.check()?;
        let seg = self.source.segment(seg_hash).ok_or(Error::Stale)?;
        let entry = seg.directory().get(page_idx).ok_or(Error::Stale)?;
        let page_bytes = self.source.load_raw_bytes(
            entry.hash,
            u64::from(entry.byte_length),
            Some((node, page_idx)),
            self.cancel,
        )?;
        let opened = seg.open_page(page_idx, &page_bytes)?;
        let mut rows = Vec::new();
        for elem in opened.elements() {
            let elem = elem?;
            let Some(layer) = elem.layer else {
                continue;
            };
            if !self.layers.contains(&layer) {
                continue;
            }
            match elem.data {
                ElementData::Compact(CompactElement::Text { origin, text, .. }) => {
                    rows.push(DecodedText {
                        own_ordinal: elem.ordinal,
                        layer,
                        local: origin,
                        text: String::from_utf8_lossy(text).into_owned(),
                        attrs: None,
                    });
                }
                ElementData::Raw(raw_bytes) => {
                    if let Ok(parsed) = raw::parse(raw_bytes, || Ok(()))
                        && parsed.kind == K::Text
                        && let (Some(text), Some(origin)) = (parsed.text, parsed.points().next())
                    {
                        rows.push(DecodedText {
                            own_ordinal: elem.ordinal,
                            layer,
                            local: origin,
                            text: String::from_utf8_lossy(text).into_owned(),
                            attrs: parsed.text_attrs,
                        });
                    }
                }
                ElementData::External { hash, length } => {
                    if let Ok(raw_bytes) = self.source.load_raw_bytes(hash, length, None, self.cancel)
                        && let Ok(parsed) = raw::parse(&raw_bytes, || Ok(()))
                        && parsed.kind == K::Text
                        && let (Some(text), Some(origin)) = (parsed.text, parsed.points().next())
                    {
                        rows.push(DecodedText {
                            own_ordinal: elem.ordinal,
                            layer,
                            local: origin,
                            text: String::from_utf8_lossy(text).into_owned(),
                            attrs: parsed.text_attrs,
                        });
                    }
                }
                _ => {}
            }
        }
        let arc: Arc<[DecodedText]> = rows.into();
        if self.page_cache.len() >= MAX_PAGE_CACHE_ENTRIES
            && let Some(evicted) = self.page_cache_order.pop_front()
        {
            self.page_cache.remove(&evicted);
        }
        self.page_cache_order.push_back(key);
        self.page_cache.insert(key, Arc::clone(&arc));
        Ok(arc)
    }

    #[expect(clippy::too_many_arguments, reason = "internal page text emitter")]
    fn emit_own_pages(
        &mut self,
        root_idx: usize,
        host_node: u32,
        src_node: u32,
        host_m: [f64; 6],
        rel_m: Option<[f64; 6]>,
        path: &[ViewportTextStep],
        vf_map: Option<VfMap<'_>>,
    ) -> Result<()> {
        let Some(seg_hash) = self.source.graph().node(src_node).and_then(|n| n.segment) else {
            return Ok(());
        };
        let Some(seg) = self.source.segment(seg_hash) else {
            return Ok(());
        };
        let cull_m = rel_m.map_or(host_m, |rm| mul(host_m, rm));
        let dir_len = seg.directory().len();
        for page_idx in 0..dir_len {
            if self.stop_consuming {
                return Ok(());
            }
            self.check()?;
            let entry = &seg.directory()[page_idx];
            let mut candidate = false;
            for lb in &entry.layer_bounds {
                if self.layers.contains(&lb.layer)
                    && (entry.uncullable || overlaps_window(xbox(cull_m, lb.bounds), self.window))
                {
                    candidate = true;
                    break;
                }
            }
            if !candidate {
                continue;
            }
            self.page_scans += 1;
            if self.page_scans > MAX_PAGE_SCANS {
                self.truncated = true;
                self.stop_consuming = true;
                return Ok(());
            }
            let decoded = self.decode_page_texts(src_node, seg_hash, page_idx)?;
            let parent_scale = host_m[0].hypot(host_m[1]);
            for row in decoded.iter() {
                if self.text_below_min_height(row.layer, row.attrs.as_ref(), parent_scale) {
                    continue;
                }
                // Virtual Flatten transforms only the donor text anchor into host space;
                // the text pose follows `host_m` (matching physical flatten & GDS export).
                let (local_pt, [wx, wy]) = if let Some(rm) = rel_m {
                    let [hx, hy] = apply(rm, f64::from(row.local[0]), f64::from(row.local[1]));
                    ([hx.round() as i32, hy.round() as i32], apply(host_m, hx, hy))
                } else {
                    (row.local, apply(host_m, f64::from(row.local[0]), f64::from(row.local[1])))
                };
                if wx < self.window[0]
                    || wx > self.window[2]
                    || wy < self.window[1]
                    || wy > self.window[3]
                {
                    continue;
                }
                let (report_ord, prov_node, prov_ord) = if let Some(map_fn) = vf_map {
                    let Some(mapped) = map_fn(row.own_ordinal) else {
                        continue;
                    };
                    mapped
                } else {
                    let gds = self.source.graph().own_to_gds_ordinal(src_node, row.own_ordinal);
                    (gds, src_node, gds)
                };
                if self.is_pin(prov_node, prov_ord)? {
                    continue;
                }
                if self.out.len() >= self.limit {
                    self.truncated = true;
                    self.stop_consuming = true;
                    return Ok(());
                }
                self.out.push(ViewportTextItem {
                    root: root_idx,
                    node: host_node,
                    ordinal: report_ord,
                    layer: row.layer,
                    text: row.text.clone(),
                    local: local_pt,
                    world: [wx, wy],
                    matrix: host_m,
                    attrs: row.attrs,
                    path: path.to_vec(),
                });
            }
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "internal virtual-flatten text emitter")]
    fn emit_virtual_spans(
        &mut self,
        root_idx: usize,
        host_node: u32,
        owner: u32,
        host_m: [f64; 6],
        rel_m: [f64; 6],
        path: &[ViewportTextStep],
        chain: &[(u64, &[u64])],
        vf_depth: usize,
    ) -> Result<()> {
        if self.stop_consuming {
            return Ok(());
        }
        if vf_depth >= MAX_VF_DEPTH {
            self.truncated = true;
            return Ok(());
        }
        let spans = self.source.graph().virtual_flattens(owner);
        for span in spans {
            self.check()?;
            if self.stop_consuming {
                return Ok(());
            }
            let Some(donor_cell) = self.source.cells().get(span.donor as usize) else {
                continue;
            };
            let host_scale = host_m[0].hypot(host_m[1]);
            if !donor_cell.has_subtree_text
                || !donor_cell.layers.iter().any(|l| self.layers.contains(l))
                || self.subtree_below_min_height(donor_cell, host_scale)
            {
                continue;
            }
            let [a, b, c, d] = d4_matrix(span.orient);
            let span_m = [
                f64::from(a),
                f64::from(c),
                f64::from(b),
                f64::from(d),
                span.offset_dbu[0] as f64,
                span.offset_dbu[1] as f64,
            ];
            let next_rel_m = mul(rel_m, span_m);
            let dm = mul(host_m, next_rel_m);
            if !extent_overlaps_window(donor_cell.own, dm, self.window)
                && !extent_overlaps_window(donor_cell.extent, dm, self.window)
            {
                continue;
            }
            let mut next_chain = chain.to_vec();
            next_chain.push((span.first, span.skipped_donor.as_slice()));
            let graph = self.source.graph();
            let donor = span.donor;
            let mapper = |donor_own: u64| -> Option<(u64, u32, u64)> {
                let donor_gds = graph.own_to_gds_ordinal(donor, donor_own);
                let mut cur = donor_gds;
                for &(first, skipped) in next_chain.iter().rev() {
                    if skipped.binary_search(&cur).is_ok() {
                        return None;
                    }
                    let before = skipped.partition_point(|&s| s < cur) as u64;
                    cur = first.checked_add(cur.checked_sub(before)?)?;
                }
                Some((cur, donor, donor_gds))
            };
            if donor_cell.has_own_text {
                self.emit_own_pages(
                    root_idx,
                    host_node,
                    donor,
                    host_m,
                    Some(next_rel_m),
                    path,
                    Some(&mapper),
                )?;
            }
            if !self.source.graph().virtual_flattens(donor).is_empty() && !self.stop_consuming {
                self.emit_virtual_spans(
                    root_idx,
                    host_node,
                    donor,
                    host_m,
                    next_rel_m,
                    path,
                    &next_chain,
                    vf_depth + 1,
                )?;
            }
        }
        Ok(())
    }

    fn child_display(&self, child: u32) -> CellDisplay {
        if !self.standalone_gds
            && self.source.graph().node(child).is_some_and(|n| n.external.is_some())
        {
            self.filter.external_gds
        } else {
            self.filter.cells
        }
    }

    fn enqueue_child(
        &mut self,
        root_idx: usize,
        child: u32,
        cm: [f64; 6],
        child_depth: usize,
        parent_path: &[ViewportTextStep],
        step: ViewportTextStep,
    ) {
        if self.stop_consuming || self.enqueue_capped {
            return;
        }
        if child_depth > MAX_HIERARCHY_DEPTH {
            self.truncated = true;
            return;
        }
        let next_steps = parent_path.len().saturating_add(1);
        if self.enqueued >= MAX_VISIT_BUDGET
            || self.queued_path_steps.saturating_add(next_steps) > MAX_PATH_STEP_BUDGET
        {
            self.truncated = true;
            self.enqueue_capped = true;
            return;
        }
        let mut next_path = Vec::with_capacity(next_steps);
        next_path.extend_from_slice(parent_path);
        next_path.push(step);
        self.enqueued += 1;
        self.queued_path_steps = self.queued_path_steps.saturating_add(next_steps);
        self.queue.push_back(QueueNode {
            root_idx,
            node: child,
            m: cm,
            depth: child_depth,
            path: next_path,
        });
    }

    fn enqueue_placement(
        &mut self,
        root_idx: usize,
        owner: u32,
        m: [f64; 6],
        edge: &Placement,
        depth: usize,
        path: &[ViewportTextStep],
    ) -> Result<()> {
        if self.stop_consuming || self.enqueue_capped {
            return Ok(());
        }
        let child = edge.child;
        let Some(child_cell) = self.source.cells().get(child as usize) else {
            return Ok(());
        };
        if !child_cell.has_subtree_text
            || !child_cell.layers.iter().any(|l| self.layers.contains(l))
        {
            return Ok(());
        }
        let child_disp = self.child_display(child);
        let child_depth = u32::try_from(depth + 1).unwrap_or(u32::MAX);
        if resolve_cell_action(child_depth, self.max_depth, child_disp) != CellAction::Expand {
            return Ok(());
        }
        let PlacementElements::Reference { element, .. } = edge.elements else {
            return Ok(());
        };
        let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
            return Ok(());
        };
        let flatten_copy = match edge.origin {
            PlacementOrigin::FlattenCopy(c) => Some(c),
            _ => None,
        };
        let Some(a) = array else {
            let cm = compose_ref(m, origin, transform, [0.0, 0.0], [0.0, 0.0], 0, 0);
            if self.subtree_below_min_height(child_cell, cm[0].hypot(cm[1])) {
                return Ok(());
            }
            if !extent_overlaps_window(child_cell.extent, cm, self.window) {
                return Ok(());
            }
            self.enqueue_child(
                root_idx,
                child,
                cm,
                depth + 1,
                path,
                ViewportTextStep {
                    owner,
                    child,
                    element,
                    place_seq: edge.place_seq,
                    flatten_copy,
                    col: None,
                    row: None,
                },
            );
            return Ok(());
        };
        if a.columns == 0 || a.rows == 0 {
            return Ok(());
        }
        let dc = [
            (f64::from(a.points[1][0]) - f64::from(origin[0])) / f64::from(a.columns),
            (f64::from(a.points[1][1]) - f64::from(origin[1])) / f64::from(a.columns),
        ];
        let dr = [
            (f64::from(a.points[2][0]) - f64::from(origin[0])) / f64::from(a.rows),
            (f64::from(a.points[2][1]) - f64::from(origin[1])) / f64::from(a.rows),
        ];
        let m0 = compose_ref(m, origin, transform, dc, dr, 0, 0);
        // Every member of an AREF shares the same linear scale (`m0[0].hypot(m0[1])`),
        // so O(1) height pruning rejects the whole array before solving the lattice.
        if self.subtree_below_min_height(child_cell, m0[0].hypot(m0[1])) {
            return Ok(());
        }
        let (i0, i1, j0, j1) = match child_cell.extent {
            Extent::Empty => return Ok(()),
            Extent::Unknown => (0, i64::from(a.columns) - 1, 0, i64::from(a.rows) - 1),
            Extent::Known(cb) => {
                let ew = xbox(m0, cb);
                let wdcx = m[0] * dc[0] + m[2] * dc[1];
                let wdcy = m[1] * dc[0] + m[3] * dc[1];
                let wdrx = m[0] * dr[0] + m[2] * dr[1];
                let wdry = m[1] * dr[0] + m[3] * dr[1];
                let q = [
                    self.window[0] - ew[2],
                    self.window[1] - ew[3],
                    self.window[2] - ew[0],
                    self.window[3] - ew[1],
                ];
                solve_lattice(a.columns, a.rows, wdcx, wdcy, wdrx, wdry, q)
            }
        };
        if i0 > i1 || j0 > j1 {
            return Ok(());
        }
        let mut iter_checks = 0usize;
        for j in j0..=j1 {
            for i in i0..=i1 {
                if self.stop_consuming || self.enqueue_capped {
                    return Ok(());
                }
                iter_checks += 1;
                if (iter_checks & 0x3ff) == 0 {
                    self.check()?;
                }
                let col = i as u16;
                let row = j as u16;
                let cm = compose_ref(m, origin, transform, dc, dr, col, row);
                if !extent_overlaps_window(child_cell.extent, cm, self.window) {
                    continue;
                }
                self.enqueue_child(
                    root_idx,
                    child,
                    cm,
                    depth + 1,
                    path,
                    ViewportTextStep {
                        owner,
                        child,
                        element,
                        place_seq: edge.place_seq,
                        flatten_copy,
                        col: Some(col),
                        row: Some(row),
                    },
                );
            }
        }
        Ok(())
    }

    /// Shallow-first (BFS) traversal: emits all texts at depth `d` before visiting depth `d + 1`,
    /// preserving top-level and major module labels even when deep subtrees have massive label counts.
    fn run_bfs(&mut self) -> Result<()> {
        while let Some(item) = self.queue.pop_front() {
            self.check()?;
            if self.stop_consuming {
                break;
            }
            if item.depth > MAX_HIERARCHY_DEPTH {
                self.truncated = true;
                continue;
            }
            self.visits += 1;
            if self.visits > MAX_VISIT_BUDGET {
                self.truncated = true;
                self.stop_consuming = true;
                break;
            }
            let Some(cell) = self.source.cells().get(item.node as usize) else {
                continue;
            };
            let parent_scale = item.m[0].hypot(item.m[1]);
            if !cell.has_subtree_text
                || !cell.layers.iter().any(|l| self.layers.contains(l))
                || self.subtree_below_min_height(cell, parent_scale)
            {
                continue;
            }
            if !extent_overlaps_window(cell.extent, item.m, self.window) {
                continue;
            }
            if item.depth == 0
                && resolve_cell_action(0, self.max_depth, CellDisplay::Full) != CellAction::Expand
            {
                continue;
            }
            if cell.has_own_text {
                self.emit_own_pages(
                    item.root_idx,
                    item.node,
                    item.node,
                    item.m,
                    None,
                    &item.path,
                    None,
                )?;
            }
            if !self.source.graph().virtual_flattens(item.node).is_empty() && !self.stop_consuming {
                self.emit_virtual_spans(
                    item.root_idx,
                    item.node,
                    item.node,
                    item.m,
                    IDENT,
                    &item.path,
                    &[],
                    0,
                )?;
            }
            if self.stop_consuming || self.enqueue_capped || !cell.has_children {
                continue;
            }
            for page in self.source.graph().reference_pages(item.node).ok_or(Error::Stale)? {
                self.check()?;
                if self.stop_consuming || self.enqueue_capped {
                    break;
                }
                if let Some(edges) = self.source.companion(item.node, page.page) {
                    for edge in edges {
                        if self.stop_consuming || self.enqueue_capped {
                            break;
                        }
                        self.enqueue_placement(
                            item.root_idx,
                            item.node,
                            item.m,
                            edge,
                            item.depth,
                            &item.path,
                        )?;
                    }
                }
            }
            if let Some(edges) = self.source.graph().placements(item.node) {
                for edge in edges {
                    if self.stop_consuming || self.enqueue_capped {
                        break;
                    }
                    self.enqueue_placement(
                        item.root_idx,
                        item.node,
                        item.m,
                        edge,
                        item.depth,
                        &item.path,
                    )?;
                }
            }
            if !cell.chunks.is_empty() && !self.stop_consuming && !self.enqueue_capped {
                for chunk in &cell.chunks {
                    self.check()?;
                    if self.stop_consuming || self.enqueue_capped {
                        break;
                    }
                    if !chunk.children.iter().any(|&c| {
                        self.source.cells().get(c as usize).is_some_and(|cc| {
                            cc.has_subtree_text && cc.layers.iter().any(|l| self.layers.contains(l))
                        })
                    }) {
                        continue;
                    }
                    if !extent_overlaps_window(chunk.extent, item.m, self.window) {
                        continue;
                    }
                    let Some(edges) = self.source.read_chunk_edges(chunk, self.cancel)? else {
                        break;
                    };
                    for edge in &edges {
                        if self.stop_consuming || self.enqueue_capped {
                            break;
                        }
                        self.enqueue_placement(
                            item.root_idx,
                            item.node,
                            item.m,
                            edge,
                            item.depth,
                            &item.path,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Execute a viewport text query over any `ViewportTextSource` (native file/spilled/packed or Wasm).
pub fn query_viewport_texts(
    source: &dyn ViewportTextSource,
    req: &ViewportTextRequest,
    dbu_um: f64,
    cancel: &AtomicBool,
) -> Result<ViewportTextReply> {
    let graph = source.graph();
    let standalone_gds = is_standalone_gds(graph);
    let filter = req.object_filter.normalize_for_standalone_gds(standalone_gds);
    let limit = req.limit.min(HARD_LIMIT);
    if !filter.text || req.layers.is_empty() || limit == 0 {
        return Ok(ViewportTextReply::default());
    }
    let window = [
        req.window.min[0] as f64,
        req.window.min[1] as f64,
        req.window.max[0] as f64,
        req.window.max[1] as f64,
    ];
    let min_height_dbu = req.min_height_dbu.filter(|v| v.is_finite() && *v > 0.0);
    let default_text_height_dbu = req
        .default_text_height_dbu
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or_else(|| if dbu_um > 0.0 { 1.0 / dbu_um } else { 1.0 });
    let fixed_px_layers: BTreeSet<Layer> = req.fixed_px_layers.iter().copied().collect();
    let mut layer_default_height_dbu = BTreeMap::new();
    for &(layer, h) in &req.layer_default_height_dbu {
        if h.is_finite() && h > 0.0 {
            layer_default_height_dbu.insert(layer, h);
        }
    }
    let mut q = TextQuery {
        source,
        standalone_gds,
        filter,
        max_depth: req.max_depth,
        window,
        layers: req.layers.iter().copied().collect(),
        limit,
        dbu_um: if dbu_um.is_finite() && dbu_um > 0.0 { dbu_um } else { 0.0 },
        min_height_dbu,
        default_text_height_dbu,
        fixed_px_layers,
        layer_default_height_dbu,
        cancel,
        visits: 0,
        enqueued: 0,
        queued_path_steps: 0,
        page_scans: 0,
        page_cache: BTreeMap::new(),
        page_cache_order: VecDeque::new(),
        provenance_cache: BTreeMap::new(),
        queue: VecDeque::new(),
        out: Vec::new(),
        truncated: false,
        enqueue_capped: false,
        stop_consuming: false,
    };
    if let Some(root_node) = req.root {
        let root_idx = graph.roots().iter().position(|&r| r == root_node).unwrap_or(0);
        q.enqueued += 1;
        q.queue.push_back(QueueNode {
            root_idx,
            node: root_node,
            m: IDENT,
            depth: 0,
            path: Vec::new(),
        });
    } else {
        for (root_idx, &root_node) in graph.roots().iter().enumerate() {
            q.enqueued += 1;
            q.queue.push_back(QueueNode {
                root_idx,
                node: root_node,
                m: IDENT,
                depth: 0,
                path: Vec::new(),
            });
        }
    }
    q.run_bfs()?;
    Ok(ViewportTextReply { items: q.out, truncated: q.truncated })
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_record::graph::{ArrayReference, GraphBuilder, NodeDraft};

    struct MockSource {
        graph: Graph,
        cells: Vec<CellInfo>,
    }

    impl ViewportTextSource for MockSource {
        fn graph(&self) -> &Graph {
            &self.graph
        }
        fn cells(&self) -> &[CellInfo] {
            &self.cells
        }
        fn segment(&self, _hash: Hash) -> Option<&Segment> {
            None
        }
        fn load_raw_bytes(
            &self,
            _hash: Hash,
            _len: u64,
            _page: Option<(u32, usize)>,
            _cancel: &AtomicBool,
        ) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }
        fn load_provenance(&self, _node: u32) -> Result<Option<DefaultProvenance>> {
            Ok(None)
        }
    }

    #[test]
    fn deep_aref_queue_caps_path_steps_and_sets_truncated() {
        let layer = Layer(1, 0);
        let depth = 50usize;
        let mut builder = GraphBuilder::new(usize::MAX);
        let mut cells = vec![CellInfo::default()];
        let extent = Extent::Known(Bounds { min: [0, 0], max: [10_000, 10_000] });
        for i in 0..=depth {
            builder
                .add_node(NodeDraft {
                    name: format!("N{i}").into_bytes(),
                    local_extent: extent,
                    local_layers: vec![layer],
                    ..Default::default()
                })
                .unwrap();
            let mut info = CellInfo::default();
            info.own = extent;
            info.extent = extent;
            info.reachable = true;
            info.has_subtree_text = true;
            info.has_children = i < depth;
            info.layers.insert(layer);
            cells.push(info);
        }
        for i in 1..depth {
            builder
                .place(
                    i as u32,
                    Placement {
                        child: (i + 1) as u32,
                        elements: PlacementElements::Reference { element: 0, page: 0 },
                        origin: PlacementOrigin::External,
                        position: None,
                        place_seq: None,
                        extent,
                        transform: PlacementTransform::Gds {
                            origin: [0, 0],
                            transform: Transform::default(),
                            array: None,
                        },
                    },
                )
                .unwrap();
        }
        // At depth 50, a 105x100 AREF (= 10,500 placements) needs 10,500 * 50 = 525,000 path steps,
        // tripping MAX_PATH_STEP_BUDGET (500,000) well below MAX_VISIT_BUDGET (250,000).
        builder
            .place(
                depth as u32,
                Placement {
                    child: (depth + 1) as u32,
                    elements: PlacementElements::Reference { element: 0, page: 0 },
                    origin: PlacementOrigin::External,
                    position: None,
                    place_seq: None,
                    extent,
                    transform: PlacementTransform::Gds {
                        origin: [0, 0],
                        transform: Transform::default(),
                        array: Some(ArrayReference {
                            columns: 105,
                            rows: 100,
                            points: [[0, 0], [1_050, 0], [0, 1_000]],
                        }),
                    },
                },
            )
            .unwrap();
        builder.commit_root(1).unwrap();
        let graph = builder.finish().unwrap().0;
        let src = MockSource { graph, cells };
        let req = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-100, -100], max: [20_000, 20_000] },
            layers: vec![layer],
            object_filter: ObjectFilter::default(),
            limit: 100,
            min_height_dbu: None,
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let cancel = AtomicBool::new(false);
        let reply = query_viewport_texts(&src, &req, 0.001, &cancel).unwrap();
        assert!(reply.truncated, "deep AREF must hit MAX_PATH_STEP_BUDGET and mark truncated");
    }
}
