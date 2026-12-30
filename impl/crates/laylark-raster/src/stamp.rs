//! Preview-mode `4x4` quantized subpixel-phase cell stamp cache.
//!
//! Strictly gated to interactive preview precision (`!exact_strict && precision_px >= 2`)
//! and never enabled on `Exact (p=0)`, `Fine (p=1)`, CLI exact export, or provenance-filtered
//! renders. All quantization math uses pure integer arithmetic (`i64`/`i128`) and computes a
//! canonical midpoint offset per `(qx, qy)` bucket so rendered pixels are 100% thread-count
//! independent (`1T == 4T == 8T == 16T`) and `wasm32`-compatible.
#![forbid(unsafe_code)]
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap)]

use crate::{
    ElementFilter, Error, Layer, Plane, Result, Tile,
    engine::Orientation,
    planner::{CellInfo, Stats, fold_px},
    project,
};
use laylark_record::{
    Bounds,
    graph::{Extent, Graph, PlacementElements, PlacementTransform},
};
use laylark_view::{
    query::{CellDisplay, ObjectFilter},
    session::{Grid, Ratio, Viewport},
    traverse::Inventory,
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

pub const STAMP_SHARDS: usize = 16;
/// Maximum projected cell side (device pixels) eligible for `CellStamp`.
/// Leaves headroom for `halo <= STAMP_MAX_HALO` so stamp width stays `<= 128 px` (`<= 2` `u64` words).
pub const STAMP_MAX_PX: u64 = 64;
/// Minimum total visible elements inside a cell before building a `CellStamp`.
pub const STAMP_MIN_ELEMENTS: u64 = 32;
/// Maximum subtree visible element count for a composite `CellStamp` (prevents tiny-bbox blowups).
pub const STAMP_MAX_SUBTREE_ELEMENTS: u64 = 100_000;
/// Maximum stroke halo allowed when constructing `<= 128 px` stamps.
pub const STAMP_MAX_HALO: u32 = 24;
/// Maximum internal hierarchy depth inside a single stamped composite cell.
pub const STAMP_MAX_INTERNAL_DEPTH: usize = 8;

pub(crate) const ALL_PLANE_LIST: [Plane; 9] = [
    Plane::Interior,
    Plane::Top,
    Plane::Bottom,
    Plane::Left,
    Plane::Right,
    Plane::TextOrigin,
    Plane::CrossHorizontal,
    Plane::CrossVertical,
    Plane::Vertex,
];

/// Bijective `0..8` index for any D4 orientation matrix.
#[inline]
pub fn d4_index(o: Orientation) -> u8 {
    match o.matrix() {
        [1, 0, 0, 1] => 0,
        [0, -1, 1, 0] => 1,
        [-1, 0, 0, -1] => 2,
        [0, 1, -1, 0] => 3,
        [1, 0, 0, -1] => 4,
        [0, -1, -1, 0] => 5,
        [-1, 0, 0, 1] => 6,
        [0, 1, 1, 0] => 7,
        _ => 0,
    }
}

/// Returns true iff `view` is an anchored RGBA viewport (`c.den == 1`, zero device midpoint),
/// where world-to-device projection separates cleanly into integer pixel shift + remainder.
#[inline]
pub fn is_anchored_rgba_viewport(view: Viewport) -> bool {
    let g = view.grid;
    if g.dbu_per_pixel.num <= 0 || g.dbu_per_pixel.den == 0 {
        return false;
    }
    (0..2).all(|i| {
        g.center[i].den == 1
            && view.device_box.min[i] < view.device_box.max[i]
            && i128::from(view.device_box.min[i])
                + i128::from(view.device_box.max[i])
                + 2 * i128::from(g.offset[i])
                == 0
    })
}

/// Decompose an instance origin `(offset_dbu - anchor_dbu) * scale.den / scale.num` into:
/// - `base_px`: exact integer device pixel shift (`div_euclid`),
/// - `[qx, qy]`: `4x4` quantized subpixel phase bucket in `0..=3`,
/// - `canon_rem`: canonical bucket midpoint remainder in `0..scale.num`, depending ONLY on
///   `(scale.num, q)` (100% lossless for `scale.num <= 4`, and `<= ceil(scale.num / 8) DBU`
///   quantization error for all `scale.num > 4`).
pub fn quantize_phase_4x4(
    offset_dbu: [i64; 2],
    anchor_dbu: [i64; 2],
    scale: Ratio,
) -> Option<([i64; 2], [u8; 2], [i128; 2])> {
    if scale.num <= 0 || scale.den == 0 {
        return None;
    }
    let d = i128::from(scale.num);
    let den = i128::from(scale.den);
    let mut base_px = [0i64; 2];
    let mut phase = [0u8; 2];
    let mut canon_rem = [0i128; 2];
    for i in 0..2 {
        let delta = i128::from(offset_dbu[i]).checked_sub(i128::from(anchor_dbu[i]))?;
        let m = delta.checked_mul(den)?;
        base_px[i] = i64::try_from(m.div_euclid(d)).ok()?;
        let rem = m.rem_euclid(d);
        let q = ((rem * 4) / d) as u8;
        let rem_min = (i128::from(q) * d + 3) / 4;
        let rem_max = ((i128::from(q) + 1) * d - 1) / 4;
        phase[i] = q;
        canon_rem[i] = (rem_min + rem_max) / 2;
    }
    Some((base_px, phase, canon_rem))
}

/// Build the canonical stamp-local [`Viewport`] for a `(qx, qy)` bucket so that
/// `project(stamp_view, orient * p_local) + base_px` equals the exact quantized device pixel
/// for every rational scale `num / den`.
pub fn stamp_viewport(view: Viewport, canon_rem: [i128; 2]) -> Option<Viewport> {
    if !is_anchored_rgba_viewport(view) {
        return None;
    }
    let scale = view.grid.dbu_per_pixel;
    let cx = i64::try_from(-canon_rem[0]).ok()?;
    let cy = i64::try_from(-canon_rem[1]).ok()?;
    Some(Viewport {
        device_box: Bounds { min: [-1, -1], max: [1, 1] },
        grid: Grid {
            center: [Ratio { num: cx, den: scale.den }, Ratio { num: cy, den: scale.den }],
            offset: [0, 0],
            ..view.grid
        },
        ..view
    })
}

/// Compute the padded local pixel bounding box `(origin, width, height)` for a cell stamp
/// in `stamp_view` coordinates. Returns `Ok(None)` if the padded stamp exceeds `128x128` px.
pub fn stamp_bounds_px(
    stamp_view: Viewport,
    orient: Orientation,
    local: Bounds,
    halo: u32,
) -> Result<Option<([i32; 2], u16, u16)>> {
    let p0 = project(stamp_view, orient.apply([0, 0], local.min)?)?;
    let p1 = project(stamp_view, orient.apply([0, 0], local.max)?)?;
    let pad = i64::from(halo.max(3)) + 2;
    let min_x = p0[0].min(p1[0]).checked_sub(pad).ok_or(Error::Reduce)?;
    let min_y = p0[1].min(p1[1]).checked_sub(pad).ok_or(Error::Reduce)?;
    let max_x = p0[0].max(p1[0]).checked_add(pad + 1).ok_or(Error::Reduce)?;
    let max_y = p0[1].max(p1[1]).checked_add(pad + 1).ok_or(Error::Reduce)?;
    let w = max_x.checked_sub(min_x).ok_or(Error::Reduce)?;
    let h = max_y.checked_sub(min_y).ok_or(Error::Reduce)?;
    if w <= 0 || h <= 0 || w > 128 || h > 128 {
        return Ok(None);
    }
    let (Ok(ox), Ok(oy)) = (i32::try_from(min_x), i32::try_from(min_y)) else {
        return Ok(None);
    };
    Ok(Some(([ox, oy], w as u16, h as u16)))
}

#[inline]
pub fn stamp_filter_sig(ef: ElementFilter, draw_text_origins: bool) -> u8 {
    u8::from(ef.shapes)
        | (u8::from(ef.text) << 1)
        | (u8::from(ef.pins) << 2)
        | (u8::from(draw_text_origins) << 3)
}

#[inline]
pub fn direct_layer_key(layer: Layer, stroke: u32) -> u64 {
    (u64::from(layer.0) << 48) | (u64::from(layer.1) << 32) | u64::from(stroke)
}

/// Complete semantic cache key for a pre-rasterized cell stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StampKey {
    pub cell_id: u32,
    pub layer_key: u64,
    pub orient: u8,
    pub phase_x_q4: u8,
    pub phase_y_q4: u8,
    pub filter_sig: u8,
    pub precision_px: u8,
    pub ks: u8,
}

