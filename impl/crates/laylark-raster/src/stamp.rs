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
    planner::{CellInfo, Stats, can_fold_cell, fold_extent, fold_px, union, use_shape_summary},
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
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
#[cfg(not(target_arch = "wasm32"))]
use std::{sync::Condvar, time::Duration};

pub const STAMP_SHARDS: usize = 32;
/// Maximum projected cell side (device pixels) eligible for `CellStamp`.
/// Leaves headroom for `halo <= STAMP_MAX_HALO` so stamp width stays `<= 128 px` (`<= 2` `u64` words).
pub const STAMP_MAX_PX: u64 = 64;
/// Minimum total visible elements inside a cell before building a `CellStamp`.
pub const STAMP_MIN_ELEMENTS: u64 = 32;
/// Minimum placements per distinct D4 orientation for a leaf cell to amortize phase buckets.
pub const STAMP_MIN_LEAF_PER_ORIENT: u64 = 32;
/// Minimum placements per distinct D4 orientation for a composite cell (multi-layer + foldable).
pub const STAMP_MIN_COMPOSITE_PER_ORIENT: u64 = 64;
/// Maximum subtree visible element count for a composite `CellStamp` (prevents tiny-bbox blowups).
pub const STAMP_MAX_SUBTREE_ELEMENTS: u64 = 100_000;
/// Maximum stroke halo allowed when constructing `<= 128 px` stamps.
pub const STAMP_MAX_HALO: u32 = 24;
/// Maximum internal hierarchy depth inside a single stamped composite cell.
pub const STAMP_MAX_INTERNAL_DEPTH: usize = 8;
/// Maximum deterministic worst-case byte footprint estimated across all scene layers present
/// in a cell (`active_layer_count * per_layer_bytes`). Prevents building multi-layer stamps
/// that exceed shard capacity and would be dropped uncached, while keeping eligibility 100%
/// invariant across Mode A, Mode B, Wasm, worker counts, and incremental layer toggles.
pub const STAMP_MAX_EST_BYTES: u64 = 512 << 10;
/// Maximum cached [`StampTopology`] entries per scene (retains default root `None` on eviction).
pub const MAX_STAMP_TOPOS: usize = 4;

type D4TransKey = (u16, Option<[u8; 8]>, Option<[u8; 8]>);

const D4_MATRICES: [[i8; 4]; 8] = [
    [1, 0, 0, 1],
    [0, -1, 1, 0],
    [-1, 0, 0, -1],
    [0, 1, -1, 0],
    [1, 0, 0, -1],
    [0, -1, -1, 0],
    [-1, 0, 0, 1],
    [0, 1, 1, 0],
];

const D4_IDENTITY_TRANS: u64 = 0x8040_2010_0804_0201;

#[inline]
fn d4_orientation(index: usize) -> Orientation {
    Orientation::new(D4_MATRICES[index]).unwrap_or_default()
}

#[inline]
fn compute_d4_transition(tr: laylark_record::Transform) -> u64 {
    let mut trans = 0u64;
    for p in 0..8usize {
        let bits = d4_orientation(p).child(tr).map_or(0xFFu8, |orient| 1u8 << d4_index(orient));
        trans |= u64::from(bits) << (p * 8);
    }
    trans
}

/// Encode an edge's exact D4 transition table as 8 packed bytes (`u64`):
/// byte `p` (`0..8`) holds the 8-bit bitmask of child D4 indices produced when
/// the parent orientation is `p` (handling relative rotations, reflections, and
/// GDS absolute-angle `STRANS & 2` transforms uniformly).
#[inline]
fn d4_edge_transition_cached(
    transform: &PlacementTransform,
    cache: &mut BTreeMap<D4TransKey, u64>,
) -> (u64, u64) {
    match transform {
        PlacementTransform::Gds { transform: tr, array, .. } => {
            let mult = match array {
                Some(a) => u64::from(a.columns).saturating_mul(u64::from(a.rows)).max(1),
                None => 1,
            };
            if *tr == laylark_record::Transform::default() {
                return (mult, D4_IDENTITY_TRANS);
            }
            let key = (tr.flags, tr.mag, tr.angle);
            let trans = *cache.entry(key).or_insert_with(|| compute_d4_transition(*tr));
            (mult, trans)
        }
        _ => (1, u64::MAX),
    }
}

#[cfg(test)]
#[inline]
fn d4_edge_transition(transform: &PlacementTransform) -> (u64, u64) {
    let mut cache = BTreeMap::new();
    d4_edge_transition_cached(transform, &mut cache)
}

#[inline]
fn d4_apply_transition(parent_mask: u8, trans: u64) -> u8 {
    let mut out = 0u8;
    let mut pm = parent_mask;
    while pm != 0 {
        let p = pm.trailing_zeros() as usize;
        pm &= pm - 1;
        out |= ((trans >> (p * 8)) & 0xFF) as u8;
    }
    out
}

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

/// Number of phase quantization buckets per axis for a given preview precision:
/// - `precision_px >= 4` (`HD 254`, `16`, `64`): `2` (`2x2 = 4` buckets, `<= ceil(d/4) DBU`
///   (~0.25 px) error, `4x` higher cache hit rate and `4x` fewer stamp builds).
/// - `precision_px < 4` (`p=2`): `4` (`4x4 = 16` buckets, `<= ceil(d/8) DBU` (~0.125 px) error).
#[inline]
pub fn stamp_phase_buckets(precision_px: u8) -> u8 {
    if precision_px >= 4 { 2 } else { 4 }
}

#[inline]
fn quantize_phase_buckets(
    offset_dbu: [i64; 2],
    anchor_dbu: [i64; 2],
    scale: Ratio,
    buckets: i128,
) -> Option<([i64; 2], [u8; 2], [i128; 2])> {
    if scale.num <= 0 || scale.den == 0 || buckets <= 0 {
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
        let q = ((rem * buckets) / d) as u8;
        let rem_min = (i128::from(q) * d + buckets - 1) / buckets;
        let rem_max = ((i128::from(q) + 1) * d - 1) / buckets;
        phase[i] = q;
        canon_rem[i] = (rem_min + rem_max) / 2;
    }
    Some((base_px, phase, canon_rem))
}

