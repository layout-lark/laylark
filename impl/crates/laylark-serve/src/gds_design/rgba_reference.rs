//! Shared contract. Patch rows and rects are y-up and relative to the
//! immutable anchor. Engines publish full-width bands, at most 64 rows.
use super::*;
use super::{rgba_cached::CachedProgressiveEngine, rgba_direct::DirectLayerEngine};
pub use laylark_raster::rgba::{CellFrameStyle, Fill, Pixel, ResolvedPass, StyleSnapshot};
use laylark_raster::{
    Raster, Shape, Spec, Tile,
    engine::Orientation,
    project,
    rgba::padded_width,
};
#[cfg(test)]
use laylark_raster::{
    engine::paint_filtered,
    rgba::{background, compose},
};
use laylark_record::graph::{Placement, PlacementElements, PlacementTransform};
use laylark_view::query::{CellAction, CellDisplay, ObjectFilter, resolve_cell_action};
use laylark_view::session::Grid;
pub use laylark_view::session::Ratio;
use std::time::Instant;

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
    pub active_engine: &'static str,
    pub mask_cache_bytes: u64,
    pub folded_count: u64,
    pub elapsed_ms: u64,
}
pub struct RgbaContext<'a> {
    pub(super) scene: &'a Shared<'a>,
    pub(super) batch: Batch<'a>,
    pub workers: usize,
}
pub trait RgbaStreamEngine {
    fn render(
        &self,
        ctx: &RgbaContext<'_>,
        request: &RgbaRenderRequest,
        publish: &PublishRgba<'_>,
    ) -> Result<RgbaStreamSummary>;
}
// A style edit deliberately keeps the same admission decision. Surround
// requests must not reset it, even though they carry different rectangles.
#[derive(Clone, PartialEq, Eq)]
struct CenterKey {
    root: Option<u32>,
    max_depth: Option<u32>,
    content: Hash,
    scale: Ratio,
    anchor: [i64; 2],
    world: [i64; 2],
    rect: [i32; 4],
    precision: u8,
    ks: u32,
    object_filter: ObjectFilter,
}

// Concurrent publishers share a watermark, so their callbacks can finish
// in either order. Only the terminal patch waits for earlier copies.
struct Credit {
    done: u64,
    bands: usize,
    publishing: usize,
    watermark: u32,
}
pub(super) struct RenderProgress<'a> {
    state: Mutex<Credit>,
    idle: std::sync::Condvar,
    total: u64,
    publish: &'a PublishRgba<'a>,
}
impl<'a> RenderProgress<'a> {
    pub(super) fn new(total: u64, bands: usize, publish: &'a PublishRgba<'a>) -> Self {
        Self {
            state: Mutex::new(Credit { done: 0, bands, publishing: 0, watermark: 0 }),
            idle: Default::default(),
            total: total.max(1),
            publish,
        }
    }
    pub(super) fn advance(&self, delta: u64, patch: Option<RgbaPatch<'_>>) {
        const SCALE: u32 = 1_000_000;
        let mut state = self.state.lock().unwrap();
        state.done = state.done.saturating_add(delta);
        let Some(patch) = patch else { return };
        if patch.complete {
            state.bands -= 1;
        }
        if state.bands == 0 {
            state = self.idle.wait_while(state, |s| s.publishing > 0).unwrap();
            state.watermark = SCALE;
        } else if state.publishing == 0 {
            state.watermark = (u128::from(state.done) * u128::from(SCALE) / u128::from(self.total))
                .min(990_000) as u32;
        }
        state.publishing += 1;
        let done = state.watermark;
        drop(state);
        struct PublishGuard<'a>(&'a RenderProgress<'a>);
        impl Drop for PublishGuard<'_> {
            fn drop(&mut self) {
                let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                state.publishing -= 1;
                if state.publishing == 0 && state.bands == 0 {
                    self.0.idle.notify_all();
                }
            }
        }
        let _guard = PublishGuard(self);
        (self.publish)(RgbaPatch { progress_done: done, progress_total: SCALE, ..patch });
    }
}

#[derive(Default)]
pub struct RgbaEngines {
    pub(super) pages: Mutex<Option<(Hash, u64, Arc<PageCache>)>>,
    fallback: Mutex<Option<CenterKey>>,
    direct: DirectLayerEngine,
    cached: CachedProgressiveEngine,
}

