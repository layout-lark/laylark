//! Mode A. Rasterize a bounded window of layers in parallel, then blend
//! each ready prefix in style order and publish 64-row bands.
use super::rgba_reference::*;
#[cfg(test)]
use super::{Bounds, Source};
use super::{Budget, Error, Layer, Usage};
use laylark_raster::rgba::{WaveMask, background};
use laylark_raster::rgba_direct::{
    LayerPlanner, LayerSource, RgbaPageStore, SceneView, SharedLeaves, plan,
};
#[cfg(test)]
use laylark_raster::stamp::compute_stamp_eligible;
use laylark_raster::stamp::{SharedStamps, compute_stamp_eligible_with_topology, stamp_max_halo};
use laylark_view::Result;
use laylark_view::session::Viewport;
#[cfg(test)]
use laylark_view::traverse::Inventory;

#[cfg(test)]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};

const WAVE: usize = 10;

#[cfg(test)]
pub(super) static LAST_DIRECT_LEAF_HITS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
pub(super) static LAST_DIRECT_STAMP_HITS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct DirectLayerEngine;

#[cfg(test)]
struct DirectSceneInv<'a>(&'a super::Shared<'a>);

#[cfg(test)]
impl Inventory for DirectSceneInv<'_> {
    fn segment(&self, _: u32, h: laylark_record::Hash) -> Option<&laylark_record::Segment> {
        self.0.segments.get(&h).copied()
    }
    fn has_page(&self, _: laylark_record::Hash) -> bool {
        false
    }
    fn companion(&self, node: u32, page: u32) -> Option<&[laylark_record::graph::Placement]> {
        match self.0.source {
            super::Source::File(_, payloads, ..) => {
                payloads.placements.get(&(node, page)).map(Vec::as_slice)
            }
            _ => None,
        }
    }
}

struct DirectSource<'a> {
    ctx: &'a RgbaContext<'a>,
    leaves: SharedLeaves,
    stamps: SharedStamps,
    stamp_eligible: Vec<bool>,
}

impl LayerSource for DirectSource<'_> {
    fn scene(&self) -> SceneView<'_> {
        self.ctx.scene()
    }
    fn view(&self) -> Viewport {
        self.ctx.view()
    }
    fn cancel(&self) -> &std::sync::atomic::AtomicBool {
        self.ctx.cancel()
    }
    fn shared_leaves(&self) -> Option<&SharedLeaves> {
        Some(&self.leaves)
    }
    fn shared_stamps(&self) -> Option<&SharedStamps> {
        self.stamps.enabled().then_some(&self.stamps)
    }
    fn stamp_eligible(&self) -> Option<&[bool]> {
        (!self.stamp_eligible.is_empty()).then_some(self.stamp_eligible.as_slice())
    }
    fn with_layer_workers<'b, R>(
        &self,
        band: usize,
        layer: Layer,
        attempt: u32,
        budget: &'b Budget<'b>,
        run: impl FnOnce(&dyn LayerPlanner, &mut dyn RgbaPageStore) -> Result<R>,
    ) -> Result<R> {
        self.ctx.with_layer_workers(band, layer, attempt, budget, run)
    }
}

fn check(ctx: &RgbaContext<'_>) -> Result<()> {
    if ctx.cancelled() { Err(Error::Stale) } else { Ok(()) }
}

