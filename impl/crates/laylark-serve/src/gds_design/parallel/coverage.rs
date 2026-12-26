use super::*;
use laylark_raster::{Quality, engine::Publication};
use laylark_record::display::DisplayBlock;
use laylark_view::session::{Batch as TileBatch, End, Reason, Report, Session, Transaction};

const WORK: u64 = 5_000_000_000;

// Dispatch center-out across layers. Workers may finish out of order:
// each plan stages its final publication in rank order.
pub(super) struct Schedule<'a> {
    tasks: Vec<(&'a TilePlan, usize)>,
    next: AtomicUsize,
}
impl<'a> Schedule<'a> {
    pub(super) fn new(plans: &'a [OnceLock<Option<Box<TilePlan>>>]) -> Self {
        let mut tasks = Vec::new();
        let tiled: Vec<_> = plans.iter().filter_map(|p| p.wait().as_deref()).collect();
        for rank in 0..tiled.iter().map(|p| p.tiles.len()).max().unwrap_or(0) {
            for plan in &tiled {
                if rank < plan.tiles.len() {
                    tasks.push((*plan, rank));
                }
            }
        }
        // Prioritize dispatch only. Idle workers can start outer tiles immediately.
        tasks.sort_by_key(|(plan, rank)| *rank >= plan.focus_count);
        Self { tasks, next: AtomicUsize::new(0) }
    }
    pub(super) fn next(&self) -> Option<(&TilePlan, usize)> {
        self.tasks.get(self.next.fetch_add(1, Ordering::Relaxed)).copied()
    }
}

pub(super) struct TilePlan {
    pub(super) index: usize,
    begin: Begin,
    focus_count: usize,
    tiles: Vec<(tiles::TileKey, Bounds)>,
    // Taking the accumulator elects exactly one publisher or fallback worker.
    pending: Mutex<Option<Accumulator>>,
}

struct Accumulator {
    tiles: BTreeMap<usize, Tile>,
    diagnostics: LayerDiagnostics,
    received: usize,
    streamed_only: bool,
}

enum Tile {
    Full(Arc<tiles::Coverage>),
    Clipped(Vec<Vec<u8>>),
}

impl Tile {
    fn blocks(
        &self,
        begin: Begin,
        area: Bounds,
        mut emit: impl FnMut(DisplayBlock<'_>) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::Full(tile) => tile.blocks(begin.scope, begin.key.stamp, area, emit),
            Self::Clipped(frames) => {
                for frame in frames {
                    let mut block = DisplayBlock::decode(frame, u64::MAX)?;
                    block.revision = begin.key.stamp.revision;
                    block.view = begin.key.stamp.view;
                    emit(block)?;
                }
                Ok(())
            }
        }
    }
    fn stage(
        &self,
        tx: &mut Transaction<'_>,
        begin: Begin,
        area: Bounds,
        mut preview: Option<&mut Vec<u8>>,
    ) -> Result<()> {
        self.blocks(begin, area, |block| {
            tx.stage(tx.count(), block)?;
            if let Some(bytes) = &mut preview {
                bytes.extend_from_slice(&block.encode(u64::MAX)?);
            }
            Ok(())
        })
    }
}