/// Decompose an instance origin `(offset_dbu - anchor_dbu) * scale.den / scale.num` using
/// precision-adaptive phase buckets (`2x2` for `precision_px >= 4`, `4x4` for `precision_px < 4`).
#[inline]
pub fn quantize_phase(
    offset_dbu: [i64; 2],
    anchor_dbu: [i64; 2],
    scale: Ratio,
    precision_px: u8,
) -> Option<([i64; 2], [u8; 2], [i128; 2])> {
    quantize_phase_buckets(
        offset_dbu,
        anchor_dbu,
        scale,
        i128::from(stamp_phase_buckets(precision_px)),
    )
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
    quantize_phase_buckets(offset_dbu, anchor_dbu, scale, 4)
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

#[inline]
fn read_bits_u64(raw: &[u8], bit_start: usize, count: usize) -> u64 {
    if count == 0 {
        return 0;
    }
    let byte_start = bit_start >> 3;
    let shift = bit_start & 7;
    let n = (shift + count).div_ceil(8);
    let mut val = 0u128;
    for (i, &b) in raw[byte_start..byte_start + n].iter().enumerate() {
        val |= u128::from(b) << (i * 8);
    }
    let shifted = (val >> shift) as u64;
    if count == 64 { shifted } else { shifted & ((1u64 << count) - 1) }
}

#[inline]
fn extract_row_words(raw: &[u8], base_bit: usize, width: usize) -> (u64, u64) {
    let w0 = read_bits_u64(raw, base_bit, width.min(64));
    let w1 = if width > 64 { read_bits_u64(raw, base_bit + 64, width - 64) } else { 0 };
    (w0, w1)
}

impl StampLayer {
    /// Extract all non-empty planes (including `micro`) from a finished dense `step == 1` [`Tile`]
    /// whose width is `<= 128` pixels using a zero-intermediate-allocation two-pass scan.
    /// Returns `None` if no pixel is set on any plane.
    pub fn from_tile(layer: Layer, stroke: u32, tile: &Tile<'_>) -> Option<Self> {
        let spec = tile.spec();
        if spec.step != 1 || spec.width == 0 || spec.height == 0 || spec.width > 128 {
            return None;
        }
        let width = usize::from(spec.width);
        let height = usize::from(spec.height);
        let row_words = width.div_ceil(64);

        // Pass 1: identify non-empty planes and global tight [y_lo, y_hi) with zero heap allocations.
        let mut raw_planes: [Option<&[u8]>; 10] = [None; 10];
        let mut plane_mask = 0u16;
        let mut has_micro = false;
        let mut y_lo = height;
        let mut y_hi = 0usize;

        let mut scan_bounds = |raw: &[u8]| -> bool {
            if raw.iter().all(|&b| b == 0) {
                return false;
            }
            let mut any = false;
            for y in 0..height {
                let top_row = height - 1 - y;
                let (w0, w1) = extract_row_words(raw, top_row * width, width);
                if (w0 | w1) != 0 {
                    any = true;
                    y_lo = y_lo.min(y);
                    y_hi = y_hi.max(y + 1);
                }
            }
            any
        };

        for plane in ALL_PLANE_LIST {
            if !spec.has(plane) {
                continue;
            }
            if let Ok(raw) = tile.plane(plane)
                && scan_bounds(raw)
            {
                plane_mask |= 1u16 << (plane as u8);
                raw_planes[plane as usize] = Some(raw);
            }
        }
        if let Some(raw_micro) = tile.micro()
            && scan_bounds(raw_micro)
        {
            has_micro = true;
            raw_planes[9] = Some(raw_micro);
        }

        if plane_mask == 0 && !has_micro {
            return None;
        }

        // Pass 2: single exact heap allocation directly into the packed output buffer.
        let active_rows = y_hi - y_lo;
        let plane_count = plane_mask.count_ones() as usize + usize::from(has_micro);
        let mut words = Vec::with_capacity(plane_count * active_rows * row_words);
        for raw in raw_planes.into_iter().flatten() {
            for y in y_lo..y_hi {
                let top_row = height - 1 - y;
                let (w0, w1) = extract_row_words(raw, top_row * width, width);
                words.push(w0);
                if row_words == 2 {
                    words.push(w1);
                }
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

#[cfg(not(target_arch = "wasm32"))]
enum InFlightState {
    Building,
    Ready(Arc<CellStamp>),
    Aborted,
}

struct InFlightSlot {
    #[cfg(not(target_arch = "wasm32"))]
    state: Mutex<InFlightState>,
    #[cfg(not(target_arch = "wasm32"))]
    cv: Condvar,
}

/// RAII claim for an in-flight `CellStamp` build. Guarantees all waiting worker threads
/// are woken even if the builder returns early (`Ok(None)`), errors (`Error::Stale`), or panics.
pub struct StampGuard<'a> {
    stamps: &'a SharedStamps,
    key: StampKey,
    slot: Arc<InFlightSlot>,
    completed: bool,
}

impl StampGuard<'_> {
    /// Publish the built stamp into the shard cache and wake all waiting threads.
    pub fn finish(mut self, stamp: Arc<CellStamp>) {
        self.completed = true;
        self.stamps.complete_in_flight(self.key, &self.slot, stamp);
    }
}

impl Drop for StampGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.stamps.abort_in_flight(self.key, &self.slot);
        }
    }
}

pub enum StampAcquire<'a> {
    /// Stamp was found in the cache or completed by an in-flight builder thread.
    Hit(Arc<CellStamp>),
    /// Caller holds the singleflight claim to build this `StampKey`.
    Build(StampGuard<'a>),
    /// Cache disabled or prior in-flight builder aborted; caller should fall back cleanly.
    Fallback,
}

struct StampShard {
    entries: BTreeMap<StampKey, Arc<CellStamp>>,
    in_flight: BTreeMap<StampKey, Arc<InFlightSlot>>,
    order: VecDeque<(StampKey, usize)>,
    bytes: usize,
}

