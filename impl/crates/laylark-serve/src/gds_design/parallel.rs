//! Immutable scene metadata is shared. No engine, cache lease or
//! viewport transaction crosses a thread boundary.
use super::*;
mod coverage;
#[path = "rgba_cached.rs"]
mod rgba_cached;
#[path = "rgba_direct.rs"]
mod rgba_direct;
#[path = "rgba_reference.rs"]
pub(crate) mod rgba_reference;
#[path = "viewport_texts.rs"]
pub(crate) mod viewport_texts;
use crate::planner::{CellInfo, Chunk, Disk, Layout, Stats};
use laylark_raster::engine::{Engine, Progress};
use laylark_record::{Bounds, Layer, cache::Admission, sidecar::Sidecar};
use laylark_view::{
    budget::Usage,
    session::{ALL_PLANES, Key, Offer, Scope, Target, VECTOR_KINDS},
};
use std::sync::{
    Arc, Condvar, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct LayerJob {
    pub layer: Layer,
    pub bitmap: bool,
    pub prefer_vectors: bool,
    /// With prefer_vectors, deliver structure-local pages for all reachable cells.
    /// Leave false for the legacy viewport planner.
    pub whole_scope: bool,
    pub preview_step: Option<u32>,
    pub covered_box: Bounds,
    pub focus_box: Option<Bounds>,
    /// The consumer can assemble a complete layer from the ordered event stream.
    pub streamed_only: bool,
}
impl LayerJob {
    fn whole_vectors(self) -> bool {
        self.whole_scope && self.prefer_vectors && !self.bitmap
    }
}
#[derive(Debug)]
pub enum LayerOutcome {
    Ready { lldb: Vec<u8>, step: u32, bitmap: bool },
    Reduce,
    Unsupported,
    Cancelled,
    Error(String),
}
#[derive(Clone, Debug, Default)]
pub struct LayerDiagnostics {
    pub approximate: bool,
    pub streamed_complete: bool,
    pub complete_vectors: bool,
    pub tile_hits: usize,
    pub tile_misses: usize,
    pub requested_bitmap: bool,
    pub actual_bitmap: bool,
    pub actual_step: u32,
    pub unique_pages: usize,
    pub expanded_parts: usize,
    pub page_rebuilds: usize,
    pub page_cache_hits: usize,
    pub payload_bytes: usize,
    pub reduce_reason: Option<&'static str>,
    pub unsupported: Option<(u64, &'static str)>,
}

#[derive(Debug)]
pub struct LayerResult {
    pub index: usize,
    pub layer: Layer,
    pub outcome: LayerOutcome,
    pub diagnostics: LayerDiagnostics,
}

#[derive(Debug)]
pub struct PartialTile {
    pub index: usize,
    pub attempt: u32,
    pub step: u32,
    pub area: Bounds,
    /// Concatenated LLDB DisplayBlocks (length at offset 32 excludes the 56-byte header).
    pub blocks_lldb: Vec<u8>,
}

#[derive(Debug)]
pub enum LayerEvent {
    Partial(PartialTile),
    Finished(LayerResult),
}

type PageKey = (Hash, Hash, u64);

const CACHE_SHARDS: usize = 64;

trait ShardKey: Copy + Ord {
    fn shard_hash(self) -> u64;
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

impl ShardKey for PageKey {
    fn shard_hash(self) -> u64 {
        let a = u64::from_le_bytes(self.0.0[..8].try_into().unwrap());
        let b = u64::from_le_bytes(self.1.0[..8].try_into().unwrap());
        splitmix64(a ^ splitmix64(b) ^ self.2)
    }
}

impl ShardKey for u64 {
    fn shard_hash(self) -> u64 {
        splitmix64(self)
    }
}

impl ShardKey for (u64, [i8; 4]) {
    fn shard_hash(self) -> u64 {
        let m = u32::from_le_bytes(self.1.map(i8::cast_unsigned));
        splitmix64(self.0 ^ (u64::from(m) << 32))
    }
}

struct Waiter {
    done: Mutex<bool>,
    cv: Condvar,
}

impl Waiter {
    fn new() -> Arc<Self> {
        Arc::new(Self { done: Mutex::new(false), cv: Condvar::new() })
    }
    fn finish(&self) {
        let mut done = self.done.lock().unwrap();
        *done = true;
        self.cv.notify_all();
    }
    fn wait_or_cancel(&self, cancel: &AtomicBool) -> Result<()> {
        let mut done = self.done.lock().unwrap();
        while !*done {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Stale);
            }
            done = self.cv.wait_timeout(done, Duration::from_millis(1)).unwrap().0;
        }
        Ok(())
    }
}

enum Slot<V: ?Sized> {
    InFlight(Arc<Waiter>),
    Ready { age: u64, size: u64, value: Arc<V> },
}

struct Shard<K, V: ?Sized> {
    entries: BTreeMap<K, Slot<V>>,
    age: BTreeMap<u64, K>,
    // Bounded eviction history distinguishes repeated decoding from compulsory misses.
    evicted: BTreeSet<K>,
    hits: u64,
    misses: u64,
    rebuilds: u64,
}

impl<K: Copy + Ord, V: ?Sized> Shard<K, V> {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            age: BTreeMap::new(),
            evicted: BTreeSet::new(),
            hits: 0,
            misses: 0,
            rebuilds: 0,
        }
    }

    fn pop_oldest(&mut self) -> Option<u64> {
        let (_, victim) = self.age.pop_first()?;
        let Some(Slot::Ready { size, .. }) = self.entries.remove(&victim) else {
            return None;
        };
        if self.evicted.len() >= 1024 {
            self.evicted.clear();
        }
        self.evicted.insert(victim);
        Some(size)
    }
}

struct ShardedLru<K, V: ?Sized> {
    cap: u64,
    shard_mask: usize,
    used: AtomicU64,
    clock: AtomicU64,
    evict_cursor: AtomicUsize,
    shards: [Mutex<Shard<K, V>>; CACHE_SHARDS],
}

impl<K: ShardKey, V: ?Sized> ShardedLru<K, V> {
    fn new(cap: u64) -> Self {
        // Use all 64 shards for real caches (>= 64 KiB); keep single-shard exact LRU for tiny test caps.
        let shard_mask = if cap < (64 << 10) { 0 } else { CACHE_SHARDS - 1 };
        Self {
            cap,
            shard_mask,
            used: AtomicU64::new(0),
            clock: AtomicU64::new(0),
            evict_cursor: AtomicUsize::new(0),
            shards: std::array::from_fn(|_| Mutex::new(Shard::new())),
        }
    }