impl Shared<'_> {
    pub(super) fn tile_task(
        &self,
        plan: &TilePlan,
        rank: usize,
        batch: &Batch<'_>,
        diagnostics: &mut LayerDiagnostics,
        stream: &mpsc::SyncSender<LayerEvent>,
    ) -> Option<Result<LayerOutcome>> {
        let begin = plan.begin;
        let (key, area) = plan.tiles[rank];
        plan.pending.lock().unwrap().as_ref()?;
        // An outer ring must not consume the visible tiles' work allowance.
        let mut work = WORK;
        let result = (|| {
            if batch.cancel.load(Ordering::Relaxed) {
                return Err(Error::Stale);
            }
            if batch.limit == 0 {
                diagnostics.reduce_reason = Some("budget");
                return Err(Error::Reduce);
            }
            let b = Budget::new(Usage { limit: batch.limit, ..Default::default() }, None)?;
            let mut worker =
                self.worker(plan.index, begin.scope.layer, batch, diagnostics, &b, None, 1);
            let tile = worker.tile(
                begin,
                batch.view,
                offer(),
                self.tiles.unwrap(),
                (key, area),
                &mut work,
            )?;
            let mut bytes = Vec::new();
            tile.blocks(begin, area, |block| {
                bytes.extend_from_slice(&block.encode(u64::MAX)?);
                Ok(())
            })?;
            Ok((tile, bytes))
        })();
        let mut pending = plan.pending.lock().unwrap();
        let acc = pending.as_mut()?;
        let d = &mut acc.diagnostics;
        d.approximate |= diagnostics.approximate;
        d.expanded_parts += diagnostics.expanded_parts;
        d.unique_pages += diagnostics.unique_pages;
        d.tile_hits += diagnostics.tile_hits;
        d.tile_misses += diagnostics.tile_misses;
        d.page_cache_hits += diagnostics.page_cache_hits;
        d.page_rebuilds += diagnostics.page_rebuilds;
        d.reduce_reason = diagnostics.reduce_reason;
        let result = result.and_then(|(tile, blocks_lldb)| {
            if batch.cancel.load(Ordering::Relaxed) {
                return Err(Error::Stale);
            }
            let bytes = blocks_lldb.len();
            stream
                .send(LayerEvent::Partial(PartialTile {
                    index: plan.index,
                    attempt: 1,
                    step: begin.scope.step,
                    area: tiles::intersection(area, begin.scope.covered_box),
                    blocks_lldb,
                }))
                .map_err(|_| Error::Stale)?;
            if acc.streamed_only {
                acc.diagnostics.payload_bytes += bytes;
            } else {
                acc.tiles.insert(rank, tile);
            }
            acc.received += 1;
            Ok(())
        });
        if result.is_ok() && acc.received != plan.tiles.len() {
            return None;
        }
        let acc = pending.take().unwrap();
        drop(pending);
        *diagnostics = acc.diagnostics;
        Some(result.and_then(|()| {
            if acc.streamed_only {
                diagnostics.streamed_complete = true;
                diagnostics.actual_step = begin.scope.step;
                diagnostics.actual_bitmap = true;
                return Ok(LayerOutcome::Ready {
                    lldb: Vec::new(),
                    step: begin.scope.step,
                    bitmap: true,
                });
            }
            let b = Budget::new(Usage { limit: batch.limit, ..Default::default() }, None)?;
            let mut worker =
                self.worker(plan.index, begin.scope.layer, batch, diagnostics, &b, None, 1);
            let mut session = Session::open(&b, batch.view, offer(), offer(), Default::default())?;
            session.begin_private(begin)?;
            let tx = session.transaction(begin.key)?;
            for (i, tile) in acc.tiles {
                worker.check()?;
                tile.stage(tx, begin, plan.tiles[i].1, None)?;
            }
            worker.publish(session, begin)
        }))
    }
}

impl Worker<'_, '_> {
    fn tile(
        &mut self,
        begin: Begin,
        view: Viewport,
        offer: Offer,
        cache: &tiles::Cache,
        (k, area): (tiles::TileKey, Bounds),
        work: &mut u64,
    ) -> Result<Tile> {
        let result = self.load_tile(begin, view, offer, cache, (k, area), work);
        if begin.scope.step > 1
            && matches!(result, Err(Error::Reduce))
            && matches!(
                self.diagnostics.reduce_reason,
                Some("parts_limit" | "work_limit" | "engine_reduce")
            )
            && !self.cancel.load(Ordering::Relaxed)
        {
            cache.remember_failure(k, tiles::intersection(area, begin.scope.covered_box));
        }
        result
    }