/// Sharded, strictly budget-bounded shared `CellStamp` cache with deadlock-free singleflight.
pub struct SharedStamps {
    per_shard_cap: usize,
    shards: [Mutex<StampShard>; STAMP_SHARDS],
    hits: AtomicU64,
    misses: AtomicU64,
    dedup_waits: AtomicU64,
    evictions: AtomicU64,
}

impl SharedStamps {
    pub fn new(total_cap: usize) -> Self {
        let per_shard_cap = total_cap / STAMP_SHARDS;
        Self {
            per_shard_cap,
            shards: std::array::from_fn(|_| {
                Mutex::new(StampShard {
                    entries: BTreeMap::new(),
                    in_flight: BTreeMap::new(),
                    order: VecDeque::new(),
                    bytes: 0,
                })
            }),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            dedup_waits: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }

    pub fn for_budget(total_render_bytes: u64, worker_bytes: u64) -> Self {
        if total_render_bytes < (8 << 20) || worker_bytes < (4 << 20) {
            return Self::new(0);
        }
        let cap = usize::try_from((total_render_bytes / 16).clamp(256 << 10, 32 << 20))
            .unwrap_or(32 << 20);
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

    pub fn dedup_waits(&self) -> u64 {
        self.dedup_waits.load(Ordering::Relaxed)
    }

    pub fn evictions(&self) -> u64 {
        self.evictions.load(Ordering::Relaxed)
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
        h ^= h >> 16;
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

    /// Look up `key` or claim singleflight ownership to build it.
    ///
    /// Concurrent workers requesting the same `key` wait on its per-key `Condvar` (polling
    /// `cancel` every 2 ms so cancellation never hangs) and share the single built `Arc<CellStamp>`.
    pub fn acquire(&self, key: StampKey, cancel: &AtomicBool) -> Result<StampAcquire<'_>> {
        if self.per_shard_cap == 0 {
            return Ok(StampAcquire::Fallback);
        }
        let wait_slot = {
            let mut shard = self.shards[Self::shard_idx(key)].lock().unwrap();
            if let Some(stamp) = shard.entries.get(&key) {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(StampAcquire::Hit(Arc::clone(stamp)));
            }
            if let Some(slot) = shard.in_flight.get(&key) {
                Arc::clone(slot)
            } else {
                let slot = Arc::new(InFlightSlot {
                    #[cfg(not(target_arch = "wasm32"))]
                    state: Mutex::new(InFlightState::Building),
                    #[cfg(not(target_arch = "wasm32"))]
                    cv: Condvar::new(),
                });
                shard.in_flight.insert(key, Arc::clone(&slot));
                self.misses.fetch_add(1, Ordering::Relaxed);
                return Ok(StampAcquire::Build(StampGuard {
                    stamps: self,
                    key,
                    slot,
                    completed: false,
                }));
            }
        };

        self.dedup_waits.fetch_add(1, Ordering::Relaxed);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (wait_slot, cancel);
            return Ok(StampAcquire::Fallback);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut state = wait_slot.state.lock().unwrap();
            loop {
                match &*state {
                    InFlightState::Ready(stamp) => {
                        self.hits.fetch_add(1, Ordering::Relaxed);
                        return Ok(StampAcquire::Hit(Arc::clone(stamp)));
                    }
                    InFlightState::Aborted => {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(Error::Stale);
                        }
                        return Ok(StampAcquire::Fallback);
                    }
                    InFlightState::Building => {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(Error::Stale);
                        }
                        let (next, _) =
                            wait_slot.cv.wait_timeout(state, Duration::from_millis(2)).unwrap();
                        state = next;
                    }
                }
            }
        }
    }

    fn complete_in_flight(&self, key: StampKey, slot: &Arc<InFlightSlot>, stamp: Arc<CellStamp>) {
        let mut evicted: Vec<Arc<CellStamp>> = Vec::new();
        {
            let mut shard = self.shards[Self::shard_idx(key)].lock().unwrap();
            if shard.in_flight.get(&key).is_some_and(|s| Arc::ptr_eq(s, slot)) {
                shard.in_flight.remove(&key);
            }
            let cost = stamp.allocated_bytes().max(64);
            if cost <= self.per_shard_cap && !shard.entries.contains_key(&key) {
                self.evict_for_cost(&mut shard, cost, &mut evicted);
                shard.order.push_back((key, cost));
                shard.bytes = shard.bytes.saturating_add(cost);
                shard.entries.insert(key, Arc::clone(&stamp));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut st = slot.state.lock().unwrap();
            *st = InFlightState::Ready(stamp);
            slot.cv.notify_all();
        }
        // Drop evicted multi-layer CellStamps outside all shard locks.
        drop(evicted);
    }

    fn abort_in_flight(&self, key: StampKey, slot: &Arc<InFlightSlot>) {
        {
            let mut shard = self.shards[Self::shard_idx(key)]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if shard.in_flight.get(&key).is_some_and(|s| Arc::ptr_eq(s, slot)) {
                shard.in_flight.remove(&key);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut st = slot.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *st = InFlightState::Aborted;
            slot.cv.notify_all();
        }
    }

    fn evict_for_cost(
        &self,
        shard: &mut StampShard,
        cost: usize,
        evicted: &mut Vec<Arc<CellStamp>>,
    ) {
        let mut removed = 0u64;
        while shard.bytes.saturating_add(cost) > self.per_shard_cap {
            let Some((old_key, old_cost)) = shard.order.pop_front() else {
                evicted.extend(std::mem::take(&mut shard.entries).into_values());
                shard.bytes = 0;
                break;
            };
            if let Some(old) = shard.entries.remove(&old_key) {
                evicted.push(old);
                removed += 1;
            }
            shard.bytes = shard.bytes.saturating_sub(old_cost);
        }
        if removed > 0 {
            self.evictions.fetch_add(removed, Ordering::Relaxed);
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
        let mut evicted: Vec<Arc<CellStamp>> = Vec::new();
        {
            let mut shard = self.shards[Self::shard_idx(key)].lock().unwrap();
            if shard.entries.contains_key(&key) {
                return;
            }
            self.evict_for_cost(&mut shard, cost, &mut evicted);
            shard.order.push_back((key, cost));
            shard.bytes = shard.bytes.saturating_add(cost);
            shard.entries.insert(key, stamp);
        }
        drop(evicted);
    }
}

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

/// Viewport-independent DAG topology summary cached lazily per `(scene, root)` so per-frame
/// `CellStamp` eligibility runs in `O(V_reachable)` with zero placement-list re-scans.
pub struct StampTopology {
    node_count: usize,
    reachable: Vec<u32>,
    total_instances: Vec<u64>,
    orient_masks: Vec<u8>,
    subtree_ok: Vec<bool>,
    subtree_nodes: Vec<u64>,
    subtree_pages: Vec<u64>,
    is_composite: Vec<bool>,
    active_layer_count: Vec<u16>,
    root_extent: Extent,
}

impl StampTopology {
    pub fn build(graph: &Graph, cells: &[CellInfo], store: &dyn Inventory, roots: &[u32]) -> Self {
        let n = cells.len();
        let mut root_extent = Extent::Empty;
        for &r in roots {
            if let Some(nd) = graph.node(r) {
                root_extent = union(root_extent, nd.extent);
            }
        }
        if n <= 1 {
            return Self {
                node_count: n,
                reachable: Vec::new(),
                total_instances: vec![0; n],
                orient_masks: vec![0; n],
                subtree_ok: vec![false; n],
                subtree_nodes: vec![0; n],
                subtree_pages: vec![0; n],
                is_composite: vec![false; n],
                active_layer_count: vec![0; n],
                root_extent,
            };
        }

        // 1. Discover reachable nodes from `roots` and build resident DAG edge multiplicities,
        //    D4 orientation masks, and deferred-chunk multiplicity estimates in O(V + E).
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
        let mut has_unloaded_refs = vec![false; n];
        let mut adj: Vec<Vec<(u32, u64, u64)>> = vec![Vec::new(); n];
        let mut chunk_adj: Vec<Vec<(u32, u64)>> = vec![Vec::new(); n];
        let mut indeg = vec![0usize; n];
        let mut tr_cache: BTreeMap<D4TransKey, u64> = BTreeMap::new();
        while let Some(u) = bfs.pop_front() {
            let ui = u as usize;
            reachable.push(u);
            let mut per_child: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
            let mut add_edge = |child: u32, transform: &PlacementTransform| {
                let (mult, trans) = d4_edge_transition_cached(transform, &mut tr_cache);
                let entry = per_child.entry(child).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(mult);
                entry.1 |= trans;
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
            for (child, (mult, trans)) in per_child {
                let ci = child as usize;
                if ci < n {
                    adj[ui].push((child, mult, trans));
                    indeg[ci] += 1;
                    if !visited[ci] {
                        visited[ci] = true;
                        bfs.push_back(child);
                    }
                }
            }
            let mut per_chunk_child: BTreeMap<u32, u64> = BTreeMap::new();
            for chunk in &cells[ui].chunks {
                let distinct = chunk.children.len().max(1);
                // Only divide `chunk.count / distinct` on uniform/near-uniform chunks (`<= 4`
                // distinct children); mixed chunks credit 1 occurrence per chunk so unique
                // macros sharing a chunk with repeated standard cells are never overestimated.
                let avg_mult =
                    if distinct <= 4 { (chunk.count / distinct).max(1) as u64 } else { 1 };
                for &child in &chunk.children {
                    let ci = child as usize;
                    if ci < n {
                        let entry = per_chunk_child.entry(child).or_insert(0);
                        *entry = entry.saturating_add(avg_mult);
                        if !visited[ci] {
                            visited[ci] = true;
                            bfs.push_back(child);
                        }
                    }
                }
            }
            for (child, est_mult) in per_chunk_child {
                let ci = child as usize;
                chunk_adj[ui].push((child, est_mult));
                indeg[ci] += 1;
            }
        }

        // 2. Propagate total placement counts and distinct D4 orientation masks top-down via Kahn's sort.
        let mut total_instances = vec![0u64; n];
        let mut orient_masks = vec![0u8; n];
        let mut queue = VecDeque::new();
        for &u in &reachable {
            let ui = u as usize;
            if root_set[ui] {
                total_instances[ui] = 1;
                orient_masks[ui] = 1u8;
            }
            if indeg[ui] == 0 {
                queue.push_back(u);
            }
        }
        let mut topo = Vec::with_capacity(reachable.len());
        while let Some(u) = queue.pop_front() {
            topo.push(u);
            let ui = u as usize;
            let base = total_instances[ui].max(1);
            let pmask = if orient_masks[ui] != 0 { orient_masks[ui] } else { 1u8 };
            for &(child, mult, edge_trans) in &adj[ui] {
                let ci = child as usize;
                total_instances[ci] = total_instances[ci].saturating_add(base.saturating_mul(mult));
                orient_masks[ci] |= d4_apply_transition(pmask, edge_trans);
                indeg[ci] -= 1;
                if indeg[ci] == 0 {
                    queue.push_back(child);
                }
            }
            for &(child, est_mult) in &chunk_adj[ui] {
                let ci = child as usize;
                total_instances[ci] =
                    total_instances[ci].saturating_add(base.saturating_mul(est_mult));
                if orient_masks[ci] == 0 {
                    orient_masks[ci] = pmask;
                }
                indeg[ci] -= 1;
                if indeg[ci] == 0 {
                    queue.push_back(child);
                }
            }
        }

        // 3. Bottom-up subtree safety, depth, and visibility-independent expanded node/page bounds.
        let mut subtree_ok = vec![false; n];
        let mut subtree_depth = vec![0usize; n];
        let mut subtree_nodes = vec![0u64; n];
        let mut subtree_pages = vec![0u64; n];
        let mut is_composite = vec![false; n];
        let mut active_layer_count = vec![0u16; n];
        let seg_pages = |owner: u32, seg_hash: Option<laylark_record::Hash>| -> u64 {
            seg_hash.and_then(|h| store.segment(owner, h)).map_or(0, |s| s.directory().len() as u64)
        };
        let mut vf_memo: Vec<Option<(u64, u64)>> = vec![None; n];
        let mut vf_visiting = vec![false; n];
        let mut vf_totals = |root: u32| -> (u64, u64) {
            let ri = root as usize;
            if ri >= n {
                return (0, 0);
            }
            if let Some(cached) = vf_memo[ri] {
                return cached;
            }
            if graph.virtual_flattens(root).is_empty() {
                vf_memo[ri] = Some((0, 0));
                return (0, 0);
            }
            let mut stack = vec![(root, false)];
            while let Some((cur, done)) = stack.pop() {
                let ci = cur as usize;
                if ci >= n || vf_memo[ci].is_some() {
                    continue;
                }
                if done {
                    vf_visiting[ci] = false;
                    let mut nodes = 0u64;
                    let mut pages = 0u64;
                    for span in graph.virtual_flattens(cur) {
                        let seg_hash = span
                            .flat_segment
                            .or_else(|| graph.node(span.donor).and_then(|nd| nd.segment));
                        let sp = seg_pages(span.donor, seg_hash);
                        let (dn, dp) = vf_memo
                            .get(span.donor as usize)
                            .and_then(|&v| v)
                            .unwrap_or((u64::MAX, u64::MAX));
                        nodes = nodes.saturating_add(1).saturating_add(dn);
                        pages = pages.saturating_add(sp).saturating_add(dp);
                    }
                    vf_memo[ci] = Some((nodes, pages));
                } else if !vf_visiting[ci] {
                    vf_visiting[ci] = true;
                    stack.push((cur, true));
                    for span in graph.virtual_flattens(cur) {
                        let di = span.donor as usize;
                        if di < n && vf_memo[di].is_none() && !vf_visiting[di] {
                            stack.push((span.donor, false));
                        }
                    }
                }
            }
            vf_memo[ri].unwrap_or((u64::MAX, u64::MAX))
        };
        for &u in topo.iter().rev() {
            let ui = u as usize;
            let cell = &cells[ui];
            let has_vf = !graph.virtual_flattens(u).is_empty();
            is_composite[ui] = cell.has_children || has_vf;
            let node_ref = graph.node(u);
            let layer_cnt: u32 = node_ref
                .as_ref()
                .map_or(0, |nd| nd.layer_words.iter().map(|w| w.count_ones()).sum());
            active_layer_count[ui] = layer_cnt.min(u32::from(u16::MAX)) as u16;
            let mut ok = cell.safe
                && !has_unloaded_refs[ui]
                && cell.chunks.is_empty()
                && matches!(cell.extent, Extent::Known(_));
            let mut max_child_depth = 0usize;
            let own_pages = seg_pages(u, node_ref.and_then(|nd| nd.segment));
            let (v_nodes, v_pages) = vf_totals(u);
            let mut total_nodes = 1u64.saturating_add(v_nodes);
            let mut total_pages = own_pages.saturating_add(v_pages);
            if ok && cell.has_children {
                for &(child, mult, _) in &adj[ui] {
                    let ci = child as usize;
                    if !subtree_ok[ci] {
                        ok = false;
                        break;
                    }
                    max_child_depth = max_child_depth.max(subtree_depth[ci] + 1);
                    total_nodes =
                        total_nodes.saturating_add(mult.saturating_mul(subtree_nodes[ci]));
                    total_pages =
                        total_pages.saturating_add(mult.saturating_mul(subtree_pages[ci]));
                }
            }
            if ok && max_child_depth <= STAMP_MAX_INTERNAL_DEPTH {
                subtree_ok[ui] = true;
                subtree_depth[ui] = max_child_depth;
                subtree_nodes[ui] = total_nodes;
                subtree_pages[ui] = total_pages;
            }
        }

        Self {
            node_count: n,
            reachable,
            total_instances,
            orient_masks,
            subtree_ok,
            subtree_nodes,
            subtree_pages,
            is_composite,
            active_layer_count,
            root_extent,
        }
    }

    /// Construct a zero-allocation empty topology (used for invalid/out-of-range roots).
    pub fn empty() -> Self {
        Self {
            node_count: 0,
            reachable: Vec::new(),
            total_instances: Vec::new(),
            orient_masks: Vec::new(),
            subtree_ok: Vec::new(),
            subtree_nodes: Vec::new(),
            subtree_pages: Vec::new(),
            is_composite: Vec::new(),
            active_layer_count: Vec::new(),
            root_extent: Extent::Empty,
        }
    }

    /// Approximate resident heap + struct footprint in bytes for memory budget accounting.
    pub fn approx_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.reachable.capacity() * std::mem::size_of::<u32>()
            + self.total_instances.capacity() * std::mem::size_of::<u64>()
            + self.orient_masks.capacity() * std::mem::size_of::<u8>()
            + self.subtree_ok.capacity() * std::mem::size_of::<bool>()
            + self.subtree_nodes.capacity() * std::mem::size_of::<u64>()
            + self.subtree_pages.capacity() * std::mem::size_of::<u64>()
            + self.is_composite.capacity() * std::mem::size_of::<bool>()
            + self.active_layer_count.capacity() * std::mem::size_of::<u16>()
    }

    pub fn total_instances(&self, node: u32) -> u64 {
        self.total_instances.get(node as usize).copied().unwrap_or(0)
    }

    pub fn root_extent(&self) -> Extent {
        self.root_extent
    }
}

fn viewport_area_ratio(
    view: Viewport,
    view_rect_px: Option<[i32; 4]>,
    root_extent: Extent,
) -> (u128, u128) {
    let Some([rx, ry, rr, rt]) = view_rect_px else {
        return (1, 1);
    };
    if rx >= rr || ry >= rt {
        return (0, 1);
    }
    let Extent::Known(rb) = root_extent else {
        return (1, 1);
    };
    let rw = i128::from(rb.max[0]) - i128::from(rb.min[0]);
    let rh = i128::from(rb.max[1]) - i128::from(rb.min[1]);
    if rw <= 0 || rh <= 0 {
        return (1, 1);
    }
    let scale = view.grid.dbu_per_pixel;
    let num = i128::from(scale.num);
    let den = i128::from(scale.den);
    let anchor_x = i128::from(view.grid.center[0].num);
    let anchor_y = i128::from(view.grid.center[1].num);
    let vx0 = anchor_x + (i128::from(rx) * num).div_euclid(den);
    let vx1 = anchor_x + (i128::from(rr) * num).div_euclid(den);
    let vy0 = anchor_y + (i128::from(ry) * num).div_euclid(den);
    let vy1 = anchor_y + (i128::from(rt) * num).div_euclid(den);
    let ix0 = vx0.max(i128::from(rb.min[0]));
    let ix1 = vx1.min(i128::from(rb.max[0]));
    let iy0 = vy0.max(i128::from(rb.min[1]));
    let iy1 = vy1.min(i128::from(rb.max[1]));
    if ix0 >= ix1 || iy0 >= iy1 {
        return (0, 1);
    }
    let iw = (ix1 - ix0) as u128;
    let ih = (iy1 - iy0) as u128;
    let rw_u = rw as u128;
    let rh_u = rh as u128;
    if let (Some(vis_area), Some(root_area)) = (iw.checked_mul(ih), rw_u.checked_mul(rh_u))
        && root_area > 0
    {
        (vis_area.min(root_area), root_area)
    } else {
        let root_area = (rw_u >> 32).saturating_mul(rh_u >> 32);
        if root_area > 0 {
            ((iw >> 32).saturating_mul(ih >> 32).min(root_area), root_area)
        } else {
            (1, 1)
        }
    }
}

#[inline]
fn scale_u64_ratio(total: u64, num: u128, den: u128) -> u64 {
    if total == 0 || num == 0 || den == 0 {
        return 0;
    }
    if num >= den {
        return total;
    }
    let (n, d) = if den > (1u128 << 64) {
        let shift = 128 - den.leading_zeros() - 64;
        (num >> shift, (den >> shift).max(1))
    } else {
        (num, den)
    };
    ((u128::from(total) * n) / d) as u64
}

/// Evaluate per-node `CellStamp` eligibility in `O(V_reachable)` using a precomputed
/// [`StampTopology`], viewport-area instance scaling, safe `fold_extent` sizing, and a
/// deterministic scene-wide worst-case memory gate (`STAMP_MAX_EST_BYTES`).
#[allow(clippy::too_many_arguments)]
pub fn compute_stamp_eligible_with_topology(
    topo: &StampTopology,
    cells: &[CellInfo],
    stats: &Stats,
    view: Viewport,
    view_rect_px: Option<[i32; 4]>,
    precision_px: u8,
    ks: u32,
    exact_strict: bool,
    max_depth: Option<u32>,
    eff_filter: ObjectFilter,
    has_provenance: bool,
    max_halo: u32,
) -> Vec<bool> {
    let n = cells.len().min(topo.node_count);
    let mut eligible = vec![false; cells.len()];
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

    let (area_num, area_den) = viewport_area_ratio(view, view_rect_px, topo.root_extent);
    if area_num == 0 {
        return eligible;
    }

    let composite_allowed = max_depth.is_none();
    let scale = view.grid.dbu_per_pixel;
    let scale_num = scale.num as u128;
    let scale_den = u128::from(scale.den);
    let fold_limit_px = u128::from(fold_px(precision_px, ks));
    // Keep local projected span <= 62 px so after D4/snapping `span <= 64 <= 64 * ks`
    // (guarantees Mode B always defers stamped cells into the single final detail pass).
    let max_px = u128::from(STAMP_MAX_PX - 2);
    let halo_pad = u64::from(max_halo.max(3)) + 2;

    for &u in &topo.reachable {
        let ui = u as usize;
        if ui == 0 || ui >= n || !topo.subtree_ok[ui] {
            continue;
        }
        let cell = &cells[ui];
        let is_composite = topo.is_composite[ui];
        if is_composite && !composite_allowed {
            continue;
        }
        let orient_count = u64::from(topo.orient_masks[ui].count_ones()).max(1);
        let min_per_orient =
            if is_composite { STAMP_MIN_COMPOSITE_PER_ORIENT } else { STAMP_MIN_LEAF_PER_ORIENT };
        let visible_instances = scale_u64_ratio(topo.total_instances[ui], area_num, area_den);
        if visible_instances / orient_count < min_per_orient {
            continue;
        }
        let Extent::Known(local) = fold_extent(cell, cell.extent, eff_filter) else {
            continue;
        };
        let dx = local.min[0].abs_diff(local.max[0]);
        let dy = local.min[1].abs_diff(local.max[1]);
        let w_px = (u128::from(dx) * scale_den).div_ceil(scale_num);
        let h_px = (u128::from(dy) * scale_den).div_ceil(scale_num);
        let span_px = w_px.max(h_px);
        let min_px = if can_fold_cell(cell, eff_filter, max_depth) { fold_limit_px } else { 0 };
        if (min_px > 0 && span_px <= min_px) || span_px > max_px {
            continue;
        }
        let max_layer_elems = cell.expanded_elements.values().copied().max().unwrap_or(0);
        if !(STAMP_MIN_ELEMENTS..=STAMP_MAX_SUBTREE_ELEMENTS).contains(&max_layer_elems)
            || topo.subtree_nodes[ui] > STAMP_MAX_SUBTREE_ELEMENTS
            || topo.subtree_pages[ui] > STAMP_MAX_SUBTREE_ELEMENTS
        {
            continue;
        }
        let active_layers: u64 = if use_shape_summary(cell, eff_filter) {
            cell.shape_layer_words.as_deref().map_or(u64::from(topo.active_layer_count[ui]), |ws| {
                ws.iter().map(|w| u64::from(w.count_ones())).sum()
            })
        } else {
            u64::from(topo.active_layer_count[ui])
        };
        if active_layers == 0 {
            continue;
        }
        let short_side = (w_px.min(h_px) as u64).saturating_add(2 * halo_pad + 1).min(128);
        let long_side = (w_px.max(h_px) as u64).saturating_add(2 * halo_pad + 1).min(128);
        let plane_words =
            (short_side * long_side.div_ceil(64)).max(long_side * short_side.div_ceil(64));
        let est_bytes = active_layers.saturating_mul(48u64.saturating_add(4 * plane_words * 8));
        if est_bytes > STAMP_MAX_EST_BYTES {
            continue;
        }
        eligible[ui] = true;
    }
    eligible
}

/// Compute per-node `CellStamp` eligibility deterministically across Native Direct, Cached,
/// and Wasm engines.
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
    let topo = StampTopology::build(graph, cells, store, roots);
    compute_stamp_eligible_with_topology(
        &topo,
        cells,
        stats,
        view,
        None,
        precision_px,
        ks,
        exact_strict,
        max_depth,
        eff_filter,
        has_provenance,
        max_halo,
    )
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

    #[test]
    fn stamp_layer_from_tile_zero_alloc_bitpack_widths_and_reset_dense() {
        let budget = Budget::new(Usage { limit: 16 << 20, ..Default::default() }, None).unwrap();
        let mut scratch: Option<Raster<'_>> = None;

        // Verify empty tile returns None and non-empty widths spanning byte & 64-bit word boundaries match.
        for width in [1u16, 7, 8, 9, 63, 64, 65, 97, 128] {
            let height = 24u16;
            let spec = Spec {
                revision: 1,
                view: 1,
                layer: Layer(2, 0),
                group: 0,
                origin: [0, 0],
                width,
                height,
                step: 1,
                planes: ALL_PLANES,
                k: 1,
                cross_width: 1,
            };
            if let Some(r) = scratch.as_mut() {
                r.reset_dense(spec, 1_000_000).unwrap();
            } else {
                scratch = Some(Raster::new(&budget, spec, 1_000_000).unwrap());
            }
            let r = scratch.as_mut().unwrap();
            assert!(
                StampLayer::from_tile(Layer(2, 0), 1, r.tile_ref().unwrap()).is_none(),
                "empty tile must return None for width={width}"
            );

            r.set_subpixel_limit(2);
            let w_i64 = i64::from(width);
            r.paint(Shape::Rect([0, 3], [w_i64.min(7), 8])).unwrap();
            if width > 10 {
                r.paint(Shape::Rect([w_i64 - 4, 15], [w_i64, 21])).unwrap();
            }
            r.paint_micro([0, 1], [1, 2]).unwrap();
            let tile = r.tile_ref().unwrap();
            let sl = StampLayer::from_tile(Layer(2, 0), 1, tile).unwrap();
            assert_eq!(sl.y_lo, 1);
            assert!(sl.has_micro);

            let mut dst = Raster::new(&budget, spec, 1_000_000).unwrap();
            dst.set_subpixel_limit(2);
            dst.blit_stamp_layer([0, 0], width, width.div_ceil(64), &sl).unwrap();
            let dst_tile = dst.finish().unwrap();
            for plane in ALL_PLANE_LIST {
                assert_eq!(
                    dst_tile.plane(plane).unwrap(),
                    tile.plane(plane).unwrap(),
                    "plane {plane:?} mismatch at width={width}"
                );
            }
            assert_eq!(dst_tile.micro(), tile.micro(), "micro mismatch at width={width}");
        }
    }

    #[test]
    fn d4_abs_angle_transition_drops_parent_rotation_and_keeps_reflection_parity() {
        let abs0 = PlacementTransform::Gds {
            origin: [0, 0],
            transform: laylark_record::Transform { flags: 2, mag: None, angle: None },
            array: None,
        };
        let (mult, trans) = d4_edge_transition(&abs0);
        assert_eq!(mult, 1);

        // 4 rotated non-reflected parents (0, 90, 180, 270 deg) collapse to 1 child orientation.
        let four_rots = 0b0000_1111u8;
        let out_rot = d4_apply_transition(four_rots, trans);
        assert_eq!(out_rot.count_ones(), 1);
        assert_eq!(out_rot, 1u8 << 0);

        // Adding any mirrored parent preserves reflection parity -> exactly 2 child orientations.
        let with_mirror = four_rots | (1u8 << 5);
        let out_mirror = d4_apply_transition(with_mirror, trans);
        assert_eq!(out_mirror.count_ones(), 2);
        assert_eq!(out_mirror, (1u8 << 0) | (1u8 << 4));

        // Absolute 90 deg + reflect X (`STRANS = 0x8002`) must match `Orientation::child` for all 8 parents.
        let abs90_mx = PlacementTransform::Gds {
            origin: [0, 0],
            transform: laylark_record::Transform {
                flags: 0x8002,
                mag: None,
                angle: Some([0x42, 0x5A, 0, 0, 0, 0, 0, 0]),
            },
            array: None,
        };
        let (_, trans90) = d4_edge_transition(&abs90_mx);
        for p in 0..8usize {
            let expected = d4_orientation(p)
                .child(laylark_record::Transform {
                    flags: 0x8002,
                    mag: None,
                    angle: Some([0x42, 0x5A, 0, 0, 0, 0, 0, 0]),
                })
                .unwrap();
            assert_eq!(d4_apply_transition(1u8 << p, trans90), 1u8 << d4_index(expected));
        }
    }

    #[test]
    fn reset_dense_is_fail_closed_on_error() {
        let budget = Budget::new(Usage { limit: 16 << 20, ..Default::default() }, None).unwrap();
        let valid_spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [0, 0],
            width: 16,
            height: 16,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        let mut raster = Raster::new(&budget, valid_spec, 1_000_000).unwrap();
        raster.paint(Shape::Rect([2, 2], [10, 10])).unwrap();
        assert!(raster.tile_ref().is_ok());

        // Failing `reset_dense` (e.g. zero work budget) must leave the raster failed rather than
        // exposing stale pixels from the previous stamp.
        assert!(raster.reset_dense(valid_spec, 0).is_err());
        assert!(matches!(raster.tile_ref(), Err(Error::Reduce)));
        assert!(matches!(raster.finish(), Err(Error::Reduce)));
    }

    #[test]
    fn quantize_phase_adaptive_2x2_and_4x4_bounds() {
        assert_eq!(stamp_phase_buckets(2), 4);
        assert_eq!(stamp_phase_buckets(3), 4);
        assert_eq!(stamp_phase_buckets(4), 2);
        assert_eq!(stamp_phase_buckets(16), 2);
        assert_eq!(stamp_phase_buckets(64), 2);
        assert_eq!(stamp_phase_buckets(254), 2);

        // 2x2 mode (p >= 4): exact for d in 1..=2, <= ceil(d / 4) for all d > 2.
        for d in 1..=2i64 {
            let scale = Ratio { num: d, den: 1 };
            for off in -25..=25i64 {
                let (base, q, canon) = quantize_phase([off, -off], [0, 0], scale, 254).unwrap();
                assert!(q[0] < 2 && q[1] < 2);
                assert_eq!(i128::from(base[0]) * i128::from(d) + canon[0], i128::from(off));
                assert_eq!(i128::from(base[1]) * i128::from(d) + canon[1], i128::from(-off));
            }
        }
        for d in [3i64, 5, 7, 10, 100, 1000, 1337] {
            let scale = Ratio { num: d, den: 1 };
            for off in -500..=500i64 {
                let hd = quantize_phase([off, 0], [37, 0], scale, 254).unwrap();
                let p16 = quantize_phase([off, 0], [37, 0], scale, 16).unwrap();
                assert_eq!(hd, p16, "2x2 phase must match across precision_px >= 4");
                assert!(hd.1[0] < 2);
                let recon = i128::from(hd.0[0]) * i128::from(d) + hd.2[0];
                let exact = i128::from(off - 37);
                assert!(
                    recon.abs_diff(exact) <= (d as u128).div_ceil(4),
                    "2x2 error exceeded 0.25 px: d={d} off={off} recon={recon} exact={exact}"
                );
                // p=2 must match quantize_phase_4x4 bit-for-bit.
                assert_eq!(
                    quantize_phase([off, 0], [37, 0], scale, 2).unwrap(),
                    quantize_phase_4x4([off, 0], [37, 0], scale).unwrap()
                );
            }
        }
    }

    #[test]
    fn viewport_area_scaling_max_est_bytes_and_min_px_zero_dead_zone() {
        let root_ext = Extent::Known(Bounds { min: [0, 0], max: [100_000, 100_000] });
        let view = Viewport {
            device_box: Bounds { min: [-500, -500], max: [500, 500] },
            grid: Grid {
                center: [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }],
                dbu_per_pixel: Ratio { num: 100, den: 1 },
                dpr: Ratio { num: 1, den: 1 },
                offset: [0, 0],
                cross_width: 1,
                halo: false,
            },
            credit: 1_000_000,
        };

        // Full chip covers 100% area; z10 (100x100 px = 10k x 10k DBU) covers 1%; disjoint = 0%.
        let (fn_, fd) = viewport_area_ratio(view, Some([0, 0, 1000, 1000]), root_ext);
        assert_eq!(scale_u64_ratio(64, fn_, fd), 64);
        let (z10n, z10d) = viewport_area_ratio(view, Some([0, 0, 100, 100]), root_ext);
        assert_eq!(scale_u64_ratio(64, z10n, z10d), 0);
        assert_eq!(scale_u64_ratio(5000, z10n, z10d), 50);
        let (dn, dd) = viewport_area_ratio(view, Some([-200, -200, -100, -100]), root_ext);
        assert_eq!(scale_u64_ratio(10_000, dn, dd), 0);

        // Build synthetic topology with 3 candidate leaves:
        // node 1: normal 20x20 px leaf, 64 instances -> admitted on full, skipped on z10.
        // node 2: text-bearing cell with shape_layer_words=None (so !can_fold_cell when text=false),
        //         4x4 px (<= fold_px=8 at p=254), 64 instances -> min_px=0 admits it (no dead zone!).
        // node 3: 60x60 px cell touching 256 layers -> est_bytes > 512 KiB -> rejected deterministically.
        let topo = StampTopology {
            node_count: 4,
            reachable: vec![0, 1, 2, 3],
            total_instances: vec![1, 64, 64, 64],
            orient_masks: vec![1, 1, 1, 1],
            subtree_ok: vec![false, true, true, true],
            subtree_nodes: vec![1, 1, 1, 1],
            subtree_pages: vec![1, 1, 1, 1],
            is_composite: vec![true, false, false, false],
            active_layer_count: vec![1, 2, 2, 256],
            root_extent: root_ext,
        };
        let make_cell = |size_dbu: i64, has_text: bool| {
            let mut c = CellInfo {
                extent: Extent::Known(Bounds { min: [0, 0], max: [size_dbu, size_dbu] }),
                shape_extent: Extent::Known(Bounds { min: [0, 0], max: [size_dbu, size_dbu] }),
                safe: true,
                has_own_shapes: true,
                has_subtree_shapes: true,
                has_own_text: has_text,
                has_subtree_text: has_text,
                ..Default::default()
            };
            c.expanded_elements.insert(Layer(1, 0), 64);
            c
        };
        let cells = vec![
            CellInfo::default(),
            make_cell(2000, false),
            make_cell(400, true), // 4 px <= fold_px(254, 1) == 8, and shape_layer_words == None
            make_cell(6000, false),
        ];
        let stats = Stats::default();
        let filter_no_text = ObjectFilter { text: false, ..Default::default() };

        let elig_full = compute_stamp_eligible_with_topology(
            &topo,
            &cells,
            &stats,
            view,
            Some([0, 0, 1000, 1000]),
            254,
            1,
            false,
            None,
            filter_no_text,
            false,
            3,
        );
        assert!(elig_full[1], "node 1 (20px, 64x, full view) must be eligible");
        assert!(
            elig_full[2],
            "node 2 (4px <= fold_px, !can_fold_cell) must be eligible via min_px=0"
        );
        assert!(!elig_full[3], "node 3 (60px x 256 layers > STAMP_MAX_EST_BYTES) must be rejected");

        let elig_z10 = compute_stamp_eligible_with_topology(
            &topo,
            &cells,
            &stats,
            view,
            Some([0, 0, 100, 100]),
            254,
            1,
            false,
            None,
            filter_no_text,
            false,
            3,
        );
        assert!(
            !elig_z10[1] && !elig_z10[2],
            "z10 (1% area) scales 64 instances to 0 < 32 and must skip stamps"
        );
    }
}