    fn try_claim(&self, bytes: u64) -> bool {
        if bytes > self.cap {
            return false;
        }
        let mut cur = self.used.load(Ordering::Acquire);
        loop {
            let Some(next) = cur.checked_add(bytes) else { return false };
            if next > self.cap {
                return false;
            }
            match self.used.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    fn evict_cross_shards(&self, skip_idx: usize, bytes: u64) -> bool {
        let start = self.evict_cursor.fetch_add(1, Ordering::Relaxed);
        let count = self.shard_mask + 1;
        loop {
            let mut freed_any = false;
            for step in 0..count {
                let sidx = (start + step) & self.shard_mask;
                if sidx == skip_idx {
                    continue;
                }
                let mut shard = self.shards[sidx].lock().unwrap();
                while let Some(sz) = shard.pop_oldest() {
                    self.used.fetch_sub(sz, Ordering::AcqRel);
                    freed_any = true;
                    if self.try_claim(bytes) {
                        return true;
                    }
                }
            }
            if !freed_any {
                return self.try_claim(bytes);
            }
        }
    }

    fn used_bytes(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }

    fn stats(&self) -> (u64, u64, u64) {
        let (mut hits, mut misses, mut rebuilds) = (0, 0, 0);
        for shard in &self.shards {
            let s = shard.lock().unwrap();
            hits += s.hits;
            misses += s.misses;
            rebuilds += s.rebuilds;
        }
        (hits, misses, rebuilds)
    }

    fn get_or_build(
        &self,
        key: K,
        size: u64,
        cancel: &AtomicBool,
        rebuild: impl FnOnce() -> Result<Arc<V>>,
        cost: impl FnOnce(&V) -> u64,
    ) -> Result<(Arc<V>, bool)> {
        let idx = usize::try_from(key.shard_hash() & self.shard_mask as u64).unwrap_or(0);
        let mut flight = loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Stale);
            }
            let mut shard = self.shards[idx].lock().unwrap();
            let shard_ref = &mut *shard;
            match shard_ref.entries.get_mut(&key) {
                Some(Slot::Ready { age, value, .. }) => {
                    let prev_age = *age;
                    let next_age = self.clock.fetch_add(1, Ordering::Relaxed) + 1;
                    *age = next_age;
                    let out = Arc::clone(value);
                    shard_ref.hits += 1;
                    shard_ref.age.remove(&prev_age);
                    shard_ref.age.insert(next_age, key);
                    return Ok((out, true));
                }
                Some(Slot::InFlight(waiter)) => {
                    let waiter = Arc::clone(waiter);
                    drop(shard);
                    waiter.wait_or_cancel(cancel)?;
                    continue;
                }
                None => {
                    shard.misses += 1;
                    if size > self.cap {
                        drop(shard);
                        break None;
                    }
                    let mut claimed = self.try_claim(size);
                    while !claimed {
                        let Some(sz) = shard.pop_oldest() else { break };
                        self.used.fetch_sub(sz, Ordering::AcqRel);
                        claimed = self.try_claim(size);
                    }
                    if claimed {
                        let waiter = Waiter::new();
                        shard.entries.insert(key, Slot::InFlight(Arc::clone(&waiter)));
                        drop(shard);
                        break Some(Rebuild {
                            lru: self,
                            idx,
                            key,
                            size,
                            waiter,
                            value: None,
                        });
                    }
                    drop(shard);
                    if self.shard_mask == 0 || !self.evict_cross_shards(idx, size) {
                        break None;
                    }
                    // Space claimed across shards; re-check key in target shard under single lock.
                    let mut shard = self.shards[idx].lock().unwrap();
                    if shard.entries.contains_key(&key) {
                        drop(shard);
                        self.used.fetch_sub(size, Ordering::AcqRel);
                        continue;
                    }
                    let waiter = Waiter::new();
                    shard.entries.insert(key, Slot::InFlight(Arc::clone(&waiter)));
                    drop(shard);
                    break Some(Rebuild { lru: self, idx, key, size, waiter, value: None });
                }
            }
        };
        let value = rebuild()?;
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        if let Some(flight) = &mut flight {
            let actual = cost(&value);
            if actual <= flight.size {
                if actual < flight.size {
                    self.used.fetch_sub(flight.size - actual, Ordering::AcqRel);
                }
                flight.size = actual;
                flight.value = Some(Arc::clone(&value));
            }
        }
        Ok((value, false))
    }
}

struct Rebuild<'a, K: ShardKey, V: ?Sized> {
    lru: &'a ShardedLru<K, V>,
    idx: usize,
    key: K,
    size: u64,
    waiter: Arc<Waiter>,
    value: Option<Arc<V>>,
}

impl<K: ShardKey, V: ?Sized> Drop for Rebuild<'_, K, V> {
    fn drop(&mut self) {
        // A failed or unwinding producer releases both space and key-scoped waiters.
        let mut shard = self.lru.shards[self.idx].lock().unwrap();
        if let Some(value) = self.value.take() {
            if shard.evicted.remove(&self.key) {
                shard.rebuilds += 1;
            }
            let age = self.lru.clock.fetch_add(1, Ordering::Relaxed) + 1;
            shard.age.insert(age, self.key);
            shard.entries.insert(self.key, Slot::Ready { age, size: self.size, value });
        } else {
            shard.entries.remove(&self.key);
            self.lru.used.fetch_sub(self.size, Ordering::AcqRel);
        }
        drop(shard);
        self.waiter.finish();
    }
}

pub(super) struct PageCache {
    entries: ShardedLru<PageKey, [u8]>,
    chunks: ShardedLru<u64, Vec<Placement>>,
    refs: ShardedLru<(u64, [i8; 4]), crate::planner::SimpleRefs>,
}

impl PageCache {
    pub(super) fn pick_edges(
        &self,
        chunk: &Chunk,
        file: &FileSource,
        names: &BTreeMap<Vec<u8>, (u32, Extent)>,
    ) -> Result<Arc<Vec<Placement>>> {
        let cancel = AtomicBool::new(false);
        let bytes = (chunk.count * size_of::<Placement>()) as u64 + 128;
        self.chunks
            .get_or_build(
                chunk.range.start,
                bytes,
                &cancel,
                || {
                    file.with_chunk(chunk.range.clone(), &cancel, |buf| {
                        build::read_chunk(laylark_gds::reader::Input::Slice(buf), names, chunk)
                    })
                    .map(Arc::new)
                },
                |_| bytes,
            )
            .map(|p| p.0)
    }

    fn new(shared: u64) -> Self {
        Self::with_refs(shared, 0)
    }
    fn for_pages_only(shared: u64) -> Self {
        Self {
            entries: ShardedLru::new(shared),
            chunks: ShardedLru::new(0),
            refs: ShardedLru::new(0),
        }
    }
    fn with_refs(shared: u64, refs: u64) -> Self {
        // Guarantee at least 50% of shared cache capacity for element page `entries`
        // so `SimpleRefs` / chunk caches cannot thrash decoded pages.
        let entries_floor = shared.div_ceil(2);
        let other = shared - entries_floor;
        let refs_cap = refs.min(other);
        let chunk_cap = (other - refs_cap).min(32 << 20);
        let page_cap = shared - refs_cap - chunk_cap;
        Self {
            entries: ShardedLru::new(page_cap),
            chunks: ShardedLru::new(chunk_cap),
            refs: ShardedLru::new(refs_cap),
        }
    }