    fn load_tile(
        &mut self,
        begin: Begin,
        view: Viewport,
        offer: Offer,
        cache: &tiles::Cache,
        (k, area): (tiles::TileKey, Bounds),
        work: &mut u64,
    ) -> Result<Tile> {
        self.check()?;
        let tile = if let Some(hit) = cache.get(k) {
            self.diagnostics.tile_hits += 1;
            hit
        } else {
            self.diagnostics.tile_misses += 1;
            let mut local = begin;
            local.scope.covered_box = area;
            let before = (self.diagnostics.expanded_parts, self.diagnostics.unique_pages);
            let tile = match self.render_tile(local, view, offer, work, tiles::Coverage::capture) {
                Ok(tile) => Arc::new(tile),
                Err(e @ (Error::Reduce | Error::Unsupported { .. })) => {
                    self.check()?;
                    // Only the boundary may include unsupported offscreen geometry.
                    let clip = tiles::intersection(area, begin.scope.covered_box);
                    if clip == area {
                        return Err(e);
                    }
                    (self.diagnostics.expanded_parts, self.diagnostics.unique_pages) = before;
                    local.scope.covered_box = clip;
                    let (frames, approximate) =
                        self.render_tile(local, view, offer, work, |batch, approximate| {
                            Ok((
                                batch.frames().iter().map(|f| f.bytes().to_vec()).collect(),
                                approximate,
                            ))
                        })?;
                    self.diagnostics.approximate |= approximate;
                    return Ok(Tile::Clipped(frames));
                }
                Err(e) => return Err(e),
            };
            self.check()?;
            cache.put(k, tile.clone());
            tile
        };
        self.diagnostics.approximate |= tile.approximate;
        Ok(Tile::Full(tile))
    }
    pub(super) fn coverage(
        &mut self,
        begin: Begin,
        view: Viewport,
        offer: Offer,
        cache: &tiles::Cache,
        grid: &tiles::Grid,
        job: LayerJob,
    ) -> Result<Attempt> {
        let mut session = Session::open(self.budget, view, offer, offer, Default::default())?;
        session.begin_private(begin)?;
        let key = begin.key;
        let scope = begin.scope;
        let tx = session.transaction(key)?;
        let step = scope.step;
        self.diagnostics.expanded_parts = 0;
        self.diagnostics.unique_pages = 0;
        self.check()?;
        let layer = scope.layer;
        if !self
            .scene
            .cells
            .iter()
            .any(|c| c.reachable && (c.layers.contains(&layer) || c.disk_layers.contains(&layer)))
        {
            return self.publish(session, begin).map(Attempt::Complete);
        }
        let focus = job.focus_box.unwrap_or(scope.covered_box);
        let tiles = grid.tiles_spiral(focus);
        if self.stream.is_some() && self.attempt == 1 && tiles.len() > 1 {
            return Ok(Attempt::Tiled(Box::new(TilePlan {
                index: self.index,
                begin,
                focus_count: tiles.partition_point(|(_, b)| {
                    (0..2).all(|i| b.max[i] > focus.min[i] && b.min[i] < focus.max[i])
                }),
                tiles,
                pending: Mutex::new(Some(Accumulator {
                    tiles: BTreeMap::new(),
                    received: 0,
                    streamed_only: job.streamed_only,
                    diagnostics: std::mem::take(self.diagnostics),
                })),
            })));
        }
        for (k, area) in tiles {
            let mut work = WORK;
            let tile = self.tile(begin, view, offer, cache, (k, area), &mut work)?;
            let mut bytes = Vec::new();
            tile.stage(tx, begin, area, self.stream.map(|_| &mut bytes))?;
            self.preview(step, tiles::intersection(area, scope.covered_box), bytes)?;
        }
        self.publish(session, begin).map(Attempt::Complete)
    }

    fn publish(&mut self, mut session: Session<'_>, begin: Begin) -> Result<LayerOutcome> {
        let Begin { key, scope, .. } = begin;
        let step = scope.step;
        let count = session.transaction(key)?.count();
        let p = Publication {
            batch: session.finish(key, End { count, complete: true })?,
            report: Report { key, scope, reason: Reason::CacheBypass, complete: true },
            stats: Default::default(),
            quality: if step > 1 { Quality::Preview } else { Quality::Exact },
        };
        let mut lldb = Vec::new();
        crate::session::packet(&mut lldb, &p, Some(self.cancel)).map_err(|_| Error::Capacity)?;
        self.diagnostics.actual_step = step;
        self.diagnostics.actual_bitmap = true;
        self.diagnostics.payload_bytes = lldb.len();
        Ok(LayerOutcome::Ready { lldb, step, bitmap: true })
    }

    fn preview(&self, step: u32, area: Bounds, blocks_lldb: Vec<u8>) -> Result<()> {
        if let Some(stream) = self.stream {
            self.check()?;
            stream
                .send(LayerEvent::Partial(PartialTile {
                    index: self.index,
                    attempt: self.attempt,
                    step,
                    area,
                    blocks_lldb,
                }))
                .map_err(|_| Error::Stale)?;
        }
        Ok(())
    }