pub(super) fn center_order(n: usize) -> Vec<usize> {
    let mid = n / 2;
    let mut order: Vec<_> = (0..n).collect();
    order.sort_by_key(|&i| i.abs_diff(mid));
    order
}
pub(super) fn is_standalone_gds(graph: &Graph) -> bool {
    let roots = graph.roots();
    !roots.is_empty() && roots.iter().all(|&r| graph.node(r).is_some_and(|n| n.external.is_some()))
}

impl RgbaRenderRequest {
    pub(super) fn effective_filter(&self, graph: &Graph) -> ObjectFilter {
        self.object_filter.normalize_for_standalone_gds(is_standalone_gds(graph))
    }
    pub(super) fn pass_active(
        pass: &ResolvedPass,
        filter: ObjectFilter,
        draw_text_origins: bool,
    ) -> bool {
        if pass.layers.is_empty() {
            return false;
        }
        let allow_shapes = filter.shapes || filter.pins;
        let allow_text = filter.text && draw_text_origins;
        let has_shapes = allow_shapes
            && (pass.fill.is_some() || pass.frame.is_some() || pass.cross.is_some());
        has_shapes || (allow_text && pass.text.is_some())
    }
    pub(super) fn resolved_cell_frames(&self, graph: &Graph) -> Option<CellFrameStyle> {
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
    pub(super) fn roots<'a>(&'a self, graph: &'a Graph) -> &'a [u32] {
        self.root.as_ref().map(std::slice::from_ref).unwrap_or_else(|| graph.roots())
    }

    pub(super) fn skip(&self) -> u32 {
        crate::planner::skip_px(self.precision_px, self.ks)
    }
    pub fn dimensions(&self) -> io::Result<[usize; 2]> {
        let [x, y, r, t] = self.rect_rel_px;
        let size = [r.saturating_sub(x), t.saturating_sub(y)];
        if !matches!(self.precision_px, 0 | 1 | 2 | 16 | 64 | 254)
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

/// The session owner retains all leases and query state. A worker only
/// sees immutable allocations, never the mutable viewport or ticket ledger.
pub type RgbaSnapshot = Box<
    dyn FnOnce(
            &RgbaEngines,
            &RgbaRenderRequest,
            u64,
            usize,
            &AtomicBool,
            &PublishRgba<'_>,
        ) -> io::Result<RgbaStreamSummary>
        + Send,
>;
impl GdsDesign<'_> {
    pub fn render_rgba(
        &self,
        engines: &RgbaEngines,
        request: &RgbaRenderRequest,
        memory: u64,
        workers: usize,
        cancel: &AtomicBool,
        publish: &PublishRgba<'_>,
    ) -> io::Result<RgbaStreamSummary> {
        self.rgba_snapshot()(engines, request, memory, workers, cancel, publish)
    }
    pub fn rgba_snapshot(&self) -> RgbaSnapshot {
        let d = &self.data;
        let (graph, cells, stats) = (d.graph.clone(), d.cells.clone(), d.stats.clone());
        let (index, content, segments) = (d.index.clone(), self.content, d.segments.clone());
        let (file, payloads, names) = (d.file.clone(), d.payloads.clone(), d.names.clone());
        let (page_limit, pages) = (d.page_limit, d.rgba_pages.clone());
        Box::new(move |engines, request, memory, workers, cancel, publish| {
            file.check()?;
            let shared = Shared {
                tiles: None,
                graph: &graph,
                index: &index,
                content,
                cells: &cells,
                stats: &stats,
                segments: segments.iter().map(|(&h, s)| (h, s)).collect(),
                source: Source::File(&file, &payloads, &names, page_limit),
            };
            let result = engines.run(&shared, request, memory, workers, cancel, publish);
            if let Some((_, _, cache)) = &*engines.pages.lock().unwrap() {
                *pages.lock().unwrap() = Arc::downgrade(cache);
            }
            result
        })
    }

    pub fn text_snapshot(&self) -> super::viewport_texts::TextSnapshot {
        let d = &self.data;
        let (graph, cells, stats) = (d.graph.clone(), d.cells.clone(), d.stats.clone());
        let (index, content, segments) = (d.index.clone(), self.content, d.segments.clone());
        let (file, payloads, names) = (d.file.clone(), d.payloads.clone(), d.names.clone());
        let page_limit = d.page_limit;
        let dbu_um = d.dbu_um;
        Box::new(move |req, cancel| {
            file.check()?;
            let shared = Shared {
                tiles: None,
                graph: &graph,
                index: &index,
                content,
                cells: &cells,
                stats: &stats,
                segments: segments.iter().map(|(&h, s)| (h, s)).collect(),
                source: Source::File(&file, &payloads, &names, page_limit),
            };
            shared
                .query_viewport_texts(req, dbu_um, cancel)
                .map_err(|e| io::Error::other(format!("{e:?}")))
        })
    }
}
pub(super) const SCRATCH: u64 = 24 << 20;
pub(super) const PAGE_WORK: u64 = 32_000_000;
use laylark_raster::engine::{LocalPage, Page};

// Request-local direct-mapped cache. A small decoded leaf can be instanced
// millions of times. The larger mixed-page table is capped independently of its slot count.
#[derive(Default)]
pub(super) struct Leaves {
    capacity: usize,
    bytes: usize,
    slots: Vec<Option<(Hash, u32, Option<LocalPage>)>>,
}
impl Leaves {
    pub(super) fn new() -> Self {
        Self { capacity: 0, bytes: 0, slots: (0..128).map(|_| None).collect() }
    }
    pub(super) fn mixed(capacity: usize) -> Self {
        Self { capacity, bytes: 0, slots: (0..512).map(|_| None).collect() }
    }
    pub(super) fn prepare_mixed(&mut self, p: Page, worker: &Worker<'_, '_>) {
        let slot = self.slot(p);
        if self.slots[slot].as_ref().is_some_and(|v| (v.0, v.1) == (p.segment, p.page)) {
            return;
        }
        let leaf = LocalPage::mixed(worker.budget, p, worker).ok();
        let bytes = |l: &Option<LocalPage>| l.as_ref().map_or(0, LocalPage::allocated_bytes);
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
        let h = u32::from_le_bytes([p.segment.0[0], p.segment.0[1], p.segment.0[2], p.segment.0[3]]);
        (h.wrapping_mul(31).wrapping_add(p.page) as usize) % self.slots.len()
    }
    pub(super) fn get(&self, p: Page) -> Option<&LocalPage> {
        let (seg, page, leaf) = self.slots[self.slot(p)].as_ref()?;
        if (p.segment, p.page) == (*seg, *page) { leaf.as_ref() } else { None }
    }
    pub(super) fn prepare(&mut self, p: Page, worker: &Worker<'_, '_>) {
        let slot = self.slot(p);
        if self.slots[slot].as_ref().is_some_and(|v| (v.0, v.1) == (p.segment, p.page)) {
            return;
        }
        let Some(entry) =
            worker.scene.segments.get(&p.segment).and_then(|s| s.directory().get(p.page as usize))
        else {
            return;
        };
        if entry.element_count <= 32 && entry.byte_length <= 4096 {
            self.slots[slot] =
                Some((p.segment, p.page, LocalPage::prepare(worker.budget, p, worker).ok()));
        }
    }
}

#[derive(Default, Debug)]
pub struct RgbaCacheStats {
    pub entries_bytes: u64,
    pub chunks_bytes: u64,
    pub refs_bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub rebuilds: u64,
    pub mask_bytes: u64,
    pub capacity: u64,
}
impl RgbaEngines {
    pub fn cache_stats(&self) -> RgbaCacheStats {
        let mut stats =
            RgbaCacheStats { mask_bytes: self.cached.last_bytes(), ..Default::default() };
        if let Some((_, cap, cache)) = &*self.pages.lock().unwrap() {
            let p = cache.pages.lock().unwrap();
            stats.capacity = *cap;
            stats.entries_bytes = p.entries.cap - p.entries.remaining;
            stats.chunks_bytes = p.chunks.cap - p.chunks.remaining;
            stats.refs_bytes = p.refs.cap - p.refs.remaining;
            stats.hits = p.entries.hits + p.chunks.hits + p.refs.hits;
            stats.misses = p.entries.misses + p.chunks.misses + p.refs.misses;
            stats.rebuilds = p.entries.rebuilds + p.chunks.rebuilds + p.refs.rebuilds;
        }
        stats
    }

    // Only centers retain masks. Admission is a forecast; the hard quota
    // and per-camera one-way fallback still guard unusually dense layers.
    pub(super) fn prefer_cached(&self, ctx: &RgbaContext<'_>, q: &RgbaRenderRequest) -> bool {
        let pool = CachedProgressiveEngine::mask_budget(ctx, q);
        if pool == 0 {
            return false;
        }
        if self.cached.reusable(ctx.scene.content, ctx.scene.graph, q) && self.cached.last_bytes() <= pool {
            return true;
        }
        if let Source::File(_, _, _, cap) = ctx.scene.source
            && cap < 32 << 20
            && ctx.scene.cells.iter().any(|c| !c.chunks.is_empty())
        {
            return false;
        }
        let Ok([w, h]) = q.dimensions() else { return false };
        let mut count = 0u64;
        let mut max_width = 3;
        for p in &q.style.passes {
            count = count.saturating_add(p.layers.len() as u64);
            max_width = max_width.max(u32::from(p.width.max(1)) * q.ks);
        }
        let cols = (w + 6).div_ceil(64) as u64;
        let bands = h.div_ceil(64) as u64;
        let scratch = ctx.worker_bytes().saturating_sub(pool / ctx.workers as u64);
        if w >= 2048 {
            // Sparse coverage usually touches a fraction of two planes per
            // block. Include directories, a detail queue and decoder margin.
            let masks = count.saturating_mul(bands * (256 + cols * (768 + 7 * 4 + 6 * 8)));
            let pen = cols * (64 + 2 * u64::from(max_width)).div_ceil(64) * 9 * 8;
            return masks.max((w * h) as u64 * 4).saturating_add(16 << 20) <= pool
                && count.saturating_mul(pen).saturating_add(20 << 20) <= scratch;
        }
        // Approximately three nonempty planes per block, plus directories
        // and text halos. A pass may name multiple physical layers.
        let estimate = count.saturating_mul(bands * (256 + cols * (3 * 512 + 7 * 4 + 6 * 8)));
        let workers = ctx.workers as u64;
        let halo = 2 * u64::from(max_width);
        let bytes =
            (w as u64 + halo).next_multiple_of(64) * (bands.div_ceil(workers) * 64 + halo) * 9 / 8;
        // Allow some cold-pen evictions, but require half of the stroke
        // working set to fit alongside decoding, pins and the deferred FIFO.
        estimate <= pool
            && bytes.saturating_mul(count.div_ceil(2)).saturating_add(8 << 20) <= scratch
    }

    fn center(
        &self,
        ctx: &RgbaContext<'_>,
        q: &RgbaRenderRequest,
        publish: &PublishRgba<'_>,
    ) -> Result<RgbaStreamSummary> {
        if ctx.cancelled() {
            return Err(Error::Stale);
        }
        let key = CenterKey {
            root: q.root,
            max_depth: q.max_depth,
            content: ctx.scene.content,
            scale: q.dbu_per_px,
            anchor: q.anchor_dbu,
            world: q.anchor_world_px,
            rect: q.rect_rel_px,
            precision: q.precision_px,
            ks: q.ks,
            object_filter: q.effective_filter(ctx.scene.graph),
        };
        let bypass = {
            let mut failed = self.fallback.lock().map_err(|_| Error::Stale)?;
            if failed.as_ref() != Some(&key) {
                *failed = None
            }
            failed.is_some()
        };
        let prefer = q.engine_mode == EngineMode::Auto && !bypass && self.prefer_cached(ctx, q);
        if q.engine_mode == EngineMode::Direct
            || (q.engine_mode == EngineMode::Auto
                && (bypass || !prefer || CachedProgressiveEngine::mask_budget(ctx, q) == 0))
        {
            self.cached.release();
            return self.direct.render(ctx, q, publish);
        }
        let result = self.cached.render_or(ctx, q, publish, || {
            *self.fallback.lock().map_err(|_| Error::Stale)? = Some(key);
            Ok(())
        });
        if result.as_ref().is_ok_and(|s| s.active_engine == "cached") {
            *self.fallback.lock().map_err(|_| Error::Stale)? = None;
        }
        result
    }

    pub(crate) fn run(
        &self,
        scene: &Shared<'_>,
        q: &RgbaRenderRequest,
        memory: u64,
        workers: usize,
        cancel: &AtomicBool,
        publish: &PublishRgba<'_>,
    ) -> io::Result<RgbaStreamSummary> {
        let start = Instant::now();
        let [_, height] = q.dimensions()?;
        if scene.stats.non_d4 != 0 || scene.stats.fractional != 0 {
            return Ok(RgbaStreamSummary { unsupported: true, ..Default::default() });
        }
        let resident =
            if q.stage == RgbaStage::Surround { self.cached.resident_bytes() } else { 0 };
        let memory = memory.saturating_sub(resident);
        let cached = q.stage == RgbaStage::Center && q.engine_mode != EngineMode::Direct;
        // Streaming RGBA never retains a per-worker part plan. Keep one scratch
        // allowance per worker, plus the sparse pool only for a cached center.
        let jobs = height.div_ceil(64).max(q.style.passes.len());
        let workers = workers.min(jobs).min((memory / SCRATCH) as usize).max(1);
        let n = workers as u64;
        let scratch = (n * SCRATCH).min(memory);
        let masks = if cached { (memory - scratch).min(memory / 5).min(384 << 20) } else { 0 };
        let shared = match scene.source {
            Source::File(_, _, _, page_limit) | Source::Spilled(_, _, page_limit) => {
                (memory - scratch - masks).min(page_limit)
            }
            _ => 0,
        };
        let limit = (memory - shared) / n;
        let view = Viewport {
            grid: Grid {
                center: q.anchor_dbu.map(|num| Ratio { num, den: 1 }),
                offset: [0, 0],
                dbu_per_pixel: q.dbu_per_px,
                dpr: Ratio { num: i64::from(q.ks), den: 1 },
                cross_width: q.ks,
                halo: true,
            },
            // Only the midpoint enters projection. Every strip uses this exact grid.
            device_box: Bounds { min: [-1; 2], max: [1; 2] },
            credit: u64::MAX,
        };
        let refs = scene
            .cells
            .iter()
            .flat_map(|cell| &cell.chunks)
            .map(|c| crate::planner::SimpleRefs::bytes(c.count))
            .sum::<u64>()
            .min(shared * 3 / 4);
        let cache = {
            let mut slot = self.pages.lock().unwrap();
            if slot.as_ref().is_some_and(|(content, cap, _)| {
                *content != scene.content
                    || *cap > shared
                    || (q.stage == RgbaStage::Center && *cap < shared)
            }) {
                *slot = None;
            }
            slot.get_or_insert_with(|| {
                let cache = match scene.source {
                    Source::Spilled(..) => PageCache::for_pages_only(shared),
                    _ => PageCache::with_refs(shared, refs),
                };
                (scene.content, shared, Arc::new(cache))
            })
            .2
            .clone()
        };
        let ctx = RgbaContext { scene, batch: Batch { view, limit, cancel, cache }, workers };
        let result = if q.stage == RgbaStage::Center {
            self.center(&ctx, q, publish)
        } else {
            match q.engine_mode {
                EngineMode::Cached => self.cached.render(&ctx, q, publish),
                EngineMode::Direct | EngineMode::Auto => self.direct.render(&ctx, q, publish),
            }
        };
        let mut summary = match result {
            Ok(done) => done,
            Err(_) if cancel.load(Ordering::Relaxed) => {
                RgbaStreamSummary { cancelled: true, ..Default::default() }
            }
            Err(Error::Unsupported { .. }) => {
                RgbaStreamSummary { unsupported: true, ..Default::default() }
            }
            Err(e) => return Err(io::Error::other(format!("RGBA render: {e:?}"))),
        };
        summary.cancelled |= cancel.load(Ordering::Relaxed);
        if q.stage == RgbaStage::Surround {
            summary.mask_cache_bytes = resident;
        }
        summary.elapsed_ms = start.elapsed().as_millis() as u64;
        Ok(summary)
    }
}

impl RgbaContext<'_> {
    pub fn cancelled(&self) -> bool {
        self.batch.cancel.load(Ordering::Relaxed)
    }
    pub fn worker_bytes(&self) -> u64 {
        self.batch.limit
    }

    /// Union all physical layers in one style pass before blending it once.
    #[cfg(test)]
    pub(super) fn mask<'b>(
        &self,
        budget: &'b Budget<'b>,
        q: &RgbaRenderRequest,
        pass: &ResolvedPass,
        rect: [i32; 4],
        halo: u16,
    ) -> Result<(laylark_raster::Tile<'b>, u64)> {
        let [x, y, r, t] = rect;
        let stroke = q.ks * u32::from(pass.width.max(1));
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: pass.layers[0],
            group: 0,
            origin: [x - i32::from(halo), y - i32::from(halo)],
            width: padded_width((r - x) as u16, halo)?,
            height: (t - y) as u16 + 2 * halo,
            step: 1,
            planes: ALL_PLANES,
            k: stroke,
            cross_width: stroke,
        };
        let mut raster = Raster::new(budget, spec, 5_000_000_000)?;
        raster.set_subpixel_limit(2 * u64::from(q.ks));
        let eff_filter = q.effective_filter(self.scene.graph);
        let ef = laylark_raster::ElementFilter {
            shapes: eff_filter.shapes,
            text: eff_filter.text,
            pins: eff_filter.pins,
        };
        raster.set_element_filter(ef);
        let covered_box = Bounds {
            min: spec.origin.map(i64::from),
            max: [i64::from(r) + i64::from(halo), i64::from(t) + i64::from(halo)],
        };
        let mut folded = 0;
        let mut view = self.batch.view;
        view.grid.cross_width = stroke;
        for &layer in &pass.layers {
            let mut a = LayerDiagnostics::default();
            let mut b = LayerDiagnostics::default();
            let planner = self.scene.worker(0, layer, &self.batch, &mut a, budget, None, q.attempt);
            let mut pages =
                self.scene.worker(0, layer, &self.batch, &mut b, budget, None, q.attempt);
            let layout = Layout {
                graph: self.scene.graph,
                index: self.scene.index,
                cells: self.scene.cells,
                stats: self.scene.stats,
                store: &planner,
                disk: matches!(self.scene.source, Source::File(..)).then_some(&planner),
                sidecar: match self.scene.source {
                    Source::Packed(bytes) => Some(bytes),
                    _ => None,
                },
            };
            let begin = layer_begin(
                0,
                LayerJob {
                    layer,
                    covered_box,
                    bitmap: true,
                    prefer_vectors: false,
                    whole_scope: false,
                    preview_step: None,
                    focus_box: None,
                    streamed_only: false,
                },
                1,
                Target::Tiles { plane_mask: ALL_PLANES },
            );
            let limits = laylark_view::vector::Limits {
                unit_scale: true,
                frame_bytes: 65536,
                path_scratch: 1 << 20,
                work: PAGE_WORK,
            };
            folded += layout.stream(
                begin,
                view,
                budget,
                self.batch.cancel,
                q.precision_px,
                q.root,
                q.max_depth,
                eff_filter,
                &mut || {},
                &mut |part| {
                    pages.check()?;
                    pages.active_pages.clear();
                    pages.active_blobs.clear();
                    if let Part::Page(p) = part {
                        pages.supply(Need::Page(p.node, p.page, p.page_hash))?;
                        if ef.needs_provenance() {
                            pages.ensure_origins_for_segment(p.node, p.segment)?;
                        }
                    }
                    loop {
                        pages.check()?;
                        match paint_filtered(
                            &mut raster,
                            layer,
                            view,
                            part,
                            &pages,
                            limits,
                            q.skip(),
                        ) {
                            Err(Error::MissingBlob(h)) if !pages.active_blobs.contains(&h) => {
                                pages.supply(Need::Blob(h))?
                            }
                            result => return result,
                        }
                    }
                },
            )?;
        }
        Ok((raster.finish()?, folded))
    }
}