    fn load(
        &self,
        key: PageKey,
        cancel: &AtomicBool,
        rebuild: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<(Arc<[u8]>, bool)> {
        self.entries.get_or_build(
            key,
            key.2,
            cancel,
            || {
                let bytes = rebuild()?;
                if bytes.len() as u64 != key.2 {
                    return Err(Error::Stale);
                }
                Ok(Arc::from(bytes))
            },
            |_| key.2,
        )
    }
}

fn split_memory(memory: u64, page_limit: u64, workers: usize, jobs: usize) -> (u64, usize, u64) {
    const MIN_WORKER: u64 = 32 << 20;
    let shared = if jobs > 1 {
        page_limit.min(memory / 4).min(memory.saturating_sub(MIN_WORKER))
    } else {
        0
    };
    let available = memory - shared;
    let n =
        workers.min(jobs).min(usize::try_from(available / MIN_WORKER).unwrap_or(usize::MAX)).max(1);
    (shared, n, available / n as u64)
}

enum Attempt {
    Complete(LayerOutcome),
    Tiled(Box<coverage::TilePlan>),
}

struct Batch<'a> {
    view: Viewport,
    limit: u64,
    cancel: &'a AtomicBool,
    cache: Arc<PageCache>,
}

pub(crate) enum Source<'s> {
    Packed(&'s [u8]),
    Spilled(
        &'s laylark_record::spill::SpillStore,
        &'s [laylark_record::sidecar::BlockDescriptor],
        u64,
    ),
    File(&'s FileSource, &'s GraphPayloads, &'s BTreeMap<Vec<u8>, (u32, Extent)>, u64),
}
pub(crate) struct Shared<'s> {
    pub(crate) tiles: Option<&'s tiles::Cache>,
    pub(crate) graph: &'s Graph,
    pub(crate) index: &'s ContentIndex,
    pub(crate) stats: &'s Stats,
    pub(crate) cells: &'s [CellInfo],
    pub(crate) segments: BTreeMap<Hash, &'s Segment>,
    pub(crate) content: Hash,
    pub(crate) source: Source<'s>,
}
impl GdsDesign<'_> {
    pub fn render_layers_parallel<F>(
        &self,
        viewport: Viewport,
        jobs: &[LayerJob],
        memory_limit: u64,
        workers: usize,
        cancel: &AtomicBool,
        on_layer: F,
    ) -> io::Result<()>
    where
        F: FnMut(LayerResult),
    {
        let mut on_layer = on_layer;
        self.render_batch(
            viewport,
            jobs,
            memory_limit,
            workers,
            cancel,
            (false, |event| {
                if let LayerEvent::Finished(layer) = event {
                    on_layer(layer);
                }
            }),
        )
    }

    pub fn render_layers_parallel_with_tiles(
        &self,
        viewport: Viewport,
        jobs: &[LayerJob],
        memory_limit: u64,
        workers: usize,
        cancel: &AtomicBool,
        on_event: impl FnMut(LayerEvent),
    ) -> io::Result<()> {
        self.render_batch(viewport, jobs, memory_limit, workers, cancel, (true, on_event))
    }

    fn render_batch(
        &self,
        viewport: Viewport,
        jobs: &[LayerJob],
        memory_limit: u64,
        workers: usize,
        cancel: &AtomicBool,
        output: (bool, impl FnMut(LayerEvent)),
    ) -> io::Result<()> {
        let d = &self.data;
        d.file.check()?;
        // The batch allowance includes the tile cache. Hold its maximum on
        // the owner while workers share the LRU, then keep only resident bytes.
        self.tile_lease.set(None);
        let available = self.budget.usage().limit.saturating_sub(self.budget.managed_bytes());
        let memory = memory_limit.min(available);
        let cap = (memory / 6).min(128 << 20);
        self.tiles.resize(cap);
        self.reserve_tiles(cap);
        let result = Shared {
            tiles: Some(&self.tiles),
            graph: &d.graph,
            index: &d.index,
            stats: &d.stats,
            cells: &d.cells,
            segments: d.segments.iter().map(|(&h, s)| (h, s)).collect(),
            content: self.content,
            source: Source::File(&d.file, &d.payloads, &d.names, d.page_limit),
        }
        .stream(viewport, jobs, memory - cap, workers, cancel, output);
        // All scoped workers have joined, including on cancellation or I/O error.
        self.reserve_tiles(self.tiles.bytes());
        result
    }

    fn reserve_tiles(&self, bytes: u64) {
        self.tile_lease.set(None);
        if bytes != 0 {
            match self.budget.reserve(Class::Pinned, bytes) {
                Ok(lease) => self.tile_lease.set(Some(lease)),
                Err(_) => self.tiles.resize(0),
            }
        }
    }
}
fn offer() -> Offer {
    Offer {
        lldb_version: 1,
        vectors: VECTOR_KINDS,
        planes: ALL_PLANES,
        filter_groups: true,
        electrical: Default::default(),
    }
}

fn layer_begin(index: usize, job: LayerJob, step: u32, target: Target) -> Begin {
    let id = index as u64 + 1;
    Begin {
        key: Key {
            stamp: laylark_view::session::Stamp { revision: 1, view: 1 },
            request: id,
            tx_id: id,
        },
        expected: None,
        scope: Scope { layer: job.layer, group: 0, step, target, covered_box: job.covered_box },
    }
}

fn valid_step(job: LayerJob, view: Viewport) -> Option<u32> {
    let step = if job.bitmap { job.preview_step.unwrap_or(1) } else { 1 };
    if job.focus_box.is_some_and(|f| {
        (0..2).any(|i| {
            f.min[i] < job.covered_box.min[i]
                || f.max[i] > job.covered_box.max[i]
                || f.min[i] >= f.max[i]
        })
    }) || step == 0
        || (0..2).any(|i| {
            job.covered_box.min[i] >= job.covered_box.max[i]
                || job.covered_box.min[i] < view.device_box.min[i]
                || job.covered_box.max[i] > view.device_box.max[i]
                || !job.covered_box.min[i]
                    .abs_diff(job.covered_box.max[i])
                    .is_multiple_of(u64::from(step))
        })
    {
        return None;
    }
    Some(step)
}