impl RgbaStreamEngine for DirectLayerEngine {
    fn render(
        &self,
        ctx: &RgbaContext<'_>,
        q: &RgbaRenderRequest,
        publish: &PublishRgba<'_>,
    ) -> Result<RgbaStreamSummary> {
        check(ctx)?;
        let [w, h] =
            q.dimensions().map_err(|_| Error::Protocol("invalid direct render dimensions"))?;
        let count = h.div_ceil(ROWS);
        let passes = plan(ctx, q)?;
        let cell_frames = q.resolved_cell_frames(ctx.scene.graph);
        let frame_halo = q.ks.max(3) as u16;
        let frame_passes = cell_frames.as_ref().map(|cf| [cf.pass(false), cf.pass(true)]);
        let workers = ctx.workers.max(1);
        let bg = if q.style.transparent_bg {
            [0, 0, 0, 0]
        } else {
            let mut px = background(q.style.background);
            px[3] = 0;
            px
        };
        let mut summary = RgbaStreamSummary { active_engine: "direct", ..Default::default() };
        let wave = if passes.len() <= 12 {
            passes.len().div_ceil(2).max(1)
        } else {
            workers.clamp(WAVE, 14)
        };
        // The mailbox granularity does not determine the traversal granularity.
        // Bound the entire wave, including masks held across thread joins.
        let bytes = ctx.worker_bytes() * workers as u64;
        let candidate_leaves = SharedLeaves::for_budget(bytes);
        let leaves_bytes = candidate_leaves.total_cap() as u64;
        // Deduct the shared leaf cache cap from the available byte pool; disable it
        // cleanly when memory headroom is too tight to preserve worker budgets.
        let (leaves, effective_bytes) =
            if leaves_bytes > 0 && bytes > leaves_bytes.saturating_mul(2) {
                (candidate_leaves, bytes - leaves_bytes)
            } else {
                (SharedLeaves::new(0), bytes)
            };
        let halo = passes.iter().map(|p| p.halo as usize).max().unwrap_or(3);
        let eff_filter = q.effective_filter(ctx.scene.graph);
        let unified_max_halo =
            stamp_max_halo(&q.style.passes, eff_filter, q.style.draw_text_origins, q.ks);
        let candidate_stamps = if !q.exact_strict
            && q.precision_px >= 2
            && eff_filter.shapes
            && unified_max_halo.is_some()
        {
            SharedStamps::for_budget(effective_bytes, ctx.worker_bytes())
        } else {
            SharedStamps::new(0)
        };
        let stamps_bytes = candidate_stamps.total_cap() as u64;
        let (stamps, effective_bytes) =
            if stamps_bytes > 0 && effective_bytes > stamps_bytes.saturating_mul(2) {
                (candidate_stamps, effective_bytes - stamps_bytes)
            } else {
                (SharedStamps::new(0), effective_bytes)
            };
        let stamp_eligible = if stamps.enabled()
            && let Some(max_halo) = unified_max_halo
        {
            let topo = ctx.scene.stamp_topology(q.root, q.roots(ctx.scene.graph));
            compute_stamp_eligible_with_topology(
                &topo,
                ctx.scene.cells,
                ctx.scene.stats,
                ctx.batch.view,
                Some(q.rect_rel_px),
                q.precision_px,
                q.ks,
                q.exact_strict,
                q.max_depth,
                eff_filter,
                !ctx.scene.index.provenance.is_empty(),
                max_halo,
            )
        } else {
            Vec::new()
        };
        let shared_per_worker =
            (leaves.total_cap() as u64 + stamps.total_cap() as u64).div_ceil(workers as u64);
        let direct_src = DirectSource { ctx, leaves, stamps, stamp_eligible };
        let stride = ((w + 2 * halo).next_multiple_of(64) * 9 / 8) as u64;
        let cap = (effective_bytes / 2 / wave as u64).min(4 << 20);
        let bands = ((cap / stride) as usize).saturating_sub(2 * halo).div_euclid(ROWS).max(1);
        let groups = band_groups(count, bands);
        let chunks = ctx
            .scene
            .cells
            .iter()
            .flat_map(|c| &c.chunks)
            .filter(|c| !c.invisible_at(ctx.batch.view, q.precision_px))
            .count()
            .max(1);
        let weights: Vec<_> = passes
            .iter()
            .map(|p| {
                let expanded = p
                    .layers
                    .iter()
                    .flat_map(|(layer, _)| {
                        q.roots(ctx.scene.graph).iter().filter_map(|&root| {
                            ctx.scene.cells[root as usize].expanded.get(layer).copied()
                        })
                    })
                    .fold(0u64, u64::saturating_add);
                pass_weight(expanded)
            })
            .collect();
        let total = weights
            .iter()
            .copied()
            .fold(0u64, u64::saturating_add)
            .max(1)
            .saturating_mul(groups.len() as u64);
        let progress = RenderProgress::new(total, count, publish);
        for group in groups {
            let first = group.start;
            let last = group.end;
            let mut area = band_rect(q, first);
            area[3] = band_rect(q, last - 1)[3];
            let rows = (area[3] - area[1]) as usize;
            let mut rgba = alloc_pixels(w * rows, bg)?;
            let band_bits = (u128::MAX << first) & (u128::MAX >> (128 - last));
            let footprint = stride * (rows + 2 * halo) as u64;
            let window = (workers * 4)
                .min(passes.len())
                .min((effective_bytes / 4 / footprint) as usize)
                .max(1);
            // Workers own the in-progress raster. Reserve the queued images,
            // shared leaves, and comparison bands outside their local leases.
            let held = (w * rows * 8) as u64 + (window - 1) as u64 * footprint;
            let limit = ctx
                .worker_bytes()
                .saturating_sub(shared_per_worker)
                .saturating_sub(held.div_ceil(workers as u64));
            let mut dirty = 0u128;
            let last_preview = std::cell::Cell::new(std::time::Instant::now());
            let mut preview_end = 0;
            let advance = |value: u64, notify: bool| {
                progress.advance(
                    value,
                    (notify && q.stage == RgbaStage::Center).then_some(RgbaPatch {
                        progress_done: 0,
                        progress_total: 0,
                        rect_rel_px: [0; 4],
                        rgba: &[],
                        complete: false,
                        attempt: q.attempt,
                        codec: 0,
                    }),
                );
            };
            let mut compose = |start: usize,
                               masks: &[Option<&WaveMask>],
                               active: &[&[Layer]],
                               speculative: bool|
             -> Result<Vec<Layer>> {
                let end = start + masks.len();
                let complete = !speculative && end == passes.len();
                // A later layer can finish first. Blend those ready masks in
                // style order on a temporary copy, never on the committed
                // prefix. Do not roll the preview back as gaps close.
                let mut temporary;
                let rgba = if speculative {
                    temporary = rgba.clone();
                    &mut temporary
                } else {
                    &mut rgba
                };
                let batch = &passes[start..end];
                let frame_masks: Option<[Option<WaveMask>; 2]> = if complete
                    && let Some(cf) = &cell_frames
                {
                    let fbudget = Budget::new(
                        Usage { limit: ctx.worker_bytes(), ..Default::default() },
                        None,
                    )?;
                    let [t0, t1] = rasterize_cell_frames(ctx, q, cf, &fbudget, area, frame_halo)?;
                    Some([t0.map(WaveMask::take), t1.map(WaveMask::take)])
                } else {
                    None
                };
                let frame_masks_ref = frame_masks.as_ref();
                let frame_passes_ref = frame_passes.as_ref();
                let chunk = (last - first).div_ceil(workers) * ROWS * w;
                let mut inked_batch = vec![false; batch.len()];
                std::thread::scope(|scope| -> Result<()> {
                    let mut jobs = Vec::new();
                    for (j, slice) in rgba.chunks_mut(chunk).enumerate() {
                        jobs.push(scope.spawn(move || -> Result<(u128, Vec<bool>)> {
                            let mut changed = 0;
                            let mut local_inked = vec![false; batch.len()];
                            for (i, dst) in slice.chunks_mut(w * ROWS).enumerate() {
                                check(ctx)?;
                                let row = j * chunk / w + i * ROWS;
                                let band = first + row / ROWS;
                                let old =
                                    (!complete && !speculative && q.stage == RgbaStage::Center)
                                        .then(|| dst.to_vec());
                                for (k, (pass, mask)) in batch.iter().zip(masks).enumerate() {
                                    if let Some(mask) = mask
                                        && mask.compose_rows_ink(
                                            pass.style,
                                            &q.style,
                                            q.anchor_world_px,
                                            q.ks,
                                            pass.halo,
                                            row..row + dst.len() / w,
                                            dst,
                                            ctx.batch.cancel,
                                        )?
                                    {
                                        local_inked[k] = true;
                                    }
                                }
                                if let (Some(fms), Some(fps)) = (frame_masks_ref, frame_passes_ref)
                                {
                                    for (fp, fm) in fps.iter().zip(fms.iter()) {
                                        if let Some(fm) = fm {
                                            fm.compose_rows(
                                                fp,
                                                &q.style,
                                                q.anchor_world_px,
                                                q.ks,
                                                frame_halo,
                                                row..row + dst.len() / w,
                                                dst,
                                                ctx.batch.cancel,
                                            )?;
                                        }
                                    }
                                }
                                if complete && !q.style.transparent_bg {
                                    for px in dst.iter_mut() {
                                        if px[3] == 0 {
                                            px[3] = 128;
                                        }
                                    }
                                }
                                if complete
                                    || speculative
                                    || old.is_some_and(|pixels| pixels != dst)
                                {
                                    changed |= 1u128 << band;
                                }
                            }
                            Ok((changed, local_inked))
                        }));
                    }
                    for job in jobs {
                        let (c, local_inked) = job.join().map_err(|_| Error::Stale)??;
                        dirty |= c;
                        for (dst_flag, src_flag) in inked_batch.iter_mut().zip(local_inked) {
                            *dst_flag |= src_flag;
                        }
                    }
                    Ok(())
                })?;
                if complete
                    || speculative
                    || (q.stage == RgbaStage::Center
                        && end >= preview_end
                        && (end % wave == 0 || last_preview.get().elapsed().as_millis() >= 120))
                {
                    last_preview.set(std::time::Instant::now());
                    preview_end = end;
                    for i in center_order(last - first) {
                        let band = first + i;
                        if dirty & (1u128 << band) == 0 {
                            continue;
                        }
                        check(ctx)?;
                        dirty &= !(1u128 << band);
                        let offset = i * ROWS * w;
                        progress.advance(
                            0,
                            Some(RgbaPatch {
                                rect_rel_px: band_rect(q, band),
                                attempt: q.attempt,
                                codec: 0,
                                progress_done: 0,
                                progress_total: 0,
                                rgba: &rgba[offset..rgba.len().min(offset + ROWS * w)],
                                complete,
                            }),
                        );
                    }
                }
                let mut drawn = Vec::new();
                if !speculative {
                    for (inked, layers) in inked_batch.into_iter().zip(active) {
                        if inked {
                            drawn.extend_from_slice(layers);
                        }
                    }
                }
                Ok(drawn)
            };
            // Hand out a new pass for every retired mask. An expensive pass
            // delays ordered blending, never all workers at a wave boundary.
            let (dispatch, tasks) = mpsc::channel::<usize>();
            let tasks = Mutex::new(tasks);
            let (send, results) = mpsc::channel();
            let run = |i: usize, paid: &mut u64| -> Result<_> {
                check(ctx)?;
                let pass = &passes[i];
                if pass.bands & band_bits == 0 {
                    return Ok((None, 0, Vec::new()));
                }
                let budget = Budget::new(Usage { limit, ..Default::default() }, None)?;
                let mut visited = 0u64;
                let mut report = || {
                    visited += 1;
                    if q.stage == RgbaStage::Center && visited % 64 == 0 {
                        let unit = weights[i];
                        let next = (visited.saturating_mul(unit)
                            / (chunks as u64 * pass.layers.len() as u64))
                            .min(unit - 1);
                        if next > *paid {
                            advance(next - *paid, true);
                            *paid = next;
                        }
                    }
                };
                let (mask, count, active_layers) = pass.mask_with_layers(
                    &direct_src,
                    q,
                    &budget,
                    first,
                    band_bits,
                    &mut report,
                    area,
                )?;
                Ok((mask.map(WaveMask::take), count, active_layers))
            };
            std::thread::scope(|scope| -> Result<()> {
                let dispatch = dispatch;
                for _ in 0..workers.min(window) {
                    let (tasks, send, run) = (&tasks, send.clone(), &run);
                    scope.spawn(move || {
                        loop {
                            let Ok(i) = tasks.lock().unwrap().recv() else { break };
                            let mut paid = 0;
                            let result = run(i, &mut paid);
                            if send.send((i, result, paid)).is_err() {
                                break;
                            }
                        }
                    });
                }
                drop(send);
                if passes.is_empty() {
                    let _ = compose(0, &[], &[], false)?;
                    return Ok(());
                }
                for i in 0..window {
                    dispatch.send(i).map_err(|_| Error::Stale)?;
                }
                let mut pending = std::collections::BTreeMap::new();
                let mut start = 0;

                while start < passes.len() {
                    check(ctx)?;
                    // Drain already-ready neighbors before scheduling a parallel
                    // blend. A warmed surround often returns many empty passes.
                    loop {
                        let (i, result, paid) = if pending.contains_key(&start) {
                            let Ok(result) = results.try_recv() else { break };
                            result
                        } else {
                            results.recv().map_err(|_| Error::Stale)?
                        };
                        let (mask, active_layers) = match result {
                            Ok((mask, count, active_layers)) => {
                                summary.folded_count += count;
                                (mask, active_layers)
                            }
                            Err(Error::Reduce | Error::Capacity | Error::Unsupported { .. })
                                if !q.exact_strict =>
                            {
                                summary.degraded_layers.extend(&passes[i].style.layers);
                                (None, Vec::new())
                            }
                            Err(e) => return Err(e),
                        };
                        check(ctx)?;
                        let drawable = mask.is_some();
                        pending.insert(i, (mask, active_layers));
                        let blocked = !pending.contains_key(&start);
                        advance(weights[i] - paid, blocked);
                        if blocked
                            && drawable
                            && q.stage == RgbaStage::Center
                            && last_preview.get().elapsed().as_millis() >= 300
                        {
                            let end = *pending.last_key_value().unwrap().0;
                            let partial: Vec<_> = (start..=end)
                                .map(|j| pending.get(&j).and_then(|(m, _)| m.as_ref()))
                                .collect();
                            let empty: Vec<&[Layer]> = vec![&[]; partial.len()];
                            let _ = compose(start, &partial, &empty, true)?;
                        }
                    }
                    let mut batch_ready = Vec::new();
                    let end = (start / wave + 1) * wave;
                    while start + batch_ready.len() < end {
                        let Some(entry) = pending.remove(&(start + batch_ready.len())) else {
                            break;
                        };
                        batch_ready.push(entry);
                    }
                    if q.stage == RgbaStage::Center
                        || start + batch_ready.len() == passes.len()
                        || batch_ready.iter().any(|(m, _)| m.is_some())
                    {
                        let masks: Vec<_> = batch_ready.iter().map(|(m, _)| m.as_ref()).collect();
                        let active: Vec<&[Layer]> =
                            batch_ready.iter().map(|(_, a)| a.as_slice()).collect();
                        let drawn = compose(start, &masks, &active, false)?;
                        summary.drawn_layers.extend(drawn);
                    }
                    let retired = batch_ready.len();
                    drop(batch_ready);
                    for i in start..start + retired {
                        if i + window < passes.len() {
                            dispatch.send(i + window).map_err(|_| Error::Stale)?;
                        }
                    }
                    start += retired;
                }
                Ok(())
            })?;
        }
        #[cfg(test)]
        {
            LAST_DIRECT_LEAF_HITS.store(direct_src.leaves.hits(), Ordering::Relaxed);
            LAST_DIRECT_STAMP_HITS.store(direct_src.stamps.hits(), Ordering::Relaxed);
        }
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Batch, GdsDesign, PageCache, Shared};
    use super::*;
    use laylark_view::session::{Grid, Viewport};
    use std::{fs, path::PathBuf, sync::atomic::AtomicBool};