    fn render_tile<T: Default>(
        &mut self,
        begin: Begin,
        mut view: Viewport,
        offer: Offer,
        work: &mut u64,
        publish: impl FnOnce(&TileBatch<'_>, bool) -> Result<T>,
    ) -> Result<T> {
        self.active_pages.clear();
        self.active_blobs.clear();
        // Extend both sides equally so projection (including odd-pixel ties)
        // is unchanged. Planner and Page::intersects include the style halo.
        let area = begin.scope.covered_box;
        for i in 0..2 {
            let b = &mut view.device_box;
            let pad = (b.min[i] - area.min[i]).max(area.max[i] - b.max[i]).max(0);
            b.min[i] -= pad;
            b.max[i] += pad;
        }
        view.credit = u64::MAX;
        let scene = self.scene;
        let layout = Layout {
            graph: scene.graph,
            index: scene.index,
            cells: scene.cells,
            stats: scene.stats,
            store: self,
            disk: Some(self),
            sidecar: None,
        };
        let mut parts = Storage::new(self.budget);
        let mut stats = crate::planner::PlanStats::default();
        let planned =
            layout.plan_with_cancel(begin, view, &mut parts, self.budget, self.cancel, &mut stats);
        self.diagnostics.expanded_parts += parts.rows.len();
        self.diagnostics.unique_pages += stats.unique_pages;
        self.diagnostics.reduce_reason = stats.reduce_reason;
        let visible = planned?;
        if parts.rows.is_empty() {
            return Ok(Default::default());
        }
        let mut plan = visible.render(&parts.rows, scene.content, tiles::side(begin.scope.step));
        let steps = [begin.scope.step];
        plan.steps = &steps;
        plan.admission = Admission::Bitmap;
        for _ in 0..32 {
            plan.work = *work;
            let mut engine = Engine::open(self.budget, view, offer, offer, Default::default())?;
            let mut run = engine.start(begin, plan)?;
            loop {
                self.check()?;
                match run.advance(begin.key, self) {
                    Err(Error::Need(need @ Need::Blob(_))) => {
                        self.supply(need)?;
                        break;
                    }
                    Err(Error::Reduce) => {
                        // Memory pressure is transient. Never cache it as a geometry failure.
                        if run.remaining_work() == 0 || run.report().reason != Reason::Memory {
                            self.diagnostics.reduce_reason = Some("engine_reduce");
                        }
                        return Err(Error::Reduce);
                    }
                    Err(e) => return Err(e),
                    Ok(Progress::Missing(n)) => self.supply(n)?,
                    Ok(Progress::Pending | Progress::Retry(_)) => {}
                    Ok(Progress::Ready(p)) => {
                        *work = run.remaining_work();
                        return publish(&p.batch, stats.approximate);
                    }
                }
            }
        }
        self.diagnostics.reduce_reason = Some("work_limit");
        Err(Error::Reduce)
    }
}

#[test]
fn schedule_dispatches_later_ranks_without_waiting_for_completion() {
    use laylark_view::session::{Grid, Ratio};

    let ratio = |num| Ratio { num, den: 1 };
    let view = Viewport {
        grid: Grid {
            center: [ratio(768); 2],
            dbu_per_pixel: ratio(1),
            dpr: ratio(1),
            offset: [0; 2],
            cross_width: 1,
            halo: false,
        },
        device_box: Bounds { min: [0; 2], max: [1536; 2] },
        credit: 32 << 20,
    };
    let plans = [0, 1].map(|index| {
        let job = LayerJob {
            layer: Layer(index as u16, 0),
            bitmap: true,
            prefer_vectors: false,
            whole_scope: false,
            preview_step: None,
            focus_box: None,
            streamed_only: false,
            covered_box: view.device_box,
        };
        let begin = layer_begin(index, job, 1, Target::Tiles { plane_mask: ALL_PLANES });
        let grid = tiles::Grid::new(Hash::of(b"design"), view, begin.scope).unwrap();
        OnceLock::from(Some(Box::new(TilePlan {
            index,
            begin,
            focus_count: 4,
            tiles: grid.tiles_spiral(view.device_box),
            pending: Mutex::new(None),
        })))
    });
    let schedule = Schedule::new(&plans);
    // Claim all tasks without running any of them.
    for rank in 0..36 {
        for layer in 0..2 {
            let (plan, i) = schedule.next().unwrap();
            assert_eq!((i, plan.index), (rank, layer));
            if rank == 0 {
                assert_eq!(plan.tiles[i].1.min, [512, 768]);
            }
        }
    }
    assert!(schedule.next().is_none());
}