pub(super) fn frame_layer_words(graph: &Graph, layers: &[Layer]) -> Vec<u64> {
    let mut words = vec![0u64; graph.layers().len().div_ceil(64)];
    for &layer in layers {
        if let Ok(idx) = graph.layers().binary_search(&layer) {
            words[idx / 64] |= 1 << (idx % 64);
        }
    }
    words
}

/// Lightweight hierarchy-only traversal that collects `CellAction::Frame` bounding boxes
/// into at most two dedicated frame rasters (`[Normal, External]`). Opens zero element pages.
/// Shared by Mode A (Direct) and Reference for bit-exact parity with Mode B (Cached).
pub(super) fn rasterize_cell_frames<'b>(
    ctx: &RgbaContext<'_>,
    q: &RgbaRenderRequest,
    cf: &CellFrameStyle,
    budget: &'b Budget<'b>,
    rect: [i32; 4],
    halo: u16,
) -> Result<[Option<Tile<'b>>; 2]> {
    struct FrameWalker<'a, 'b> {
        ctx: &'a RgbaContext<'a>,
        q: &'a RgbaRenderRequest,
        budget: &'b Budget<'b>,
        worker: Worker<'a, 'b>,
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

    impl<'a, 'b> FrameWalker<'a, 'b> {
        fn hits_frame(&self, w: &[u64]) -> bool {
            w.iter().zip(&self.words).any(|(a, b)| a & b != 0)
        }
        fn is_ext_node(&self, n: u32) -> bool {
            !self.standalone_gds && self.ctx.scene.graph.node(n).is_some_and(|i| i.external.is_some())
        }
        fn can_expand_for_frames(&self, node: u32) -> Result<bool> {
            let cell = self.ctx.scene.cells.get(node as usize).ok_or(Error::Stale)?;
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
            let a = project(self.ctx.batch.view, b.min)?;
            let c = project(self.ctx.batch.view, b.max)?;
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
                for i in 0..2 {
                    let d = step[i].checked_mul(i64::from(n - 1)).ok_or(Error::Reduce)?;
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
            let graph = self.ctx.scene.graph;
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
                let view = self.ctx.batch.view;
                let member_a = project(view, member_b.min)?;
                let member_c = project(view, member_b.max)?;
                let member_span =
                    member_a[0].abs_diff(member_c[0]).max(member_a[1].abs_diff(member_c[1]));
                let full_a = project(view, full_b.min)?;
                let full_c = project(view, full_b.max)?;
                let full_span = full_a[0].abs_diff(full_c[0]).max(full_a[1].abs_diff(full_c[1]));
                (member_b, dims, steps) = crate::planner::collapse_frame_array(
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
                for i in 0..2 {
                    let pitch = i128::from(steps[axis][i]);
                    let span = i128::from(steps[1 - axis][i]) * i128::from(dims[1 - axis] - 1);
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
                    if self.ctx.cancelled() {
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
            let graph = self.ctx.scene.graph;
            for edge in edges {
                if self.ctx.cancelled() {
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
                            let span =
                                i64::from(raw.points[i + 1][axis]) - i64::from(origin[axis]);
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
            if self.ctx.cancelled() {
                return Err(Error::Stale);
            }
            if level >= 64 {
                return Err(Error::Reduce);
            }
            let scene = self.ctx.scene;
            let graph = scene.graph;
            let info = graph.node(node).ok_or(Error::Stale)?;
            if !self.hits_frame(info.layer_words) {
                return Ok(());
            }
            let is_ext = self.is_ext_node(node);
            let child_mode = if level > 0 { self.eff.child_mode(is_ext) } else { CellDisplay::Full };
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
            let cell = scene.cells.get(node as usize).ok_or(Error::Stale)?;
            let child_level = level + 1;
            for chunk in &cell.chunks {
                if self.ctx.cancelled() {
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
                let _lease = self.budget.reserve(Class::Scratch, chunk.count as u64 * 256 + 65536)?;
                if let Some(refs) = self.worker.simple_refs(chunk, linear)? {
                    for (gb, entries) in refs.groups() {
                        if let Extent::Known(b) = gb
                            && self.proj_box(Self::envelope(linear, offset, b)?)?.is_none()
                        {
                            continue;
                        }
                        for &(origin, id) in entries {
                            let crate::planner::Template {
                                node: ch,
                                linear: ch_lin,
                                dims,
                                steps,
                            } = refs.templates[id as usize];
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
                    let edges = self.worker.read_edges(chunk)?;
                    self.visit_edges(&edges, linear, offset, child_level)?;
                }
            }
            if let Source::File(_, payloads, ..) = scene.source {
                for page in graph.reference_pages(node).ok_or(Error::Stale)? {
                    let edges = payloads.placements.get(&(node, page.page)).ok_or(Error::Stale)?;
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

    let scene = ctx.scene;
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
    let mut diag = LayerDiagnostics::default();
    let worker = scene.worker(0, Layer(0, 0), &ctx.batch, &mut diag, budget, None, q.attempt);
    let mut walker = FrameWalker {
        ctx,
        q,
        budget,
        worker,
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
}

#[cfg(test)]
pub(super) fn reference(
    ctx: &RgbaContext<'_>,
    q: &RgbaRenderRequest,
    publish: &PublishRgba<'_>,
) -> Result<RgbaStreamSummary> {
    let [x, y, r, t] = q.rect_rel_px;
    let next = AtomicUsize::new(0);
    let eff_filter = q.effective_filter(ctx.scene.graph);
    let cell_frames = q.resolved_cell_frames(ctx.scene.graph);
    let worker = || -> Result<RgbaStreamSummary> {
        let mut out = RgbaStreamSummary::default();
        let budget = Budget::new(Usage { limit: ctx.worker_bytes(), ..Default::default() }, None)?;
        loop {
            if ctx.cancelled() {
                return Err(Error::Stale);
            }
            let bottom = y + next.fetch_add(64, Ordering::Relaxed) as i32;
            if bottom >= t {
                return Ok(out);
            }
            let top = t.min(bottom + 64);
            let rect = [x, bottom, r, top];
            let count = ((r - x) * (top - bottom)) as usize;
            let _lease = budget.reserve(Class::Scratch, count as u64 * 4)?;
            let mut pixels = vec![background(q.style.background); count];
            let send = |complete, rgba: &[Pixel]| {
                publish(RgbaPatch {
                    progress_done: 0,
                    progress_total: 0,
                    rect_rel_px: rect,
                    attempt: q.attempt,
                    codec: 0,
                    rgba,
                    complete,
                })
            };
            for (i, pass) in q.style.passes.iter().enumerate() {
                if ctx.cancelled() {
                    return Err(Error::Stale);
                }
                if !RgbaRenderRequest::pass_active(pass, eff_filter, q.style.draw_text_origins) {
                    continue;
                }
                let halo = (q.ks as u16 * pass.width.max(1)).max(3);
                match ctx.mask(&budget, q, pass, rect, halo) {
                    Ok((tile, folded)) => {
                        out.folded_count += folded;
                        compose(
                            &tile,
                            pass,
                            &q.style,
                            q.anchor_world_px,
                            q.ks,
                            halo,
                            &mut pixels,
                            ctx.batch.cancel,
                        )?;
                    }
                    Err(Error::Reduce | Error::Capacity | Error::Unsupported { .. }) => {
                        out.degraded_layers.extend(&pass.layers);
                        continue;
                    }
                    Err(e) => return Err(e),
                }
                if q.stage == RgbaStage::Center
                    && (i == 0 || i % 10 == 9)
                    && i + 1 < q.style.passes.len()
                {
                    send(false, &pixels)
                }
            }
            if let Some(cf) = &cell_frames {
                let frame_halo = q.ks.max(3) as u16;
                let frame_tiles = rasterize_cell_frames(ctx, q, cf, &budget, rect, frame_halo)?;
                for (slot, tile) in frame_tiles.iter().enumerate() {
                    if let Some(tile) = tile {
                        let fp = cf.pass(slot == 1);
                        compose(
                            tile,
                            &fp,
                            &q.style,
                            q.anchor_world_px,
                            q.ks,
                            frame_halo,
                            &mut pixels,
                            ctx.batch.cancel,
                        )?;
                    }
                }
            }
            send(true, &pixels);
        }
    };
    std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..ctx.workers).map(|_| scope.spawn(worker)).collect();
        let mut summary = RgbaStreamSummary { active_engine: "reference", ..Default::default() };
        for job in jobs {
            let result = job.join().map_err(|_| Error::Stale)??;
            summary.folded_count += result.folded_count;
            summary.degraded_layers.extend(result.degraded_layers);
        }
        Ok(summary)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_progress_releases_publishing_slot_on_panic() {
        let publish = |p: RgbaPatch<'_>| {
            if !p.complete {
                panic!("simulated publish panic");
            }
        };
        let progress = RenderProgress::new(100, 1, &publish);
        let make = |complete| RgbaPatch {
            progress_done: 10,
            progress_total: 100,
            rect_rel_px: [0; 4],
            attempt: 1,
            codec: 0,
            rgba: &[],
            complete,
        };
        let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            progress.advance(10, Some(make(false)));
        }));
        assert!(err.is_err());
        progress.advance(90, Some(make(true)));
    }
}