/// Compact pre-rasterized coverage planes for one `(layer, stroke)` inside a [`CellStamp`].
/// Stored in bottom-up (`y`-up) `u64` row words (`row_words <= 2`) cropped tightly to `[y_lo, y_hi)`.
pub struct StampLayer {
    pub layer: Layer,
    pub stroke: u32,
    /// Bitmask of standard LLDB planes (`0..9`) stored in `words`.
    pub plane_mask: u16,
    /// True when the RGBA micro/subpixel coverage plane is stored after standard planes.
    pub has_micro: bool,
    /// Tight inclusive bottom row (in stamp-local `y`-up coordinates `0..height`).
    pub y_lo: u16,
    /// Tight exclusive top row (`y_lo < y_hi <= height`).
    pub y_hi: u16,
    /// Bottom-up row-major `u64` bitmask words for each set bit in `plane_mask` (ascending),
    /// followed by `micro` if `has_micro`. Length is `plane_count * (y_hi - y_lo) * row_words`.
    pub words: Box<[u64]>,
}

impl StampLayer {
    /// Extract all non-empty planes (including `micro`) from a finished dense `step == 1` [`Tile`]
    /// whose width is `<= 128` pixels. Returns `None` if no pixel is set on any plane.
    pub fn from_tile(layer: Layer, stroke: u32, tile: &Tile<'_>) -> Option<Self> {
        let spec = tile.spec();
        if spec.step != 1 || spec.width == 0 || spec.height == 0 || spec.width > 128 {
            return None;
        }
        let width = usize::from(spec.width);
        let height = usize::from(spec.height);
        let row_words = width.div_ceil(64);

        let mut plane_rows: [Option<Vec<u64>>; 10] = std::array::from_fn(|_| None);
        let mut plane_mask = 0u16;
        let mut has_micro = false;
        let mut y_lo = height;
        let mut y_hi = 0usize;

        let extract_plane = |raw: &[u8], y_lo: &mut usize, y_hi: &mut usize| -> Option<Vec<u64>> {
            let mut rows = vec![0u64; height * row_words];
            let mut any = false;
            for y in 0..height {
                let top_row = height - 1 - y;
                let base_bit = top_row * width;
                let mut w0 = 0u64;
                let mut w1 = 0u64;
                let first_limit = width.min(64);
                for x in 0..first_limit {
                    let b = base_bit + x;
                    if (raw[b / 8] >> (b % 8)) & 1 != 0 {
                        w0 |= 1u64 << x;
                    }
                }
                if width > 64 {
                    for x in 64..width {
                        let b = base_bit + x;
                        if (raw[b / 8] >> (b % 8)) & 1 != 0 {
                            w1 |= 1u64 << (x - 64);
                        }
                    }
                }
                if (w0 | w1) != 0 {
                    any = true;
                    *y_lo = (*y_lo).min(y);
                    *y_hi = (*y_hi).max(y + 1);
                    rows[y * row_words] = w0;
                    if row_words == 2 {
                        rows[y * row_words + 1] = w1;
                    }
                }
            }
            any.then_some(rows)
        };

        for plane in ALL_PLANE_LIST {
            if !spec.has(plane) {
                continue;
            }
            if let Ok(raw) = tile.plane(plane)
                && let Some(rows) = extract_plane(raw, &mut y_lo, &mut y_hi)
            {
                plane_mask |= 1u16 << (plane as u8);
                plane_rows[plane as usize] = Some(rows);
            }
        }
        if let Some(raw_micro) = tile.micro()
            && let Some(rows) = extract_plane(raw_micro, &mut y_lo, &mut y_hi)
        {
            has_micro = true;
            plane_rows[9] = Some(rows);
        }

        if plane_mask == 0 && !has_micro {
            return None;
        }
        let active_rows = y_hi - y_lo;
        let plane_count = plane_mask.count_ones() as usize + usize::from(has_micro);
        let mut words = Vec::with_capacity(plane_count * active_rows * row_words);
        for slot in &plane_rows {
            if let Some(rows) = slot {
                words.extend_from_slice(&rows[y_lo * row_words..y_hi * row_words]);
            }
        }
        Some(Self {
            layer,
            stroke,
            plane_mask,
            has_micro,
            y_lo: y_lo as u16,
            y_hi: y_hi as u16,
            words: words.into_boxed_slice(),
        })
    }

