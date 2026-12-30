//! Shared OS-free RGBA contract and Mode A direct layer-bitmap kernel.
//! Patch rows and rects are y-up and relative to the immutable anchor.
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap)]

use crate::{
    ALL_PLANES, Budget, ElementFilter, Error, Layer, Raster, Result, Shape, SpatialPage, Spec,
    Tile,
    engine::{LocalPage, Orientation, Page, Part, SizeFilter, paint_filtered},
    planner::{
        CellInfo, Disk, Layout, Stats, StreamEvent, Template, collapse_frame_array,
        is_standalone_gds, skip_px,
    },
    project,
    rgba::{
        CellFrameStyle, Pixel, ResolvedPass, StyleSnapshot, background, compose_ink, padded_width,
        tile_has_ink,
    },
    stamp::{
        CellStamp, SharedStamps, StampAcquire, StampKey, StampLayer, d4_index, direct_layer_key,
        quantize_phase, stamp_bounds_px, stamp_filter_sig, stamp_viewport,
    },
};
use laylark_record::{
    Bounds, Hash,
    graph::{Extent, Graph, Placement, PlacementElements, PlacementTransform},
    sidecar::ContentIndex,
};
use laylark_view::{
    budget::Class,
    query::{CellAction, CellDisplay, ObjectFilter, Store, resolve_cell_action},
    session::{Begin, Grid, Key, Ratio, Scope, Stamp, Target, Viewport},
    traverse::Inventory,
    vector::Limits,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub const SCRATCH: u64 = 24 << 20;
pub const PAGE_WORK: u64 = 32_000_000;
pub const ROWS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RgbaStage {
    Center,
    Surround,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum EngineMode {
    #[default]
    Auto,
    Direct,
    Cached,
}

pub struct RgbaRenderRequest {
    pub root: Option<u32>,
    pub max_depth: Option<u32>,
    pub generation: String,
    pub token: u64,
    pub attempt: u32,
    pub dbu_per_px: Ratio,
    pub anchor_dbu: [i64; 2],
    pub anchor_world_px: [i64; 2],
    pub rect_rel_px: [i32; 4],
    pub ks: u32,
    pub precision_px: u8,
    pub stage: RgbaStage,
    pub engine_mode: EngineMode,
    /// Strict exact-coverage contract (used by headless CLI `laylark render`):
    /// enforces `precision_px == 0`, disables `subpixel_limit` folding, and propagates
    /// `Reduce`/`Capacity`/`Unsupported` as hard errors instead of silent layer drops.
    pub exact_strict: bool,
    /// Optional explicit projection viewport (e.g. half-DBU center and non-centered
    /// device box from `laylark-render`). When `None`, derived from `anchor_dbu`/`dbu_per_px`.
    pub viewport_override: Option<Viewport>,
    pub object_filter: ObjectFilter,
    pub style: StyleSnapshot,
}

pub struct RgbaPatch<'a> {
    pub progress_done: u32,
    pub progress_total: u32,
    pub rect_rel_px: [i32; 4],
    pub attempt: u32,
    pub codec: u8,
    /// Empty on progress-only notifications. No surface area is committed.
    pub rgba: &'a [Pixel],
    pub complete: bool,
}

pub type PublishRgba<'a> = dyn Fn(RgbaPatch<'_>) + Sync + 'a;

#[derive(Default, Debug)]
pub struct RgbaStreamSummary {
    pub cancelled: bool,
    pub unsupported: bool,
    pub degraded_layers: BTreeSet<Layer>,
    /// Physical layers that actually produced visible ink in the output surface.
    pub drawn_layers: BTreeSet<Layer>,
    pub active_engine: &'static str,
    pub mask_cache_bytes: u64,
    pub folded_count: u64,
    pub elapsed_ms: u64,
}

pub fn center_order(n: usize) -> Vec<usize> {
    let mid = n / 2;
    let mut order: Vec<_> = (0..n).collect();
    order.sort_by_key(|&i| i.abs_diff(mid));
    order
}

pub fn frame_layer_words(graph: &Graph, layers: &[Layer]) -> Vec<u64> {
    let mut words = vec![0u64; graph.layers().len().div_ceil(64)];
    for &layer in layers {
        if let Ok(idx) = graph.layers().binary_search(&layer) {
            words[idx / 64] |= 1 << (idx % 64);
        }
    }
    words
}

pub fn band_rect(q: &RgbaRenderRequest, band: usize) -> [i32; 4] {
    let [x, y, r, t] = q.rect_rel_px;
    let bottom = y + (band * ROWS) as i32;
    [x, bottom, r, t.min(bottom + ROWS as i32)]
}

pub fn alloc_pixels(len: usize, bg: Pixel) -> Result<Vec<Pixel>> {
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| Error::Capacity)?;
    data.resize(len, bg);
    Ok(data)
}

// Expanded page visits include hierarchy multiplicity. Temper their skew
// because dense layers share decoding and many visits fold to a single rect.
pub fn pass_weight(expanded: u64) -> u64 {
    64 + expanded.isqrt()
}

pub fn band_groups(count: usize, bands: usize) -> Vec<Range<usize>> {
    let width = bands.min(count);
    let mut lo = count / 2 - width / 2;
    let mut hi = lo + width;
    let mut order = Vec::new();
    order.push(lo..hi);
    while lo > 0 || hi < count {
        if lo > 0 {
            let next = lo.saturating_sub(bands);
            order.push(next..lo);
            lo = next;
        }
        if hi < count {
            let next = (hi + bands).min(count);
            order.push(hi..next);
            hi = next;
        }
    }
    order
}

impl RgbaRenderRequest {
    pub fn effective_filter(&self, graph: &Graph) -> ObjectFilter {
        let mut f = self.object_filter.normalize_for_standalone_gds(is_standalone_gds(graph));
        f.text &= self.style.draw_text_origins;
        f
    }

    pub fn pass_active(pass: &ResolvedPass, filter: ObjectFilter, draw_text_origins: bool) -> bool {
        if pass.layers.is_empty() {
            return false;
        }
        let allow_shapes = filter.shapes || filter.pins;
        let allow_text = filter.text && draw_text_origins;
        let has_shapes =
            allow_shapes && (pass.fill.is_some() || pass.frame.is_some() || pass.cross.is_some());
        has_shapes || (allow_text && pass.text.is_some())
    }

    pub fn resolved_cell_frames(&self, graph: &Graph) -> Option<CellFrameStyle> {
        let eff = self.effective_filter(graph);
        let need_frames = self.max_depth.is_some()
            || eff.cells == CellDisplay::Frame
            || eff.external_gds == CellDisplay::Frame;
        if !need_frames {
            return None;
        }
        if let Some(cf) = &self.style.cell_frames {
            let mut out = cf.clone();
            if out.visible_layers.is_empty() {
                out.visible_layers =
                    self.style.passes.iter().flat_map(|p| p.layers.iter().copied()).collect();
            }
            return (!out.visible_layers.is_empty()).then_some(out);
        }
        let visible_layers: Vec<Layer> =
            self.style.passes.iter().flat_map(|p| p.layers.iter().copied()).collect();
        if visible_layers.is_empty() {
            return None;
        }
        Some(CellFrameStyle {
            cell_stroke: [8, 121, 98],
            cell_fill: None,
            ext_stroke: [180, 83, 9],
            ext_fill: None,
            dash: Vec::new(),
            visible_layers,
        })
    }

    pub fn roots<'a>(&'a self, graph: &'a Graph) -> &'a [u32] {
        self.root.as_ref().map(std::slice::from_ref).unwrap_or_else(|| graph.roots())
    }

    pub fn skip(&self) -> u32 {
        skip_px(self.precision_px, self.ks)
    }