impl Shared<'_> {
    #[allow(clippy::too_many_arguments)]
    fn worker<'a, 'b>(
        &'a self,
        index: usize,
        layer: Layer,
        batch: &'a Batch<'_>,
        diagnostics: &'a mut LayerDiagnostics,
        budget: &'b Budget<'b>,
        stream: Option<&'a mpsc::SyncSender<LayerEvent>>,
        attempt: u32,
    ) -> Worker<'a, 'b> {
        Worker {
            stream,
            attempt,
            index,
            scene: self,
            cache: &batch.cache,
            diagnostics,
            budget,
            cancel: batch.cancel,
            layer,
            loaded: BTreeMap::new(),
            defaults: BTreeMap::new(),
            flat_skips: BTreeMap::new(),
            active_pages: BTreeSet::new(),
            active_blobs: BTreeSet::new(),
            used: 0,
        }
    }

    pub(crate) fn render<F>(
        &self,
        view: Viewport,
        jobs: &[LayerJob],
        memory: u64,
        workers: usize,
        cancel: &AtomicBool,
        mut on_layer: F,
    ) -> io::Result<()>
    where
        F: FnMut(LayerResult),
    {
        self.stream(
            view,
            jobs,
            memory,
            workers,
            cancel,
            (false, |event| {
                if let LayerEvent::Finished(layer) = event {
                    on_layer(layer);
                }
            }),
        )
    }

    fn stream(
        &self,
        view: Viewport,
        jobs: &[LayerJob],
        memory: u64,
        workers: usize,
        cancel: &AtomicBool,
        (partials, mut on_event): (bool, impl FnMut(LayerEvent)),
    ) -> io::Result<()> {
        if jobs.is_empty() {
            return Ok(());
        }
        let page_limit = match self.source {
            Source::File(_, _, _, bytes) | Source::Spilled(_, _, bytes) => bytes,
            Source::Packed(_) => 0,
        };
        // A lone coverage layer can use the pool across tiles. Keep the original
        // split for ordinary batches and for small single-tile views.
        let mut parallelism = jobs.len();
        if partials && jobs.len() < workers {
            for (index, &job) in jobs.iter().enumerate() {
                if let Some(step) = valid_step(job, view) {
                    let begin =
                        layer_begin(index, job, step, Target::Tiles { plane_mask: ALL_PLANES });
                    if let Some(grid) = tiles::Grid::new(self.content, view, begin.scope) {
                        parallelism = parallelism.max(grid.tiles().take(workers).count());
                    }
                }
            }
        }
        let (shared, n, limit) = split_memory(memory, page_limit, workers, parallelism);
        let next = AtomicUsize::new(0);
        let plans: Vec<OnceLock<Option<Box<coverage::TilePlan>>>> =
            jobs.iter().map(|_| OnceLock::new()).collect();
        let schedule = OnceLock::new();
        let cache = match self.source {
            Source::Spilled(..) => Arc::new(PageCache::for_pages_only(shared)),
            _ => Arc::new(PageCache::new(shared)),
        };
        let batch = &Batch { view, limit, cancel, cache };
        let (tx, rx) = mpsc::sync_channel(256);
        std::thread::scope(|scope| -> io::Result<()> {
            for _ in 0..n {
                let tx = tx.clone();
                let (schedule, plans, next) = (&schedule, &plans, &next);
                std::thread::Builder::new().spawn_scoped(scope, move || {
                    let finish = |index: usize,
                                  mut diagnostics: LayerDiagnostics,
                                  result: Result<LayerOutcome>| {
                        let job = jobs[index];
                        let result = self.fallback(
                            index,
                            job,
                            batch,
                            &mut diagnostics,
                            partials.then_some(&tx),
                            result,
                        );
                        let outcome = if cancel.load(Ordering::Relaxed) {
                            LayerOutcome::Cancelled
                        } else {
                            match result {
                                Ok(v) => v,
                                Err(Error::Unsupported { ordinal, reason }) => {
                                    diagnostics.unsupported = Some((ordinal, reason));
                                    LayerOutcome::Unsupported
                                }
                                Err(
                                    e @ (Error::Reduce
                                    | Error::Capacity
                                    | Error::Backpressure
                                    | Error::SerialLimit),
                                ) => {
                                    diagnostics.reduce_reason = Some(match e {
                                        Error::Capacity => "capacity",
                                        Error::Backpressure => "backpressure",
                                        Error::SerialLimit => "serial_limit",
                                        _ => diagnostics.reduce_reason.unwrap_or("engine_reduce"),
                                    });
                                    LayerOutcome::Reduce
                                }
                                Err(e) => LayerOutcome::Error(format!("{e:?}")),
                            }
                        };
                        tx.send(LayerEvent::Finished(LayerResult {
                            index,
                            layer: job.layer,
                            outcome,
                            diagnostics,
                        }))
                        .is_ok()
                    };
                    // Auto can choose coverage only after planning on a cold grid.
                    // Publish vectors and single tiles immediately, then use the
                    // same workers for all admitted multi-tile layers.
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&job) = jobs.get(index) else { break };
                        let mut diagnostics =
                            LayerDiagnostics { requested_bitmap: job.bitmap, ..Default::default() };
                        let result = if cancel.load(Ordering::Relaxed) {
                            Err(Error::Stale)
                        } else {
                            self.attempt(
                                index,
                                job,
                                batch,
                                &mut diagnostics,
                                partials.then_some(&tx),
                                1,
                            )
                        };
                        let result = match result {
                            Ok(Attempt::Tiled(plan)) => {
                                plans[index].set(Some(plan)).ok();
                                continue;
                            }
                            Ok(Attempt::Complete(outcome)) => Ok(outcome),
                            Err(e) => Err(e),
                        };
                        plans[index].set(None).ok();
                        if !finish(index, diagnostics, result) {
                            return;
                        }
                    }
                    if !partials {
                        return;
                    }
                    let schedule = schedule.get_or_init(|| coverage::Schedule::new(plans));
                    while let Some((plan, rank)) = schedule.next() {
                        let mut diagnostics = LayerDiagnostics::default();
                        let result = self.tile_task(plan, rank, batch, &mut diagnostics, &tx);
                        if let Some(result) = result
                            && !finish(plan.index, diagnostics, result)
                        {
                            break;
                        }
                    }
                })?;
            }
            drop(tx);
            for mut event in rx {
                if cancel.load(Ordering::Relaxed) {
                    let LayerEvent::Finished(r) = &mut event else { continue };
                    r.outcome = LayerOutcome::Cancelled;
                    r.diagnostics.payload_bytes = 0;
                    r.diagnostics.reduce_reason = None;
                }
                on_event(event);
            }
            Ok(())
        })
    }
    fn fallback(
        &self,
        index: usize,
        job: LayerJob,
        batch: &Batch<'_>,
        diagnostics: &mut LayerDiagnostics,
        stream: Option<&mpsc::SyncSender<LayerEvent>>,
        result: Result<LayerOutcome>,
    ) -> Result<LayerOutcome> {
        if !job.whole_vectors()
            && self.tiles.is_some()
            && matches!(result, Err(Error::Reduce))
            && matches!(diagnostics.reduce_reason, None | Some("parts_limit" | "work_limit"))
            && job.preview_step.unwrap_or(1) == 1
            && !batch.cancel.load(Ordering::Relaxed)
        {
            // A fallback is a new fixed-step preview transaction, never a
            // step-1 publication. The original vector/local path runs first.
            if let Some(step) = [4u32, 2].into_iter().find(|&n| {
                (0..2).all(|i| {
                    job.covered_box.max[i]
                        .abs_diff(job.covered_box.min[i])
                        .is_multiple_of(u64::from(n))
                })
            }) {
                let begin = layer_begin(index, job, step, Target::Tiles { plane_mask: ALL_PLANES });
                if let Some(grid) = tiles::Grid::new(self.content, batch.view, begin.scope)
                    && self.tiles.is_some_and(|cache| cache.failed_in(&grid, job.covered_box))
                {
                    return result;
                }
                diagnostics.reduce_reason = None;
                return match self.attempt(
                    index,
                    LayerJob { bitmap: true, preview_step: Some(step), ..job },
                    batch,
                    diagnostics,
                    stream,
                    2,
                )? {
                    Attempt::Complete(outcome) => Ok(outcome),
                    Attempt::Tiled(_) => unreachable!("fallback runs as a single job"),
                };
            }
        }
        result
    }
    fn attempt(
        &self,
        index: usize,
        job: LayerJob,
        batch: &Batch<'_>,
        diagnostics: &mut LayerDiagnostics,
        stream: Option<&mpsc::SyncSender<LayerEvent>>,
        attempt: u32,
    ) -> Result<Attempt> {
        let Batch { view, limit, cancel, .. } = *batch;
        if limit == 0 {
            diagnostics.reduce_reason = Some("budget");
            return Err(Error::Reduce);
        }
        let b = Budget::new(Usage { limit, ..Default::default() }, None)?;
        let offer = offer();
        let Some(step) = valid_step(job, view) else {
            diagnostics.reduce_reason = Some("invalid_scope");
            return Err(Error::Reduce);
        };
        let target =
            if job.bitmap { Target::Tiles { plane_mask: ALL_PLANES } } else { Target::Vectors };
        let mut store = self.worker(index, job.layer, batch, diagnostics, &b, stream, attempt);
        let mut parts = Storage::new(&b);
        let id = index as u64 + 1;
        let initial_begin = layer_begin(index, job, step, target);
        let layout = Layout {
            graph: self.graph,
            index: self.index,
            cells: self.cells,
            stats: self.stats,
            store: &store,
            disk: match self.source {
                Source::File(..) => Some(&store),
                _ => None,
            },
            sidecar: match self.source {
                Source::Packed(bytes) => Some(bytes),
                _ => None,
            },
        };
        if job.bitmap
            && self.graph.roots().iter().any(|&id| self.cells[id as usize].flatten_work > 100_000)
        {
            store.diagnostics.reduce_reason = Some("flatten_work");
            return Err(Error::Reduce);
        }
        // Keep Auto on tiles while any coverage overlaps. Only missing
        // tiles need a world walk after a pan.
        let mut bitmap_begin = initial_begin;
        bitmap_begin.scope.target = Target::Tiles { plane_mask: ALL_PLANES };
        let grid = self.tiles.zip(tiles::Grid::new(self.content, view, bitmap_begin.scope));
        if let Some((cache, ref grid)) = grid
            && (job.bitmap || (!job.prefer_vectors && cache.has_any(grid)))
        {
            return store.coverage(bitmap_begin, view, offer, cache, grid, job);
        }
        let mut stats = crate::planner::PlanStats::default();
        let planned = if job.whole_vectors() {
            layout.whole_vectors(initial_begin, view, &mut parts, &b, cancel, &mut stats)
        } else {
            layout.plan_with_cancel(initial_begin, view, &mut parts, &b, cancel, &mut stats)
        };
        store.diagnostics.unique_pages = stats.unique_pages;
        store.diagnostics.expanded_parts = parts.rows.len();
        store.diagnostics.reduce_reason = stats.reduce_reason;
        let visible = planned?;
        store.diagnostics.approximate = stats.approximate;
        if let Some((cache, ref grid)) = grid
            && visible.render(&parts.rows, self.content, tiles::side(step)).admission
                == Admission::Bitmap
        {
            drop(parts);
            return store.coverage(bitmap_begin, view, offer, cache, grid, job);
        }
        let steps = [step];

        // Bounded retry loop handles `Error::Need(Need::Blob(_))` for oversized external
        // elements by loading the missing blob into `store` and restarting a fresh local
        // `Engine` with the identical LLDB wire key `(revision=1, view=1, request=id, tx_id=id)`.
        for _attempt in 0..32 {
            let mut engine = Engine::open(&b, view, offer, offer, Default::default())?;
            let key = Key { stamp: engine.session().stamp(), request: id, tx_id: id };
            let mut plan = visible.render(&parts.rows, self.content, tiles::side(step));
            // Auto admission already chose coverage. Request the same planes as explicit tiles.
            let target = if !job.bitmap && matches!(plan.admission, Admission::Bitmap) {
                Target::Tiles { plane_mask: ALL_PLANES }
            } else {
                target
            };
            let begin = Begin {
                key,
                expected: None,
                scope: Scope {
                    layer: job.layer,
                    group: 0,
                    step,
                    target,
                    covered_box: job.covered_box,
                },
            };
            if job.bitmap && job.preview_step.is_some() {
                plan.steps = &steps;
                plan.admission = Admission::Bitmap;
            }
            let mut run = engine.start(begin, plan)?;
            loop {
                store.check()?;
                let progress = match run.advance(key, &store) {
                    Err(Error::Need(need @ Need::Blob(_))) => {
                        drop(run);
                        drop(engine);
                        store.supply(need)?;
                        break;
                    }
                    other => other?,
                };
                match progress {
                    Progress::Pending | Progress::Retry(_) => {}
                    Progress::Missing(n) => store.supply(n)?,
                    Progress::Ready(p) => {
                        let mut lldb = Vec::new();
                        crate::session::packet(&mut lldb, &p, Some(cancel))
                            .map_err(|_| Error::Capacity)?;
                        store.diagnostics.actual_step = p.report.scope.step;
                        store.diagnostics.actual_bitmap =
                            matches!(p.report.scope.target, Target::Tiles { .. });
                        // Only a complete set of structure-local pages can outlive a pan.
                        // A clipped world plan may contain just part of the layer.
                        store.diagnostics.complete_vectors = !store.diagnostics.actual_bitmap
                            && (job.whole_vectors()
                                || self.tiles.is_some()
                            && !visible.unique.is_empty()
                            // Deferred placements are viewport-specific even when all
                            // leaf pages are present. Roots can have no pages at all.
                            && !self.cells.iter().any(|c| c.reachable && c.disk_layers.contains(&job.layer))
                            && self.index.structures.iter().all(|(&node, entry)| {
                                let c = &self.cells[node as usize];
                                !c.reachable
                                    || !c.layers.contains(&job.layer)
                                    || self.segments[&entry.segment]
                                        .directory()
                                        .iter()
                                        .enumerate()
                                        .all(|(i, p)| {
                                            !laylark_view::traverse::page_candidate(
                                                p,
                                                None,
                                                Some(job.layer),
                                            ) || u32::try_from(i).is_ok_and(|page| {
                                                visible.unique.contains(&(node, page))
                                            })
                                        })
                            }));
                        store.diagnostics.payload_bytes = lldb.len();
                        return Ok(Attempt::Complete(LayerOutcome::Ready {
                            lldb,
                            step: store.diagnostics.actual_step,
                            bitmap: store.diagnostics.actual_bitmap,
                        }));
                    }
                }
            }
        }
        store.diagnostics.reduce_reason = Some("work_limit");
        Err(Error::Reduce)
    }
}

