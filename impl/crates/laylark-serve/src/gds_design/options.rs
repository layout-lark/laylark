use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct GdsCacheConfig {
    pub dir: PathBuf,
    pub max_bytes: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenStage {
    CheckingCache,
    Digesting,
    Indexing,
    Scanning,
    BuildingGraph,
    WritingCache,
    Ready,
}
#[derive(Clone, Debug)]
pub struct OpenProgress {
    pub stage: OpenStage,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub cells_done: u64,
    pub cells_total: u64,
    pub cache_hit: bool,
}
#[derive(Clone)]
pub struct GdsOptions {
    pub workers: Option<usize>,
    pub page_cache_bytes: Option<u64>,
    pub cache: Option<GdsCacheConfig>,
    pub read_policy: laylark_gds::ReadPolicy,
    pub cancel: Option<Arc<AtomicBool>>,
    pub progress: Option<Arc<dyn Fn(OpenProgress) + Send + Sync>>,
}
impl Default for GdsOptions {
    fn default() -> Self {
        Self {
            workers: None,
            page_cache_bytes: None,
            cache: None,
            read_policy: laylark_gds::ReadPolicy::TapeoutCompat,
            cancel: None,
            progress: None,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub total_bytes: u64,
    pub max_bytes: u64,
}

pub(super) struct Monitor<'a> {
    pub options: &'a GdsOptions,
    abort: AtomicBool,
    total: u64,
    workers: usize,
    cells: AtomicU64,
    done: AtomicU64,
    bytes: AtomicU64,
    start: Instant,
    next_ms: AtomicU64,
}
impl<'a> Monitor<'a> {
    pub(super) fn new(options: &'a GdsOptions, total: u64) -> Self {
        let workers = if total < (1 << 20) && options.workers.is_none() {
            1
        } else {
            options
                .workers
                .unwrap_or_else(|| {
                    std::thread::available_parallelism().map_or(1, usize::from).min(16)
                })
                .clamp(1, 64)
        };
        Self {
            options,
            abort: AtomicBool::new(false),
            total,
            workers,
            cells: AtomicU64::new(0),
            done: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            start: Instant::now(),
            next_ms: AtomicU64::new(0),
        }
    }
    pub(super) fn workers(&self) -> usize {
        self.workers
    }
    pub(super) fn fail(&self) {
        self.abort.store(true, Ordering::Relaxed);
    }
    pub(super) fn abort_flag(&self) -> &AtomicBool {
        &self.abort
    }
    pub(super) fn cancelled(&self) -> bool {
        self.options.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed))
    }
    pub(super) fn check(&self) -> io::Result<()> {
        if self.cancelled() || self.abort.load(Ordering::Relaxed) {
            Err(io::Error::new(io::ErrorKind::Interrupted, "open cancelled"))
        } else {
            Ok(())
        }
    }
    pub(super) fn stage(&self, stage: OpenStage, total: usize, hit: bool) -> io::Result<()> {
        self.cells.store(total as u64, Ordering::Relaxed);
        let complete =
            matches!(stage, OpenStage::BuildingGraph | OpenStage::WritingCache | OpenStage::Ready);
        self.done.store(if complete { total as u64 } else { 0 }, Ordering::Relaxed);
        self.bytes.store(if complete { self.total } else { 0 }, Ordering::Relaxed);
        self.report(stage, hit, true)
    }
    pub(super) fn advance(&self, stage: OpenStage, bytes: u64, cells: u64) -> io::Result<()> {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.done.fetch_add(cells, Ordering::Relaxed);
        self.report(stage, false, false)
    }
    fn report(&self, stage: OpenStage, hit: bool, force: bool) -> io::Result<()> {
        self.check()?;
        if let Some(cb) = &self.options.progress {
            // Forced stage changes run on the owner between worker scopes.
            // Only one scanning worker claims each subsequent 50 ms interval.
            let now = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
            let due = self.next_ms.load(Ordering::Relaxed);
            let next = now.saturating_add(50);
            if force {
                self.next_ms.store(next, Ordering::Relaxed);
            }
            if force
                || (now >= due
                    && self
                        .next_ms
                        .compare_exchange(due, next, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok())
            {
                cb(OpenProgress {
                    stage,
                    bytes_total: self.total,
                    bytes_done: self.bytes.load(Ordering::Relaxed).min(self.total),
                    cells_done: self.done.load(Ordering::Relaxed),
                    cells_total: self.cells.load(Ordering::Relaxed),
                    cache_hit: hit,
                });
            }
        }
        self.check()
    }
}
