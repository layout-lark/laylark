//! Lightweight viewport-visible TEXT query for desktop RGBA overlay rendering.
//!
//! Uses `CellInfo::has_subtree_text` O(1) pruning, supports `Source::File`,
//! `Source::Packed`, `Source::Spilled`, and `Virtual Flatten`, and honors
//! `ObjectFilter`, `max_depth`, enabled/visible layers, result limits, and cancellation.
use super::*;
use laylark_gds::record::RecordKind as K;
use laylark_record::{
    CompactElement, ElementData, Transform,
    blob::ReadAt as _,
    graph::{
        Extent, PlacementElements, PlacementOrigin, PlacementTransform, d4_matrix,
    },
    prov::{DefaultProvenance, OriginKind},
};
use laylark_view::{
    query::{CellAction, CellDisplay, ObjectFilter, resolve_cell_action},
    vector::{TextAttrs, raw},
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::planner::real8_f64;

const MAX_VISIT_BUDGET: usize = 250_000;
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

pub type TextSnapshot = Box<
    dyn FnOnce(&ViewportTextRequest, &AtomicBool) -> io::Result<ViewportTextReply> + Send,
>;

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

struct QueueNode {
    root_idx: usize,
    node: u32,
    m: [f64; 6],
    depth: usize,
    path: Vec<ViewportTextStep>,
}

struct TextQuery<'s> {
    scene: &'s Shared<'s>,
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

impl<'s> TextQuery<'s> {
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
    fn text_below_min_height(&self, layer: Layer, attrs: Option<&TextAttrs>, parent_scale: f64) -> bool {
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

    fn load_raw_bytes(&self, h: Hash, len: u64, page: Option<(u32, usize)>) -> Result<Vec<u8>> {
        self.check()?;
        let index = self.scene.index;
        match self.scene.source {
            Source::Packed(src) => {
                let side = Sidecar::open(&src, src.len() as u64)?;
                Ok(index.packed_bytes(&side, h, len)?)
            }
            Source::Spilled(store, blocks, _) => Ok(index.packed_bytes_at(&store, blocks, h, len)?),
            Source::File(file, ..) => {
                if let Some((node, p)) = page {
                    let seg = self
                        .scene
                        .segments
                        .get(&index.structures.get(&node).ok_or(Error::Stale)?.segment)
                        .ok_or(Error::Stale)?;
                    Ok(index.rebuild_gds_page(
                        node,
                        p,
                        seg,
                        &file::LocalReader { file, cancel: Some(self.cancel), abort: None },
                        file,
                    )?)
                } else {
                    let blob = file.get(h)?.ok_or(Error::Stale)?;
                    let mut bytes = vec![0; usize::try_from(len).map_err(|_| Error::Capacity)?];
                    let mut at = 0;
                    while at < bytes.len() {
                        self.check()?;
                        let n = blob.read_at(at as u64, &mut bytes[at..])?;
                        if n == 0 {
                            return Err(Error::Stale);
                        }
                        at += n;
                    }
                    if Hash::of(&bytes) != h {
                        return Err(Error::Stale);
                    }
                    Ok(bytes)
                }
            }
        }
    }

    fn is_pin(&mut self, node: u32, gds_ordinal: u64) -> Result<bool> {
        if self.standalone_gds || self.filter.pins {
            return Ok(false);
        }
        if !self.provenance_cache.contains_key(&node) {
            let loaded = self.load_provenance(node)?;
            self.provenance_cache.insert(node, loaded);
        }
        let Some(Some(prov)) = self.provenance_cache.get(&node) else {
            return Ok(false);
        };
        Ok(prov
            .origins(gds_ordinal)
            .is_some_and(|o| matches!(o.kind, OriginKind::RenderPin { .. })))
    }

    fn load_provenance(&self, node: u32) -> Result<Option<DefaultProvenance>> {
        let Some(&block) = self.scene.index.provenance.get(&node) else {
            return Ok(None);
        };
        let payload = match self.scene.source {
            Source::Packed(src) => {
                let side = Sidecar::open(&src, src.len() as u64)?;
                side.block_bytes(block as usize, src.len() as u64)?
            }
            Source::Spilled(store, blocks, _) => {
                let desc = blocks.get(block as usize).ok_or(Error::Stale)?;
                let len = usize::try_from(desc.length).map_err(|_| Error::Capacity)?;
                let mut buf = vec![0u8; len];
                let mut got = 0usize;
                while got < len {
                    let n = store.read_at(desc.offset + got as u64, &mut buf[got..])?;
                    if n == 0 {
                        return Err(Error::Stale);
                    }
                    got += n;
                }
                buf
            }
            Source::File(..) => return Ok(None),
        };
        let info = self.scene.graph.node(node).ok_or(Error::Stale)?;
        let count = info
            .counts
            .iter()
            .try_fold(0u64, |a, &n| a.checked_add(n))
            .ok_or(Error::Capacity)?;
        Ok(Some(DefaultProvenance::decode(&payload, count)?))
    }

    fn decode_page_texts(&mut self, node: u32, seg_hash: Hash, page_idx: usize) -> Result<Arc<[DecodedText]>> {
        let key = (seg_hash, page_idx);
        if let Some(cached) = self.page_cache.get(&key) {
            return Ok(Arc::clone(cached));
        }
        self.check()?;
        let seg = self.scene.segments.get(&seg_hash).copied().ok_or(Error::Stale)?;
        let entry = seg.directory().get(page_idx).ok_or(Error::Stale)?;
        let page_bytes = self.load_raw_bytes(entry.hash, u64::from(entry.byte_length), Some((node, page_idx)))?;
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
                    if let Ok(raw_bytes) = self.load_raw_bytes(hash, length, None)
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

    fn emit_own_pages(
        &mut self,
        root_idx: usize,
        host_node: u32,
        src_node: u32,
        host_m: [f64; 6],
        rel_m: Option<[f64; 6]>,
        path: &[ViewportTextStep],
        vf_map: Option<&dyn Fn(u64) -> Option<(u64, u32, u64)>>,
    ) -> Result<()> {
        let Some(seg_hash) = self.scene.graph.node(src_node).and_then(|n| n.segment) else {
            return Ok(());
        };
        let Some(seg) = self.scene.segments.get(&seg_hash).copied() else {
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
                    let gds = self.scene.graph.own_to_gds_ordinal(src_node, row.own_ordinal);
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
        let spans = self.scene.graph.virtual_flattens(owner);
        for span in spans {
            self.check()?;
            if self.stop_consuming {
                return Ok(());
            }
            let Some(donor_cell) = self.scene.cells.get(span.donor as usize) else {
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
            let graph = self.scene.graph;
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
            if !self.scene.graph.virtual_flattens(donor).is_empty() && !self.stop_consuming {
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
            && self.scene.graph.node(child).is_some_and(|n| n.external.is_some())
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
        if self.enqueued >= MAX_VISIT_BUDGET {
            self.truncated = true;
            self.enqueue_capped = true;
            return;
        }
        let mut next_path = Vec::with_capacity(parent_path.len() + 1);
        next_path.extend_from_slice(parent_path);
        next_path.push(step);
        self.enqueued += 1;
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
        let Some(child_cell) = self.scene.cells.get(child as usize) else {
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
        // so O(1) height pruning rejects the whole array before solving the lattice!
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
            let Some(cell) = self.scene.cells.get(item.node as usize) else {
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
            if !self.scene.graph.virtual_flattens(item.node).is_empty() && !self.stop_consuming {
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
            if let Source::File(_, payloads, ..) = self.scene.source {
                for page in self.scene.graph.reference_pages(item.node).ok_or(Error::Stale)? {
                    self.check()?;
                    if self.stop_consuming || self.enqueue_capped {
                        break;
                    }
                    let edges =
                        payloads.placements.get(&(item.node, page.page)).ok_or(Error::Stale)?;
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
            if let Some(edges) = self.scene.graph.placements(item.node) {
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
                let Source::File(file, _, names, _) = self.scene.source else {
                    continue;
                };
                for chunk in &cell.chunks {
                    self.check()?;
                    if self.stop_consuming || self.enqueue_capped {
                        break;
                    }
                    if !chunk.children.iter().any(|&c| {
                        self.scene.cells.get(c as usize).is_some_and(|cc| {
                            cc.has_subtree_text && cc.layers.iter().any(|l| self.layers.contains(l))
                        })
                    }) {
                        continue;
                    }
                    if !extent_overlaps_window(chunk.extent, item.m, self.window) {
                        continue;
                    }
                    let edges = file.with_chunk(chunk.range.clone(), self.cancel, |buf| {
                        build::read_chunk(laylark_gds::reader::Input::Slice(buf), names, chunk)
                    })?;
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

impl Shared<'_> {
    pub(crate) fn query_viewport_texts(
        &self,
        req: &ViewportTextRequest,
        dbu_um: f64,
        cancel: &AtomicBool,
    ) -> Result<ViewportTextReply> {
        let standalone_gds = !self.graph.roots().is_empty()
            && self
                .graph
                .roots()
                .iter()
                .all(|&r| self.graph.node(r).is_some_and(|n| n.external.is_some()));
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
            scene: self,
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
            let root_idx = self
                .graph
                .roots()
                .iter()
                .position(|&r| r == root_node)
                .unwrap_or(0);
            q.enqueued += 1;
            q.queue.push_back(QueueNode {
                root_idx,
                node: root_node,
                m: IDENT,
                depth: 0,
                path: Vec::new(),
            });
        } else {
            for (root_idx, &root_node) in self.graph.roots().iter().enumerate() {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn rec(code: u8, ty: u8, data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(4 + data.len()).unwrap();
        [&len.to_be_bytes()[..], &[code, ty], data].concat()
    }

    fn cell_rec(name: &[u8], body: Vec<u8>) -> Vec<u8> {
        [rec(5, 2, &[0; 24]), rec(6, 6, name), body, rec(7, 0, &[])].concat()
    }

    #[test]
    fn viewport_texts_gds_and_lyk_filters_vf_and_limit() {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ll-vtexts-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        // Part A: standalone GDS (Source::File) with styled TEXT + rotated child SREF.
        let top_text = [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &1u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            rec(0x17, 1, &0x0005u16.to_be_bytes()),          // PRESENTATION = 5
            rec(0x1a, 1, &0x8000u16.to_be_bytes()),          // STRANS = reflect
            rec(0x1b, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]),   // MAG = 2.0
            rec(0x1c, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]),   // ANGLE = 90.0
            rec(0x10, 3, &[10i32.to_be_bytes(), 20i32.to_be_bytes()].concat()),
            rec(0x19, 6, b"TOP_LBL\0"),
            rec(0x11, 0, &[]),
        ]
        .concat();
        let sref_ch = [
            rec(0x0a, 0, &[]),
            rec(0x12, 6, b"CH"),
            rec(0x1a, 1, &0u16.to_be_bytes()),
            rec(0x1c, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]), // R90
            rec(0x10, 3, &[100i32.to_be_bytes(), 200i32.to_be_bytes()].concat()),
            rec(0x11, 0, &[]),
        ]
        .concat();
        let ch_text = [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &2u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            rec(0x10, 3, &[10i32.to_be_bytes(), 0i32.to_be_bytes()].concat()),
            rec(0x19, 6, b"CH_LBL"),
            rec(0x11, 0, &[]),
        ]
        .concat();
        let mut gds = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"LL"),
            rec(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
        ]
        .concat();
        gds.extend(cell_rec(b"CH", ch_text));
        gds.extend(cell_rec(b"TOP\0", [top_text, sref_ch].concat()));
        gds.extend(rec(4, 0, &[]));
        let gds_path = dir.join("texts.gds");
        std::fs::write(&gds_path, &gds).unwrap();

        let budget = Budget::new(Usage { limit: 512 << 20, ..Default::default() }, None).unwrap();
        let gds_design = GdsDesign::open(&budget, gds_path).unwrap();
        let cancel = AtomicBool::new(false);
        let full_req = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-1000, -1000], max: [1000, 1000] },
            layers: vec![Layer(1, 0), Layer(2, 0)],
            object_filter: ObjectFilter::default(),
            limit: 100,
            min_height_dbu: None,
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let reply = gds_design.text_snapshot()(&full_req, &cancel).unwrap();
        assert!(!reply.truncated);
        assert_eq!(reply.items.len(), 2);
        let top_it = reply.items.iter().find(|i| i.text == "TOP_LBL").unwrap();
        assert_eq!(top_it.world, [10.0, 20.0]);
        let attrs = top_it.attrs.expect("styled GDS TEXT must keep TextAttrs");
        assert_eq!(attrs.presentation, Some(5));
        assert!(attrs.reflect);
        assert_eq!(attrs.mag, Some(2.0));
        assert_eq!(attrs.angle, Some(90.0));
        let ch_it = reply.items.iter().find(|i| i.text == "CH_LBL").unwrap();
        assert_eq!(ch_it.world, [100.0, 210.0]);
        assert_eq!(ch_it.path.len(), 1);

        // Layer filter, max_depth, cells=Frame, text=false, and limit truncation
        let l1_only = gds_design.text_snapshot()(
            &ViewportTextRequest { layers: vec![Layer(1, 0)], ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(l1_only.items.len(), 1);
        assert_eq!(l1_only.items[0].text, "TOP_LBL");

        let depth0 = gds_design.text_snapshot()(
            &ViewportTextRequest { max_depth: Some(0), ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert!(depth0.items.is_empty());

        let depth1 = gds_design.text_snapshot()(
            &ViewportTextRequest { max_depth: Some(1), ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(depth1.items.len(), 1);
        assert_eq!(depth1.items[0].text, "TOP_LBL");
        assert!(!depth1.truncated, "user max_depth must not mark truncated=true");

        let exact_limit = gds_design.text_snapshot()(
            &ViewportTextRequest { limit: 2, ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(exact_limit.items.len(), 2);
        assert!(!exact_limit.truncated, "exact match count == limit must not mark truncated=true");

        let frame_cells = gds_design.text_snapshot()(
            &ViewportTextRequest {
                object_filter: ObjectFilter { cells: CellDisplay::Frame, ..Default::default() },
                ..full_req.clone()
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(frame_cells.items.len(), 1);

        let no_text = gds_design.text_snapshot()(
            &ViewportTextRequest {
                object_filter: ObjectFilter { text: false, ..Default::default() },
                ..full_req.clone()
            },
            &cancel,
        )
        .unwrap();
        assert!(no_text.items.is_empty());

        let capped = gds_design.text_snapshot()(
            &ViewportTextRequest { limit: 1, ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(capped.items.len(), 1);
        assert!(capped.truncated);

        // Part A2 (V-R1): standalone GDS with >4096 SREF placements spills to GraphPayloads reference_pages.
        let mut big_top = Vec::new();
        for idx in 0..4_200i32 {
            let x = idx * 100;
            big_top.extend(
                [
                    rec(0x0a, 0, &[]),
                    rec(0x12, 6, b"CH"),
                    rec(0x10, 3, &[x.to_be_bytes(), 0i32.to_be_bytes()].concat()),
                    rec(0x11, 0, &[]),
                ]
                .concat(),
            );
        }
        let mut big_gds = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"LL"),
            rec(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
        ]
        .concat();
        let ch_text2 = [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &2u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            rec(0x10, 3, &[10i32.to_be_bytes(), 0i32.to_be_bytes()].concat()),
            rec(0x19, 6, b"CH_LBL"),
            rec(0x11, 0, &[]),
        ]
        .concat();
        big_gds.extend(cell_rec(b"CH", ch_text2));
        big_gds.extend(cell_rec(b"TOP\0", big_top));
        big_gds.extend(rec(4, 0, &[]));
        let big_gds_path = dir.join("paged_refs.gds");
        std::fs::write(&big_gds_path, &big_gds).unwrap();
        let big_design = GdsDesign::open(&budget, big_gds_path).unwrap();
        let top_root = big_design.data.graph.roots()[0];
        assert!(
            !big_design.data.graph.reference_pages(top_root).unwrap().is_empty(),
            "4200 SREFs must spill into reference_pages"
        );
        // Query specifically around placement #4150 (x = 415000, text world = [415010, 0]).
        let paged_reply = big_design.text_snapshot()(
            &ViewportTextRequest {
                root: None,
                max_depth: None,
                window: Bounds { min: [414_995, -20], max: [415_025, 20] },
                layers: vec![Layer(2, 0)],
                object_filter: ObjectFilter::default(),
                limit: 10,
                min_height_dbu: None,
                default_text_height_dbu: None,
                fixed_px_layers: Vec::new(),
                layer_default_height_dbu: Vec::new(),
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(paged_reply.items.len(), 1, "must find text inside 4096+ reference_pages");
        assert_eq!(paged_reply.items[0].text, "CH_LBL");
        assert_eq!(paged_reply.items[0].world, [415_010.0, 0.0]);
        assert!(!paged_reply.truncated);

        // Part B: .lyk (Source::Packed) with render_pin + virtual flatten (R90 + MX pose check, V-R5).
        let lyk_path = dir.join("texts.lyk");
        std::fs::write(
            &lyk_path,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M1_PIN = layer(1, 1)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=M1_PIN)

@cell(name="donor", tech=T)
def donor():
    place(pin("DONOR_PIN", layer=M1, shape=box((0, 0), (4, 2)), label_pos=(2, 1)))
    place(text((6, 1), "DONOR_TXT"), layer=M1)

@cell(name="host", tech=T)
def host():
    place(pin("HOST_PIN", layer=M1, shape=box((0, 10), (4, 12)), label_pos=(2, 11)))
    place(text((8, 11), "HOST_TXT"), layer=M1)
    place(donor(), x=20, y=0, orient="R90", flatten=True)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(host())
"#,
        )
        .unwrap();

        let mut lyk_design = crate::Design::new(&budget, lyk_path).unwrap();
        let lyk_req = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-100_000, -100_000], max: [100_000, 100_000] },
            layers: vec![Layer(1, 0), Layer(1, 1)],
            object_filter: ObjectFilter::default(),
            limit: 100,
            min_height_dbu: None,
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let lyk_all = lyk_design.text_snapshot().unwrap()(&lyk_req, &cancel).unwrap();
        let names_all: BTreeSet<&str> = lyk_all.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names_all.contains("HOST_TXT"), "missing HOST_TXT: {names_all:?}");
        assert!(names_all.contains("HOST_PIN"), "missing HOST_PIN: {names_all:?}");
        assert!(names_all.contains("DONOR_TXT"), "missing DONOR_TXT: {names_all:?}");
        assert!(
            !names_all.contains("DONOR_PIN"),
            "stripped donor pin label must stay omitted under virtual flatten: {names_all:?}"
        );
        // V-R5: R90 virtual-flattened donor text at (6 um, 1 um) + offset (20 um, 0) lands at
        // host-local (19 um, 6 um) = [19_000, 6_000] dbu (dbu = nm) and keeps host's identity
        // matrix (no rel_m rotation applied to text pose!).
        let donor_txt = lyk_all.items.iter().find(|i| i.text == "DONOR_TXT").unwrap();
        assert_eq!(donor_txt.local, [19_000, 6_000]);
        assert_eq!(donor_txt.world, [19_000.0, 6_000.0]);
        assert_eq!(donor_txt.matrix, IDENT);

        let lyk_no_pins = lyk_design.text_snapshot().unwrap()(
            &ViewportTextRequest {
                object_filter: ObjectFilter { pins: false, ..Default::default() },
                ..lyk_req.clone()
            },
            &cancel,
        )
        .unwrap();
        let names_no_pins: BTreeSet<&str> =
            lyk_no_pins.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names_no_pins.contains("HOST_TXT"));
        assert!(names_no_pins.contains("DONOR_TXT"));
        assert!(
            !names_no_pins.contains("HOST_PIN"),
            "pins=false must hide host render_pin text: {names_no_pins:?}"
        );

        // .lyk Virtual Flatten text-height pruning: at default_text_height_dbu = 1000 (1 um),
        // min_height_dbu = 1500 skips all default-size texts; min_height_dbu = 500 keeps them.
        let lyk_pruned = lyk_design.text_snapshot().unwrap()(
            &ViewportTextRequest {
                min_height_dbu: Some(1500.0),
                default_text_height_dbu: Some(1000.0),
                ..lyk_req.clone()
            },
            &cancel,
        )
        .unwrap();
        assert!(lyk_pruned.items.is_empty(), "VF default texts < min_height_dbu must prune");
        assert!(!lyk_pruned.truncated);

        let lyk_kept = lyk_design.text_snapshot().unwrap()(
            &ViewportTextRequest {
                min_height_dbu: Some(500.0),
                default_text_height_dbu: Some(1000.0),
                ..lyk_req
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(lyk_kept.items.len(), lyk_all.items.len());
    }

    #[test]
    fn viewport_texts_height_pruning_abs_mag_cache_and_shallow_first_bfs() {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ll-vtexts-bfs-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        // Real8 helpers: 0.001 = 1e-3, 1.0 = [0x41, 0x10, ..], 2.0 = [0x41, 0x20, ..],
        // 5.0 = [0x41, 0x50, ..], 0.25 = [0x40, 0x40, ..], 0.0625 = [0x40, 0x10, ..].
        let make_text = |layer: u16, x: i32, y: i32, strans: Option<u16>, mag: Option<[u8; 8]>, s: &[u8]| {
            let mut v = Vec::new();
            v.extend(rec(0x0c, 0, &[]));
            v.extend(rec(0x0d, 2, &layer.to_be_bytes()));
            v.extend(rec(0x16, 2, &0u16.to_be_bytes()));
            if let Some(st) = strans.or_else(|| mag.map(|_| 0u16)) {
                v.extend(rec(0x1a, 1, &st.to_be_bytes()));
            }
            if let Some(m) = mag {
                v.extend(rec(0x1b, 5, &m));
            }
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x19, 6, s));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let make_sref = |name: &[u8], x: i32, y: i32, mag: Option<[u8; 8]>| {
            let mut v = Vec::new();
            v.extend(rec(0x0a, 0, &[]));
            v.extend(rec(0x12, 6, name));
            if let Some(m) = mag {
                v.extend(rec(0x1a, 1, &0u16.to_be_bytes()));
                v.extend(rec(0x1b, 5, &m));
            }
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x11, 0, &[]));
            v
        };

        // 1) DEEP_LEAF: 20 small default-size texts (no MAG -> 1 um = 1000 dbu at dbu=0.001).
        let mut leaf_body = Vec::new();
        for i in 0..20i32 {
            let mut name = format!("LEAF_{i:02}").into_bytes();
            if name.len() % 2 == 1 {
                name.push(0);
            }
            leaf_body.extend(make_text(1, i * 10, 0, None, None, &name));
        }

        // 2) HEAVY_D1: 1 own text (MAG = 5.0 um = 5000 dbu) + SREF to DEEP_LEAF.
        let heavy_body = [
            make_text(1, 0, 100, None, Some([0x41, 0x50, 0, 0, 0, 0, 0, 0]), b"HEAVY_D1"),
            make_sref(b"DEEP_LEAF\0", 0, 0, None),
        ]
        .concat();

        // 3) PEER_D1: 1 own text (default-size, 1 um) placed AFTER HEAVY_D1 in TOP.
        let peer_body = make_text(1, 0, 200, None, None, b"PEER_D1\0");

        // 4) ABS_CHILD: 1 text with abs_mag (STRANS=0x0004) + MAG=2.0 um, placed under SREF MAG=0.0625!
        // Even though SREF scales parent by 1/16, abs_mag keeps physical height = 2.0 um = 2000 dbu!
        let abs_body =
            make_text(1, 0, 0, Some(0x0004), Some([0x41, 0x20, 0, 0, 0, 0, 0, 0]), b"ABS_KEEP");

        // 5) TINY_CHILD: 1 text with MAG=0.25 um = 250 dbu (relative, no abs_mag).
        let tiny_body =
            make_text(1, 0, 0, None, Some([0x40, 0x40, 0, 0, 0, 0, 0, 0]), b"TINY_MAG");

        // 6) TOP: own TOP_LBL (MAG=5.0 um), HEAVY_D1, PEER_D1, ABS_CHILD (mag=0.0625), TINY_CHILD.
        let top_body = [
            make_text(1, 0, 300, None, Some([0x41, 0x50, 0, 0, 0, 0, 0, 0]), b"TOP_LBL\0"),
            make_sref(b"HEAVY_D1", 0, 0, None),
            make_sref(b"PEER_D1\0", 0, 0, None),
            make_sref(b"ABS_CHILD\0", 500, 0, Some([0x40, 0x10, 0, 0, 0, 0, 0, 0])),
            make_sref(b"TINY_CHILD", 800, 0, None),
        ]
        .concat();

        // dbu = 0.001 um (1e-9 m).
        let units = [
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ];
        let mut gds = Vec::new();
        gds.extend(rec(0, 2, &600u16.to_be_bytes()));
        gds.extend(rec(1, 2, &[0; 24]));
        gds.extend(rec(2, 6, b"LIB\0"));
        gds.extend(rec(3, 5, &units));
        gds.extend(cell_rec(b"DEEP_LEAF\0", leaf_body));
        gds.extend(cell_rec(b"HEAVY_D1", heavy_body));
        gds.extend(cell_rec(b"PEER_D1\0", peer_body));
        gds.extend(cell_rec(b"ABS_CHILD\0", abs_body));
        gds.extend(cell_rec(b"TINY_CHILD", tiny_body));
        gds.extend(cell_rec(b"TOP\0", top_body));
        gds.extend(rec(4, 0, &[]));

        let gds_path = dir.join("bfs_prune.gds");
        std::fs::write(&gds_path, &gds).unwrap();
        let cache_dir = dir.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let opts = GdsOptions {
            cache: Some(GdsCacheConfig { dir: cache_dir, max_bytes: 32 << 20 }),
            ..Default::default()
        };
        let budget = Budget::new(Usage { limit: 512 << 20, ..Default::default() }, None).unwrap();
        let cancel = AtomicBool::new(false);

        // Verify both cold open (build.rs) and warm cache reload (cache.rs v4).
        for pass in 0..2 {
            let design = GdsDesign::open_with_options(&budget, gds_path.clone(), opts.clone()).unwrap();
            let base_req = ViewportTextRequest {
                root: None,
                max_depth: None,
                window: Bounds { min: [-10_000, -10_000], max: [10_000, 10_000] },
                layers: vec![Layer(1, 0)],
                object_filter: ObjectFilter::default(),
                limit: 100,
                min_height_dbu: None,
                default_text_height_dbu: Some(1000.0), // 1 um = 1000 dbu
                fixed_px_layers: Vec::new(),
                layer_default_height_dbu: Vec::new(),
            };

            // (a) Shallow-first BFS: with limit = 5, TOP (depth 0) and ALL 4 depth-1 children
            // (HEAVY_D1, PEER_D1, ABS_KEEP, TINY_MAG) MUST appear before ANY depth-2 LEAF_*!
            let bfs = design.text_snapshot()(
                &ViewportTextRequest { limit: 5, ..base_req.clone() },
                &cancel,
            )
            .unwrap();
            assert!(bfs.truncated, "pass {pass}: 20 depth-2 leaves remain so truncated must be true");
            let names: Vec<&str> = bfs.items.iter().map(|i| i.text.as_str()).collect();
            assert_eq!(
                names,
                vec!["TOP_LBL", "HEAVY_D1", "PEER_D1", "ABS_KEEP", "TINY_MAG"],
                "pass {pass}: shallow-first BFS must emit depth 0 & all depth 1 labels before depth 2 leaves"
            );

            // (b) Physical height pruning at min_height_dbu = 1500 (1.5 um):
            // - TOP_LBL (5 um) -> KEPT
            // - HEAVY_D1 (5 um) -> KEPT
            // - ABS_KEEP (abs_mag 2 um despite 0.0625x SREF!) -> KEPT (never falsely pruned!)
            // - PEER_D1 (1 um default), DEEP_LEAF (1 um default), TINY_MAG (0.25 um) -> PRUNED!
            let pruned = design.text_snapshot()(
                &ViewportTextRequest {
                    min_height_dbu: Some(1500.0),
                    default_text_height_dbu: Some(1000.0),
                    ..base_req.clone()
                },
                &cancel,
            )
            .unwrap();
            assert!(!pruned.truncated, "pass {pass}: only 3 texts pass height threshold");
            let kept_names: BTreeSet<&str> =
                pruned.items.iter().map(|i| i.text.as_str()).collect();
            assert_eq!(
                kept_names,
                BTreeSet::from(["TOP_LBL", "HEAVY_D1", "ABS_KEEP"]),
                "pass {pass}: abs_mag text must survive while small MAG and small default texts prune"
            );

            // (c) Raising default_text_height_dbu to 2000 (2 um) brings back PEER_D1 & DEEP_LEAF
            // while TINY_MAG (explicit 0.25 um) stays pruned!
            let bigger_def = design.text_snapshot()(
                &ViewportTextRequest {
                    min_height_dbu: Some(1500.0),
                    default_text_height_dbu: Some(2000.0),
                    ..base_req.clone()
                },
                &cancel,
            )
            .unwrap();
            let bigger_names: BTreeSet<&str> =
                bigger_def.items.iter().map(|i| i.text.as_str()).collect();
            assert!(bigger_names.contains("PEER_D1"), "pass {pass}: default 2um >= 1.5um must appear");
            assert!(bigger_names.contains("LEAF_00"), "pass {pass}: leaf default 2um must appear");
            assert!(
                !bigger_names.contains("TINY_MAG"),
                "pass {pass}: explicit 0.25um MAG must stay pruned"
            );

            // (d) Fixed-size mode (`min_height_dbu: None`) keeps all 25 texts including TINY_MAG.
            let all = design.text_snapshot()(&base_req, &cancel).unwrap();
            assert_eq!(all.items.len(), 25, "pass {pass}: min_height_dbu=None must return all texts");
            assert!(!all.truncated);
        }
    }

    #[test]
    fn viewport_texts_tr1_enqueue_cap_preserves_queued_siblings_and_tr3_per_layer_heights() {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ll-vtexts-tr13-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        let make_text = |layer: u16, x: i32, y: i32, mag: Option<[u8; 8]>, s: &[u8]| {
            let mut v = Vec::new();
            v.extend(rec(0x0c, 0, &[]));
            v.extend(rec(0x0d, 2, &layer.to_be_bytes()));
            v.extend(rec(0x16, 2, &0u16.to_be_bytes()));
            if let Some(m) = mag {
                v.extend(rec(0x1a, 1, &0u16.to_be_bytes()));
                v.extend(rec(0x1b, 5, &m));
            }
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x19, 6, s));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let make_sref = |name: &[u8], x: i32, y: i32| {
            let mut v = Vec::new();
            v.extend(rec(0x0a, 0, &[]));
            v.extend(rec(0x12, 6, name));
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let make_aref = |name: &[u8], cols: u16, rows: u16, dx: i32, dy: i32| {
            let mut v = Vec::new();
            v.extend(rec(0x0b, 0, &[]));
            v.extend(rec(0x12, 6, name));
            v.extend(rec(0x13, 2, &[cols.to_be_bytes(), rows.to_be_bytes()].concat()));
            let pts = [
                0i32.to_be_bytes(),
                0i32.to_be_bytes(),
                (i32::from(cols) * dx).to_be_bytes(),
                0i32.to_be_bytes(),
                0i32.to_be_bytes(),
                (i32::from(rows) * dy).to_be_bytes(),
            ]
            .concat();
            v.extend(rec(0x10, 3, &pts));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let units = [
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ];

        // --- T-R1: enqueue budget exhaustion must NOT drop already-queued depth-1 siblings ---
        let leaf_body = make_text(1, 0, 0, None, b"LEAF_T");
        let array_host_body = [
            make_text(1, 0, 0, None, b"HOST_TXT"),
            make_aref(b"LEAF", 500, 600, 10, 10), // 300,000 instances > MAX_VISIT_BUDGET (250,000)
        ]
        .concat();
        let sibling_body = make_text(1, 100, 100, None, b"SIBLING_B\0");
        let top_body = [
            make_text(1, 50, 50, None, b"TOP_TXT\0"),
            make_sref(b"ARRAY_HOST", 0, 0),
            make_sref(b"SIBLING_B\0", 0, 0),
        ]
        .concat();
        let mut gds1 = Vec::new();
        gds1.extend(rec(0, 2, &600u16.to_be_bytes()));
        gds1.extend(rec(1, 2, &[0; 24]));
        gds1.extend(rec(2, 6, b"LIB1"));
        gds1.extend(rec(3, 5, &units));
        gds1.extend(cell_rec(b"LEAF", leaf_body));
        gds1.extend(cell_rec(b"ARRAY_HOST", array_host_body));
        gds1.extend(cell_rec(b"SIBLING_B\0", sibling_body));
        gds1.extend(cell_rec(b"TOP\0", top_body));
        gds1.extend(rec(4, 0, &[]));
        let gds1_path = dir.join("tr1_bfs.gds");
        std::fs::write(&gds1_path, &gds1).unwrap();

        let budget = Budget::new(Usage { limit: 512 << 20, ..Default::default() }, None).unwrap();
        let design1 = GdsDesign::open(&budget, gds1_path).unwrap();
        let cancel = AtomicBool::new(false);
        let req1 = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-1000, -1000], max: [10_000, 10_000] },
            layers: vec![Layer(1, 0)],
            object_filter: ObjectFilter::default(),
            limit: 10,
            min_height_dbu: None,
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let reply1 = design1.text_snapshot()(&req1, &cancel).unwrap();
        assert!(reply1.truncated, "300k AREF must report truncated=true");
        let names1: Vec<&str> = reply1.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(names1[0], "TOP_TXT");
        assert_eq!(names1[1], "HOST_TXT");
        assert_eq!(
            names1[2], "SIBLING_B",
            "T-R1: already-queued depth-1 sibling must still be consumed after enqueue cap: {names1:?}"
        );
        let pre_canceled = AtomicBool::new(true);
        assert!(design1.text_snapshot()(&req1, &pre_canceled).is_err());

        // --- T-R3: per-layer fixed_px_layers & layer_default_height_dbu prevent quota starvation ---
        let mut ord_cell = Vec::new();
        for i in 0..20i32 {
            let mut s = format!("ORD_{i:02}").into_bytes();
            if s.len() % 2 == 1 {
                s.push(0);
            }
            ord_cell.extend(make_text(1, i * 10, 0, None, &s));
        }
        let um_cell = make_text(2, 200, 0, None, b"BIG_UM");
        let px_cell = [
            make_text(3, 300, 0, None, b"FIXED_PX"),
            make_text(3, 310, 0, Some([0x40, 0x40, 0, 0, 0, 0, 0, 0]), b"PX_TINY_MAG\0"), // MAG=0.25 um
        ]
        .concat();
        let mix_top = [
            make_sref(b"ORD_CELL", 0, 0),
            make_sref(b"UM_CELL\0", 0, 0),
            make_sref(b"PX_CELL\0", 0, 0),
        ]
        .concat();
        let mut gds3 = Vec::new();
        gds3.extend(rec(0, 2, &600u16.to_be_bytes()));
        gds3.extend(rec(1, 2, &[0; 24]));
        gds3.extend(rec(2, 6, b"LIB3"));
        gds3.extend(rec(3, 5, &units));
        gds3.extend(cell_rec(b"ORD_CELL", ord_cell));
        gds3.extend(cell_rec(b"UM_CELL\0", um_cell));
        gds3.extend(cell_rec(b"PX_CELL\0", px_cell));
        gds3.extend(cell_rec(b"TOP\0", mix_top));
        gds3.extend(rec(4, 0, &[]));
        let gds3_path = dir.join("tr3_mixed.gds");
        std::fs::write(&gds3_path, &gds3).unwrap();

        let design3 = GdsDesign::open(&budget, gds3_path).unwrap();
        let req3 = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-1000, -1000], max: [10_000, 10_000] },
            layers: vec![Layer(1, 0), Layer(2, 0), Layer(3, 0)],
            object_filter: ObjectFilter::default(),
            limit: 5,
            min_height_dbu: Some(1500.0), // 1.5 um
            default_text_height_dbu: Some(1000.0), // ordinary layer 1/0 = 1 um (< 1.5 um -> pruned!)
            fixed_px_layers: vec![Layer(3, 0)],
            layer_default_height_dbu: vec![(Layer(2, 0), 20_000.0)], // layer 2/0 = 20 um
        };
        let reply3 = design3.text_snapshot()(&req3, &cancel).unwrap();
        assert!(!reply3.truncated, "ordinary <2px layer 1/0 must not consume quota");
        let names3: BTreeSet<&str> = reply3.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(
            names3,
            BTreeSet::from(["BIG_UM", "FIXED_PX"]),
            "T-R3: layer 2/0 (20um) and non-MAG layer 3/0 (fixed px) survive while 1/0 (1um) and explicit tiny MAG prune"
        );
    }
}