struct Worker<'s, 'b> {
    stream: Option<&'s mpsc::SyncSender<LayerEvent>>,
    attempt: u32,
    index: usize,
    scene: &'s Shared<'s>,
    cache: &'s PageCache,
    diagnostics: &'s mut LayerDiagnostics,
    budget: &'b Budget<'b>,
    cancel: &'s AtomicBool,
    layer: Layer,
    loaded: BTreeMap<Hash, (Lease<'b>, Arc<[u8]>)>,
    defaults: BTreeMap<u32, (laylark_record::prov::DefaultProvenance, Hash)>,
    flat_skips: BTreeMap<(u32, Hash), Vec<u64>>,
    active_pages: BTreeSet<Hash>,
    active_blobs: BTreeSet<Hash>,
    used: u64,
}
impl Inventory for Worker<'_, '_> {
    fn segment(&self, _: u32, h: Hash) -> Option<&Segment> {
        self.scene.segments.get(&h).copied()
    }
    fn has_page(&self, h: Hash) -> bool {
        self.loaded.contains_key(&h)
    }
    fn companion(&self, node: u32, page: u32) -> Option<&[Placement]> {
        let Source::File(_, p, ..) = self.scene.source else { return None };
        p.placements.get(&(node, page)).map(Vec::as_slice)
    }
}
impl Disk for Worker<'_, '_> {
    fn simple_refs(
        &self,
        chunk: &Chunk,
        parent: laylark_raster::engine::Orientation,
    ) -> Result<Option<Arc<crate::planner::SimpleRefs>>> {
        use laylark_record::graph::PlacementTransform;
        self.check()?;
        // Resolve D4 and array steps once per parent orientation. Store an
        // origin and a template index per placement across bands and layers.
        use crate::planner::{SimpleRefs, union};
        let bytes = SimpleRefs::bytes(chunk.count);
        let (refs, _) = self.cache.refs.get_or_build(
            (chunk.range.start, parent.matrix()),
            bytes,
            self.cancel,
            || {
                let source = self.read_edges(chunk)?;
                let mut compact = SimpleRefs {
                    entries: Vec::with_capacity(source.len()),
                    templates: Vec::new(),
                    bounds: Vec::with_capacity(source.len().div_ceil(SimpleRefs::GROUP)),
                };
                let mut dictionary = BTreeMap::new();
                // RGBA masks are OR-only. Cluster repeated children and nearby
                // origins so a whole group can be rejected by layer or bounds.
                // The original placement order stays intact for exact queries.
                let mut ordered: Vec<_> = source.iter().collect();
                ordered.sort_unstable_by_key(|edge| {
                    let origin = match edge.transform {
                        PlacementTransform::Gds { origin, .. } => origin,
                        _ => [0; 2],
                    };
                    (edge.child, origin[1], origin[0])
                });
                for edge in ordered {
                    let PlacementTransform::Gds { origin, transform, array } = edge.transform
                    else {
                        return Err(Error::Reduce);
                    };
                    if compact.entries.len() % SimpleRefs::GROUP == 0 {
                        compact.bounds.push(Extent::Empty);
                    }
                    let bounds = compact.bounds.last_mut().unwrap();
                    *bounds = union(*bounds, edge.extent);
                    let linear = parent.child(transform)?;
                    let mut dims = [1, 1];
                    let mut steps = [[0; 2]; 2];
                    if let Some(a) = array {
                        dims = [a.columns, a.rows];
                        for i in 0..2 {
                            let n = i64::from(dims[i]);
                            for j in 0..2 {
                                let span = i64::from(a.points[i + 1][j]) - i64::from(origin[j]);
                                if n == 0 || span % n != 0 {
                                    return Err(Error::Reduce);
                                }
                                steps[i][j] = span / n;
                            }
                            steps[i] = parent.apply([0; 2], steps[i])?;
                        }
                    }
                    let key = (edge.child, linear.matrix(), dims, steps);
                    let id = *dictionary.entry(key).or_insert_with(|| {
                        let id = compact.templates.len() as u16;
                        compact.templates.push(crate::planner::Template {
                            node: edge.child,
                            linear,
                            dims,
                            steps,
                        });
                        id
                    });
                    compact.entries.push((origin, id));
                }
                compact.templates.shrink_to_fit();
                Ok(Arc::new(compact))
            },
            SimpleRefs::cost,
        )?;
        Ok(Some(refs))
    }