    pub fn allocated_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.words.len() * std::mem::size_of::<u64>()
    }
}

/// Multi-layer (or single-layer) pre-rasterized stamp for one `(cell, orient, qx, qy)` bucket.
pub struct CellStamp {
    pub origin: [i32; 2],
    pub width: u16,
    pub height: u16,
    pub row_words: u16,
    pub layers: Box<[StampLayer]>,
    bytes: usize,
}

impl CellStamp {
    pub fn new(origin: [i32; 2], width: u16, height: u16, layers: Vec<StampLayer>) -> Self {
        let row_words = width.div_ceil(64);
        let bytes = std::mem::size_of::<Self>()
            + layers.iter().map(StampLayer::allocated_bytes).sum::<usize>();
        Self { origin, width, height, row_words, layers: layers.into_boxed_slice(), bytes }
    }

    pub fn allocated_bytes(&self) -> usize {
        self.bytes
    }
}

pub enum StampLookup {
    Hit(Arc<CellStamp>),
    Miss,
}

struct StampShard {
    entries: BTreeMap<StampKey, Arc<CellStamp>>,
    order: VecDeque<(StampKey, usize)>,
    bytes: usize,
}

/// Sharded, strictly budget-bounded shared `CellStamp` cache for one RGBA render.
pub struct SharedStamps {
    per_shard_cap: usize,
    shards: [Mutex<StampShard>; STAMP_SHARDS],
    hits: AtomicU64,
    misses: AtomicU64,
}