    pub fn viewport(&self) -> Viewport {
        if let Some(vp) = self.viewport_override {
            return vp;
        }
        Viewport {
            grid: Grid {
                center: self.anchor_dbu.map(|num| Ratio { num, den: 1 }),
                offset: [0, 0],
                dbu_per_pixel: self.dbu_per_px,
                dpr: Ratio { num: i64::from(self.ks), den: 1 },
                cross_width: self.ks,
                halo: true,
            },
            // Only the midpoint enters projection. Every strip uses this exact grid.
            device_box: Bounds { min: [-1; 2], max: [1; 2] },
            credit: u64::MAX,
        }
    }

    pub fn dimensions(&self) -> io::Result<[usize; 2]> {
        let [x, y, r, t] = self.rect_rel_px;
        let size = [r.saturating_sub(x), t.saturating_sub(y)];
        if (self.exact_strict && self.precision_px != 0)
            || !matches!(self.precision_px, 0 | 1 | 2 | 16 | 64 | 254)
            || !(1..=32).contains(&self.ks)
            || self.dbu_per_px.num <= 0
            || self.dbu_per_px.den == 0
            || size.iter().any(|s| !(1..=8192).contains(s))
            || i64::from(size[0]) * i64::from(size[1]) > 48 << 20
            || self.rect_rel_px.iter().any(|v| v.unsigned_abs() > i32::MAX as u32 - 65536)
            || self.style.passes.iter().any(|p| p.width > 256)
        {
            return Err(io::Error::other("invalid RGBA request"));
        }
        Ok(size.map(|n| n as usize))
    }
}

pub const LEAF_SHARDS: usize = 16;

struct LeafShard {
    entries: BTreeMap<(Hash, u32), Option<Arc<LocalPage>>>,
    order: VecDeque<((Hash, u32), usize)>,
    bytes: usize,
}

pub enum LeafLookup {
    Hit(Arc<LocalPage>),
    Uncacheable,
    Miss,
}

/// Sharded, budget-bounded decoded `LocalPage` cache shared across layers, stripes,
/// worker threads, and coarse/detail passes within a single RGBA render.
pub struct SharedLeaves {
    per_shard_cap: usize,
    max_elements: u64,
    max_bytes: u32,
    shards: [Mutex<LeafShard>; LEAF_SHARDS],
    hits: AtomicU64,
}

impl SharedLeaves {
    pub fn new(total_cap: usize) -> Self {
        let (max_elements, max_bytes) = if total_cap < (512 << 10) {
            (256, 8192)
        } else if total_cap < (2 << 20) {
            (2048, 32_768)
        } else {
            (4096, 65_536)
        };
        let per_shard_cap = total_cap / LEAF_SHARDS;
        Self {
            per_shard_cap,
            max_elements,
            max_bytes,
            shards: std::array::from_fn(|_| {
                Mutex::new(LeafShard { entries: BTreeMap::new(), order: VecDeque::new(), bytes: 0 })
            }),
            hits: AtomicU64::new(0),
        }
    }

    pub fn for_budget(memory_budget: u64) -> Self {
        let cap = if memory_budget < (1 << 20) {
            0
        } else if memory_budget < (8 << 20) {
            256 << 10
        } else if memory_budget < (32 << 20) {
            1 << 20
        } else {
            usize::try_from((memory_budget / 16).clamp(1 << 20, 16 << 20)).unwrap_or(16 << 20)
        };
        Self::new(cap)
    }

    pub fn total_cap(&self) -> usize {
        self.per_shard_cap.saturating_mul(LEAF_SHARDS)
    }

    pub fn max_elements(&self) -> u64 {
        self.max_elements
    }

    pub fn max_bytes(&self) -> u32 {
        self.max_bytes
    }

    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    pub fn per_shard_cap(&self) -> usize {
        self.per_shard_cap
    }

    pub fn shard_accounting(&self) -> [(usize, usize, usize); LEAF_SHARDS] {
        std::array::from_fn(|i| {
            let s = self.shards[i].lock().unwrap();
            (s.bytes, s.entries.len(), s.order.len())
        })
    }

    fn shard_idx(p: Page) -> usize {
        let h =
            u32::from_le_bytes([p.segment.0[0], p.segment.0[1], p.segment.0[2], p.segment.0[3]]);
        (h.wrapping_mul(31).wrapping_add(p.page) as usize) & (LEAF_SHARDS - 1)
    }

    pub fn get(&self, p: Page) -> LeafLookup {
        if self.per_shard_cap == 0 {
            return LeafLookup::Uncacheable;
        }
        let shard = self.shards[Self::shard_idx(p)].lock().unwrap();
        match shard.entries.get(&(p.segment, p.page)) {
            Some(Some(local)) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                LeafLookup::Hit(Arc::clone(local))
            }
            Some(None) => LeafLookup::Uncacheable,
            None => LeafLookup::Miss,
        }
    }

    pub fn insert(&self, p: Page, mut leaf: Option<Arc<LocalPage>>) {
        const NEGATIVE_ENTRY_COST: usize = 128;
        if self.per_shard_cap == 0 {
            return;
        }
        let key = (p.segment, p.page);
        if leaf.as_ref().is_some_and(|v| v.allocated_bytes() > self.per_shard_cap) {
            leaf = None;
        }
        let cost = leaf
            .as_ref()
            .map_or(NEGATIVE_ENTRY_COST, |v| v.allocated_bytes().max(NEGATIVE_ENTRY_COST));
        if cost > self.per_shard_cap {
            return;
        }
        let mut evicted: Vec<Option<Arc<LocalPage>>> = Vec::new();
        {
            let mut shard = self.shards[Self::shard_idx(p)].lock().unwrap();
            if shard.entries.contains_key(&key) {
                return;
            }
            while shard.bytes.saturating_add(cost) > self.per_shard_cap {
                let Some((old_key, old_cost)) = shard.order.pop_front() else {
                    evicted.extend(std::mem::take(&mut shard.entries).into_values());
                    shard.bytes = 0;
                    break;
                };
                if let Some(old) = shard.entries.remove(&old_key) {
                    evicted.push(old);
                }
                shard.bytes = shard.bytes.saturating_sub(old_cost);
            }
            shard.order.push_back((key, cost));
            shard.bytes = shard.bytes.saturating_add(cost);
            shard.entries.insert(key, leaf);
        }
        drop(evicted);
    }
}

type LeafSlot = Option<(Hash, u32, Option<Arc<LocalPage>>)>;

/// Request-local direct-mapped cache. A small or medium decoded leaf can be instanced
/// millions of times. Capacity scales automatically with the available worker budget.
#[derive(Default)]
pub struct Leaves {
    capacity: usize,
    max_elements: u64,
    max_bytes: u32,
    bytes: usize,
    slots: Vec<LeafSlot>,
}

impl Leaves {
    pub fn new() -> Self {
        Self::for_budget(64 << 20)
    }

