//! Shared contract. Patch rows and rects are y-up and relative to the
//! immutable anchor. Engines publish full-width bands, at most 64 rows.
use super::*;
use super::{rgba_cached::CachedProgressiveEngine, rgba_direct::DirectLayerEngine};
pub use laylark_raster::planner::is_standalone_gds;
pub use laylark_raster::rgba::{CellFrameStyle, Fill, Pixel, ResolvedPass, StyleSnapshot};
pub use laylark_raster::rgba_direct::{
    EngineMode, Leaves, PAGE_WORK, PublishRgba, ROWS, RgbaPatch, RgbaRenderRequest, RgbaStage,
    RgbaStreamSummary, SCRATCH, alloc_pixels, band_groups, band_rect, center_order,
    frame_layer_words, pass_weight, rasterize_cell_frames,
};
use laylark_raster::rgba_direct::{LayerPlanner, LayerSource, RgbaPageStore, SceneView};
#[cfg(test)]
use laylark_raster::{
    Raster, Spec,
    engine::paint_filtered,
    rgba::{background, compose, padded_width},
};
use laylark_view::query::ObjectFilter;
pub use laylark_view::session::Ratio;
use std::time::Instant;

pub struct RgbaContext<'a> {
    pub(super) scene: &'a Shared<'a>,
    pub(super) batch: Batch<'a>,
    pub workers: usize,
}