impl SharedStamps {
    pub fn new(total_cap: usize) -> Self {
        let per_shard_cap = total_cap / STAMP_SHARDS;
        Self {
            per_shard_cap,
            shards: std::array::from_fn(|_| {
                Mutex::new(StampShard {
                    entries: BTreeMap::new(),
                    order: VecDeque::new(),
                    bytes: 0,
                })
            }),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn for_budget(total_render_bytes: u64, worker_bytes: u64) -> Self {
        if total_render_bytes < (8 << 20) || worker_bytes < (4 << 20) {
            return Self::new(0);
        }
        let cap = usize::try_from((total_render_bytes / 16).clamp(256 << 10, 16 << 20))
            .unwrap_or(16 << 20);
        Self::new(cap)
    }

    pub fn total_cap(&self) -> usize {
        self.per_shard_cap.saturating_mul(STAMP_SHARDS)
    }

    pub fn enabled(&self) -> bool {
        self.per_shard_cap > 0
    }

    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    pub fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }

    pub fn shard_accounting(&self) -> [(usize, usize, usize); STAMP_SHARDS] {
        std::array::from_fn(|i| {
            let s = self.shards[i].lock().unwrap();
            (s.bytes, s.entries.len(), s.order.len())
        })
    }

    fn shard_idx(key: StampKey) -> usize {
        let mut h = u64::from(key.cell_id)
            .wrapping_mul(0x9e37_79b9)
            .wrapping_add(key.layer_key.wrapping_mul(31));
        h ^= (u64::from(key.orient) << 4)
            | (u64::from(key.phase_x_q4) << 2)
            | u64::from(key.phase_y_q4);
        h ^= (u64::from(key.filter_sig) << 16) | (u64::from(key.precision_px) << 8);
        (h as usize) & (STAMP_SHARDS - 1)
    }

    pub fn get(&self, key: StampKey) -> StampLookup {
        if self.per_shard_cap == 0 {
            return StampLookup::Miss;
        }
        let shard = self.shards[Self::shard_idx(key)].lock().unwrap();
        if let Some(stamp) = shard.entries.get(&key) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            StampLookup::Hit(Arc::clone(stamp))
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            StampLookup::Miss
        }
    }