    pub fn for_budget(budget_bytes: u64) -> Self {
        let (capacity, max_elements, max_bytes, slots) = if budget_bytes < (8 << 20) {
            (256 << 10, 256, 8192, 64)
        } else if budget_bytes < (32 << 20) {
            (1 << 20, 2048, 32_768, 128)
        } else {
            (4 << 20, 4096, 65_536, 256)
        };
        Self {
            capacity,
            max_elements,
            max_bytes,
            bytes: 0,
            slots: (0..slots).map(|_| None).collect(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn mixed(capacity: usize) -> Self {
        Self {
            capacity,
            max_elements: 4096,
            max_bytes: 65_536,
            bytes: 0,
            slots: (0..512).map(|_| None).collect(),
        }
    }

    pub fn prepare_mixed(&mut self, p: Page, budget: &Budget<'_>, store: &dyn Store) {
        let slot = self.slot(p);
        if self.slots[slot].as_ref().is_some_and(|v| (v.0, v.1) == (p.segment, p.page)) {
            return;
        }
        let leaf = LocalPage::mixed(budget, p, store).ok().map(Arc::new);
        let bytes = |l: &Option<Arc<LocalPage>>| l.as_ref().map_or(0, |v| v.allocated_bytes());
        if let Some((_, _, old)) = self.slots[slot].take() {
            self.bytes -= bytes(&old);
        }
        if self.bytes + bytes(&leaf) > self.capacity {
            self.slots.fill_with(|| None);
            self.bytes = 0;
        }
        self.bytes += bytes(&leaf);
        self.slots[slot] = Some((p.segment, p.page, leaf));
    }

    fn slot(&self, p: Page) -> usize {
        let h =
            u32::from_le_bytes([p.segment.0[0], p.segment.0[1], p.segment.0[2], p.segment.0[3]]);
        (h.wrapping_mul(31).wrapping_add(p.page) as usize) % self.slots.len()
    }

    pub fn get(&self, p: Page) -> Option<Arc<LocalPage>> {
        let (seg, page, leaf) = self.slots[self.slot(p)].as_ref()?;
        if (p.segment, p.page) == (*seg, *page) { leaf.as_ref().map(Arc::clone) } else { None }
    }

    pub fn prepare(
        &mut self,
        p: Page,
        budget: &Budget<'_>,
        store: &dyn Store,
        inventory: &dyn Inventory,
    ) {
        let slot = self.slot(p);
        if self.slots[slot].as_ref().is_some_and(|v| (v.0, v.1) == (p.segment, p.page)) {
            return;
        }
        let Some(entry) =
            inventory.segment(p.node, p.segment).and_then(|s| s.directory().get(p.page as usize))
        else {
            return;
        };
        let leaf =
            if entry.element_count <= self.max_elements && entry.byte_length <= self.max_bytes {
                LocalPage::mixed(budget, p, store).ok().map(Arc::new)
            } else {
                None
            };
        let cost = |l: &Option<Arc<LocalPage>>| l.as_ref().map_or(0, |v| v.allocated_bytes());
        if let Some((_, _, old)) = self.slots[slot].take() {
            self.bytes = self.bytes.saturating_sub(cost(&old));
        }
        let next_cost = cost(&leaf);
        if next_cost > self.capacity {
            self.slots[slot] = Some((p.segment, p.page, None));
            return;
        }
        if self.bytes.saturating_add(next_cost) > self.capacity {
            self.slots.fill_with(|| None);
            self.bytes = 0;
        }
        self.bytes = self.bytes.saturating_add(next_cost);
        self.slots[slot] = Some((p.segment, p.page, leaf));
    }
}

/// Borrowed view of read-only scene metadata used by the shared RGBA kernel.
#[derive(Clone, Copy)]
pub struct SceneView<'a> {
    pub graph: &'a Graph,
    pub index: &'a ContentIndex,
    pub cells: &'a [CellInfo],
    pub stats: &'a Stats,
    pub sidecar: Option<&'a [u8]>,
}

/// Hierarchy inventory plus optional disk-backed deferred chunk reader.
pub trait LayerPlanner: Inventory {
    fn disk(&self) -> Option<&dyn Disk> {
        None
    }
}

/// Page and external-blob byte loader used while streaming a single RGBA pass.
pub trait RgbaPageStore: Store {
    fn check_cancel(&self) -> Result<()>;
    fn clear_active(&mut self);
    fn load_page(&mut self, page: Page, need_prov: bool) -> Result<()>;
    /// Optional 2D spatial rectangle index for already-loaded large simple pages.
    fn spatial_page(&mut self, _page: Page) -> Result<Option<Arc<SpatialPage>>> {
        Ok(None)
    }
    /// Load missing external blob `hash` if not already active. Returns `true` when newly
    /// supplied and the caller should retry painting, or `false` if already active.
    fn supply_blob(&mut self, hash: Hash) -> Result<bool>;
}

/// Host abstraction bridging both native (`laylark-serve`) and Wasm (`laylark-wasm`) to the
/// single shared direct RGBA kernel.
pub trait LayerSource {
    fn scene(&self) -> SceneView<'_>;
    fn view(&self) -> Viewport;
    fn cancel(&self) -> &AtomicBool;
    /// Optional render-wide shared `LocalPage` leaf cache reused across layers and worker threads.
    fn shared_leaves(&self) -> Option<&SharedLeaves> {
        None
    }
    /// Optional render-wide shared preview `CellStamp` cache (`!exact_strict && precision_px >= 2`).
    fn shared_stamps(&self) -> Option<&SharedStamps> {
        None
    }
    /// Optional precomputed per-cell stamp eligibility mask aligned with `scene().cells`.
    fn stamp_eligible(&self) -> Option<&[bool]> {
        None
    }
    fn with_layer_workers<'b, R>(
        &self,
        band: usize,
        layer: Layer,
        attempt: u32,
        budget: &'b Budget<'b>,
        run: impl FnOnce(&dyn LayerPlanner, &mut dyn RgbaPageStore) -> Result<R>,
    ) -> Result<R>;
}

// The request contract caps height at 8192, hence at most 128 bands.
// Keep this plan independent of the worker count and of raster dimensions.
pub struct DirectPass<'a> {
    pub style: &'a ResolvedPass,
    pub stroke: u32,
    pub halo: u16,
    pub layers: Vec<(Layer, u128)>,
    pub bands: u128,
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) { Err(Error::Stale) } else { Ok(()) }
}

pub fn candidates<S: LayerSource>(
    src: &S,
    q: &RgbaRenderRequest,
    layer: Layer,
    pad: i64,
) -> Result<u128> {
    let graph = src.scene().graph;
    let Ok(index) = graph.layers().binary_search(&layer) else { return Ok(0) };
    let [x, y, r, t] = q.rect_rel_px.map(i64::from);
    let view = src.view();
    let cancel = src.cancel();
    let mut bands = 0;
    for &root in q.roots(graph) {
        check_cancel(cancel)?;
        let node = graph.node(root).ok_or(Error::Stale)?;
        if !node.layer_words.get(index / 64).is_some_and(|word| word & (1 << (index % 64)) != 0) {
            continue;
        }
        // Match Walk::visible including the stroke pad *and* the mask halo.
        // An unknown or overflowing envelope cannot safely reject a band.
        let bounds = match node.extent {
            Extent::Empty => continue,
            Extent::Unknown => return Ok(u128::MAX),
            Extent::Known(b) => b,
        };
        let (Ok(a), Ok(b)) = (project(view, bounds.min), project(view, bounds.max)) else {
            return Ok(u128::MAX);
        };
        if a[0].saturating_sub(pad) >= r || b[0].saturating_add(pad) < x {
            continue;
        }
        let lo = a[1].saturating_sub(pad).max(y);
        let hi = b[1].saturating_add(pad).min(t - 1);
        if lo <= hi {
            let first = (lo - y) / ROWS as i64;
            let last = (hi - y) / ROWS as i64;
            bands |= (u128::MAX << first) & (u128::MAX >> (127 - last));
        }
    }
    Ok(bands)
}

pub fn plan<'a, S: LayerSource>(src: &S, q: &'a RgbaRenderRequest) -> Result<Vec<DirectPass<'a>>> {
    let filter = q.effective_filter(src.scene().graph);
    let cancel = src.cancel();
    let mut passes = Vec::new();
    for style in &q.style.passes {
        check_cancel(cancel)?;
        if !RgbaRenderRequest::pass_active(style, filter, q.style.draw_text_origins) {
            continue;
        }
        let stroke = q.ks * u32::from(style.width.max(1));
        let halo = stroke.max(3) as u16;
        let mut pass = DirectPass { style, stroke, halo, layers: Vec::new(), bands: 0 };
        for &layer in &style.layers {
            let bands = candidates(src, q, layer, i64::from(halo) + i64::from(stroke) + 1)?;
            if bands != 0 {
                pass.layers.push((layer, bands));
                pass.bands |= bands;
            }
        }
        if pass.bands != 0 {
            passes.push(pass);
        }
    }
    Ok(passes)
}