impl LayerSource for RgbaContext<'_> {
    fn scene(&self) -> SceneView<'_> {
        SceneView {
            graph: self.scene.graph,
            index: self.scene.index,
            cells: self.scene.cells,
            stats: self.scene.stats,
            sidecar: match self.scene.source {
                Source::Packed(bytes) => Some(bytes),
                _ => None,
            },
        }
    }

    fn view(&self) -> Viewport {
        self.batch.view
    }

    fn cancel(&self) -> &AtomicBool {
        self.batch.cancel
    }

    fn with_layer_workers<'b, R>(
        &self,
        band: usize,
        layer: Layer,
        attempt: u32,
        budget: &'b Budget<'b>,
        run: impl FnOnce(&dyn LayerPlanner, &mut dyn RgbaPageStore) -> Result<R>,
    ) -> Result<R> {
        let mut walk_stats = LayerDiagnostics::default();
        let mut page_stats = LayerDiagnostics::default();
        let planner =
            self.scene.worker(band, layer, &self.batch, &mut walk_stats, budget, None, attempt);
        let mut pages =
            self.scene.worker(band, layer, &self.batch, &mut page_stats, budget, None, attempt);
        run(&planner, &mut pages)
    }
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
        let (page_limit, pages, warm_pages, stamp_topos) =
            (d.page_limit, d.rgba_pages.clone(), d.warm_pages.clone(), d.stamp_topos.clone());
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
                stamp_topos: Some(&stamp_topos),
            };
            let result = engines.run_with_warm(
                &shared,
                request,
                memory,
                workers,
                cancel,
                publish,
                Some(&warm_pages),
            );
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
                stamp_topos: None,
            };
            shared
                .query_viewport_texts(req, dbu_um, cancel)
                .map_err(|e| io::Error::other(format!("{e:?}")))
        })
    }

    pub fn viewport_texts(
        &self,
        request: &super::viewport_texts::ViewportTextRequest,
        cancel: &AtomicBool,
    ) -> io::Result<super::viewport_texts::ViewportTextReply> {
        let d = &self.data;
        d.file.check()?;
        let shared = Shared {
            tiles: None,
            graph: &d.graph,
            index: &d.index,
            content: self.content,
            cells: &d.cells,
            stats: &d.stats,
            segments: d.segments.iter().map(|(&h, s)| (h, s)).collect(),
            source: Source::File(&d.file, &d.payloads, &d.names, d.page_limit),
            stamp_topos: None,
        };
        shared
            .query_viewport_texts(request, d.dbu_um, cancel)
            .map_err(|e| io::Error::other(format!("{e:?}")))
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
            stats.capacity = *cap;
            stats.entries_bytes = cache.entries.used_bytes();
            stats.chunks_bytes = cache.chunks.used_bytes();
            stats.refs_bytes = cache.refs.used_bytes();
            let (eh, em, er) = cache.entries.stats();
            let (ch, cm, cr) = cache.chunks.stats();
            let (rh, rm, rr) = cache.refs.stats();
            stats.hits = eh + ch + rh;
            stats.misses = em + cm + rm;
            stats.rebuilds = er + cr + rr;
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
        if self.cached.reusable(ctx.scene.content, ctx.scene.graph, q)
            && self.cached.last_bytes() <= pool
        {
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
        if w >= 1024 || count > 16 {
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
        self.run_with_warm(scene, q, memory, workers, cancel, publish, None)
    }

    #[expect(clippy::too_many_arguments, reason = "internal RGBA dispatch entry")]
    pub(crate) fn run_with_warm(
        &self,
        scene: &Shared<'_>,
        q: &RgbaRenderRequest,
        memory: u64,
        workers: usize,
        cancel: &AtomicBool,
        publish: &PublishRgba<'_>,
        warm_pages: Option<&Mutex<Option<Vec<super::WarmPage>>>>,
    ) -> io::Result<RgbaStreamSummary> {
        let start = Instant::now();
        let [_, height] = q.dimensions()?;
        if scene.stats.non_d4 != 0 || scene.stats.fractional != 0 {
            if q.exact_strict {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "exact coverage unavailable: unsupported non-D4 or fractional transform",
                ));
            }
            return Ok(RgbaStreamSummary { unsupported: true, ..Default::default() });
        }
        let resident =
            if q.stage == RgbaStage::Surround { self.cached.resident_bytes() } else { 0 };
        let memory = memory.saturating_sub(resident);
        let cached =
            !q.exact_strict && q.stage == RgbaStage::Center && q.engine_mode != EngineMode::Direct;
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
        let view = q.viewport();
        let refs = scene
            .cells
            .iter()
            .flat_map(|cell| &cell.chunks)
            .map(|c| crate::planner::SimpleRefs::bytes(c.count))
            .sum::<u64>();
        let chunks_bytes = scene
            .cells
            .iter()
            .flat_map(|cell| &cell.chunks)
            .map(|c| (c.count * size_of::<laylark_record::graph::Placement>()) as u64 + 128)
            .sum::<u64>();
        let cache = {
            let mut slot = self.pages.lock().unwrap();
            if slot.as_ref().is_some_and(|(content, cap, _)| {
                *content != scene.content
                    || *cap > shared
                    || (q.stage == RgbaStage::Center && *cap < shared)
            }) {
                *slot = None;
            }
            if let Some((_, _, existing)) = slot.as_ref() {
                if let Some(wp) = warm_pages {
                    let _ = wp.lock().unwrap().take();
                }
                Arc::clone(existing)
            } else {
                let cache = match scene.source {
                    Source::Spilled(..) => PageCache::for_pages_only(shared),
                    _ => PageCache::with_budgets(shared, refs, chunks_bytes),
                };
                if let Some(pages) = warm_pages.and_then(|wp| wp.lock().unwrap().take()) {
                    cache.seed_warm_pages(scene.content, pages);
                }
                let arc = Arc::new(cache);
                *slot = Some((scene.content, shared, Arc::clone(&arc)));
                arc
            }
        };
        let ctx = RgbaContext { scene, batch: Batch { view, limit, cancel, cache }, workers };
        let result = if q.exact_strict {
            self.direct.render(&ctx, q, publish)
        } else if q.stage == RgbaStage::Center {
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
            Err(Error::Unsupported { .. }) if !q.exact_strict => {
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
        if !q.exact_strict {
            raster.set_subpixel_limit(crate::planner::subpixel_limit_px(q.precision_px, q.ks));
        }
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