    pub fn insert(&self, key: StampKey, stamp: Arc<CellStamp>) {
        if self.per_shard_cap == 0 {
            return;
        }
        let cost = stamp.allocated_bytes().max(64);
        if cost > self.per_shard_cap {
            return;
        }
        let mut shard = self.shards[Self::shard_idx(key)].lock().unwrap();
        if shard.entries.contains_key(&key) {
            return;
        }
        while shard.bytes.saturating_add(cost) > self.per_shard_cap {
            let Some((old_key, old_cost)) = shard.order.pop_front() else {
                shard.entries.clear();
                shard.bytes = 0;
                break;
            };
            shard.entries.remove(&old_key);
            shard.bytes = shard.bytes.saturating_sub(old_cost);
        }
        shard.order.push_back((key, cost));
        shard.bytes = shard.bytes.saturating_add(cost);
        shard.entries.insert(key, stamp);
    }
}

/// Deterministic, scene-wide eligibility table shared identically by Cached (Mode B) and
/// Direct (Mode A) RGBA engines. A cell is eligible iff:
/// - Preview precision (`!exact_strict && precision_px >= 2 && precision_px != 64`),
/// - Zero non-D4 / fractional transforms and anchored RGBA viewport,
/// - Provenance filtering is not active on this scene,
/// - The cell is repeated (`>= 2` placements across active roots, or referenced in a chunk),
/// - The cell has `>= STAMP_MIN_ELEMENTS` (`32`) and `<= STAMP_MAX_SUBTREE_ELEMENTS` visible
/// Compute the unified maximum stroke halo across all active style passes with layers,
/// filtering by [`crate::rgba_direct::RgbaRenderRequest::pass_active`] so Native Direct,
/// Cached, and Wasm always agree identically on `CellStamp` halo eligibility.
pub fn stamp_max_halo(
    passes: &[crate::rgba::ResolvedPass],
    eff_filter: ObjectFilter,
    draw_text_origins: bool,
    ks: u32,
) -> Option<u32> {
    passes
        .iter()
        .filter(|p| {
            !p.layers.is_empty()
                && crate::rgba_direct::RgbaRenderRequest::pass_active(
                    p,
                    eff_filter,
                    draw_text_origins,
                )
        })
        .map(|p| ks.saturating_mul(u32::from(p.width.max(1))).max(3))
        .max()
}