impl DirectPass<'_> {
    // Defer admission until the first Part, including folded device rectangles.
    // A root envelope may intersect every strip while its geometry hits only one.
    #[expect(clippy::too_many_arguments, reason = "shared direct pass mask entry")]
    pub fn mask<'b, S: LayerSource>(
        &self,
        src: &S,
        q: &RgbaRenderRequest,
        budget: &'b Budget<'b>,
        band: usize,
        bits: u128,
        chunk_done: &mut dyn FnMut(),
        rect: [i32; 4],
    ) -> Result<(Option<Tile<'b>>, u64)> {
        let (tile, folded, _) =
            self.mask_with_layers(src, q, budget, band, bits, chunk_done, rect)?;
        Ok((tile, folded))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared direct pass mask entry with active layers"
    )]
    pub fn mask_with_layers<'b, S: LayerSource>(
        &self,
        src: &S,
        q: &RgbaRenderRequest,
        budget: &'b Budget<'b>,
        band: usize,
        bits: u128,
        chunk_done: &mut dyn FnMut(),
        [x, y, r, t]: [i32; 4],
    ) -> Result<(Option<Tile<'b>>, u64, Vec<Layer>)> {
        let halo = i32::from(self.halo);
        let origin = [x - halo, y - halo];
        let covered_box =
            Bounds { min: origin.map(i64::from), max: [i64::from(r + halo), i64::from(t + halo)] };
        let scene = src.scene();
        let cancel = src.cancel();
        let mut view = src.view();
        view.grid.cross_width = self.stroke;
        let mut raster = None;
        let mut combined: Option<Tile<'b>> = None;
        let mut folded = 0;
        let mut active_layers = Vec::new();
        // Split per-layer ink accounting for multi-layer passes in headless CLI renders
        // (`exact_strict` or explicit `viewport_override`) so halo-only or folded-away
        // layers are never falsely reported into `drawn_layers` / `--legend`, while
        // keeping single-layer passes and interactive viewers on the zero-overhead path.
        let split_ink_check =
            (q.exact_strict || q.viewport_override.is_some()) && self.layers.len() > 1;
        let eff_filter = q.effective_filter(scene.graph);
        let ef = ElementFilter {
            shapes: eff_filter.shapes,
            text: eff_filter.text,
            pins: eff_filter.pins,
        };
        let need_prov = ef.needs_provenance() && !scene.index.provenance.is_empty();
        let use_leaves = !need_prov;
        let shared_leaves = src.shared_leaves();
        let shared_stamps =
            if !q.exact_strict && q.precision_px >= 2 && eff_filter.shapes && !need_prov {
                src.shared_stamps().filter(|s| s.enabled())
            } else {
                None
            };
        let stamp_eligible = shared_stamps.and_then(|_| src.stamp_eligible());
        let filter_sig = stamp_filter_sig(ef, q.style.draw_text_origins);
        let mut _local_leaves_lease = None;
        let mut local_leaves = if shared_leaves.is_none() {
            let avail = budget.usage().limit.saturating_sub(budget.managed_bytes());
            if avail >= (1 << 20) {
                let candidate = Leaves::for_budget(avail);
                match budget.reserve(Class::Scratch, candidate.capacity() as u64) {
                    Ok(lease) => {
                        _local_leaves_lease = Some(lease);
                        Some(candidate)
                    }
                    Err(_) => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        for &(layer, bands) in &self.layers {
            check_cancel(cancel)?;
            if bands & bits == 0 {
                continue;
            }
            let begin = Begin {
                key: Key {
                    stamp: Stamp { revision: 1, view: 1 },
                    request: band as u64 + 1,
                    tx_id: band as u64 + 1,
                },
                expected: None,
                scope: Scope {
                    layer,
                    group: 0,
                    step: 1,
                    target: Target::Tiles { plane_mask: ALL_PLANES },
                    covered_box,
                },
            };
            let mut touched = false;
            let mut layer_raster = None;
            let mut stamp_scratch: Option<Raster<'b>> = None;
            folded +=
                src.with_layer_workers(band, layer, q.attempt, budget, |planner, pages| {
                    let layout = Layout {
                        graph: scene.graph,
                        index: scene.index,
                        cells: scene.cells,
                        stats: scene.stats,
                        store: planner,
                        disk: planner.disk(),
                        sidecar: scene.sidecar,
                    };
                    layout.stream_with_stamps(
                        begin,
                        view,
                        budget,
                        cancel,
                        q.precision_px,
                        q.root,
                        q.max_depth,
                        eff_filter,
                        stamp_eligible,
                        chunk_done,
                        &mut |event| {
                            pages.check_cancel()?;
                            let slot =
                                if split_ink_check { &mut layer_raster } else { &mut raster };
                            let ensure_target = |slot: &mut Option<Raster<'b>>| {
                                if slot.is_none() {
                                    let work_limit = if q.exact_strict {
                                        u64::MAX / 4
                                    } else {
                                        // A taller traversal replaces multiple independent
                                        // 64-row work accounts, not their aggregate cap.
                                        5_000_000_000 * (t - y).unsigned_abs().div_ceil(64) as u64
                                    };
                                    let mut fresh = Raster::new(
                                        budget,
                                        Spec {
                                            revision: begin.key.stamp.revision,
                                            view: begin.key.stamp.view,
                                            layer,
                                            group: 0,
                                            origin,
                                            width: padded_width((r - x) as u16, self.halo)?,
                                            height: (t - y) as u16 + 2 * self.halo,
                                            step: 1,
                                            planes: ALL_PLANES,
                                            k: self.stroke,
                                            cross_width: self.stroke,
                                        },
                                        work_limit,
                                    )?;
                                    if !q.exact_strict {
                                        fresh.set_subpixel_limit(
                                            crate::planner::subpixel_limit_px(q.precision_px, q.ks),
                                        );
                                    }
                                    fresh.set_element_filter(ef);
                                    *slot = Some(fresh);
                                }
                                Ok::<_, Error>(())
                            };
                            if let StreamEvent::CellStamp { node, linear, offset } = event {
                                let Some(stamps) = shared_stamps else {
                                    return Ok(false);
                                };
                                let cell = &scene.cells[node as usize];
                                let Extent::Known(local) =
                                    crate::planner::fold_extent(cell, cell.extent, eff_filter)
                                else {
                                    return Ok(false);
                                };
                                let Some((base_px, [qx, qy], canon_rem)) = quantize_phase(
                                    offset,
                                    q.anchor_dbu,
                                    q.dbu_per_px,
                                    q.precision_px,
                                ) else {
                                    return Ok(false);
                                };
                                let key = StampKey {
                                    cell_id: node,
                                    layer_key: direct_layer_key(layer, self.stroke),
                                    orient: d4_index(linear),
                                    phase_x_q4: qx,
                                    phase_y_q4: qy,
                                    filter_sig,
                                    precision_px: q.precision_px,
                                    ks: q.ks as u8,
                                };
                                let stamp = match stamps.acquire(key, cancel)? {
                                    StampAcquire::Hit(s) => s,
                                    StampAcquire::Fallback => return Ok(false),
                                    StampAcquire::Build(guard) => {
                                        let Some(mut sview) = stamp_viewport(view, canon_rem)
                                        else {
                                            return Ok(false);
                                        };
                                        sview.grid.cross_width = self.stroke;
                                        let Some((so, sw, sh)) = stamp_bounds_px(
                                            sview,
                                            linear,
                                            local,
                                            self.stroke.max(3),
                                        )?
                                        else {
                                            return Ok(false);
                                        };
                                        let stamp_spec = Spec {
                                            revision: begin.key.stamp.revision,
                                            view: begin.key.stamp.view,
                                            layer,
                                            group: 0,
                                            origin: so,
                                            width: sw,
                                            height: sh,
                                            step: 1,
                                            planes: ALL_PLANES,
                                            k: self.stroke,
                                            cross_width: self.stroke,
                                        };
                                        if let Some(sr) = stamp_scratch.as_mut() {
                                            sr.reset_dense(stamp_spec, 5_000_000_000)?;
                                        } else {
                                            stamp_scratch = Some(Raster::new(
                                                budget,
                                                stamp_spec,
                                                5_000_000_000,
                                            )?);
                                        }
                                        let sr = stamp_scratch.as_mut().unwrap();
                                        sr.set_subpixel_limit(crate::planner::subpixel_limit_px(
                                            q.precision_px,
                                            q.ks,
                                        ));
                                        sr.set_element_filter(ef);
                                        let sbegin = Begin {
                                            scope: Scope {
                                                covered_box: Bounds {
                                                    min: [i64::from(so[0]), i64::from(so[1])],
                                                    max: [
                                                        i64::from(so[0]) + i64::from(sw),
                                                        i64::from(so[1]) + i64::from(sh),
                                                    ],
                                                },
                                                ..begin.scope
                                            },
                                            ..begin
                                        };
                                        layout.stream_subtree(
                                            node,
                                            linear,
                                            sbegin,
                                            sview,
                                            budget,
                                            cancel,
                                            q.precision_px,
                                            eff_filter,
                                            &mut |sub_part| {
                                                pages.check_cancel()?;
                                                pages.clear_active();
                                                if let Part::Page(p) = sub_part {
                                                    if use_leaves {
                                                        if let Some(shared) = shared_leaves {
                                                            if let LeafLookup::Hit(local) =
                                                                shared.get(p)
                                                            {
                                                                return local.paint_filtered(
                                                                    sr,
                                                                    sview,
                                                                    p,
                                                                    layer,
                                                                    &mut SizeFilter::new(q.skip()),
                                                                );
                                                            }
                                                        } else if let Some(local) = local_leaves
                                                            .as_ref()
                                                            .and_then(|l| l.get(p))
                                                        {
                                                            return local.paint_filtered(
                                                                sr,
                                                                sview,
                                                                p,
                                                                layer,
                                                                &mut SizeFilter::new(q.skip()),
                                                            );
                                                        }
                                                    }
                                                    pages.load_page(p, false)?;
                                                    if let Some(spatial) =
                                                        pages.spatial_page(p)?.filter(|sp| {
                                                            sp.matches(p.segment, p.page_hash)
                                                        })
                                                        && spatial.has_layer(layer)
                                                    {
                                                        return spatial.paint_layer(
                                                            sr,
                                                            sview,
                                                            p,
                                                            layer,
                                                            &mut SizeFilter::new(q.skip()),
                                                        );
                                                    }
                                                    if use_leaves
                                                        && let Some(shared) = shared_leaves
                                                    {
                                                        match shared.get(p) {
                                                            LeafLookup::Hit(local) => {
                                                                return local.paint_filtered(
                                                                    sr,
                                                                    sview,
                                                                    p,
                                                                    layer,
                                                                    &mut SizeFilter::new(q.skip()),
                                                                );
                                                            }
                                                            LeafLookup::Miss => {
                                                                let built = planner
                                                                    .segment(p.node, p.segment)
                                                                    .and_then(|s| {
                                                                        s.directory()
                                                                            .get(p.page as usize)
                                                                    })
                                                                    .filter(|e| {
                                                                        e.element_count
                                                                            <= shared.max_elements()
                                                                            && e.byte_length
                                                                                <= shared
                                                                                    .max_bytes()
                                                                    })
                                                                    .and_then(|_| {
                                                                        LocalPage::mixed(
                                                                            budget, p, pages,
                                                                        )
                                                                        .ok()
                                                                        .map(Arc::new)
                                                                    });
                                                                shared.insert(p, built.clone());
                                                                if let Some(local) = built {
                                                                    return local.paint_filtered(
                                                                        sr,
                                                                        sview,
                                                                        p,
                                                                        layer,
                                                                        &mut SizeFilter::new(
                                                                            q.skip(),
                                                                        ),
                                                                    );
                                                                }
                                                            }
                                                            LeafLookup::Uncacheable => {}
                                                        }
                                                    }
                                                }
                                                let limits = Limits {
                                                    unit_scale: true,
                                                    frame_bytes: 65536,
                                                    path_scratch: 1 << 20,
                                                    work: (sr.tile.work / 2).min(PAGE_WORK),
                                                };
                                                loop {
                                                    pages.check_cancel()?;
                                                    match paint_filtered(
                                                        sr,
                                                        layer,
                                                        sview,
                                                        sub_part,
                                                        pages,
                                                        limits,
                                                        q.skip(),
                                                    ) {
                                                        Err(Error::MissingBlob(h))
                                                            if pages.supply_blob(h)? => {}
                                                        result => return result,
                                                    }
                                                }
                                            },
                                        )?;
                                        let tile = sr.tile_ref()?;
                                        let layers =
                                            StampLayer::from_tile(layer, self.stroke, tile)
                                                .into_iter()
                                                .collect();
                                        let built = Arc::new(CellStamp::new(so, sw, sh, layers));
                                        guard.finish(Arc::clone(&built));
                                        built
                                    }
                                };
                                if let Some(sl) = stamp.layers.first() {
                                    touched = true;
                                    ensure_target(slot)?;
                                    let target = slot.as_mut().unwrap();
                                    let dst_origin = [
                                        base_px[0] + i64::from(stamp.origin[0]),
                                        base_px[1] + i64::from(stamp.origin[1]),
                                    ];
                                    target.blit_stamp_layer(
                                        dst_origin,
                                        stamp.width,
                                        stamp.row_words,
                                        sl,
                                    )?;
                                }
                                return Ok(true);
                            }
                            let StreamEvent::Part(part) = event else {
                                return Ok(false);
                            };
                            touched = true;
                            ensure_target(slot)?;
                            let target = slot.as_mut().unwrap();
                            pages.clear_active();
                            if let Part::Page(p) = part {
                                if use_leaves {
                                    if let Some(shared) = shared_leaves {
                                        if let LeafLookup::Hit(local) = shared.get(p) {
                                            local.paint_filtered(
                                                target,
                                                view,
                                                p,
                                                layer,
                                                &mut SizeFilter::new(q.skip()),
                                            )?;
                                            return Ok(false);
                                        }
                                    } else if let Some(local) =
                                        local_leaves.as_ref().and_then(|l| l.get(p))
                                    {
                                        local.paint_filtered(
                                            target,
                                            view,
                                            p,
                                            layer,
                                            &mut SizeFilter::new(q.skip()),
                                        )?;
                                        return Ok(false);
                                    }
                                }
                                // The streaming decoder requests external blobs on demand.
                                // Avoid decoding and verifying the page twice per instance.
                                pages.load_page(p, need_prov)?;
                                if !need_prov
                                    && let Some(spatial) = pages
                                        .spatial_page(p)?
                                        .filter(|sp| sp.matches(p.segment, p.page_hash))
                                    && spatial.has_layer(layer)
                                {
                                    spatial.paint_layer(
                                        target,
                                        view,
                                        p,
                                        layer,
                                        &mut SizeFilter::new(q.skip()),
                                    )?;
                                    return Ok(false);
                                }
                                if use_leaves {
                                    if let Some(shared) = shared_leaves {
                                        match shared.get(p) {
                                            LeafLookup::Hit(local) => {
                                                local.paint_filtered(
                                                    target,
                                                    view,
                                                    p,
                                                    layer,
                                                    &mut SizeFilter::new(q.skip()),
                                                )?;
                                                return Ok(false);
                                            }
                                            LeafLookup::Miss => {
                                                let built = planner
                                                    .segment(p.node, p.segment)
                                                    .and_then(|s| {
                                                        s.directory().get(p.page as usize)
                                                    })
                                                    .filter(|e| {
                                                        e.element_count <= shared.max_elements()
                                                            && e.byte_length <= shared.max_bytes()
                                                    })
                                                    .and_then(|_| {
                                                        LocalPage::mixed(budget, p, pages)
                                                            .ok()
                                                            .map(Arc::new)
                                                    });
                                                shared.insert(p, built.clone());
                                                if let Some(local) = built {
                                                    local.paint_filtered(
                                                        target,
                                                        view,
                                                        p,
                                                        layer,
                                                        &mut SizeFilter::new(q.skip()),
                                                    )?;
                                                    return Ok(false);
                                                }
                                            }
                                            LeafLookup::Uncacheable => {}
                                        }
                                    } else if let Some(leaves) = local_leaves.as_mut() {
                                        leaves.prepare(p, budget, pages, planner);
                                        if let Some(local) = leaves.get(p) {
                                            local.paint_filtered(
                                                target,
                                                view,
                                                p,
                                                layer,
                                                &mut SizeFilter::new(q.skip()),
                                            )?;
                                            return Ok(false);
                                        }
                                    }
                                }
                            }
                            // Cap single-page decode work strictly below the remaining band work so
                            // `decode_page`'s upfront reservation never underflows after `Raster::allocate`.
                            let page_work = if q.exact_strict {
                                (target.tile.work / 2).min(1u64 << 40)
                            } else {
                                PAGE_WORK
                            };
                            let limits = Limits {
                                unit_scale: true,
                                frame_bytes: 65536,
                                path_scratch: 1 << 20,
                                work: page_work,
                            };
                            loop {
                                pages.check_cancel()?;
                                match paint_filtered(
                                    target,
                                    layer,
                                    view,
                                    part,
                                    pages,
                                    limits,
                                    q.skip(),
                                ) {
                                    Err(Error::MissingBlob(h)) if pages.supply_blob(h)? => {}
                                    Ok(()) => return Ok(false),
                                    Err(e) => return Err(e),
                                }
                            }
                        },
                    )
                })?;
            if split_ink_check {
                if let Some(tile) = layer_raster.map(Raster::finish).transpose()? {
                    if tile_has_ink(
                        &tile,
                        self.style,
                        &q.style,
                        q.anchor_world_px,
                        q.ks,
                        self.halo,
                        (r - x) as usize,
                        cancel,
                    )? {
                        active_layers.push(layer);
                    }
                    match &mut combined {
                        Some(acc) => acc.union_from(tile),
                        None => combined = Some(tile),
                    }
                }
            } else if touched {
                active_layers.push(layer);
            }
        }
        let tile =
            if split_ink_check { combined } else { raster.map(Raster::finish).transpose()? };
        Ok((tile, folded, active_layers))
    }
}

/// Lightweight hierarchy-only traversal that collects `CellAction::Frame` bounding boxes
/// into at most two dedicated frame rasters (`[Normal, External]`). Opens zero element pages.
/// Shared by Mode A (Direct), Wasm, and Reference for bit-exact parity with Mode B (Cached).
pub fn rasterize_cell_frames<'b, S: LayerSource>(
    src: &S,
    q: &RgbaRenderRequest,
    cf: &CellFrameStyle,
    budget: &'b Budget<'b>,
    rect: [i32; 4],
    halo: u16,
) -> Result<[Option<Tile<'b>>; 2]> {
    struct FrameWalker<'a, 'b> {
        scene: SceneView<'a>,
        view: Viewport,
        cancel: &'a AtomicBool,
        q: &'a RgbaRenderRequest,
        budget: &'b Budget<'b>,
        planner: &'a dyn LayerPlanner,
        rect: [i32; 4],
        halo: u16,
        pad: i64,
        window: Bounds,
        words: Vec<u64>,
        standalone_gds: bool,
        eff: ObjectFilter,
        only_ext_frames: bool,
        rasters: [Option<Raster<'b>>; 2],
    }

    impl<'b> FrameWalker<'_, 'b> {
        fn cancelled(&self) -> bool {
            self.cancel.load(Ordering::Relaxed)
        }
        fn hits_frame(&self, w: &[u64]) -> bool {
            w.iter().zip(&self.words).any(|(a, b)| a & b != 0)
        }
        fn is_ext_node(&self, n: u32) -> bool {
            !self.standalone_gds && self.scene.graph.node(n).is_some_and(|i| i.external.is_some())
        }
        fn can_expand_for_frames(&self, node: u32) -> Result<bool> {
            let cell = self.scene.cells.get(node as usize).ok_or(Error::Stale)?;
            if !cell.has_children {
                return Ok(false);
            }
            if self.only_ext_frames && !cell.has_subtree_external {
                return Ok(false);
            }
            Ok(true)
        }
        fn proj_box(&self, b: Bounds) -> Result<Option<Bounds>> {
            if (0..2).any(|i| b.min[i] > self.window.max[i] || b.max[i] < self.window.min[i]) {
                return Ok(None);
            }
            let a = project(self.view, b.min)?;
            let c = project(self.view, b.max)?;
            let pb = Bounds {
                min: [a[0].min(c[0]), a[1].min(c[1])],
                max: [a[0].max(c[0]), a[1].max(c[1])],
            };
            Ok((0..2)
                .all(|i| {
                    pb.max[i].saturating_add(self.pad) >= i64::from(self.rect[i])
                        && pb.min[i].saturating_sub(self.pad) < i64::from(self.rect[i + 2])
                })
                .then_some(pb))
        }
        fn envelope(linear: Orientation, offset: [i64; 2], b: Bounds) -> Result<Bounds> {
            let a = linear.apply(offset, b.min)?;
            let c = linear.apply(offset, b.max)?;
            Ok(Bounds {
                min: [a[0].min(c[0]), a[1].min(c[1])],
                max: [a[0].max(c[0]), a[1].max(c[1])],
            })
        }
        fn array_env(mut b: Bounds, dims: [u16; 2], steps: [[i64; 2]; 2]) -> Result<Bounds> {
            for (step, n) in steps.into_iter().zip(dims) {
                for (i, s) in step.into_iter().enumerate() {
                    let d = s.checked_mul(i64::from(n - 1)).ok_or(Error::Reduce)?;
                    b.min[i] = b.min[i].checked_add(d.min(0)).ok_or(Error::Reduce)?;
                    b.max[i] = b.max[i].checked_add(d.max(0)).ok_or(Error::Reduce)?;
                }
            }
            Ok(b)
        }
        fn paint_rect(&mut self, slot: usize, px: Bounds) -> Result<()> {
            let [x, y, r, t] = self.rect;
            let raster = match &mut self.rasters[slot] {
                Some(mask) => mask,
                None => {
                    let spec = Spec {
                        revision: 1,
                        view: 1,
                        layer: Layer(0, 0),
                        group: 0,
                        origin: [x - i32::from(self.halo), y - i32::from(self.halo)],
                        width: padded_width((r - x) as u16, self.halo)?,
                        height: (t - y) as u16 + 2 * self.halo,
                        step: 1,
                        planes: ALL_PLANES,
                        k: self.q.ks,
                        cross_width: self.q.ks,
                    };
                    let fresh = Raster::new(
                        self.budget,
                        spec,
                        5_000_000_000 * (t - y).unsigned_abs().div_ceil(64) as u64,
                    )?;
                    self.rasters[slot].insert(fresh)
                }
            };
            let max = [
                px.max[0].max(px.min[0].saturating_add(1)),
                px.max[1].max(px.min[1].saturating_add(1)),
            ];
            raster.paint(Shape::Rect(px.min, max))
        }
        fn emit_array(
            &mut self,
            node: u32,
            linear: Orientation,
            offset: [i64; 2],
            level: u32,
            dims: [u16; 2],
            steps: [[i64; 2]; 2],
        ) -> Result<()> {
            let graph = self.scene.graph;
            let info = graph.node(node).ok_or(Error::Stale)?;
            if !self.hits_frame(info.layer_words) {
                return Ok(());
            }
            let is_ext = self.is_ext_node(node);
            let action = resolve_cell_action(level, self.q.max_depth, self.eff.child_mode(is_ext));
            if action == CellAction::Hide {
                return Ok(());
            }
            if action == CellAction::Expand && !self.can_expand_for_frames(node)? {
                return Ok(());
            }
            let Extent::Known(local) = info.extent else {
                if action == CellAction::Expand && dims == [1, 1] {
                    self.visit_node(node, linear, offset, level)?;
                }
                return Ok(());
            };
            let mut member_b = Self::envelope(linear, offset, local)?;
            let mut dims = dims;
            let mut steps = steps;
            let full_b = Self::array_env(member_b, dims, steps)?;
            if action == CellAction::Frame {
                let view = self.view;
                let member_a = project(view, member_b.min)?;
                let member_c = project(view, member_b.max)?;
                let member_span =
                    member_a[0].abs_diff(member_c[0]).max(member_a[1].abs_diff(member_c[1]));
                let full_a = project(view, full_b.min)?;
                let full_c = project(view, full_b.max)?;
                let full_span = full_a[0].abs_diff(full_c[0]).max(full_a[1].abs_diff(full_c[1]));
                (member_b, dims, steps) = collapse_frame_array(
                    member_b,
                    dims,
                    steps,
                    member_span,
                    full_span,
                    self.q.dbu_per_px,
                    self.q.precision_px,
                    self.q.ks,
                )?;
                if dims == [1, 1] {
                    if let Some(px) = self.proj_box(member_b)? {
                        self.paint_rect(usize::from(is_ext), px)?;
                    }
                    return Ok(());
                }
            } else if self.proj_box(full_b)?.is_none() {
                return Ok(());
            }
            let mut lo = [0i128; 2];
            let mut hi = [i128::from(dims[0] - 1), i128::from(dims[1] - 1)];
            let den = i128::from(self.q.dbu_per_px.den);
            let num = i128::from(self.q.dbu_per_px.num);
            let margin = i128::from(self.pad + 1);
            for axis in 0..2 {
                for (i, (&pitch_val, &other_val)) in
                    steps[axis].iter().zip(&steps[1 - axis]).enumerate()
                {
                    let pitch = i128::from(pitch_val);
                    let span = i128::from(other_val) * i128::from(dims[1 - axis] - 1);
                    let center = i128::from(self.q.anchor_dbu[i]);
                    let mut a = center
                        + ((i128::from(self.rect[i]) - margin) * num).div_euclid(den)
                        - i128::from(member_b.max[i])
                        - span.max(0);
                    let mut z = center
                        + ((i128::from(self.rect[i + 2]) + margin) * num).div_euclid(den)
                        - i128::from(member_b.min[i])
                        - span.min(0);
                    if pitch == 0 {
                        if a > 0 || z < 0 {
                            return Ok(());
                        }
                        continue;
                    }
                    if pitch < 0 {
                        (a, z) = (-z, -a);
                    }
                    lo[axis] = lo[axis].max(-(-a).div_euclid(pitch.abs()));
                    hi[axis] = hi[axis].min(z.div_euclid(pitch.abs()));
                    if lo[axis] > hi[axis] {
                        return Ok(());
                    }
                }
                if steps[axis] == [0, 0] {
                    hi[axis] = lo[axis];
                }
            }
            for row in lo[1]..=hi[1] {
                for col in lo[0]..=hi[0] {
                    if self.cancelled() {
                        return Err(Error::Stale);
                    }
                    let dx = steps[0][0] * col as i64 + steps[1][0] * row as i64;
                    let dy = steps[0][1] * col as i64 + steps[1][1] * row as i64;
                    let off = Orientation::default().apply(offset, [dx, dy])?;
                    let mb = Bounds {
                        min: [member_b.min[0] + dx, member_b.min[1] + dy],
                        max: [member_b.max[0] + dx, member_b.max[1] + dy],
                    };
                    if action == CellAction::Frame {
                        if let Some(px) = self.proj_box(mb)? {
                            self.paint_rect(usize::from(is_ext), px)?;
                        }
                    } else if self.proj_box(mb)?.is_some() {
                        self.visit_node(node, linear, off, level)?;
                    }
                }
            }
            Ok(())
        }
        fn visit_edges(
            &mut self,
            edges: &[Placement],
            linear: Orientation,
            offset: [i64; 2],
            child_level: u32,
        ) -> Result<()> {
            let graph = self.scene.graph;
            for edge in edges {
                if self.cancelled() {
                    return Err(Error::Stale);
                }
                if !matches!(edge.elements, PlacementElements::Reference { .. }) {
                    continue;
                }
                let info = graph.node(edge.child).ok_or(Error::Stale)?;
                if !self.hits_frame(info.layer_words) {
                    continue;
                }
                let is_ext = self.is_ext_node(edge.child);
                let action =
                    resolve_cell_action(child_level, self.q.max_depth, self.eff.child_mode(is_ext));
                if action == CellAction::Hide {
                    continue;
                }
                if action == CellAction::Expand && !self.can_expand_for_frames(edge.child)? {
                    continue;
                }
                if let Extent::Known(eb) = edge.extent
                    && self.proj_box(Self::envelope(linear, offset, eb)?)?.is_none()
                {
                    continue;
                }
                let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                    return Err(Error::Reduce);
                };
                let child_lin = linear.child(transform)?;
                let child_off = linear.apply(offset, origin.map(i64::from))?;
                if let Some(raw) = array {
                    let dims = [raw.columns, raw.rows];
                    let mut steps = [[0i64; 2]; 2];
                    for (i, step) in steps.iter_mut().enumerate() {
                        let n = i64::from(dims[i]);
                        for (axis, v) in step.iter_mut().enumerate() {
                            let span = i64::from(raw.points[i + 1][axis]) - i64::from(origin[axis]);
                            if n == 0 || span % n != 0 {
                                return Err(Error::Unsupported {
                                    ordinal: 0,
                                    reason: "non-D4 GDS placement",
                                });
                            }
                            *v = span / n;
                        }
                        *step = linear.apply([0; 2], *step)?;
                    }
                    self.emit_array(edge.child, child_lin, child_off, child_level, dims, steps)?;
                } else if action == CellAction::Frame {
                    if let Extent::Known(local) = info.extent
                        && let Some(px) =
                            self.proj_box(Self::envelope(child_lin, child_off, local)?)?
                    {
                        self.paint_rect(usize::from(is_ext), px)?;
                    }
                } else {
                    self.visit_node(edge.child, child_lin, child_off, child_level)?;
                }
            }
            Ok(())
        }
        fn visit_node(
            &mut self,
            node: u32,
            linear: Orientation,
            offset: [i64; 2],
            level: u32,
        ) -> Result<()> {
            if self.cancelled() {
                return Err(Error::Stale);
            }
            if level >= 64 {
                return Err(Error::Reduce);
            }
            let graph = self.scene.graph;
            let info = graph.node(node).ok_or(Error::Stale)?;
            if !self.hits_frame(info.layer_words) {
                return Ok(());
            }
            let is_ext = self.is_ext_node(node);
            let child_mode =
                if level > 0 { self.eff.child_mode(is_ext) } else { CellDisplay::Full };
            match resolve_cell_action(level, self.q.max_depth, child_mode) {
                CellAction::Hide => return Ok(()),
                CellAction::Frame => {
                    if let Extent::Known(local) = info.extent
                        && let Some(px) = self.proj_box(Self::envelope(linear, offset, local)?)?
                    {
                        self.paint_rect(usize::from(is_ext), px)?;
                    }
                    return Ok(());
                }
                CellAction::Expand => {}
            }
            if !self.can_expand_for_frames(node)? {
                return Ok(());
            }
            if let Extent::Known(local) = info.extent
                && self.proj_box(Self::envelope(linear, offset, local)?)?.is_none()
            {
                return Ok(());
            }
            let cell = self.scene.cells.get(node as usize).ok_or(Error::Stale)?;
            let child_level = level + 1;
            if let Some(disk) = self.planner.disk() {
                for chunk in &cell.chunks {
                    if self.cancelled() {
                        return Err(Error::Stale);
                    }
                    if !chunk
                        .children
                        .iter()
                        .any(|&ch| graph.node(ch).is_some_and(|n| self.hits_frame(n.layer_words)))
                    {
                        continue;
                    }
                    if let Extent::Known(cb) = chunk.extent
                        && self.proj_box(Self::envelope(linear, offset, cb)?)?.is_none()
                    {
                        continue;
                    }
                    let _lease =
                        self.budget.reserve(Class::Scratch, chunk.count as u64 * 256 + 65536)?;
                    if let Some(refs) = disk.simple_refs(chunk, linear)? {
                        for (gb, entries) in refs.groups() {
                            if let Extent::Known(b) = gb
                                && self.proj_box(Self::envelope(linear, offset, b)?)?.is_none()
                            {
                                continue;
                            }
                            for &(origin, id) in entries {
                                let Template { node: ch, linear: ch_lin, dims, steps } =
                                    refs.templates[id as usize];
                                let ch_off = linear.apply(offset, origin.map(i64::from))?;
                                if dims != [1, 1] {
                                    self.emit_array(ch, ch_lin, ch_off, child_level, dims, steps)?;
                                } else {
                                    let cinfo = graph.node(ch).ok_or(Error::Stale)?;
                                    if !self.hits_frame(cinfo.layer_words) {
                                        continue;
                                    }
                                    let cext = self.is_ext_node(ch);
                                    match resolve_cell_action(
                                        child_level,
                                        self.q.max_depth,
                                        self.eff.child_mode(cext),
                                    ) {
                                        CellAction::Hide => {}
                                        CellAction::Frame => {
                                            if let Extent::Known(local) = cinfo.extent
                                                && let Some(px) = self.proj_box(Self::envelope(
                                                    ch_lin, ch_off, local,
                                                )?)?
                                            {
                                                self.paint_rect(usize::from(cext), px)?;
                                            }
                                        }
                                        CellAction::Expand => {
                                            if self.can_expand_for_frames(ch)? {
                                                self.visit_node(ch, ch_lin, ch_off, child_level)?;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        let edges = disk.read_edges(chunk)?;
                        self.visit_edges(&edges, linear, offset, child_level)?;
                    }
                }
            }
            for page in graph.reference_pages(node).ok_or(Error::Stale)? {
                if let Some(edges) = self.planner.companion(node, page.page) {
                    self.visit_edges(edges, linear, offset, child_level)?;
                }
            }
            self.visit_edges(
                graph.placements(node).ok_or(Error::Stale)?,
                linear,
                offset,
                child_level,
            )
        }
    }

    let scene = src.scene();
    let graph = scene.graph;
    let words = frame_layer_words(graph, &cf.visible_layers);
    if !words.iter().any(|&w| w != 0) {
        return Ok([None, None]);
    }
    let standalone_gds = is_standalone_gds(graph);
    let eff = q.effective_filter(graph);
    let only_ext_frames = q.max_depth.is_none()
        && eff.cells == CellDisplay::Full
        && eff.external_gds == CellDisplay::Frame;
    let pad = i64::from(halo) + i64::from(q.ks) + 1;
    let edge = |i: usize, px: i64| {
        let v = i128::from(q.anchor_dbu[i])
            + (i128::from(px) * i128::from(q.dbu_per_px.num))
                .div_euclid(i128::from(q.dbu_per_px.den));
        v.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    };
    let window = Bounds {
        min: [0, 1].map(|i| edge(i, i64::from(rect[i]) - pad - 1)),
        max: [0, 1].map(|i| edge(i, i64::from(rect[i + 2]) + pad + 1)),
    };
    src.with_layer_workers(0, Layer(0, 0), q.attempt, budget, |planner, _| {
        let mut walker = FrameWalker {
            scene,
            view: src.view(),
            cancel: src.cancel(),
            q,
            budget,
            planner,
            rect,
            halo,
            pad,
            window,
            words,
            standalone_gds,
            eff,
            only_ext_frames,
            rasters: [None, None],
        };
        for &root in q.roots(graph) {
            walker.visit_node(root, Orientation::default(), [0, 0], 0)?;
        }
        let [r0, r1] = walker.rasters;
        Ok([r0.map(Raster::finish).transpose()?, r1.map(Raster::finish).transpose()?])
    })
}

/// Render a single 64-row (or clipped) band single-threaded into RGBA8 pixels using the exact
/// shared Mode A pass masks, cell frames, and composition pipeline.
#[expect(clippy::too_many_arguments, reason = "shared single-band RGBA render kernel")]
pub fn render_band_direct<S: LayerSource>(
    src: &S,
    q: &RgbaRenderRequest,
    passes: &[DirectPass<'_>],
    cell_frames: Option<&CellFrameStyle>,
    budget: &Budget<'_>,
    band: usize,
    degraded: &mut BTreeSet<Layer>,
    folded_count: &mut u64,
) -> Result<([i32; 4], Vec<Pixel>)> {
    let cancel = src.cancel();
    check_cancel(cancel)?;
    let rect = band_rect(q, band);
    let [x, y, r, t] = rect;
    let w = (r - x) as usize;
    let h = (t - y) as usize;
    let bg = if q.style.transparent_bg { [0, 0, 0, 0] } else { background(q.style.background) };
    let mut rgba = alloc_pixels(w * h, bg)?;
    let band_bits = 1u128 << band;
    for pass in passes {
        check_cancel(cancel)?;
        if pass.bands & band_bits == 0 {
            continue;
        }
        match pass.mask(src, q, budget, band, band_bits, &mut || {}, rect) {
            Ok((Some(tile), count)) => {
                *folded_count += count;
                let _ = compose_ink(
                    &tile,
                    pass.style,
                    &q.style,
                    q.anchor_world_px,
                    q.ks,
                    pass.halo,
                    &mut rgba,
                    cancel,
                )?;
            }
            Ok((None, count)) => {
                *folded_count += count;
            }
            Err(Error::Reduce | Error::Capacity | Error::Unsupported { .. }) if !q.exact_strict => {
                degraded.extend(&pass.style.layers);
            }
            Err(e) => return Err(e),
        }
    }
    if let Some(cf) = cell_frames {
        check_cancel(cancel)?;
        let frame_halo = q.ks.max(3) as u16;
        let frame_tiles = rasterize_cell_frames(src, q, cf, budget, rect, frame_halo)?;
        for (slot, tile) in frame_tiles.into_iter().enumerate() {
            if let Some(tile) = tile {
                let fp = cf.pass(slot == 1);
                let _ = compose_ink(
                    &tile,
                    &fp,
                    &q.style,
                    q.anchor_world_px,
                    q.ks,
                    frame_halo,
                    &mut rgba,
                    cancel,
                )?;
            }
        }
    }
    Ok((rect, rgba))
}