    fn record(kind: u8, format: u8, data: &[u8]) -> Vec<u8> {
        [&u16::try_from(data.len() + 4).unwrap().to_be_bytes()[..], &[kind, format], data].concat()
    }
    fn xy(points: &[i32]) -> Vec<u8> {
        record(16, 3, &points.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<_>>())
    }
    fn cell(name: &[u8], elements: Vec<u8>) -> Vec<u8> {
        [record(5, 2, &[0; 24]), record(6, 6, name), elements, record(7, 0, &[])].concat()
    }
    fn element(kind: u8, layer: u8, points: &[i32]) -> Vec<u8> {
        let mut bytes = [
            record(kind, 0, &[]),
            record(13, 2, &[0, layer]),
            record(if kind == 12 { 22 } else { 14 }, 2, &[0, 0]),
        ]
        .concat();
        if kind == 9 {
            bytes.extend(record(15, 3, &6i32.to_be_bytes()))
        }
        bytes.extend(xy(points));
        if kind == 12 {
            bytes.extend(record(25, 6, b"AB"))
        }
        bytes.extend(record(17, 0, &[]));
        bytes
    }

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "direct-bands-{}-{}.gds",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            let data = [
                record(0, 2, &600u16.to_be_bytes()),
                record(1, 2, &[0; 24]),
                record(2, 6, b"AA"),
                record(
                    3,
                    5,
                    &[
                        0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f,
                        0xa0, 0x9b, 0x5a, 0x53,
                    ],
                ),
                cell(b"BB", element(8, 4, &[0, 0, 1, 0, 1, 1, 0, 1, 0, 0])),
                cell(
                    b"CC",
                    [
                        element(8, 1, &[-18, -30, 103, -30, 103, 98, -18, 98, -18, -30]),
                        // Return along the same zero-width bridge to the inner ring.
                        element(
                            8,
                            2,
                            &[
                                4, 10, 50, 10, 50, 70, 4, 70, 4, 10, 10, 20, 10, 55, 42, 55, 42,
                                20, 10, 20, 4, 10,
                            ],
                        ),
                        element(9, 3, &[65, -27, 65, 65, 78, 65]),
                        // Oblique end with a nonintegral outline exercises Unsupported.
                        element(9, 6, &[65, -27, 65, 65, 78, 83]),
                        element(12, 5, &[21, 30]),
                        record(10, 0, &[]),
                        record(18, 6, b"BB"),
                        xy(&[80, 58]),
                        record(17, 0, &[]),
                    ]
                    .concat(),
                ),
                cell(b"DD", element(8, 9, &[500, 500, 520, 500, 520, 520, 500, 520, 500, 500])),
                record(4, 0, &[]),
            ]
            .concat();
            fs::write(&path, data).unwrap();
            Self(path)
        }
        fn run(&self, q: &RgbaRenderRequest, limit: u64, f: impl FnOnce(&RgbaContext<'_>)) {
            let b = Budget::new(Usage { limit: 128 << 20, ..Default::default() }, None).unwrap();
            let design = GdsDesign::open(&b, self.0.clone()).unwrap();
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
            let view = Viewport {
                grid: Grid {
                    center: q.anchor_dbu.map(|num| Ratio { num, den: 1 }),
                    dbu_per_pixel: q.dbu_per_px,
                    dpr: Ratio { num: i64::from(q.ks), den: 1 },
                    cross_width: q.ks,
                    offset: [0; 2],
                    halo: true,
                },
                device_box: Bounds { min: [-1; 2], max: [1; 2] },
                credit: u64::MAX,
            };
            let cancel = AtomicBool::new(false);
            f(&RgbaContext {
                scene: &scene,
                batch: Batch {
                    view,
                    limit,
                    cancel: &cancel,
                    cache: std::sync::Arc::new(PageCache::new(8 << 20)),
                },
                workers: 3,
            });
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn solid(layer: u16, color: u8) -> ResolvedPass {
        ResolvedPass {
            layers: vec![Layer(layer, 0)],
            width: 1,
            fill: Some(Fill::new([color; 3], 0x3ff0_0000_0000_0000, |s, _| s)),
            ..Default::default()
        }
    }

    fn request(passes: Vec<ResolvedPass>) -> RgbaRenderRequest {
        RgbaRenderRequest {
            root: None,
            max_depth: None,
            generation: "test".into(),
            token: 4,
            attempt: 2,
            dbu_per_px: Ratio { num: 1, den: 1 },
            anchor_dbu: [-12, -22],
            anchor_world_px: [-12, -22],
            rect_rel_px: [-9, -11, 126, 122],
            ks: 2,
            precision_px: 0,
            stage: RgbaStage::Center,
            engine_mode: EngineMode::Direct,
            exact_strict: false,
            viewport_override: None,
            object_filter: laylark_view::query::ObjectFilter::default(),
            style: StyleSnapshot {
                passes,
                background: [6, 7, 8],
                draw_text_origins: true,
                style_revision: 1,
                cell_frames: None,
                ..Default::default()
            },
        }
    }

    fn image(
        ctx: &RgbaContext<'_>,
        q: &RgbaRenderRequest,
        direct: bool,
    ) -> (Vec<Pixel>, RgbaStreamSummary) {
        let [w, h] = q.dimensions().unwrap();
        let image = Mutex::new(vec![[0; 4]; w * h]);
        let rows = Mutex::new(vec![0; h]);
        let emit = |p: RgbaPatch<'_>| {
            if !p.complete {
                assert_eq!(q.stage, RgbaStage::Center);
                return;
            }
            let [x, y, r, t] = p.rect_rel_px;
            assert_eq!(
                (x, r, p.codec, p.attempt),
                (q.rect_rel_px[0], q.rect_rel_px[2], 0, q.attempt)
            );
            let start = (y - q.rect_rel_px[1]) as usize;
            let end = start + (t - y) as usize;
            assert_eq!(start % 64, 0);
            assert_eq!(end, h.min(start + 64));
            image.lock().unwrap()[start * w..end * w].copy_from_slice(p.rgba);
            for n in &mut rows.lock().unwrap()[start..end] {
                *n += 1
            }
        };
        let result =
            if direct { DirectLayerEngine.render(ctx, q, &emit) } else { reference(ctx, q, &emit) }
                .unwrap();
        assert!(rows.into_inner().unwrap().iter().all(|&n| n == 1));
        if direct {
            assert_eq!(result.active_engine, "direct")
        }
        (image.into_inner().unwrap(), result)
    }

    #[test]
    fn exact_bytes_for_all_precisions_and_stages() {
        let fixture = Fixture::new();
        let mut passes = Vec::new();
        for width in [3, 5, 7] {
            for layer in 1..=3 {
                let mut p = solid(layer, layer as u8 * 10 + width);
                p.pattern =
                    vec![(0..width).map(|i| i % 3 == 1).collect(), vec![true; width as usize]];
                p.frame = Some([21, 52, width]);
                p.cross = Some([41, 61, width]);
                p.dash = vec![true, false, true];
                p.width = 2;
                p.dash_scale = width == 5;
                passes.push(p);
            }
        }
        let mut mixed = solid(2, 20);
        mixed.layers.push(Layer(3, 0));
        mixed.fill = Some(Fill::new([55; 3], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d)));
        passes.push(mixed);
        passes.insert(0, solid(1, 27));
        passes.push(solid(2, 38));
        passes.push(ResolvedPass {
            layers: vec![Layer(4, 0)],
            frame: Some([11, 101, 91]),
            ..Default::default()
        });
        passes.push(ResolvedPass {
            layers: vec![Layer(5, 0)],
            text: Some([77, 87, 97]),
            ..Default::default()
        });
        let mut q = request(passes);
        for precision in [0, 1, 2, 16, 254, 64] {
            q.precision_px = precision;
            for stage in [RgbaStage::Center, RgbaStage::Surround] {
                q.stage = stage;
                fixture.run(&q, 32 << 20, |ctx| {
                    let (expected, baseline) = image(ctx, &q, false);
                    let (actual, summary) = image(ctx, &q, true);
                    assert!(
                        summary.degraded_layers.is_empty(),
                        "{summary:?}, baseline {baseline:?}"
                    );
                    assert_eq!(summary.folded_count, baseline.folded_count);
                    if precision < 254 {
                        assert_eq!(summary.folded_count > 0, matches!(precision, 1 | 2));
                    }
                    assert!(actual == expected, "precision {precision}, stage {stage:?}");
                    if precision >= 8 {
                        return;
                    }
                    assert!(actual.contains(&[11, 101, 91, 255]));
                    assert!(actual.contains(&[77, 87, 97, 255]));
                    let at = |x: usize, y: usize| actual[(y + 33) * 135 + x + 21];
                    assert_ne!(at(22, 40), [38, 38, 38, 255]); // hole
                    assert_eq!(at(6, 40), [38, 38, 38, 255]);
                    assert!(actual.contains(&[21, 52, 7, 255]));
                    assert_ne!(at(65, 40), at(60, 40)); // stroked PATH
                });
            }
        }
    }

    #[test]
    fn heavy_layers_own_more_credit_and_the_last_band_closes_the_meter() {
        let heavy = pass_weight(1_000_000);
        let light = pass_weight(1);
        assert!(light > 0 && heavy > 10 * light);
        assert!(pass_weight(u64::MAX) > heavy);
        let readings = Mutex::new(Vec::new());
        let report = |p: RgbaPatch<'_>| readings.lock().unwrap().push(p.progress_done);
        let progress = RenderProgress::new(heavy + light, 2, &report);
        let emit = |delta, complete| {
            progress.advance(
                delta,
                Some(RgbaPatch {
                    rect_rel_px: [0; 4],
                    rgba: &[],
                    complete,
                    attempt: 1,
                    codec: 0,
                    progress_done: 0,
                    progress_total: 0,
                }),
            )
        };
        emit(heavy / 2, false);
        emit(heavy - heavy / 2, false);
        emit(light, true);
        emit(0, true);
        let r = readings.into_inner().unwrap();
        assert!((400_000..500_000).contains(&r[0]));
        assert!(r[1] > 900_000);
        assert_eq!(&r[2..], &[990_000, 1_000_000]);
        assert!(r.is_sorted());
    }

    #[test]
    fn centered_groups_partition_all_bands() {
        for count in 1..=40 {
            for width in 1..=20 {
                let order = band_groups(count, width);
                assert!(order[0].contains(&(count / 2)));
                assert!(order[0].start.abs_diff(count - order[0].end) <= 1);
                assert!(order.iter().all(|g| (1..=width).contains(&g.len())));
                let mut all: Vec<_> = order.into_iter().flatten().collect();
                all.sort_unstable();
                assert_eq!(all, (0..count).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn waves_use_only_visible_passes_and_publish_complete_bands_once() {
        let fixture = Fixture::new();
        let q =
            request((1..=25).flat_map(|i| [solid(9, 33), solid(99, 44), solid(1, i)]).collect());
        fixture.run(&q, 32 << 20, |ctx| {
            assert_eq!(plan(ctx, &q).unwrap().len(), 25);
            let log = Mutex::new(Vec::new());
            let readings = Mutex::new(Vec::new());
            let summary = DirectLayerEngine
                .render(ctx, &q, &|p| {
                    readings.lock().unwrap().push(p.progress_done);
                    assert!(p.progress_done > 0 && p.progress_done <= p.progress_total);
                    if p.rgba.is_empty() {
                        return;
                    }
                    assert!(
                        p.rgba
                            .iter()
                            .all(|v| v[3] == 255 || v[3] == if p.complete { 128 } else { 0 })
                    );
                    let ink = p.rgba.iter().find(|v| v[3] == 255).unwrap()[0];
                    log.lock().unwrap().push((p.complete, ink, p.rect_rel_px[1]));
                })
                .unwrap();
            assert!(summary.degraded_layers.is_empty());
            let log = log.into_inner().unwrap();
            let readings = readings.into_inner().unwrap();
            assert!(readings.is_sorted());
            assert_eq!(readings.last(), Some(&1_000_000));
            assert!(
                !log.is_empty() && log.len() % 3 == 0,
                "expected full 3-band waves, got {}",
                log.len()
            );
            let waves: Vec<_> = log.chunks_exact(3).collect();
            assert!(
                waves.len() >= 2,
                "expected at least one preview wave plus final complete wave, got {}",
                waves.len()
            );
            let mut tones = Vec::with_capacity(waves.len());
            for (idx, wave) in waves.iter().enumerate() {
                let is_last = idx + 1 == waves.len();
                assert_eq!(wave.iter().map(|p| p.2).collect::<Vec<_>>(), [53, -11, 117]);
                let tone = wave[0].1;
                assert!(
                    wave.iter().all(|&(done, c, _)| done == is_last && c == tone),
                    "wave {idx} inconsistent: {wave:?}"
                );
                tones.push(tone);
            }
            assert!(tones.is_sorted(), "wave tones must not roll back: {tones:?}");
            assert_eq!(tones.last(), Some(&25));
            assert!((1..=25).contains(&tones[0]));
        });
    }

    #[test]
    fn unchanged_or_empty_bands_do_not_publish_previews() {
        let fixture = Fixture::new();
        let q = request(vec![solid(4, 11); 25]);
        fixture.run(&q, 32 << 20, |ctx| {
            let log = Mutex::new(Vec::new());
            DirectLayerEngine
                .render(ctx, &q, &|p| {
                    if !p.complete && !p.rgba.is_empty() {
                        log.lock().unwrap().push(p.rect_rel_px[1])
                    }
                })
                .unwrap();
            assert_eq!(log.into_inner().unwrap(), [53]);
        });
        let empty = request(vec![solid(99, 31), solid(9, 21), ResolvedPass::default()]);
        fixture.run(&empty, 64 << 10, |ctx| {
            assert!(plan(ctx, &empty).unwrap().is_empty());
            let (img, summary) = image(ctx, &empty, true);
            assert!(summary.degraded_layers.is_empty());
            assert!(img.iter().all(|p| *p == [6, 7, 8, 128]));
        });
    }

    #[test]
    fn cancellation_stops_before_next_wave() {
        let q = request((1..=25).map(|i| solid(1, i)).collect());
        Fixture::new().run(&q, 32 << 20, |ctx| {
            let sent = AtomicUsize::new(0);
            let result = DirectLayerEngine.render(ctx, &q, &|p| {
                assert!(!p.complete);
                sent.fetch_add(1, Ordering::Relaxed);
                ctx.batch.cancel.store(true, Ordering::Relaxed);
            });
            assert!(matches!(result, Err(Error::Stale)));
            assert_eq!(sent.load(Ordering::Relaxed), 1);
        });
    }

    #[test]
    fn unsupported_outline_does_not_cancel_siblings() {
        let q = request(vec![solid(6, 60), solid(1, 70)]);
        Fixture::new().run(&q, 32 << 20, |ctx| {
            let (img, summary) = image(ctx, &q, true);
            assert_eq!(summary.degraded_layers, [Layer(6, 0)].into());
            assert!(img.contains(&[70, 70, 70, 255]));
        });
    }

    #[test]
    fn mask_pressure_degrades_only_one_pass() {
        let mut wide = solid(2, 50);
        wide.width = 256;
        let q = request(vec![wide, solid(1, 90)]);
        Fixture::new().run(&q, 512 << 10, |ctx| {
            let (actual, summary) = image(ctx, &q, true);
            assert_eq!(summary.degraded_layers, [Layer(2, 0)].into());
            assert!(actual.contains(&[90, 90, 90, 255]));
            assert_eq!(actual, image(ctx, &q, false).0);
        });
    }

    #[test]
    fn cell_stamp_non_simple_pages_and_concurrent_leaves_never_degrade_under_8t() {
        use crate::{EngineMode, RgbaEngines};
        use laylark_view::{query::ObjectFilter, session::Ratio};

        // Build non-simple 6-vertex L-shape BOUNDARY polygons (Layer 3) and Manhattan PATHs
        // (Layer 6), plus an >16 KiB external-blob polygon in S1 so `LocalPage::mixed` fails
        // (`LeafLookup::Uncacheable`), forcing `CellStamp` to fall back to `paint_filtered`.
        // S2 has only cacheable non-simple polygons + paths so 8T workers race on `SharedLeaves`
        // (`Miss -> Hit`) while building stamps across concurrent passes.
        let l_poly = |layer: u8, x0: i32, y0: i32| {
            element(
                8,
                layer,
                &[
                    x0,
                    y0,
                    x0 + 180,
                    y0,
                    x0 + 180,
                    y0 + 70,
                    x0 + 70,
                    y0 + 70,
                    x0 + 70,
                    y0 + 180,
                    x0,
                    y0 + 180,
                    x0,
                    y0,
                ],
            )
        };
        let manhattan_path = |layer: u8, x0: i32, y0: i32| {
            [
                record(9, 0, &[]),
                record(13, 2, &[0, layer]),
                record(14, 2, &[0, 0]),
                record(15, 3, &40i32.to_be_bytes()),
                xy(&[x0, y0, x0 + 160, y0, x0 + 160, y0 + 140]),
                record(17, 0, &[]),
            ]
            .concat()
        };
        // >16 KiB external-blob closed polygon (2100 vertices => 16_804B XY record > PAGE_SIZE).
        let external_blob_poly = |layer: u8| {
            let mut pts = Vec::with_capacity(2101 * 2);
            for i in 0..1050i32 {
                let x = (i * 900) / 1050;
                pts.extend([x, 10]);
            }
            for i in (0..1050i32).rev() {
                let x = (i * 900) / 1050;
                pts.extend([x, 90]);
            }
            pts.extend([0, 10]);
            element(8, layer, &pts)
        };
        let sref = |name: &[u8], ox: i32, oy: i32| {
            [record(10, 0, &[]), record(18, 6, name), xy(&[ox, oy]), record(17, 0, &[])].concat()
        };

        let mut s1 = Vec::new();
        let mut s2 = Vec::new();
        for k in 0..18i32 {
            let x0 = (k % 6) * 160 + 20;
            let y0 = (k / 6) * 280 + 120;
            s1.extend(l_poly(3, x0, y0));
            s1.extend(manhattan_path(6, x0 + 30, y0 + 40));
            s2.extend(l_poly(3, x0, y0));
            s2.extend(manhattan_path(6, x0 + 30, y0 + 40));
        }
        s1.extend(external_blob_poly(3));

        let mut top = Vec::new();
        for row in 0..8i32 {
            for col in 0..12i32 {
                let ox = col * 1000 + (row % 3) * 25;
                let oy = row * 1050 + (col % 3) * 35;
                let target = if (row + col) % 3 == 0 { b"S1" } else { b"S2" };
                top.extend(sref(target, ox, oy));
            }
        }

        let raw_gds = [
            record(0, 2, &600u16.to_be_bytes()),
            record(1, 2, &[0; 24]),
            record(2, 6, b"ST"),
            record(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
            cell(b"S1", s1),
            cell(b"S2", s2),
            cell(b"TP", top),
            record(4, 0, &[]),
        ]
        .concat();

        let path =
            std::env::temp_dir().join(format!("direct-stamp-page-work-{}.gds", std::process::id()));
        fs::write(&path, raw_gds).unwrap();
        let budget = Budget::new(Usage { limit: 256 << 20, ..Default::default() }, None).unwrap();
        let design = GdsDesign::open(&budget, path.clone()).unwrap();
        let _ = fs::remove_file(&path);

        let make_req = |mode: EngineMode, token: u64| RgbaRenderRequest {
            root: None,
            max_depth: None,
            generation: "stamp-fix".into(),
            token,
            attempt: 1,
            dbu_per_px: Ratio { num: 50, den: 1 },
            anchor_dbu: [0, 0],
            anchor_world_px: [0, 0],
            rect_rel_px: [0, 0, 256, 192],
            ks: 1,
            precision_px: 2,
            stage: RgbaStage::Center,
            engine_mode: mode,
            exact_strict: false,
            viewport_override: None,
            object_filter: ObjectFilter::default(),
            style: StyleSnapshot {
                background: [8, 10, 12],
                passes: vec![solid(3, 210), solid(6, 140), solid(3, 180), solid(6, 95)],
                draw_text_origins: false,
                style_revision: 1,
                ..Default::default()
            },
        };

        let render_once = |mode: EngineMode, workers: usize, token: u64| {
            let engines = RgbaEngines::default();
            let req = make_req(mode, token);
            let pixels = Mutex::new(vec![[0u8; 4]; 256 * 192]);
            let cancel = AtomicBool::new(false);
            let sum = design
                .render_rgba(&engines, &req, 128 << 20, workers, &cancel, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = pixels.lock().unwrap();
                        for row in 0..bh {
                            let off = (b as usize + row) * 256 + a as usize;
                            dst[off..off + bw].copy_from_slice(&p.rgba[row * bw..(row + 1) * bw]);
                        }
                    }
                })
                .unwrap();
            assert!(
                !sum.cancelled && !sum.unsupported && sum.degraded_layers.is_empty(),
                "unexpected degrade/cancel under mode={mode:?} workers={workers}: {sum:?}"
            );
            if mode == EngineMode::Direct {
                assert!(
                    sum.drawn_layers.contains(&Layer(3, 0))
                        && sum.drawn_layers.contains(&Layer(6, 0)),
                    "both non-simple layers must draw under Direct workers={workers}: {sum:?}"
                );
            }
            let out = pixels.into_inner().unwrap();
            assert!(
                out.iter().any(|p| p[3] == 255),
                "expected non-background ink under mode={mode:?} workers={workers}"
            );
            out
        };

        // Verify both S1 (external-blob Uncacheable fallback) and S2 (cacheable SharedLeaves)
        // are genuinely CellStamp-eligible at this zoom/precision (race-free under parallel tests).
        {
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
            let inv = DirectSceneInv(&scene);
            let req = make_req(EngineMode::Direct, 0);
            let view = Viewport {
                grid: Grid {
                    center: [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }],
                    dbu_per_pixel: Ratio { num: 50, den: 1 },
                    dpr: Ratio { num: 1, den: 1 },
                    cross_width: 1,
                    offset: [0; 2],
                    halo: true,
                },
                device_box: Bounds { min: [-1, -1], max: [1, 1] },
                credit: u64::MAX,
            };
            let eligible = compute_stamp_eligible(
                &d.graph,
                &d.cells,
                &d.stats,
                &inv,
                req.roots(&d.graph),
                view,
                2,
                1,
                false,
                None,
                req.effective_filter(&d.graph),
                !d.index.provenance.is_empty(),
                3,
            );
            let s1_node = d.names[b"S1".as_slice()].0 as usize;
            let s2_node = d.names[b"S2".as_slice()].0 as usize;
            assert!(eligible[s1_node], "S1 (external blob) must be CellStamp-eligible");
            assert!(eligible[s2_node], "S2 (non-simple cacheable) must be CellStamp-eligible");
        }

        let direct_1t = render_once(EngineMode::Direct, 1, 1);
        let cached_8t = render_once(EngineMode::Cached, 8, 2);
        assert!(direct_1t == cached_8t, "Direct 1T != Cached 8T on non-simple CellStamp");

        // Repeat cold 8T Direct renders to stress the SharedLeaves Miss->Hit concurrency window.
        for round in 0..6u64 {
            let direct_8t = render_once(EngineMode::Direct, 8, 10 + round);
            assert!(
                direct_8t == direct_1t,
                "Direct 8T round {round} != Direct 1T on non-simple CellStamp"
            );
            assert!(
                direct_8t == cached_8t,
                "Direct 8T round {round} != Cached 8T on non-simple CellStamp"
            );
        }
    }
}