    fn read_edges(&self, chunk: &Chunk) -> Result<Arc<Vec<Placement>>> {
        self.check()?;
        // A batch has a single immutable file. Adjacent tiles and different
        // layers often visit the same deferred SREF/AREF range.
        let Source::File(file, _, names, _) = self.scene.source else { return Err(Error::Stale) };
        let bytes = (chunk.count * size_of::<Placement>()) as u64 + 128;
        let (edges, _) = self.cache.chunks.get_or_build(
            chunk.range.start,
            bytes,
            self.cancel,
            || {
                file.with_chunk(chunk.range.clone(), self.cancel, |buf| {
                    let mut edges =
                        build::read_chunk(laylark_gds::reader::Input::Slice(buf), names, chunk)?;
                    edges.shrink_to_fit();
                    Ok(edges)
                })
                .map(Arc::new)
            },
            |_| bytes,
        )?;
        Ok(edges)
    }
}
impl Store for Worker<'_, '_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        let (lease, bytes) = self.loaded.get(&h)?;
        InputBytes::pinned(lease, bytes).ok()
    }
    fn origins(&self, node: u32) -> Option<(&laylark_record::prov::DefaultProvenance, Hash)> {
        self.defaults.get(&node).map(|(d, h)| (d, *h))
    }
    fn gds_ordinal(&self, node: u32, segment: Hash, own_ordinal: u64) -> u64 {
        let mut orig_own = own_ordinal;
        if let Some(skips) = self.flat_skips.get(&(node, segment)) {
            for &skip in skips {
                if skip <= orig_own {
                    orig_own = orig_own.saturating_add(1);
                } else {
                    break;
                }
            }
        }
        self.scene.graph.own_to_gds_ordinal(node, orig_own)
    }
}
impl laylark_raster::rgba_direct::LayerPlanner for Worker<'_, '_> {
    fn disk(&self) -> Option<&dyn Disk> {
        matches!(self.scene.source, Source::File(..)).then_some(self as &dyn Disk)
    }
}
impl laylark_raster::rgba_direct::RgbaPageStore for Worker<'_, '_> {
    fn check_cancel(&self) -> Result<()> {
        self.check()
    }
    fn clear_active(&mut self) {
        self.active_pages.clear();
        self.active_blobs.clear();
    }
    fn load_page(&mut self, p: laylark_raster::engine::Page, need_prov: bool) -> Result<()> {
        self.active_pages.insert(p.page_hash);
        if !self.loaded.contains_key(&p.page_hash) {
            let seg = self.scene.segments.get(&p.segment).ok_or(Error::Stale)?;
            let entry = seg.directory().get(p.page as usize).ok_or(Error::Stale)?;
            let len = u64::from(entry.byte_length);
            self.evict_unprotected(len, &Default::default());
            self.load(p.page_hash, len, Some((p.node, p.page)))?;
        }
        if need_prov {
            self.ensure_origins_for_segment(p.node, p.segment)?;
        }
        Ok(())
    }
    fn supply_blob(&mut self, h: Hash) -> Result<bool> {
        if self.active_blobs.contains(&h) {
            return Ok(false);
        }
        self.supply(Need::Blob(h))?;
        Ok(true)
    }
}
impl<'b> Worker<'_, 'b> {
    pub(super) fn ensure_origins_for_segment(&mut self, node: u32, segment: Hash) -> Result<()> {
        self.ensure_origins(node)?;
        if self.scene.graph.node(node).and_then(|n| n.segment) != Some(segment)
            && !self.flat_skips.contains_key(&(node, segment))
        {
            let mut own_skips = Vec::new();
            let count = self.scene.graph.node_count();
            'outer: for owner in 0..count {
                for span in self.scene.graph.virtual_flattens(owner as u32) {
                    if span.donor == node && span.flat_segment == Some(segment) {
                        for &ord in &span.skipped_donor {
                            if let Some(own) = self.scene.graph.gds_to_own_ordinal(node, ord) {
                                own_skips.push(own);
                            }
                        }
                        own_skips.sort_unstable();
                        own_skips.dedup();
                        break 'outer;
                    }
                }
            }
            self.flat_skips.insert((node, segment), own_skips);
        }
        Ok(())
    }
    pub(super) fn ensure_origins(&mut self, node: u32) -> Result<()> {
        if self.defaults.contains_key(&node) {
            return Ok(());
        }
        let Some(&block) = self.scene.index.provenance.get(&node) else {
            return Ok(());
        };
        let payload = match self.scene.source {
            Source::Packed(src) => {
                let side = Sidecar::open(&src, src.len() as u64)?;
                side.block_bytes(block as usize, src.len() as u64)?
            }
            Source::Spilled(store, blocks, _) => {
                use laylark_record::blob::ReadAt as _;
                let desc = blocks.get(block as usize).ok_or(Error::Stale)?;
                let len = usize::try_from(desc.length).map_err(|_| Error::Capacity)?;
                let mut buf = Vec::new();
                buf.try_reserve_exact(len).map_err(|_| Error::Capacity)?;
                buf.resize(len, 0);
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
            Source::File(..) => return Ok(()),
        };
        let info = self.scene.graph.node(node).ok_or(Error::Stale)?;
        let count = info
            .counts
            .iter()
            .try_fold(0u64, |a, &n| a.checked_add(n))
            .ok_or(Error::Capacity)?;
        let defaults = laylark_record::prov::DefaultProvenance::decode(&payload, count)?;
        self.defaults.insert(node, (defaults, Hash::of(&payload)));
        Ok(())
    }
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) { Err(Error::Stale) } else { Ok(()) }
    }
    fn soft_cap(&self) -> u64 {
        match self.scene.source {
            Source::File(_, _, _, n) | Source::Spilled(_, _, n) => n,
            _ => 24 << 20,
        }
        .min(self.budget.usage().limit / 3)
    }
    fn evict_unprotected(&mut self, incoming: u64, protected: &BTreeSet<Hash>) {
        let cap = self.soft_cap();
        while self.used.saturating_add(incoming) > cap {
            let Some(&victim) = self.loaded.keys().find(|k| !protected.contains(k)) else {
                break;
            };
            if let Some((lease, _)) = self.loaded.remove(&victim) {
                self.used = self.used.saturating_sub(lease.bytes());
            }
        }
    }
    fn load(&mut self, h: Hash, len: u64, page: Option<(u32, u32)>) -> Result<()> {
        self.check()?;
        if self.loaded.contains_key(&h) {
            return Ok(());
        }
        let lease = self.budget.reserve(Class::Pinned, len)?;
        let index = self.scene.index;
        let bytes: Arc<[u8]> = match self.scene.source {
            Source::Packed(src) => {
                let side = Sidecar::open(&src, src.len() as u64)?;
                Arc::from(index.packed_bytes(&side, h, len)?)
            }
            Source::Spilled(store, blocks, _) => {
                let (bytes, hit) =
                    self.cache.load((self.scene.content, h, len), self.cancel, || {
                        self.diagnostics.page_rebuilds += 1;
                        Ok(index.packed_bytes_at(&store, blocks, h, len)?)
                    })?;
                self.diagnostics.page_cache_hits += usize::from(hit);
                bytes
            }
            Source::File(file, ..) => {
                if let Some((node, p)) = page {
                    let seg = self
                        .scene
                        .segments
                        .get(&index.structures.get(&node).ok_or(Error::Stale)?.segment)
                        .ok_or(Error::Stale)?;
                    let (bytes, hit) =
                        self.cache.load((self.scene.content, h, len), self.cancel, || {
                            let _scratch = self.budget.reserve(Class::Scratch, 4 * len + 65536)?;
                            self.diagnostics.page_rebuilds += 1;
                            Ok(index.rebuild_gds_page(
                                node,
                                p as usize,
                                seg,
                                &file::LocalReader { file, cancel: Some(self.cancel), abort: None },
                                file,
                            )?)
                        })?;
                    self.diagnostics.page_cache_hits += usize::from(hit);
                    bytes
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
                    Arc::from(bytes)
                }
            }
        };
        self.used = self.used.saturating_add(len);
        self.loaded.insert(h, (lease, bytes));
        Ok(())
    }
    fn supply(&mut self, need: Need) -> Result<()> {
        // Only required pins/scratch can propagate Reduce here. Speculative
        // blob preloads deliberately ignore failed reservations.
        self.supply_required(need).inspect_err(|e| {
            if matches!(e, Error::Reduce) {
                self.diagnostics.reduce_reason = Some("budget");
            }
        })
    }

    fn supply_required(&mut self, need: Need) -> Result<()> {
        match need {
            Need::Page(node, p, h) => {
                let (seg, len) = match self.scene.source {
                    Source::File(..) => {
                        let seg = self
                            .scene
                            .graph
                            .node(node)
                            .and_then(|n| self.scene.segments.get(&n.segment?))
                            .copied()
                            .ok_or(Error::Stale)?;
                        let row = seg
                            .directory()
                            .get(p as usize)
                            .filter(|r| r.hash == h)
                            .ok_or(Error::Stale)?;
                        (seg, u64::from(row.byte_length))
                    }
                    Source::Packed(_) | Source::Spilled(..) => {
                        let len = self.scene.index.packed.get(&h).ok_or(Error::Stale)?.length;
                        let seg = self
                            .scene
                            .graph
                            .node(node)
                            .and_then(|n| self.scene.segments.get(&n.segment?))
                            .copied()
                            .filter(|s| {
                                s.directory().get(p as usize).is_some_and(|r| r.hash == h)
                            })
                            .or_else(|| {
                                self.scene
                                    .segments
                                    .values()
                                    .copied()
                                    .find(|s| {
                                        s.directory().get(p as usize).is_some_and(|r| r.hash == h)
                                    })
                            })
                            .ok_or(Error::Stale)?;
                        (seg, len)
                    }
                };
                let mut protected = self.active_pages.clone();
                protected.extend(self.active_blobs.iter().copied());
                protected.insert(h);
                self.evict_unprotected(len, &protected);
                self.load(h, len, Some((node, p)))?;
                self.active_pages.insert(h);
                let mut blobs = Vec::new();
                for elem in seg.open_page(p as usize, &self.loaded[&h].1)?.elements() {
                    let elem = elem?;
                    if elem.layer == Some(self.layer)
                        && let ElementData::External { hash, length } = elem.data
                    {
                        blobs.push((hash, length));
                    }
                }
                // Best-effort preload within soft cap; never fail Need::Page on speculative blobs.
                let cap = self.soft_cap();
                for (bh, blen) in blobs {
                    if self.loaded.contains_key(&bh) {
                        self.active_blobs.insert(bh);
                        protected.insert(bh);
                        continue;
                    }
                    let protected_used: u64 = self
                        .loaded
                        .iter()
                        .filter(|(k, _)| protected.contains(k))
                        .map(|(_, (l, _))| l.bytes())
                        .sum();
                    if protected_used.saturating_add(blen) > cap {
                        break;
                    }
                    protected.insert(bh);
                    self.evict_unprotected(blen, &protected);
                    if self.load(bh, blen, None).is_err() {
                        protected.remove(&bh);
                        break;
                    }
                    self.active_blobs.insert(bh);
                }
                Ok(())
            }
            Need::Blob(h) => {
                let len = match self.scene.source {
                    Source::Packed(_) | Source::Spilled(..) => {
                        self.scene.index.packed.get(&h).ok_or(Error::Stale)?.length
                    }
                    Source::File(file, ..) => file.get(h)?.ok_or(Error::Stale)?.length(),
                };
                let mut protected = self.active_pages.clone();
                protected.extend(self.active_blobs.iter().copied());
                protected.insert(h);
                self.evict_unprotected(len, &protected);
                self.load(h, len, None)?;
                self.active_blobs.insert(h);
                Ok(())
            }
            _ => Err(Error::Stale),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_shares_and_cache_fit_the_remainder() {
        assert_eq!(split_memory(512 << 20, 128 << 20, 64, 64), (128 << 20, 12, 32 << 20));
        assert_eq!(split_memory(512 << 20, 128 << 20, 16, 1), (0, 1, 512 << 20));
        assert_eq!(split_memory(16 << 20, 128 << 20, 8, 8), (0, 1, 16 << 20));
        assert_eq!(split_memory(0, 128 << 20, 8, 8), (0, 1, 0));
    }

    #[test]
    fn independent_lru_and_chunk_single_flight() {
        let cache = PageCache::new(4);
        let cancel = AtomicBool::new(false);
        let page =
            |i| cache.load((Hash::of(b"d"), Hash::of(&[i]), 1), &cancel, || Ok(vec![i])).unwrap().1;
        let builds = AtomicUsize::new(0);
        let chunk = |i, size| {
            cache
                .chunks
                .get_or_build(
                    i,
                    size,
                    &cancel,
                    || {
                        builds.fetch_add(1, Ordering::Relaxed);
                        Ok(Arc::new(Vec::new()))
                    },
                    |_| size,
                )
                .unwrap()
                .1
        };
        assert!(!page(1) && !page(2) && page(1));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| chunk(1, 1));
            }
        });
        assert_eq!(builds.load(Ordering::Relaxed), 1);
        assert!(!chunk(2, 1) && chunk(1, 1) && !chunk(3, 1));
        assert!(chunk(1, 1) && !chunk(2, 1));
        assert!(!chunk(4, 3) && !chunk(4, 3) && chunk(1, 1));
        assert!(!page(3) && page(1) && !page(2));
        assert!(chunk(1, 1));
        let (_, _, entry_rebuilds) = cache.entries.stats();
        let (chunk_hits, chunk_misses, chunk_rebuilds) = cache.chunks.stats();
        assert_eq!(entry_rebuilds, 1);
        assert_eq!(chunk_rebuilds, 1);
        assert!(chunk_hits >= 7);
        assert!(chunk_misses >= 6);
        let split = PageCache::with_refs(4096, 3000);
        assert!(split.entries.cap >= 2048, "entries must have >= 50% floor");
        assert_eq!(split.entries.cap + split.chunks.cap + split.refs.cap, 4096);
        let pages_only = PageCache::for_pages_only(4096);
        assert_eq!(pages_only.entries.cap, 4096);
        assert_eq!(pages_only.chunks.cap, 0);
        assert_eq!(pages_only.refs.cap, 0);

        // Exercise 64-shard mode (>= 64 KiB cap): zero-copy Arc<[u8]> hits & concurrent safety.
        let sharded = PageCache::for_pages_only(4 << 20);
        assert_eq!(sharded.entries.shard_mask, CACHE_SHARDS - 1);
        let key_a = (Hash::of(b"d"), Hash::of(b"page-a"), 4096);
        let (first, hit0) = sharded.load(key_a, &cancel, || Ok(vec![0x5a; 4096])).unwrap();
        assert!(!hit0);
        let (second, hit1) = sharded.load(key_a, &cancel, || panic!("must hit cache")).unwrap();
        assert!(hit1);
        assert!(Arc::ptr_eq(&first, &second), "PageCache::load hit must be zero-copy Arc<[u8]>");
        std::thread::scope(|s| {
            for t in 0..8u8 {
                let sharded = &sharded;
                let cancel = &cancel;
                s.spawn(move || {
                    for p in 0..64u16 {
                        let k = (Hash::of(b"d"), Hash::of(&p.to_le_bytes()), 1024);
                        let (buf, _) =
                            sharded.load(k, cancel, || Ok(vec![t ^ (p as u8); 1024])).unwrap();
                        assert_eq!(buf.len(), 1024);
                    }
                });
            }
        });
    }

    #[test]
    fn waiting_worker_can_cancel_while_producer_is_blocked() {
        let cache = PageCache::new(1);
        let key = (Hash::of(b"design"), Hash::of(b"x"), 1);
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let (started, ready) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            let (done, result) = mpsc::channel();
            let cache = &cache;
            let cancel = &cancel;
            let producer = scope.spawn(move || {
                cache.load(key, cancel, || {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok(vec![b'x'])
                })
            });
            ready.recv().unwrap();
            scope.spawn(move || {
                done.send(cache.load(key, cancel, || panic!("duplicate rebuild"))).unwrap();
            });
            std::thread::sleep(Duration::from_millis(10));
            cancel.store(true, Ordering::Relaxed);
            let cancelled = result.recv_timeout(Duration::from_secs(1));
            release.send(()).unwrap();
            assert!(matches!(cancelled, Ok(Err(Error::Stale))));
            assert!(matches!(producer.join().unwrap(), Err(Error::Stale)));
        });
        cancel.store(false, Ordering::Relaxed);
        assert!(matches!(cache.load(key, &cancel, || Err(Error::Stale)), Err(Error::Stale)));
        let (first, hit) = cache.load(key, &cancel, || Ok(vec![b'x'])).unwrap();
        assert!(!hit);
        let (second, hit2) = cache.load(key, &cancel, || panic!()).unwrap();
        assert!(hit2);
        assert_eq!(first.as_ref(), &[b'x']);
        assert!(Arc::ptr_eq(&first, &second));
    }
}
