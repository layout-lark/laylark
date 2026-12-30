//! Center-only progressive coverage. Each job owns a band until its final
//! publish. The cache contains no page pins, worker leases or style colors.
#![forbid(unsafe_code)]

use super::{rgba_direct::DirectLayerEngine, rgba_reference::*, *};
#[cfg(test)]
use laylark_raster::stamp::compute_stamp_eligible;
use laylark_raster::{
    CellStamp, Plane, Raster, Shape, SharedStamps, Spec, StampAcquire, StampKey, StampLayer, Tile,
    engine::{Orientation, Page, SizeFilter, paint_sizes},
    project,
    rgba::{background, padded_width},
    rgba_direct::{LeafLookup, SharedLeaves},
    stamp::{
        compute_stamp_eligible_with_topology, d4_index, quantize_phase, stamp_bounds_px,
        stamp_filter_sig, stamp_max_halo, stamp_viewport,
    },
};
use laylark_record::{
    VerifiedElementData,
    graph::{PlacementElements, PlacementTransform},
    prov::OriginKind,
};
use laylark_view::query::{CellAction, CellDisplay, ObjectFilter, resolve_cell_action};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::{sync::atomic::AtomicU64, time::Instant};

fn leaf_bytes(worker_bytes: u64) -> usize {
    if worker_bytes < 40 << 20 { 1 << 20 } else { 4 << 20 }
}

fn pass_progress(precision_px: u8, detail: bool, raw: u32) -> u32 {
    let cap = BAND_WORK * 99 / 100;
    let fraction = if precision_px == 64 {
        raw
    } else if detail {
        BAND_WORK / 10 + raw * 9 / 10
    } else {
        raw / 10
    };
    fraction.min(cap)
}

const QUEUE_STEP: usize = 256;
#[derive(Default)]
struct Continuation {
    tasks: Vec<WorkItem>,
    pens: Vec<PenState>,
    frame_work: [Option<u64>; 2],
    remaining: usize,
    disk_left: usize,
    progress: WalkProgress,
    expected: u128,
}
const MAX_MASK_BYTES: u64 = 384 << 20;
const WORK: u64 = 5_000_000_000;
type Rect = [i32; 4];
type Point = [i64; 2];
type Stroke = (Layer, u32);
type Block = [u64; 64];

#[derive(Default)]
pub(super) struct CachedProgressiveEngine {
    center: Mutex<Option<Center>>,
    resident: Arc<AtomicU64>,
    #[cfg(test)]
    last_leaf_hits: AtomicU64,
    #[cfg(test)]
    last_stamp_hits: AtomicU64,
    #[cfg(test)]
    last_stripe_rows: AtomicUsize,
    #[cfg(test)]
    last_col_tiles: AtomicUsize,
}

#[derive(PartialEq, Eq)]
struct Geometry {
    root: Option<u32>,
    max_depth: Option<u32>,
    design_content: Hash,
    dbu_per_px: Ratio,
    anchor_dbu: Point,
    anchor_world_px: Point,
    precision_px: u8,
    ks: u32,
    exact_strict: bool,
    object_filter: ObjectFilter,
    stamp_max_halo: Option<u32>,
}

struct Center {
    geometry: Geometry,
    mask_valid_rect: Rect,
    stamp_eligible: Option<Vec<bool>>,
    populated_layers: BTreeSet<Stroke>,
    frame_layers: Option<Vec<Layer>>,
    degraded_layers: BTreeSet<Layer>,
    bands: Vec<Band>,
    bytes: u64,
    #[cfg(test)]
    last_leaf_hits: u64,
    #[cfg(test)]
    last_stamp_hits: u64,
    #[cfg(test)]
    last_stripe_rows: usize,
    #[cfg(test)]
    last_col_tiles: usize,
}

#[derive(Default)]
struct Band {
    #[cfg(test)]
    peak_queue: usize,
    masks: BTreeMap<Stroke, Mask>,
    frame_masks: [Option<Mask>; 2],
    folded: BTreeMap<Stroke, u64>,
    degraded: BTreeSet<Stroke>,
}

impl Band {
    fn clear_frames(&mut self) -> u64 {
        let mut released = 0;
        for slot in &mut self.frame_masks {
            if let Some(mask) = slot.take() {
                released += mask.bytes();
            }
        }
        released
    }
    fn bytes(&self) -> u64 {
        self.masks.values().map(Mask::bytes).sum::<u64>()
            + self.frame_masks.iter().flatten().map(Mask::bytes).sum::<u64>()
    }
    fn retain(&mut self, keys: &BTreeSet<Stroke>, keep_frames: bool) -> u64 {
        let mut released = 0;
        self.masks.retain(|k, mask| {
            if keys.contains(k) {
                return true;
            }
            released += mask.bytes();
            false
        });
        if !keep_frames {
            released += self.clear_frames();
        }
        self.degraded.retain(|k| keys.contains(k));
        self.folded.retain(|k, _| keys.contains(k));
        released
    }
}

fn contains([x, y, r, t]: Rect, [a, b, c, d]: Rect) -> bool {
    x <= a && y <= b && c <= r && d <= t
}

fn count([x, y, r, t]: Rect) -> usize {
    ((r - x) * (t - y)) as usize
}

struct Quota {
    mask_bytes: Arc<AtomicU64>,
    limit: u64,
    stop: AtomicBool,
}

impl Quota {
    fn charge(&self, n: usize) -> Result<()> {
        self.mask_bytes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(n as u64).filter(|&v| v <= self.limit)
            })
            .map_err(|_| {
                self.stop.store(true, Ordering::Relaxed);
                Error::Capacity
            })?;
        Ok(())
    }
}

impl RgbaStreamEngine for CachedProgressiveEngine {
    fn render(
        &self,
        ctx: &RgbaContext<'_>,
        request: &RgbaRenderRequest,
        publish: &PublishRgba<'_>,
    ) -> Result<RgbaStreamSummary> {
        if request.stage == RgbaStage::Surround {
            return DirectLayerEngine.render(ctx, request, publish);
        }
        self.render_or(ctx, request, publish, || Ok(()))
    }
}

impl CachedProgressiveEngine {
    fn geometry(content: Hash, graph: &Graph, request: &RgbaRenderRequest) -> Geometry {
        let object_filter = request.effective_filter(graph);
        let stamp_max_halo =
            if !request.exact_strict && request.precision_px >= 2 && object_filter.shapes {
                stamp_max_halo(
                    &request.style.passes,
                    object_filter,
                    request.style.draw_text_origins,
                    request.ks,
                )
            } else {
                None
            };
        Geometry {
            root: request.root,
            max_depth: request.max_depth,
            design_content: content,
            dbu_per_px: request.dbu_per_px,
            anchor_dbu: request.anchor_dbu,
            anchor_world_px: request.anchor_world_px,
            precision_px: request.precision_px,
            ks: request.ks,
            exact_strict: request.exact_strict,
            object_filter,
            stamp_max_halo,
        }
    }
    pub(super) fn reusable(&self, content: Hash, graph: &Graph, q: &RgbaRenderRequest) -> bool {
        self.center.lock().unwrap().as_ref().is_some_and(|c| {
            c.geometry == Self::geometry(content, graph, q)
                && contains(c.mask_valid_rect, q.rect_rel_px)
        })
    }
    pub(super) fn last_bytes(&self) -> u64 {
        self.resident.load(Ordering::Relaxed)
    }
    pub(super) fn resident_bytes(&self) -> u64 {
        self.center.lock().unwrap().as_ref().map_or(0, |c| c.bytes)
    }

    pub(super) fn release(&self) {
        self.center.lock().unwrap().take();
        self.resident.store(0, Ordering::Relaxed);
    }

    // Desktop already deducted its publication surface before RGBA admission.
    // Leave the worker allowance for page pins, traversal and dense scratch.
    pub(super) fn mask_budget(ctx: &RgbaContext<'_>, q: &RgbaRenderRequest) -> u64 {
        let n = ctx.workers as u64;
        let bytes = ctx.worker_bytes();
        let available = bytes
            .saturating_sub(SCRATCH)
            .saturating_mul(n)
            .min(bytes.saturating_mul(n) / 2)
            .min(MAX_MASK_BYTES);
        let [x, y, r, t] = q.rect_rel_px;
        if r - x < 1024 {
            return available;
        }
        let area = (r - x) as u64 * (t - y) as u64;
        let layers = q
            .style
            .passes
            .iter()
            .map(|p| p.layers.len() as u64)
            .sum::<u64>()
            .max(ctx.scene.graph.layers().len() as u64);
        // Keep room for incremental visibility and hand unused quota back
        // to transient writers rather than pinning the maximum pool size.
        available.min((area.saturating_mul(layers) / 5).saturating_add(48 << 20).max(128 << 20))
    }

    pub(super) fn render_or(
        &self,
        ctx: &RgbaContext<'_>,
        request: &RgbaRenderRequest,
        publish: &PublishRgba<'_>,
        fallback: impl FnOnce() -> Result<()>,
    ) -> Result<RgbaStreamSummary> {
        if ctx.cancelled() {
            return Err(Error::Stale);
        }
        let mut slot = self.center.lock().map_err(|_| Error::Stale)?;
        let geometry = Self::geometry(ctx.scene.content, ctx.scene.graph, request);
        let rect = request.rect_rel_px;
        let center = slot.take().filter(|c| {
            if c.geometry != geometry || !contains(c.mask_valid_rect, rect) {
                return false;
            }
            if rect == c.mask_valid_rect {
                return true;
            }
            let Some(max_halo) = geometry.stamp_max_halo else {
                return true;
            };
            let topo = ctx.scene.stamp_topology(request.root, request.roots(ctx.scene.graph));
            let req_eligible = compute_stamp_eligible_with_topology(
                &topo,
                ctx.scene.cells,
                ctx.scene.stats,
                ctx.batch.view,
                Some(rect),
                request.precision_px,
                request.ks,
                request.exact_strict,
                request.max_depth,
                geometry.object_filter,
                !ctx.scene.index.provenance.is_empty(),
                max_halo,
            );
            c.stamp_eligible.as_deref() == Some(req_eligible.as_slice())
        });
        let mut center = center.unwrap_or_else(|| Center {
            geometry,
            mask_valid_rect: rect,
            stamp_eligible: None,
            populated_layers: BTreeSet::new(),
            frame_layers: None,
            degraded_layers: BTreeSet::new(),
            bands: (rect[1]..rect[3]).step_by(64).map(|_| Band::default()).collect(),
            bytes: 0,
            #[cfg(test)]
            last_leaf_hits: 0,
            #[cfg(test)]
            last_stamp_hits: 0,
            #[cfg(test)]
            last_stripe_rows: 0,
            #[cfg(test)]
            last_col_tiles: 0,
        });
        self.resident.store(center.bytes, Ordering::Relaxed);
        match center.render(ctx, request, publish, self.resident.clone()) {
            Ok(summary) => {
                self.resident.store(center.bytes, Ordering::Relaxed);
                #[cfg(test)]
                {
                    self.last_leaf_hits.store(center.last_leaf_hits, Ordering::Relaxed);
                    self.last_stamp_hits.store(center.last_stamp_hits, Ordering::Relaxed);
                    self.last_stripe_rows.store(center.last_stripe_rows, Ordering::Relaxed);
                    self.last_col_tiles.store(center.last_col_tiles, Ordering::Relaxed);
                }
                *slot = Some(center);
                Ok(summary)
            }
            Err(Error::Capacity | Error::Reduce) if !ctx.cancelled() => {
                // Drop the entire pool before the direct engine starts. It
                // overwrites every band, including any progressive previews.
                drop(center);
                self.resident.store(0, Ordering::Relaxed);
                drop(slot);
                fallback()?;
                let attempt = request.attempt.checked_add(1).ok_or(Error::Capacity)?;
                DirectLayerEngine.render(ctx, request, &|p| publish(RgbaPatch { attempt, ..p }))
            }
            Err(e) => {
                // Incremental work only writes missing keys. A cancelled
                // attempt can therefore roll back without copying the pool.
                self.resident.store(0, Ordering::Relaxed);
                if !center.populated_layers.is_empty() || center.frame_layers.is_some() {
                    let keep_frames = center.frame_layers.is_some();
                    for band in &mut center.bands {
                        band.retain(&center.populated_layers, keep_frames);
                    }
                    center.bytes = center.bands.iter().map(Band::bytes).sum();
                    self.resident.store(center.bytes, Ordering::Relaxed);
                    *slot = Some(center);
                }
                Err(e)
            }
        }
    }
}

fn parallel(ctx: &RgbaContext<'_>, jobs: usize, run: impl Fn() -> Result<()> + Sync) -> Result<()> {
    let n = ctx.workers.min(jobs).max(1);
    if n == 1 {
        return run();
    }
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..n).map(|_| s.spawn(&run)).collect();
        for job in handles {
            job.join().map_err(|_| Error::Stale)??;
        }
        Ok(())
    })
}

impl Center {
    // The desktop mailbox addresses bands relative to the *request*.
    // A contained viewport can start midway through a cached band. Read
    // at most two immutable source bands into each destination strip.
    fn recompose(
        &self,
        ctx: &RgbaContext<'_>,
        q: &RgbaRenderRequest,
        passes: &[Pass<'_>],
        frame_passes: Option<&[Pass<'_>; 2]>,
        publish: &PublishRgba<'_>,
    ) -> Result<()> {
        let [x, y, r, t] = self.mask_valid_rect;
        let [a, b, c, d] = q.rect_rel_px;
        let cols: Vec<_> =
            ((a - x + 3) as usize / 64..((c - x + 3) as usize).div_ceil(64)).collect();
        let order = center_order(((d - b) as usize).div_ceil(64));
        let next = AtomicUsize::new(0);
        parallel(ctx, order.len(), || {
            loop {
                if ctx.cancelled() {
                    return Err(Error::Stale);
                }
                let Some(&index) = order.get(next.fetch_add(1, Ordering::Relaxed)) else {
                    return Ok(());
                };
                let bottom = b + 64 * index as i32;
                if bottom >= d {
                    return Ok(());
                }
                let top = d.min(bottom + 64);
                let dest = [a, bottom, c, top];
                let mut pixels = vec![background(q.style.background); count(dest)];
                for i in (bottom - y) as usize / 64..((top - y) as usize).div_ceil(64) {
                    let row = y + i as i32 * 64;
                    let src = [x, row, r, t.min(row + 64)];
                    for pass in passes {
                        if ctx.cancelled() {
                            return Err(Error::Stale);
                        }
                        pass.draw(&self.bands[i], &cols, src, dest, q, &mut pixels);
                    }
                    if let Some(frames) = frame_passes {
                        for (slot, pass) in frames.iter().enumerate() {
                            if ctx.cancelled() {
                                return Err(Error::Stale);
                            }
                            pass.draw_frame(&self.bands[i], slot, &cols, src, dest, q, &mut pixels);
                        }
                    }
                }
                if ctx.cancelled() {
                    return Err(Error::Stale);
                }
                publish(RgbaPatch {
                    progress_done: BAND_WORK,
                    progress_total: BAND_WORK,
                    rect_rel_px: dest,
                    attempt: q.attempt,
                    codec: 0,
                    rgba: &pixels,
                    complete: true,
                });
            }
        })
    }

    fn render(
        &mut self,
        ctx: &RgbaContext<'_>,
        q: &RgbaRenderRequest,
        publish: &PublishRgba<'_>,
        mask_bytes: Arc<AtomicU64>,
    ) -> Result<RgbaStreamSummary> {
        let dest_bands = ((q.rect_rel_px[3] - q.rect_rel_px[1]) as usize).div_ceil(64);
        let progress =
            RenderProgress::new(dest_bands as u64 * u64::from(BAND_WORK), dest_bands, publish);

        let [x, y, r, t] = self.mask_valid_rect;
        for (axis, (lo, hi)) in [(x, r), (y, t)].into_iter().enumerate() {
            let origin = q.anchor_world_px[axis];
            origin.checked_add(i64::from(lo) - 3).ok_or(Error::Reduce)?;
            origin.checked_add(i64::from(hi)).ok_or(Error::Reduce)?;
        }
        let workers = ctx.workers as u64;
        let available = ctx.worker_bytes().saturating_mul(workers);
        let limit = CachedProgressiveEngine::mask_budget(ctx, q);
        if limit == 0 || self.bytes > limit {
            return Err(Error::Capacity);
        }
        let worker_bytes = (available - limit) / workers;
        let quota = Quota { mask_bytes, limit, stop: AtomicBool::new(false) };
        let eff_filter = q.effective_filter(ctx.scene.graph);
        let passes: Vec<_> = q
            .style
            .passes
            .iter()
            .filter(|p| RgbaRenderRequest::pass_active(p, eff_filter, q.style.draw_text_origins))
            .map(|p| Pass::new(q, p, x, r))
            .collect();
        let wanted: BTreeSet<_> = passes.iter().flat_map(|p| p.keys.iter().copied()).collect();
        let missing: BTreeSet<_> = wanted.difference(&self.populated_layers).copied().collect();
        let cell_frames = q.resolved_cell_frames(ctx.scene.graph);
        let wanted_frame_layers: Option<Vec<Layer>> = cell_frames.as_ref().map(|cf| {
            let mut layers = cf.visible_layers.clone();
            layers.sort_unstable();
            layers.dedup();
            layers
        });
        let need_frame_walk =
            wanted_frame_layers.is_some() && self.frame_layers != wanted_frame_layers;
        if self.frame_layers != wanted_frame_layers && self.frame_layers.is_some() {
            for band in &mut self.bands {
                let freed = band.clear_frames();
                quota.mask_bytes.fetch_sub(freed, Ordering::Relaxed);
                self.bytes = self.bytes.saturating_sub(freed);
            }
            self.frame_layers = None;
        }
        let resolved_frame_passes = cell_frames.as_ref().map(|cf| [cf.pass(false), cf.pass(true)]);
        let frame_passes = resolved_frame_passes
            .as_ref()
            .map(|[a, b]| [Pass::new(q, a, x, r), Pass::new(q, b, x, r)]);
        let walk_needed = !missing.is_empty() || need_frame_walk;
        let crop = q.rect_rel_px != self.mask_valid_rect;
        let report = |p: RgbaPatch<'_>| {
            progress.advance(
                if p.complete && !crop && walk_needed { 0 } else { u64::from(p.progress_done) },
                Some(p),
            )
        };
        #[cfg(test)]
        {
            self.last_col_tiles = 0;
        }
        let mut next_stamp_eligible: Option<Vec<bool>> = None;
        if walk_needed {
            let visible = Visible::new(
                ctx,
                &missing,
                need_frame_walk.then(|| wanted_frame_layers.as_deref().unwrap_or(&[])),
                q,
                self.mask_valid_rect,
            )?;
            let band_count = self.bands.len();
            let covers_quarter = viewport_covers_root_quarter(ctx, q, x, r);
            let mut root_expanded_pages = 0u64;
            let mut root_expanded_elems = 0u64;
            for &root in q.roots(ctx.scene.graph) {
                let ri = root as usize;
                if let Some(&w) = visible.work.get(ri) {
                    root_expanded_pages = root_expanded_pages.saturating_add(w);
                }
                if let Some(cell) = ctx.scene.cells.get(ri) {
                    for (layer, &count) in &cell.expanded_elements {
                        if visible.layers.contains_key(layer) {
                            root_expanded_elems = root_expanded_elems.saturating_add(count);
                        }
                    }
                }
            }
            let heavy_scene = visible.refs >= 50_000
                || root_expanded_pages >= 50_000
                || root_expanded_elems >= 5_000_000;
            let moderate_scene = visible.refs >= 10_000
                || root_expanded_pages >= 10_000
                || root_expanded_elems >= 1_000_000;
            let max_col_tiles = if covers_quarter {
                8
            } else if heavy_scene {
                4
            } else if ctx.workers > band_count && moderate_scene {
                2
            } else {
                1
            };
            let col_ranges = build_col_ranges_capped(x, r, ctx.workers, max_col_tiles);
            let col_tiles = col_ranges.len();
            // A job owns disjoint 2D columns of its vertical strip. Rebuild the dynamic queue
            // after the skeleton pass (sorted longest-queue-first) so localized hotspots start
            // immediately across workers without delaying previews. On >= 8 workers keep 2D tiles
            // single-band (64 px tall) to eliminate multi-second single-tile tails (136 tiles at
            // 32T, 68 at 16T, 34 at 8T).
            let rows = if r - x >= 1024 && worker_bytes >= 64 << 20 {
                if col_tiles > 1 {
                    if ctx.workers <= 4
                        && band_count >= 8
                        && band_count.div_ceil(2) * col_tiles >= ctx.workers * 2
                    {
                        2
                    } else {
                        1
                    }
                } else if band_count.div_ceil(3) >= ctx.workers.min(band_count).max(1) {
                    3
                } else if band_count.div_ceil(2) >= ctx.workers.min(band_count).max(1) {
                    2
                } else {
                    1
                }
            } else {
                1
            };
            let stripe_count = band_count.div_ceil(rows);
            let tile_count = stripe_count * col_tiles;
            let active_workers = ctx.workers.min(tile_count).max(1);
            let shared_leaves = SharedLeaves::new(
                leaf_bytes(worker_bytes).saturating_mul(active_workers).min(16 << 20),
            );
            let candidate_stamps = if !q.exact_strict && q.precision_px >= 2 && visible.allow_shapes
            {
                SharedStamps::for_budget(
                    worker_bytes.saturating_mul(active_workers as u64),
                    worker_bytes,
                )
            } else {
                SharedStamps::new(0)
            };
            let stamp_reserve =
                (candidate_stamps.total_cap() as u64).div_ceil(active_workers as u64);
            let shared_stamps = if candidate_stamps.enabled()
                && worker_bytes > leaf_bytes(worker_bytes) as u64 + stamp_reserve + (4 << 20)
            {
                candidate_stamps
            } else {
                SharedStamps::new(0)
            };
            let stamp_reserve = (shared_stamps.total_cap() as u64).div_ceil(active_workers as u64);
            let pending: Vec<Mutex<Continuation>> =
                (0..tile_count).map(|_| Mutex::new(Continuation::default())).collect();
            let mut coarse_order = Vec::with_capacity(tile_count);
            let stripe_order = center_order(stripe_count);
            let col_order = center_order(col_tiles);
            for &s_idx in &stripe_order {
                for &c_idx in &col_order {
                    coarse_order.push(s_idx * col_tiles + c_idx);
                }
            }

            {
                let taken_bands = std::mem::take(&mut self.bands);
                let shared_bands: Vec<BandSlot<'_>> = taken_bands
                    .into_iter()
                    .enumerate()
                    .map(|(i, band)| {
                        let b = y + i as i32 * 64;
                        BandSlot::new(SharedBand::new(
                            q,
                            [x, b, r, t.min(b + 64)],
                            band,
                            col_tiles,
                            &passes,
                            frame_passes.as_ref(),
                            &quota,
                            (!crop).then_some(&report as &PublishRgba),
                            ctx.batch.cancel,
                        ))
                    })
                    .collect();
                let _restore = RestoreBandsGuard { dst: &mut self.bands, shared: &shared_bands };

                for detail in [false, true] {
                    if detail && q.precision_px == 64 {
                        break;
                    }
                    let job_order: Vec<usize> = if detail {
                        let mut order: Vec<usize> = (0..tile_count).collect();
                        // Schedule heaviest detail hotspots first (LPT by estimated deferred work)
                        // to eliminate tail stragglers.
                        order.sort_unstable_by_key(|&job_id| {
                            let st = pending[job_id].lock().unwrap();
                            std::cmp::Reverse((st.progress.pending, st.tasks.len()))
                        });
                        order
                    } else {
                        coarse_order.clone()
                    };
                    let next_job = AtomicUsize::new(0);
                    let run = || -> Result<()> {
                        let budget =
                            Budget::new(Usage { limit: worker_bytes, ..Default::default() }, None)?;
                        let _leaves =
                            budget.reserve(Class::Scratch, leaf_bytes(worker_bytes) as u64)?;
                        let _stamps = if stamp_reserve > 0 {
                            Some(budget.reserve(Class::Scratch, stamp_reserve)?)
                        } else {
                            None
                        };
                        let mut diag = LayerDiagnostics::default();
                        let mut worker = ctx.scene.worker(
                            0,
                            Layer(0, 0),
                            &ctx.batch,
                            &mut diag,
                            &budget,
                            None,
                            q.attempt,
                        );
                        let mut stamp_scratch = StampScratch::default();
                        loop {
                            worker.check()?;
                            if quota.stop.load(Ordering::Relaxed) {
                                return Err(Error::Capacity);
                            }
                            let Some(&job_id) =
                                job_order.get(next_job.fetch_add(1, Ordering::Relaxed))
                            else {
                                return Ok(());
                            };
                            let stripe_idx = job_id / col_tiles;
                            let col_tile = job_id % col_tiles;
                            let first = stripe_idx * rows;
                            let end_band = (first + rows).min(band_count);
                            let bottom = y + first as i32 * 64;
                            let top = t.min(y + end_band as i32 * 64);
                            let (col_start, col_end) = col_ranges[col_tile];
                            let local_cols = col_end - col_start;
                            let mask_x0 = x - 3 + (col_start as i32) * 64;
                            let mask_x1 = x - 3 + (col_end as i32) * 64;
                            let rect = if col_tiles == 1 {
                                [x, bottom, r, top]
                            } else {
                                [mask_x0.max(x), bottom, mask_x1.min(r), top]
                            };
                            debug_assert!(rect[0] >= x && rect[0] < rect[2] && rect[2] <= r);
                            // Reserve one full-width single-band preview buffer per active worker
                            // so transient preview synthesis stays strictly bounded by `Budget`.
                            let preview_band_bytes =
                                count([x, bottom, r, top.min(bottom + 64)]) as u64 * 4;
                            let _rgba = budget.reserve(Class::Scratch, preview_band_bytes)?;
                            let parts = &shared_bands[first..end_band];
                            let mut output = Stripe {
                                rect,
                                mask_x0,
                                col_tile,
                                col_start,
                                local_cols,
                                tile_count,
                                q,
                                quota: &quota,
                                cancel: ctx.batch.cancel,
                                parts,
                            };
                            let mut state = pending[job_id].lock().unwrap();
                            Walk::new(
                                ctx,
                                &mut worker,
                                &visible,
                                &mut output,
                                &shared_leaves,
                                &shared_stamps,
                                &mut stamp_scratch,
                            )
                            .run(detail, &mut state)?;
                        }
                    };
                    parallel(ctx, tile_count, run)?;
                }
            }
            for band in &mut self.bands {
                for key in &missing {
                    if let Some(mask) = band.masks.get_mut(key) {
                        mask.seal(&quota);
                    }
                }
                if need_frame_walk {
                    for mask in band.frame_masks.iter_mut().flatten() {
                        mask.seal(&quota);
                    }
                }
            }
            #[cfg(test)]
            {
                self.last_leaf_hits = shared_leaves.hits();
                self.last_stamp_hits = shared_stamps.hits();
                self.last_stripe_rows = rows;
                self.last_col_tiles = col_tiles;
            }
            if visible.has_gds_work && self.geometry.stamp_max_halo.is_some() {
                next_stamp_eligible = Some(if shared_stamps.enabled() {
                    visible.stamp_eligible
                } else {
                    vec![false; ctx.scene.cells.len()]
                });
            }
        }
        self.recompose(ctx, q, &passes, frame_passes.as_ref(), &report)?;
        if ctx.cancelled() {
            return Err(Error::Stale);
        }
        if let Some(elig) = next_stamp_eligible {
            self.stamp_eligible = Some(elig);
        }
        if need_frame_walk {
            self.frame_layers = wanted_frame_layers;
        }
        self.bytes = quota.mask_bytes.load(Ordering::Relaxed);
        if !missing.is_empty() {
            // Keep hidden layers. Retire obsolete widths after a successful
            // replacement, including when one layer has several live passes.
            let before = self.populated_layers.len();
            self.populated_layers.retain(|k| {
                wanted.contains(k) || wanted.range((k.0, 0)..=(k.0, u32::MAX)).next().is_none()
            });
            let prune = before != self.populated_layers.len();
            self.populated_layers.extend(missing);
            if prune {
                for band in &mut self.bands {
                    self.bytes -= band.retain(&self.populated_layers, true);
                }
            }
        }
        self.degraded_layers =
            self.bands.iter().flat_map(|b| b.degraded.iter().map(|k| k.0)).collect();
        let mut result = RgbaStreamSummary {
            active_engine: "cached",
            mask_cache_bytes: self.bytes,
            ..Default::default()
        };
        for (i, band) in self.bands.iter().enumerate() {
            let bottom = y + i as i32 * 64;
            if bottom >= q.rect_rel_px[3] || bottom + 64 <= q.rect_rel_px[1] {
                continue;
            }
            for (k, folded) in &band.folded {
                if wanted.contains(k) {
                    result.folded_count += folded;
                }
            }
            if !self.degraded_layers.is_empty() {
                for pass in &passes {
                    if pass.keys.iter().any(|k| band.degraded.contains(k)) {
                        result.degraded_layers.extend(&pass.style.layers);
                    }
                }
            }
        }
        Ok(result)
    }
}

// Raster already widened the strokes. Only text needs raw neighbor
// samples after painting. Keep a common three-pixel horizontal margin
// and six private boundary rows, regardless of the pass stroke.
const FILL: usize = 0;
const H: usize = 1;
const V: usize = 2;
const VERTEX: usize = 3;
const XH: usize = 4;
const XV: usize = 5;
const MICRO: usize = 6;
const TEXT: usize = 7;
const GRID_8: [bool; 8] = [true, false, false, false, false, false, false, false];
const PLANES: [(Plane, usize); 9] = [
    (Plane::Interior, FILL),
    (Plane::Top, H),
    (Plane::Bottom, H),
    (Plane::Left, V),
    (Plane::Right, V),
    (Plane::Vertex, VERTEX),
    (Plane::CrossHorizontal, XH),
    (Plane::CrossVertical, XV),
    (Plane::TextOrigin, TEXT),
];

#[derive(Default)]
struct Mask {
    dirs: [Box<[u32]>; 8],
    pool: Vec<Block>,
    halo: Box<[u64]>,
}

static EMPTY: Block = [0; 64];
static FULL: Block = [u64::MAX; 64];

impl Mask {
    // A series of partial previews can saturate a block. Compact once at
    // the band barrier, when no subsequent writes can use the spare slots.
    fn seal(&mut self, quota: &Quota) {
        let capacity = self.pool.capacity();
        if self.pool.contains(&FULL) {
            let mut ids = Vec::with_capacity(self.pool.len());
            let mut next = 2;
            self.pool.retain(|block| {
                if *block == FULL {
                    ids.push(1);
                    false
                } else {
                    ids.push(next);
                    next += 1;
                    true
                }
            });
            for id in self.dirs.iter_mut().flatten() {
                if *id >= 2 {
                    *id = ids[*id as usize - 2];
                }
            }
        }
        self.pool.shrink_to_fit();
        let released = (capacity - self.pool.capacity()) * size_of::<Block>();
        quota.mask_bytes.fetch_sub(released as u64, Ordering::Relaxed);
    }

    fn bytes(&self) -> u64 {
        (self.dirs.iter().map(|d| size_of_val(&**d)).sum::<usize>()
            + self.pool.capacity() * size_of::<Block>()
            + size_of_val(&*self.halo)) as u64
    }

    fn block(&self, plane: usize, col: usize) -> &Block {
        match self.dirs[plane].get(col).copied().unwrap_or(0) {
            0 => &EMPTY,
            1 => &FULL,
            i => &self.pool[i as usize - 2],
        }
    }

    fn merge(
        &mut self,
        plane: usize,
        col: usize,
        cols: usize,
        bits: Block,
        quota: &Quota,
    ) -> Result<bool> {
        if self.dirs[plane].is_empty() {
            quota.charge(cols * size_of::<u32>())?;
            self.dirs[plane] = vec![0; cols].into_boxed_slice();
        }
        let id = &mut self.dirs[plane][col];
        if *id == 1 {
            return Ok(false);
        }
        if *id == 0 {
            if bits == FULL {
                *id = 1;
                return Ok(true);
            }
            if self.pool.len() == self.pool.capacity() {
                let grow = (self.pool.len() / 2).clamp(1, 128).min(cols * 8 - self.pool.len());
                quota.charge(grow * size_of::<Block>())?;
                self.pool.try_reserve_exact(grow).map_err(|_| Error::Capacity)?;
            }
            *id = self.pool.len() as u32 + 2;
            self.pool.push(bits);
        } else {
            let dst = &mut self.pool[*id as usize - 2];
            let mut added = 0;
            for (a, b) in dst.iter_mut().zip(bits) {
                added |= b & !*a;
                *a |= b;
            }
            return Ok(added != 0);
        }
        Ok(true)
    }

    #[expect(clippy::too_many_arguments, reason = "column-sliced sparse mask ingestion")]
    fn ingest_cols(
        &mut self,
        tile: &Tile<'_>,
        changes: &laylark_raster::ChangedBlocks,
        rect: Rect,
        mask_x0: i32,
        col_start: usize,
        local_cols: usize,
        dirty: &mut Dirty,
        quota: &Quota,
    ) -> Result<()> {
        let spec = tile.spec();
        let h = (rect[1] - spec.origin[1]) as usize;
        let rows = (rect[3] - rect[1]) as usize;
        let stride = spec.width as usize / 64;
        let total_cols = dirty.cols;
        let skip = (mask_x0 - spec.origin[0]) as usize;
        for (plane, index) in PLANES {
            let data =
                if changes.sparse() { None } else { Some(tile.plane(plane)?.as_chunks::<8>().0) };
            for local_col in 0..local_cols {
                let col = col_start + local_col;
                if self.dirs[index].get(col) == Some(&1) && index != TEXT {
                    continue;
                }
                let x = skip + local_col * 64;
                let pad = if index == TEXT { 3 } else { 0 };
                if !changes.intersects(plane, [x, h - pad], [x + 63, h + rows - 1 + pad]) {
                    continue;
                }
                let word = |row: usize| {
                    let offset = (spec.height as usize - 1 - row) * stride + local_col + skip / 64;
                    let shift = skip % 64;
                    let word = |j: usize| match data {
                        Some(words) => u64::from_le_bytes(words[offset + j]),
                        None => changes.word(plane, local_col + skip / 64 + j, row),
                    };
                    let mut bits = word(0) >> shift;
                    if shift != 0 && local_col + skip / 64 + 1 < stride {
                        bits |= word(1) << (64 - shift);
                    }
                    bits
                };
                let mut block = EMPTY;
                let mut any = 0;
                for (i, dst) in block[..rows].iter_mut().enumerate() {
                    *dst = word(i + h);
                    any |= *dst;
                }
                if any != 0 && self.merge(index, col, total_cols, block, quota)? {
                    dirty.set(col);
                }
                if index == TEXT {
                    for i in 0..6 {
                        let bits = word(if i < 3 { h - 3 + i } else { h + rows + i - 3 });
                        if bits != 0 {
                            if self.halo.is_empty() {
                                quota.charge(total_cols * 6 * size_of::<u64>())?;
                                self.halo = vec![0; total_cols * 6].into_boxed_slice();
                            }
                            let dst = &mut self.halo[col * 6 + i];
                            if bits & !*dst != 0 {
                                *dst |= bits;
                                dirty.set(col);
                            }
                        }
                    }
                }
            }
        }
        let micro_data =
            if changes.sparse() { None } else { tile.micro().map(|b| b.as_chunks::<8>().0) };
        if changes.sparse() || micro_data.is_some() {
            for local_col in 0..local_cols {
                let col = col_start + local_col;
                if self.dirs[MICRO].get(col) == Some(&1) {
                    continue;
                }
                let x = skip + local_col * 64;
                if !changes.micro_intersects([x, h], [x + 63, h + rows - 1]) {
                    continue;
                }
                let word = |row: usize| {
                    let offset = (spec.height as usize - 1 - row) * stride + local_col + skip / 64;
                    let shift = skip % 64;
                    let word = |j: usize| match micro_data {
                        Some(words) => u64::from_le_bytes(words[offset + j]),
                        None => changes.micro_word(local_col + skip / 64 + j, row),
                    };
                    let mut bits = word(0) >> shift;
                    if shift != 0 && local_col + skip / 64 + 1 < stride {
                        bits |= word(1) << (64 - shift);
                    }
                    bits
                };
                let mut block = EMPTY;
                let mut any = 0;
                for (i, dst) in block[..rows].iter_mut().enumerate() {
                    *dst = word(i + h);
                    any |= *dst;
                }
                if any != 0 && self.merge(MICRO, col, total_cols, block, quota)? {
                    dirty.set(col);
                }
            }
        }
        Ok(())
    }
}

struct Dirty {
    cols: usize,
    words: Vec<u64>,
}
impl Dirty {
    fn set(&mut self, col: usize) {
        self.words[col / 64] |= 1 << (col % 64);
    }

    fn take(&mut self) -> Vec<usize> {
        let mut cols = Vec::new();
        let mut carry = 0;
        for i in 0..self.words.len() {
            let word = std::mem::take(&mut self.words[i]);
            let next = self.words.get(i + 1).copied().unwrap_or(0);
            let mut bits = word | word << 1 | word >> 1 | carry | next << 63;
            carry = word >> 63;
            while bits != 0 {
                let col = i * 64 + bits.trailing_zeros() as usize;
                if col < self.cols {
                    cols.push(col);
                }
                bits &= bits - 1;
            }
        }
        cols
    }
}

fn at(row: &[bool], x: i64, k: i64) -> bool {
    row.is_empty() || row[x.div_euclid(k).rem_euclid(row.len() as i64) as usize]
}

fn expand(row: &[bool], x: i64, k: i64, cols: usize) -> Vec<u64> {
    if row.is_empty() {
        return vec![u64::MAX; cols];
    }
    let period = row.len() as i64 * k;
    let word =
        |start: i64| (0..64).fold(0, |bits, i| bits | (u64::from(at(row, start + i, k)) << i));
    let phase = x.rem_euclid(period);
    if 64 % period == 0 {
        vec![word(0).rotate_right(phase as u32); cols]
    } else {
        (0..cols).map(|i| word(phase + i as i64 * 64)).collect()
    }
}

// All physical layers in a pass are ORed before applying its opacity once.
struct Pass<'a> {
    style: &'a ResolvedPass,
    keys: Vec<Stroke>,
    pattern: Vec<Vec<u64>>,
    dash: Vec<u64>,
    grid_x: Vec<u64>,
    period: i64,
    text: Option<[u8; 3]>,
}

impl<'a> Pass<'a> {
    fn new(q: &RgbaRenderRequest, style: &'a ResolvedPass, x: i32, r: i32) -> Self {
        let k = i64::from(q.ks);
        let stroke = q.ks * u32::from(style.width.max(1));
        let period = if style.dash_scale { i64::from(stroke) } else { k };
        let cols = ((r - x + 6) as usize).div_ceil(64);
        let start = q.anchor_world_px[0] + i64::from(x) - 3;
        let grid_x = if style.fill.is_none() && style.frame.is_some() {
            expand(&GRID_8, start, k, cols)
        } else {
            Vec::new()
        };
        Self {
            style,
            period,
            keys: style.layers.iter().map(|&l| (l, stroke)).collect(),
            pattern: style.pattern.iter().rev().map(|row| expand(row, start, k, cols)).collect(),
            dash: expand(&style.dash, start, period, cols),
            grid_x,
            text: (q.style.draw_text_origins && q.object_filter.text)
                .then_some(style.text)
                .flatten(),
        }
    }

    fn draw(
        &self,
        band: &Band,
        cols: &[usize],
        src: Rect,
        dest: Rect,
        q: &RgbaRenderRequest,
        pixels: &mut [Pixel],
    ) {
        if self.keys.iter().any(|key| band.degraded.contains(key)) {
            return;
        }
        let masks: Vec<_> = self.keys.iter().filter_map(|key| band.masks.get(key)).collect();
        if masks.is_empty() {
            return;
        }
        self.draw_masks(&masks, cols, src, dest, q, pixels);
    }

    fn draw_frame(
        &self,
        band: &Band,
        slot: usize,
        cols: &[usize],
        src: Rect,
        dest: Rect,
        q: &RgbaRenderRequest,
        pixels: &mut [Pixel],
    ) {
        if let Some(mask) = band.frame_masks[slot].as_ref() {
            self.draw_masks(&[mask], cols, src, dest, q, pixels);
        }
    }

    fn draw_masks(
        &self,
        masks: &[&Mask],
        cols: &[usize],
        src: Rect,
        dest: Rect,
        q: &RgbaRenderRequest,
        pixels: &mut [Pixel],
    ) {
        let rows = (src[3] - src[1]) as usize;
        let gy = q.anchor_world_px[1] + i64::from(src[1]);
        let k = i64::from(q.ks);
        let width = (dest[2] - dest[0]) as usize;
        let skip = (dest[0] - src[0] + 3) as usize;
        let first = (src[1].max(dest[1]) - src[1]) as usize;
        let end = (src[3].min(dest[3]) - src[1]) as usize;
        let use_grid = !self.grid_x.is_empty();
        let mut vertical = [0; 64];
        let mut grid_y = [0; 64];
        let mut pattern = [None; 64];
        for i in 0..rows {
            let y = gy + i as i64;
            if at(&self.style.dash, y, self.period) {
                vertical[i] = u64::MAX;
            }
            if use_grid && at(&GRID_8, y, k) {
                grid_y[i] = u64::MAX;
            }
            if !self.pattern.is_empty() {
                pattern[i] = Some(
                    &self.pattern[y.div_euclid(k).rem_euclid(self.pattern.len() as i64) as usize],
                );
            }
        }
        let mut merged = [EMPTY; 8];
        for &col in cols {
            if masks.len() > 1 {
                merged.fill(EMPTY);
            }
            let mut occupied = false;
            let mut planes = [&EMPTY; 8];
            let mut origins = EMPTY;
            for mask in masks {
                for (p, plane) in planes[..TEXT].iter_mut().enumerate() {
                    let b = mask.block(p, col);
                    if std::ptr::eq(b, &EMPTY) {
                        continue;
                    }
                    occupied = true;
                    if masks.len() == 1 {
                        *plane = b;
                    } else {
                        for (v, w) in merged[p].iter_mut().zip(b) {
                            *v |= *w;
                        }
                    }
                }
                if self.text.is_none() || (mask.dirs[TEXT].is_empty() && mask.halo.is_empty()) {
                    continue;
                }
                let left = mask.block(TEXT, col.wrapping_sub(1));
                let mid = mask.block(TEXT, col);
                let right = mask.block(TEXT, col + 1);
                if mask.halo.is_empty()
                    && [left, mid, right].iter().all(|b| std::ptr::eq(*b, &EMPTY))
                {
                    continue;
                }
                occupied = true;
                let mut padded = [0; 70];
                if !mask.halo.is_empty() {
                    let halo = &mask.halo[6 * col..6 * col + 6];
                    padded[..3].copy_from_slice(&halo[..3]);
                    padded[rows + 3..rows + 6].copy_from_slice(&halo[3..]);
                }
                padded[3..rows + 3].copy_from_slice(&mid[..rows]);
                for i in 0..rows {
                    origins[i] |= mid[i];
                    for d in 1..=3 {
                        origins[i] |= padded[i + 3 - d]
                            | padded[i + 3 + d]
                            | mid[i] << d
                            | mid[i] >> d
                            | left[i] >> (64 - d)
                            | right[i] << (64 - d);
                    }
                }
            }
            if !occupied {
                continue;
            }
            if masks.len() > 1 {
                planes = merged.each_ref();
            }
            let p = self.style;
            for i in first..end {
                let base = (src[1] + i as i32 - dest[1]) as usize * width;
                let fill = if p.fill.is_some() {
                    (planes[FILL][i] | planes[MICRO][i])
                        & pattern[i].map_or(u64::MAX, |row| row[col])
                } else {
                    0
                };
                let micro_frame =
                    if use_grid { planes[MICRO][i] & (grid_y[i] | self.grid_x[col]) } else { 0 };
                let frame = if p.frame.is_some() {
                    planes[H][i] & self.dash[col]
                        | planes[V][i] & vertical[i]
                        | planes[VERTEX][i]
                        | micro_frame
                } else {
                    0
                };
                let cross = if p.cross.is_some() {
                    planes[XH][i] & self.dash[col] | planes[XV][i] & vertical[i]
                } else {
                    0
                };
                let mut bits = origins[i] | cross | frame | fill;
                while bits != 0 {
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let x = (col * 64 + bit).wrapping_sub(skip);
                    if x >= width {
                        continue;
                    }
                    let px = &mut pixels[base + x];
                    let flag = 1u64 << bit;
                    let color = if origins[i] & flag != 0 {
                        self.text
                    } else if cross & flag != 0 {
                        p.cross
                    } else if frame & flag != 0 {
                        p.frame
                    } else {
                        None
                    };
                    if let Some([r, g, b]) = color {
                        *px = [r, g, b, 255];
                    } else if let Some(fill) = &p.fill {
                        *px = fill.over(*px);
                    }
                }
            }
        }
    }
}

/// Return `true` when the viewport width covers at least 25% of the merged root structure
/// width (in DBU, pure integer arithmetic, zero floats). Empty, unknown, or zero-width roots
/// are treated as wide so 2D horizontal splitting remains eligible.
fn viewport_covers_root_quarter(
    ctx: &RgbaContext<'_>,
    q: &RgbaRenderRequest,
    x: i32,
    r: i32,
) -> bool {
    let mut extent = Extent::Empty;
    for &root in q.roots(ctx.scene.graph) {
        if let Some(node) = ctx.scene.graph.node(root) {
            extent = crate::planner::union(extent, node.extent);
        }
    }
    let Extent::Known(bounds) = extent else {
        return true;
    };
    let root_w = u128::from(bounds.min[0].abs_diff(bounds.max[0]));
    if root_w == 0 {
        return true;
    }
    let view_px = u128::from(r.saturating_sub(x).max(0) as u64);
    let dbu_num = u128::from(q.dbu_per_px.num.max(0) as u64);
    let dbu_den = u128::from(q.dbu_per_px.den.max(1));
    4u128.saturating_mul(view_px).saturating_mul(dbu_num) >= root_w.saturating_mul(dbu_den)
}

/// Partition `0..total_cols` into 2..=8 horizontal 2D column tiles scaling with worker count
/// (`workers / 4` clamped to `2..=max_cols.min(8)` and capped to at least 3 columns per tile)
/// when `max_cols > 1`, the viewport is at least 1280 px wide, and at least 4 workers are
/// available. Any trailing pure-right-margin column (`x - 3 + col_start * 64 >= r`) is merged
/// into the preceding tile so every tile strictly satisfies `x <= rect[0] < rect[2] <= r`.
#[cfg(test)]
fn build_col_ranges(x: i32, r: i32, workers: usize, allow_2d: bool) -> Vec<(usize, usize)> {
    build_col_ranges_capped(x, r, workers, if allow_2d { 8 } else { 1 })
}

fn build_col_ranges_capped(x: i32, r: i32, workers: usize, max_cols: usize) -> Vec<(usize, usize)> {
    let total_cols = ((r - x + 6) as usize).div_ceil(64);
    if max_cols <= 1 || r - x < 1280 || workers < 4 || total_cols < 2 {
        return vec![(0, total_cols)];
    }
    let desired = (workers / 4).clamp(2, max_cols.min(8)).min((total_cols / 3).max(2));
    let mut ranges = Vec::with_capacity(desired);
    for i in 0..desired {
        let start = i * total_cols / desired;
        let end = (i + 1) * total_cols / desired;
        if start < end {
            ranges.push((start, end));
        }
    }
    while ranges.len() >= 2 {
        let last_start = ranges.last().unwrap().0;
        if i64::from(x) - 3 + (last_start as i64) * 64 >= i64::from(r) {
            let (_, last_end) = ranges.pop().unwrap();
            ranges.last_mut().unwrap().1 = last_end;
        } else {
            break;
        }
    }
    ranges
}

struct BandSlot<'a> {
    state: Mutex<SharedBand<'a>>,
    publish: Mutex<u64>,
}

impl<'a> BandSlot<'a> {
    fn new(band: SharedBand<'a>) -> Self {
        Self { state: Mutex::new(band), publish: Mutex::new(0) }
    }

    fn emit(&self, payload: PreviewPayload<'a>) {
        if payload.pixels.is_empty() {
            if payload.delta > 0 {
                payload.emit_progress_only();
            }
            return;
        }
        // Serialize non-empty RGBA writes per band so desktop mailbox seqlocks observe a
        // strict single writer per band and stale out-of-order snapshots never regress pixels.
        let mut last_seq = self.publish.lock().unwrap_or_else(|e| e.into_inner());
        if payload.seq > *last_seq {
            *last_seq = payload.seq;
            payload.emit_full();
        } else if payload.delta > 0 {
            payload.emit_progress_only();
        }
    }
}

struct RestoreBandsGuard<'b, 's, 'p> {
    dst: &'b mut Vec<Band>,
    shared: &'s [BandSlot<'p>],
}

impl Drop for RestoreBandsGuard<'_, '_, '_> {
    fn drop(&mut self) {
        self.dst.clear();
        self.dst.extend(self.shared.iter().map(|slot| {
            std::mem::take(&mut slot.state.lock().unwrap_or_else(|e| e.into_inner()).band)
        }));
    }
}

struct PreviewPayload<'a> {
    publish: &'a PublishRgba<'a>,
    rect: Rect,
    delta: u32,
    attempt: u32,
    seq: u64,
    pixels: Vec<Pixel>,
}

impl PreviewPayload<'_> {
    fn emit_full(self) {
        (self.publish)(RgbaPatch {
            progress_done: self.delta,
            progress_total: BAND_WORK,
            rect_rel_px: self.rect,
            attempt: self.attempt,
            codec: 0,
            rgba: &self.pixels,
            complete: false,
        });
    }

    fn emit_progress_only(self) {
        (self.publish)(RgbaPatch {
            progress_done: self.delta,
            progress_total: BAND_WORK,
            rect_rel_px: [0; 4],
            attempt: self.attempt,
            codec: 0,
            rgba: &[],
            complete: false,
        });
    }
}

struct SharedBand<'a> {
    credit: u32,
    tile_credits: Vec<u32>,
    q: &'a RgbaRenderRequest,
    rect: Rect,
    band: Band,
    passes: &'a [Pass<'a>],
    frame_passes: Option<&'a [Pass<'a>; 2]>,
    quota: &'a Quota,
    publish: Option<&'a PublishRgba<'a>>,
    cancel: &'a AtomicBool,
    dirty: Dirty,
    last_preview_hash: Option<Hash>,
    next_seq: u64,
}

impl<'a> SharedBand<'a> {
    #[expect(clippy::too_many_arguments, reason = "shared 2D band preview output context")]
    fn new(
        q: &'a RgbaRenderRequest,
        rect: Rect,
        band: Band,
        col_tiles: usize,
        passes: &'a [Pass<'a>],
        frame_passes: Option<&'a [Pass<'a>; 2]>,
        quota: &'a Quota,
        publish: Option<&'a PublishRgba<'a>>,
        cancel: &'a AtomicBool,
    ) -> Self {
        let cols = ((rect[2] - rect[0] + 6) as usize).div_ceil(64);
        // Repaint retained layers once when adding another stroke. A cold
        // band starts empty, and only an actual mask delta invalidates it.
        let initial = if band.masks.is_empty() && band.frame_masks.iter().all(Option::is_none) {
            0
        } else {
            u64::MAX
        };
        Self {
            q,
            rect,
            band,
            passes,
            frame_passes,
            quota,
            publish,
            cancel,
            credit: 0,
            tile_credits: vec![0; col_tiles.max(1)],
            dirty: Dirty { cols, words: vec![initial; cols.div_ceil(64)] },
            last_preview_hash: None,
            next_seq: 0,
        }
    }

    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        if self.quota.stop.load(Ordering::Relaxed) {
            return Err(Error::Capacity);
        }
        Ok(())
    }

    fn advance_credit(&mut self, col_tile: usize, target: u32) -> u32 {
        self.tile_credits[col_tile] = self.tile_credits[col_tile].max(target);
        let avg = (self.tile_credits.iter().map(|&c| u64::from(c)).sum::<u64>()
            / self.tile_credits.len() as u64) as u32;
        let delta = avg.saturating_sub(self.credit);
        self.credit += delta;
        delta
    }

    fn finish_progress(&mut self, col_tile: usize) -> Option<PreviewPayload<'a>> {
        let publish = self.publish?;
        let delta = self.advance_credit(col_tile, BAND_WORK * 99 / 100);
        (delta > 0).then_some(PreviewPayload {
            publish,
            rect: [0; 4],
            delta,
            attempt: self.q.attempt,
            seq: 0,
            pixels: Vec::new(),
        })
    }

    fn preview(&mut self, col_tile: usize, target: u32) -> Result<Option<PreviewPayload<'a>>> {
        let Some(publish) = self.publish else {
            return Ok(None);
        };
        let delta = self.advance_credit(col_tile, target);
        let dirty_cols = self.dirty.take();
        let unchanged = || {
            Ok((delta > 0).then_some(PreviewPayload {
                publish,
                rect: [0; 4],
                delta,
                attempt: self.q.attempt,
                seq: 0,
                pixels: Vec::new(),
            }))
        };
        if dirty_cols.is_empty() {
            return unchanged();
        }
        let mut bg = background(self.q.style.background);
        bg[3] = 0;
        let mut pixels = vec![bg; count(self.rect)];
        let all_cols: Vec<usize> = (0..self.dirty.cols).collect();
        for pass in self.passes {
            self.check()?;
            pass.draw(&self.band, &all_cols, self.rect, self.rect, self.q, &mut pixels);
        }
        if let Some(frames) = self.frame_passes {
            for (slot, pass) in frames.iter().enumerate() {
                self.check()?;
                pass.draw_frame(
                    &self.band,
                    slot,
                    &all_cols,
                    self.rect,
                    self.rect,
                    self.q,
                    &mut pixels,
                );
            }
        }
        self.check()?;
        let hash = Hash::of(pixels.as_flattened());
        if self.last_preview_hash == Some(hash)
            || (self.last_preview_hash.is_none() && pixels.iter().all(|p| p[3] == 0))
        {
            return unchanged();
        }
        self.last_preview_hash = Some(hash);
        self.next_seq += 1;
        Ok(Some(PreviewPayload {
            publish,
            rect: self.rect,
            delta,
            attempt: self.q.attempt,
            seq: self.next_seq,
            pixels,
        }))
    }
}

const BAND_WORK: u32 = 10000;

// A queued subtree stays outstanding while being expanded. Replace its
// estimate with its children; never count both the parent and its leaves.
#[derive(Default)]
struct WalkProgress {
    pending: u128,
    done: u64,
}
impl WalkProgress {
    fn fraction(&self) -> u32 {
        let total = (u128::from(self.done) + self.pending).max(1);
        (u128::from(self.done) * u128::from(BAND_WORK) / total).min(9900) as u32
    }
    fn finish(&mut self, work: u64) {
        self.done = self.done.saturating_add(work);
    }
}

#[cfg(test)]
struct CachedSceneInv<'a>(&'a Shared<'a>);

#[cfg(test)]
impl Inventory for CachedSceneInv<'_> {
    fn segment(&self, _: u32, h: Hash) -> Option<&Segment> {
        self.0.segments.get(&h).copied()
    }
    fn has_page(&self, _: Hash) -> bool {
        false
    }
    fn companion(&self, node: u32, page: u32) -> Option<&[Placement]> {
        match self.0.source {
            Source::File(_, payloads, ..) => {
                payloads.placements.get(&(node, page)).map(Vec::as_slice)
            }
            _ => None,
        }
    }
}

type StrokeId = usize;
struct Visible {
    keys: Vec<Stroke>,
    by_index: Vec<Vec<StrokeId>>,
    work: Vec<u64>,
    extents: Vec<Extent>,
    small: Vec<bool>,
    refs: u64,
    layers: BTreeMap<Layer, Vec<StrokeId>>,
    visible_layer_words: Vec<u64>,
    frame_layer_words: Vec<u64>,
    chunks: BTreeMap<u32, Vec<(bool, bool)>>,
    max_stroke: u32,
    standalone_gds: bool,
    has_gds_work: bool,
    need_frames: bool,
    allow_shapes: bool,
    allow_text: bool,
    only_ext_frames: bool,
    stamp_eligible: Vec<bool>,
    stamp_filter_sig: u8,
}

impl Visible {
    fn new(
        ctx: &RgbaContext<'_>,
        missing: &BTreeSet<Stroke>,
        frame_layers: Option<&[Layer]>,
        q: &RgbaRenderRequest,
        mask_valid_rect: Rect,
    ) -> Result<Self> {
        let graph = ctx.scene.graph;
        let standalone_gds = is_standalone_gds(graph);
        let eff = q.effective_filter(graph);
        let allow_shapes = eff.shapes || eff.pins;
        let allow_text = eff.text && q.style.draw_text_origins;
        let has_gds_work = !missing.is_empty();
        let frame_words =
            frame_layers.map(|layers| frame_layer_words(graph, layers)).unwrap_or_default();
        let need_frames = frame_layers.is_some() && frame_words.iter().any(|&w| w != 0);
        let only_ext_frames = q.max_depth.is_none()
            && eff.cells == CellDisplay::Full
            && eff.external_gds == CellDisplay::Frame;
        let mut result = Self {
            keys: Vec::new(),
            by_index: vec![Vec::new(); graph.layers().len()],
            layers: BTreeMap::new(),
            refs: 0,
            small: Vec::with_capacity(ctx.scene.cells.len()),
            extents: Vec::with_capacity(ctx.scene.cells.len()),
            work: Vec::with_capacity(ctx.scene.cells.len()),
            visible_layer_words: vec![0; graph.layers().len().div_ceil(64)],
            frame_layer_words: frame_words,
            chunks: BTreeMap::new(),
            max_stroke: if need_frames { q.ks.max(1) } else { 1 },
            standalone_gds,
            has_gds_work,
            need_frames,
            allow_shapes,
            allow_text,
            only_ext_frames,
            stamp_eligible: Vec::new(),
            stamp_filter_sig: stamp_filter_sig(
                laylark_raster::ElementFilter {
                    shapes: eff.shapes,
                    text: eff.text,
                    pins: eff.pins,
                },
                q.style.draw_text_origins,
            ),
        };
        for &(layer, width) in missing {
            let Ok(index) = graph.layers().binary_search(&layer) else { continue };
            result.visible_layer_words[index / 64] |= 1 << (index % 64);
            let id = result.keys.len();
            result.keys.push((layer, width));
            result.by_index[index].push(id);
            result.layers.entry(layer).or_default().push(id);
            result.max_stroke = result.max_stroke.max(width);
        }
        for (id, cell) in ctx.scene.cells.iter().enumerate() {
            let info = graph.node(id as u32).ok_or(Error::Stale)?;
            let gds_words = crate::planner::fold_layer_words(cell, info.layer_words, eff);
            let has_gds = result.has_gds_subtree(gds_words, cell);
            let has_frame = result.hits_frame(info.layer_words)
                && (!result.only_ext_frames || cell.has_subtree_external);
            let ext = if has_frame {
                info.extent
            } else if has_gds {
                crate::planner::fold_extent(cell, info.extent, eff)
            } else {
                Extent::Empty
            };
            result.extents.push(ext);
            result.small.push(matches!(
                ext,
                Extent::Known(b)
                    if u128::from(longest(b)) * u128::from(q.dbu_per_px.den)
                        <= 64 * u128::from(q.ks) * q.dbu_per_px.num as u128
            ));
            let visits = cell
                .expanded
                .iter()
                .filter(|(l, _)| result.layers.contains_key(l))
                .fold(0u64, |n, (_, v)| n.saturating_add(*v));
            result.work.push(visits.max(1));
        }
        // Deferred chunks store deduplicated child ids, not layer words.
        // Compute their intersection once, shared by every band/instance.
        for (id, cell) in ctx.scene.cells.iter().enumerate() {
            if cell.chunks.is_empty() {
                continue;
            }
            let mut hits = Vec::with_capacity(cell.chunks.len());
            for chunk in &cell.chunks {
                result.refs += chunk.count as u64;
                if ctx.cancelled() {
                    return Err(Error::Stale);
                }
                hits.push((
                    chunk.children.iter().any(|&child| {
                        result.extents.get(child as usize).copied().unwrap_or(Extent::Empty)
                            != Extent::Empty
                    }),
                    chunk.children.iter().all(|&c| result.small[c as usize]),
                ));
            }
            result.chunks.insert(id as u32, hits);
        }
        if result.has_gds_work
            && !q.exact_strict
            && q.precision_px >= 2
            && eff.shapes
            && let Some(max_halo) =
                stamp_max_halo(&q.style.passes, eff, q.style.draw_text_origins, q.ks)
        {
            let topo = ctx.scene.stamp_topology(q.root, q.roots(graph));
            result.stamp_eligible = compute_stamp_eligible_with_topology(
                &topo,
                ctx.scene.cells,
                ctx.scene.stats,
                ctx.batch.view,
                Some(mask_valid_rect),
                q.precision_px,
                q.ks,
                q.exact_strict,
                q.max_depth,
                eff,
                !ctx.scene.index.provenance.is_empty(),
                max_halo,
            );
        }
        Ok(result)
    }
    fn hits(&self, words: &[u64]) -> bool {
        words.iter().zip(&self.visible_layer_words).any(|(a, b)| a & b != 0)
    }
    fn hits_frame(&self, words: &[u64]) -> bool {
        self.need_frames && words.iter().zip(&self.frame_layer_words).any(|(a, b)| a & b != 0)
    }
    fn has_gds_subtree(&self, words: &[u64], cell: &CellInfo) -> bool {
        self.has_gds_work
            && self.hits(words)
            && ((self.allow_shapes && cell.has_subtree_shapes)
                || (self.allow_text && cell.has_subtree_text))
    }
    fn has_own_gds(&self, cell: &CellInfo) -> bool {
        self.has_gds_work
            && ((self.allow_shapes && cell.has_own_shapes)
                || (self.allow_text && cell.has_own_text))
    }
}

#[derive(Clone, Copy)]
struct Instance {
    level: u32,
    node: u32,
    linear: Orientation,
    offset: Point,
}

#[derive(Clone, Copy)]
struct Array {
    dims: [u16; 2],
    steps: [Point; 2],
    // Half-open index window relative to the current bisection node.
    first: [u16; 2],
    end: [u16; 2],
}

#[derive(Clone, Copy)]
enum Task {
    Cell,
    Fold(Bounds),
    Frame(Bounds, u8),
    Array(Array),
    Lattice(Array),
    Chunk(usize),
    ChunkDetail(usize),
    Children,
    Page(usize),
    PageDetail(usize),
    VirtualPage(Hash, usize),
    VirtualPageDetail(Hash, usize),
}

// Never retain the Arc returned by read_edges in a pending item.
#[derive(Clone, Copy)]
struct WorkItem {
    span: u64,
    instance: Instance,
    task: Task,
}
fn bounds(a: Point, b: Point) -> Bounds {
    Bounds { min: [a[0].min(b[0]), a[1].min(b[1])], max: [a[0].max(b[0]), a[1].max(b[1])] }
}

fn longest(b: Bounds) -> u64 {
    b.min[0].abs_diff(b.max[0]).max(b.min[1].abs_diff(b.max[1]))
}

impl Instance {
    fn envelope(self, b: Bounds) -> Result<Bounds> {
        Ok(bounds(self.linear.apply(self.offset, b.min)?, self.linear.apply(self.offset, b.max)?))
    }
}
impl Array {
    fn envelope(self, mut b: Bounds) -> Result<Bounds> {
        for (step, n) in self.steps.into_iter().zip(self.dims) {
            for i in 0..2 {
                let d = step[i] * i64::from(n - 1);
                b.min[i] = b.min[i].checked_add(d.min(0)).ok_or(Error::Reduce)?;
                b.max[i] = b.max[i].checked_add(d.max(0)).ok_or(Error::Reduce)?;
            }
        }
        Ok(b)
    }

    // Project the band back onto each lattice axis, enclosing the other
    // axis by its extreme offsets. Signed pitches, skew and zero pitch are
    // all legal. Preserve the original bisection tree for precision folds.
    fn clip(
        &mut self,
        inst: &mut Instance,
        b: Bounds,
        rect: Rect,
        pad: i64,
        q: &RgbaRenderRequest,
    ) -> Result<bool> {
        let original = self.dims;
        let den = i128::from(q.dbu_per_px.den);
        let num = i128::from(q.dbu_per_px.num);
        for axis in 0..2 {
            let mut lo = 0i128;
            let mut hi = i128::from(self.dims[axis] - 1);
            for i in 0..2 {
                let pitch = i128::from(self.steps[axis][i]);
                let span = i128::from(self.steps[1 - axis][i]) * i128::from(original[1 - axis] - 1);
                let margin =
                    i128::from(pad + 1 + i64::from(crate::planner::fold_px(q.precision_px, q.ks)));
                let center = i128::from(q.anchor_dbu[i]);
                let mut a = center + ((i128::from(rect[i]) - margin) * num).div_euclid(den)
                    - i128::from(b.max[i])
                    - span.max(0);
                let mut z = center + ((i128::from(rect[i + 2]) + margin) * num).div_euclid(den)
                    - i128::from(b.min[i])
                    - span.min(0);
                if pitch == 0 {
                    if a > 0 || z < 0 {
                        return Ok(false);
                    }
                    continue;
                }
                if pitch < 0 {
                    (a, z) = (-z, -a);
                }
                lo = lo.max(-(-a).div_euclid(pitch.abs()));
                hi = hi.min(z.div_euclid(pitch.abs()));
                if lo > hi {
                    return Ok(false);
                }
            }
            if q.precision_px == 0 {
                inst.offset = Orientation::default()
                    .apply(inst.offset, self.steps[axis].map(|d| d * lo as i64))?;
                self.dims[axis] = (hi - lo + 1) as u16;
                self.end[axis] = self.dims[axis];
            } else {
                self.first[axis] = lo as u16;
                self.end[axis] = (hi + 1) as u16;
            }
        }
        Ok(true)
    }
}

// A 2D tile owns one deferred queue and one dense/sparse scratch raster per
// active stroke, writing disjoint 64-px column blocks into shared 64-row bands.
struct Stripe<'a> {
    rect: Rect,
    mask_x0: i32,
    col_tile: usize,
    col_start: usize,
    local_cols: usize,
    tile_count: usize,
    q: &'a RgbaRenderRequest,
    quota: &'a Quota,
    cancel: &'a AtomicBool,
    parts: &'a [BandSlot<'a>],
}
impl Stripe<'_> {
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        if self.quota.stop.load(Ordering::Relaxed) {
            return Err(Error::Capacity);
        }
        Ok(())
    }
    fn preview(&mut self, target: u32) -> Result<()> {
        for part in self.parts {
            let payload = part.state.lock().unwrap().preview(self.col_tile, target)?;
            if let Some(p) = payload {
                part.emit(p);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct PenState {
    last: u64,
    work: Option<u64>,
    folded: u64,
    degraded: bool,
}

/// Internal circuit-breaker matching `planner::stream_subtree` (`remaining: 1_000_000`)
/// so Mode B never diverges from Mode A on multi-layer stamp builds.
const STAMP_BUILD_WORK_CAP: u64 = 1_000_000;

#[derive(Default)]
struct StampScratch<'b> {
    raster_pool: Vec<Raster<'b>>,
    stroke_to_slot: Vec<u32>,
    pages: Vec<(u32, Hash, usize, Orientation, Point)>,
    stack: Vec<(u32, Orientation, Point)>,
    array_stack: Vec<(Point, [u16; 2])>,
}

struct StampRasterBuilder<'s, 'b> {
    budget: &'b Budget<'b>,
    origin: [i32; 2],
    width: u16,
    height: u16,
    subpixel_limit: u64,
    ef: laylark_raster::ElementFilter,
    stroke_to_slot: &'s mut Vec<u32>,
    active_rasters: Vec<(StrokeId, Raster<'b>)>,
}

impl Drop for StampRasterBuilder<'_, '_> {
    fn drop(&mut self) {
        for &(id, _) in &self.active_rasters {
            self.stroke_to_slot[id] = u32::MAX;
        }
    }
}

impl<'s, 'b> StampRasterBuilder<'s, 'b> {
    #[expect(clippy::too_many_arguments, reason = "internal sparse stamp raster builder")]
    fn new(
        budget: &'b Budget<'b>,
        stroke_to_slot: &'s mut Vec<u32>,
        stroke_count: usize,
        origin: [i32; 2],
        width: u16,
        height: u16,
        subpixel_limit: u64,
        ef: laylark_raster::ElementFilter,
    ) -> Self {
        if stroke_to_slot.len() < stroke_count {
            stroke_to_slot.resize(stroke_count, u32::MAX);
        }
        Self {
            budget,
            origin,
            width,
            height,
            subpixel_limit,
            ef,
            stroke_to_slot,
            active_rasters: Vec::new(),
        }
    }

    fn ensure(
        &mut self,
        pool: &mut Vec<Raster<'b>>,
        id: StrokeId,
        key: Stroke,
    ) -> Result<&mut Raster<'b>> {
        let slot = self.stroke_to_slot[id];
        let idx = if slot == u32::MAX {
            let spec = Spec {
                revision: 1,
                view: 1,
                layer: key.0,
                group: 0,
                origin: self.origin,
                width: self.width,
                height: self.height,
                step: 1,
                planes: ALL_PLANES,
                k: key.1,
                cross_width: key.1,
            };
            let mut r = if let Some(mut reused) = pool.pop() {
                reused.reset_dense(spec, WORK)?;
                reused
            } else {
                Raster::new(self.budget, spec, WORK)?
            };
            r.set_subpixel_limit(self.subpixel_limit);
            r.set_element_filter(self.ef);
            let idx = self.active_rasters.len();
            self.stroke_to_slot[id] = idx as u32;
            self.active_rasters.push((id, r));
            idx
        } else {
            slot as usize
        };
        Ok(&mut self.active_rasters[idx].1)
    }

    #[inline]
    fn get_mut(&mut self, id: StrokeId) -> &mut Raster<'b> {
        let idx = self.stroke_to_slot[id] as usize;
        &mut self.active_rasters[idx].1
    }

    fn finish(
        mut self,
        visible: &Visible,
        pool: &mut Vec<Raster<'b>>,
        pool_cap: usize,
    ) -> Result<Vec<StampLayer>> {
        for &(id, _) in &self.active_rasters {
            self.stroke_to_slot[id] = u32::MAX;
        }
        let mut layers = Vec::with_capacity(self.active_rasters.len());
        for (id, r) in self.active_rasters.drain(..) {
            let tile = r.tile_ref()?;
            let key = visible.keys[id];
            if let Some(sl) = StampLayer::from_tile(key.0, key.1, tile) {
                layers.push(sl);
            }
            if pool.len() < pool_cap {
                pool.push(r);
            }
        }
        Ok(layers)
    }

    fn paint_folded(
        &mut self,
        visible: &Visible,
        pool: &mut Vec<Raster<'b>>,
        words: &[u64],
        min: Point,
        max: Point,
    ) -> Result<()> {
        for (word, (&a, &b)) in words.iter().zip(&visible.visible_layer_words).enumerate() {
            let mut bits = a & b;
            while bits != 0 {
                let index = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                for &id in &visible.by_index[index] {
                    let key = visible.keys[id];
                    self.ensure(pool, id, key)?.paint(Shape::Rect(min, max))?;
                }
            }
        }
        Ok(())
    }
}

struct Walk<'a, 's, 'b, 'o> {
    worker: &'a mut Worker<'s, 'b>,
    out: &'a mut Stripe<'o>,
    visible: &'a Visible,
    view: Viewport,
    pad: i64,
    window: Bounds,
    deferred_small: Vec<WorkItem>,
    detail: bool,
    expected: u128,
    progress: WalkProgress,
    visit_divisor: u64,
    remaining: usize,
    disk_left: usize,
    rasters: Vec<Option<Raster<'b>>>,
    states: Vec<PenState>,
    frame_rasters: [Option<Raster<'b>>; 2],
    frame_work: [Option<u64>; 2],
    frame_last: [u64; 2],
    clock: u64,
    ticks: u32,
    deadline: Option<Instant>,
    leaves: &'a SharedLeaves,
    stamps: &'a SharedStamps,
    stamp_scratch: &'a mut StampScratch<'b>,
}

impl<'a, 's, 'b, 'o> Walk<'a, 's, 'b, 'o> {
    fn new(
        ctx: &RgbaContext<'_>,
        worker: &'a mut Worker<'s, 'b>,
        visible: &'a Visible,
        out: &'a mut Stripe<'o>,
        leaves: &'a SharedLeaves,
        stamps: &'a SharedStamps,
        stamp_scratch: &'a mut StampScratch<'b>,
    ) -> Self {
        let stroke = i64::from(visible.max_stroke);
        let exact = out.q.precision_px == 0;
        let stripe_bands = out.parts.len();
        let stripes = ctx.workers.min(out.tile_count).clamp(1, 32) as u64;
        let pad = stroke.max(3) + stroke + 1;
        // Reject whole groups in DBU before doing four exact divisions.
        // One pixel of slack encloses both half-pixel tie directions.
        let edge = |i: usize, px: i64| {
            let q = out.q;
            let v = i128::from(q.anchor_dbu[i])
                + (i128::from(px) * i128::from(q.dbu_per_px.num))
                    .div_euclid(i128::from(q.dbu_per_px.den));
            v.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
        };
        let window = Bounds {
            min: [0, 1].map(|i| edge(i, i64::from(out.rect[i]) - pad - 1)),
            max: [0, 1].map(|i| edge(i, i64::from(out.rect[i + 2]) + pad + 1)),
        };
        Self {
            worker,
            visible,
            view: ctx.batch.view,
            pad,
            window,
            detail: false,
            deferred_small: Vec::new(),
            expected: 0,
            out,
            progress: WalkProgress::default(),
            // Expanded counts are whole-design page/layer visits. A stripe
            // clips the height, and folded runs and mixed pages share work.
            // Discount only unresolved visits, never actual page/chunk costs.
            visit_divisor: stripes * if exact { 1 } else { 2 },
            // This walk counts the union of all active layers, including
            // internal array nodes and page jobs. Bound it per band.
            remaining: if exact {
                1_024_000_000
            } else {
                8_000_000 * visible.layers.len().clamp(1, 16) * stripe_bands
            },
            disk_left: 64_000_000 * stripe_bands,
            rasters: visible.keys.iter().map(|_| None).collect(),
            states: visible.keys.iter().map(|_| PenState::default()).collect(),
            frame_rasters: [None, None],
            frame_work: [None, None],
            frame_last: [0, 0],
            clock: 0,
            ticks: 0,
            leaves,
            stamps,
            stamp_scratch,
            deadline: None,
        }
    }

    fn run(mut self, detail: bool, state: &mut Continuation) -> Result<()> {
        self.detail = detail;
        if detail {
            self.states = std::mem::take(&mut state.pens);
            self.frame_work = state.frame_work;
            self.remaining = state.remaining;
            self.disk_left = state.disk_left;
            self.expected = state.expected;
            self.progress = std::mem::take(&mut state.progress);
            self.deadline = Some(Instant::now() + Duration::from_millis(260));
            let tasks = std::mem::take(&mut state.tasks);
            for &item in &tasks {
                self.visit(item, 0)?;
                self.progress.pending -= u128::from(self.estimate(item));
            }
            self.out
                .quota
                .mask_bytes
                .fetch_sub((tasks.capacity() * size_of::<WorkItem>()) as u64, Ordering::Relaxed);
        } else {
            let roots = self.out.q.roots(self.worker.scene.graph);
            // Account for roots not scheduled yet, even if an earlier root
            // immediately folds or spills into a depth-first traversal.
            let (work, divisor) = (&self.visible.work, self.visit_divisor);
            let seed = |node: u32| {
                work.get(node as usize)
                    .copied()
                    .unwrap_or(1)
                    .div_ceil(divisor)
                    .min(u64::from(u32::MAX))
            };
            for &node in roots {
                self.progress.pending += u128::from(seed(node));
            }
            self.expected = self.progress.pending;
            if self.visible.refs > 0 && self.out.q.root.is_none() && self.out.q.precision_px != 0 {
                // A placement scans once, irrespective of its number of layers.
                // Allow three overlapping stripes and two visits per reference
                // (group and child). The divisor includes a factor of two.
                self.expected =
                    self.expected.min(u128::from(self.visible.refs) * 12 / u128::from(divisor));
            }
            for &node in roots {
                self.schedule(
                    Instance { level: 0, node, linear: Orientation::default(), offset: [0, 0] },
                    None,
                    0,
                )?;
                self.progress.pending -= u128::from(seed(node));
            }
            if self.out.q.precision_px != 64 {
                self.extract_changes()?;
                self.out.preview(BAND_WORK / 10)?;
                *state = Continuation {
                    tasks: self.deferred_small,
                    pens: self.states,
                    frame_work: self.frame_work,
                    remaining: self.remaining,
                    disk_left: self.disk_left,
                    expected: self.expected,
                    progress: self.progress,
                };
                return Ok(());
            }
        }
        if self.deadline.is_none() && self.clock != 0 {
            self.preview()?;
        }
        self.extract_changes()?;
        for part in self.out.parts {
            let payload = part.state.lock().unwrap().finish_progress(self.out.col_tile);
            if let Some(p) = payload {
                part.emit(p);
            }
        }
        {
            let mut sb = self.out.parts[0].state.lock().unwrap();
            for (pen, &key) in self.states.iter().zip(&self.visible.keys) {
                if pen.folded != 0 {
                    *sb.band.folded.entry(key).or_default() += pen.folded;
                }
            }
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<()> {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks % 256 != 0 && self.deadline.is_some() {
            return Ok(());
        }
        self.out.check()?;
        let budget = self.worker.budget;
        if self.ticks % 256 == 0 && budget.managed_bytes() > budget.usage().limit * 2 / 3 {
            self.extract_changes()?;
        }
        if self.deadline.is_none() && self.clock == 0 {
            return Ok(());
        }
        if self.deadline.is_none_or(|d| Instant::now() >= d) {
            self.preview()?;
        }
        Ok(())
    }
    fn preview(&mut self) -> Result<()> {
        self.extract_changes()?;
        let pending = self
            .expected
            .saturating_sub(u128::from(self.progress.done))
            .max(self.progress.pending.min(self.expected / 8));
        let raw = WalkProgress { pending, done: self.progress.done }.fraction();
        let fraction = pass_progress(self.out.q.precision_px, self.detail, raw);
        self.out.preview(fraction)?;
        self.deadline = Some(
            Instant::now()
                + Duration::from_millis(260 + (self.out.rect[1].unsigned_abs() as u64 % 83)),
        );
        Ok(())
    }

    fn projected(&self, b: Bounds) -> Result<Option<Bounds>> {
        if (0..2).any(|i| b.min[i] > self.window.max[i] || b.max[i] < self.window.min[i]) {
            return Ok(None);
        }
        let b = bounds(project(self.view, b.min)?, project(self.view, b.max)?);
        let r = self.out.rect;
        Ok((0..2)
            .all(|i| {
                b.max[i].saturating_add(self.pad) >= i64::from(r[i])
                    && b.min[i].saturating_sub(self.pad) < i64::from(r[i + 2])
            })
            .then_some(b))
    }

    fn projected_span(&self, inst: Instance, extent: Extent) -> Result<Option<u64>> {
        match extent {
            Extent::Empty => Ok(None),
            Extent::Unknown => Ok(Some(u64::MAX)),
            Extent::Known(b) => Ok(self.projected(inst.envelope(b)?)?.map(longest)),
        }
    }

    fn estimate(&self, item: WorkItem) -> u64 {
        let i = item.instance.node as usize;
        let cell = &self.worker.scene.cells[i];
        let visits = self.visible.work[i];
        match item.task {
            Task::Fold(..) | Task::Frame(..) => 1,
            Task::Cell => visits.div_ceil(self.visit_divisor),
            Task::Array(a) | Task::Lattice(a) => visits
                .saturating_mul(u64::from(a.end[0] - a.first[0]) * u64::from(a.end[1] - a.first[1]))
                .div_ceil(self.visit_divisor),
            Task::Page(_)
            | Task::PageDetail(_)
            | Task::VirtualPage(..)
            | Task::VirtualPageDetail(..) => 1,
            // Chunk membership is deferred; use its parent's average cost
            // until the actual clipped list replaces it.
            Task::Children => visits.div_ceil(self.visit_divisor),
            Task::Chunk(j) | Task::ChunkDetail(j) => visits
                .div_ceil(cell.chunks.len() as u64)
                .div_ceil(self.visit_divisor)
                .max(cell.chunks[j].count as u64),
        }
    }

    fn defer(&mut self, item: WorkItem) -> Result<()> {
        // Growth is charged across all strips, not per worker. Never switch
        // to eager painting when a local queue happens to fill.
        if self.deferred_small.len() == self.deferred_small.capacity() {
            self.out.quota.charge(QUEUE_STEP * size_of::<WorkItem>())?;
            self.deferred_small.try_reserve_exact(QUEUE_STEP).map_err(|_| Error::Capacity)?;
        }
        self.progress.pending += u128::from(self.estimate(item));
        self.deferred_small.push(item);
        #[cfg(test)]
        {
            let mut sb = self.out.parts[0].state.lock().unwrap();
            sb.band.peak_queue = sb.band.peak_queue.max(self.deferred_small.len());
        }
        Ok(())
    }
    fn submit(&mut self, item: WorkItem, depth: usize) -> Result<()> {
        self.tick()?;
        if !self.detail
            && self.out.q.precision_px != 64
            && item.span <= u64::from(self.out.q.ks) * 64
        {
            return self.defer(item);
        }
        if depth >= 64 {
            return Err(Error::Reduce);
        }
        self.visit(item, depth + 1)
    }

    fn effective_filter(&self) -> ObjectFilter {
        let mut f =
            self.out.q.object_filter.normalize_for_standalone_gds(self.visible.standalone_gds);
        f.text &= self.out.q.style.draw_text_origins;
        f
    }

    fn element_filter(&self) -> laylark_raster::ElementFilter {
        let f = self.effective_filter();
        laylark_raster::ElementFilter { shapes: f.shapes, text: f.text, pins: f.pins }
    }

    fn is_ext_node(&self, node: u32) -> bool {
        !self.visible.standalone_gds
            && self.worker.scene.graph.node(node).is_some_and(|n| n.external.is_some())
    }

    fn child_mode(&self, node: u32) -> CellDisplay {
        self.effective_filter().child_mode(self.is_ext_node(node))
    }

    fn cell_action(&self, node: u32, level: u32) -> CellAction {
        let mode = if level > 0 { self.child_mode(node) } else { CellDisplay::Full };
        resolve_cell_action(level, self.out.q.max_depth, mode)
    }

    fn schedule(&mut self, inst: Instance, mut array: Option<Array>, depth: usize) -> Result<()> {
        let scene = self.worker.scene;
        let action = self.cell_action(inst.node, inst.level);
        if action == CellAction::Hide {
            self.progress.finish(1);
            return Ok(());
        }
        if action == CellAction::Frame {
            if let Some(a) = array.filter(|a| a.dims != [1, 1]) {
                self.emit_frame_array(inst, a.dims, a.steps, depth)?;
                self.progress.finish(1);
                return Ok(());
            }
            if self.visible.need_frames
                && let Some(info) = scene.graph.node(inst.node)
                && self.visible.hits_frame(info.layer_words)
                && let Extent::Known(local) = info.extent
                && let Some(mut px) = self.projected(inst.envelope(local)?)?
            {
                for i in 0..2 {
                    px.max[i] = px.max[i].max(px.min[i].saturating_add(1));
                }
                let size = longest(px);
                let slot = u8::from(self.is_ext_node(inst.node));
                if !self.detail
                    && self.out.q.precision_px != 64
                    && size <= 64 * u64::from(self.out.q.ks)
                {
                    return self.submit(
                        WorkItem { span: size, instance: inst, task: Task::Frame(px, slot) },
                        depth,
                    );
                }
                self.paint_frame(slot, px)?;
            }
            self.progress.finish(1);
            return Ok(());
        }
        let extent = self.visible.extents.get(inst.node as usize).copied().ok_or(Error::Stale)?;
        if extent == Extent::Empty {
            return Ok(());
        }
        let cell = &scene.cells[inst.node as usize];
        if !self.visible.has_gds_work && !cell.has_children {
            return Ok(());
        }
        let mut span = u64::MAX;
        if let Extent::Known(local) = extent {
            let mut b = inst.envelope(local)?;
            // Keep an entire clipped lattice if every member is detail.
            // Its envelope can span the full viewport.
            if !self.detail
                && array.is_some()
                && self.out.q.precision_px != 64
                && u128::from(longest(b)) * u128::from(self.out.q.dbu_per_px.den)
                    <= 64 * u128::from(self.out.q.ks) * self.out.q.dbu_per_px.num as u128
            {
                if let Some(a) = array.filter(|a| a.dims != [1, 1]) {
                    // Re-enter schedule so a fold spanning the whole array
                    // retains exactly the same bisection as a single walk.
                    return self.defer(WorkItem {
                        instance: inst,
                        span: 0,
                        task: Task::Lattice(a),
                    });
                }
            }
            if let Some(a) = array {
                b = a.envelope(b)?;
            }
            let Some(px) = self.projected(b)? else {
                self.progress.finish(1);
                return Ok(());
            };
            span = longest(px);
            let mode = self.out.q.precision_px;
            let eff = self.effective_filter();
            let allow_fold = self.visible.has_gds_work
                && crate::planner::can_fold_cell(cell, eff, self.out.q.max_depth);
            let precision = if allow_fold {
                u64::from(crate::planner::fold_px(mode, self.out.q.ks))
            } else {
                0
            };
            if mode == 0
                && cell.safe
                && let Some(ref mut block) = array
            {
                let before = block.dims;
                crate::planner::distinct_members(&mut block.dims, block.steps, px.min, px.max);
                for i in 0..2 {
                    if before[i] != block.dims[i] {
                        block.first[i] = 0;
                        block.end[i] = 1;
                    }
                }
            }
            let fold_ext = crate::planner::fold_extent(cell, cell.extent, eff);
            if precision > 0
                && cell.safe
                && let Extent::Known(fold_local) = fold_ext
            {
                let fold_px_opt = if fold_local == local {
                    Some(px)
                } else {
                    let mut fb = inst.envelope(fold_local)?;
                    if let Some(a) = array {
                        fb = a.envelope(fb)?;
                    }
                    self.projected(fb)?
                };
                if let Some(mut fold_box) = fold_px_opt {
                    let size = longest(fold_box);
                    if size <= precision {
                        if crate::planner::hide_block(mode) {
                            self.progress.finish(1);
                            return Ok(());
                        }
                        for i in 0..2 {
                            fold_box.max[i] =
                                fold_box.max[i].max(fold_box.min[i].saturating_add(1));
                        }
                        if !self.detail && mode != 64 && size <= 64 * u64::from(self.out.q.ks) {
                            return self.submit(
                                WorkItem { span: size, instance: inst, task: Task::Fold(fold_box) },
                                depth,
                            );
                        }
                        let fold_words = crate::planner::fold_layer_words(
                            cell,
                            scene.graph.node(inst.node).ok_or(Error::Stale)?.layer_words,
                            eff,
                        );
                        self.paint_block(fold_words, fold_box)?;
                        self.progress.finish(1);
                        return Ok(());
                    }
                }
            }
        }
        let task = array.filter(|a| a.dims != [1, 1]).map_or(Task::Cell, Task::Array);
        self.submit(WorkItem { span, instance: inst, task }, depth)
    }

    fn emit_frame_array(
        &mut self,
        inst: Instance,
        dims: [u16; 2],
        steps: [Point; 2],
        depth: usize,
    ) -> Result<()> {
        if !self.visible.need_frames {
            return Ok(());
        }
        let info = self.worker.scene.graph.node(inst.node).ok_or(Error::Stale)?;
        if !self.visible.hits_frame(info.layer_words) {
            return Ok(());
        }
        let Extent::Known(local) = info.extent else {
            return Ok(());
        };
        let slot = u8::from(self.is_ext_node(inst.node));
        let member_b = inst.envelope(local)?;
        let full_b = Array { dims, steps, first: [0; 2], end: dims }.envelope(member_b)?;
        let member_a = project(self.view, member_b.min)?;
        let member_c = project(self.view, member_b.max)?;
        let member_span = member_a[0].abs_diff(member_c[0]).max(member_a[1].abs_diff(member_c[1]));
        let full_a = project(self.view, full_b.min)?;
        let full_c = project(self.view, full_b.max)?;
        let full_span = full_a[0].abs_diff(full_c[0]).max(full_a[1].abs_diff(full_c[1]));
        let (member_b, dims, steps) = crate::planner::collapse_frame_array(
            member_b,
            dims,
            steps,
            member_span,
            full_span,
            self.out.q.dbu_per_px,
            self.out.q.precision_px,
            self.out.q.ks,
        )?;
        if dims == [1, 1] {
            if let Some(mut px) = self.projected(member_b)? {
                for i in 0..2 {
                    px.max[i] = px.max[i].max(px.min[i].saturating_add(1));
                }
                let size = longest(px);
                if !self.detail
                    && self.out.q.precision_px != 64
                    && size <= 64 * u64::from(self.out.q.ks)
                {
                    return self.submit(
                        WorkItem { span: size, instance: inst, task: Task::Frame(px, slot) },
                        depth,
                    );
                }
                self.paint_frame(slot, px)?;
            }
            return Ok(());
        }
        let mut lo = [0i128; 2];
        let mut hi = [i128::from(dims[0] - 1), i128::from(dims[1] - 1)];
        let den = i128::from(self.out.q.dbu_per_px.den);
        let num = i128::from(self.out.q.dbu_per_px.num);
        let margin = i128::from(self.pad + 1);
        for axis in 0..2 {
            for i in 0..2 {
                let pitch = i128::from(steps[axis][i]);
                let span = i128::from(steps[1 - axis][i]) * i128::from(dims[1 - axis] - 1);
                let center = i128::from(self.out.q.anchor_dbu[i]);
                let mut a = center
                    + ((i128::from(self.out.rect[i]) - margin) * num).div_euclid(den)
                    - i128::from(member_b.max[i])
                    - span.max(0);
                let mut z = center
                    + ((i128::from(self.out.rect[i + 2]) + margin) * num).div_euclid(den)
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
                self.tick()?;
                let dx = steps[0][0] * col as i64 + steps[1][0] * row as i64;
                let dy = steps[0][1] * col as i64 + steps[1][1] * row as i64;
                let mb = Bounds {
                    min: [member_b.min[0] + dx, member_b.min[1] + dy],
                    max: [member_b.max[0] + dx, member_b.max[1] + dy],
                };
                if let Some(mut px) = self.projected(mb)? {
                    for i in 0..2 {
                        px.max[i] = px.max[i].max(px.min[i].saturating_add(1));
                    }
                    self.paint_frame(slot, px)?;
                }
            }
        }
        Ok(())
    }

    fn paint_frame(&mut self, slot: u8, px: Bounds) -> Result<()> {
        let raster = self.frame_raster(slot as usize)?;
        raster.paint(Shape::Rect(px.min, px.max))
    }

    fn paint_block(&mut self, words: &[u64], px: Bounds) -> Result<()> {
        let subpixel_limit = if !self.out.q.exact_strict {
            crate::planner::subpixel_limit_px(self.out.q.precision_px, self.out.q.ks)
        } else {
            0
        };
        let use_micro = subpixel_limit > 0
            && px.min[0].abs_diff(px.max[0]) <= subpixel_limit
            && px.min[1].abs_diff(px.max[1]) <= subpixel_limit;
        for (word, (&a, &b)) in words.iter().zip(&self.visible.visible_layer_words).enumerate() {
            let mut bits = a & b;
            while bits != 0 {
                let index = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                for &id in &self.visible.by_index[index] {
                    if let Some(raster) = self.raster(id)? {
                        if use_micro {
                            raster.paint_micro_cached(px.min, px.max)?;
                        } else {
                            raster.paint(Shape::Rect(px.min, px.max))?;
                        }
                        self.states[id].folded += 1;
                    }
                }
            }
        }
        Ok(())
    }

    fn visit(&mut self, item: WorkItem, depth: usize) -> Result<()> {
        self.tick()?;
        self.remaining = self.remaining.checked_sub(1).ok_or(Error::Reduce)?;
        let scene = self.worker.scene;
        let inst = item.instance;
        let node = inst.node;
        let cell = &scene.cells[node as usize];
        match item.task {
            Task::Fold(px) => {
                let fold_words = crate::planner::fold_layer_words(
                    cell,
                    scene.graph.node(node).ok_or(Error::Stale)?.layer_words,
                    self.effective_filter(),
                );
                self.paint_block(fold_words, px)?;
                self.progress.finish(1);
                Ok(())
            }
            Task::Frame(px, slot) => {
                self.paint_frame(slot, px)?;
                self.progress.finish(1);
                Ok(())
            }
            Task::Lattice(a) => self.schedule(inst, Some(a), depth),
            Task::Array(mut a) => {
                let axis = usize::from(a.dims[1] > a.dims[0]);
                let half = a.dims[axis] / 2;
                let delta = a.steps[axis].map(|v| v * i64::from(half));
                let offset = Orientation::default().apply(inst.offset, delta)?;
                if a.end[axis] > half {
                    let mut high = a;
                    high.dims[axis] -= half;
                    high.end[axis] -= half;
                    high.first[axis] = high.first[axis].saturating_sub(half);
                    self.schedule(Instance { offset, ..inst }, Some(high), depth)?;
                }
                if a.first[axis] >= half {
                    return Ok(());
                }
                a.end[axis] = a.end[axis].min(half);
                a.dims[axis] = half;
                self.schedule(inst, Some(a), depth)
            }
            Task::Children => self.children(inst, depth, Some(true)),
            Task::Chunk(i) | Task::ChunkDetail(i) => {
                let filter = if matches!(item.task, Task::ChunkDetail(_)) {
                    Some(true)
                } else if !self.detail && self.out.q.precision_px != 64 {
                    Some(false)
                } else {
                    None
                };
                let chunk = &cell.chunks[i];
                if filter != Some(true) {
                    self.disk_left =
                        self.disk_left.checked_sub(chunk.count).ok_or(Error::Reduce)?;
                }
                let _lease =
                    self.worker.budget.reserve(Class::Scratch, chunk.count as u64 * 256 + 65536)?;
                if let Some(refs) = self.worker.simple_refs(chunk, inst.linear)? {
                    let mut later = false;
                    for (bounds, entries) in refs.groups() {
                        if self.projected_span(inst, bounds)?.is_none() {
                            continue;
                        }
                        for &(origin, id) in entries {
                            self.tick()?;
                            let crate::planner::Template { node, linear, dims, steps } =
                                refs.templates[id as usize];
                            if let Some(detail) = filter
                                && self.visible.small[node as usize] != detail
                            {
                                later = true;
                                continue;
                            }
                            let offset = inst.linear.apply(inst.offset, origin.map(i64::from))?;
                            let child_level = inst.level + 1;
                            let action = self.cell_action(node, child_level);
                            if action == CellAction::Hide {
                                continue;
                            }
                            let mut child = Instance { level: child_level, node, linear, offset };
                            if action == CellAction::Frame {
                                if dims != [1, 1] {
                                    self.emit_frame_array(child, dims, steps, depth)?;
                                } else {
                                    self.schedule(child, None, depth)?;
                                }
                                continue;
                            }
                            let mut array = None;
                            if dims != [1, 1] {
                                let mut block = Array { dims, steps, first: [0; 2], end: dims };
                                if let Extent::Known(b) = self
                                    .visible
                                    .extents
                                    .get(node as usize)
                                    .copied()
                                    .unwrap_or(Extent::Empty)
                                {
                                    let bounds = child.envelope(b)?;
                                    if !block.clip(
                                        &mut child,
                                        bounds,
                                        self.out.rect,
                                        self.pad,
                                        self.out.q,
                                    )? {
                                        continue;
                                    }
                                }
                                array = Some(block);
                            }
                            self.schedule(child, array, depth)?;
                        }
                    }
                    if filter == Some(false) && later {
                        self.defer(WorkItem {
                            instance: inst,
                            task: Task::ChunkDetail(i),
                            span: 0,
                        })?;
                    }
                    self.progress.finish(chunk.count as u64);
                    return Ok(());
                }
                let edges = self.worker.read_edges(chunk)?;
                self.edges(inst, &edges, depth, None)?;
                self.progress.finish(chunk.count as u64);
                Ok(())
            }
            Task::Page(i) | Task::PageDetail(i) => {
                let mut filter = SizeFilter::new(self.out.q.skip());
                if self.out.q.precision_px != 64
                    && (!self.detail || matches!(item.task, Task::PageDetail(_)))
                {
                    filter.split = Some((64 * self.out.q.ks, self.detail));
                }
                let segment = scene.graph.node(node).and_then(|n| n.segment).ok_or(Error::Stale)?;
                self.page_for_segment(inst, segment, i, &mut filter)?;
                if filter.deferred {
                    self.defer(WorkItem { instance: inst, span: 0, task: Task::PageDetail(i) })?;
                }
                self.progress.finish(1);
                Ok(())
            }
            Task::VirtualPage(segment, i) | Task::VirtualPageDetail(segment, i) => {
                let mut filter = SizeFilter::new(self.out.q.skip());
                if self.out.q.precision_px != 64
                    && (!self.detail || matches!(item.task, Task::VirtualPageDetail(..)))
                {
                    filter.split = Some((64 * self.out.q.ks, self.detail));
                }
                self.page_for_segment(inst, segment, i, &mut filter)?;
                if filter.deferred {
                    self.defer(WorkItem {
                        instance: inst,
                        span: 0,
                        task: Task::VirtualPageDetail(segment, i),
                    })?;
                }
                self.progress.finish(1);
                Ok(())
            }
            Task::Cell => {
                if self.stamps.enabled()
                    && !self.detail
                    && self.out.q.precision_px != 64
                    && self.visible.stamp_eligible.get(node as usize).copied().unwrap_or(false)
                {
                    return self.defer(item);
                }
                if self.stamps.enabled()
                    && (self.detail || self.out.q.precision_px == 64)
                    && self.visible.stamp_eligible.get(node as usize).copied().unwrap_or(false)
                    && self.try_paint_cell_stamp(inst)?
                {
                    return Ok(());
                }
                if self.visible.has_own_gds(cell) {
                    let hash =
                        scene.graph.node(node).and_then(|n| n.segment).ok_or(Error::Stale)?;
                    let seg = scene.segments.get(&hash).ok_or(Error::Stale)?;
                    for (i, p) in seg.directory().iter().enumerate() {
                        self.tick()?;
                        if cell.skip_page(i, self.view, self.out.q.precision_px) {
                            continue;
                        }
                        let mut span = p.uncullable.then_some(u64::MAX);
                        for row in &p.layer_bounds {
                            if self.visible.layers.contains_key(&row.layer) {
                                let Some(px) = self.projected(inst.envelope(row.bounds)?)? else {
                                    continue;
                                };
                                if self.out.q.skip() > 0
                                    && !row.has_absolute_width
                                    && (0..2).all(|j| {
                                        px.min[j].abs_diff(px.max[j])
                                            <= u64::from(self.out.q.skip())
                                    })
                                {
                                    continue;
                                }
                                span = span.max(Some(longest(px)));
                            }
                        }
                        if let Some(area) = span {
                            self.submit(
                                WorkItem {
                                    span: if !self.detail && cell.skip_page(i, self.view, 64) {
                                        0
                                    } else {
                                        area
                                    },
                                    instance: inst,
                                    task: Task::Page(i),
                                },
                                depth,
                            )?;
                        }
                    }
                }
                if self.visible.has_gds_work
                    && !scene.graph.virtual_flattens(node).is_empty()
                    && ((self.visible.allow_shapes && cell.has_subtree_shapes)
                        || (self.visible.allow_text && cell.has_subtree_text))
                {
                    self.virtual_spans(inst, depth)?;
                }
                if !cell.has_children {
                    return Ok(());
                }
                for (i, chunk) in cell.chunks.iter().enumerate() {
                    if self.out.q.max_depth.is_none()
                        && !self.visible.need_frames
                        && cell.safe
                        && chunk.invisible_at(self.view, self.out.q.precision_px)
                    {
                        continue;
                    }
                    self.out.check()?;
                    if self.visible.chunks[&node][i].0
                        && let Some(area) = self.projected_span(inst, chunk.extent)?
                    {
                        self.submit(
                            WorkItem {
                                span: if !self.detail
                                    && (self.visible.chunks[&node][i].1
                                        || cell.safe && chunk.invisible_at(self.view, 64))
                                {
                                    0
                                } else {
                                    area
                                },
                                instance: inst,
                                task: Task::Chunk(i),
                            },
                            depth,
                        )?;
                    }
                }
                let filter = (!self.detail && self.out.q.precision_px != 64).then_some(false);
                self.children(inst, depth, filter)
            }
        }
    }

    // Save a single parent cursor, not an instance per small placement.
    // The two scans of a mixed reference list select disjoint child sets.
    fn children(&mut self, inst: Instance, depth: usize, filter: Option<bool>) -> Result<()> {
        let scene = self.worker.scene;
        let node = inst.node;
        let mut later = false;
        if let Source::File(_, payloads, ..) = scene.source {
            for page in scene.graph.reference_pages(node).ok_or(Error::Stale)? {
                let edges = payloads.placements.get(&(node, page.page)).ok_or(Error::Stale)?;
                later |= self.edges(inst, edges, depth, filter)?;
            }
        }
        later |=
            self.edges(inst, scene.graph.placements(node).ok_or(Error::Stale)?, depth, filter)?;
        if later && filter == Some(false) {
            self.defer(WorkItem { instance: inst, task: Task::Children, span: 0 })?;
        }
        Ok(())
    }
    fn edges(
        &mut self,
        parent: Instance,
        edges: &[Placement],
        depth: usize,
        filter: Option<bool>,
    ) -> Result<bool> {
        let mut later = false;
        for edge in edges {
            self.tick()?;
            if !matches!(edge.elements, PlacementElements::Reference { .. }) {
                continue;
            }
            if let Some(detail) = filter
                && self.visible.small[edge.child as usize] != detail
            {
                later = true;
                continue;
            }
            let child_level = parent.level + 1;
            let action = self.cell_action(edge.child, child_level);
            if action == CellAction::Hide {
                continue;
            }
            let child = self.worker.scene.graph.node(edge.child).ok_or(Error::Stale)?;
            let active = if action == CellAction::Frame {
                self.visible.hits_frame(child.layer_words)
            } else {
                self.visible.extents.get(edge.child as usize).copied().unwrap_or(Extent::Empty)
                    != Extent::Empty
            };
            if !active || self.projected_span(parent, edge.extent)?.is_none() {
                continue;
            }
            let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                return Err(Error::Reduce);
            };
            let mut inst = Instance {
                level: child_level,
                node: edge.child,
                linear: parent.linear.child(transform)?,
                offset: parent.linear.apply(parent.offset, origin.map(i64::from))?,
            };
            let Some(raw) = array else {
                self.schedule(inst, None, depth)?;
                continue;
            };
            let dims = [raw.columns, raw.rows];
            let mut a = Array { dims, steps: [[0; 2]; 2], first: [0; 2], end: dims };
            for (i, step) in a.steps.iter_mut().enumerate() {
                let n = i64::from(a.dims[i]);
                for (j, v) in step.iter_mut().enumerate() {
                    let span = i64::from(raw.points[i + 1][j]) - i64::from(origin[j]);
                    if n == 0 || span % n != 0 {
                        return Err(Error::Reduce);
                    }
                    *v = span / n;
                }
                *step = parent.linear.apply([0; 2], *step)?;
            }
            if action == CellAction::Frame {
                if dims != [1, 1] {
                    self.emit_frame_array(inst, dims, a.steps, depth)?;
                } else {
                    self.schedule(inst, None, depth)?;
                }
                continue;
            }
            if let Extent::Known(local) =
                self.visible.extents.get(edge.child as usize).copied().unwrap_or(Extent::Empty)
            {
                let b = inst.envelope(local)?;
                if !a.clip(&mut inst, b, self.out.rect, self.pad, self.out.q)? {
                    continue;
                }
            }
            self.schedule(inst, Some(a), depth)?;
        }
        Ok(later)
    }

    fn extract(&mut self, id: StrokeId) -> Result<()> {
        let Some(raster) = self.rasters[id].as_mut() else { return Ok(()) };
        self.out.check()?;
        let key = self.visible.keys[id];
        let parts = self.out.parts;
        let mask_x0 = self.out.mask_x0;
        let col_start = self.out.col_start;
        let local_cols = self.out.local_cols;
        let work = raster.extract(|tile, changes| {
            for part in parts {
                let mut sb = part.state.lock().unwrap();
                let SharedBand { ref mut band, rect, ref mut dirty, quota, .. } = *sb;
                band.masks.entry(key).or_default().ingest_cols(
                    tile, changes, rect, mask_x0, col_start, local_cols, dirty, quota,
                )?;
            }
            Ok(())
        })?;
        self.states[id].work = Some(work);
        Ok(())
    }

    fn extract_frame(&mut self, slot: usize) -> Result<()> {
        let Some(raster) = self.frame_rasters[slot].as_mut() else { return Ok(()) };
        self.out.check()?;
        let parts = self.out.parts;
        let mask_x0 = self.out.mask_x0;
        let col_start = self.out.col_start;
        let local_cols = self.out.local_cols;
        let work = raster.extract(|tile, changes| {
            for part in parts {
                let mut sb = part.state.lock().unwrap();
                let SharedBand { ref mut band, rect, ref mut dirty, quota, .. } = *sb;
                band.frame_masks[slot].get_or_insert_with(Mask::default).ingest_cols(
                    tile, changes, rect, mask_x0, col_start, local_cols, dirty, quota,
                )?;
            }
            Ok(())
        })?;
        self.frame_work[slot] = Some(work);
        Ok(())
    }

    fn extract_changes(&mut self) -> Result<()> {
        for id in 0..self.rasters.len() {
            self.extract(id)?;
        }
        for slot in 0..2 {
            self.extract_frame(slot)?;
        }
        Ok(())
    }

    fn evict_cold_pens(&mut self, bytes: u64, target: u64) -> Result<()> {
        let budget = self.worker.budget;
        while budget.managed_bytes() + bytes > target {
            let cold_gds = self
                .rasters
                .iter()
                .enumerate()
                .filter(|(_, r)| r.is_some())
                .min_by_key(|(i, _)| self.states[*i].last)
                .map(|(i, _)| (self.states[i].last, false, i));
            let cold_frame = self
                .frame_rasters
                .iter()
                .enumerate()
                .filter(|(_, r)| r.is_some())
                .min_by_key(|(s, _)| self.frame_last[*s])
                .map(|(s, _)| (self.frame_last[s], true, s));
            let Some((_, is_frame, idx)) = [cold_gds, cold_frame].into_iter().flatten().min()
            else {
                break;
            };
            if is_frame {
                self.extract_frame(idx)?;
                self.frame_rasters[idx] = None;
            } else {
                self.extract(idx)?;
                self.rasters[idx] = None;
            }
        }
        Ok(())
    }

    #[inline]
    fn frame_raster(&mut self, slot: usize) -> Result<&mut Raster<'b>> {
        if self.frame_rasters[slot].is_none() {
            self.open_frame_pen(slot)?;
        }
        self.clock += 1;
        self.frame_last[slot] = self.clock;
        Ok(self.frame_rasters[slot].as_mut().unwrap())
    }

    #[inline(never)]
    fn open_frame_pen(&mut self, slot: usize) -> Result<()> {
        let [x, y, r, t] = self.out.rect;
        let k = self.out.q.ks;
        let halo = k.max(3) as u16;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(0, 0),
            group: 0,
            origin: [x - i32::from(halo), y - i32::from(halo)],
            width: padded_width((r - x) as u16, halo)?,
            height: (t - y) as u16 + 2 * halo,
            step: 1,
            planes: ALL_PLANES,
            k,
            cross_width: k,
        };
        let budget = self.worker.budget;
        let bytes = u64::from(spec.width) * u64::from(spec.height) * 10 / 8;
        let limit = budget.usage().limit;
        let target = limit - (limit / 3).min(12 << 20);
        let sparse = r - x >= 1024;
        if !sparse {
            self.evict_cold_pens(bytes, target)?;
        }
        let prior = self.frame_work[slot];
        let create = if sparse { Raster::sparse } else { Raster::tracked };
        let raster = create(
            budget,
            spec,
            prior.unwrap_or(WORK * self.out.parts.len() as u64),
            prior.is_some(),
        )?;
        self.frame_rasters[slot] = Some(raster);
        Ok(())
    }

    #[inline]
    fn raster(&mut self, id: StrokeId) -> Result<Option<&mut Raster<'b>>> {
        if self.states[id].degraded {
            return Ok(None);
        }
        if self.rasters[id].is_none() {
            self.open_pen(id)?;
        }
        self.clock += 1;
        self.states[id].last = self.clock;
        Ok(self.rasters[id].as_mut())
    }

    #[inline(never)]
    fn open_pen(&mut self, id: StrokeId) -> Result<()> {
        let key = self.visible.keys[id];
        let [x, y, r, t] = self.out.rect;
        let halo = key.1.max(3) as u16;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: key.0,
            group: 0,
            origin: [x - i32::from(halo), y - i32::from(halo)],
            width: padded_width((r - x) as u16, halo)?,
            height: (t - y) as u16 + 2 * halo,
            step: 1,
            planes: ALL_PLANES,
            k: key.1,
            cross_width: key.1,
        };
        let budget = self.worker.budget;
        let bytes = u64::from(spec.width) * u64::from(spec.height) * 10 / 8;
        let limit = budget.usage().limit;
        // Leave headroom for page pins, the traversal stack and vector decode.
        let target = limit - (limit / 3).min(12 << 20);
        let sparse = r - x >= 1024 || self.visible.keys.len() > 16;
        if !sparse {
            self.evict_cold_pens(bytes, target)?;
        }
        let prior = self.states[id].work;
        let create = if sparse { Raster::sparse } else { Raster::tracked };
        let mut raster = create(
            budget,
            spec,
            prior.unwrap_or(WORK * self.out.parts.len() as u64),
            prior.is_some(),
        )?;
        if !self.out.q.exact_strict {
            raster.set_subpixel_limit(crate::planner::subpixel_limit_px(
                self.out.q.precision_px,
                self.out.q.ks,
            ));
        }
        raster.set_element_filter(self.element_filter());
        self.rasters[id] = Some(raster);
        Ok(())
    }

    fn virtual_spans(&mut self, root_inst: Instance, depth: usize) -> Result<()> {
        let scene = self.worker.scene;
        let mut stack = vec![(root_inst.node, root_inst.linear, root_inst.offset)];
        while let Some((owner, linear, offset)) = stack.pop() {
            let vspans = scene.graph.virtual_flattens(owner);
            let mut next = Vec::new();
            for span in vspans {
                self.tick()?;
                let cur_inst = Instance { level: root_inst.level, node: owner, linear, offset };
                if self.projected_span(cur_inst, span.extent)?.is_none() {
                    continue;
                }
                let [a, b, c, d] = linear.matrix();
                let [e, f, g, h] = laylark_record::graph::d4_matrix(span.orient);
                let child_linear =
                    Orientation::new([a * e + b * g, a * f + b * h, c * e + d * g, c * f + d * h])?;
                let child_offset = linear.apply(offset, span.offset_dbu)?;
                let donor_inst = Instance {
                    level: root_inst.level,
                    node: span.donor,
                    linear: child_linear,
                    offset: child_offset,
                };
                let donor_cell = &scene.cells[span.donor as usize];
                if self.visible.has_own_gds(donor_cell) {
                    let seg_hash = span
                        .flat_segment
                        .or_else(|| scene.graph.node(span.donor).and_then(|n| n.segment))
                        .ok_or(Error::Stale)?;
                    let seg = scene.segments.get(&seg_hash).ok_or(Error::Stale)?;
                    for (i, p) in seg.directory().iter().enumerate() {
                        self.tick()?;
                        if span.flat_segment.is_none()
                            && donor_cell.skip_page(i, self.view, self.out.q.precision_px)
                        {
                            continue;
                        }
                        let mut span_px = p.uncullable.then_some(u64::MAX);
                        for row in &p.layer_bounds {
                            if self.visible.layers.contains_key(&row.layer) {
                                let Some(px) = self.projected(donor_inst.envelope(row.bounds)?)?
                                else {
                                    continue;
                                };
                                if self.out.q.skip() > 0
                                    && !row.has_absolute_width
                                    && (0..2).all(|j| {
                                        px.min[j].abs_diff(px.max[j])
                                            <= u64::from(self.out.q.skip())
                                    })
                                {
                                    continue;
                                }
                                span_px = span_px.max(Some(longest(px)));
                            }
                        }
                        if let Some(area) = span_px {
                            self.submit(
                                WorkItem {
                                    span: if !self.detail
                                        && span.flat_segment.is_none()
                                        && donor_cell.skip_page(i, self.view, 64)
                                    {
                                        0
                                    } else {
                                        area
                                    },
                                    instance: donor_inst,
                                    task: Task::VirtualPage(seg_hash, i),
                                },
                                depth,
                            )?;
                        }
                    }
                }
                if !scene.graph.virtual_flattens(span.donor).is_empty() {
                    next.push((span.donor, child_linear, child_offset));
                }
            }
            for item in next.into_iter().rev() {
                stack.push(item);
            }
        }
        Ok(())
    }

    fn try_paint_cell_stamp(&mut self, inst: Instance) -> Result<bool> {
        let cell = &self.worker.scene.cells[inst.node as usize];
        let Extent::Known(local) =
            crate::planner::fold_extent(cell, cell.extent, self.effective_filter())
        else {
            return Ok(false);
        };
        let Some((base_px, [qx, qy], canon_rem)) = quantize_phase(
            inst.offset,
            self.out.q.anchor_dbu,
            self.out.q.dbu_per_px,
            self.out.q.precision_px,
        ) else {
            return Ok(false);
        };
        let key = StampKey {
            cell_id: inst.node,
            layer_key: 0,
            orient: d4_index(inst.linear),
            phase_x_q4: qx,
            phase_y_q4: qy,
            filter_sig: self.visible.stamp_filter_sig,
            precision_px: self.out.q.precision_px,
            ks: self.out.q.ks as u8,
        };
        let stamp = match self.stamps.acquire(key, self.out.cancel)? {
            StampAcquire::Hit(s) => s,
            StampAcquire::Fallback => return Ok(false),
            StampAcquire::Build(guard) => {
                let Some(stamp_view) = stamp_viewport(self.view, canon_rem) else {
                    return Ok(false);
                };
                let Some((origin, width, height)) = stamp_bounds_px(
                    stamp_view,
                    inst.linear,
                    local,
                    self.visible.max_stroke.max(3),
                )?
                else {
                    return Ok(false);
                };
                let Some(built) = self.build_cell_stamp(
                    inst.node,
                    inst.linear,
                    stamp_view,
                    origin,
                    width,
                    height,
                )?
                else {
                    return Ok(false);
                };
                let arc = Arc::new(built);
                guard.finish(Arc::clone(&arc));
                arc
            }
        };
        let [rx, ry, rr, rt] = self.out.rect.map(i64::from);
        let dst_origin =
            [base_px[0] + i64::from(stamp.origin[0]), base_px[1] + i64::from(stamp.origin[1])];
        for sl in &stamp.layers {
            let Some(widths) = self.visible.layers.get(&sl.layer) else { continue };
            for &id in widths {
                if self.visible.keys[id].1 != sl.stroke {
                    continue;
                }
                let h = i64::from(sl.stroke.max(3));
                if dst_origin[0] + i64::from(stamp.width) <= rx - h
                    || dst_origin[0] >= rr + h
                    || dst_origin[1] + i64::from(sl.y_hi) <= ry - h
                    || dst_origin[1] + i64::from(sl.y_lo) >= rt + h
                {
                    continue;
                }
                if let Some(raster) = self.raster(id)? {
                    raster.blit_stamp_layer(dst_origin, stamp.width, stamp.row_words, sl)?;
                }
            }
        }
        self.progress.finish(1);
        Ok(true)
    }

    #[expect(clippy::too_many_arguments, reason = "internal stamp subtree expander")]
    fn expand_stamp_edges(
        &mut self,
        edges: &[Placement],
        linear: Orientation,
        offset: Point,
        stamp_view: Viewport,
        fold: u64,
        hide_blocks: bool,
        eff_filter: ObjectFilter,
        stack: &mut Vec<(u32, Orientation, Point)>,
        array_stack: &mut Vec<(Point, [u16; 2])>,
        builder: &mut StampRasterBuilder<'_, 'b>,
        raster_pool: &mut Vec<Raster<'b>>,
        expanded_nodes: &mut u64,
    ) -> Result<bool> {
        let scene = self.worker.scene;
        for edge in edges {
            self.tick()?;
            if !matches!(edge.elements, PlacementElements::Reference { .. }) {
                continue;
            }
            if self.visible.extents.get(edge.child as usize).copied().unwrap_or(Extent::Empty)
                == Extent::Empty
            {
                continue;
            }
            let PlacementTransform::Gds { origin: eo, transform, array } = edge.transform else {
                return Err(Error::Reduce);
            };
            let clin = linear.child(transform)?;
            let base_off = linear.apply(offset, eo.map(i64::from))?;
            if let Some(raw) = array {
                let dims = [raw.columns, raw.rows];
                let mut steps = [[0i64; 2]; 2];
                for (ax, step) in steps.iter_mut().enumerate() {
                    let n = i64::from(dims[ax]);
                    for (j, v) in step.iter_mut().enumerate() {
                        let sp = i64::from(raw.points[ax + 1][j]) - i64::from(eo[j]);
                        if n == 0 || sp % n != 0 {
                            return Err(Error::Reduce);
                        }
                        *v = sp / n;
                    }
                    *step = linear.apply([0; 2], *step)?;
                }
                let child_cell = &scene.cells[edge.child as usize];
                let child_info = scene.graph.node(edge.child).ok_or(Error::Stale)?;
                let child_extent =
                    crate::planner::fold_extent(child_cell, child_info.extent, eff_filter);
                let child_can_fold = fold > 0
                    && child_cell.safe
                    && matches!(child_extent, Extent::Known(_))
                    && crate::planner::can_fold_cell(child_cell, eff_filter, None);
                // Match Mode A (`planner::Walk::array`) bisection and whole-subarray folding
                // bit-for-bit so `Mode A == Mode B` holds under `fold_px` inside composite stamps.
                array_stack.clear();
                array_stack.push((base_off, dims));
                while let Some((off, d)) = array_stack.pop() {
                    self.tick()?;
                    if child_can_fold && let Extent::Known(b) = child_extent {
                        let block_bounds = (|| -> Option<Bounds> {
                            let a0 = clin.apply(off, b.min).ok()?;
                            let b0 = clin.apply(off, b.max).ok()?;
                            let mut bounds = Bounds { min: a0, max: b0 };
                            for i in 0..2 {
                                bounds.min[i] = a0[i].min(b0[i]);
                                bounds.max[i] = a0[i].max(b0[i]);
                                for j in 0..2 {
                                    let delta = steps[j][i].checked_mul(i64::from(d[j] - 1))?;
                                    bounds.min[i] = bounds.min[i].checked_add(delta.min(0))?;
                                    bounds.max[i] = bounds.max[i].checked_add(delta.max(0))?;
                                }
                            }
                            Some(bounds)
                        })();
                        if let Some(bounds) = block_bounds {
                            let pa = project(stamp_view, bounds.min)?;
                            let pb = project(stamp_view, bounds.max)?;
                            let size = pa[0].abs_diff(pb[0]).max(pa[1].abs_diff(pb[1]));
                            if size <= fold {
                                if !hide_blocks {
                                    let min = [pa[0].min(pb[0]), pa[1].min(pb[1])];
                                    let max = std::array::from_fn(|i| {
                                        pa[i].max(pb[i]).max(min[i].saturating_add(1))
                                    });
                                    let fold_words = crate::planner::fold_layer_words(
                                        child_cell,
                                        child_info.layer_words,
                                        eff_filter,
                                    );
                                    builder.paint_folded(
                                        self.visible,
                                        raster_pool,
                                        fold_words,
                                        min,
                                        max,
                                    )?;
                                }
                                continue;
                            }
                        }
                    }
                    if d == [1, 1] {
                        if *expanded_nodes >= STAMP_BUILD_WORK_CAP
                            || stack.len() as u64 >= STAMP_BUILD_WORK_CAP
                        {
                            return Ok(false);
                        }
                        *expanded_nodes += 1;
                        stack.push((edge.child, clin, off));
                        continue;
                    }
                    let axis = usize::from(d[1] > d[0]);
                    let half = d[axis] / 2;
                    let delta = steps[axis].map(|x| x * i64::from(half));
                    let next = Orientation::default().apply(off, delta)?;
                    let mut hi_d = d;
                    hi_d[axis] -= half;
                    let mut lo_d = d;
                    lo_d[axis] = half;
                    array_stack.push((next, hi_d));
                    array_stack.push((off, lo_d));
                }
            } else {
                if *expanded_nodes >= STAMP_BUILD_WORK_CAP
                    || stack.len() as u64 >= STAMP_BUILD_WORK_CAP
                {
                    return Ok(false);
                }
                *expanded_nodes += 1;
                stack.push((edge.child, clin, base_off));
            }
        }
        Ok(true)
    }

    fn build_cell_stamp(
        &mut self,
        root_node: u32,
        root_linear: Orientation,
        stamp_view: Viewport,
        origin: [i32; 2],
        width: u16,
        height: u16,
    ) -> Result<Option<CellStamp>> {
        let mut scratch = std::mem::take(self.stamp_scratch);
        let result = self.build_cell_stamp_with_scratch(
            &mut scratch,
            root_node,
            root_linear,
            stamp_view,
            origin,
            width,
            height,
        );
        // Trim any temporary spike capacity before returning buffers to the worker-level pool.
        if scratch.pages.capacity() > 4096 {
            scratch.pages = Vec::new();
        }
        if scratch.stack.capacity() > 4096 {
            scratch.stack = Vec::new();
        }
        if scratch.array_stack.capacity() > 256 {
            scratch.array_stack = Vec::new();
        }
        *self.stamp_scratch = scratch;
        result
    }

    #[expect(clippy::too_many_arguments, reason = "internal pooled stamp rasterizer")]
    fn build_cell_stamp_with_scratch(
        &mut self,
        scratch: &mut StampScratch<'b>,
        root_node: u32,
        root_linear: Orientation,
        stamp_view: Viewport,
        origin: [i32; 2],
        width: u16,
        height: u16,
    ) -> Result<Option<CellStamp>> {
        let scene = self.worker.scene;
        let budget = self.worker.budget;
        let pool_cap = if budget.usage().limit >= 32 << 20 { 32usize } else { 0usize };
        let ef = self.element_filter();
        let eff_filter = self.effective_filter();
        let mode = self.out.q.precision_px;
        let fold = u64::from(crate::planner::fold_px(mode, self.out.q.ks));
        let hide_blocks = crate::planner::hide_block(mode);
        let subpixel_limit = if !self.out.q.exact_strict {
            crate::planner::subpixel_limit_px(mode, self.out.q.ks)
        } else {
            0
        };
        let skip = self.out.q.skip();
        let stamp_area = Bounds {
            min: origin.map(i64::from),
            max: [
                i64::from(origin[0]) + i64::from(width),
                i64::from(origin[1]) + i64::from(height),
            ],
        };
        let mut builder = StampRasterBuilder::new(
            budget,
            &mut scratch.stroke_to_slot,
            self.visible.keys.len(),
            origin,
            width,
            height,
            subpixel_limit,
            ef,
        );

        // Collect visible pages and stream-paint folded `<= fold_px` descendant blocks.
        scratch.pages.clear();
        scratch.stack.clear();
        scratch.array_stack.clear();
        scratch.stack.push((root_node, root_linear, [0, 0]));
        let mut expanded_nodes: u64 = 1;
        let mut is_root = true;
        while let Some((node, linear, offset)) = scratch.stack.pop() {
            self.tick()?;
            let cur_is_root = is_root;
            is_root = false;
            let cell = &scene.cells[node as usize];
            if !cur_is_root
                && fold > 0
                && cell.safe
                && crate::planner::can_fold_cell(cell, eff_filter, None)
                && let Some(info) = scene.graph.node(node)
                && let Extent::Known(bounds) =
                    crate::planner::fold_extent(cell, info.extent, eff_filter)
            {
                let pa = project(stamp_view, linear.apply(offset, bounds.min)?)?;
                let pb = project(stamp_view, linear.apply(offset, bounds.max)?)?;
                let size = pa[0].abs_diff(pb[0]).max(pa[1].abs_diff(pb[1]));
                if size <= fold {
                    if !hide_blocks {
                        let min = [pa[0].min(pb[0]), pa[1].min(pb[1])];
                        let max =
                            std::array::from_fn(|i| pa[i].max(pb[i]).max(min[i].saturating_add(1)));
                        let fold_words =
                            crate::planner::fold_layer_words(cell, info.layer_words, eff_filter);
                        builder.paint_folded(
                            self.visible,
                            &mut scratch.raster_pool,
                            fold_words,
                            min,
                            max,
                        )?;
                    }
                    continue;
                }
            }
            if self.visible.has_own_gds(cell)
                && let Some(seg_hash) = scene.graph.node(node).and_then(|n| n.segment)
                && let Some(seg) = scene.segments.get(&seg_hash)
            {
                for (i, entry) in seg.directory().iter().enumerate() {
                    self.tick()?;
                    if !(entry.uncullable
                        || entry
                            .layer_bounds
                            .iter()
                            .any(|r| self.visible.layers.contains_key(&r.layer)))
                    {
                        continue;
                    }
                    if !cell.skip_page(i, stamp_view, mode) {
                        if scratch.pages.len() as u64 >= STAMP_BUILD_WORK_CAP {
                            return Ok(None);
                        }
                        scratch.pages.push((node, seg_hash, i, linear, offset));
                    }
                }
            }
            if !scene.graph.virtual_flattens(node).is_empty() {
                let mut vstack = vec![(node, linear, offset)];
                while let Some((owner, vlin, voff)) = vstack.pop() {
                    self.tick()?;
                    for span in scene.graph.virtual_flattens(owner) {
                        self.tick()?;
                        let [a, b, c, d] = vlin.matrix();
                        let [e, f, g, h] = laylark_record::graph::d4_matrix(span.orient);
                        let clin = Orientation::new([
                            a * e + b * g,
                            a * f + b * h,
                            c * e + d * g,
                            c * f + d * h,
                        ])?;
                        let coff = vlin.apply(voff, span.offset_dbu)?;
                        let donor_cell = &scene.cells[span.donor as usize];
                        if self.visible.has_own_gds(donor_cell) {
                            let seg_hash = span
                                .flat_segment
                                .or_else(|| scene.graph.node(span.donor).and_then(|n| n.segment))
                                .ok_or(Error::Stale)?;
                            let seg = scene.segments.get(&seg_hash).ok_or(Error::Stale)?;
                            for (i, entry) in seg.directory().iter().enumerate() {
                                self.tick()?;
                                if !(entry.uncullable
                                    || entry
                                        .layer_bounds
                                        .iter()
                                        .any(|r| self.visible.layers.contains_key(&r.layer)))
                                {
                                    continue;
                                }
                                if span.flat_segment.is_some()
                                    || !donor_cell.skip_page(i, stamp_view, mode)
                                {
                                    if scratch.pages.len() as u64 >= STAMP_BUILD_WORK_CAP {
                                        return Ok(None);
                                    }
                                    scratch.pages.push((span.donor, seg_hash, i, clin, coff));
                                }
                            }
                        }
                        if !scene.graph.virtual_flattens(span.donor).is_empty() {
                            if expanded_nodes >= STAMP_BUILD_WORK_CAP
                                || vstack.len() as u64 >= STAMP_BUILD_WORK_CAP
                            {
                                return Ok(None);
                            }
                            expanded_nodes += 1;
                            vstack.push((span.donor, clin, coff));
                        }
                    }
                }
            }
            if !cell.has_children {
                continue;
            }
            if let Source::File(_, payloads, ..) = scene.source {
                for rp in scene.graph.reference_pages(node).ok_or(Error::Stale)? {
                    if let Some(edges) = payloads.placements.get(&(node, rp.page))
                        && !self.expand_stamp_edges(
                            edges,
                            linear,
                            offset,
                            stamp_view,
                            fold,
                            hide_blocks,
                            eff_filter,
                            &mut scratch.stack,
                            &mut scratch.array_stack,
                            &mut builder,
                            &mut scratch.raster_pool,
                            &mut expanded_nodes,
                        )?
                    {
                        return Ok(None);
                    }
                }
            }
            if let Some(edges) = scene.graph.placements(node)
                && !self.expand_stamp_edges(
                    edges,
                    linear,
                    offset,
                    stamp_view,
                    fold,
                    hide_blocks,
                    eff_filter,
                    &mut scratch.stack,
                    &mut scratch.array_stack,
                    &mut builder,
                    &mut scratch.raster_pool,
                    &mut expanded_nodes,
                )?
            {
                return Ok(None);
            }
        }

        let mut filter = SizeFilter::new(skip);
        for &(node, segment, i, linear, offset) in &scratch.pages {
            self.tick()?;
            let seg = scene.segments[&segment];
            let entry = &seg.directory()[i];
            let p = Page {
                node,
                segment,
                page: i as u32,
                page_hash: entry.hash,
                transform: linear,
                offset,
            };
            if let LeafLookup::Hit(local) = self.leaves.get(p) {
                for layer in local.layers() {
                    if let Some(widths) = self.visible.layers.get(&layer) {
                        let mut view = stamp_view;
                        for &id in widths {
                            let key = self.visible.keys[id];
                            view.grid.cross_width = key.1;
                            let r = builder.ensure(&mut scratch.raster_pool, id, key)?;
                            local.paint_filtered(r, view, p, layer, &mut filter)?;
                        }
                    }
                }
                continue;
            }
            let len = u64::from(entry.byte_length);
            self.worker.active_pages.clear();
            self.worker.active_blobs.clear();
            self.worker.active_pages.insert((entry.hash, segment));
            if !self.worker.loaded.contains_key(&(entry.hash, segment)) {
                let reserve = if self.worker.budget.usage().limit < 48 << 20 {
                    self.worker.soft_cap().saturating_sub(2 << 20)
                } else {
                    0
                };
                self.worker.evict_unprotected(len + reserve, &BTreeSet::new());
                self.worker.load(entry.hash, len, Some((node, segment, p.page)))?;
            }
            let spatial =
                self.worker.spatial_for_loaded(p)?.filter(|sp| sp.matches(seg.hash(), entry.hash));
            if spatial.is_none() {
                let hit_or_built = match self.leaves.get(p) {
                    LeafLookup::Hit(local) => Some(local),
                    LeafLookup::Miss => {
                        if len <= u64::from(self.leaves.max_bytes())
                            && entry.element_count <= self.leaves.max_elements()
                        {
                            let built = laylark_raster::engine::LocalPage::mixed(
                                self.worker.budget,
                                p,
                                self.worker,
                            )
                            .ok()
                            .map(Arc::new);
                            self.leaves.insert(p, built.clone());
                            built
                        } else {
                            self.leaves.insert(p, None);
                            None
                        }
                    }
                    LeafLookup::Uncacheable => None,
                };
                if let Some(local) = hit_or_built {
                    for layer in local.layers() {
                        if let Some(widths) = self.visible.layers.get(&layer) {
                            let mut view = stamp_view;
                            for &id in widths {
                                let key = self.visible.keys[id];
                                view.grid.cross_width = key.1;
                                let r = builder.ensure(&mut scratch.raster_pool, id, key)?;
                                local.paint_filtered(r, view, p, layer, &mut filter)?;
                            }
                        }
                    }
                    continue;
                }
            }

            let cached_page =
                Arc::clone(&self.worker.loaded.get(&(entry.hash, segment)).ok_or(Error::Stale)?.1);
            let summary =
                cached_page.summary.as_ref().filter(|s| s.matches(seg.hash(), entry.hash));
            let mut complex = BTreeSet::new();
            let mut need_simple_scan = summary.is_none();
            if let Some(sp) = &spatial {
                for (&layer, widths) in &self.visible.layers {
                    if !sp.has_layer(layer) {
                        continue;
                    }
                    let mut view = stamp_view;
                    for &id in widths {
                        let key = self.visible.keys[id];
                        view.grid.cross_width = key.1;
                        let pad = i64::from(view.grid.style_pixel()?.max(key.1)) + 2;
                        if !sp.layer_may_draw(view, p, layer, stamp_area, pad, ef, &mut filter)? {
                            continue;
                        }
                        let r = builder.ensure(&mut scratch.raster_pool, id, key)?;
                        sp.paint_layer(r, view, p, layer, &mut filter)?;
                    }
                }
            }
            if let Some(sum) = summary {
                for &(layer, stats) in sum.layers() {
                    if !self.visible.layers.contains_key(&layer) {
                        continue;
                    }
                    if spatial.as_ref().is_some_and(|sp| sp.has_layer(layer)) {
                        continue;
                    }
                    if !stats.is_simple() {
                        complex.insert(layer);
                    } else {
                        need_simple_scan = true;
                    }
                }
            }
            if need_simple_scan {
                let _decoded = self.worker.budget.reserve(Class::Decoded, len)?;
                let page = if summary.is_some() {
                    seg.open_page_verified(i, &cached_page.bytes)?
                } else {
                    seg.validate_page(i, &cached_page.bytes)?;
                    seg.open_page_verified(i, &cached_page.bytes)?
                };
                let point =
                    |xy: [i32; 2]| project(stamp_view, linear.apply(offset, xy.map(i64::from))?);
                for (idx, row) in page.elements().enumerate() {
                    if idx % 128 == 0 {
                        self.tick()?;
                    }
                    let row = row?;
                    let Some(layer) = row.layer else { continue };
                    let Some(widths) = self.visible.layers.get(&layer) else { continue };
                    if complex.contains(&layer)
                        || spatial.as_ref().is_some_and(|sp| sp.has_layer(layer))
                    {
                        continue;
                    }
                    let shape = match row.data {
                        VerifiedElementData::Rectangle { min, max, .. } => {
                            if !ef.allows(false, false) {
                                continue;
                            }
                            let b = bounds(point(min)?, point(max)?);
                            if !filter.accepts(longest(b)) {
                                continue;
                            }
                            Shape::Rect(b.min, b.max)
                        }
                        VerifiedElementData::Text { origin: orig, .. } => {
                            if !ef.allows(true, false) || !filter.accepts(0) {
                                continue;
                            }
                            Shape::Text(point(orig)?)
                        }
                        _ => {
                            complex.insert(layer);
                            continue;
                        }
                    };
                    for &id in widths {
                        let key = self.visible.keys[id];
                        builder.ensure(&mut scratch.raster_pool, id, key)?.paint(shape)?;
                    }
                }
            }
            for layer in complex {
                for &id in &self.visible.layers[&layer] {
                    self.tick()?;
                    let key = self.visible.keys[id];
                    let mut view = stamp_view;
                    view.grid.cross_width = key.1;
                    builder.ensure(&mut scratch.raster_pool, id, key)?;
                    let limits = laylark_view::vector::Limits {
                        unit_scale: true,
                        frame_bytes: 65536,
                        path_scratch: 1 << 20,
                        work: PAGE_WORK,
                    };
                    self.worker.layer = layer;
                    self.worker.active_blobs.clear();
                    loop {
                        self.out.check()?;
                        let r = builder.get_mut(id);
                        match paint_sizes(
                            r,
                            layer,
                            view,
                            Part::Page(p),
                            self.worker,
                            limits,
                            &mut filter,
                        ) {
                            Err(Error::MissingBlob(h))
                                if !self.worker.active_blobs.contains(&h) =>
                            {
                                self.worker.supply(Need::Blob(h))?;
                            }
                            Err(Error::Unsupported { .. } | Error::Reduce) => {
                                return Ok(None);
                            }
                            other => {
                                other?;
                                break;
                            }
                        }
                    }
                }
            }
        }

        let layers = builder.finish(self.visible, &mut scratch.raster_pool, pool_cap)?;
        Ok(Some(CellStamp::new(origin, width, height, layers)))
    }

    fn page_for_segment(
        &mut self,
        inst: Instance,
        segment: Hash,
        i: usize,
        filter: &mut SizeFilter,
    ) -> Result<()> {
        let scene = self.worker.scene;
        let node = inst.node;
        let seg = scene.segments[&segment];
        let entry = &seg.directory()[i];
        let p = Page {
            node,
            segment,
            page: i as u32,
            page_hash: entry.hash,
            transform: inst.linear,
            offset: inst.offset,
        };
        let len = u64::from(entry.byte_length);
        let ef = self.element_filter();
        let need_prov = ef.needs_provenance() && !scene.index.provenance.is_empty();
        let use_leaves = !need_prov;
        if use_leaves && let LeafLookup::Hit(local) = self.leaves.get(p) {
            let [x, y, r, t] = self.out.rect.map(i64::from);
            for layer in local.layers() {
                if let Some(widths) = self.visible.layers.get(&layer) {
                    let mut view = self.view;
                    for &id in widths {
                        let stroke = self.visible.keys[id].1;
                        view.grid.cross_width = stroke;
                        let h = i64::from(stroke.max(3));
                        if !p.intersects(
                            entry,
                            view,
                            layer,
                            Bounds { min: [x - h, y - h], max: [r + h, t + h] },
                        )? {
                            continue;
                        }
                        if let Some(raster) = self.raster(id)? {
                            local.paint_filtered(raster, view, p, layer, filter)?;
                        }
                    }
                }
            }
            return Ok(());
        }
        self.worker.active_pages.clear();
        self.worker.active_blobs.clear();
        self.worker.active_pages.insert((entry.hash, segment));
        if !self.worker.loaded.contains_key(&(entry.hash, segment)) {
            // The shared page cache already retains immutable bytes.
            // Limit duplicate worker pins so later page loads cannot
            // consume the headroom reserved for vector decoding.
            let reserve = if self.worker.budget.usage().limit < 48 << 20 {
                self.worker.soft_cap().saturating_sub(2 << 20)
            } else {
                0
            };
            self.worker.evict_unprotected(len + reserve, &BTreeSet::new());
            self.worker.load(entry.hash, len, Some((node, segment, p.page)))?;
        }
        if need_prov {
            self.worker.ensure_origins_for_segment(node, segment)?;
        }

        // Prefer 2D spatial indexing on large simple layers (zero dual-cache thrash; O(1)
        // coarse-pass skipping and tight 2D bucket culling).
        let spatial = if !need_prov {
            self.worker.spatial_for_loaded(p)?.filter(|sp| sp.matches(seg.hash(), entry.hash))
        } else {
            None
        };
        if use_leaves && spatial.is_none() {
            let hit_or_built = match self.leaves.get(p) {
                LeafLookup::Hit(local) => Some(local),
                LeafLookup::Miss => {
                    if len <= u64::from(self.leaves.max_bytes())
                        && entry.element_count <= self.leaves.max_elements()
                    {
                        let built = laylark_raster::engine::LocalPage::mixed(
                            self.worker.budget,
                            p,
                            self.worker,
                        )
                        .ok()
                        .map(Arc::new);
                        self.leaves.insert(p, built.clone());
                        built
                    } else {
                        self.leaves.insert(p, None);
                        None
                    }
                }
                LeafLookup::Uncacheable => None,
            };
            if let Some(local) = hit_or_built {
                let [x, y, r, t] = self.out.rect.map(i64::from);
                for layer in local.layers() {
                    if let Some(widths) = self.visible.layers.get(&layer) {
                        let mut view = self.view;
                        for &id in widths {
                            let stroke = self.visible.keys[id].1;
                            view.grid.cross_width = stroke;
                            let h = i64::from(stroke.max(3));
                            if !p.intersects(
                                entry,
                                view,
                                layer,
                                Bounds { min: [x - h, y - h], max: [r + h, t + h] },
                            )? {
                                continue;
                            }
                            if let Some(raster) = self.raster(id)? {
                                local.paint_filtered(raster, view, p, layer, filter)?;
                            }
                        }
                    }
                }
                return Ok(());
            }
        }

        let cached_page =
            Arc::clone(&self.worker.loaded.get(&(entry.hash, segment)).ok_or(Error::Stale)?.1);
        let summary = cached_page.summary.as_ref().filter(|s| s.matches(seg.hash(), entry.hash));

        let mut complex = BTreeSet::new();
        let mut need_simple_scan = summary.is_none();
        let [x, y, r, t] = self.out.rect.map(i64::from);
        if let Some(sp) = &spatial {
            for (&layer, widths) in &self.visible.layers {
                if !sp.has_layer(layer) {
                    continue;
                }
                let mut view = self.view;
                for &id in widths {
                    let stroke = self.visible.keys[id].1;
                    view.grid.cross_width = stroke;
                    let h = i64::from(stroke.max(3));
                    let area = Bounds { min: [x - h, y - h], max: [r + h, t + h] };
                    let pad = i64::from(view.grid.style_pixel()?.max(stroke)) + 2;
                    if !sp.layer_may_draw(view, p, layer, area, pad, ef, filter)? {
                        continue;
                    }
                    if let Some(raster) = self.raster(id)? {
                        sp.paint_layer(raster, view, p, layer, filter)?;
                    }
                }
            }
        }
        if let Some(sum) = summary {
            for &(layer, stats) in sum.layers() {
                if !self.visible.layers.contains_key(&layer) {
                    continue;
                }
                if !need_prov && spatial.as_ref().is_some_and(|sp| sp.has_layer(layer)) {
                    continue;
                }
                if !stats.is_simple() {
                    complex.insert(layer);
                } else {
                    need_simple_scan = true;
                }
            }
        }
        if !need_simple_scan && complex.is_empty() {
            return Ok(());
        }
        if need_simple_scan {
            let _decoded = self.worker.budget.reserve(Class::Decoded, len)?;
            let page = if summary.is_some() {
                seg.open_page_verified(i, &cached_page.bytes)?
            } else {
                seg.validate_page(i, &cached_page.bytes)?;
                seg.open_page_verified(i, &cached_page.bytes)?
            };
            let view = self.view;
            let point =
                |xy: [i32; 2]| project(view, inst.linear.apply(inst.offset, xy.map(i64::from))?);
            for (index, row) in page.elements().enumerate() {
                if index % 128 == 0 {
                    self.tick()?;
                }
                let row = row?;
                let Some(layer) = row.layer else { continue };
                let Some(widths) = self.visible.layers.get(&layer) else { continue };
                if complex.contains(&layer)
                    || (!need_prov && spatial.as_ref().is_some_and(|sp| sp.has_layer(layer)))
                {
                    continue;
                }
                let is_pin = if need_prov {
                    let gds_ord = self.worker.gds_ordinal(node, segment, row.ordinal);
                    self.worker
                        .origins(node)
                        .and_then(|(prov, _)| prov.origins(gds_ord))
                        .is_some_and(|o| matches!(o.kind, OriginKind::RenderPin { .. }))
                } else {
                    false
                };
                let shape = match row.data {
                    VerifiedElementData::Rectangle { min, max, .. } => {
                        if !ef.allows(false, is_pin) {
                            continue;
                        }
                        let b = bounds(point(min)?, point(max)?);
                        if !filter.accepts(longest(b)) {
                            continue;
                        }
                        Shape::Rect(b.min, b.max)
                    }
                    VerifiedElementData::Text { origin, .. } => {
                        if !ef.allows(true, is_pin) {
                            continue;
                        }
                        if !filter.accepts(0) {
                            continue;
                        }
                        Shape::Text(point(origin)?)
                    }
                    _ => {
                        complex.insert(layer);
                        continue;
                    }
                };
                for &id in widths {
                    if let Some(raster) = self.raster(id)? {
                        raster.paint(shape)?;
                    }
                }
            }
        }
        // A mixed layer may replay an earlier whole rectangle/text. Coverage
        // is OR-only and independent ordinals have distinct mesh seam keys.
        for layer in complex {
            for &id in &self.visible.layers[&layer] {
                self.tick()?;
                let key = self.visible.keys[id];
                let stroke = key.1;
                let mut view = self.view;
                view.grid.cross_width = stroke;
                let [x, y, r, t] = self.out.rect.map(i64::from);
                let h = i64::from(stroke.max(3));
                if !p.intersects(
                    entry,
                    view,
                    layer,
                    Bounds { min: [x - h, y - h], max: [r + h, t + h] },
                )? {
                    continue;
                }
                if self.raster(id)?.is_none() {
                    continue;
                }
                let limits = laylark_view::vector::Limits {
                    unit_scale: true,
                    frame_bytes: 65536,
                    path_scratch: 1 << 20,
                    work: PAGE_WORK,
                };
                self.worker.layer = layer;
                self.worker.active_blobs.clear();
                loop {
                    self.out.check()?;
                    let raster = self.rasters[id].as_mut().unwrap();
                    match paint_sizes(
                        raster,
                        layer,
                        view,
                        Part::Page(p),
                        self.worker,
                        limits,
                        filter,
                    ) {
                        Err(Error::MissingBlob(h)) if !self.worker.active_blobs.contains(&h) => {
                            self.worker.supply(Need::Blob(h))?;
                        }
                        // An exhausted geometry decoder affects this stroke,
                        // not the cache allocation for the entire request.
                        Err(Error::Unsupported { .. } | Error::Reduce) => {
                            self.rasters[id] = None;
                            self.states[id].degraded = true;
                            for part in self.out.parts {
                                let mut sb = part.state.lock().unwrap();
                                sb.band.degraded.insert(key);
                                sb.dirty.words.fill(u64::MAX);
                            }
                            break;
                        }
                        result => {
                            result?;
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_view::session::Grid;

    fn rec(code: u8, kind: u8, data: &[u8]) -> Vec<u8> {
        [&((4 + data.len()) as u16).to_be_bytes()[..], &[code, kind], data].concat()
    }
    fn xy(points: &[i32]) -> Vec<u8> {
        rec(16, 3, &points.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>())
    }
    fn cell(name: &[u8], elements: Vec<u8>) -> Vec<u8> {
        [rec(5, 2, &[0; 24]), rec(6, 6, name), elements, rec(7, 0, &[])].concat()
    }
    fn shape(kind: u8, layer: u8, points: &[i32]) -> Vec<u8> {
        let mut b = [
            rec(kind, 0, &[]),
            rec(13, 2, &[0, layer]),
            rec(if kind == 12 { 22 } else { 14 }, 2, &[0, 0]),
        ]
        .concat();
        if kind == 9 {
            b.extend(rec(15, 3, &6i32.to_be_bytes()));
        }
        b.extend(xy(points));
        if kind == 12 {
            b.extend(rec(25, 6, b"TT"));
        }
        b.extend(rec(17, 0, &[]));
        b
    }
    fn rect(layer: u8, x: i32, y: i32, r: i32, t: i32) -> Vec<u8> {
        shape(8, layer, &[x, y, r, y, r, t, x, t, x, y])
    }
    fn scene() -> Vec<Vec<u8>> {
        let mut top = rect(1, -40, -40, 133, 133);
        // A keyhole boundary with a doubled bridge and a bent PATH.
        top.extend(shape(
            8,
            2,
            &[2, 2, 119, 2, 119, 121, 2, 121, 2, 2, 25, 25, 25, 85, 90, 85, 90, 25, 25, 25, 2, 2],
        ));
        top.extend(shape(9, 3, &[54, 2, 54, 120, 123, 120]));
        for n in [63, 64, 127, 128] {
            top.extend(shape(12, 4, &[n - 10, n - 10]));
            top.extend(shape(12, 4, &[n - 10, 12]));
            top.extend(shape(12, 4, &[12, n - 10]));
        }
        top.extend(
            [
                rec(11, 0, &[]),
                rec(18, 6, b"SM"),
                rec(19, 2, &[0, 50, 0, 50]),
                xy(&[175, -24, -125, -24, 175, 276]),
                rec(17, 0, &[]),
            ]
            .concat(),
        );
        vec![cell(b"AA", top), cell(b"SM", rect(5, 0, 0, 1, 1))]
    }
    fn fixture(cells: Vec<Vec<u8>>, test: impl FnOnce(&mut RgbaContext<'_>)) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "ll-rgba-{}-{}.gds",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut bytes = [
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
        bytes.extend(cells.into_iter().flatten());
        bytes.extend(rec(4, 0, &[]));
        fs::write(&path, bytes).unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let file = Temp(path);
        let b = Budget::new(Usage { limit: 512 << 20, ..Default::default() }, None).unwrap();
        let design = GdsDesign::open(&b, file.0.clone()).unwrap();
        let d = &design.data;
        let scene = Shared {
            tiles: None,
            graph: &d.graph,
            index: &d.index,
            stats: &d.stats,
            cells: &d.cells,
            segments: d.segments.iter().map(|(&h, s)| (h, s)).collect(),
            content: design.content,
            source: Source::File(&d.file, &d.payloads, &d.names, d.page_limit),
            stamp_topos: Some(&d.stamp_topos),
        };
        let cancel = AtomicBool::new(false);
        let view = Viewport {
            grid: Grid {
                center: [Ratio { num: -10, den: 1 }; 2],
                offset: [0; 2],
                dbu_per_pixel: Ratio { num: 1, den: 1 },
                dpr: Ratio { num: 1, den: 1 },
                cross_width: 1,
                halo: true,
            },
            device_box: Bounds { min: [-1; 2], max: [1; 2] },
            credit: u64::MAX,
        };
        test(&mut RgbaContext {
            scene: &scene,
            workers: 3,
            batch: Batch {
                view,
                limit: 64 << 20,
                cancel: &cancel,
                cache: Arc::new(PageCache::new(8 << 20)),
            },
        });
    }
    fn pass(n: u16) -> ResolvedPass {
        let w = [3, 5, 7][n as usize % 3];
        ResolvedPass {
            layers: vec![Layer(n, 0)],
            width: 2,
            fill: (n != 5).then(|| {
                Fill::new([n as u8 * 17, 21, 13], 0, |s, d| {
                    ((u16::from(s) + u16::from(d)) / 2) as u8
                })
            }),
            frame: Some([190, n as u8, 42]),
            cross: (n == 1).then_some([9, 19, 239]),
            text: Some([234, 222, 111]),
            dash: vec![false, true, true, false, true],
            dash_scale: n % 2 == 1,
            pattern: (0..w).map(|j| (0..w).map(|i| (i + j) % 3 != 0).collect()).collect(),
        }
    }
    fn request() -> RgbaRenderRequest {
        RgbaRenderRequest {
            root: None,
            max_depth: None,
            generation: "x".into(),
            token: 1,
            attempt: 3,
            dbu_per_px: Ratio { num: 1, den: 1 },
            anchor_dbu: [-10; 2],
            anchor_world_px: [-313, -277],
            rect_rel_px: [0, 0, 149, 141],
            ks: 1,
            precision_px: 0,
            stage: RgbaStage::Center,
            engine_mode: EngineMode::Cached,
            exact_strict: false,
            viewport_override: None,
            object_filter: ObjectFilter::default(),
            style: StyleSnapshot {
                background: [7, 4, 3],
                passes: [1, 2, 3, 5, 4].map(pass).to_vec(),
                draw_text_origins: true,
                ..Default::default()
            },
        }
    }
    fn image(
        ctx: &RgbaContext<'_>,
        q: &RgbaRenderRequest,
        engine: Option<&CachedProgressiveEngine>,
    ) -> (Vec<Pixel>, RgbaStreamSummary) {
        let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
        let [x, y, r, t] = q.rect_rel_px;
        let rows = AtomicUsize::new(0);
        let publish = |p: RgbaPatch<'_>| {
            assert!(p.attempt == q.attempt || p.attempt == q.attempt + 1);
            if p.rgba.is_empty() {
                assert!(!p.complete && p.progress_total > 0);
                return;
            }
            let [a, b, c, d] = p.rect_rel_px;
            assert!(b >= y && d <= t && d - b <= 64 && (a, c) == (x, r));
            assert_eq!((b - y) % 64, 0);
            assert_eq!(d, (b + 64).min(t));
            assert_eq!(p.rgba.len(), count(p.rect_rel_px));
            if p.complete {
                rows.fetch_add((d - b) as usize, Ordering::Relaxed);
                let base = ((b - y) * (r - x)) as usize;
                pixels.lock().unwrap()[base..base + p.rgba.len()].copy_from_slice(p.rgba);
            }
        };
        let summary = match engine {
            Some(engine) => engine.render(ctx, q, &publish),
            None => reference(ctx, q, &publish),
        }
        .unwrap();
        assert!(
            summary.degraded_layers.is_empty() && !summary.cancelled && !summary.unsupported,
            "{summary:?}"
        );
        assert_eq!(rows.load(Ordering::Relaxed), (t - y) as usize);
        (pixels.into_inner().unwrap(), summary)
    }
    fn compare(
        ctx: &RgbaContext<'_>,
        q: &RgbaRenderRequest,
        engine: &CachedProgressiveEngine,
    ) -> RgbaStreamSummary {
        let (actual, s) = image(ctx, q, Some(engine));
        let (expected, _) = image(ctx, q, None);
        if let Some(i) = actual.iter().zip(&expected).position(|(a, b)| a != b) {
            let width = (q.rect_rel_px[2] - q.rect_rel_px[0]) as usize;
            panic!(
                "pixel ({},{}) {:?} expected {:?} precision={} ks={}",
                i % width,
                i / width,
                actual[i],
                expected[i],
                q.precision_px,
                q.ks
            );
        }
        s
    }

    #[test]
    fn deferred_children_keep_their_share_until_the_tail_is_drawn() {
        let mut work = WalkProgress { pending: 1000, done: 0 };
        assert_eq!(work.fraction(), 0);
        // Replace a large parent with one medium and many tiny jobs.
        work.pending = 400 + 600;
        work.finish(400);
        work.pending -= 400;
        assert_eq!(work.fraction(), 4000);
        for _ in 0..300 {
            work.finish(1);
            work.pending -= 1;
        }
        assert_eq!(work.fraction(), 7000);
        work.pending = 0;
        assert_eq!(work.fraction(), 9900);
        fixture(scene(), |ctx| {
            let q = request();
            let progress = Mutex::new(Vec::new());
            let engine = CachedProgressiveEngine::default();
            for _ in 0..2 {
                engine
                    .render(ctx, &q, &|p| {
                        let mut seen = progress.lock().unwrap();
                        assert!(p.progress_total > 0);
                        assert!(p.complete || p.progress_done <= p.progress_total * 99 / 100);
                        seen.push(p.progress_done);
                    })
                    .unwrap();
                let mut seen = progress.lock().unwrap();
                assert!(seen.is_sorted());
                assert_eq!(seen.last(), Some(&1_000_000));
                seen.clear();
            }
        });
    }

    #[test]
    fn stripes_preview_all_bands_and_preserve_the_direct_result() {
        fixture(vec![cell(b"AA", rect(1, 0, 0, 120, 1600))], |ctx| {
            ctx.workers = 4;
            let mut q = request();
            q.rect_rel_px = [0, 0, 149, 24 * 64];
            q.style.passes = vec![pass(1)];
            let engine = CachedProgressiveEngine::default();
            let preview = Mutex::new(BTreeSet::new());
            let out = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
            let summary = engine
                .render(ctx, &q, &|p| {
                    let row = p.rect_rel_px[1] as usize;
                    if p.rgba.is_empty() {
                        return;
                    }
                    if p.complete {
                        out.lock().unwrap()[row * 149..row * 149 + p.rgba.len()]
                            .copy_from_slice(p.rgba);
                    } else {
                        assert!(p.rgba.iter().all(|px| matches!(px[3], 0 | 255)));
                        assert!(p.rgba.iter().any(|px| px[3] == 255));
                        preview.lock().unwrap().insert(row / 64);
                    }
                })
                .unwrap();
            assert_eq!(summary.active_engine, "cached");
            assert_eq!(preview.into_inner().unwrap(), (0..24).collect());
            q.engine_mode = EngineMode::Direct;
            assert!(
                out.into_inner().unwrap() == routed(ctx, &RgbaEngines::default(), &q, 192 << 20).0
            );
        })
    }

    #[test]
    fn exact_bands_patterns_holes_paths_hollow_folds_and_text_seams() {
        fixture(scene(), |ctx| {
            let engine = CachedProgressiveEngine::default();
            let mut q = request();
            for ks in [1, 2, 3] {
                q.ks = ks;
                ctx.batch.view.grid.dpr.num = i64::from(ks);
                for precision in [0, 1, 2, 16, 64, 254] {
                    q.precision_px = precision;
                    let s = compare(ctx, &q, &engine);
                    assert_eq!(s.active_engine, "cached");
                    assert_eq!(s.folded_count > 0, matches!(precision, 1 | 2 | 254));
                }
            }
            q.precision_px = 1;
            q.style.passes = vec![pass(4)];
            let (pixels, _) = image(ctx, &q, Some(&engine));
            for n in [63, 64, 127, 128] {
                for i in n - 3..=n + 3 {
                    assert_eq!(pixels[i * 149 + n], [234, 222, 111, 255]);
                    assert_eq!(pixels[n * 149 + i], [234, 222, 111, 255]);
                }
            }
            q.ks = 1;
            ctx.batch.view.grid.dpr.num = 1;
            q.style.passes = vec![pass(5)];
            let (pixels, _) = image(ctx, &q, Some(&engine));
            assert!(pixels.contains(&[190, 5, 42, 255]));
        });
    }

    #[test]
    fn recomposition_and_incremental_layer_and_width() {
        fixture(scene(), |ctx| {
            let mut q = request();
            q.style.passes.truncate(1);
            let engine = CachedProgressiveEngine::default();
            let a = compare(ctx, &q, &engine);
            assert!(a.mask_cache_bytes > 0);
            let pool = || {
                engine.center.lock().unwrap().as_ref().unwrap().bands[0].masks[&(Layer(1, 0), 2)]
                    .pool
                    .as_ptr()
            };
            let original = pool();
            q.style.passes.push(pass(2));
            let ab = compare(ctx, &q, &engine);
            assert!(ab.mask_cache_bytes > a.mask_cache_bytes);
            assert_eq!(pool(), original);
            q.style.passes[1].width = 4;
            compare(ctx, &q, &engine);
            assert_eq!(pool(), original);
            q.style.passes.reverse();
            q.style.passes[0].fill = Some(Fill::new([44, 32, 81], 0, |s, d| {
                ((u16::from(s) + 3 * u16::from(d)) / 4) as u8
            }));
            q.style.background = [41; 3];
            q.style.passes[1].frame = Some([13, 72, 33]);
            let hit = compare(ctx, &q, &engine);
            assert_eq!(hit.active_engine, "cached");
            q.style.passes.truncate(1);
            q.rect_rel_px = [11, 19, 130, 135];
            let (expected, _) = image(ctx, &q, None);
            // A hit must work even when no page can possibly be resolved.
            let empty = Shared {
                segments: BTreeMap::new(),
                source: Source::Packed(&[]),
                graph: ctx.scene.graph,
                index: ctx.scene.index,
                stats: ctx.scene.stats,
                cells: ctx.scene.cells,
                tiles: None,
                content: ctx.scene.content,
                stamp_topos: None,
            };
            let hit_ctx = RgbaContext {
                scene: &empty,
                workers: 2,
                batch: Batch {
                    view: ctx.batch.view,
                    cancel: ctx.batch.cancel,
                    limit: ctx.worker_bytes(),
                    cache: Arc::new(PageCache::new(0)),
                },
            };
            let (pixels, s) = image(&hit_ctx, &q, Some(&engine));
            assert_eq!(s.active_engine, "cached");
            assert_eq!(s.mask_cache_bytes, hit.mask_cache_bytes);
            assert_eq!(pixels, expected);
            q.style.passes[0].layers.push(Layer(1, 0));
            compare(ctx, &q, &engine);
            q.style.passes.clear();
            compare(ctx, &q, &engine);
        });
    }

    #[test]
    fn unsupported_path_degrades_only_its_visible_pass() {
        let path = [
            rec(9, 0, &[]),
            rec(13, 2, &[0, 3]),
            rec(14, 2, &[0, 0]),
            rec(15, 3, &5i32.to_be_bytes()),
            xy(&[0, 2, 54, 120, 123, 50]),
            rec(17, 0, &[]),
        ]
        .concat();
        fixture(vec![cell(b"AA", [rect(1, 10, 10, 75, 96), path].concat())], |ctx| {
            let mut q = request();
            q.style.passes = vec![pass(1), pass(3)];
            let engine = CachedProgressiveEngine::default();
            let actual = engine.render(ctx, &q, &|_| {}).unwrap();
            let expected = reference(ctx, &q, &|_| {}).unwrap();
            assert_eq!(actual.active_engine, "cached");
            assert_eq!(actual.degraded_layers, expected.degraded_layers);
            assert_eq!(actual.degraded_layers, BTreeSet::from([Layer(3, 0)]));
            q.style.passes.truncate(1);
            assert_eq!(compare(ctx, &q, &engine).active_engine, "cached");
        });
    }

    #[test]
    fn cancelled_increment_keeps_original_masks_and_pan_rebuilds() {
        fixture(scene(), |ctx| {
            let engine = CachedProgressiveEngine::default();
            let mut q = request();
            q.style.passes.truncate(1);
            let a = compare(ctx, &q, &engine);
            q.style.passes.push(pass(2));
            ctx.workers = 1;
            let result =
                engine.render(ctx, &q, &|_| ctx.batch.cancel.store(true, Ordering::Relaxed));
            assert!(matches!(result, Err(Error::Stale)));
            {
                let slot = engine.center.lock().unwrap();
                let old = slot.as_ref().unwrap();
                assert_eq!(old.bytes, a.mask_cache_bytes);
                assert_eq!(old.populated_layers, BTreeSet::from([(Layer(1, 0), 2)]));
                assert!(old.bands.iter().all(|band| band.masks.keys().all(|k| k.0 == Layer(1, 0))));
            }
            ctx.batch.cancel.store(false, Ordering::Relaxed);
            compare(ctx, &q, &engine);
            q.rect_rel_px = [-17, -9, 138, 125];
            compare(ctx, &q, &engine);
            assert_eq!(
                engine.center.lock().unwrap().as_ref().unwrap().mask_valid_rect,
                q.rect_rel_px
            );
            q.dbu_per_px = Ratio { num: 7, den: 5 };
            ctx.batch.view.grid.dbu_per_pixel = q.dbu_per_px;
            compare(ctx, &q, &engine);
        });
    }

    #[test]
    fn mask_quota_releases_pool_and_surround_delegates() {
        fixture(scene(), |ctx| {
            let mut q = request();
            let engine = CachedProgressiveEngine::default();
            let cold = compare(ctx, &q, &engine);
            q.stage = RgbaStage::Surround;
            assert_ne!(compare(ctx, &q, &engine).active_engine, "cached");
            assert_eq!(
                engine.center.lock().unwrap().as_ref().unwrap().bytes,
                cold.mask_cache_bytes
            );
            q.stage = RgbaStage::Center;
            ctx.workers = 1;
            // A positive mask quota that is exhausted during ingestion.
            ctx.batch.limit = SCRATCH + 1024;
            q.anchor_world_px[0] += 1;
            let fallback = compare(ctx, &q, &engine);
            assert_ne!(fallback.active_engine, "cached");
            assert_eq!(fallback.mask_cache_bytes, 0);
            assert!(engine.center.lock().unwrap().is_none());
            ctx.batch.limit = 4 << 20;
            assert_ne!(compare(ctx, &q, &engine).active_engine, "cached");
        });
    }

    #[test]
    fn narrow_wires_precede_small_cells_without_replaying_the_root() {
        assert_eq!(longest(bounds([0, 0], [1000, 1])), 1000);
        let root = [
            rec(10, 0, &[]),
            rec(18, 6, b"BB"),
            xy(&[0, 0]),
            rec(17, 0, &[]),
            rect(1, 0, 40, 1000, 41),
        ]
        .concat();
        fixture(vec![cell(b"AA", root), cell(b"BB", rect(1, 1, 2, 11, 13))], |ctx| {
            let mut q = request();
            q.rect_rel_px = [0, 0, 130, 64];
            q.style.passes.truncate(1);
            q.style.passes[0].pattern.clear();
            q.style.passes[0].dash.clear();
            q.precision_px = 1;
            let first = Mutex::new(None);
            CachedProgressiveEngine::default()
                .render(ctx, &q, &|patch| {
                    if !patch.complete && !patch.rgba.is_empty() {
                        first.lock().unwrap().get_or_insert_with(|| patch.rgba.to_vec());
                    }
                })
                .unwrap();
            let preview = first.into_inner().unwrap().unwrap();
            assert!(preview[40 * 130..].iter().any(|p| p[3] == 255));
            assert!(preview[..30 * 130].iter().all(|p| p[3] == 0));
            let engine = CachedProgressiveEngine::default();
            for precision in [1, 254, 16, 64] {
                q.precision_px = precision;
                compare(ctx, &q, &engine);
                let peak = engine.center.lock().unwrap().as_ref().unwrap().bands[0].peak_queue;
                if precision == 64 {
                    assert_eq!(peak, 0)
                } else if precision == 1 {
                    assert!(peak > 0)
                }
            }
        })
    }

    #[test]
    fn deferred_queue_grows_without_spilling_and_handles_cancellation() {
        let mut refs = Vec::new();
        for i in 0..8192 + 100 {
            refs.extend(
                [
                    rec(10, 0, &[]),
                    rec(18, 6, b"BB"),
                    xy(&[(i % 90) as i32, (i % 31) as i32]),
                    rec(17, 0, &[]),
                ]
                .concat(),
            );
        }
        fixture(vec![cell(b"AA", refs), cell(b"BB", rect(1, 0, 0, 12, 11))], |ctx| {
            let engine = CachedProgressiveEngine::default();
            let mut q = request();
            q.rect_rel_px = [0, 0, 137, 61];
            q.style.passes.truncate(1);
            ctx.workers = 1;
            let result = engine.render(ctx, &q, &|patch| {
                assert!(!patch.complete);
                ctx.batch.cancel.store(true, Ordering::Relaxed);
            });
            assert!(matches!(result, Err(Error::Stale)));
            assert!(engine.center.lock().unwrap().is_none());
            ctx.batch.cancel.store(false, Ordering::Relaxed);
            let s = compare(ctx, &q, &engine);
            assert_eq!(s.active_engine, "cached");
            assert!(engine.center.lock().unwrap().as_ref().unwrap().bands[0].peak_queue > 0);
        });
    }

    #[test]
    fn wide_sparse_bands_match_direct_at_all_thresholds() {
        let mut root = vec![];
        for i in 0..8 {
            let x = i * 512 - 15;
            root.extend(rect(1, x, 8, x + 10, 17));
            root.extend(rect(2, x + 1, 40, x + 238, 99));
            root.extend(shape(8, 1, &[x + 5, 40, x + 50, 45, x + 18, 95, x + 5, 40]));
            root.extend(shape(12, 4, &[x + 17, 53]));
        }
        root.extend(rect(1, 2500, 1900, 2810, 2000));
        fixture(vec![cell(b"RT", root)], |ctx| {
            let mut q = request();
            q.rect_rel_px = [0, 0, 3840, 2160];
            ctx.workers = 4;
            for p in &mut q.style.passes {
                p.width = 3;
            }
            for ks in [1, 2] {
                q.ks = ks;
                for precision in [1, 254, 16, 64] {
                    q.precision_px = precision;
                    q.engine_mode = EngineMode::Direct;
                    let (expected, _, _, _) = routed(ctx, &RgbaEngines::default(), &q, 768 << 20);
                    q.engine_mode = EngineMode::Cached;
                    let (actual, summary, _, _) =
                        routed(ctx, &RgbaEngines::default(), &q, 768 << 20);
                    assert_eq!(summary.active_engine, "cached");
                    assert!(expected == actual, "ks {ks} precision {precision}");
                }
            }
        });
    }

    #[test]
    fn mixed_page_skeleton_excludes_small_elements_until_detail() {
        let root =
            [rect(1, 0, 0, 400, 2), rect(1, 40, 31, 120, 45), rect(1, 170, 33, 180, 39)].concat();
        fixture(vec![cell(b"RT", root)], |ctx| {
            ctx.workers = 1;
            let mut q = request();
            q.ks = 2;
            ctx.batch.view.grid.dpr.num = 2;
            q.rect_rel_px = [0, 0, 512, 64];
            q.precision_px = 254;
            q.style.passes.truncate(1);
            let pass = &mut q.style.passes[0];
            pass.pattern.clear();
            pass.dash.clear();

            let frames = Mutex::new(Vec::new());
            CachedProgressiveEngine::default()
                .render(ctx, &q, &|p| {
                    if !p.rgba.is_empty() {
                        frames.lock().unwrap().push((p.complete, p.rgba.to_vec()));
                    }
                })
                .unwrap();
            let frames = frames.into_inner().unwrap();
            let coarse = &frames.iter().find(|p| !p.0).unwrap().1;
            let fine = &frames.last().unwrap().1;
            assert!(coarse.iter().any(|px| px[3] == 255));
            assert!(coarse[32 * 512..].iter().all(|px| px[3] == 0));
            assert!(fine[32 * 512..].iter().any(|px| px[3] == 255));
        });
    }

    #[test]
    fn saturated_preview_blocks_return_their_pool_slots() {
        let quota = Quota { mask_bytes: Arc::default(), limit: 4096, stop: AtomicBool::new(false) };
        let mut mask = Mask::default();
        assert!(mask.merge(FILL, 1, 3, [1; 64], &quota).unwrap());
        assert!(!mask.merge(FILL, 1, 3, [1; 64], &quota).unwrap());
        mask.merge(FILL, 2, 3, [7; 64], &quota).unwrap();
        assert!(mask.merge(FILL, 1, 3, [!1; 64], &quota).unwrap());
        assert!(!mask.merge(FILL, 1, 3, [3; 64], &quota).unwrap());
        mask.seal(&quota);
        assert_eq!(&*mask.dirs[FILL], &[0, 1, 2]);
        assert_eq!(mask.block(FILL, 2), &[7; 64]);
        assert_eq!(mask.bytes(), 512 + 3 * 4);
        assert_eq!(mask.bytes(), quota.mask_bytes.load(Ordering::Relaxed));
    }

    #[test]
    fn dirty_neighbors_cross_machine_words() {
        let mut dirty = Dirty { cols: 129, words: vec![0; 3] };
        dirty.set(63);
        dirty.set(128);
        assert_eq!(dirty.take(), [62, 63, 64, 127, 128]);
        dirty.set(64);
        assert_eq!(dirty.take(), [63, 64, 65]);
        fixture(vec![cell(b"AA", shape(12, 4, &[4083, 53]))], |ctx| {
            let mut q = request();
            q.rect_rel_px = [-5, 0, 4121, 71];
            q.style.passes = vec![pass(4)];
            assert_eq!(
                compare(ctx, &q, &CachedProgressiveEngine::default()).active_engine,
                "cached"
            );
        });
    }
    // Replay the mailbox contract: a new attempt invalidates every old band.
    fn routed(
        ctx: &RgbaContext<'_>,
        engines: &RgbaEngines,
        q: &RgbaRenderRequest,
        memory: u64,
    ) -> (Vec<Pixel>, RgbaStreamSummary, u32, bool) {
        let [x, y, r, t] = q.rect_rel_px;
        let out = Mutex::new((
            vec![[0; 4]; count(q.rect_rel_px)],
            vec![false; (t - y) as usize],
            q.attempt,
            false,
        ));
        let summary = engines
            .run(ctx.scene, q, memory, ctx.workers, ctx.batch.cancel, &|p| {
                let mut dest = out.lock().unwrap();
                assert!(p.attempt >= dest.2);
                if p.attempt > dest.2 {
                    dest.1.fill(false);
                    dest.2 = p.attempt;
                }
                if p.attempt == q.attempt {
                    dest.3 = true
                }
                if !p.complete {
                    return;
                }
                let start = (p.rect_rel_px[1] - y) as usize;
                let end = (p.rect_rel_px[3] - y) as usize;
                assert!(!dest.1[start..end].contains(&true));
                dest.1[start..end].fill(true);
                let width = (r - x) as usize;
                dest.0[start * width..end * width].copy_from_slice(p.rgba);
            })
            .unwrap();
        let (pixels, rows, attempt, first) = out.into_inner().unwrap();
        assert!(rows.iter().all(|v| *v));
        assert!(!summary.cancelled && !summary.unsupported && summary.degraded_layers.is_empty());
        (pixels, summary, attempt, first)
    }

    #[test]
    fn all_routes_match_reference_on_cold_recolor_and_incremental_open() {
        fixture(scene(), |ctx| {
            for precision in [0, 1, 2, 16, 64, 254] {
                let mut q = request();
                q.precision_px = precision;
                let extra = q.style.passes.pop().unwrap();
                let routes =
                    [RgbaEngines::default(), RgbaEngines::default(), RgbaEngines::default()];
                for edit in 0..3 {
                    if edit == 1 {
                        q.style.passes[0].frame = Some([81, 52, 33]);
                        q.style.background = [17; 3];
                    } else if edit == 2 {
                        q.style.passes.push(extra.clone())
                    }
                    q.style.style_revision += 1;
                    let (expected, _) = image(ctx, &q, None);
                    for (mode, engines) in
                        [EngineMode::Direct, EngineMode::Cached, EngineMode::Auto]
                            .into_iter()
                            .zip(&routes)
                    {
                        q.engine_mode = mode;
                        let (actual, result, attempt, _) = routed(ctx, engines, &q, 192 << 20);
                        assert_eq!(attempt, q.attempt);
                        assert_eq!(
                            result.active_engine,
                            if mode == EngineMode::Direct { "direct" } else { "cached" }
                        );
                        assert!(
                            actual == expected,
                            "mode {mode:?} precision {precision} edit {edit}"
                        );
                    }
                }
            }
        })
    }

    #[test]
    fn mixed_deferred_arrays_match_individual_placements_even_at_subpixel_pitch() {
        let place =
            |x, y| [rec(10, 0, &[]), rec(18, 6, b"LE"), xy(&[x, y]), rec(17, 0, &[])].concat();
        let array = [
            rec(11, 0, &[]),
            rec(18, 6, b"LE"),
            rec(19, 2, &[0, 12, 0, 10]),
            xy(&[56, 22, 20, 22, 56, 72]),
            rec(17, 0, &[]),
        ]
        .concat();
        let mut small = place(100, 100);
        for i in 0..12 {
            for j in 0..10 {
                small.extend(place(56 - 3 * i, 22 + 5 * j));
            }
        }
        let mut large = place(100, 100);
        large.extend(array);
        large.extend(place(5000, 5000).repeat(50_001));
        let cells = |body| {
            vec![
                cell(b"RT", body),
                cell(b"LE", [rect(1, 0, 0, 1, 1), shape(12, 4, &[0, 1])].concat()),
            ]
        };
        let mut q = request();
        let mut expected = Vec::new();
        fixture(cells(small), |ctx| {
            for scale in [1, 12] {
                q.dbu_per_px.num = scale;
                ctx.batch.view.grid.dbu_per_pixel = q.dbu_per_px;
                expected.push(image(ctx, &q, None).0);
            }
        });
        fixture(cells(large), |ctx| {
            assert!(ctx.scene.cells.iter().any(|cell| !cell.chunks.is_empty()));
            for (scale, pixels) in [1, 12].into_iter().zip(expected) {
                q.dbu_per_px.num = scale;
                for mode in [EngineMode::Direct, EngineMode::Cached] {
                    q.engine_mode = mode;
                    let (actual, result, _, _) =
                        routed(ctx, &RgbaEngines::default(), &q, 192 << 20);
                    assert_eq!(result.folded_count, 0);
                    assert!(actual == pixels, "scale {scale} {mode:?}");
                }
            }
        })
    }

    #[test]
    fn dense_mixed_pages_and_repeated_leaf_masks_match_band_reference() {
        let mut root = Vec::new();
        for i in 0..1300 {
            let x = i % 50;
            let y = i / 50;
            root.extend(rect(1, x, y, x + 1, y + 1));
        }
        root.extend(shape(8, 1, &[0, 0, 0, 20, 10, 10, 0, 0]));
        root.extend(rect(3, 2, 3, 19, 11));
        for i in 0..90 {
            root.extend(
                [rec(10, 0, &[]), rec(18, 6, b"LE"), xy(&[i, i + 15]), rec(17, 0, &[])].concat(),
            );
        }
        let leaf =
            [shape(8, 2, &[0, 0, 5, 0, 3, 4, 0, 0]), rect(3, 2, 1, 4, 3), shape(12, 4, &[1, 3])]
                .concat();
        fixture(vec![cell(b"RT", root), cell(b"LE", leaf)], |ctx| {
            let mut q = request();
            for p in &mut q.style.passes {
                p.width = 1;
            }
            let engines = RgbaEngines::default();
            for precision in [0, 1, 2, 16, 64, 254] {
                q.precision_px = precision;
                let (expected, _) = image(ctx, &q, None);
                for mode in [EngineMode::Direct, EngineMode::Cached, EngineMode::Auto] {
                    q.engine_mode = mode;
                    let (pixels, summary, _, _) = routed(ctx, &engines, &q, 128 << 20);
                    assert!(pixels == expected, "{mode:?} at {precision}");
                    assert!(summary.degraded_layers.is_empty());
                }
            }
        });
    }

    #[test]
    fn fill_and_skip_thresholds_differ() {
        let dot = cell(b"DD", rect(1, 0, 0, 5, 5));
        let parent = cell(
            b"AA",
            [
                rec(10, 0, &[]),
                rec(18, 6, b"DD"),
                xy(&[0, 0]),
                rec(17, 0, &[]),
                rect(1, 1000, 1000, 1100, 1100),
            ]
            .concat(),
        );
        fixture(vec![parent, dot], |ctx| {
            let mut q = request();
            let mut style = pass(1);
            style.pattern.clear();
            style.dash.clear();
            style.cross = None;
            q.style.passes = vec![style];
            let engines = RgbaEngines::default();
            for (mode, visible) in [(16, false), (254, true), (1, true), (64, false)] {
                q.precision_px = mode;
                q.engine_mode = EngineMode::Cached;
                let pixels = routed(ctx, &engines, &q, 192 << 20).0;
                assert_eq!(pixels[12 * 149 + 12][3] == 255, visible);
                q.engine_mode = EngineMode::Direct;
                assert!(routed(ctx, &engines, &q, 192 << 20).0 == pixels);
            }
        });
    }

    #[test]
    fn scope_precision_and_cache_identity() {
        let sub = cell(
            b"SS",
            [rect(1, 0, 0, 5, 5), rect(1, 20, 20, 38, 38), rect(1, 50, 50, 126, 126)].concat(),
        );
        let root = cell(
            b"AA",
            [rec(10, 0, &[]), rec(18, 6, b"SS"), xy(&[1, 0]), rec(17, 0, &[])].concat(),
        );
        let engines = RgbaEngines::default();
        let mut retained = None;
        fixture(vec![root, sub], |ctx| {
            let root = ctx.scene.graph.roots()[0];
            let sub = ctx.scene.graph.placements(root).unwrap()[0].child;
            let mut q = request();
            let mut style = pass(1);
            style.pattern.clear();
            style.dash.clear();
            style.cross = None;
            style.width = 1;
            q.style.passes = vec![style];
            for (node, depth, precision) in [
                (Some(root), Some(1), 1),
                (Some(sub), None, 1),
                (Some(sub), None, 16),
                (Some(sub), None, 254),
                (Some(sub), None, 64),
                (Some(sub), Some(0), 1),
            ] {
                q.root = node;
                q.max_depth = depth;
                q.precision_px = precision;
                q.engine_mode = EngineMode::Cached;
                let pixels = routed(ctx, &engines, &q, 192 << 20).0;
                let ink = |x: usize, y: usize| pixels[(y + 10) * 149 + x + 10][3] == 255;
                if depth.is_some() {
                    assert!(ink(1, 0) && !ink(76, 76));
                } else {
                    assert_eq!(ink(2, 2), precision < 8 || precision == 254);
                    assert_eq!(ink(28, 28), precision < 64 || precision == 254);
                    assert!(ink(76, 76));
                }
                q.engine_mode = EngineMode::Direct;
                assert!(pixels == routed(ctx, &engines, &q, 192 << 20).0);
            }
            let page = engines.pages.lock().unwrap().as_ref().unwrap().2.clone();
            q.stage = RgbaStage::Surround;
            routed(ctx, &engines, &q, 192 << 20);
            assert!(Arc::ptr_eq(&page, &engines.pages.lock().unwrap().as_ref().unwrap().2));
            routed(ctx, &engines, &q, 80 << 20);
            let next = engines.pages.lock().unwrap().as_ref().unwrap().2.clone();
            assert!(!Arc::ptr_eq(&page, &next));
            retained = Some(next);
        });
        fixture(scene(), |ctx| {
            routed(ctx, &engines, &request(), 192 << 20);
            assert!(!Arc::ptr_eq(
                retained.as_ref().unwrap(),
                &engines.pages.lock().unwrap().as_ref().unwrap().2
            ));
        })
    }

    #[test]
    fn level_pick_does_not_open_deferred_descendants_and_reads_each_chunk_once() {
        let target = [rec(10, 0, &[]), rec(18, 6, b"LE"), xy(&[0, 0]), rec(17, 0, &[])].concat();
        let mut mid = target;
        mid.extend(
            [rec(10, 0, &[]), rec(18, 6, b"LE"), xy(&[200, 200]), rec(17, 0, &[])]
                .concat()
                .repeat(50001),
        );
        let top = [rec(10, 0, &[]), rec(18, 6, b"MD"), xy(&[0, 0]), rec(17, 0, &[])].concat();
        fixture(
            vec![
                cell(b"RT", top),
                cell(b"MD", mid),
                cell(b"LE", [rect(1, 0, 0, 5, 5), rect(2, 0, 0, 5, 5)].concat()),
            ],
            |ctx| {
                struct Counter<'a>(&'a dyn Disk, AtomicUsize);
                impl Disk for Counter<'_> {
                    fn read_edges(&self, chunk: &Chunk) -> Result<Arc<Vec<Placement>>> {
                        self.1.fetch_add(1, Ordering::Relaxed);
                        self.0.read_edges(chunk)
                    }
                }
                let budget =
                    Budget::new(Usage { limit: 64 << 20, ..Default::default() }, None).unwrap();
                let mut diag = LayerDiagnostics::default();
                let worker =
                    ctx.scene.worker(0, Layer(1, 0), &ctx.batch, &mut diag, &budget, None, 0);
                let counter = Counter(&worker, 0.into());
                let scene = ctx.scene;
                let layout = Layout {
                    graph: scene.graph,
                    index: scene.index,
                    cells: scene.cells,
                    stats: scene.stats,
                    store: &worker,
                    disk: Some(&counter),
                    sidecar: None,
                };
                let root = scene.graph.roots()[0];
                let mut pick = query::Pick {
                    root,
                    window: Bounds { min: [1; 2], max: [1; 2] },
                    layers: &[Layer(1, 0), Layer(2, 0)],
                    mode: query::Mode::Level,
                    limit: 4,
                    max_depth: 64,
                    stop_depth: None,
                    work: 1000000,
                    path_scratch: 65536,
                };
                layout.select(pick, &budget).unwrap();
                assert_eq!(counter.1.load(Ordering::Relaxed), 0);
                pick.mode = query::Mode::Through;
                pick.stop_depth = Some(1);
                layout.select(pick, &budget).unwrap();
                assert_eq!(counter.1.load(Ordering::Relaxed), 0);
                pick.stop_depth = None;
                layout.select(pick, &budget).unwrap();
                assert_eq!(counter.1.load(Ordering::Relaxed), 1);
            },
        );
    }

    #[test]
    fn overview_thresholds_are_logical_but_fine_is_physical() {
        for ks in [1, 2, 3, 4, 32] {
            assert_eq!(crate::planner::fold_px(1, ks), 1);
            assert_eq!(crate::planner::fold_px(254, ks), 8 * ks);
            for mode in [16, 64] {
                let limit = u32::from(mode) * ks;
                assert_eq!(crate::planner::skip_px(mode, ks), limit);
                let mut filter = SizeFilter::new(limit);
                assert!(!filter.accepts(u64::from(limit)));
                assert!(filter.accepts(u64::from(limit) + 1));
            }
        }
    }

    #[test]
    fn auto_memory_and_chunk_thresholds() {
        fixture(scene(), |ctx| {
            let mut q = request();
            q.engine_mode = EngineMode::Auto;
            let e = RgbaEngines::default();
            for _ in 0..2 {
                let (_, cold, attempt, _) = routed(ctx, &e, &q, 192 << 20);
                assert_eq!(cold.active_engine, "cached");
                assert_eq!(attempt, q.attempt);
                q.anchor_dbu[0] += 1;
            }
            let (_, low, attempt, _) = routed(ctx, &e, &q, SCRATCH);
            assert_eq!(low.active_engine, "direct");
            assert_eq!(attempt, q.attempt);
            q.rect_rel_px = [0, 0, 8192, 4096];
            assert!(!e.prefer_cached(ctx, &q));
            let chunk = Chunk { max_span: 16, ..Default::default() };
            assert!(chunk.invisible_at(ctx.batch.view, 16));
            assert!(chunk.invisible_at(ctx.batch.view, 64));
            assert!(!chunk.invisible_at(ctx.batch.view, 254));
        });
    }

    #[test]
    fn auto_retries_once_then_bypasses_cache_until_view_changes() {
        fixture(scene(), |ctx| {
            ctx.workers = 1;
            let mut q = request();
            q.engine_mode = EngineMode::Auto;
            let engines = RgbaEngines::default();
            let (expected, _) = image(ctx, &q, None);
            assert_eq!(routed(ctx, &engines, &q, 128 << 20).1.active_engine, "cached");
            q.style.style_revision += 1;
            let (_, cold, _, _) = routed(ctx, &engines, &q, 128 << 20);
            assert!(cold.mask_cache_bytes > 0);
            assert_eq!(routed(ctx, &engines, &q, 128 << 20).1.active_engine, "cached");
            let engines = RgbaEngines::default();
            q.engine_mode = EngineMode::Cached;
            let (actual, fallback, attempt, first) =
                routed(ctx, &engines, &q, SCRATCH + cold.mask_cache_bytes - 1);
            assert!(first && actual == expected);
            assert_eq!(attempt, q.attempt + 1);
            assert_eq!(fallback.active_engine, "direct");
            assert_eq!(fallback.mask_cache_bytes, 0);
            q.engine_mode = EngineMode::Auto;
            q.stage = RgbaStage::Surround;
            let mut outer = request();
            outer.stage = q.stage;
            outer.rect_rel_px = [10, 20, 85, 100];
            outer.engine_mode = EngineMode::Auto;
            assert_eq!(routed(ctx, &engines, &outer, 128 << 20).1.active_engine, "direct");
            q.stage = RgbaStage::Center;
            q.style.background = [9, 10, 11];
            q.style.style_revision += 1;
            let (pixels, sticky, attempt, _) = routed(ctx, &engines, &q, 128 << 20);
            assert_eq!(sticky.active_engine, "direct");
            assert_eq!(attempt, q.attempt);
            assert!(pixels == image(ctx, &q, None).0);
            q.rect_rel_px[0] += 1;
            assert_eq!(routed(ctx, &engines, &q, 128 << 20).1.active_engine, "cached");
            q.style.style_revision += 1;
            assert_eq!(routed(ctx, &engines, &q, 128 << 20).1.active_engine, "cached");
            let (_, low, attempt, _) = routed(ctx, &engines, &q, 8 << 20);
            assert_eq!(low.active_engine, "direct");
            assert_eq!(attempt, q.attempt);
        })
    }

    #[test]
    fn detail_progress_is_capped_and_invalid_root_returns_stale() {
        let cap = BAND_WORK * 99 / 100;
        for raw in [0, 5000, 9890, 9900, BAND_WORK] {
            let p = pass_progress(254, true, raw);
            assert!(p <= cap, "raw={raw} produced {p} > {cap}");
            assert_eq!(cap.saturating_sub(p), cap - p);
        }
        assert_eq!(pass_progress(254, true, 9890), cap);
        assert_eq!(pass_progress(254, true, 9900), cap);
        assert_eq!(pass_progress(254, false, 9900), 990);
        assert_eq!(pass_progress(64, false, 9900), cap);

        fixture(scene(), |ctx| {
            let mut q = request();
            q.engine_mode = EngineMode::Cached;
            q.root = Some(u32::MAX);
            let engine = CachedProgressiveEngine::default();
            let err = engine.render(ctx, &q, &|_| {}).unwrap_err();
            assert!(matches!(err, Error::Stale));
        });
    }

    #[test]
    fn micro_subpixel_parity_direct_cached_reference_and_hidpi() {
        let mut top = Vec::new();
        // Layer 1 (filled stippled + semi-transparent + opaque frame):
        // dense 16x16 region of 2x2 micro rects plus a tiny 2x2 polygon.
        for y in (8..24).step_by(2) {
            for x in (8..24).step_by(2) {
                top.extend(rect(1, x, y, x + 2, y + 2));
            }
        }
        top.extend(shape(8, 1, &[30, 10, 32, 10, 32, 11, 31, 12, 30, 12, 30, 10]));
        // Layer 2 (frame-only): dense 32x32 micro rects straddling the 64-row band seam (y=48..80),
        // a 32x32 large hollow box straddling the same seam, and a 1x48 thin bar.
        for y in (48..80).step_by(2) {
            for x in (0..32).step_by(2) {
                top.extend(rect(2, x, y, x + 2, y + 2));
            }
        }
        top.extend(rect(2, 48, 48, 80, 80));
        top.extend(rect(2, 96, 36, 97, 84));
        // Layer 2 micro rects at 4x4 for ks=2 testing (4 <= 2*2).
        for y in (96..120).step_by(4) {
            for x in (0..32).step_by(4) {
                top.extend(rect(2, x, y, x + 4, y + 4));
            }
        }

        let bg = [12, 16, 20];
        let bg_px = background(bg);
        let fill_blend = Fill::new([220, 120, 40], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d));
        let expected_fill = fill_blend.over(bg_px);
        let pattern: Vec<Vec<bool>> = (0..4).map(|r| (0..4).map(|c| r == c).collect()).collect();
        let frame_l1 = [250, 10, 10];
        let frame_l2 = [190, 180, 170];
        let frame_l2_px = [190, 180, 170, 255];

        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(fill_blend),
                frame: Some(frame_l1),
                pattern,
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: None,
                frame: Some(frame_l2),
                width: 1,
                ..Default::default()
            },
        ];

        fixture(vec![cell(b"AA", top)], |ctx| {
            let direct = DirectLayerEngine;
            let cached = CachedProgressiveEngine::default();
            for ks in [1u32, 2] {
                ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
                ctx.batch.view.grid.dpr = Ratio { num: i64::from(ks), den: 1 };
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: "micro".into(),
                    token: 1,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [-17, -23],
                    rect_rel_px: [0, 0, 128, 128],
                    ks,
                    precision_px: 0,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: bg,
                        passes: passes.clone(),
                        draw_text_origins: false,
                        style_revision: u64::from(ks),
                        cell_frames: None,
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = (p.rect_rel_px[1] * 128) as usize;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(cached_px, ref_px, "cached != reference at ks={ks}");
                assert_eq!(direct_px, ref_px, "direct != reference at ks={ks}");

                // Layer 1 micro region: real stipple + alpha, zero opaque frame pixels.
                let mut stipple_hits = 0;
                let mut stipple_misses = 0;
                for y in 8..24 {
                    for x in 8..24 {
                        let px = cached_px[y * 128 + x];
                        assert_ne!(px, [frame_l1[0], frame_l1[1], frame_l1[2], 255]);
                        if px == expected_fill {
                            stipple_hits += 1;
                        } else if px == bg_px {
                            stipple_misses += 1;
                        } else {
                            panic!("unexpected pixel {px:?} in Layer 1 micro region at ({x},{y})");
                        }
                    }
                }
                assert!(stipple_hits > 0 && stipple_misses > 0);

                // Layer 2 micro region straddling y=63..64 band seam: exact world-aligned 8 logical px grid.
                let k = i64::from(ks);
                for y in 48..80 {
                    for x in 0..32 {
                        let gx = q.anchor_world_px[0] + x as i64;
                        let gy = q.anchor_world_px[1] + y as i64;
                        let on_grid = (gx.div_euclid(k) & 7 == 0) || (gy.div_euclid(k) & 7 == 0);
                        assert_eq!(
                            cached_px[y * 128 + x],
                            if on_grid { frame_l2_px } else { bg_px },
                            "band-seam 8px grid mismatch at ({x},{y}) ks={ks}"
                        );
                    }
                }
                // Layer 2 large 32x32 hollow box: interior stays 100% hollow, borders solid.
                for y in 51..77 {
                    for x in 51..77 {
                        assert_eq!(
                            cached_px[y * 128 + x],
                            bg_px,
                            "32x32 hollow box interior polluted at ({x},{y}) ks={ks}"
                        );
                    }
                }
                assert_eq!(cached_px[48 * 128 + 60], frame_l2_px);
                assert_eq!(cached_px[79 * 128 + 60], frame_l2_px);
                assert_eq!(cached_px[64 * 128 + 48], frame_l2_px);
                assert_eq!(cached_px[64 * 128 + 79], frame_l2_px);
                // Layer 2 1x48 thin bar: stays solid (never culled into 8px grid).
                for y in 36..84 {
                    assert_eq!(
                        cached_px[y * 128 + 96],
                        frame_l2_px,
                        "1x48 bar broken at y={y} ks={ks}"
                    );
                }
                // At ks=2, 4x4 rects in y=96..120 are also micro (4 <= 2*2) and render 16-physical-px grid.
                if ks == 2 {
                    for y in 96..120 {
                        for x in 0..32 {
                            let gx = q.anchor_world_px[0] + x as i64;
                            let gy = q.anchor_world_px[1] + y as i64;
                            let on_grid =
                                (gx.div_euclid(2) & 7 == 0) || (gy.div_euclid(2) & 7 == 0);
                            assert_eq!(
                                cached_px[y * 128 + x],
                                if on_grid { frame_l2_px } else { bg_px },
                                "ks=2 4x4 micro grid mismatch at ({x},{y})"
                            );
                        }
                    }
                }
            }

            // Wide sparse band (width >= 2048): Cached sparse writer matches Direct pixel-for-pixel.
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };
            let wide_q = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "micro-wide".into(),
                token: 2,
                attempt: 1,
                dbu_per_px: Ratio { num: 1, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [-17, -23],
                rect_rel_px: [0, 0, 2048, 128],
                ks: 1,
                precision_px: 0,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Cached,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: StyleSnapshot {
                    background: bg,
                    passes,
                    draw_text_origins: false,
                    style_revision: 99,
                    cell_frames: None,
                    ..Default::default()
                },
            };
            let (sparse_px, _) = image(ctx, &wide_q, Some(&cached));
            let direct_buf = Mutex::new(vec![[0; 4]; count(wide_q.rect_rel_px)]);
            direct
                .render(ctx, &wide_q, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let base = (p.rect_rel_px[1] * 2048) as usize;
                        direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                            .copy_from_slice(p.rgba);
                    }
                })
                .unwrap();
            assert_eq!(sparse_px, direct_buf.into_inner().unwrap(), "wide sparse cached != direct");
        });
    }

    #[test]
    fn object_filter_parity_and_mode_b_cache_invalidation() {
        use laylark_view::query::CellDisplay;

        let mut sub = Vec::new();
        sub.extend(rect(2, 16, 16, 48, 48));
        let mut top = Vec::new();
        top.extend(rect(1, 4, 4, 24, 24));
        top.extend([rec(10, 0, &[]), rec(18, 6, b"SUB0"), xy(&[0, 0]), rec(17, 0, &[])].concat());

        let bg = [10, 12, 16];
        let bg_px = background(bg);
        let c1 = [220, 40, 40];
        let c2 = [40, 180, 220];
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new(c1, 0x3ff0_0000_0000_0000, |s, _| s)),
                frame: Some(c1),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: Some(Fill::new(c2, 0x3ff0_0000_0000_0000, |s, _| s)),
                frame: Some(c2),
                width: 1,
                ..Default::default()
            },
        ];

        fixture(vec![cell(b"SUB0", sub), cell(b"TOP0", top)], |ctx| {
            let direct = DirectLayerEngine;
            let cached = CachedProgressiveEngine::default();
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };

            let render_all = |token: u64, filter: ObjectFilter| {
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: "filter".into(),
                    token,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: [0, 0, 64, 64],
                    ks: 1,
                    precision_px: 0,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: filter,
                    style: StyleSnapshot {
                        background: bg,
                        passes: passes.clone(),
                        draw_text_origins: filter.text,
                        style_revision: token,
                        cell_frames: None,
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = (p.rect_rel_px[1] * 64) as usize;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(cached_px, ref_px, "Mode B != Reference for {filter:?}");
                assert_eq!(direct_px, ref_px, "Mode A != Reference for {filter:?}");
                cached_px
            };

            let px_all_1 = render_all(1, ObjectFilter::default());
            let has_c1 = |px: &[[u8; 4]]| px.iter().any(|&p| p[0] == c1[0] && p[1] == c1[1]);
            let has_c2 = |px: &[[u8; 4]]| px.iter().any(|&p| p[0] == c2[0] && p[2] == c2[2]);
            assert!(
                has_c1(&px_all_1) && has_c2(&px_all_1),
                "default filter must draw root and subcell"
            );

            // cells = Hide must invalidate Mode B cache and omit subcell Layer 2 while keeping root Layer 1.
            let px_hide =
                render_all(2, ObjectFilter { cells: CellDisplay::Hide, ..Default::default() });
            assert!(
                has_c1(&px_hide) && !has_c2(&px_hide),
                "cells=Hide must keep root and hide subcell"
            );

            // cells = Frame omits subcell interior pixels and draws the dedicated cell-frame outline.
            let px_frame =
                render_all(3, ObjectFilter { cells: CellDisplay::Frame, ..Default::default() });
            assert!(
                has_c1(&px_frame) && !has_c2(&px_frame),
                "cells=Frame must keep root and omit subcell fill"
            );
            assert_eq!(px_frame[32 * 64 + 32], bg_px, "cells=Frame interior stays hollow");
            assert_eq!(
                px_frame[16 * 64 + 32],
                [8, 121, 98, 255],
                "cells=Frame draws dedicated frame border"
            );

            // shapes = false clears all shape pixels to background.
            let px_no_shapes = render_all(4, ObjectFilter { shapes: false, ..Default::default() });
            assert!(
                px_no_shapes.iter().all(|&p| p == bg_px),
                "shapes=false must render only background"
            );

            // Restoring default filter must produce exact baseline pixels (no stale Mode B cache).
            let px_all_2 = render_all(5, ObjectFilter::default());
            assert_eq!(
                px_all_2, px_all_1,
                "restoring default filter must match baseline pixel-for-pixel"
            );
        });
    }

    #[test]
    fn standalone_gds_normalization_and_max_depth_no_shapes_frame_parity() {
        use laylark_view::query::CellDisplay;

        let sub = rect(2, 16, 16, 48, 48);
        let top = [
            rect(1, 4, 4, 24, 24),
            [rec(10, 0, &[]), rec(18, 6, b"SUB0"), xy(&[0, 0]), rec(17, 0, &[])].concat(),
        ]
        .concat();
        let bg = [10, 12, 16];
        let bg_px = background(bg);
        let c1 = [220, 40, 40];
        let c2 = [40, 180, 220];
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new(c1, 0x3ff0_0000_0000_0000, |s, _| s)),
                frame: Some(c1),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: Some(Fill::new(c2, 0x3ff0_0000_0000_0000, |s, _| s)),
                frame: Some(c2),
                width: 1,
                ..Default::default()
            },
        ];

        fixture(vec![cell(b"SUB0", sub), cell(b"TOP0", top)], |ctx| {
            let direct = DirectLayerEngine;
            let cached = CachedProgressiveEngine::default();
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };

            let render = |token: u64, max_depth: Option<u32>, filter: ObjectFilter| {
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth,
                    generation: "f8-f9".into(),
                    token,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: [0, 0, 64, 64],
                    ks: 1,
                    precision_px: 0,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: filter,
                    style: StyleSnapshot {
                        background: bg,
                        passes: passes.clone(),
                        draw_text_origins: filter.text,
                        style_revision: token,
                        cell_frames: None,
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = (p.rect_rel_px[1] * 64) as usize;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(
                    cached_px, ref_px,
                    "Mode B != Reference for max_depth={max_depth:?} {filter:?}"
                );
                assert_eq!(
                    direct_px, ref_px,
                    "Mode A != Reference for max_depth={max_depth:?} {filter:?}"
                );
                cached_px
            };

            // F8: standalone GDS normalizes pins=false / external_gds=Hide back to default filter.
            let base_px = render(1, None, ObjectFilter::default());
            let norm_px = render(
                2,
                None,
                ObjectFilter { pins: false, external_gds: CellDisplay::Hide, ..Default::default() },
            );
            assert_eq!(norm_px, base_px);

            // F9: max_depth = Some(1) with shapes=false & pins=false still draws depth outline of SUB0
            // identically across Direct, Cached, and Reference.
            let depth_px = render(
                3,
                Some(1),
                ObjectFilter { shapes: false, pins: false, ..Default::default() },
            );
            assert!(
                depth_px.iter().any(|&p| p != bg_px),
                "max_depth=Some(1) with shapes=false must still render depth-stopped cell outline"
            );
            // Interior of SUB0 (32, 32) remains hollow while top border (32, 16) is drawn.
            assert_eq!(depth_px[32 * 64 + 32], bg_px);
            assert_ne!(depth_px[16 * 64 + 32], bg_px);

            // Hiding cells with shapes=false clears depth outline back to pure background.
            let depth_hide = render(
                4,
                Some(1),
                ObjectFilter {
                    shapes: false,
                    pins: false,
                    cells: CellDisplay::Hide,
                    ..Default::default()
                },
            );
            assert!(depth_hide.iter().all(|&p| p == bg_px));
        });
    }

    #[test]
    fn disk_indexed_cells_frame_mode_draws_outline_fallback_across_all_engines() {
        use laylark_view::query::CellDisplay;

        let place =
            |x, y| [rec(10, 0, &[]), rec(18, 6, b"LE"), xy(&[x, y]), rec(17, 0, &[])].concat();
        let mut root = place(8, 8);
        root.extend(place(5000, 5000).repeat(50_001));
        let leaf = rect(1, 0, 0, 32, 32);

        let bg = [10, 12, 16];
        let bg_px = background(bg);
        let c1 = [210, 80, 40];
        let passes = vec![ResolvedPass {
            layers: vec![Layer(1, 0)],
            fill: Some(Fill::new(c1, 0x3ff0_0000_0000_0000, |s, _| s)),
            frame: Some(c1),
            width: 1,
            ..Default::default()
        }];

        fixture(vec![cell(b"RT", root), cell(b"LE", leaf)], |ctx| {
            assert!(
                ctx.scene.cells.iter().any(|c| !c.chunks.is_empty()),
                "expected disk-indexed chunks"
            );
            let direct = DirectLayerEngine;
            let cached = CachedProgressiveEngine::default();
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };

            let render = |token: u64, filter: ObjectFilter| {
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: "f7-disk".into(),
                    token,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: [0, 0, 64, 64],
                    ks: 1,
                    precision_px: 0,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: filter,
                    style: StyleSnapshot {
                        background: bg,
                        passes: passes.clone(),
                        draw_text_origins: false,
                        style_revision: token,
                        cell_frames: None,
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = (p.rect_rel_px[1] * 64) as usize;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(cached_px, ref_px, "Mode B != Reference for disk {filter:?}");
                assert_eq!(direct_px, ref_px, "Mode A != Reference for disk {filter:?}");
                cached_px
            };

            let full_px = render(1, ObjectFilter::default());
            assert_ne!(full_px[24 * 64 + 24], bg_px, "full mode fills leaf interior");

            let frame_px =
                render(2, ObjectFilter { cells: CellDisplay::Frame, ..Default::default() });
            assert_eq!(frame_px[24 * 64 + 24], bg_px, "disk Frame mode must leave interior hollow");
            assert_ne!(frame_px[8 * 64 + 24], bg_px, "disk Frame mode must draw top outline");
            assert_ne!(frame_px[24 * 64 + 8], bg_px, "disk Frame mode must draw left outline");

            let hide_px =
                render(3, ObjectFilter { cells: CellDisplay::Hide, ..Default::default() });
            assert!(
                hide_px.iter().all(|&p| p == bg_px),
                "disk Hide mode must render background only"
            );
        });
    }

    #[test]
    fn virtual_flatten_with_flat_segment_and_pins_matches_direct_cached_reference() {
        use laylark_record::{
            CompactElement as E, Segment, SegmentBuilder,
            graph::{
                ENTRY, Extent, GraphBuilder, NodeDraft, Placement, PlacementElements,
                PlacementOrigin, PlacementTransform, VirtualSpan,
            },
            prov::{DefaultBuilder, Origin, OriginKind, PlaceEvent},
            sidecar::{self, Block, BlockKind, ContentIndex, GdsStructure, Header, PackedBlob},
        };

        let box_pts = |x0, y0, x1, y1| [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
        let seal_one = |shapes: &[E<'_>]| -> (Segment, Vec<u8>) {
            let mut page = Vec::new();
            let mut sb = SegmentBuilder::new(|_, bytes: &[u8]| {
                page.extend_from_slice(bytes);
                Ok(())
            });
            for &s in shapes {
                sb.push_compact(s).unwrap();
            }
            let seg = sb.finish().unwrap();
            assert_eq!(seg.directory().len(), 1);
            (seg, page)
        };

        // Donor full segment: ord 0 = normal shape L1 [4..16, 4..16], ord 1 = skipped pin label Text L3,
        // ord 2 = RenderPin shape L2 [20..32, 4..16].
        let (donor_seg, donor_page) = seal_one(&[
            E::Boundary { layer: Layer(1, 0), points: &box_pts(4, 4, 16, 16) },
            E::Text { layer: Layer(3, 0), origin: [10, 10], text: b"PL" },
            E::Boundary { layer: Layer(2, 0), points: &box_pts(20, 4, 32, 16) },
        ]);
        // Pre-filtered donor flat_segment omits ord 1: own ord 0 -> donor GDS 0 (normal), own ord 1 -> donor GDS 2 (pin).
        let (donor_flat_seg, donor_flat_page) = seal_one(&[
            E::Boundary { layer: Layer(1, 0), points: &box_pts(4, 4, 16, 16) },
            E::Boundary { layer: Layer(2, 0), points: &box_pts(20, 4, 32, 16) },
        ]);
        // Host own segment: own ord 0 (GDS ord 2) = normal shape L1 [4..16, 24..36],
        // own ord 1 (GDS ord 3) = RenderPin shape L2 [20..32, 24..36].
        let (host_seg, host_page) = seal_one(&[
            E::Boundary { layer: Layer(1, 0), points: &box_pts(4, 24, 16, 36) },
            E::Boundary { layer: Layer(2, 0), points: &box_pts(20, 24, 32, 36) },
        ]);

        let mk_prov_bytes = |events: &[(OriginKind, u64)]| {
            let mut pb = DefaultBuilder::default();
            for (i, (kind, elements)) in events.iter().enumerate() {
                pb.push(PlaceEvent {
                    origin: Origin { position: None, stack: 0, place_seq: Some(i as u64) },
                    kind: kind.clone(),
                    elements: *elements,
                })
                .unwrap();
            }
            pb.finish(Vec::new()).unwrap().encode().unwrap()
        };
        let donor_prov_bytes = mk_prov_bytes(&[
            (OriginKind::Place, 1),
            (OriginKind::RenderPin { placement: None }, 1),
            (OriginKind::RenderPin { placement: None }, 1),
        ]);
        let host_prov_bytes = mk_prov_bytes(&[
            (OriginKind::Place, 3), // GDS 0..2 virtual span + GDS 2 host normal shape
            (OriginKind::RenderPin { placement: None }, 1), // GDS 3 host RenderPin
        ]);

        let mut gb = GraphBuilder::new(0);
        let donor = gb
            .add_node(NodeDraft {
                segment: Some(donor_seg.hash()),
                local_extent: Extent::Known(Bounds { min: [4, 4], max: [32, 16] }),
                local_layers: vec![Layer(1, 0), Layer(2, 0), Layer(3, 0)],
                counts: [2, 0, 0, 1, 0, 0, 0],
                ..Default::default()
            })
            .unwrap();
        let host = gb
            .add_node(NodeDraft {
                segment: Some(host_seg.hash()),
                local_extent: Extent::Known(Bounds { min: [4, 4], max: [32, 36] }),
                local_layers: vec![Layer(1, 0), Layer(2, 0)],
                counts: [4, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            })
            .unwrap();
        gb.call(ENTRY, host, None, false, 1).unwrap();
        gb.call(host, donor, None, false, 1).unwrap();
        gb.commit_root_call(0).unwrap();
        let exact_payload =
            VirtualSpan::encode_exact_payload(0, [0, 0], &[1], &[], Some(donor_flat_seg.hash()))
                .unwrap();
        gb.place(
            host,
            Placement {
                child: donor,
                elements: PlacementElements::Flatten { first: 0, count: 2 },
                origin: PlacementOrigin::Call(0),
                position: None,
                place_seq: Some(0),
                extent: Extent::Known(Bounds { min: [4, 4], max: [32, 16] }),
                transform: PlacementTransform::Exact(exact_payload),
            },
        )
        .unwrap();
        let (graph, _) = gb.finish().unwrap();
        let skeleton = graph.encode_skeleton().unwrap();

        // Pack all 3 page blobs into a single PackedPage block (block index 1) and provenance at blocks 2 & 3.
        let mut pack = Vec::new();
        let mut packed_map = BTreeMap::new();
        for (hash, data) in [
            (donor_seg.directory()[0].hash, &donor_page),
            (donor_flat_seg.directory()[0].hash, &donor_flat_page),
            (host_seg.directory()[0].hash, &host_page),
        ] {
            let offset = pack.len() as u64;
            pack.extend_from_slice(data);
            packed_map.insert(hash, PackedBlob { block: 1, offset, length: data.len() as u64 });
        }
        let mut sidecar_bytes = Vec::new();
        sidecar::write(
            &Header::default(),
            &[
                Block::new(BlockKind::Skeleton, false, &skeleton.as_slice()),
                Block::new(BlockKind::SegmentPack, false, &pack.as_slice()),
                Block::new(BlockKind::DefaultProvenance, false, &donor_prov_bytes.as_slice()),
                Block::new(BlockKind::DefaultProvenance, false, &host_prov_bytes.as_slice()),
            ],
            &mut sidecar_bytes,
        )
        .unwrap();

        let index = ContentIndex {
            structures: BTreeMap::from([
                (donor, GdsStructure { segment: donor_seg.hash(), bgnstr: 0, pages: Vec::new() }),
                (host, GdsStructure { segment: host_seg.hash(), bgnstr: 0, pages: Vec::new() }),
            ]),
            provenance: BTreeMap::from([(donor, 2), (host, 3)]),
            sources: BTreeMap::new(),
            packed: packed_map,
        };

        let mut cells: Vec<CellInfo> =
            (0..graph.node_count()).map(|_| CellInfo::default()).collect();
        cells[donor as usize] = CellInfo::local(&donor_seg);
        let mut host_info = CellInfo::local(&host_seg);
        let donor_flat_info = CellInfo::local(&donor_flat_seg);
        host_info.include(&donor_flat_info, 1);
        host_info.extent = Extent::Known(Bounds { min: [4, 4], max: [32, 36] });
        cells[host as usize] = host_info;
        let stats = Stats::default();
        let segments = BTreeMap::from([
            (donor_seg.hash(), &donor_seg),
            (donor_flat_seg.hash(), &donor_flat_seg),
            (host_seg.hash(), &host_seg),
        ]);
        let shared = Shared {
            graph: &graph,
            index: &index,
            stats: &stats,
            cells: &cells,
            segments,
            tiles: None,
            content: Hash::of(&sidecar_bytes),
            source: Source::Packed(&sidecar_bytes),
            stamp_topos: None,
        };
        let cancel = AtomicBool::new(false);
        let view = Viewport {
            grid: Grid {
                center: [Ratio { num: 0, den: 1 }; 2],
                offset: [0; 2],
                dbu_per_pixel: Ratio { num: 1, den: 1 },
                dpr: Ratio { num: 1, den: 1 },
                cross_width: 1,
                halo: true,
            },
            device_box: Bounds { min: [-1; 2], max: [1; 2] },
            credit: u64::MAX,
        };
        let ctx = RgbaContext {
            scene: &shared,
            workers: 2,
            batch: Batch {
                view,
                limit: 64 << 20,
                cancel: &cancel,
                cache: Arc::new(PageCache::new(8 << 20)),
            },
        };

        let bg = [10, 12, 16];
        let bg_px = background(bg);
        let c1 = [220, 40, 40];
        let c2 = [40, 210, 120];
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new(c1, 0x3ff0_0000_0000_0000, |s, _| s)),
                frame: Some(c1),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: Some(Fill::new(c2, 0x3ff0_0000_0000_0000, |s, _| s)),
                frame: Some(c2),
                width: 1,
                ..Default::default()
            },
        ];

        let direct = DirectLayerEngine;
        let cached = CachedProgressiveEngine::default();
        let render = |token: u64, filter: ObjectFilter| {
            let q = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "f1-vf".into(),
                token,
                attempt: 1,
                dbu_per_px: Ratio { num: 1, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [0, 0, 64, 64],
                ks: 1,
                precision_px: 0,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Cached,
                exact_strict: false,
                viewport_override: None,
                object_filter: filter,
                style: StyleSnapshot {
                    background: bg,
                    passes: passes.clone(),
                    draw_text_origins: false,
                    style_revision: token,
                    cell_frames: None,
                    ..Default::default()
                },
            };
            let (ref_px, _) = image(&ctx, &q, None);
            let (cached_px, _) = image(&ctx, &q, Some(&cached));
            let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
            direct
                .render(&ctx, &q, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let base = (p.rect_rel_px[1] * 64) as usize;
                        direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                            .copy_from_slice(p.rgba);
                    }
                })
                .unwrap();
            let direct_px = direct_buf.into_inner().unwrap();
            assert_eq!(cached_px, ref_px, "Mode B != Reference for VF {filter:?}");
            assert_eq!(direct_px, ref_px, "Mode A != Reference for VF {filter:?}");
            cached_px
        };

        // Note: pixel (x, y) is at index y * 64 + x; y-up vs y-down: wait — anchor_dbu=[0,0],
        // let's check both donor (x=10 / x=26) and host shapes via RGB presence & exact positions!
        // With anchor_dbu=[0,0], rect_rel_px=[0,0,64,64], screen y increases downward = world y decreases,
        // Wait: in rgba tests rect(1, 4, 4, 24, 24) maps to positive y? Let's sample both rows or check exact coords!
        let px_all = render(1, ObjectFilter::default());
        let c1_px = [c1[0], c1[1], c1[2], 255];
        let c2_px = [c2[0], c2[1], c2[2], 255];
        // Both donor (y=4..16) and host (y=24..36) have identical 12x12 footprints, so 2 shapes of c1 and 2 pins of c2.
        let count_color =
            |px: &[[u8; 4]], target: [u8; 4]| px.iter().filter(|&&p| p == target).count();
        let all_c1 = count_color(&px_all, c1_px);
        let all_c2 = count_color(&px_all, c2_px);
        assert!(
            all_c1 > 200 && all_c2 > 200,
            "expected both donor+host normal shapes ({all_c1}) and pins ({all_c2})"
        );

        // shapes = false -> ONLY the two RenderPin shapes (donor via flat_segment + host via own_to_gds_ordinal)!
        let px_pins = render(2, ObjectFilter { shapes: false, ..Default::default() });
        assert_eq!(
            count_color(&px_pins, c1_px),
            0,
            "shapes=false must drop both donor and host normal shapes"
        );
        assert_eq!(
            count_color(&px_pins, c2_px),
            all_c2,
            "shapes=false must preserve BOTH donor flat_segment pin and host shifted pin"
        );

        // pins = false -> ONLY the two normal shapes!
        let px_shapes = render(3, ObjectFilter { pins: false, ..Default::default() });
        assert_eq!(
            count_color(&px_shapes, c2_px),
            0,
            "pins=false must drop both donor and host pins"
        );
        assert_eq!(
            count_color(&px_shapes, c1_px),
            all_c1,
            "pins=false must preserve BOTH donor and host normal shapes"
        );

        // Both off -> pure background.
        let px_none = render(4, ObjectFilter { shapes: false, pins: false, ..Default::default() });
        assert!(px_none.iter().all(|&p| p == bg_px));
    }

    #[test]
    fn r1_generated_lyk_virtual_flatten_host_and_external_macro_rgba_parity() {
        use laylark_view::query::CellDisplay;

        let dir = std::env::temp_dir().join(format!(
            "laylark-r1-lyk-rgba-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ext_gds = [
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
        ext_gds.extend(cell(b"EMAC", rect(2, 0, 0, 20_000, 20_000)));
        ext_gds.extend(rec(4, 0, &[]));
        std::fs::write(dir.join("ext.gds"), &ext_gds).unwrap();

        // Part A: Pure virtual_flattens host (empty own segment, zero normal children).
        let vf_lyk = dir.join("vf_only.lyk");
        std::fs::write(
            &vf_lyk,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="donor", tech=T)
def donor():
    place(box((0, 0), (16, 16)), layer=M1)

@cell(name="vf_host", tech=T)
def vf_host():
    d = donor()
    place(d, x=4, y=4, flatten=True)
    place(d, x=28, y=4, flatten=True)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(vf_host())
"#,
        )
        .unwrap();

        // Part B: .lyk design placing an external GDS macro alongside normal .lyk shapes.
        let ext_lyk = dir.join("ext_macro.lyk");
        std::fs::write(
            &ext_lyk,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="top", tech=T)
def top():
    place(box((4, 4), (16, 16)), layer=M1)
    place(gds_file("ext.gds", prefix="E_", layers={(2, 0): M2}), x=24, y=4)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
        )
        .unwrap();

        let bg = [10, 14, 20];
        let bg_px = background(bg);
        let c1 = [220, 50, 50];
        let c2 = [50, 180, 220];
        let cell_stroke = [8, 121, 98];
        let ext_stroke = [180, 83, 9];
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new(c1, 1.0f64.to_bits(), |s, _| s)),
                frame: Some(c1),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: Some(Fill::new(c2, 1.0f64.to_bits(), |s, _| s)),
                frame: Some(c2),
                width: 1,
                ..Default::default()
            },
        ];
        let cf = CellFrameStyle {
            cell_stroke,
            cell_fill: None,
            ext_stroke,
            ext_fill: None,
            dash: Vec::new(),
            visible_layers: vec![Layer(1, 0), Layer(2, 0)],
        };

        let run_design = |entry: &std::path::Path,
                          filter: ObjectFilter,
                          max_depth: Option<u32>,
                          cell_frames: Option<CellFrameStyle>| {
            let budget = Budget::new(Usage { limit: 1 << 30, ..Default::default() }, None).unwrap();
            let mut design = crate::Design::new(&budget, entry.to_path_buf()).unwrap();
            let shared = design.shared_for_test().unwrap();
            let cancel = AtomicBool::new(false);
            let view = Viewport {
                grid: Grid {
                    center: [Ratio { num: 0, den: 1 }; 2],
                    offset: [0, 0],
                    dbu_per_pixel: Ratio { num: 1000, den: 1 },
                    dpr: Ratio { num: 1, den: 1 },
                    cross_width: 1,
                    halo: true,
                },
                device_box: Bounds { min: [-1; 2], max: [1; 2] },
                credit: u64::MAX,
            };
            let ctx = RgbaContext {
                scene: &shared,
                batch: Batch {
                    view,
                    limit: 64 << 20,
                    cancel: &cancel,
                    cache: Arc::new(PageCache::new(8 << 20)),
                },
                workers: 2,
            };
            let q = RgbaRenderRequest {
                root: None,
                max_depth,
                generation: "r1".into(),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 1000, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [0, 0, 64, 64],
                ks: 1,
                precision_px: 0,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Cached,
                exact_strict: false,
                viewport_override: None,
                object_filter: filter,
                style: StyleSnapshot {
                    background: bg,
                    passes: passes.clone(),
                    draw_text_origins: false,
                    style_revision: 1,
                    cell_frames,
                    ..Default::default()
                },
            };
            let cached = CachedProgressiveEngine::default();
            let direct = DirectLayerEngine;
            let (ref_px, _) = image(&ctx, &q, None);
            let (cached_px, _) = image(&ctx, &q, Some(&cached));
            let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
            direct
                .render(&ctx, &q, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let base = (p.rect_rel_px[1] * 64) as usize;
                        direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                            .copy_from_slice(p.rgba);
                    }
                })
                .unwrap();
            let direct_px = direct_buf.into_inner().unwrap();
            assert_eq!(cached_px, ref_px, "Mode B != Reference on {entry:?}");
            assert_eq!(direct_px, ref_px, "Mode A != Reference on {entry:?}");
            cached_px
        };

        // Part A: pure virtual_flattens host renders donor M1 boxes across all 3 engines.
        let vf_px = run_design(&vf_lyk, ObjectFilter::default(), None, None);
        assert!(
            vf_px.contains(&[c1[0], c1[1], c1[2], 255]),
            "pure virtual_flattens host must render donor M1 shapes via design/pages.rs"
        );

        // Part B: external GDS macro gets amber ext_stroke under external_gds=Frame and vanishes under Hide.
        let ext_full = run_design(&ext_lyk, ObjectFilter::default(), None, None);
        assert!(ext_full.contains(&[c1[0], c1[1], c1[2], 255]));
        assert!(ext_full.contains(&[c2[0], c2[1], c2[2], 255]));

        let ext_frame = run_design(
            &ext_lyk,
            ObjectFilter { external_gds: CellDisplay::Frame, ..Default::default() },
            None,
            Some(cf),
        );
        assert!(ext_frame.contains(&[c1[0], c1[1], c1[2], 255]), "normal M1 shape kept");
        assert!(
            !ext_frame.contains(&[c2[0], c2[1], c2[2], 255]),
            "external macro fill omitted under Frame"
        );
        assert!(
            ext_frame.contains(&[ext_stroke[0], ext_stroke[1], ext_stroke[2], 255]),
            "external GDS macro must draw amber ext_stroke (preserving NodeDraft.external)"
        );
        assert!(
            !ext_frame.contains(&[cell_stroke[0], cell_stroke[1], cell_stroke[2], 255]),
            "external GDS macro must not draw normal teal cell_stroke"
        );

        let ext_hide = run_design(
            &ext_lyk,
            ObjectFilter { external_gds: CellDisplay::Hide, ..Default::default() },
            None,
            None,
        );
        assert!(
            ext_hide.contains(&[c1[0], c1[1], c1[2], 255]),
            "normal M1 shape kept under external_gds=Hide"
        );
        assert!(!ext_hide.contains(&[c2[0], c2[1], c2[2], 255]), "external macro hidden");
        assert!(ext_hide.iter().any(|&p| p == bg_px));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r2_local_page_paint_blocks_shapes_false_pins_true_when_provenance_empty() {
        use laylark_record::{
            CompactElement as E, SegmentBuilder,
            graph::{ENTRY, Extent, GraphBuilder, NodeDraft},
            sidecar::{self, Block, BlockKind, ContentIndex, GdsStructure, Header, PackedBlob},
        };

        let box_pts = |x0, y0, x1, y1| [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
        let mut page = Vec::new();
        let mut sb = SegmentBuilder::new(|_, bytes: &[u8]| {
            page.extend_from_slice(bytes);
            Ok(())
        });
        sb.push_compact(E::Boundary { layer: Layer(1, 0), points: &box_pts(8, 8, 40, 40) })
            .unwrap();
        let seg = sb.finish().unwrap();

        let mut gb = GraphBuilder::new(0);
        let root = gb
            .add_node(NodeDraft {
                external: None, // non-standalone GDS (.lyk-like)
                segment: Some(seg.hash()),
                local_extent: Extent::Known(Bounds { min: [8, 8], max: [40, 40] }),
                local_layers: vec![Layer(1, 0)],
                counts: [1, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            })
            .unwrap();
        gb.call(ENTRY, root, None, false, 1).unwrap();
        gb.commit_root_call(0).unwrap();
        let (graph, _) = gb.finish().unwrap();
        let skeleton = graph.encode_skeleton().unwrap();

        let mut sidecar_bytes = Vec::new();
        sidecar::write(
            &Header::default(),
            &[
                Block::new(BlockKind::Skeleton, false, &skeleton.as_slice()),
                Block::new(BlockKind::SegmentPack, false, &page.as_slice()),
            ],
            &mut sidecar_bytes,
        )
        .unwrap();

        let index = ContentIndex {
            structures: BTreeMap::from([(
                root,
                GdsStructure { segment: seg.hash(), bgnstr: 0, pages: Vec::new() },
            )]),
            provenance: BTreeMap::new(), // empty provenance -> Leaves path active
            sources: BTreeMap::new(),
            packed: BTreeMap::from([(
                seg.directory()[0].hash,
                PackedBlob { block: 1, offset: 0, length: page.len() as u64 },
            )]),
        };
        let mut cells: Vec<CellInfo> =
            (0..graph.node_count()).map(|_| CellInfo::default()).collect();
        cells[root as usize] = CellInfo::local(&seg);
        let stats = Stats::default();
        let segments = BTreeMap::from([(seg.hash(), &seg)]);
        let shared = Shared {
            graph: &graph,
            index: &index,
            stats: &stats,
            cells: &cells,
            segments,
            tiles: None,
            content: Hash::of(&sidecar_bytes),
            source: Source::Packed(&sidecar_bytes),
            stamp_topos: None,
        };
        let cancel = AtomicBool::new(false);
        let view = Viewport {
            grid: Grid {
                center: [Ratio { num: 0, den: 1 }; 2],
                offset: [0, 0],
                dbu_per_pixel: Ratio { num: 1, den: 1 },
                dpr: Ratio { num: 1, den: 1 },
                cross_width: 1,
                halo: true,
            },
            device_box: Bounds { min: [-1; 2], max: [1; 2] },
            credit: u64::MAX,
        };
        let ctx = RgbaContext {
            scene: &shared,
            batch: Batch {
                view,
                limit: 32 << 20,
                cancel: &cancel,
                cache: Arc::new(PageCache::new(4 << 20)),
            },
            workers: 2,
        };
        let bg = [12, 16, 22];
        let bg_px = background(bg);
        let c1 = [220, 40, 40];
        let q = RgbaRenderRequest {
            root: None,
            max_depth: None,
            generation: "r2-leaves".into(),
            token: 1,
            attempt: 1,
            dbu_per_px: Ratio { num: 1, den: 1 },
            anchor_dbu: [0, 0],
            anchor_world_px: [0, 0],
            rect_rel_px: [0, 0, 64, 64],
            ks: 1,
            precision_px: 0,
            stage: RgbaStage::Center,
            engine_mode: EngineMode::Cached,
            exact_strict: false,
            viewport_override: None,
            object_filter: ObjectFilter { shapes: false, pins: true, ..Default::default() },
            style: StyleSnapshot {
                background: bg,
                passes: vec![ResolvedPass {
                    layers: vec![Layer(1, 0)],
                    fill: Some(Fill::new(c1, 1.0f64.to_bits(), |s, _| s)),
                    frame: Some(c1),
                    width: 1,
                    ..Default::default()
                }],
                draw_text_origins: false,
                style_revision: 1,
                cell_frames: None,
                ..Default::default()
            },
        };
        let cached = CachedProgressiveEngine::default();
        let direct = DirectLayerEngine;
        let (ref_px, _) = image(&ctx, &q, None);
        let (cached_px, _) = image(&ctx, &q, Some(&cached));
        let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
        direct
            .render(&ctx, &q, &|p| {
                if p.complete && !p.rgba.is_empty() {
                    let base = (p.rect_rel_px[1] * 64) as usize;
                    direct_buf.lock().unwrap()[base..base + p.rgba.len()].copy_from_slice(p.rgba);
                }
            })
            .unwrap();
        let direct_px = direct_buf.into_inner().unwrap();
        assert!(ref_px.iter().all(|&p| p == bg_px), "Reference must emit background only");
        assert_eq!(
            cached_px, ref_px,
            "Mode B Leaves must not leak shapes when shapes=false, pins=true"
        );
        assert_eq!(
            direct_px, ref_px,
            "Mode A Leaves must not leak shapes when shapes=false, pins=true"
        );
    }

    #[test]
    fn r8_expand_large_leaf_array_and_nested_expand_array_frame_parity() {
        let leaf = rect(1, 0, 0, 1, 1);
        let sub = rect(2, 0, 0, 8, 8);
        let mid = [rect(1, 0, 0, 14, 14), sref(b"SB", 3, 3)].concat();
        // Large 256x256 leaf array (Expand at depth=1 under max_depth=2, !has_children -> O(1) skip)
        // + 4x4 mid array (Expand at depth=1 -> recurses directly to draw level-2 SB frames).
        let top = [aref(b"LF", 256, 256, 0, 0, 1, 1), aref(b"MD", 4, 4, 4, 4, 16, 16)].concat();

        let bg = [10, 12, 16];
        let fs = [8, 121, 98];
        let cf = CellFrameStyle {
            cell_stroke: fs,
            cell_fill: None,
            ext_stroke: [180, 83, 9],
            ext_fill: None,
            dash: Vec::new(),
            visible_layers: vec![Layer(1, 0), Layer(2, 0)],
        };
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new([200, 40, 40], 1.0f64.to_bits(), |s, _| s)),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: Some(Fill::new([40, 180, 220], 1.0f64.to_bits(), |s, _| s)),
                width: 1,
                ..Default::default()
            },
        ];

        fixture(
            vec![cell(b"LF", leaf), cell(b"SB", sub), cell(b"MD", mid), cell(b"TP", top)],
            |ctx| {
                let cached = CachedProgressiveEngine::default();
                let direct = DirectLayerEngine;
                ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
                ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: Some(2),
                    generation: "r8".into(),
                    token: 1,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: [0, 0, 64, 64],
                    ks: 1,
                    precision_px: crate::planner::FILL_8,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: bg,
                        passes,
                        draw_text_origins: false,
                        style_revision: 1,
                        cell_frames: Some(cf),
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = (p.rect_rel_px[1] * 64) as usize;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(cached_px, ref_px, "Mode B != Reference for R8");
                assert_eq!(direct_px, ref_px, "Mode A != Reference for R8");
                assert!(
                    cached_px.contains(&[fs[0], fs[1], fs[2], 255]),
                    "level-2 SB frames must be drawn"
                );
            },
        );
    }

    fn sref(name: &[u8], x: i32, y: i32) -> Vec<u8> {
        [rec(10, 0, &[]), rec(18, 6, name), xy(&[x, y]), rec(17, 0, &[])].concat()
    }
    fn aref(name: &[u8], cols: u16, rows: u16, x: i32, y: i32, dx: i32, dy: i32) -> Vec<u8> {
        let mut colrow = Vec::with_capacity(4);
        colrow.extend_from_slice(&cols.to_be_bytes());
        colrow.extend_from_slice(&rows.to_be_bytes());
        [
            rec(11, 0, &[]),
            rec(18, 6, name),
            rec(19, 2, &colrow),
            xy(&[x, y, x + i32::from(cols) * dx, y, x, y + i32::from(rows) * dy]),
            rec(17, 0, &[]),
        ]
        .concat()
    }
    fn text_rec(layer: u8, x: i32, y: i32) -> Vec<u8> {
        shape(12, layer, &[x, y])
    }

    #[test]
    fn unified_depth_and_frame_channel_parity_across_all_engines() {
        use laylark_view::query::CellDisplay;

        let leaf = rect(4, 0, 0, 16, 16);
        let mid = [rect(2, 0, 0, 40, 40), sref(b"LF", 12, 12)].concat();
        let top = [rect(1, 2, 2, 14, 14), text_rec(3, 8, 52), sref(b"MD", 16, 16)].concat();

        let bg = [12, 16, 22];
        let bg_px = background(bg);
        let c1 = [220, 40, 40];
        let c2 = [40, 180, 220];
        let c3 = [240, 220, 40];
        let c4 = [180, 80, 220];
        let frame_stroke = [8, 121, 98];
        let frame_fill = Fill::new(frame_stroke, 0.08f64.to_bits(), |s, d| {
            (0.08 * f64::from(s) + 0.92 * f64::from(d)).round() as u8
        });
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new(c1, 1.0f64.to_bits(), |s, _| s)),
                frame: Some(c1),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: Some(Fill::new(c2, 1.0f64.to_bits(), |s, _| s)),
                frame: Some(c2),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(3, 0)],
                text: Some(c3),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(4, 0)],
                fill: Some(Fill::new(c4, 1.0f64.to_bits(), |s, _| s)),
                frame: Some(c4),
                width: 1,
                ..Default::default()
            },
        ];
        let make_cf = |vis: Vec<Layer>| CellFrameStyle {
            cell_stroke: frame_stroke,
            cell_fill: Some(frame_fill.clone()),
            ext_stroke: [180, 83, 9],
            ext_fill: None,
            dash: Vec::new(),
            visible_layers: vis,
        };

        fixture(vec![cell(b"LF", leaf), cell(b"MD", mid), cell(b"TP", top)], |ctx| {
            let direct = DirectLayerEngine;
            let cached = CachedProgressiveEngine::default();
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };

            let render = |token: u64,
                          max_depth: Option<u32>,
                          filter: ObjectFilter,
                          custom_passes: Vec<ResolvedPass>,
                          cell_frames: Option<CellFrameStyle>| {
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth,
                    generation: "unified-depth".into(),
                    token,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: [0, 0, 64, 64],
                    ks: 1,
                    precision_px: 0,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: filter,
                    style: StyleSnapshot {
                        background: bg,
                        passes: custom_passes,
                        draw_text_origins: filter.text,
                        style_revision: token,
                        cell_frames,
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = (p.rect_rel_px[1] * 64) as usize;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(cached_px, ref_px, "Mode B != Reference token={token}");
                assert_eq!(direct_px, ref_px, "Mode A != Reference token={token}");
                cached_px
            };

            let all_layers = vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0)];
            let c1_px = [c1[0], c1[1], c1[2], 255];
            let c2_px = [c2[0], c2[1], c2[2], 255];
            let c3_px = [c3[0], c3[1], c3[2], 255];
            let c4_px = [c4[0], c4[1], c4[2], 255];
            let fs_px = [frame_stroke[0], frame_stroke[1], frame_stroke[2], 255];
            let ff_px = frame_fill.over(bg_px);

            // depth = 0: ONLY root frame outline + 8% fill, zero L1/L2/L4 shapes, zero MD/LF frames.
            let d0 = render(
                1,
                Some(0),
                ObjectFilter::default(),
                passes.clone(),
                Some(make_cf(all_layers.clone())),
            );
            assert!(!d0.contains(&c1_px), "depth=0 must not draw root L1 shape");
            assert!(
                !d0.contains(&c2_px) && !d0.contains(&c4_px),
                "depth=0 must not draw subcell shapes"
            );
            assert!(
                d0.contains(&fs_px) && d0.contains(&ff_px),
                "depth=0 must draw root solid frame + 8% fill"
            );

            // depth = 1: root L1 shape + MD frame; NEVER draws MD L2 fill or LF frame at (28..44, 28..44).
            let d1 = render(
                2,
                Some(1),
                ObjectFilter::default(),
                passes.clone(),
                Some(make_cf(all_layers.clone())),
            );
            assert!(d1.contains(&c1_px), "depth=1 must draw root L1 shape");
            assert!(
                !d1.contains(&c2_px) && !d1.contains(&c4_px),
                "depth=1 must not expand MD or LF"
            );
            assert_eq!(
                d1[28 * 64 + 36],
                ff_px,
                "depth=1 must NEVER draw depth-2 LF frame inside MD"
            );
            assert!(
                d1[16 * 64 + 16] == fs_px || d1[16 * 64 + 17] == fs_px,
                "depth=1 must draw MD frame border"
            );

            // depth = 2: root L1 + MD L2 + LF frame!
            let d2 = render(
                3,
                Some(2),
                ObjectFilter::default(),
                passes.clone(),
                Some(make_cf(all_layers.clone())),
            );
            assert!(d2.contains(&c1_px) && d2.contains(&c2_px), "depth=2 must expand root and MD");
            assert!(!d2.contains(&c4_px), "depth=2 must not expand LF");
            assert!(
                d2[28 * 64 + 28] == fs_px || d2[28 * 64 + 29] == fs_px,
                "depth=2 must draw LF frame border"
            );

            // Empty GDS passes (shapes=false, text=false) + cells=Frame still draws MD frame via dedicated channel.
            let frame_only = render(
                4,
                None,
                ObjectFilter {
                    shapes: false,
                    text: false,
                    pins: false,
                    cells: CellDisplay::Frame,
                    ..Default::default()
                },
                vec![],
                Some(make_cf(vec![Layer(2, 0)])),
            );
            assert!(frame_only.contains(&fs_px) && frame_only.contains(&ff_px));
            assert!(!frame_only.contains(&c1_px) && !frame_only.contains(&c2_px));

            // Toggling visible layers in Mode B cache invalidates cached frame_masks cleanly.
            let frame_hidden_layer = render(
                5,
                None,
                ObjectFilter {
                    shapes: false,
                    text: false,
                    pins: false,
                    cells: CellDisplay::Frame,
                    ..Default::default()
                },
                vec![],
                Some(make_cf(vec![Layer(1, 0)])), // MD has only L2 & L4, not L1 -> no frame!
            );
            assert!(
                frame_hidden_layer.iter().all(|&p| p == bg_px),
                "hiding MD's layers must drop cached frame mask"
            );

            // Standalone GDS shapes=false, text=true: pins follows shapes=false -> renders ONLY L3 text origin!
            let text_only = render(
                6,
                None,
                ObjectFilter { shapes: false, text: true, pins: true, ..Default::default() },
                passes,
                None,
            );
            assert!(
                !text_only.contains(&c1_px)
                    && !text_only.contains(&c2_px)
                    && !text_only.contains(&c4_px)
            );
            assert!(
                text_only.contains(&c3_px),
                "text-only standalone GDS must keep L3 text origin"
            );
        });
    }

    #[test]
    fn subpixel_folding_survives_hide_text_and_respects_text_bearing_cells() {
        let no_text = rect(1, 0, 0, 4, 4);
        let has_text = [rect(1, 0, 0, 4, 4), text_rec(2, 2, 2)].concat();
        let top = [sref(b"NT", 10, 10), sref(b"HT", 30, 30)].concat();

        let bg = [10, 12, 16];
        let c1 = [200, 50, 50];
        let c2 = [50, 220, 100];
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new(c1, 1.0f64.to_bits(), |s, _| s)),
                frame: Some(c1),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                text: Some(c2),
                width: 1,
                ..Default::default()
            },
        ];

        fixture(vec![cell(b"NT", no_text), cell(b"HT", has_text), cell(b"TP", top)], |ctx| {
            let direct = DirectLayerEngine;
            let cached = CachedProgressiveEngine::default();
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };

            let q = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "fold-no-text".into(),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 1, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [0, 0, 64, 64],
                ks: 1,
                precision_px: crate::planner::FILL_8, // fold_px = 8 >= 4px cell
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Cached,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter { text: false, ..Default::default() },
                style: StyleSnapshot {
                    background: bg,
                    passes,
                    draw_text_origins: false,
                    style_revision: 1,
                    cell_frames: None,
                    ..Default::default()
                },
            };
            let (ref_px, ref_sum) = image(ctx, &q, None);
            let (cached_px, cached_sum) = image(ctx, &q, Some(&cached));
            let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
            let direct_sum = direct
                .render(ctx, &q, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let base = (p.rect_rel_px[1] * 64) as usize;
                        direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                            .copy_from_slice(p.rgba);
                    }
                })
                .unwrap();
            let direct_px = direct_buf.into_inner().unwrap();
            assert_eq!(cached_px, ref_px, "Mode B != Reference when hiding text with fold_px");
            assert_eq!(direct_px, ref_px, "Mode A != Reference when hiding text with fold_px");
            assert!(
                ref_sum.folded_count > 0
                    && cached_sum.folded_count > 0
                    && direct_sum.folded_count > 0,
                "non-text subpixel cell NT must keep folding when text=false (ref={}, cached={}, direct={})",
                ref_sum.folded_count,
                cached_sum.folded_count,
                direct_sum.folded_count
            );
            assert!(
                !cached_px.contains(&[c2[0], c2[1], c2[2], 255]),
                "text origin must be omitted when text=false"
            );
        });
    }

    #[test]
    fn large_frame_array_collapse_and_clip_parity_across_band_seams() {
        use laylark_view::query::CellDisplay;

        let unit = rect(1, 0, 0, 1, 1);
        let big = rect(2, 0, 0, 8, 8);
        // Dense 256x256 unit array (straddles y=64 seam, collapses in O(1))
        // + sparse 16x16 big array (pitch=12px > member+2px, clips & draws individual frames across y=64 seam).
        let top = [aref(b"UN", 256, 256, 4, 4, 1, 1), aref(b"BG", 16, 16, 68, 4, 12, 12)].concat();

        let bg = [14, 18, 24];
        let frame_stroke = [8, 121, 98];
        let frame_fill = Fill::new(frame_stroke, 0.08f64.to_bits(), |s, d| {
            (0.08 * f64::from(s) + 0.92 * f64::from(d)).round() as u8
        });
        let cf = CellFrameStyle {
            cell_stroke: frame_stroke,
            cell_fill: Some(frame_fill),
            ext_stroke: [180, 83, 9],
            ext_fill: None,
            dash: Vec::new(),
            visible_layers: vec![Layer(1, 0), Layer(2, 0)],
        };
        let passes = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(Fill::new([200, 40, 40], 1.0f64.to_bits(), |s, _| s)),
                width: 1,
                ..Default::default()
            },
            ResolvedPass {
                layers: vec![Layer(2, 0)],
                fill: Some(Fill::new([40, 180, 220], 1.0f64.to_bits(), |s, _| s)),
                width: 1,
                ..Default::default()
            },
        ];

        fixture(vec![cell(b"UN", unit), cell(b"BG", big), cell(b"TP", top)], |ctx| {
            let direct = DirectLayerEngine;
            let cached = CachedProgressiveEngine::default();
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };

            for (token, max_depth, cells) in
                [(1u64, Some(1), CellDisplay::Full), (2u64, None, CellDisplay::Frame)]
            {
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth,
                    generation: "array-seam".into(),
                    token,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [-11, -13],
                    rect_rel_px: [0, 0, 128, 128],
                    ks: 1,
                    precision_px: crate::planner::FILL_8,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter { cells, ..Default::default() },
                    style: StyleSnapshot {
                        background: bg,
                        passes: passes.clone(),
                        draw_text_origins: false,
                        style_revision: token,
                        cell_frames: Some(cf.clone()),
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = (p.rect_rel_px[1] * 128) as usize;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(cached_px, ref_px, "Mode B != Reference across y=64 seam token={token}");
                assert_eq!(direct_px, ref_px, "Mode A != Reference across y=64 seam token={token}");
                assert!(cached_px.contains(&[
                    frame_stroke[0],
                    frame_stroke[1],
                    frame_stroke[2],
                    255
                ]));
            }
        });
    }

    #[test]
    fn shared_leaves_hits_and_sparse_threshold_match_direct_and_reference() {
        // Leaf cell mixing rects, keyhole polygon, bent PATH, and TEXT across layers
        // repeated in an AREF across multiple 64-row stripes so SharedLeaves is exercised
        // across coarse/detail passes (filter.split.is_some()) and across stripes.
        let mut leaf = rect(1, 0, 0, 24, 24);
        leaf.extend(rect(1, 4, 4, 6, 6)); // tiny sub-split rect deferred to detail pass
        leaf.extend(shape(
            8,
            2,
            &[0, 0, 20, 0, 20, 20, 0, 20, 0, 0, 6, 6, 6, 14, 14, 14, 14, 6, 6, 6, 0, 0],
        ));
        leaf.extend(shape(9, 3, &[2, 10, 18, 10, 18, 22]));
        leaf.extend(shape(12, 4, &[10, 10]));
        let mut top = Vec::new();
        // 8x5 array spanning >128 px vertically (multiple stripes) and >1024 px horizontally
        top.extend(aref(b"LF", 8, 5, 0, 0, 140, 40));

        let passes: Vec<ResolvedPass> = (1u16..=4)
            .map(|l| ResolvedPass {
                layers: vec![Layer(l, 0)],
                fill: Some(Fill::new(
                    [(l * 45) as u8, (l * 70) as u8, 200],
                    0x3fe0_0000_0000_0000,
                    |s, d| ((u16::from(s) + u16::from(d)) / 2) as u8,
                )),
                frame: Some([(l * 50) as u8, 220, (l * 35) as u8]),
                text: Some([250, 240, 120]),
                width: 1,
                ..Default::default()
            })
            .collect();

        fixture(vec![cell(b"LF", leaf), cell(b"TP", top)], |ctx| {
            let direct = DirectLayerEngine;
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }; 2];
            ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 1, den: 1 };

            // Test p=0, p=1, p=2, p=254 (FILL_8) across both narrow (dense) and 1080p-class sparse (>=1024px) rects.
            let cases = [
                (0u8, [0, 0, 192, 192]),
                (1u8, [0, 0, 192, 192]),
                (2u8, [0, 0, 192, 192]),
                (crate::planner::FILL_8, [0, 0, 1152, 192]),
            ];
            for (i, &(precision_px, rect_rel_px)) in cases.iter().enumerate() {
                let cached = CachedProgressiveEngine::default();
                let w = (rect_rel_px[2] - rect_rel_px[0]) as usize;
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: "leaves-parity".into(),
                    token: i as u64 + 1,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 1, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px,
                    ks: 1,
                    precision_px,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: [15, 20, 28],
                        passes: passes.clone(),
                        draw_text_origins: true,
                        style_revision: i as u64 + 1,
                        cell_frames: None,
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let (cached_px, _) = image(ctx, &q, Some(&cached));
                let direct_buf = Mutex::new(vec![[0; 4]; count(rect_rel_px)]);
                direct
                    .render(ctx, &q, &|p| {
                        if p.complete && !p.rgba.is_empty() {
                            let base = ((p.rect_rel_px[1] - rect_rel_px[1]) as usize) * w;
                            direct_buf.lock().unwrap()[base..base + p.rgba.len()]
                                .copy_from_slice(p.rgba);
                        }
                    })
                    .unwrap();
                let direct_px = direct_buf.into_inner().unwrap();
                assert_eq!(
                    cached_px, ref_px,
                    "Cached != Reference for p={precision_px} rect={rect_rel_px:?}"
                );
                assert_eq!(
                    direct_px, ref_px,
                    "Direct != Reference for p={precision_px} rect={rect_rel_px:?}"
                );
                assert!(
                    cached.last_leaf_hits.load(Ordering::Relaxed) > 0,
                    "SharedLeaves must record hits for repeated leaf page at p={precision_px}"
                );
            }
        });

        // Verify negative `None` entries in `SharedLeaves` are budgeted and FIFO-evicted.
        let leaves = SharedLeaves::new(laylark_raster::rgba_direct::LEAF_SHARDS * 65_536);
        for i in 0..20_000u32 {
            let p = Page {
                node: 0,
                segment: Hash([0u8; 32]),
                page_hash: Hash([0u8; 32]),
                page: i,
                transform: Orientation::default(),
                offset: [0, 0],
            };
            leaves.insert(p, None);
        }
        for (bytes, entries_len, order_len) in leaves.shard_accounting() {
            assert!(bytes <= leaves.per_shard_cap(), "negative cache exceeded per_shard_cap");
            assert_eq!(entries_len, order_len);
        }
    }

    #[test]
    #[ignore = "synthetic multi-level large-array perf benchmark; run with --release -- --ignored --nocapture"]
    fn bench_synthetic_multilevel_large_array_filters_and_depths() {
        let mut leaf = Vec::new();
        for l in 1u8..=8 {
            leaf.extend(rect(
                l,
                i32::from(l) * 2,
                i32::from(l) * 2,
                i32::from(l) * 2 + 12,
                i32::from(l) * 2 + 12,
            ));
        }
        let mac = [rect(9, 0, 0, 120, 120), aref(b"LF", 4, 4, 0, 0, 30, 30)].concat();
        let blk = [
            rect(10, 0, 0, 8000, 8000),
            text_rec(11, 400, 400),
            aref(b"MC", 64, 64, 0, 0, 125, 125),
        ]
        .concat();
        let mut top = vec![];
        for l in 12u8..=24 {
            top.extend(rect(l, 0, i32::from(l) * 1000, 32000, i32::from(l) * 1000 + 200));
            top.extend(text_rec(l, 1000, i32::from(l) * 1000 + 50));
        }
        top.extend(aref(b"BK", 4, 4, 0, 0, 8200, 8200));
        top.extend(aref(b"LF", 128, 128, 0, 0, 250, 250));

        let passes: Vec<ResolvedPass> = (1u16..=24)
            .map(|l| ResolvedPass {
                layers: vec![Layer(l, 0)],
                fill: Some(Fill::new(
                    [(l * 9) as u8, (l * 17) as u8, 180],
                    0x3fe0_0000_0000_0000,
                    |s, d| ((u16::from(s) + u16::from(d)) / 2) as u8,
                )),
                frame: Some([(l * 9) as u8, (l * 17) as u8, 220]),
                text: Some([250, 250, 250]),
                width: 1,
                ..Default::default()
            })
            .collect();
        let cf = CellFrameStyle {
            cell_stroke: [8, 121, 98],
            cell_fill: Some(Fill::new([8, 121, 98], 0.08f64.to_bits(), |s, d| {
                (0.08 * f64::from(s) + 0.92 * f64::from(d)).round() as u8
            })),
            ext_stroke: [180, 83, 9],
            ext_fill: None,
            dash: Vec::new(),
            visible_layers: (1u16..=24).map(|l| Layer(l, 0)).collect(),
        };

        fixture(
            vec![cell(b"LF", leaf), cell(b"MC", mac), cell(b"BK", blk), cell(b"TP", top)],
            |ctx| {
                ctx.batch.view.grid.center = [Ratio { num: 16400, den: 1 }; 2];
                ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 32, den: 1 };
                ctx.batch.view.grid.dpr = Ratio { num: 1, den: 1 };
                let cases = [
                    ("Full", None, ObjectFilter::default(), None),
                    ("Hide Text", None, ObjectFilter { text: false, ..Default::default() }, None),
                    (
                        "Hide Shapes",
                        None,
                        ObjectFilter { shapes: false, ..Default::default() },
                        None,
                    ),
                    ("Depth 1", Some(1), ObjectFilter::default(), Some(cf.clone())),
                    ("Depth 2", Some(2), ObjectFilter::default(), Some(cf.clone())),
                ];
                for (name, max_depth, filter, cell_frames) in cases {
                    let q = RgbaRenderRequest {
                        root: None,
                        max_depth,
                        generation: "bench".into(),
                        token: 1,
                        attempt: 1,
                        dbu_per_px: Ratio { num: 32, den: 1 },
                        anchor_dbu: [16400, 16400],
                        anchor_world_px: [512, 512],
                        rect_rel_px: [-512, -384, 512, 384],
                        ks: 1,
                        precision_px: crate::planner::FILL_8,
                        stage: RgbaStage::Center,
                        engine_mode: EngineMode::Cached,
                        exact_strict: false,
                        viewport_override: None,
                        object_filter: filter,
                        style: StyleSnapshot {
                            background: [12, 16, 22],
                            passes: passes.clone(),
                            draw_text_origins: filter.text,
                            style_revision: 1,
                            cell_frames,
                            ..Default::default()
                        },
                    };
                    let direct = DirectLayerEngine;
                    let t0 = Instant::now();
                    let ds = direct.render(ctx, &q, &|_| {}).unwrap();
                    let direct_ms = t0.elapsed().as_secs_f64() * 1000.0;

                    let cached = CachedProgressiveEngine::default();
                    let t1 = Instant::now();
                    let cs = cached.render(ctx, &q, &|_| {}).unwrap();
                    let cached_ms = t1.elapsed().as_secs_f64() * 1000.0;

                    eprintln!(
                        "BENCH {:<12} | ModeA: {:7.2} ms (folded={:<6}) | ModeB: {:7.2} ms (folded={:<6})",
                        name, direct_ms, ds.folded_count, cached_ms, cs.folded_count
                    );
                }
            },
        );
    }

    #[test]
    fn spatial_page_direct_shared_leaves_and_1a_bands_match_reference() {
        // 1. Medium 10-layer subcell (~2,000 elements, <= 64 KiB, 200 rects/layer < SPATIAL_MIN_RECTS)
        //    instanced 64 times across D4 orientations -> tests upgraded Direct SharedLeaves & Cached SharedLeaves.
        let mut sub_body = Vec::new();
        for l in 1u8..=10 {
            for k in 0..200i32 {
                let x0 = (k % 20) * 12 + i32::from(l);
                let y0 = (k / 20) * 12 + i32::from(l);
                sub_body.extend(rect(l, x0, y0, x0 + 8, y0 + 8));
            }
        }
        // 2. Top cell: 6,000+ flat dummy rects on layer 11 spanning full Y + giant overflow rails
        //    + TEXT on layer 11 (tests SpatialPage) + complex polygon on layer 12 (mixed page)
        //    + 8x8 instances of SUB with varied D4 orientations.
        let mut top_body = Vec::new();
        for gy in 0..80i32 {
            for gx in 0..80i32 {
                let x0 = gx * 400 + (gy % 3) * 20;
                let y0 = gy * 400 + (gx % 5) * 20;
                top_body.extend(rect(11, x0, y0, x0 + 180, y0 + 160));
            }
        }
        for i in 0..4i32 {
            let y = i * 8000 + 100;
            top_body.extend(rect(11, 0, y, 32_000, y + 120));
            top_body.extend(shape(12, 11, &[16_000, y + 60]));
        }
        top_body.extend(shape(
            8,
            12,
            &[100, 100, 1200, 100, 1200, 500, 500, 500, 500, 1200, 100, 1200, 100, 100],
        ));
        let angles: [Option<[u8; 8]>; 4] = [
            None,
            Some([0x42, 0x5a, 0, 0, 0, 0, 0, 0]),    // 90 deg
            Some([0x42, 0xb4, 0, 0, 0, 0, 0, 0]),    // 180 deg
            Some([0x43, 0x10, 0xe0, 0, 0, 0, 0, 0]), // 270 deg
        ];
        for iy in 0..8i32 {
            for ix in 0..8i32 {
                let mut s = [rec(10, 0, &[]), rec(18, 6, b"SUB\0")].concat();
                let mirror = ((ix + iy) & 1) != 0;
                let ang = angles[(ix as usize + iy as usize * 3) % 4];
                if mirror || ang.is_some() {
                    let flags: u16 = if mirror { 0x8000 } else { 0 };
                    s.extend(rec(26, 1, &flags.to_be_bytes()));
                    if let Some(a) = ang {
                        s.extend(rec(28, 5, &a));
                    }
                }
                s.extend(xy(&[ix * 4000 + 200, iy * 4000 + 200]));
                s.extend(rec(17, 0, &[]));
                top_body.extend(s);
            }
        }

        let passes: Vec<ResolvedPass> = (1u16..=12).map(pass).collect();
        fixture(vec![cell(b"SUB\0", sub_body), cell(b"TOP\0", top_body)], |ctx| {
            // 1A: 1024-wide viewport with worker_bytes >= 64 MiB exercises rows=2 (3 bands)
            // and rows=3 (6 bands) band merging at workers=2 (`2 * 128 MiB - 128 MiB mask = 64 MiB/worker`).
            ctx.workers = 2;
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));

            let cases = [
                (
                    "overview_exact",
                    true,
                    0u8,
                    Ratio { num: 120, den: 1 },
                    [16_000, 16_000],
                    [-160, -160, 160, 160],
                    None,
                ),
                (
                    "overview_fine",
                    false,
                    1u8,
                    Ratio { num: 120, den: 1 },
                    [16_000, 16_000],
                    [-160, -160, 160, 160],
                    Some(1usize),
                ),
                (
                    "overview_hd",
                    false,
                    crate::planner::FILL_8,
                    Ratio { num: 120, den: 1 },
                    [16_000, 16_000],
                    [-160, -160, 160, 160],
                    Some(1usize),
                ),
                (
                    "overview_light",
                    false,
                    16u8,
                    Ratio { num: 120, den: 1 },
                    [16_000, 16_000],
                    [-160, -160, 160, 160],
                    Some(1usize),
                ),
                (
                    "overview_minimal",
                    false,
                    64u8,
                    Ratio { num: 120, den: 1 },
                    [16_000, 16_000],
                    [-160, -160, 160, 160],
                    Some(1usize),
                ),
                (
                    "deep_zoom_2pct_hd",
                    false,
                    crate::planner::FILL_8,
                    Ratio { num: 4, den: 1 },
                    [4400, 4400],
                    [-128, -128, 128, 128],
                    Some(1usize),
                ),
                (
                    "wide_1a_rows2_hd",
                    false,
                    crate::planner::FILL_8,
                    Ratio { num: 40, den: 1 },
                    [16_000, 16_000],
                    [-512, -96, 512, 96],
                    Some(2usize),
                ),
                (
                    "wide_1a_rows3_hd",
                    false,
                    crate::planner::FILL_8,
                    Ratio { num: 40, den: 1 },
                    [16_000, 16_000],
                    [-512, -192, 512, 192],
                    Some(3usize),
                ),
            ];
            let mut saw_direct_leaf_hits = false;
            let mut saw_cached_leaf_hits = false;
            for (
                name,
                exact_strict,
                precision_px,
                dbu_per_px,
                anchor_dbu,
                rect_rel_px,
                expected_rows,
            ) in cases
            {
                ctx.batch.view.grid.center =
                    [Ratio { num: anchor_dbu[0], den: 1 }, Ratio { num: anchor_dbu[1], den: 1 }];
                ctx.batch.view.grid.dbu_per_pixel = dbu_per_px;
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: name.into(),
                    token: 1,
                    attempt: 1,
                    dbu_per_px,
                    anchor_dbu,
                    anchor_world_px: [0, 0],
                    rect_rel_px,
                    ks: 1,
                    precision_px,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: [7, 4, 3],
                        passes: passes.clone(),
                        draw_text_origins: true,
                        ..Default::default()
                    },
                };
                let (ref_px, _) = image(ctx, &q, None);
                let direct_px = {
                    let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                    let [x, y, r, _] = q.rect_rel_px;
                    let w = (r - x) as usize;
                    DirectLayerEngine
                        .render(ctx, &q, &|p| {
                            if p.rgba.is_empty() {
                                return;
                            }
                            let [a, b, c, d] = p.rect_rel_px;
                            let bw = (c - a) as usize;
                            let bh = (d - b) as usize;
                            let mut dst = pixels.lock().unwrap();
                            for row in 0..bh {
                                let src = &p.rgba[row * bw..(row + 1) * bw];
                                let off = (b - y) as usize * w + row * w + (a - x) as usize;
                                dst[off..off + bw].copy_from_slice(src);
                            }
                        })
                        .unwrap();
                    pixels.into_inner().unwrap()
                };
                if super::rgba_direct::LAST_DIRECT_LEAF_HITS.load(Ordering::Relaxed) > 0 {
                    saw_direct_leaf_hits = true;
                }
                assert_eq!(direct_px, ref_px, "Direct vs Reference mismatch on {name}");
                if !exact_strict {
                    let cached = CachedProgressiveEngine::default();
                    let (cached_px, _) = image(ctx, &q, Some(&cached));
                    if cached.last_leaf_hits.load(Ordering::Relaxed) > 0 {
                        saw_cached_leaf_hits = true;
                    }
                    if let Some(rows) = expected_rows {
                        assert_eq!(
                            cached.last_stripe_rows.load(Ordering::Relaxed),
                            rows,
                            "expected 1A stripe rows={rows} on {name}"
                        );
                    }
                    assert_eq!(cached_px, ref_px, "Cached vs Reference mismatch on {name}");
                }
                assert!(
                    ctx.batch.cache.entries.used_bytes() <= ctx.batch.cache.entries.cap,
                    "PageCache entries exceeded cap after {name}"
                );
            }
            assert!(
                saw_direct_leaf_hits,
                "upgraded Direct SharedLeaves must hit on 2,000-element multi-instance subcell"
            );
            assert!(
                saw_cached_leaf_hits,
                "Cached SharedLeaves must hit on 2,000-element multi-instance subcell"
            );
        });
    }

    #[test]
    fn cross_segment_identical_w16_page_bytes_preserve_layer_parity() {
        // Verify SharedLeaves low-cap / zero-cap budget bounds directly.
        assert_eq!(SharedLeaves::new(0).total_cap(), 0);
        assert_eq!(SharedLeaves::for_budget(512 << 10).total_cap(), 0);
        assert_eq!(SharedLeaves::new(256 << 10).total_cap(), 256 << 10);
        assert_eq!(SharedLeaves::for_budget(4 << 20).total_cap(), 256 << 10);

        // Two pairs of cells whose W16 page bytes are 100% identical (identical local
        // geometry and identical local layer dictionary indices 0 / 1) but whose segments
        // map those local indices to swapped or distinct physical layers:
        // - SWAP_A: [L1, L2] vs SWAP_B: [L2, L1] (each >= 256 rects per layer -> SpatialPage)
        // - SING_A: [L3]     vs SING_B: [L4]     (each >= 256 rects -> SpatialPage)
        let mut swap_a = Vec::new();
        let mut swap_b = Vec::new();
        for k in 0..300i32 {
            let x0 = (k % 20) * 60;
            let y0 = (k / 20) * 60;
            swap_a.extend(rect(1, x0, y0, x0 + 40, y0 + 40));
            swap_b.extend(rect(2, x0, y0, x0 + 40, y0 + 40));
        }
        for k in 0..300i32 {
            let x0 = 1500 + (k % 20) * 60;
            let y0 = (k / 20) * 60;
            swap_a.extend(rect(2, x0, y0, x0 + 40, y0 + 40));
            swap_b.extend(rect(1, x0, y0, x0 + 40, y0 + 40));
        }

        let mut sing_a = Vec::new();
        let mut sing_b = Vec::new();
        for k in 0..300i32 {
            let x0 = (k % 20) * 60;
            let y0 = (k / 20) * 60;
            sing_a.extend(rect(3, x0, y0, x0 + 40, y0 + 40));
            sing_b.extend(rect(4, x0, y0, x0 + 40, y0 + 40));
        }

        let sref = |name: &[u8], ox: i32, oy: i32| {
            [rec(10, 0, &[]), rec(18, 6, name), xy(&[ox, oy]), rec(17, 0, &[])].concat()
        };
        let mut top_body = Vec::new();
        top_body.extend(sref(b"SWPA", 0, 0));
        top_body.extend(sref(b"SWPB", 0, 1600));
        top_body.extend(sref(b"SNGA", 3200, 0));
        top_body.extend(sref(b"SNGB", 3200, 1600));

        let color_pass = |layer: u16, rgb: [u8; 3]| ResolvedPass {
            layers: vec![Layer(layer, 0)],
            fill: Some(Fill::new(rgb, 1.0f64.to_bits(), |s, _| s)),
            frame: Some(rgb),
            text: None,
            width: 1,
            ..Default::default()
        };
        let passes = vec![
            color_pass(1, [220, 40, 40]),
            color_pass(2, [40, 220, 40]),
            color_pass(3, [40, 40, 220]),
            color_pass(4, [220, 200, 40]),
        ];

        fixture(
            vec![
                cell(b"SWPA", swap_a),
                cell(b"SWPB", swap_b),
                cell(b"SNGA", sing_a),
                cell(b"SNGB", sing_b),
                cell(b"TOP\0", top_body),
            ],
            |ctx| {
                // Verify we genuinely constructed colliding W16 page hashes across distinct segments.
                let mut by_page_hash: BTreeMap<Hash, Vec<(Hash, Vec<Layer>)>> = BTreeMap::new();
                for (&seg_hash, seg) in &ctx.scene.segments {
                    for entry in seg.directory() {
                        by_page_hash
                            .entry(entry.hash)
                            .or_default()
                            .push((seg_hash, seg.layers().to_vec()));
                    }
                }
                let colliding_groups: Vec<_> = by_page_hash
                    .values()
                    .filter(|group| group.len() >= 2 && group.iter().any(|(h, _)| *h != group[0].0))
                    .collect();
                assert!(
                    !colliding_groups.is_empty(),
                    "expected >= 1 colliding W16 page hash across distinct segments"
                );
                let has_distinct_single_pair = colliding_groups.iter().any(|g| {
                    g.iter().any(|(_, ls)| ls == &[Layer(3, 0)])
                        && g.iter().any(|(_, ls)| ls == &[Layer(4, 0)])
                });
                assert!(
                    has_distinct_single_pair,
                    "expected [L3] and [L4] segments to share identical W16 page hash"
                );

                ctx.workers = 2;
                ctx.batch.limit = 64 << 20;
                ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
                ctx.batch.view.grid.center =
                    [Ratio { num: 2400, den: 1 }, Ratio { num: 1400, den: 1 }];
                ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 25, den: 1 };

                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: "cross_seg".into(),
                    token: 1,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 25, den: 1 },
                    anchor_dbu: [2400, 1400],
                    anchor_world_px: [0, 0],
                    rect_rel_px: [-128, -128, 128, 128],
                    ks: 1,
                    precision_px: 1,
                    stage: RgbaStage::Center,
                    engine_mode: EngineMode::Cached,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: [7, 4, 3],
                        passes: passes.clone(),
                        draw_text_origins: false,
                        ..Default::default()
                    },
                };

                let (ref_px, _) = image(ctx, &q, None);
                let direct_px = {
                    let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                    let [x, y, r, _] = q.rect_rel_px;
                    let w = (r - x) as usize;
                    DirectLayerEngine
                        .render(ctx, &q, &|p| {
                            if p.rgba.is_empty() {
                                return;
                            }
                            let [a, b, c, d] = p.rect_rel_px;
                            let bw = (c - a) as usize;
                            let bh = (d - b) as usize;
                            let mut dst = pixels.lock().unwrap();
                            for row in 0..bh {
                                let src = &p.rgba[row * bw..(row + 1) * bw];
                                let off = (b - y) as usize * w + row * w + (a - x) as usize;
                                dst[off..off + bw].copy_from_slice(src);
                            }
                        })
                        .unwrap();
                    pixels.into_inner().unwrap()
                };
                let cached = CachedProgressiveEngine::default();
                let (cached_px, _) = image(ctx, &q, Some(&cached));

                assert_eq!(
                    direct_px, ref_px,
                    "Direct vs Reference mismatch on colliding W16 pages"
                );
                assert_eq!(
                    cached_px, ref_px,
                    "Cached vs Reference mismatch on colliding W16 pages"
                );
                // Every distinct layer color must actually appear in the rendered image.
                for rgb in [[220, 40, 40], [40, 220, 40], [40, 40, 220], [220, 200, 40]] {
                    assert!(
                        ref_px.iter().any(|p| p[0..3] == rgb),
                        "expected layer color {rgb:?} to appear in rendered output"
                    );
                }
                // Confirm SpatialPages were cached independently per (seg_hash, page_hash).
                assert!(
                    ctx.batch.cache.entries.used_bytes() <= ctx.batch.cache.entries.cap,
                    "PageCache entries exceeded cap"
                );
            },
        );
    }

    #[test]
    fn spatial_page_bypasses_when_provenance_pin_filter_active() {
        let dir = std::env::temp_dir().join(format!(
            "laylark-spatial-prov-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("main.lyk");
        fs::write(
            &entry,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="top", tech=T)
def top():
    for i in range(300):
        x = (i % 20) * 10
        y = (i // 20) * 10
        place(box((x, y), (x + 6, y + 6)), layer=M1)
    place(pin("OUT", layer=M1, shape=box((50, 50), (70, 70)), label_pos=(60, 60)))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
        )
        .unwrap();
        let b = Budget::new(Usage { limit: 128 << 20, ..Default::default() }, None).unwrap();
        let mut design = crate::Design::new(&b, entry).unwrap();
        let engines = RgbaEngines::default();
        let cancel = AtomicBool::new(false);
        let style = StyleSnapshot {
            background: [7, 4, 3],
            passes: vec![pass(1)],
            draw_text_origins: true,
            ..Default::default()
        };
        let mut results = Vec::new();
        for filter in [
            ObjectFilter { shapes: true, pins: false, text: true, ..Default::default() },
            ObjectFilter { shapes: false, pins: true, text: false, ..Default::default() },
        ] {
            let mut q = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "prov".into(),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 2000, den: 1 },
                anchor_dbu: [100_000, 75_000],
                anchor_world_px: [0, 0],
                rect_rel_px: [-64, -64, 64, 64],
                ks: 1,
                precision_px: 1,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Direct,
                exact_strict: false,
                viewport_override: None,
                object_filter: filter,
                style: style.clone(),
            };
            let mut run_mode = |design: &mut crate::Design<'_>, mode: EngineMode| -> Vec<Pixel> {
                q.engine_mode = mode;
                let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                let [x, y, r, _] = q.rect_rel_px;
                let w = (r - x) as usize;
                design
                    .render_rgba(&engines, &q, 64 << 20, 2, &cancel, &|p| {
                        if p.rgba.is_empty() {
                            return;
                        }
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = pixels.lock().unwrap();
                        for row in 0..bh {
                            let src = &p.rgba[row * bw..(row + 1) * bw];
                            let off = (b - y) as usize * w + row * w + (a - x) as usize;
                            dst[off..off + bw].copy_from_slice(src);
                        }
                    })
                    .unwrap();
                pixels.into_inner().unwrap()
            };
            let direct = run_mode(&mut design, EngineMode::Direct);
            let cached = run_mode(&mut design, EngineMode::Cached);
            assert_eq!(direct, cached, "provenance filter {filter:?} must match Direct == Cached");
            assert!(
                direct.iter().any(|&px| px != [7, 4, 3, 128]),
                "expected visible filtered geometry for {filter:?}"
            );
            results.push(direct);
        }
        assert_ne!(
            results[0], results[1],
            "shapes-only and pins-only renders must produce distinct filtered output"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cell_stamp_preview_determinism_d4_seams_and_exact_gate() {
        use super::rgba_direct::LAST_DIRECT_STAMP_HITS;
        use laylark_raster::stamp::SharedStamps;

        // Verify SharedStamps budget guard invariants first.
        assert_eq!(SharedStamps::new(0).total_cap(), 0);
        assert!(!SharedStamps::new(0).enabled());
        assert_eq!(SharedStamps::for_budget(4 << 20, 4 << 20).total_cap(), 0);
        assert_eq!(SharedStamps::for_budget(64 << 20, 2 << 20).total_cap(), 0);
        assert_eq!(SharedStamps::new(256 << 10).total_cap(), 256 << 10);

        // Build a HOT_SUBCELL_10PX-style asymmetric subcell (~600x600 DBU -> 12x12 px at dbu_per_px=50)
        // with 52 mixed shapes (rectangles, non-rect polygons, wide bent paths, text) across 4 layers.
        let mut sub = Vec::new();
        for k in 0..20i32 {
            let x0 = (k % 5) * 110 + 10;
            let y0 = (k / 5) * 135 + 15;
            sub.extend(rect(1, x0, y0, x0 + 85, y0 + 70));
            sub.extend(rect(2, x0 + 20, y0 + 25, x0 + 95, y0 + 105));
        }
        // 4 L-shaped polygons on layer 2 (forces vector polygon path inside stamp).
        for k in 0..4i32 {
            let x0 = k * 140 + 20;
            let y0 = k * 120 + 40;
            sub.extend(shape(
                8,
                2,
                &[
                    x0,
                    y0,
                    x0 + 120,
                    y0,
                    x0 + 120,
                    y0 + 50,
                    x0 + 55,
                    y0 + 50,
                    x0 + 55,
                    y0 + 115,
                    x0,
                    y0 + 115,
                    x0,
                    y0,
                ],
            ));
        }
        // 4 wide Manhattan bent PATHs on layer 3.
        for k in 0..4i32 {
            let y0 = 60 + k * 140;
            sub.extend(
                [
                    rec(9, 0, &[]),
                    rec(13, 2, &[0, 3]),
                    rec(14, 2, &[0, 0]),
                    rec(15, 3, &120i32.to_be_bytes()),
                    xy(&[30, y0, 340, y0, 340, y0 + 70, 560, y0 + 70]),
                    rec(17, 0, &[]),
                ]
                .concat(),
            );
        }
        // 4 TEXT markers on layer 4.
        for k in 0..4i32 {
            sub.extend(shape(12, 4, &[100 + k * 130, 80 + k * 140]));
        }

        // Exact IBM Real8 encodings for 90, 180, 270 degrees.
        let angle_bytes: [Option<[u8; 8]>; 4] = [
            None,
            Some([0x42, 0x5A, 0, 0, 0, 0, 0, 0]),
            Some([0x42, 0xB4, 0, 0, 0, 0, 0, 0]),
            Some([0x43, 0x10, 0xE0, 0, 0, 0, 0, 0]),
        ];
        let sref_d4 = |name: &[u8], d4: usize, ox: i32, oy: i32| {
            let reflect = d4 >= 4;
            let rot = d4 % 4;
            let mut out = Vec::new();
            out.extend(rec(10, 0, &[]));
            out.extend(rec(18, 6, name));
            if reflect || rot != 0 {
                let flags: u16 = if reflect { 0x8000 } else { 0 };
                out.extend(rec(26, 1, &flags.to_be_bytes()));
                if let Some(ab) = angle_bytes[rot] {
                    out.extend(rec(28, 5, &ab));
                }
            }
            out.extend(xy(&[ox, oy]));
            out.extend(rec(17, 0, &[]));
            out
        };

        // 384 instances (48/orient >= 32) across all 8 D4 orientations, straddling y=64 band seam
        // (y=3200 DBU) and all 4 edges of rect_rel_px = [-96, -32, 96, 128] (x=-4800..4800, y=-1600..6400 DBU).
        let mut top = Vec::new();
        for row in 0..24i32 {
            for col in 0..16i32 {
                let idx = (row * 16 + col) as usize;
                let d4 = idx % 8;
                let ox = -4750 + col * 580 + (row % 4) * 13;
                let oy = -1550 + row * 320 + (col % 4) * 17;
                top.extend(sref_d4(b"HOTS", d4, ox, oy));
            }
        }

        let color_pass = |layer: u16, rgb: [u8; 3], alpha: f64| ResolvedPass {
            layers: vec![Layer(layer, 0)],
            fill: Some(Fill::new(rgb, alpha.to_bits(), |s, d| s.midpoint(d))),
            frame: Some(rgb),
            text: if layer == 4 { Some(rgb) } else { None },
            width: 1,
            ..Default::default()
        };
        let passes = vec![
            color_pass(1, [220, 60, 40], 0.5),
            color_pass(2, [40, 200, 80], 0.5),
            color_pass(3, [40, 120, 230], 0.5),
            color_pass(4, [240, 210, 40], 1.0),
        ];

        fixture(vec![cell(b"HOTS", sub), cell(b"TOP\0", top)], |ctx| {
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 50, den: 1 };

            let make_req =
                |precision_px: u8, exact_strict: bool, mode: EngineMode| RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: format!("stamp-p{precision_px}-s{}", u8::from(exact_strict)),
                    token: 1,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 50, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [-11, 7],
                    rect_rel_px: [-96, -32, 96, 128],
                    ks: 1,
                    precision_px,
                    stage: RgbaStage::Center,
                    engine_mode: mode,
                    exact_strict,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: [10, 12, 14],
                        passes: passes.clone(),
                        draw_text_origins: true,
                        style_revision: 1,
                        ..Default::default()
                    },
                };

            let run_direct =
                |ctx: &mut RgbaContext<'_>, q: &RgbaRenderRequest| -> (Vec<Pixel>, u64) {
                    let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                    let [x, y, r, _] = q.rect_rel_px;
                    let w = (r - x) as usize;
                    LAST_DIRECT_STAMP_HITS.store(0, Ordering::Relaxed);
                    DirectLayerEngine
                        .render(ctx, q, &|p| {
                            if p.rgba.is_empty() {
                                return;
                            }
                            let [a, b, c, d] = p.rect_rel_px;
                            let bw = (c - a) as usize;
                            let bh = (d - b) as usize;
                            let mut dst = pixels.lock().unwrap();
                            for row in 0..bh {
                                let src = &p.rgba[row * bw..(row + 1) * bw];
                                let off = (b - y) as usize * w + row * w + (a - x) as usize;
                                dst[off..off + bw].copy_from_slice(src);
                            }
                        })
                        .unwrap();
                    (pixels.into_inner().unwrap(), LAST_DIRECT_STAMP_HITS.load(Ordering::Relaxed))
                };

            // 1. Preview mode (p=2, !exact_strict): 1T == 4T == 8T AND Direct == Cached AND stamp hits > 0.
            let q_preview_cached = make_req(2, false, EngineMode::Cached);
            let q_preview_direct = make_req(2, false, EngineMode::Direct);
            let mut cached_by_w = Vec::new();
            let mut direct_by_w = Vec::new();
            for workers in [1usize, 4, 8] {
                ctx.workers = workers;
                let cached = CachedProgressiveEngine::default();
                let (c_px, _) = image(ctx, &q_preview_cached, Some(&cached));
                assert!(
                    cached.last_stamp_hits.load(Ordering::Relaxed) > 0,
                    "expected Cached CellStamp hits at p=2 workers={workers}"
                );
                let (d_px, d_hits) = run_direct(ctx, &q_preview_direct);
                assert!(d_hits > 0, "expected Direct CellStamp hits at p=2 workers={workers}");
                assert_eq!(
                    d_px, c_px,
                    "Direct != Cached at p=2 preview CellStamp (workers={workers})"
                );
                cached_by_w.push(c_px);
                direct_by_w.push(d_px);
            }
            assert_eq!(cached_by_w[0], cached_by_w[1], "Cached p=2 1T != 4T");
            assert_eq!(cached_by_w[0], cached_by_w[2], "Cached p=2 1T != 8T");
            assert_eq!(direct_by_w[0], direct_by_w[1], "Direct p=2 1T != 4T");
            assert_eq!(direct_by_w[0], direct_by_w[2], "Direct p=2 1T != 8T");

            // 2. Exact (p=0, exact_strict=false/true) and Fine (p=1): CellStamp strictly OFF,
            //    and Cached (for !exact_strict) == Direct == Reference pixel-for-pixel.
            ctx.workers = 4;
            for (p, strict) in [(0u8, false), (0, true), (1, false)] {
                let q_c = make_req(p, strict, EngineMode::Cached);
                let q_d = make_req(p, strict, EngineMode::Direct);
                let (ref_px, _) = image(ctx, &q_c, None);
                let cached = CachedProgressiveEngine::default();
                let (c_px, _) = image(ctx, &q_c, Some(&cached));
                let (d_px, d_hits) = run_direct(ctx, &q_d);
                assert_eq!(
                    cached.last_stamp_hits.load(Ordering::Relaxed),
                    0,
                    "Cached CellStamp MUST be OFF at p={p} strict={strict}"
                );
                assert_eq!(d_hits, 0, "Direct CellStamp MUST be OFF at p={p} strict={strict}");
                assert_eq!(d_px, ref_px, "Direct != Reference at p={p} strict={strict}");
                if !strict {
                    assert_eq!(c_px, ref_px, "Cached != Reference at p={p} strict={strict}");
                }
            }

            // 3. Text-only and pin-only (`!eff_filter.shapes`) MUST keep CellStamp strictly OFF
            //    even at preview precision p=2, matching Reference pixel-for-pixel.
            for (tag, filter) in [
                (
                    "text_only",
                    ObjectFilter { shapes: false, text: true, pins: false, ..Default::default() },
                ),
                (
                    "pin_only",
                    ObjectFilter { shapes: false, text: false, pins: true, ..Default::default() },
                ),
            ] {
                let mut q_c = make_req(2, false, EngineMode::Cached);
                q_c.object_filter = filter;
                q_c.generation = format!("stamp-{tag}");
                let mut q_d = make_req(2, false, EngineMode::Direct);
                q_d.object_filter = filter;
                q_d.generation = format!("stamp-{tag}");
                let (ref_px, _) = image(ctx, &q_c, None);
                let cached = CachedProgressiveEngine::default();
                let (c_px, _) = image(ctx, &q_c, Some(&cached));
                let (d_px, d_hits) = run_direct(ctx, &q_d);
                assert_eq!(
                    cached.last_stamp_hits.load(Ordering::Relaxed),
                    0,
                    "Cached CellStamp MUST be OFF for {tag}"
                );
                assert_eq!(d_hits, 0, "Direct CellStamp MUST be OFF for {tag}");
                assert_eq!(c_px, ref_px, "Cached != Reference for {tag}");
                assert_eq!(d_px, ref_px, "Direct != Reference for {tag}");
            }
        });
    }

    #[test]
    fn cell_stamp_incremental_layer_toggle_and_unified_max_halo_parity() {
        use super::rgba_direct::LAST_DIRECT_STAMP_HITS;

        // Subcell has 20 M1 rects + 20 M2 rects = 40 total elements (>= 32), while M1 alone is 20 (< 32).
        // Because eligibility uses total cell elements independent of visible layer selection,
        // enabling M1 first and then incrementally adding M2 must produce pixel-identical output
        // to a fresh Cached or Direct render with [M1, M2].
        let mut sub = Vec::new();
        for k in 0..20i32 {
            let x0 = (k % 5) * 110 + 15;
            let y0 = (k / 5) * 135 + 15;
            sub.extend(rect(1, x0, y0, x0 + 75, y0 + 65));
            sub.extend(rect(2, x0 + 25, y0 + 30, x0 + 95, y0 + 100));
        }
        let sref = |name: &[u8], ox: i32, oy: i32| {
            [rec(10, 0, &[]), rec(18, 6, name), xy(&[ox, oy]), rec(17, 0, &[])].concat()
        };
        let mut top = Vec::new();
        for row in 0..8i32 {
            for col in 0..10i32 {
                let ox = -3000 + col * 617 + (row % 4) * 11;
                let oy = -1500 + row * 719 + (col % 4) * 19;
                top.extend(sref(b"INCR", ox, oy));
            }
        }

        let p1 = ResolvedPass {
            layers: vec![Layer(1, 0)],
            fill: Some(Fill::new([220, 60, 40], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d))),
            frame: Some([220, 60, 40]),
            width: 1,
            ..Default::default()
        };
        let p2 = ResolvedPass {
            layers: vec![Layer(2, 0)],
            fill: Some(Fill::new([40, 200, 80], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d))),
            frame: Some([40, 200, 80]),
            width: 1,
            ..Default::default()
        };

        fixture(vec![cell(b"INCR", sub), cell(b"TOP\0", top)], |ctx| {
            ctx.workers = 4;
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 50, den: 1 };

            let make_req =
                |passes: Vec<ResolvedPass>, rev: u64, mode: EngineMode| RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: "stamp-incr".into(),
                    token: rev,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 50, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: [-64, -64, 64, 64],
                    ks: 1,
                    precision_px: 2,
                    stage: RgbaStage::Center,
                    engine_mode: mode,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: [10, 12, 14],
                        passes,
                        draw_text_origins: false,
                        style_revision: rev,
                        ..Default::default()
                    },
                };
            let run_direct =
                |ctx: &mut RgbaContext<'_>, q: &RgbaRenderRequest| -> (Vec<Pixel>, u64) {
                    let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                    let [x, y, r, _] = q.rect_rel_px;
                    let w = (r - x) as usize;
                    LAST_DIRECT_STAMP_HITS.store(0, Ordering::Relaxed);
                    DirectLayerEngine
                        .render(ctx, q, &|p| {
                            if p.rgba.is_empty() {
                                return;
                            }
                            let [a, b, c, d] = p.rect_rel_px;
                            let bw = (c - a) as usize;
                            let bh = (d - b) as usize;
                            let mut dst = pixels.lock().unwrap();
                            for row in 0..bh {
                                let src = &p.rgba[row * bw..(row + 1) * bw];
                                let off = (b - y) as usize * w + row * w + (a - x) as usize;
                                dst[off..off + bw].copy_from_slice(src);
                            }
                        })
                        .unwrap();
                    (pixels.into_inner().unwrap(), LAST_DIRECT_STAMP_HITS.load(Ordering::Relaxed))
                };

            // Step A: Persistent Cached engine renders M1 only (20 visible elems, 40 total elems).
            let persistent = CachedProgressiveEngine::default();
            let q_m1 = make_req(vec![p1.clone()], 1, EngineMode::Cached);
            let _ = image(ctx, &q_m1, Some(&persistent));
            assert!(
                persistent.last_stamp_hits.load(Ordering::Relaxed) > 0,
                "M1-only render must use CellStamp based on total cell elements (40 >= 32)"
            );

            // Step B: Incrementally add M2 on the same engine (reusing M1's cached band mask).
            let q_m12_c = make_req(vec![p1.clone(), p2.clone()], 2, EngineMode::Cached);
            let (incr_px, _) = image(ctx, &q_m12_c, Some(&persistent));

            // Compare against fresh Cached engine and Direct engine (1T & 4T).
            let fresh = CachedProgressiveEngine::default();
            let (fresh_px, _) = image(ctx, &q_m12_c, Some(&fresh));
            let q_m12_d = make_req(vec![p1.clone(), p2.clone()], 2, EngineMode::Direct);
            let (direct_4t, d_hits) = run_direct(ctx, &q_m12_d);
            ctx.workers = 1;
            let (direct_1t, _) = run_direct(ctx, &q_m12_d);
            ctx.workers = 4;

            assert!(d_hits > 0);
            assert_eq!(incr_px, fresh_px, "incremental Cached != fresh Cached after layer toggle");
            assert_eq!(incr_px, direct_4t, "incremental Cached != Direct 4T after layer toggle");
            assert_eq!(direct_1t, direct_4t, "Direct 1T != Direct 4T");

            // Step C: Unified `stamp_max_halo` parity between Direct and Cached:
            //   1) Active empty-layer wide pass (width=40 > STAMP_MAX_HALO) disables stamps on BOTH.
            let active_empty_wide = ResolvedPass {
                layers: vec![Layer(99, 0)],
                fill: Some(Fill::new([255, 255, 255], 1.0f64.to_bits(), |s, _| s)),
                frame: Some([255, 255, 255]),
                width: 40,
                ..Default::default()
            };
            let q_wide_c = make_req(
                vec![p1.clone(), p2.clone(), active_empty_wide.clone()],
                3,
                EngineMode::Cached,
            );
            let q_wide_d =
                make_req(vec![p1.clone(), p2.clone(), active_empty_wide], 3, EngineMode::Direct);
            let wide_cached = CachedProgressiveEngine::default();
            let (wc_px, _) = image(ctx, &q_wide_c, Some(&wide_cached));
            let (wd_px, wd_hits) = run_direct(ctx, &q_wide_d);
            assert_eq!(
                wide_cached.last_stamp_hits.load(Ordering::Relaxed),
                0,
                "active wide pass must disable Cached stamps"
            );
            assert_eq!(wd_hits, 0, "active wide pass must disable Direct stamps identically");
            assert_eq!(wc_px, wd_px, "Cached != Direct with active wide empty pass");

            //   2) Inactive wide pass (text-only with draw_text_origins=false) leaves stamps ON for BOTH.
            let inactive_wide = ResolvedPass {
                layers: vec![Layer(98, 0)],
                fill: None,
                frame: None,
                text: Some([255, 255, 0]),
                width: 40,
                ..Default::default()
            };
            let q_inact_c = make_req(
                vec![p1.clone(), p2.clone(), inactive_wide.clone()],
                4,
                EngineMode::Cached,
            );
            let q_inact_d = make_req(vec![p1, p2, inactive_wide], 4, EngineMode::Direct);
            let inact_cached = CachedProgressiveEngine::default();
            let (ic_px, _) = image(ctx, &q_inact_c, Some(&inact_cached));
            let (id_px, id_hits) = run_direct(ctx, &q_inact_d);
            assert!(
                inact_cached.last_stamp_hits.load(Ordering::Relaxed) > 0,
                "inactive wide pass must not disable Cached stamps"
            );
            assert!(id_hits > 0, "inactive wide pass must not disable Direct stamps");
            assert_eq!(ic_px, id_px, "Cached != Direct with inactive wide pass");
        });
    }

    #[test]
    fn cached_2d_tiling_matches_direct_and_reference_across_seams_d4_modes_and_warm_style() {
        let path_el = |layer: i16, width: i32, pts: &[i32]| {
            [
                rec(9, 0, &[]),
                rec(13, 2, &layer.to_be_bytes()),
                rec(14, 2, &0i16.to_be_bytes()),
                rec(15, 3, &width.to_be_bytes()),
                xy(pts),
                rec(17, 0, &[]),
            ]
            .concat()
        };
        let text_el = |layer: i16, x: i32, y: i32, label: &[u8]| {
            [
                rec(12, 0, &[]),
                rec(13, 2, &layer.to_be_bytes()),
                rec(22, 2, &0i16.to_be_bytes()),
                xy(&[x, y]),
                rec(25, 6, label),
                rec(17, 0, &[]),
            ]
            .concat()
        };
        let sref_d4 = |name: &[u8], ox: i32, oy: i32, flags: u16, angle_deg: f64| {
            let mut out = Vec::new();
            out.extend(rec(10, 0, &[]));
            out.extend(rec(18, 6, name));
            if flags != 0 || angle_deg != 0.0 {
                out.extend(rec(26, 1, &flags.to_be_bytes()));
            }
            if angle_deg != 0.0 {
                let raw = match angle_deg as i32 {
                    90 => [0x42, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
                    180 => [0x42, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
                    270 => [0x43, 0x10, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x00],
                    _ => unreachable!(),
                };
                out.extend(rec(28, 5, &raw));
            }
            out.extend(xy(&[ox, oy]));
            out.extend(rec(17, 0, &[]));
            out
        };

        // Stamp-eligible subcell (40 elements >= 32) spanning ~48x48 px at 10 dbu/px.
        let mut stamp_sub = Vec::new();
        for k in 0..20i32 {
            let x0 = (k % 5) * 90 + 10;
            let y0 = (k / 5) * 110 + 10;
            stamp_sub.extend(rect(1, x0, y0, x0 + 60, y0 + 55));
            stamp_sub.extend(rect(2, x0 + 20, y0 + 25, x0 + 80, y0 + 85));
        }

        // Top cell placed on a 1920x576 pixel canvas at 10 dbu/px (world [0..19200, 0..5760]):
        // anchor exact root width [0..19200] DBU for zoom-ratio boundary assertions, and
        // deliberately place wide stroked rects, diagonal paths, subpixel micro rects, text
        // origins, and all 8 D4 orientations of STAMP across tile seams x = 512, 957, 1024,
        // 1536 (5120, 9570, 10240, 15360 DBU) and vertical stripe seams y = 128, 256, 384, 512.
        let mut top = Vec::new();
        top.extend(rect(1, 0, 0, 20, 20));
        top.extend(rect(1, 19180, 0, 19200, 20));
        for &seam_x in &[5120i32, 9570, 10240, 15360] {
            for &seam_y in &[640i32, 1280, 2560, 3840, 5120] {
                // Thick-stroked rectangles straddling both vertical and horizontal tile seams.
                top.extend(rect(1, seam_x - 75, seam_y - 45, seam_x + 75, seam_y + 45));
                top.extend(rect(2, seam_x - 25, seam_y - 90, seam_x + 35, seam_y + 90));
                // Manhattan multi-segment path and slanted boundary polygon crossing the column seam.
                top.extend(path_el(
                    1,
                    30,
                    &[
                        seam_x - 140,
                        seam_y - 70,
                        seam_x + 40,
                        seam_y - 70,
                        seam_x + 40,
                        seam_y + 70,
                        seam_x + 140,
                        seam_y + 70,
                    ],
                ));
                top.extend(
                    [
                        rec(8, 0, &[]),
                        rec(13, 2, &1i16.to_be_bytes()),
                        rec(14, 2, &0i16.to_be_bytes()),
                        xy(&[
                            seam_x - 90,
                            seam_y - 50,
                            seam_x + 30,
                            seam_y - 80,
                            seam_x + 90,
                            seam_y + 50,
                            seam_x - 30,
                            seam_y + 80,
                            seam_x - 90,
                            seam_y - 50,
                        ]),
                        rec(17, 0, &[]),
                    ]
                    .concat(),
                );
                // Text origin directly on the column seam and 1 px left/right.
                top.extend(text_el(2, seam_x - 10, seam_y, b"L0"));
                top.extend(text_el(2, seam_x, seam_y + 10, b"S0"));
                top.extend(text_el(2, seam_x + 10, seam_y + 20, b"R0"));
                // Subpixel micro rect right at the seam.
                top.extend(rect(1, seam_x - 2, seam_y + 120, seam_x + 2, seam_y + 124));
            }
        }
        // Localized high-density hotspot inside column tile 1 (x in [600..900] px) to exercise LPT.
        for i in 0..48i32 {
            let hx = 6100 + (i % 12) * 220;
            let hy = 1400 + (i / 12) * 260;
            top.extend(rect(1, hx, hy, hx + 160, hy + 180));
            top.extend(rect(2, hx + 40, hy + 50, hx + 190, hy + 210));
        }
        // Place STAMP subcell across all 8 D4 orientations straddling the seams.
        let d4_cases = [
            (0u16, 0.0f64),
            (0, 90.0),
            (0, 180.0),
            (0, 270.0),
            (0x8000, 0.0),
            (0x8000, 90.0),
            (0x8000, 180.0),
            (0x8000, 270.0),
        ];
        for (idx, &(flags, angle)) in d4_cases.iter().enumerate() {
            let ox = match idx % 3 {
                0 => 5000,
                1 => 9450,
                _ => 10120,
            } + (idx as i32) * 37;
            let oy = 500 + (idx as i32) * 620;
            top.extend(sref_d4(b"STMP", ox, oy, flags, angle));
        }

        let p1_a = ResolvedPass {
            layers: vec![Layer(1, 0)],
            fill: Some(Fill::new([220, 60, 40], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d))),
            frame: Some([250, 120, 80]),
            cross: Some([255, 220, 180]),
            width: 5,
            ..Default::default()
        };
        let p2_a = ResolvedPass {
            layers: vec![Layer(2, 0)],
            fill: Some(Fill::new([40, 180, 220], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d))),
            frame: Some([90, 230, 255]),
            text: Some([255, 255, 80]),
            width: 3,
            ..Default::default()
        };
        let p1_recolor = ResolvedPass {
            layers: vec![Layer(1, 0)],
            fill: Some(Fill::new([60, 210, 90], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d))),
            frame: Some([120, 255, 140]),
            cross: Some([200, 255, 210]),
            width: 5,
            ..Default::default()
        };

        fixture(vec![cell(b"STMP", stamp_sub), cell(b"TOP\0", top)], |ctx| {
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 10, den: 1 };

            let make_req = |rect_rel_px: Rect,
                            precision_px: u8,
                            mode: EngineMode,
                            passes: Vec<ResolvedPass>,
                            rev: u64| RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: format!("2d-{precision_px}-{rev}"),
                token: rev,
                attempt: 1,
                dbu_per_px: Ratio { num: 10, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px,
                ks: 1,
                precision_px,
                stage: RgbaStage::Center,
                engine_mode: mode,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: StyleSnapshot {
                    background: [12, 14, 18],
                    passes,
                    draw_text_origins: true,
                    style_revision: rev,
                    ..Default::default()
                },
            };
            let run_direct = |ctx: &mut RgbaContext<'_>, q: &RgbaRenderRequest| -> Vec<Pixel> {
                let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                let [x, y, r, _] = q.rect_rel_px;
                let w = (r - x) as usize;
                DirectLayerEngine
                    .render(ctx, q, &|p| {
                        if p.rgba.is_empty() {
                            return;
                        }
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = pixels.lock().unwrap();
                        for row in 0..bh {
                            let src = &p.rgba[row * bw..(row + 1) * bw];
                            let off = (b - y) as usize * w + row * w + (a - x) as usize;
                            dst[off..off + bw].copy_from_slice(src);
                        }
                    })
                    .unwrap();
                pixels.into_inner().unwrap()
            };

            // 1. Wide 1920x576 viewport (9 bands >= 8) at workers=4 & 8 activates 2-column 2D
            //    tiling (col_tiles=2, rows=2 at 4T) and matches 1T, Direct, and Reference
            //    with zero seam/halo artifacts across precisions.
            let wide_rect = [0, 0, 1920, 576];
            for precision in [0u8, 1, 2, 16, 64, 254] {
                let q_c = make_req(
                    wide_rect,
                    precision,
                    EngineMode::Cached,
                    vec![p1_a.clone(), p2_a.clone()],
                    1,
                );
                let q_d = make_req(
                    wide_rect,
                    precision,
                    EngineMode::Direct,
                    vec![p1_a.clone(), p2_a.clone()],
                    1,
                );
                ctx.workers = 1;
                let cached_1t = CachedProgressiveEngine::default();
                let (px_1t, _) = image(ctx, &q_c, Some(&cached_1t));
                assert_eq!(cached_1t.last_col_tiles.load(Ordering::Relaxed), 1);

                ctx.workers = 4;
                let cached_4t = CachedProgressiveEngine::default();
                let (px_4t, _) = image(ctx, &q_c, Some(&cached_4t));
                assert_eq!(
                    cached_4t.last_col_tiles.load(Ordering::Relaxed),
                    2,
                    "1920px wide viewport at 4T must split into 2 column tiles (p={precision})"
                );
                assert_eq!(
                    cached_4t.last_stripe_rows.load(Ordering::Relaxed),
                    2,
                    "1920x576 at 4T must use 2-band 128px rows with 2D tiling (p={precision})"
                );
                assert!(px_4t == px_1t, "Cached 2D 4T != Cached 1T at p={precision}");

                ctx.workers = 8;
                let cached_8t = CachedProgressiveEngine::default();
                let (px_8t, _) = image(ctx, &q_c, Some(&cached_8t));
                assert_eq!(cached_8t.last_col_tiles.load(Ordering::Relaxed), 2);
                assert!(px_8t == px_1t, "Cached 2D 8T != Cached 1T at p={precision}");

                ctx.workers = 4;
                let direct_px = run_direct(ctx, &q_d);
                assert!(px_4t == direct_px, "Cached 2D 4T != Direct 4T at p={precision}");
                if precision < 2 || cached_4t.last_stamp_hits.load(Ordering::Relaxed) == 0 {
                    let (ref_px, _) = image(ctx, &q_c, None);
                    assert!(px_4t == ref_px, "Cached 2D 4T != Reference at p={precision}");
                }
            }

            // 2. Incremental layer toggle + warm_style recolor on a persistent 2D-tiled engine
            //    (1536x256, workers=4): verify zero walk on recolor and pixel-exact output.
            ctx.workers = 4;
            let rect_1536 = [0, 0, 1536, 256];
            let persistent = CachedProgressiveEngine::default();
            let q_m1 = make_req(rect_1536, 1, EngineMode::Cached, vec![p1_a.clone()], 10);
            let _ = image(ctx, &q_m1, Some(&persistent));
            assert_eq!(
                persistent.last_col_tiles.load(Ordering::Relaxed),
                2,
                "1536px viewport at 4T must activate 2 column tiles"
            );

            // Add M2 incrementally on the same persistent engine.
            let q_m12 =
                make_req(rect_1536, 1, EngineMode::Cached, vec![p1_a.clone(), p2_a.clone()], 11);
            let (incr_px, _) = image(ctx, &q_m12, Some(&persistent));
            let fresh = CachedProgressiveEngine::default();
            let (fresh_px, _) = image(ctx, &q_m12, Some(&fresh));
            assert_eq!(incr_px, fresh_px, "2D incremental layer toggle != fresh Cached");

            // warm_style recolor: same layers & stroke width, different colors -> recompose only.
            persistent.last_col_tiles.store(0, Ordering::Relaxed);
            let q_recolor = make_req(
                rect_1536,
                1,
                EngineMode::Cached,
                vec![p1_recolor.clone(), p2_a.clone()],
                12,
            );
            let (recolor_px, _) = image(ctx, &q_recolor, Some(&persistent));
            assert_eq!(
                persistent.last_col_tiles.load(Ordering::Relaxed),
                0,
                "warm_style recolor must reuse cached 2D bands without re-walking"
            );
            let fresh_recolor = CachedProgressiveEngine::default();
            let (fresh_recolor_px, _) = image(ctx, &q_recolor, Some(&fresh_recolor));
            assert_eq!(recolor_px, fresh_recolor_px, "warm_style recolor != fresh Cached");

            // 3. Cancellation during incremental 2D render restores self.bands via
            //    RestoreBandsGuard and rolls back uncommitted layer masks so a follow-up
            //    render on the same engine succeeds with identical pixels.
            let cancel_engine = CachedProgressiveEngine::default();
            let q_cancel_m1 = make_req(rect_1536, 1, EngineMode::Cached, vec![p1_a.clone()], 20);
            let _ = image(ctx, &q_cancel_m1, Some(&cancel_engine));
            let q_cancel_m12 =
                make_req(rect_1536, 1, EngineMode::Cached, vec![p1_a.clone(), p2_a.clone()], 21);
            ctx.batch.cancel.store(true, Ordering::Relaxed);
            let res = cancel_engine.render(ctx, &q_cancel_m12, &|_| {});
            ctx.batch.cancel.store(false, Ordering::Relaxed);
            assert!(
                matches!(res, Err(Error::Stale)),
                "cancelled engine.render must return Err(Error::Stale), got {res:?}"
            );
            let (recovered_px, _) = image(ctx, &q_cancel_m12, Some(&cancel_engine));
            assert!(recovered_px == fresh_px, "render after cancel != fresh Cached");

            // 4. Adaptive 2-col 2D tile gate: workers < 4, width < 1280, and deep zoom (<25%
            //    of root_w = 19200 DBU) stay pure 1D stripes (col_tiles == 1), while >= 25%
            //    zoom at width >= 1280 and workers >= 4 activates 2-column 2D tiling.
            let mut q_gate =
                make_req(wide_rect, 1, EngineMode::Cached, vec![p1_a.clone(), p2_a.clone()], 30);
            // workers = 2 -> stays 1D.
            ctx.workers = 2;
            let eng_2t = CachedProgressiveEngine::default();
            let _ = image(ctx, &q_gate, Some(&eng_2t));
            assert_eq!(eng_2t.last_col_tiles.load(Ordering::Relaxed), 1);

            // width = 1279 at 4T -> stays 1D; width = 1280 at 4T -> 2-col 2D.
            ctx.workers = 4;
            q_gate.rect_rel_px = [0, 0, 1279, 256];
            let eng_1279 = CachedProgressiveEngine::default();
            let _ = image(ctx, &q_gate, Some(&eng_1279));
            assert_eq!(eng_1279.last_col_tiles.load(Ordering::Relaxed), 1);
            q_gate.rect_rel_px = [0, 0, 1280, 256];
            let eng_1280 = CachedProgressiveEngine::default();
            let _ = image(ctx, &q_gate, Some(&eng_1280));
            assert_eq!(eng_1280.last_col_tiles.load(Ordering::Relaxed), 2);

            // Zoom-ratio boundary on root_w = 19200 DBU with 1920px viewport:
            // 10% (dbu_per_px = 1/1 -> 1920 DBU) and 24.95% (499/200 -> 4790.4 DBU) -> 1D;
            // exact 25.0% (5/2 -> 4800 DBU) and 50% (5/1 -> 9600 DBU) -> 2-col 2D.
            q_gate.rect_rel_px = wide_rect;
            for (ratio, expected_cols, label) in [
                (Ratio { num: 1, den: 1 }, 1usize, "10% deep zoom"),
                (Ratio { num: 499, den: 200 }, 1usize, "24.95% below quarter gate"),
                (Ratio { num: 5, den: 2 }, 2usize, "25.0% exact quarter gate"),
                (Ratio { num: 5, den: 1 }, 2usize, "50% mid zoom"),
            ] {
                q_gate.dbu_per_px = ratio;
                ctx.batch.view.grid.dbu_per_pixel = ratio;
                ctx.workers = 4;
                let eng_4 = CachedProgressiveEngine::default();
                let (px_4, _) = image(ctx, &q_gate, Some(&eng_4));
                assert_eq!(
                    eng_4.last_col_tiles.load(Ordering::Relaxed),
                    expected_cols,
                    "{label} expected {expected_cols} col_tiles"
                );
                ctx.workers = 1;
                let eng_1 = CachedProgressiveEngine::default();
                let (px_1, _) = image(ctx, &q_gate, Some(&eng_1));
                assert!(px_4 == px_1, "4T != 1T at {label}");
            }
        });
    }

    #[test]
    fn cached_2d_clamps_right_viewport_edge_avoids_offscreen_degrade_and_merges_tail_column() {
        // 1. Unit-verify `build_col_ranges` across widths spanning 1019..=1925 and gate flags.
        for x in [-17i32, 0, 13] {
            for w in 1019..=1925i32 {
                let r = x + w;
                let total_cols = ((r - x + 6) as usize).div_ceil(64);
                let ranges = build_col_ranges(x, r, 4, true);
                assert!(!ranges.is_empty());
                assert_eq!(ranges.first().unwrap().0, 0);
                assert_eq!(ranges.last().unwrap().1, total_cols);
                if w < 1280 {
                    assert_eq!(ranges.len(), 1, "w={w} < 1280 must stay 1D");
                } else {
                    assert_eq!(ranges.len(), 2, "w={w} >= 1280 must split into 2 columns");
                }
                for win in ranges.windows(2) {
                    assert_eq!(win[0].1, win[1].0);
                }
                for &(c0, c1) in &ranges {
                    assert!(c0 < c1);
                    let mask_x0 = x - 3 + (c0 as i32) * 64;
                    let mask_x1 = x - 3 + (c1 as i32) * 64;
                    let rx0 = mask_x0.max(x);
                    let rx1 = mask_x1.min(r);
                    assert!(
                        x <= rx0 && rx0 < rx1 && rx1 <= r,
                        "invalid clamped tile rect [{rx0}, {rx1}) for x={x} w={w} cols=({c0},{c1})"
                    );
                }
            }
            assert_eq!(build_col_ranges(x, x + 1920, 4, false), vec![(0, 31)]);
            assert_eq!(build_col_ranges(x, x + 1920, 2, true), vec![(0, 31)]);
            assert_eq!(build_col_ranges(x, x + 1280, 4, true), vec![(0, 10), (10, 21)]);
            assert_eq!(build_col_ranges(x, x + 1920, 4, true), vec![(0, 15), (15, 31)]);
        }

        // 2. Off-screen unsupported oblique PATH at x = r + 20 (inside old unclamped mask_x1 = 1341,
        //    outside clamped r + pad = 1280 + 5) must NOT degrade Layer(1, 0) under 2D tiling!
        let text_el = |layer: i16, x: i32, y: i32, label: &[u8]| {
            [
                rec(12, 0, &[]),
                rec(13, 2, &layer.to_be_bytes()),
                rec(22, 2, &0i16.to_be_bytes()),
                xy(&[x, y]),
                rec(25, 6, label),
                rec(17, 0, &[]),
            ]
            .concat()
        };
        let oblique_path = |layer: i16, x0: i32, y0: i32, x1: i32, y1: i32| {
            [
                rec(9, 0, &[]),
                rec(13, 2, &layer.to_be_bytes()),
                rec(14, 2, &0i16.to_be_bytes()),
                rec(15, 3, &6i32.to_be_bytes()),
                xy(&[x0, y0, x1, y1]),
                rec(17, 0, &[]),
            ]
            .concat()
        };

        let mut top = Vec::new();
        // Visible rectangles across the viewport [0..1280, 0..128] (1 dbu/px).
        for col in 0..13i32 {
            let bx = col * 96 + 10;
            top.extend(rect(1, bx, 12, bx + 48, 110));
        }
        // Separate subcell containing an unsupported oblique path placed at x = 1300..1330
        // (20 px past r = 1280, strictly outside r + pad = 1285, yet inside the old unclamped
        // mask_x1 = 1341 of column tile 1).
        let bad_sub = oblique_path(1, 0, 0, 30, 75);
        top.extend(
            [rec(10, 0, &[]), rec(18, 6, b"BAD\0"), xy(&[1300, 20]), rec(17, 0, &[])].concat(),
        );

        let pass_m1 = ResolvedPass {
            layers: vec![Layer(1, 0)],
            fill: Some(Fill::new([220, 70, 50], 1.0f64.to_bits(), |s, _| s)),
            frame: Some([255, 160, 110]),
            text: Some([255, 255, 100]),
            width: 1,
            ..Default::default()
        };

        fixture(vec![cell(b"BAD\0", bad_sub), cell(b"TOP\0", top)], |ctx| {
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 1, den: 1 };

            let q = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "offscreen-clamp".into(),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 1, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [0, 0, 1280, 128],
                ks: 1,
                precision_px: 0,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Cached,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: StyleSnapshot {
                    background: [12, 14, 16],
                    passes: vec![pass_m1.clone()],
                    draw_text_origins: true,
                    style_revision: 1,
                    ..Default::default()
                },
            };

            ctx.workers = 1;
            let cached_1t = CachedProgressiveEngine::default();
            let (px_1t, sum_1t) = image(ctx, &q, Some(&cached_1t));
            assert!(sum_1t.degraded_layers.is_empty());

            ctx.workers = 4;
            let cached_4t = CachedProgressiveEngine::default();
            let (px_4t, sum_4t) = image(ctx, &q, Some(&cached_4t));
            assert_eq!(
                cached_4t.last_col_tiles.load(Ordering::Relaxed),
                2,
                "1280px wide viewport at 4T must use 2-column 2D tiling"
            );
            assert!(
                sum_4t.degraded_layers.is_empty(),
                "off-screen oblique path past right viewport edge must not degrade 2D Cached"
            );
            assert!(px_4t == px_1t, "2D Cached 4T != 1T with off-screen oblique path");
            let (ref_px, _) = image(ctx, &q, None);
            assert!(px_4t == ref_px, "2D Cached 4T != Reference with off-screen oblique path");
        });

        // 3. Edge-width parity across 1279, 1280, 1281, 1531, 1532, 1533, 1534 with
        //    left/right boundary TextOrigin markers (including r, r+1, r+2 whose 3px arms
        //    project back inside the viewport) and varying stroke halos (1, 5, 8).
        let edge_widths = [1279i32, 1280, 1281, 1531, 1532, 1533, 1534];
        let mut edge_cell = Vec::new();
        for &w in &edge_widths {
            edge_cell.extend(rect(1, w - 12, 8, w + 4, 56));
            for dx in [-2i32, -1, 0, 1, 2] {
                edge_cell.extend(text_el(1, w + dx, 32 + dx * 4, b"E1"));
            }
        }
        // Left-edge rects & text origins straddling x = 0 (-2..=2).
        edge_cell.extend(rect(1, -6, 10, 14, 54));
        for dx in [-2i32, -1, 0, 1, 2] {
            edge_cell.extend(text_el(1, dx, 32 + dx * 4, b"L0"));
        }

        fixture(vec![cell(b"TOP\0", edge_cell)], |ctx| {
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 1, den: 1 };

            for &stroke in &[1u16, 5, 8] {
                let mut pass = pass_m1.clone();
                pass.width = stroke;
                for &w in &edge_widths {
                    let q = RgbaRenderRequest {
                        root: None,
                        max_depth: None,
                        generation: format!("edge-{w}-{stroke}"),
                        token: 1,
                        attempt: 1,
                        dbu_per_px: Ratio { num: 1, den: 1 },
                        anchor_dbu: [0, 0],
                        anchor_world_px: [0, 0],
                        rect_rel_px: [0, 0, w, 64],
                        ks: 1,
                        precision_px: 0,
                        stage: RgbaStage::Center,
                        engine_mode: EngineMode::Cached,
                        exact_strict: false,
                        viewport_override: None,
                        object_filter: ObjectFilter::default(),
                        style: StyleSnapshot {
                            background: [12, 14, 16],
                            passes: vec![pass.clone()],
                            draw_text_origins: true,
                            style_revision: 1,
                            ..Default::default()
                        },
                    };
                    ctx.workers = 1;
                    let c1 = CachedProgressiveEngine::default();
                    let (px_1t, _) = image(ctx, &q, Some(&c1));

                    ctx.workers = 4;
                    let c4 = CachedProgressiveEngine::default();
                    let (px_4t, _) = image(ctx, &q, Some(&c4));
                    let expected_cols = if w >= 1280 { 2 } else { 1 };
                    assert_eq!(
                        c4.last_col_tiles.load(Ordering::Relaxed),
                        expected_cols,
                        "w={w} expected {expected_cols} column tiles"
                    );
                    assert!(px_4t == px_1t, "2D Cached 4T != 1T at w={w} stroke={stroke}");
                    let (ref_px, _) = image(ctx, &q, None);
                    assert!(px_4t == ref_px, "2D Cached 4T != Reference at w={w} stroke={stroke}");
                }
            }
        });
    }

    #[test]
    fn cached_2d_preview_respects_budget_serializes_band_publish_and_preserves_suppression() {
        use std::sync::atomic::AtomicBool;

        // 1. `SharedBand` holds no persistent `Vec<Pixel>` buffer (only 32B hash + 8B seq);
        //    preview suppression and degrade-refresh semantics match prior behavior exactly.
        let make_q = |rect_rel_px: Rect, generation: &str| RgbaRenderRequest {
            root: None,
            max_depth: None,
            generation: generation.into(),
            token: 1,
            attempt: 1,
            dbu_per_px: Ratio { num: 1, den: 1 },
            anchor_dbu: [0, 0],
            anchor_world_px: [0, 0],
            rect_rel_px,
            ks: 1,
            precision_px: 1,
            stage: RgbaStage::Center,
            engine_mode: EngineMode::Cached,
            exact_strict: false,
            viewport_override: None,
            object_filter: ObjectFilter::default(),
            style: StyleSnapshot {
                background: [10, 12, 14],
                passes: vec![ResolvedPass {
                    layers: vec![Layer(1, 0)],
                    fill: Some(Fill::new([220, 60, 40], 1.0f64.to_bits(), |s, _| s)),
                    frame: Some([255, 120, 80]),
                    width: 1,
                    ..Default::default()
                }],
                draw_text_origins: false,
                style_revision: 1,
                ..Default::default()
            },
        };
        let q = make_q([0, 0, 128, 64], "preview-contract");
        let passes = [Pass::new(&q, &q.style.passes[0], 0, 128)];
        let quota = Quota {
            mask_bytes: Arc::new(AtomicU64::new(0)),
            limit: 4 << 20,
            stop: AtomicBool::new(false),
        };
        let cancel = AtomicBool::new(false);
        let noop: &PublishRgba<'_> = &|_: RgbaPatch<'_>| {};
        let mut sb = SharedBand::new(
            &q,
            [0, 0, 128, 64],
            Band::default(),
            2,
            &passes,
            None,
            &quota,
            Some(noop),
            &cancel,
        );

        // Cold band with dirty column but zero ink suppresses all-transparent preview pixels.
        sb.dirty.set(0);
        let p0 = sb.preview(0, 1000).unwrap().expect("progress delta emitted");
        assert!(p0.pixels.is_empty(), "cold all-transparent band must suppress pixel payload");
        assert!(p0.delta > 0);
        assert!(sb.last_preview_hash.is_none());

        // Adding ink to Layer(1, 0) publishes seq=1 with non-transparent pixels.
        let key = (Layer(1, 0), 1u32);
        let mut mask = Mask::default();
        mask.merge(FILL, 0, sb.dirty.cols, [0xff; 64], &quota).unwrap();
        sb.band.masks.insert(key, mask);
        sb.dirty.set(0);
        let p1 = sb.preview(0, 2000).unwrap().expect("first ink preview");
        assert_eq!(p1.seq, 1);
        assert_eq!(p1.pixels.len(), count([0, 0, 128, 64]));
        assert!(p1.pixels.iter().any(|p| p[3] == 255));
        assert!(sb.last_preview_hash.is_some());

        // Identical redraw suppresses duplicate pixels (progress-only).
        sb.dirty.set(0);
        let p2 = sb.preview(0, 3000).unwrap().expect("progress delta");
        assert!(p2.pixels.is_empty(), "unchanged preview must suppress duplicate pixel payload");
        assert_eq!(p2.seq, 0);

        // Degrading the only active layer after non-empty preview refreshes to all-transparent!
        sb.band.degraded.insert(key);
        sb.dirty.words.fill(u64::MAX);
        let p3 = sb.preview(0, 4000).unwrap().expect("degrade refresh");
        assert_eq!(p3.seq, 2);
        assert_eq!(p3.pixels.len(), count([0, 0, 128, 64]));
        assert!(
            p3.pixels.iter().all(|p| p[3] == 0),
            "degrade refresh must clear stale preview ink"
        );

        // 2. `BandSlot::emit` strictly serializes non-empty RGBA writes per band, never regresses
        //    sequence order, and preserves 100% of progress deltas when stale snapshots arrive late.
        let in_publish = AtomicBool::new(false);
        let overlap_detected = AtomicBool::new(false);
        let published_seqs = Mutex::new(Vec::<u8>::new());
        let total_progress = AtomicU64::new(0);
        let publish_cb = |patch: RgbaPatch<'_>| {
            total_progress.fetch_add(u64::from(patch.progress_done), Ordering::Relaxed);
            if !patch.rgba.is_empty() {
                if in_publish.swap(true, Ordering::AcqRel) {
                    overlap_detected.store(true, Ordering::Relaxed);
                }
                // Artificial delay inside callback amplifies concurrent seqlock races.
                std::thread::sleep(Duration::from_micros(200));
                published_seqs.lock().unwrap().push(patch.rgba[0][0]);
                in_publish.store(false, Ordering::Release);
            }
        };
        let slot = BandSlot::new(SharedBand::new(
            &q,
            [0, 0, 128, 64],
            Band::default(),
            4,
            &passes,
            None,
            &quota,
            Some(&publish_cb as &PublishRgba<'_>),
            &cancel,
        ));
        let expected_progress: u64 = (1..=64u64).map(|s| s * 10).sum();
        std::thread::scope(|s| {
            for t in 0..8usize {
                let slot_ref = &slot;
                let cb_ref: &PublishRgba<'_> = &publish_cb;
                s.spawn(move || {
                    // Scramble sequence numbers across threads to force out-of-order arrivals.
                    for step in 0..8usize {
                        let seq = ((t * 8 + (7 - step)) % 64) as u64 + 1;
                        let delta = (seq * 10) as u32;
                        slot_ref.emit(PreviewPayload {
                            publish: cb_ref,
                            rect: [0, 0, 128, 64],
                            delta,
                            attempt: 1,
                            seq,
                            pixels: vec![[seq as u8, 0, 0, 255]; 4],
                        });
                    }
                });
            }
        });
        assert!(
            !overlap_detected.load(Ordering::Relaxed),
            "BandSlot::emit must never allow two concurrent non-empty RGBA writes on one band"
        );
        let seqs = published_seqs.into_inner().unwrap();
        assert!(!seqs.is_empty());
        assert!(
            seqs.windows(2).all(|w| w[0] < w[1]),
            "BandSlot::emit must publish strictly monotonic pixel snapshots: {seqs:?}"
        );
        assert_eq!(
            total_progress.load(Ordering::Relaxed),
            expected_progress,
            "stale out-of-order snapshots must still forward their full progress delta"
        );

        // 3. End-to-end 2D Cached render verifies zero concurrent band publish overlap and
        //    strict Budget enforcement on tight memory limits (falling back cleanly to Direct).
        let mut wide = Vec::new();
        for i in 0..40i32 {
            let bx = i * 40 + 4;
            let by = (i % 4) * 60 + 8;
            wide.extend(rect(1, bx, by, bx + 28, by + 40));
        }
        fixture(vec![cell(b"TOP\0", wide)], |ctx| {
            ctx.workers = 4;
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 1, den: 1 };

            let q_wide = make_q([0, 0, 1536, 256], "2d-bandslot");
            let band_busy: [AtomicBool; 4] = std::array::from_fn(|_| AtomicBool::new(false));
            let concurrent_hit = AtomicBool::new(false);
            let engine = CachedProgressiveEngine::default();
            let sum = engine
                .render(ctx, &q_wide, &|p| {
                    if !p.rgba.is_empty() {
                        let idx = (p.rect_rel_px[1] / 64) as usize;
                        if band_busy[idx].swap(true, Ordering::AcqRel) {
                            concurrent_hit.store(true, Ordering::Relaxed);
                        }
                        std::thread::sleep(Duration::from_micros(100));
                        band_busy[idx].store(false, Ordering::Release);
                    }
                })
                .unwrap();
            assert!(!sum.cancelled && sum.degraded_layers.is_empty());
            assert_eq!(engine.last_col_tiles.load(Ordering::Relaxed), 2);
            assert!(
                !concurrent_hit.load(Ordering::Relaxed),
                "2D Cached render emitted overlapping non-empty writes to the same band"
            );

            // Tight budget on a wide 4096x256 viewport cannot reserve a full-width preview band
            // (1 MiB/band) + scratch -> Cached rejects via Budget and falls back cleanly to Direct
            // rather than silently allocating unbudgeted preview pixels.
            ctx.batch.limit = 512 << 10;
            ctx.workers = 4;
            let q_tight = make_q([0, 0, 4096, 256], "2d-tight-budget");
            let tight_engine = CachedProgressiveEngine::default();
            let res = tight_engine.render(ctx, &q_tight, &|_| {});
            match res {
                Ok(s) => assert_eq!(
                    s.active_engine, "direct",
                    "tight budget unable to fit preview band reservation must fall back to Direct"
                ),
                Err(Error::Capacity) => {}
                Err(other) => panic!("unexpected error on tight preview budget: {other:?}"),
            }
        });
    }

    #[test]
    fn composite_cell_stamp_fold_px_and_per_orient_eligibility_parity() {
        use super::rgba_direct::LAST_DIRECT_STAMP_HITS;

        // Leaf cell STD (~200x200 DBU -> 2x2 px at dbu_per_px=100, <= fold_px at p=2,16,254)
        // with 8 small rectangles spanning 4 layers.
        let mut std_body = Vec::new();
        for k in 0..8i32 {
            let lay = (k % 4 + 1) as u8;
            let x0 = (k % 4) * 45 + 10;
            let y0 = (k / 4) * 90 + 10;
            std_body.extend(rect(lay, x0, y0, x0 + 35, y0 + 70));
        }

        let aref_bytes = |name: &[u8], cols: u16, rows: u16, ox: i32, oy: i32, sx: i32, sy: i32| {
            let mut cr = [0u8; 4];
            cr[0..2].copy_from_slice(&cols.to_be_bytes());
            cr[2..4].copy_from_slice(&rows.to_be_bytes());
            let mut out = Vec::new();
            out.extend(rec(11, 0, &[]));
            out.extend(rec(18, 6, name));
            out.extend(rec(19, 2, &cr));
            out.extend(xy(&[ox, oy, ox + i32::from(cols) * sx, oy, ox, oy + i32::from(rows) * sy]));
            out.extend(rec(17, 0, &[]));
            out
        };

        let angle_bytes: [Option<[u8; 8]>; 4] = [
            None,
            Some([0x42, 0x5A, 0, 0, 0, 0, 0, 0]),
            Some([0x42, 0xB4, 0, 0, 0, 0, 0, 0]),
            Some([0x43, 0x10, 0xE0, 0, 0, 0, 0, 0]),
        ];
        let sref_d4 = |name: &[u8], d4: usize, ox: i32, oy: i32| {
            let reflect = d4 >= 4;
            let rot = d4 % 4;
            let mut out = Vec::new();
            out.extend(rec(10, 0, &[]));
            out.extend(rec(18, 6, name));
            if reflect || rot != 0 {
                let flags: u16 = if reflect { 0x8000 } else { 0 };
                out.extend(rec(26, 1, &flags.to_be_bytes()));
                if let Some(ab) = angle_bytes[rot] {
                    out.extend(rec(28, 5, &ab));
                }
            }
            out.extend(xy(&[ox, oy]));
            out.extend(rec(17, 0, &[]));
            out
        };

        // Composite body (~2400x2400 DBU -> 24x24 px at dbu_per_px=100):
        // contains a 6x6 AREF of STD (sub-array fold!) + 4 individual SREFs of STD
        // + own routing rects, L-polygon, bent path, and text across 4 layers.
        let make_comp_body = || {
            let mut body = Vec::new();
            body.extend(aref_bytes(b"STD\0", 6, 6, 50, 50, 260, 260));
            for i in 0..4i32 {
                body.extend(sref_d4(b"STD\0", i as usize, 1750, 100 + i * 520));
            }
            for k in 0..6i32 {
                let lay = (k % 4 + 1) as u8;
                body.extend(rect(lay, 0, k * 380, 2350, k * 380 + 160));
            }
            body.extend(shape(
                8,
                2,
                &[120, 1750, 1500, 1750, 1500, 1980, 620, 1980, 620, 2320, 120, 2320, 120, 1750],
            ));
            body.extend(
                [
                    rec(9, 0, &[]),
                    rec(13, 2, &[0, 3]),
                    rec(14, 2, &[0, 0]),
                    rec(15, 3, &180i32.to_be_bytes()),
                    xy(&[200, 2100, 1600, 2100, 1600, 2350, 2250, 2350]),
                    rec(17, 0, &[]),
                ]
                .concat(),
            );
            body.extend(shape(12, 4, &[1100, 1200]));
            body
        };

        let mut top = Vec::new();
        // COMP: 64 instances in 1 orient (64 >= 64 -> MUST be stamp_eligible).
        for i in 0..64i32 {
            let col = i % 8;
            let row = i / 8;
            top.extend(sref_d4(b"COMP", 0, col * 2800 + (i % 3) * 25, row * 2800 + (i % 5) * 20));
        }
        // LOWB: 3 instances across 3 orients (1/orient < 64 -> MUST NOT be stamp_eligible).
        for i in 0..3i32 {
            top.extend(sref_d4(b"LOWB", i as usize, 24_000 + i * 2800, 0));
        }
        // ROTM: 40 instances spread across all 8 D4 orients (40/8 = 5/orient < 64 -> MUST NOT be stamp_eligible).
        for i in 0..40i32 {
            let col = i % 8;
            let row = i / 8;
            top.extend(sref_d4(
                b"ROTM",
                (i as usize) % 8,
                col * 2800 + 200,
                23_000 + row * 2800 + 200,
            ));
        }

        let cells = vec![
            cell(b"STD\0", std_body),
            cell(b"COMP", make_comp_body()),
            cell(b"LOWB", make_comp_body()),
            cell(b"ROTM", make_comp_body()),
            cell(b"TOP\0", top),
        ];

        fixture(cells, |ctx| {
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 100, den: 1 };

            let style = StyleSnapshot {
                background: [12, 15, 19],
                passes: vec![
                    ResolvedPass {
                        layers: vec![Layer(1, 0)],
                        fill: Some(Fill::new([220, 80, 60], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([220, 80, 60]),
                        text: None,
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(2, 0)],
                        fill: Some(Fill::new([70, 200, 110], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([70, 200, 110]),
                        text: None,
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(3, 0)],
                        fill: Some(Fill::new([80, 140, 240], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([80, 140, 240]),
                        text: None,
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(4, 0)],
                        fill: None,
                        frame: None,
                        text: Some([250, 230, 90]),
                        width: 1,
                        ..Default::default()
                    },
                ],
                draw_text_origins: true,
                style_revision: 1,
                ..Default::default()
            };

            let node_by_name = |want: &[u8]| -> usize {
                (0..ctx.scene.graph.node_count())
                    .find(|&id| ctx.scene.graph.node(id as u32).is_some_and(|n| n.name == want))
                    .expect("named cell exists")
            };
            let comp_id = node_by_name(b"COMP");
            let lowb_id = node_by_name(b"LOWB");
            let rotm_id = node_by_name(b"ROTM");

            let rect_px = [-32, -32, 384, 384];
            let render_mode = |ctx: &mut RgbaContext<'_>,
                               mode: EngineMode,
                               precision: u8,
                               workers: usize|
             -> (Vec<Pixel>, u64) {
                ctx.workers = workers;
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: format!("comp-fold-p{precision}-w{workers}"),
                    token: 1,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 100, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: rect_px,
                    ks: 1,
                    precision_px: precision,
                    stage: RgbaStage::Center,
                    engine_mode: mode,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: style.clone(),
                };
                let [x, y, r, _] = rect_px;
                let w = (r - x) as usize;
                let pixels = Mutex::new(vec![[0; 4]; count(rect_px)]);
                let publish = |p: RgbaPatch<'_>| {
                    if p.rgba.is_empty() {
                        return;
                    }
                    let [a, b, c, d] = p.rect_rel_px;
                    let bw = (c - a) as usize;
                    let bh = (d - b) as usize;
                    let mut dst = pixels.lock().unwrap();
                    for row in 0..bh {
                        let src = &p.rgba[row * bw..(row + 1) * bw];
                        let off = (b - y) as usize * w + row * w + (a - x) as usize;
                        dst[off..off + bw].copy_from_slice(src);
                    }
                };
                match mode {
                    EngineMode::Cached => {
                        let engine = CachedProgressiveEngine::default();
                        let sum = engine.render(ctx, &q, &publish).unwrap();
                        assert!(sum.degraded_layers.is_empty());
                        (
                            pixels.into_inner().unwrap(),
                            engine.last_stamp_hits.load(Ordering::Relaxed),
                        )
                    }
                    EngineMode::Direct => {
                        let engine = DirectLayerEngine;
                        let sum = engine.render(ctx, &q, &publish).unwrap();
                        assert!(sum.degraded_layers.is_empty());
                        (
                            pixels.into_inner().unwrap(),
                            LAST_DIRECT_STAMP_HITS.load(Ordering::Relaxed),
                        )
                    }
                    EngineMode::Auto => unreachable!(),
                }
            };

            // Verify per-orientation eligibility directly at p=2, 16, 254.
            for prec in [2u8, 16, 254] {
                let inv = CachedSceneInv(ctx.scene);
                let elig = compute_stamp_eligible(
                    ctx.scene.graph,
                    ctx.scene.cells,
                    ctx.scene.stats,
                    &inv,
                    ctx.scene.graph.roots(),
                    ctx.batch.view,
                    prec,
                    1,
                    false,
                    None,
                    ObjectFilter::default(),
                    false,
                    3,
                );
                assert!(elig[comp_id], "COMP (48x1 orient) must be stamp_eligible at p={prec}");
                assert!(
                    !elig[lowb_id],
                    "LOWB (3x3 orients) must not be stamp_eligible at p={prec}"
                );
                assert!(
                    !elig[rotm_id],
                    "ROTM (40/8=5/orient) must not be stamp_eligible at p={prec}"
                );
            }

            // Verify bit-for-bit parity across all precisions and worker counts (1T/4T/8T, Mode A == Mode B).
            for prec in [0u8, 1, 2, 16, 64, 254] {
                let (c1, ch1) = render_mode(ctx, EngineMode::Cached, prec, 1);
                let (c4, _) = render_mode(ctx, EngineMode::Cached, prec, 4);
                let (c8, ch8) = render_mode(ctx, EngineMode::Cached, prec, 8);
                let (d1, dh1) = render_mode(ctx, EngineMode::Direct, prec, 1);
                let (d8, dh8) = render_mode(ctx, EngineMode::Direct, prec, 8);
                assert_eq!(c1, c4, "Cached 1T != Cached 4T at p={prec}");
                assert_eq!(c1, c8, "Cached 1T != Cached 8T at p={prec}");
                assert_eq!(c1, d1, "Cached 1T != Direct 1T at p={prec}");
                assert_eq!(c1, d8, "Cached 1T != Direct 8T at p={prec}");
                if matches!(prec, 2 | 16 | 254) {
                    assert!(ch1 > 0 && ch8 > 0, "expected Cached composite stamp hits at p={prec}");
                    assert!(dh1 > 0 && dh8 > 0, "expected Direct composite stamp hits at p={prec}");
                } else if matches!(prec, 0 | 1) {
                    assert_eq!(ch1, 0, "Exact/Fine must not use stamps in Cached at p={prec}");
                    assert_eq!(dh1, 0, "Exact/Fine must not use stamps in Direct at p={prec}");
                }
            }
        });
    }

    #[test]
    fn shared_stamps_singleflight_dedup_abort_and_cancel_wakeup() {
        use std::sync::Barrier;

        let stamps = Arc::new(SharedStamps::new(256 << 10));
        let wait_for_dedup = |stamps: &SharedStamps, want: u64| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while stamps.dedup_waits() < want {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for dedup_waits >= {want} (got {})",
                    stamps.dedup_waits()
                );
                std::thread::yield_now();
            }
        };
        let key = StampKey {
            cell_id: 7,
            layer_key: 0,
            orient: 0,
            phase_x_q4: 1,
            phase_y_q4: 2,
            filter_sig: 1,
            precision_px: 254,
            ks: 1,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(Barrier::new(8));
        let builds = Arc::new(AtomicU64::new(0));

        // 1. 8 threads race the same StampKey: exactly 1 builder executes and all 8 share the Arc.
        let results: Vec<Arc<CellStamp>> = std::thread::scope(|s| {
            let mut handles = Vec::new();
            for _ in 0..8 {
                let stamps = Arc::clone(&stamps);
                let cancel = Arc::clone(&cancel);
                let barrier = Arc::clone(&barrier);
                let builds = Arc::clone(&builds);
                handles.push(s.spawn(move || {
                    barrier.wait();
                    match stamps.acquire(key, &cancel).unwrap() {
                        StampAcquire::Build(guard) => {
                            builds.fetch_add(1, Ordering::Relaxed);
                            wait_for_dedup(&stamps, 7);
                            let built = Arc::new(CellStamp::new([0, 0], 8, 8, Vec::new()));
                            guard.finish(Arc::clone(&built));
                            built
                        }
                        StampAcquire::Hit(s) => s,
                        StampAcquire::Fallback => panic!("unexpected fallback on healthy build"),
                    }
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(builds.load(Ordering::Relaxed), 1);
        assert_eq!(stamps.misses(), 1);
        assert_eq!(stamps.dedup_waits(), 7);
        assert_eq!(stamps.hits(), 7);
        assert!(results.iter().all(|s| Arc::ptr_eq(s, &results[0])));

        // 2. Builder early drop (abort) wakes all waiting threads cleanly with Fallback and clears slot.
        let key_abort = StampKey { cell_id: 8, ..key };
        let b2 = Arc::new(Barrier::new(4));
        let outcomes: Vec<&'static str> = std::thread::scope(|s| {
            let mut handles = Vec::new();
            for _ in 0..4 {
                let stamps = Arc::clone(&stamps);
                let cancel = Arc::clone(&cancel);
                let b2 = Arc::clone(&b2);
                handles.push(s.spawn(move || {
                    b2.wait();
                    match stamps.acquire(key_abort, &cancel).unwrap() {
                        StampAcquire::Build(guard) => {
                            wait_for_dedup(&stamps, 10);
                            drop(guard);
                            "aborted_builder"
                        }
                        StampAcquire::Fallback => "fallback",
                        StampAcquire::Hit(_) => "hit",
                    }
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(outcomes.iter().filter(|&&o| o == "aborted_builder").count(), 1);
        assert_eq!(outcomes.iter().filter(|&&o| o == "fallback").count(), 3);
        // Subsequent acquire after abort must be able to claim Build cleanly.
        assert!(matches!(stamps.acquire(key_abort, &cancel).unwrap(), StampAcquire::Build(_)));

        // 3. Mid-build cancel wakes waiting thread with Err(Error::Stale) without hanging.
        let key_cancel = StampKey { cell_id: 9, ..key };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let guard = match stamps.acquire(key_cancel, &cancel_flag).unwrap() {
            StampAcquire::Build(g) => g,
            _ => panic!("expected initial Build claim"),
        };
        let waiter_err = std::thread::scope(|s| {
            let stamps_w = Arc::clone(&stamps);
            let cf_w = Arc::clone(&cancel_flag);
            let h = s.spawn(move || stamps_w.acquire(key_cancel, &cf_w).map(|_| ()));
            wait_for_dedup(&stamps, 11);
            cancel_flag.store(true, Ordering::Relaxed);
            h.join().unwrap()
        });
        assert!(matches!(waiter_err, Err(Error::Stale)));
        drop(guard);
    }

    #[test]
    fn composite_stamp_draw_text_origins_off_and_toggle_parity() {
        use super::rgba_direct::LAST_DIRECT_STAMP_HITS;

        let sref_at = |name: &[u8], ox: i32, oy: i32| {
            let mut out = Vec::new();
            out.extend(rec(10, 0, &[]));
            out.extend(rec(18, 6, name));
            out.extend(xy(&[ox, oy]));
            out.extend(rec(17, 0, &[]));
            out
        };

        // Pure-text subcell (~200x200 DBU -> 2x2 px at dbu_per_px=100, <= fold_px at p=2,254).
        let mut text_only = Vec::new();
        text_only.extend(shape(12, 4, &[20, 20]));
        text_only.extend(shape(12, 4, &[200, 200]));

        // Mixed (shape + text) subcell whose bbox (200x200 DBU = 2x2 px, <= fold_px at both p=2 and p=254)
        // is inflated by text at [200,200] while its only shape is a tiny [0,0..40,40] rect.
        let mut mixed_sub = Vec::new();
        mixed_sub.extend(rect(1, 0, 0, 40, 40));
        mixed_sub.extend(shape(12, 4, &[200, 200]));

        // Stamp-eligible composite (~2400x2400 DBU -> 24x24 px, >= 32 elements, placed 64x in 1 orient).
        let mut comp = Vec::new();
        for i in 0..4i32 {
            comp.extend(sref_at(b"TEXTO\0", 100 + i * 500, 100));
            comp.extend(sref_at(b"MIXED\0", 100 + i * 500, 700));
        }
        for k in 0..32i32 {
            let lay = (k % 3 + 1) as u8;
            let x0 = (k % 8) * 280 + 20;
            let y0 = 1350 + (k / 8) * 240;
            comp.extend(rect(lay, x0, y0, x0 + 200, y0 + 160));
        }

        let mut top = Vec::new();
        for i in 0..64i32 {
            let col = i % 8;
            let row = i / 8;
            top.extend(sref_at(b"COMP", col * 2800 + (i % 3) * 20, row * 2800 + (i % 4) * 25));
        }

        let cells = vec![
            cell(b"TEXTO\0", text_only),
            cell(b"MIXED\0", mixed_sub),
            cell(b"COMP", comp),
            cell(b"TOP\0", top),
        ];

        fixture(cells, |ctx| {
            ctx.workers = 4;
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 100, den: 1 };

            let make_style = |draw_text_origins: bool| StyleSnapshot {
                background: [10, 12, 16],
                passes: vec![
                    ResolvedPass {
                        layers: vec![Layer(1, 0)],
                        fill: Some(Fill::new([220, 80, 60], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([220, 80, 60]),
                        text: None,
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(2, 0)],
                        fill: Some(Fill::new([70, 200, 110], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([70, 200, 110]),
                        text: None,
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(3, 0)],
                        fill: Some(Fill::new([80, 140, 240], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([80, 140, 240]),
                        text: None,
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(4, 0)],
                        fill: None,
                        frame: None,
                        text: Some([250, 230, 90]),
                        width: 1,
                        ..Default::default()
                    },
                ],
                draw_text_origins,
                style_revision: u64::from(draw_text_origins) + 1,
                ..Default::default()
            };

            let rect_px = [-16, -16, 256, 256];
            let render_with = |ctx: &RgbaContext<'_>,
                               cached_engine: &CachedProgressiveEngine,
                               mode: EngineMode,
                               prec: u8,
                               draw_text_origins: bool,
                               token: u64|
             -> (Vec<Pixel>, u64) {
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: format!("txt-p{prec}-{draw_text_origins}-{token}"),
                    token,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 100, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: rect_px,
                    ks: 1,
                    precision_px: prec,
                    stage: RgbaStage::Center,
                    engine_mode: mode,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter { text: true, ..Default::default() },
                    style: make_style(draw_text_origins),
                };
                let [x, y, r, _] = rect_px;
                let w = (r - x) as usize;
                let pixels = Mutex::new(vec![[0; 4]; count(rect_px)]);
                let publish = |p: RgbaPatch<'_>| {
                    if p.rgba.is_empty() {
                        return;
                    }
                    let [a, b, c, d] = p.rect_rel_px;
                    let bw = (c - a) as usize;
                    let bh = (d - b) as usize;
                    let mut dst = pixels.lock().unwrap();
                    for row in 0..bh {
                        let src = &p.rgba[row * bw..(row + 1) * bw];
                        let off = (b - y) as usize * w + row * w + (a - x) as usize;
                        dst[off..off + bw].copy_from_slice(src);
                    }
                };
                match mode {
                    EngineMode::Cached => {
                        let sum = cached_engine.render(ctx, &q, &publish).unwrap();
                        assert!(sum.degraded_layers.is_empty());
                        (
                            pixels.into_inner().unwrap(),
                            cached_engine.last_stamp_hits.load(Ordering::Relaxed),
                        )
                    }
                    EngineMode::Direct => {
                        let engine = DirectLayerEngine;
                        let sum = engine.render(ctx, &q, &publish).unwrap();
                        assert!(sum.degraded_layers.is_empty());
                        (
                            pixels.into_inner().unwrap(),
                            LAST_DIRECT_STAMP_HITS.load(Ordering::Relaxed),
                        )
                    }
                    EngineMode::Auto => unreachable!(),
                }
            };

            for prec in [2u8, 254] {
                let cached = CachedProgressiveEngine::default();
                let (c_off, ch_off) = render_with(ctx, &cached, EngineMode::Cached, prec, false, 1);
                let (d_off, dh_off) = render_with(ctx, &cached, EngineMode::Direct, prec, false, 1);
                assert_eq!(
                    c_off, d_off,
                    "Direct != Cached for draw_text_origins=false at p={prec}"
                );
                assert!(ch_off > 0 && dh_off > 0, "expected composite stamp hits at p={prec}");

                // Toggle draw_text_origins false -> true on the SAME CachedProgressiveEngine:
                // cache geometry key must invalidate so text origins render identically to Direct.
                let (c_on, _) = render_with(ctx, &cached, EngineMode::Cached, prec, true, 2);
                let (d_on, _) = render_with(ctx, &cached, EngineMode::Direct, prec, true, 2);
                assert_eq!(
                    c_on, d_on,
                    "Direct != Cached after draw_text_origins false->true toggle at p={prec}"
                );
                assert_ne!(
                    c_off, c_on,
                    "toggling draw_text_origins false->true must redraw visible text origins at p={prec}"
                );
            }
        });
    }

    #[test]
    fn stamp_eligibility_cross_layer_node_cap_multilayer_sram_and_abs_angle() {
        let aref_bytes = |name: &[u8], cols: u16, rows: u16, ox: i32, oy: i32, sx: i32, sy: i32| {
            let mut cr = [0u8; 4];
            cr[0..2].copy_from_slice(&cols.to_be_bytes());
            cr[2..4].copy_from_slice(&rows.to_be_bytes());
            let mut out = Vec::new();
            out.extend(rec(11, 0, &[]));
            out.extend(rec(18, 6, name));
            out.extend(rec(19, 2, &cr));
            out.extend(xy(&[ox, oy, ox + i32::from(cols) * sx, oy, ox, oy + i32::from(rows) * sy]));
            out.extend(rec(17, 0, &[]));
            out
        };
        let angle_bytes: [Option<[u8; 8]>; 4] = [
            None,
            Some([0x42, 0x5A, 0, 0, 0, 0, 0, 0]),
            Some([0x42, 0xB4, 0, 0, 0, 0, 0, 0]),
            Some([0x43, 0x10, 0xE0, 0, 0, 0, 0, 0]),
        ];
        let sref_raw = |name: &[u8], flags: u16, rot: usize, ox: i32, oy: i32| {
            let mut out = Vec::new();
            out.extend(rec(10, 0, &[]));
            out.extend(rec(18, 6, name));
            if flags != 0 || rot != 0 {
                out.extend(rec(26, 1, &flags.to_be_bytes()));
                if let Some(ab) = angle_bytes[rot] {
                    out.extend(rec(28, 5, &ab));
                }
            }
            out.extend(xy(&[ox, oy]));
            out.extend(rec(17, 0, &[]));
            out
        };

        // (a) Cross-layer 2 x (225x225) AREF -> 50,625 per layer (passes max_layer_elems),
        //     but 101,250 total expanded nodes/pages (> 100,000 -> MUST be rejected).
        let l1_leaf = rect(1, 0, 0, 8, 8);
        let l2_leaf = rect(2, 0, 0, 8, 8);
        let mut big_x = Vec::new();
        big_x.extend(aref_bytes(b"L1CELL", 225, 225, 0, 0, 10, 10));
        big_x.extend(aref_bytes(b"L2CELL", 225, 225, 10, 10, 10, 10));

        // (b) 8-layer SRAM-like 64x64 AREF -> 4,096 nodes/pages, 10 rects across 8 layers per leaf
        //     (~40,960 max_layer_elems, sum across 8 layers = 327,680 > 100,000 -> MUST be admitted).
        let mut bit8 = Vec::new();
        for k in 0..10i32 {
            let lay = (k % 8 + 1) as u8;
            bit8.extend(rect(lay, k * 2, k * 2, k * 2 + 12, k * 2 + 12));
        }
        let sram_8l = aref_bytes(b"BIT8", 64, 64, 0, 0, 35, 35);

        // (c) End-to-end STRANS & 2 (absolute angle 0) leaf placed 8 times inside each of 4 rotated
        //     parent instances (0/90/180/270 deg): total=32, effective orientations=1 (32/1 >= 32 -> admitted).
        let mut abs_leaf = Vec::new();
        for k in 0..32i32 {
            let x0 = (k % 8) * 140 + 10;
            let y0 = (k / 8) * 280 + 10;
            abs_leaf.extend(rect(1, x0, y0, x0 + 100, y0 + 200));
        }
        let mut abs_holder = Vec::new();
        for k in 0..8i32 {
            abs_holder.extend(sref_raw(b"ABSLF\0", 2, 0, (k % 4) * 1400, (k / 4) * 1400));
        }

        let mut top = Vec::new();
        for i in 0..64i32 {
            let col = i % 8;
            let row = i / 8;
            top.extend(sref_raw(b"BIGX", 0, 0, col * 2600, row * 2600));
            top.extend(sref_raw(b"SRAM8L", 0, 0, col * 2600, 22_000 + row * 2600));
        }
        for rot in 0..4usize {
            top.extend(sref_raw(b"ABSHLD", 0, rot, 24_000 + rot as i32 * 6000, 0));
        }

        let cells = vec![
            cell(b"L1CELL", l1_leaf),
            cell(b"L2CELL", l2_leaf),
            cell(b"BIGX", big_x),
            cell(b"BIT8", bit8),
            cell(b"SRAM8L", sram_8l),
            cell(b"ABSLF\0", abs_leaf),
            cell(b"ABSHLD", abs_holder),
            cell(b"TOP\0", top),
        ];

        fixture(cells, |ctx| {
            ctx.workers = 4;
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 100, den: 1 };

            let node_by_name = |want: &[u8]| -> usize {
                (0..ctx.scene.graph.node_count())
                    .find(|&id| ctx.scene.graph.node(id as u32).is_some_and(|n| n.name == want))
                    .expect("named cell exists")
            };
            let big_x_id = node_by_name(b"BIGX");
            let sram_id = node_by_name(b"SRAM8L");
            let abs_leaf_id = node_by_name(b"ABSLF");

            let inv = CachedSceneInv(ctx.scene);
            let elig = compute_stamp_eligible(
                ctx.scene.graph,
                ctx.scene.cells,
                ctx.scene.stats,
                &inv,
                ctx.scene.graph.roots(),
                ctx.batch.view,
                254,
                1,
                false,
                None,
                ObjectFilter::default(),
                false,
                3,
            );
            assert!(
                !elig[big_x_id],
                "BIGX (101,250 cross-layer expanded nodes) must be rejected by subtree_nodes/pages cap"
            );
            assert!(
                elig[sram_id],
                "SRAM8L (4,096 nodes, 8-layer mixed pages) must remain stamp-eligible"
            );
            assert!(
                elig[abs_leaf_id],
                "ABSLF (16 instances under 4 rotated parents via STRANS&2 -> 1 orient) must be eligible"
            );

            // Verify Direct == Cached and incremental 1-layer -> 2-layer toggle parity on BIGX + SRAM8L.
            let make_passes = |layers: &[u16]| -> Vec<ResolvedPass> {
                layers
                    .iter()
                    .map(|&l| {
                        let rgb = [((l * 61) % 200 + 40) as u8, ((l * 107) % 200 + 40) as u8, 120];
                        ResolvedPass {
                            layers: vec![Layer(l, 0)],
                            fill: Some(Fill::new(rgb, 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d))),
                            frame: Some(rgb),
                            text: None,
                            width: 1,
                            ..Default::default()
                        }
                    })
                    .collect()
            };
            let rect_px = [-16, -64, 496, 448];
            let render_layers = |cached_engine: &CachedProgressiveEngine,
                                 mode: EngineMode,
                                 layers: &[u16],
                                 token: u64|
             -> (Vec<Pixel>, u64) {
                let q = RgbaRenderRequest {
                    root: None,
                    max_depth: None,
                    generation: format!("xcap-{token}"),
                    token,
                    attempt: 1,
                    dbu_per_px: Ratio { num: 100, den: 1 },
                    anchor_dbu: [0, 0],
                    anchor_world_px: [0, 0],
                    rect_rel_px: rect_px,
                    ks: 1,
                    precision_px: 254,
                    stage: RgbaStage::Center,
                    engine_mode: mode,
                    exact_strict: false,
                    viewport_override: None,
                    object_filter: ObjectFilter::default(),
                    style: StyleSnapshot {
                        background: [12, 14, 18],
                        passes: make_passes(layers),
                        draw_text_origins: false,
                        style_revision: token,
                        ..Default::default()
                    },
                };
                let [x, y, r, _] = rect_px;
                let w = (r - x) as usize;
                let pixels = Mutex::new(vec![[0; 4]; count(rect_px)]);
                let publish = |p: RgbaPatch<'_>| {
                    if p.rgba.is_empty() {
                        return;
                    }
                    let [a, b, c, d] = p.rect_rel_px;
                    let bw = (c - a) as usize;
                    let bh = (d - b) as usize;
                    let mut dst = pixels.lock().unwrap();
                    for row in 0..bh {
                        let src = &p.rgba[row * bw..(row + 1) * bw];
                        let off = (b - y) as usize * w + row * w + (a - x) as usize;
                        dst[off..off + bw].copy_from_slice(src);
                    }
                };
                match mode {
                    EngineMode::Cached => {
                        let sum = cached_engine.render(ctx, &q, &publish).unwrap();
                        assert!(sum.degraded_layers.is_empty());
                        (
                            pixels.into_inner().unwrap(),
                            cached_engine.last_stamp_hits.load(Ordering::Relaxed),
                        )
                    }
                    EngineMode::Direct => {
                        let engine = DirectLayerEngine;
                        let sum = engine.render(ctx, &q, &publish).unwrap();
                        assert!(sum.degraded_layers.is_empty());
                        (pixels.into_inner().unwrap(), 0)
                    }
                    EngineMode::Auto => unreachable!(),
                }
            };

            let cached = CachedProgressiveEngine::default();
            let (c_one, hits_one) = render_layers(&cached, EngineMode::Cached, &[1], 1);
            let (d_one, _) = render_layers(&cached, EngineMode::Direct, &[1], 1);
            assert_eq!(c_one, d_one, "1-layer Direct != Cached parity failed");
            assert!(hits_one > 0, "expected SRAM8L stamp hits on 1-layer render");

            // Incrementally add layer 2 on the same CachedProgressiveEngine: must match Direct exactly.
            let (c_two, _) = render_layers(&cached, EngineMode::Cached, &[1, 2], 2);
            let (d_two, _) = render_layers(&cached, EngineMode::Direct, &[1, 2], 2);
            assert_eq!(
                c_two, d_two,
                "1->2 layer incremental toggle Direct != Cached parity failed"
            );
        });
    }

    #[test]
    fn wave_d1_shape_extent_folding_llcache_v6_and_tamper_rejection() {
        use std::sync::atomic::AtomicBool as Flag;

        let sref_at = |name: &[u8], ox: i32, oy: i32| {
            [rec(10, 0, &[]), rec(18, 6, name), xy(&[ox, oy]), rec(17, 0, &[])].concat()
        };

        // MIX: tiny Layer 1 rect [0,0..200,200] (2x2 px at dbu_per_px=100) + distant Layer 4 TEXT
        //      at [3000,3000] (30x30 px full extent -> would NOT fold without shape_extent, and
        //      if folded blindly with full extent would paint false 30x30 px blocks on Layer 1 & 4!).
        let mut mix = Vec::new();
        mix.extend(rect(1, 0, 0, 200, 200));
        mix.extend(shape(12, 4, &[3000, 3000]));

        // TXTO: pure-text cell on Layer 4 only -> must draw 0 px when draw_text_origins=false.
        let mut txto = Vec::new();
        txto.extend(shape(12, 4, &[100, 100]));
        txto.extend(shape(12, 4, &[300, 300]));

        // SCELL: 36-element leaf placed 48x -> validates resident expanded_elements rebuild across
        //        .llcache v6 warm open and identical compute_stamp_eligible mask.
        let mut scell = Vec::new();
        for k in 0..36i32 {
            let x0 = (k % 6) * 200 + 10;
            let y0 = (k / 6) * 200 + 10;
            scell.extend(rect(2, x0, y0, x0 + 120, y0 + 120));
        }

        let mut top = Vec::new();
        for i in 0..16i32 {
            top.extend(sref_at(b"MIX\0", (i % 4) * 4000, (i / 4) * 4000));
            top.extend(sref_at(b"TXTO", 18_000 + (i % 4) * 1000, (i / 4) * 1000));
        }
        for i in 0..48i32 {
            top.extend(sref_at(b"SCEL", (i % 8) * 1600, 18_000 + (i / 8) * 1600));
        }

        let dir = std::env::temp_dir().join(format!(
            "ll-wave-d1-v6-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let gds_path = dir.join("scene.gds");
        let mut raw = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"V6"),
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
        for c in
            [cell(b"MIX\0", mix), cell(b"TXTO", txto), cell(b"SCEL", scell), cell(b"TOP\0", top)]
        {
            raw.extend(c);
        }
        raw.extend(rec(4, 0, &[]));
        fs::write(&gds_path, raw).unwrap();

        let budget = Budget::new(Usage { limit: 128 << 20, ..Default::default() }, None).unwrap();
        let open_with_hit_flag = |cache_dir: PathBuf| -> (GdsDesign<'_>, bool) {
            let hit = Arc::new(Flag::new(false));
            let hit_cb = Arc::clone(&hit);
            let opts = GdsOptions {
                cache: Some(GdsCacheConfig { dir: cache_dir, max_bytes: 32 << 20 }),
                progress: Some(Arc::new(move |p: OpenProgress| {
                    if p.stage == OpenStage::Ready && p.cache_hit {
                        hit_cb.store(true, Ordering::Relaxed);
                    }
                })),
                ..Default::default()
            };
            let design = GdsDesign::open_with_options(&budget, gds_path.clone(), opts).unwrap();
            (design, hit.load(Ordering::Relaxed))
        };

        // 1. Cold open writes .llcache v6; warm open reloads from v6 cache.
        let (cold, cold_hit) = open_with_hit_flag(cache_dir.clone());
        assert!(!cold_hit, "first open must be cold");
        cold.wait_cache_write();
        let (warm, warm_hit) = open_with_hit_flag(cache_dir.clone());
        assert!(warm_hit, "second open must hit .llcache v6");

        // 2. Cold and warm CellInfo must match on shape_extent, shape_layer_words, and
        //    rebuilt non-empty resident expanded_elements!
        assert_eq!(cold.data.cells.len(), warm.data.cells.len());
        let mut saw_expanded = false;
        let mut saw_shape_summary = false;
        for (i, (c, w)) in cold.data.cells.iter().zip(warm.data.cells.iter()).enumerate() {
            assert_eq!(c.shape_extent, w.shape_extent, "cell {i} shape_extent mismatch");
            assert_eq!(
                c.shape_layer_words, w.shape_layer_words,
                "cell {i} shape_layer_words mismatch"
            );
            assert_eq!(
                c.expanded_elements, w.expanded_elements,
                "cell {i} expanded_elements mismatch after warm .llcache open"
            );
            if !w.expanded_elements.is_empty() {
                saw_expanded = true;
            }
            if w.shape_layer_words.is_some() {
                saw_shape_summary = true;
            }
        }
        assert!(saw_expanded, "warm .llcache open must rebuild non-empty expanded_elements");
        assert!(saw_shape_summary, "text-bearing cells must retain shape_layer_words in v6 cache");

        // 3. Render with draw_text_origins=false and true across Cold/Warm/Direct/Cached/Reference.
        let make_req = |mode: EngineMode, prec: u8, draw_text: bool, tok: u64| RgbaRenderRequest {
            root: None,
            max_depth: None,
            generation: format!("v6-p{prec}-{draw_text}-{tok}"),
            token: tok,
            attempt: 1,
            dbu_per_px: Ratio { num: 100, den: 1 },
            anchor_dbu: [0, 0],
            anchor_world_px: [0, 0],
            rect_rel_px: [-16, -16, 256, 304],
            ks: 1,
            precision_px: prec,
            stage: RgbaStage::Center,
            engine_mode: mode,
            exact_strict: false,
            viewport_override: None,
            object_filter: ObjectFilter::default(),
            style: StyleSnapshot {
                background: [10, 12, 14],
                passes: vec![
                    ResolvedPass {
                        layers: vec![Layer(1, 0)],
                        fill: Some(Fill::new([220, 60, 40], 0x3ff0_0000_0000_0000, |s, _| s)),
                        frame: Some([220, 60, 40]),
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(2, 0)],
                        fill: Some(Fill::new([60, 200, 90], 0x3ff0_0000_0000_0000, |s, _| s)),
                        frame: Some([60, 200, 90]),
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(4, 0)],
                        text: Some([250, 230, 60]),
                        width: 1,
                        ..Default::default()
                    },
                ],
                draw_text_origins: draw_text,
                style_revision: tok,
                ..Default::default()
            },
        };
        let render_design = |design: &GdsDesign<'_>,
                             req: &RgbaRenderRequest|
         -> (Vec<Pixel>, u64) {
            let engines = RgbaEngines::default();
            let [x, y, r, _] = req.rect_rel_px;
            let w = (r - x) as usize;
            let pixels = Mutex::new(vec![[0u8; 4]; count(req.rect_rel_px)]);
            let cancel = AtomicBool::new(false);
            let sum = design
                .render_rgba(&engines, req, 128 << 20, 4, &cancel, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = pixels.lock().unwrap();
                        for row in 0..bh {
                            let off = (b - y) as usize * w + row * w + (a - x) as usize;
                            dst[off..off + bw].copy_from_slice(&p.rgba[row * bw..(row + 1) * bw]);
                        }
                    }
                })
                .unwrap();
            assert!(sum.degraded_layers.is_empty());
            (pixels.into_inner().unwrap(), sum.folded_count)
        };

        for prec in [2u8, 254] {
            let q_c_off = make_req(EngineMode::Cached, prec, false, 1);
            let q_d_off = make_req(EngineMode::Direct, prec, false, 1);
            let (cold_c, cold_fold) = render_design(&cold, &q_c_off);
            let (warm_c, warm_fold) = render_design(&warm, &q_c_off);
            let (warm_d, _) = render_design(&warm, &q_d_off);
            assert_eq!(cold_c, warm_c, "Cold Cached != Warm Cached at p={prec}");
            assert_eq!(warm_c, warm_d, "Warm Cached != Warm Direct at p={prec}");
            assert!(
                cold_fold > 0 && cold_fold == warm_fold,
                "MIX must fold safely via shape_extent when draw_text_origins=false (p={prec})"
            );
            // Zero yellow text pixels when draw_text_origins=false!
            assert!(
                !warm_c.iter().any(|p| p[0..3] == [250, 230, 60]),
                "Layer 4 text must draw 0 px when draw_text_origins=false (p={prec})"
            );
            // Toggling draw_text_origins=true redraws text identically across Direct and Cached.
            let q_c_on = make_req(EngineMode::Cached, prec, true, 2);
            let q_d_on = make_req(EngineMode::Direct, prec, true, 2);
            let (warm_c_on, _) = render_design(&warm, &q_c_on);
            let (warm_d_on, _) = render_design(&warm, &q_d_on);
            assert_eq!(warm_c_on, warm_d_on, "Warm Cached != Direct with draw_text_origins=true");
            assert!(
                warm_c_on.iter().any(|p| p[0..3] == [250, 230, 60]),
                "Layer 4 text must appear when draw_text_origins=true (p={prec})"
            );
        }

        // 4. Tampering with the v6 .llcache payload must be rejected cleanly and rebuilt cold.
        let llcache_file = fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "llcache"))
            .expect(".llcache v6 file exists");
        let mut bytes = fs::read(&llcache_file).unwrap();
        let idx = bytes.len() / 2;
        bytes[idx] ^= 0xFF;
        fs::write(&llcache_file, bytes).unwrap();
        let (rebuilt, tampered_hit) = open_with_hit_flag(cache_dir.clone());
        assert!(!tampered_hit, "tampered .llcache v6 must be rejected and rebuilt cold");
        rebuilt.wait_cache_write();
        assert_eq!(rebuilt.data.cells.len(), cold.data.cells.len());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wave_d1_hd_micro_8px_16px_and_col_tiles_1t_8t_16t_32t_parity() {
        // 1. Verify build_col_ranges_capped across 4T/8T/16T/32T and max_cols=4/8.
        assert_eq!(build_col_ranges_capped(0, 1920, 4, 8).len(), 2);
        assert_eq!(build_col_ranges_capped(0, 1920, 8, 8).len(), 2);
        assert_eq!(build_col_ranges_capped(0, 1920, 16, 8).len(), 4);
        assert_eq!(build_col_ranges_capped(0, 1920, 32, 8).len(), 8);
        assert_eq!(build_col_ranges_capped(0, 1920, 32, 4).len(), 4);
        assert_eq!(build_col_ranges_capped(0, 1920, 16, 4).len(), 4);
        assert_eq!(build_col_ranges_capped(0, 1920, 8, 4).len(), 2);
        assert_eq!(build_col_ranges_capped(0, 1920, 32, 1).len(), 1);

        // 2. Build a 1920x576 scene with rects spanning 1..=18 px across 64px column & band seams
        //    so HD(254) ks=1 (8px micro) and ks=2 (16px micro) plus 1T/4T/8T/16T/32T are all exercised.
        let mut top = Vec::new();
        for (idx, side_px) in (1..=18i32).enumerate() {
            let x0 = (idx as i32 * 97 + 60) * 10; // crosses 64px column seams
            let y0 = ((idx as i32 % 8) * 64 + 60) * 10; // crosses 64px band seams
            let lay = ((idx % 2) + 1) as u8;
            top.extend(rect(lay, x0, y0, x0 + side_px * 10, y0 + side_px * 10));
        }
        // Add full-width spanning rects so root_w = 19200 DBU -> covers_quarter = true at dbu_per_px=10.
        top.extend(rect(1, 0, 0, 19200, 40));
        top.extend(rect(2, 0, 5600, 19200, 5660));

        fixture(vec![cell(b"TOP\0", top)], |ctx| {
            ctx.batch.limit = 256 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 10, den: 1 };

            let style = StyleSnapshot {
                background: [11, 13, 17],
                passes: vec![
                    ResolvedPass {
                        layers: vec![Layer(1, 0)],
                        fill: Some(Fill::new([210, 70, 50], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([250, 110, 80]),
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(2, 0)],
                        fill: Some(Fill::new([60, 190, 120], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([100, 240, 160]),
                        width: 1,
                        ..Default::default()
                    },
                ],
                draw_text_origins: false,
                style_revision: 1,
                ..Default::default()
            };
            let rect_wide = [0, 0, 1920, 576];
            let make_req = |prec: u8, ks: u32, mode: EngineMode| RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: format!("d1-p{prec}-k{ks}"),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 10, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: rect_wide,
                ks,
                precision_px: prec,
                stage: RgbaStage::Center,
                engine_mode: mode,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: style.clone(),
            };
            let run_direct = |ctx: &mut RgbaContext<'_>, q: &RgbaRenderRequest| -> Vec<Pixel> {
                let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                let [x, y, r, _] = q.rect_rel_px;
                let w = (r - x) as usize;
                DirectLayerEngine
                    .render(ctx, q, &|p| {
                        if p.rgba.is_empty() {
                            return;
                        }
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = pixels.lock().unwrap();
                        for row in 0..bh {
                            let off = (b - y) as usize * w + row * w + (a - x) as usize;
                            dst[off..off + bw].copy_from_slice(&p.rgba[row * bw..(row + 1) * bw]);
                        }
                    })
                    .unwrap();
                pixels.into_inner().unwrap()
            };

            // (a) HD(254) ks=1 (8px micro) and ks=2 (16px micro) plus Fine(1)/p=2:
            //     Direct == Cached == Reference bit-for-bit!
            for (prec, ks) in [(1u8, 1u32), (2, 1), (254, 1), (254, 2)] {
                ctx.workers = 4;
                let q_c = make_req(prec, ks, EngineMode::Cached);
                let q_d = make_req(prec, ks, EngineMode::Direct);
                let (ref_px, _) = image(ctx, &q_c, None);
                let eng = CachedProgressiveEngine::default();
                let (cached_px, _) = image(ctx, &q_c, Some(&eng));
                let direct_px = run_direct(ctx, &q_d);
                assert_eq!(cached_px, ref_px, "Cached != Reference at p={prec} ks={ks}");
                assert_eq!(cached_px, direct_px, "Cached != Direct at p={prec} ks={ks}");
            }
            // Confirm HD(254) ks=1 renders 6px rects via micro (distinct from Fine(1)'s hollow frame).
            let (hd_px, _) = image(ctx, &make_req(254, 1, EngineMode::Cached), None);
            let (fine_px, _) = image(ctx, &make_req(1, 1, EngineMode::Cached), None);
            assert_ne!(hd_px, fine_px, "HD(254) 8px micro folding must differ from Fine(1) 2px");

            // (b) 1T == 4T == 8T == 16T == 32T parity + expected col_tiles & stripe_rows.
            for prec in [1u8, 2, 254] {
                let q_c = make_req(prec, 1, EngineMode::Cached);
                ctx.workers = 1;
                let eng_1 = CachedProgressiveEngine::default();
                let (px_1, _) = image(ctx, &q_c, Some(&eng_1));
                assert_eq!(eng_1.last_col_tiles.load(Ordering::Relaxed), 1);

                for (workers, exp_cols, exp_rows) in
                    [(4usize, 2usize, 2usize), (8, 2, 1), (16, 4, 1), (32, 8, 1)]
                {
                    ctx.workers = workers;
                    let eng = CachedProgressiveEngine::default();
                    let (px_n, _) = image(ctx, &q_c, Some(&eng));
                    assert_eq!(
                        eng.last_col_tiles.load(Ordering::Relaxed),
                        exp_cols,
                        "workers={workers} p={prec} expected {exp_cols} col_tiles"
                    );
                    assert_eq!(
                        eng.last_stripe_rows.load(Ordering::Relaxed),
                        exp_rows,
                        "workers={workers} p={prec} expected {exp_rows} stripe_rows"
                    );
                    assert_eq!(px_n, px_1, "Cached {workers}T != 1T at p={prec}");
                }
            }
        });
    }

    #[test]
    fn wave_d1_llcache_v6_65_layers_trimmed_words_and_all_zero_reject() {
        use std::sync::atomic::AtomicBool as Flag;

        let sref_at = |name: &[u8], ox: i32, oy: i32| {
            [rec(10, 0, &[]), rec(18, 6, name), xy(&[ox, oy]), rec(17, 0, &[])].concat()
        };

        // Leaf cell TXL0 uses ONLY layer 0 (1 rect + 1 TEXT). Since TOP uses 65 layers (0..=64),
        // Graph trims trailing zero words on TXL0 so `node.layer_words.len() == 1` while
        // `expected_word_len == 2`.
        let mut txl0 = Vec::new();
        txl0.extend(rect(0, 0, 0, 100, 100));
        txl0.extend(shape(12, 0, &[200, 200]));

        let mut top = Vec::new();
        top.extend(sref_at(b"TXL0", 0, 0));
        for lay in 0..65u8 {
            top.extend(rect(lay, i32::from(lay) * 20, 400, i32::from(lay) * 20 + 10, 410));
        }

        let dir = std::env::temp_dir().join(format!(
            "ll-wave-d1-65l-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let gds_path = dir.join("layers65.gds");
        let mut raw = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"L65\0"),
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
        raw.extend(cell(b"TXL0", txl0));
        raw.extend(cell(b"TOP\0", top));
        raw.extend(rec(4, 0, &[]));
        fs::write(&gds_path, &raw).unwrap();

        let budget = Budget::new(Usage { limit: 128 << 20, ..Default::default() }, None).unwrap();
        let open_with_hit = || -> (GdsDesign<'_>, bool) {
            let hit = Arc::new(Flag::new(false));
            let hit_cb = Arc::clone(&hit);
            let opts = GdsOptions {
                cache: Some(GdsCacheConfig { dir: cache_dir.clone(), max_bytes: 32 << 20 }),
                progress: Some(Arc::new(move |p: OpenProgress| {
                    if p.stage == OpenStage::Ready && p.cache_hit {
                        hit_cb.store(true, Ordering::Relaxed);
                    }
                })),
                ..Default::default()
            };
            let design = GdsDesign::open_with_options(&budget, gds_path.clone(), opts).unwrap();
            (design, hit.load(Ordering::Relaxed))
        };

        let (cold, cold_hit) = open_with_hit();
        assert!(!cold_hit);
        cold.wait_cache_write();
        let (warm, warm_hit) = open_with_hit();
        assert!(warm_hit, "65-layer design with trimmed node.layer_words must hit .llcache v6");
        assert_eq!(warm.data.graph.layers().len(), 65);

        let txl0_id = (1..warm.data.graph.node_count())
            .find(|&id| warm.data.graph.node(id as u32).is_some_and(|n| n.name == b"TXL0"))
            .expect("TXL0 exists");
        assert_eq!(
            warm.data.graph.node(txl0_id as u32).unwrap().layer_words.len(),
            1,
            "Graph trims trailing zero word on TXL0"
        );
        assert_eq!(
            warm.data.cells[txl0_id].shape_layer_words.as_deref(),
            Some([1u64, 0u64].as_slice())
        );

        // Verify validate_cached_metadata rejects:
        // (a) tampered high word bit outside trimmed node.layer_words (P1.1), and
        // (b) all-zero shape_layer_words when sub_shapes == true (P2.6).
        let clone_cells = |src: &[CellInfo]| -> Vec<CellInfo> {
            src.iter()
                .map(|c| CellInfo {
                    own: c.own,
                    extent: c.extent,
                    shape_extent: c.shape_extent,
                    shape_layer_words: c.shape_layer_words.clone(),
                    flatten_work: c.flatten_work,
                    reachable: c.reachable,
                    safe: c.safe,
                    has_own_shapes: c.has_own_shapes,
                    has_own_text: c.has_own_text,
                    has_subtree_shapes: c.has_subtree_shapes,
                    has_subtree_text: c.has_subtree_text,
                    has_subtree_external: c.has_subtree_external,
                    has_children: c.has_children,
                    max_text_mag_um: c.max_text_mag_um,
                    max_default_text_scale: c.max_default_text_scale,
                    has_default_text: c.has_default_text,
                    has_abs_mag_text: c.has_abs_mag_text,
                    layers: c.layers.clone(),
                    own_layers: c.own_layers.clone(),
                    disk_layers: c.disk_layers.clone(),
                    own_elements: c.own_elements.clone(),
                    expanded_elements: c.expanded_elements.clone(),
                    expanded: c.expanded.clone(),
                    own_expanded: c.own_expanded.clone(),
                    virtual_expanded: c.virtual_expanded.clone(),
                    virtual_elements: c.virtual_elements.clone(),
                    page_spans: c.page_spans.clone(),
                    chunks: {
                        assert!(c.chunks.is_empty());
                        Vec::new()
                    },
                })
                .collect()
        };
        let file_len = raw.len() as u64;
        let mut tampered_high = clone_cells(&warm.data.cells);
        tampered_high[txl0_id].shape_layer_words = Some(vec![1u64, 1u64].into_boxed_slice());
        assert!(
            crate::gds_design::cache::validate_cached_metadata(
                &warm.data.graph,
                &warm.data.payloads,
                &warm.data.segments,
                &warm.data.index,
                &mut tampered_high,
                &warm.data.stats,
                file_len,
            )
            .is_err(),
            "tampered high-word bit beyond trimmed node.layer_words must be rejected"
        );

        let mut tampered_zero = clone_cells(&warm.data.cells);
        tampered_zero[txl0_id].shape_layer_words = Some(vec![0u64, 0u64].into_boxed_slice());
        assert!(
            crate::gds_design::cache::validate_cached_metadata(
                &warm.data.graph,
                &warm.data.payloads,
                &warm.data.segments,
                &warm.data.index,
                &mut tampered_zero,
                &warm.data.stats,
                file_len,
            )
            .is_err(),
            "all-zero shape_layer_words with sub_shapes==true must be rejected"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wave_d1_crop_reuse_and_incremental_max_halo_parity() {
        use super::rgba_direct::LAST_DIRECT_STAMP_HITS;

        let sref_at = |name: &[u8], ox: i32, oy: i32| {
            [rec(10, 0, &[]), rec(18, 6, name), xy(&[ox, oy]), rec(17, 0, &[])].concat()
        };

        // SLF: 36 rects (12x12 px at dbu_per_px=100), placed 48x in 6x8 grid -> eligible on full
        // viewport (48 >= 32), ineligible on 1/4-area crop (48 / 4 = 12 < 32).
        let mut slf = Vec::new();
        for k in 0..36i32 {
            let x0 = (k % 6) * 200 + 17;
            let y0 = (k / 6) * 200 + 13;
            let lay = if k < 24 { 1 } else { 2 };
            slf.extend(rect(lay, x0, y0, x0 + 110, y0 + 110));
        }
        let mut top = Vec::new();
        for i in 0..48i32 {
            let col = i % 8;
            let row = i / 8;
            // Non-grid-aligned offsets so quantized stamp pixels differ measurably from unquantized Direct.
            top.extend(sref_at(b"SLF\0", col * 2400 + (i % 7) * 19, row * 2400 + (i % 5) * 23));
        }

        fixture(vec![cell(b"SLF\0", slf), cell(b"TOP\0", top)], |ctx| {
            ctx.workers = 4;
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 100, den: 1 };

            let make_pass = |layer: u16, rgb: [u8; 3], width: u16| ResolvedPass {
                layers: vec![Layer(layer, 0)],
                fill: Some(Fill::new(rgb, 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d))),
                frame: Some(rgb),
                width,
                ..Default::default()
            };
            let make_req = |rect_rel_px: Rect,
                            passes: Vec<ResolvedPass>,
                            mode: EngineMode,
                            tok: u64| RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: format!("p1-2-{tok}"),
                token: tok,
                attempt: 1,
                dbu_per_px: Ratio { num: 100, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px,
                ks: 1,
                precision_px: 254,
                stage: RgbaStage::Center,
                engine_mode: mode,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: StyleSnapshot {
                    background: [9, 11, 15],
                    passes,
                    draw_text_origins: false,
                    style_revision: tok,
                    ..Default::default()
                },
            };
            let run_direct = |ctx: &RgbaContext<'_>, q: &RgbaRenderRequest| -> (Vec<Pixel>, u64) {
                let pixels = Mutex::new(vec![[0; 4]; count(q.rect_rel_px)]);
                let [x, y, r, _] = q.rect_rel_px;
                let w = (r - x) as usize;
                LAST_DIRECT_STAMP_HITS.store(0, Ordering::Relaxed);
                DirectLayerEngine
                    .render(ctx, q, &|p| {
                        if p.rgba.is_empty() {
                            return;
                        }
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = pixels.lock().unwrap();
                        for row in 0..bh {
                            let off = (b - y) as usize * w + row * w + (a - x) as usize;
                            dst[off..off + bw].copy_from_slice(&p.rgba[row * bw..(row + 1) * bw]);
                        }
                    })
                    .unwrap();
                (pixels.into_inner().unwrap(), LAST_DIRECT_STAMP_HITS.load(Ordering::Relaxed))
            };

            let full_rect = [0, 0, 224, 192];
            let quarter_crop = [0, 0, 112, 96];
            let p1 = make_pass(1, [220, 70, 50], 1);
            let p2_same = make_pass(2, [60, 200, 110], 1);
            let p2_mid = make_pass(2, [60, 200, 110], 8);
            let p2_wide = make_pass(2, [60, 200, 110], 30);

            // (a) Full render uses stamps, then contained 1/4-area crop on the SAME persistent
            //     CachedProgressiveEngine must detect stamp_eligible change and match Direct.
            let persistent = CachedProgressiveEngine::default();
            let q_full_c = make_req(full_rect, vec![p1.clone()], EngineMode::Cached, 1);
            let q_full_d = make_req(full_rect, vec![p1.clone()], EngineMode::Direct, 1);
            let (full_c, _) = image(ctx, &q_full_c, Some(&persistent));
            let (full_d, d_full_hits) = run_direct(ctx, &q_full_d);
            assert!(persistent.last_stamp_hits.load(Ordering::Relaxed) > 0);
            assert!(d_full_hits > 0);
            assert_eq!(full_c, full_d);

            persistent.last_stamp_hits.store(u64::MAX, Ordering::Relaxed);
            let q_crop_c = make_req(quarter_crop, vec![p1.clone()], EngineMode::Cached, 2);
            let q_crop_d = make_req(quarter_crop, vec![p1.clone()], EngineMode::Direct, 2);
            let (crop_c, _) = image(ctx, &q_crop_c, Some(&persistent));
            let (crop_d, d_crop_hits) = run_direct(ctx, &q_crop_d);
            assert_eq!(d_crop_hits, 0, "1/4 crop scales 48->12 < 32 so Direct skips stamps");
            assert_eq!(
                persistent.last_stamp_hits.load(Ordering::Relaxed),
                0,
                "1/4 crop must rebuild Center without stale full-rect stamps"
            );
            assert_eq!(crop_c, crop_d, "1/4 contained crop Cached != Direct");

            // (b) Incremental layer toggle with same max_halo vs changed max_halo (width=8 and width=30).
            let eng = CachedProgressiveEngine::default();
            let _ = image(
                ctx,
                &make_req(full_rect, vec![p1.clone()], EngineMode::Cached, 10),
                Some(&eng),
            );
            assert!(eng.last_stamp_hits.load(Ordering::Relaxed) > 0);

            // Same width (max_halo = Some(3)) -> stays reusable and matches Direct.
            let q_same_c =
                make_req(full_rect, vec![p1.clone(), p2_same.clone()], EngineMode::Cached, 11);
            let q_same_d = make_req(full_rect, vec![p1.clone(), p2_same], EngineMode::Direct, 11);
            let (same_c, _) = image(ctx, &q_same_c, Some(&eng));
            let (same_d, _) = run_direct(ctx, &q_same_d);
            assert_eq!(same_c, same_d, "same max_halo incremental Cached != Direct");

            // Wider pass (max_halo = Some(8)) -> Geometry invalidates cleanly and matches Direct.
            let q_mid_c =
                make_req(full_rect, vec![p1.clone(), p2_mid.clone()], EngineMode::Cached, 12);
            let q_mid_d = make_req(full_rect, vec![p1.clone(), p2_mid], EngineMode::Direct, 12);
            let (mid_c, _) = image(ctx, &q_mid_c, Some(&eng));
            let (mid_d, _) = run_direct(ctx, &q_mid_d);
            assert_eq!(mid_c, mid_d, "changed max_halo=8 Cached != Direct");

            // Pass width=30 (> STAMP_MAX_HALO=24 -> max_halo=None) -> Geometry invalidates cleanly.
            let q_wide_c =
                make_req(full_rect, vec![p1.clone(), p2_wide.clone()], EngineMode::Cached, 13);
            let q_wide_d = make_req(full_rect, vec![p1, p2_wide], EngineMode::Direct, 13);
            let (wide_c, _) = image(ctx, &q_wide_c, Some(&eng));
            let (wide_d, wd_hits) = run_direct(ctx, &q_wide_d);
            assert_eq!(wd_hits, 0);
            assert_eq!(eng.last_stamp_hits.load(Ordering::Relaxed), 0);
            assert_eq!(wide_c, wide_d, "disabled max_halo=None Cached != Direct");
        });
    }

    #[test]
    fn wave_d1_max_depth_hidden_text_mixed_leaf_stamp_parity() {
        use super::rgba_direct::LAST_DIRECT_STAMP_HITS;

        let sref_at = |name: &[u8], ox: i32, oy: i32| {
            [rec(10, 0, &[]), rec(18, 6, name), xy(&[ox, oy]), rec(17, 0, &[])].concat()
        };

        // MLEAF: 36 small Layer 1 shapes within [0,0..1200,1200] (12x12 px <= 62 px at dbu_per_px=100)
        //        PLUS distant hidden Layer 4 TEXT at [10_000, 10_000] (100x100 px > 64*ks!).
        // Under max_depth=Some(2) & draw_text_origins=false, `has_frame` uses `info.extent`
        // (100x100 px -> `small == false`), while `fold_extent` is 12x12 px (stamp-eligible!).
        let mut mleaf = Vec::new();
        for k in 0..36i32 {
            let x0 = (k % 6) * 200 + 13;
            let y0 = (k / 6) * 200 + 19;
            mleaf.extend(rect(1, x0, y0, x0 + 120, y0 + 120));
        }
        mleaf.extend(shape(12, 4, &[10_000, 10_000]));

        // TOP places MLEAF 64x at level=1 (< max_depth=Some(2) so CellAction::Full, while
        // `max_depth.is_some()` activates `has_frame` and makes `small[mleaf] == false`).
        let mut top = Vec::new();
        for i in 0..64i32 {
            let col = i % 8;
            let row = i / 8;
            top.extend(sref_at(b"MLEF", col * 1600 + (i % 7) * 19, row * 1600 + (i % 5) * 23));
        }

        fixture(vec![cell(b"MLEF", mleaf), cell(b"TOP\0", top)], |ctx| {
            ctx.workers = 4;
            ctx.batch.limit = 128 << 20;
            ctx.batch.cache = Arc::new(PageCache::with_budgets(64 << 20, 0, 0));
            ctx.batch.view.grid.center = [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }];
            ctx.batch.view.grid.dbu_per_pixel = Ratio { num: 100, den: 1 };

            let rect_px = [-16, -16, 256, 256];
            let style = StyleSnapshot {
                background: [8, 10, 14],
                passes: vec![
                    ResolvedPass {
                        layers: vec![Layer(1, 0)],
                        fill: Some(Fill::new([220, 75, 55], 0x3fe0_0000_0000_0000, |s, d| {
                            s.midpoint(d)
                        })),
                        frame: Some([220, 75, 55]),
                        width: 1,
                        ..Default::default()
                    },
                    ResolvedPass {
                        layers: vec![Layer(4, 0)],
                        text: Some([250, 220, 70]),
                        width: 1,
                        ..Default::default()
                    },
                ],
                draw_text_origins: false,
                cell_frames: Some(laylark_raster::rgba::CellFrameStyle {
                    cell_stroke: [90, 150, 220],
                    cell_fill: None,
                    ext_stroke: [220, 150, 90],
                    ext_fill: None,
                    dash: Vec::new(),
                    visible_layers: vec![Layer(1, 0), Layer(4, 0)],
                }),
                style_revision: 1,
                ..Default::default()
            };
            let make_req = |mode: EngineMode| RgbaRenderRequest {
                root: None,
                max_depth: Some(2),
                generation: "p1-3-maxdepth".into(),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 100, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: rect_px,
                ks: 1,
                precision_px: 2,
                stage: RgbaStage::Center,
                engine_mode: mode,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: style.clone(),
            };
            let q_c = make_req(EngineMode::Cached);
            let q_d = make_req(EngineMode::Direct);

            let cached_eng = CachedProgressiveEngine::default();
            let (cached_px, _) = image(ctx, &q_c, Some(&cached_eng));

            let pixels = Mutex::new(vec![[0; 4]; count(rect_px)]);
            let [x, y, r, _] = rect_px;
            let w = (r - x) as usize;
            LAST_DIRECT_STAMP_HITS.store(0, Ordering::Relaxed);
            DirectLayerEngine
                .render(ctx, &q_d, &|p| {
                    if p.rgba.is_empty() {
                        return;
                    }
                    let [a, b, c, d] = p.rect_rel_px;
                    let bw = (c - a) as usize;
                    let bh = (d - b) as usize;
                    let mut dst = pixels.lock().unwrap();
                    for row in 0..bh {
                        let off = (b - y) as usize * w + row * w + (a - x) as usize;
                        dst[off..off + bw].copy_from_slice(&p.rgba[row * bw..(row + 1) * bw]);
                    }
                })
                .unwrap();
            let direct_px = pixels.into_inner().unwrap();
            let direct_hits = LAST_DIRECT_STAMP_HITS.load(Ordering::Relaxed);

            assert!(direct_hits > 0, "Direct must stamp MLEAF under max_depth=Some(2)");
            assert!(
                cached_eng.last_stamp_hits.load(Ordering::Relaxed) > 0,
                "Cached must defer & stamp MLEAF under max_depth=Some(2) even when full extent > 64px"
            );
            assert_eq!(
                cached_px, direct_px,
                "Cached != Direct for max_depth=Some(2) hidden-text mixed leaf"
            );
        });
    }

    #[test]
    fn wave_d1_stamp_topology_cache_bounds_invalid_root_and_eviction() {
        let sref_at = |name: &[u8], ox: i32, oy: i32| {
            [rec(10, 0, &[]), rec(18, 6, name), xy(&[ox, oy]), rec(17, 0, &[])].concat()
        };
        let mut cells_raw = Vec::new();
        let mut top = Vec::new();
        let names: [&[u8]; 6] = [b"C1\0\0", b"C2\0\0", b"C3\0\0", b"C4\0\0", b"C5\0\0", b"C6\0\0"];
        for (i, &name) in names.iter().enumerate() {
            cells_raw.push(cell(name, rect(1, 0, 0, 50, 50)));
            top.extend(sref_at(name, i as i32 * 100, 0));
        }
        cells_raw.push(cell(b"TOP\0", top));

        fixture(cells_raw, |ctx| {
            let cache = Mutex::new(BTreeMap::new());
            let source = match ctx.scene.source {
                Source::Packed(b) => Source::Packed(b),
                Source::Spilled(s, d, l) => Source::Spilled(s, d, l),
                Source::File(f, p, n, c) => Source::File(f, p, n, c),
            };
            let shared = Shared {
                tiles: ctx.scene.tiles,
                graph: ctx.scene.graph,
                index: ctx.scene.index,
                stats: ctx.scene.stats,
                cells: ctx.scene.cells,
                segments: ctx.scene.segments.clone(),
                content: ctx.scene.content,
                source,
                stamp_topos: Some(&cache),
            };

            // Invalid/out-of-range roots must return empty without polluting cache.
            let t0 = shared.stamp_topology(Some(0), &[0]);
            let toob = shared.stamp_topology(Some(9999), &[9999]);
            assert_eq!(t0.root_extent(), Extent::Empty);
            assert_eq!(toob.root_extent(), Extent::Empty);
            assert_eq!(t0.approx_bytes(), std::mem::size_of::<laylark_raster::StampTopology>());
            assert_eq!(cache.lock().unwrap().len(), 0, "invalid roots must not be cached");

            // Insert default root `None` + 6 valid subcell roots: cache stays <= MAX_STAMP_TOPOS (4)
            // and retains `None`.
            let default_topo = shared.stamp_topology(None, shared.graph.roots());
            assert!(
                default_topo.approx_bytes() > std::mem::size_of::<laylark_raster::StampTopology>()
            );
            for id in 1..shared.cells.len() as u32 {
                let _ = shared.stamp_topology(Some(id), &[id]);
                let map = cache.lock().unwrap();
                assert!(
                    map.len() <= laylark_raster::stamp::MAX_STAMP_TOPOS,
                    "stamp_topos exceeded MAX_STAMP_TOPOS"
                );
                assert!(map.contains_key(&None), "default root None must be retained on eviction");
            }
        });
    }
}