/// Compute per-node `CellStamp` eligibility deterministically across Native Direct, Cached,
/// and Wasm engines.
///
/// A cell `u` is eligible iff:
/// - Preview precision (`!exact_strict && precision_px >= 2 && precision_px != 64`),
/// - Shapes are enabled (`eff_filter.shapes`), cell/external display is `Full`, and no
///   provenance-sensitive filter is active on a scene with provenance,
/// - D4-only anchored RGBA viewport (`non_d4 == 0 && fractional == 0`),
/// - `u` is placed multiple times (`total_instances >= 2`) or referenced inside a chunk,
/// - `u`'s total expanded element count (independent of incremental layer toggles so `C2`
///   determinism is preserved) is in `[STAMP_MIN_ELEMENTS, STAMP_MAX_SUBTREE_ELEMENTS]`,
/// - Its projected size is `> fold_px` and `<= STAMP_MAX_PX - 2` (`62` px, guaranteeing
///   `< 64 * ks` single-pass deferral in Mode B and `<= 128 px` padded stamp size),
/// - All geometry inside the cell is safe (`cell.safe`, `chunks.is_empty()`, `Extent::Known`),
///   and composite subtrees are only stamped when `max_depth.is_none()`.
#[allow(clippy::too_many_arguments)]
pub fn compute_stamp_eligible(
    graph: &Graph,
    cells: &[CellInfo],
    stats: &Stats,
    store: &dyn Inventory,
    roots: &[u32],
    view: Viewport,
    precision_px: u8,
    ks: u32,
    exact_strict: bool,
    max_depth: Option<u32>,
    eff_filter: ObjectFilter,
    has_provenance: bool,
    max_halo: u32,
) -> Vec<bool> {
    let n = cells.len();
    let mut eligible = vec![false; n];
    let ef =
        ElementFilter { shapes: eff_filter.shapes, text: eff_filter.text, pins: eff_filter.pins };
    if n <= 1
        || exact_strict
        || precision_px < 2
        || precision_px == 64
        || !eff_filter.shapes
        || eff_filter.cells != CellDisplay::Full
        || eff_filter.external_gds != CellDisplay::Full
        || stats.non_d4 != 0
        || stats.fractional != 0
        || !is_anchored_rgba_viewport(view)
        || max_halo > STAMP_MAX_HALO
        || (ef.needs_provenance() && has_provenance)
    {
        return eligible;
    }

    // 1. Discover reachable nodes from `roots` and build resident DAG edge multiplicities
    //    plus chunk-child flags in O(V + E).
    let mut visited = vec![false; n];
    let mut bfs = VecDeque::new();
    let mut reachable = Vec::new();
    let mut root_set = vec![false; n];
    for &r in roots {
        let idx = r as usize;
        if idx < n && !visited[idx] {
            visited[idx] = true;
            root_set[idx] = true;
            bfs.push_back(r);
        }
    }
    let mut in_chunk = vec![false; n];
    let mut has_unloaded_refs = vec![false; n];
    let mut adj: Vec<Vec<(u32, u64)>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    while let Some(u) = bfs.pop_front() {
        let ui = u as usize;
        reachable.push(u);
        let mut per_child: BTreeMap<u32, u64> = BTreeMap::new();
        let mut add_edge = |child: u32, transform: &PlacementTransform| {
            let mult = match transform {
                PlacementTransform::Gds { array: Some(a), .. } => {
                    u64::from(a.columns).saturating_mul(u64::from(a.rows)).max(1)
                }
                _ => 1,
            };
            let entry = per_child.entry(child).or_insert(0);
            *entry = entry.saturating_add(mult);
        };
        if let Some(pages) = graph.reference_pages(u) {
            for page in pages {
                if let Some(edges) = store.companion(u, page.page) {
                    for e in edges {
                        if matches!(e.elements, PlacementElements::Reference { .. }) {
                            add_edge(e.child, &e.transform);
                        }
                    }
                } else {
                    has_unloaded_refs[ui] = true;
                }
            }
        }
        if let Some(edges) = graph.placements(u) {
            for e in edges {
                if matches!(e.elements, PlacementElements::Reference { .. }) {
                    add_edge(e.child, &e.transform);
                }
            }
        }
        for (child, mult) in per_child {
            let ci = child as usize;
            if ci < n {
                adj[ui].push((child, mult));
                indeg[ci] += 1;
                if !visited[ci] {
                    visited[ci] = true;
                    bfs.push_back(child);
                }
            }
        }
        for chunk in &cells[ui].chunks {
            for &child in &chunk.children {
                let ci = child as usize;
                if ci < n {
                    in_chunk[ci] = true;
                    if !visited[ci] {
                        visited[ci] = true;
                        bfs.push_back(child);
                    }
                }
            }
        }
    }

    // 2. Propagate total placement counts top-down via Kahn's topological sort.
    let mut total_instances = vec![0u64; n];
    let mut queue = VecDeque::new();
    for &u in &reachable {
        let ui = u as usize;
        if root_set[ui] {
            total_instances[ui] = 1;
        }
        if indeg[ui] == 0 {
            queue.push_back(u);
        }
    }
    let mut topo = Vec::with_capacity(reachable.len());
    while let Some(u) = queue.pop_front() {
        topo.push(u);
        let ui = u as usize;
        let base = total_instances[ui];
        for &(child, mult) in &adj[ui] {
            let ci = child as usize;
            total_instances[ci] =
                total_instances[ci].saturating_add(base.max(1).saturating_mul(mult));
            indeg[ci] -= 1;
            if indeg[ci] == 0 {
                queue.push_back(child);
            }
        }
    }

    // 3. Bottom-up subtree safety and depth check (for composite cell eligibility).
    let composite_allowed = max_depth.is_none();
    let mut subtree_ok = vec![false; n];
    let mut subtree_depth = vec![0usize; n];
    for &u in topo.iter().rev() {
        let ui = u as usize;
        let cell = &cells[ui];
        let mut ok = cell.safe
            && !has_unloaded_refs[ui]
            && cell.chunks.is_empty()
            && matches!(cell.extent, Extent::Known(_));
        let mut max_child_depth = 0usize;
        if ok && cell.has_children {
            for &(child, _) in &adj[ui] {
                let ci = child as usize;
                if !subtree_ok[ci] {
                    ok = false;
                    break;
                }
                max_child_depth = max_child_depth.max(subtree_depth[ci] + 1);
            }
        }
        if ok && max_child_depth <= STAMP_MAX_INTERNAL_DEPTH {
            subtree_ok[ui] = true;
            subtree_depth[ui] = max_child_depth;
        }
    }

    // 4. Evaluate per-node screen size, repetition, and element thresholds.
    let scale = view.grid.dbu_per_pixel;
    let scale_num = scale.num as u128;
    let scale_den = u128::from(scale.den);
    let min_px = u128::from(fold_px(precision_px, ks));
    // Keep local projected span <= 62 px so after D4/snapping `span <= 64 <= 64 * ks`
    // (guarantees Mode B always defers stamped cells into the single final detail pass).
    let max_px = u128::from(STAMP_MAX_PX - 2);

    for &u in &reachable {
        let ui = u as usize;
        if ui == 0 || !subtree_ok[ui] {
            continue;
        }
        if total_instances[ui] < 2 && !in_chunk[ui] {
            continue;
        }
        let cell = &cells[ui];
        let is_composite = cell.has_children || !graph.virtual_flattens(u).is_empty();
        if is_composite && !composite_allowed {
            continue;
        }
        let Extent::Known(local) = cell.extent else {
            continue;
        };
        let dx = local.min[0].abs_diff(local.max[0]);
        let dy = local.min[1].abs_diff(local.max[1]);
        let w_px = (u128::from(dx) * scale_den).div_ceil(scale_num);
        let h_px = (u128::from(dy) * scale_den).div_ceil(scale_num);
        let span_px = w_px.max(h_px);
        if span_px <= min_px || span_px > max_px {
            continue;
        }
        let total_elems = cell.expanded_elements.values().copied().fold(0u64, u64::saturating_add);
        if total_elems < STAMP_MIN_ELEMENTS || total_elems > STAMP_MAX_SUBTREE_ELEMENTS {
            continue;
        }
        eligible[ui] = true;
    }
    eligible
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ALL_PLANES, Budget, Raster, Shape, Spec};
    use laylark_view::budget::Usage;

    #[test]
    fn phase_4x4_quantization_is_exact_for_small_scales_and_bounded_for_large() {
        for d in 1..=4i64 {
            let scale = Ratio { num: d, den: 1 };
            for off in -25..=25i64 {
                let (base, q, canon) = quantize_phase_4x4([off, -off], [0, 0], scale).unwrap();
                assert!(q[0] < 4 && q[1] < 4);
                assert_eq!(i128::from(base[0]) * i128::from(d) + canon[0], i128::from(off));
                assert_eq!(i128::from(base[1]) * i128::from(d) + canon[1], i128::from(-off));
            }
        }
        // For arbitrary scales > 4, canonical midpoint differs by at most 1/8 pixel (<= d/8 + 1).
        for d in [5i64, 7, 10, 100, 1000, 1337] {
            let scale = Ratio { num: d, den: 1 };
            for off in -500..=500i64 {
                let (base, q, canon) = quantize_phase_4x4([off, 0], [37, 0], scale).unwrap();
                assert!(q[0] < 4);
                let recon = i128::from(base[0]) * i128::from(d) + canon[0];
                let exact = i128::from(off - 37);
                assert!(
                    recon.abs_diff(exact) <= (d as u128).div_ceil(8),
                    "d={d} off={off} recon={recon} exact={exact}"
                );
            }
        }
    }

    #[test]
    fn stamp_blit_matches_direct_paint_on_dense_and_sparse_across_clips() {
        let budget = Budget::new(Usage { limit: 16 << 20, ..Default::default() }, None).unwrap();
        let stamp_spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [-4, -4],
            width: 32,
            height: 32,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        let mut r_stamp = Raster::new(&budget, stamp_spec, 1_000_000).unwrap();
        r_stamp.set_subpixel_limit(2);
        r_stamp.paint(Shape::Rect([0, 0], [18, 14])).unwrap();
        r_stamp.paint(Shape::Text([7, 6])).unwrap();
        r_stamp.paint_micro([20, 20], [21, 21]).unwrap();
        let stamp_tile = r_stamp.finish().unwrap();
        let sl = StampLayer::from_tile(Layer(1, 0), 1, &stamp_tile).unwrap();
        let stamp = CellStamp::new([-4, -4], 32, 32, vec![sl]);

        // Test blitting at offsets spanning negative clips, 64-bit word boundaries, and right/top clips.
        for shift in [[-10i64, -8], [55, 60], [110, 115], [0, 0]] {
            let dst_spec = Spec {
                revision: 1,
                view: 1,
                layer: Layer(1, 0),
                group: 0,
                origin: [0, 0],
                width: 128,
                height: 128,
                step: 1,
                planes: ALL_PLANES,
                k: 1,
                cross_width: 1,
            };
            let mut expected = Raster::new(&budget, dst_spec, 1_000_000).unwrap();
            expected.set_subpixel_limit(2);
            expected
                .paint(Shape::Rect([shift[0], shift[1]], [shift[0] + 18, shift[1] + 14]))
                .unwrap();
            expected.paint(Shape::Text([shift[0] + 7, shift[1] + 6])).unwrap();
            expected
                .paint_micro([shift[0] + 20, shift[1] + 20], [shift[0] + 21, shift[1] + 21])
                .unwrap();
            let exp_tile = expected.finish().unwrap();

            let mut dense = Raster::new(&budget, dst_spec, 1_000_000).unwrap();
            dense.set_subpixel_limit(2);
            let dst_origin =
                [shift[0] + i64::from(stamp.origin[0]), shift[1] + i64::from(stamp.origin[1])];
            dense
                .blit_stamp_layer(dst_origin, stamp.width, stamp.row_words, &stamp.layers[0])
                .unwrap();
            let dense_tile = dense.finish().unwrap();

            for plane in ALL_PLANE_LIST {
                assert_eq!(
                    dense_tile.plane(plane).unwrap(),
                    exp_tile.plane(plane).unwrap(),
                    "dense plane {plane:?} mismatch at shift={shift:?}"
                );
            }
            assert_eq!(
                dense_tile.micro(),
                exp_tile.micro(),
                "dense micro mismatch at shift={shift:?}"
            );

            let mut sparse = Raster::sparse(&budget, dst_spec, 1_000_000, false).unwrap();
            sparse.set_subpixel_limit(2);
            sparse
                .blit_stamp_layer(dst_origin, stamp.width, stamp.row_words, &stamp.layers[0])
                .unwrap();
            sparse
                .extract(|_, changes| {
                    for plane in ALL_PLANE_LIST {
                        for y in 0..128usize {
                            for col in 0..2usize {
                                let got = changes.word(plane, col, y);
                                let mut want = 0u64;
                                for bit in 0..64usize {
                                    let top_row = (127 - y) as u16;
                                    let x = (col * 64 + bit) as u16;
                                    if exp_tile.sample(plane, x, top_row).unwrap() {
                                        want |= 1u64 << bit;
                                    }
                                }
                                assert_eq!(
                                    got, want,
                                    "sparse plane {plane:?} col={col} y={y} mismatch at shift={shift:?}"
                                );
                            }
                        }
                    }
                    for y in 0..128usize {
                        for col in 0..2usize {
                            let got = changes.micro_word(col, y);
                            let mut want = 0u64;
                            if let Some(m) = exp_tile.micro() {
                                let top_row = 127 - y;
                                for bit in 0..64usize {
                                    let idx = top_row * 128 + col * 64 + bit;
                                    if (m[idx / 8] >> (idx % 8)) & 1 != 0 {
                                        want |= 1u64 << bit;
                                    }
                                }
                            }
                            assert_eq!(
                                got, want,
                                "sparse micro col={col} y={y} mismatch at shift={shift:?}"
                            );
                        }
                    }
                    Ok(())
                })
                .unwrap();
        }
    }
}
