//! A read-only viewer snapshot of a native GDS library. No evaluator or
//! regenerated GDS participates in either rendering or physical queries.
use crate::{
    EntryError, Feed, Response, Scene,
    planner::{LayoutInventoryExt as _, Storage},
};
use laylark_evidence::{Md5State, Value};
use laylark_num::Num;
use laylark_raster::{
    Budget, Error, Result,
    engine::{Part, Plan},
};
use laylark_record::{
    ElementData, Hash, Segment,
    display::VerifiedInputs,
    graph::{Extent, Graph, GraphPayloads, Placement},
};
use laylark_view::{
    budget::{Class, InputBytes, Lease, Usage},
    query::{self, Need, Store},
    session::{Begin, Change, Viewport},
    traverse::Inventory,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs, io,
    ops::Range,
    path::PathBuf,
    time::SystemTime,
};

mod options;
use options::Monitor;
pub use options::{CacheStats, GdsCacheConfig, GdsOptions, OpenProgress, OpenStage};
mod cache;
pub use cache::{gds_cache_clear, gds_cache_stats, wait_pending_gds_cache_writes};
mod build;
mod file;
pub(crate) mod parallel;
mod plan;
#[cfg(test)]
mod stress;
mod tiles;
use file::FileSource;
use laylark_record::{blob::BlobStore, sidecar::ContentIndex};

struct Data<'a> {
    rgba_pages: std::sync::Arc<std::sync::Mutex<std::sync::Weak<parallel::PageCache>>>,
    warm_pages: std::sync::Arc<std::sync::Mutex<Option<Vec<parallel::WarmPage>>>>,
    stamp_topos: std::sync::Arc<
        std::sync::Mutex<BTreeMap<Option<u32>, std::sync::Arc<laylark_raster::StampTopology>>>,
    >,
    budget: &'a Budget<'a>,
    file: std::sync::Arc<FileSource>,
    graph: std::sync::Arc<Graph>,
    payloads: std::sync::Arc<GraphPayloads>,
    skeleton: Hash,
    segments: std::sync::Arc<BTreeMap<Hash, Segment>>,
    bytes: std::sync::Arc<Vec<u8>>,
    index: std::sync::Arc<ContentIndex>,
    _pin: Lease<'a>,
    _decoded: Option<Lease<'a>>,
    page_limit: u64,
    loaded: BTreeMap<Hash, (Lease<'a>, Vec<u8>, bool)>,
    cells: std::sync::Arc<Vec<crate::planner::CellInfo>>,
    names: std::sync::Arc<BTreeMap<Vec<u8>, (u32, Extent)>>,
    stats: std::sync::Arc<crate::planner::Stats>,
    #[cfg(test)]
    flat_split_slices: u64,
    dbu_um: f64,
    selected: Option<Graph>,
    active_layer: Option<laylark_record::Layer>,
    active_pages: BTreeSet<Hash>,
    active_blobs: BTreeSet<Hash>,
}
impl Inventory for Data<'_> {
    fn segment(&self, _: u32, h: Hash) -> Option<&Segment> {
        self.segments.get(&h)
    }
    fn has_page(&self, h: Hash) -> bool {
        self.loaded.contains_key(&h)
    }
    fn companion(&self, node: u32, page: u32) -> Option<&[Placement]> {
        self.payloads.placements.get(&(node, page)).map(Vec::as_slice)
    }
    fn certified_subtree(&self, node: u32) -> bool {
        self.stats.non_d4 == 0 && self.stats.fractional == 0 && self.cull_safe(node)
    }
    fn cull_safe(&self, node: u32) -> bool {
        self.cells.get(node as usize).is_some_and(|v| v.safe)
    }
}
impl Store for Data<'_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        let (pin, bytes, _) = self.loaded.get(&h)?;
        InputBytes::pinned(pin, bytes).ok()
    }
}
impl Data<'_> {
    fn evict_unprotected(&mut self, incoming: u64, protected: &BTreeSet<Hash>) {
        let max = self.page_limit;
        let mut used = self.loaded.values().map(|(p, _, _)| p.bytes()).sum::<u64>();
        while used.saturating_add(incoming) > max {
            let Some(&victim) = self.loaded.keys().find(|k| !protected.contains(k)) else {
                break;
            };
            if let Some((pin, _, _)) = self.loaded.remove(&victim) {
                used = used.saturating_sub(pin.bytes());
            }
        }
    }

    fn load_blob(
        &mut self,
        h: Hash,
        protected: &BTreeSet<Hash>,
        duplicate_is_stale: bool,
    ) -> Result<()> {
        if self.loaded.contains_key(&h) {
            return if duplicate_is_stale { Err(Error::Stale) } else { Ok(()) };
        }
        let len = self.file.get(h)?.ok_or(Error::Stale)?.length();
        self.evict_unprotected(len, protected);
        let pin = self.budget.reserve(Class::Pinned, len)?;
        let mut bytes = Vec::new();
        let size = usize::try_from(len).map_err(|_| Error::Capacity)?;
        bytes.try_reserve_exact(size).map_err(|_| Error::Capacity)?;
        let blob = self.file.get(h)?.ok_or(Error::Stale)?;
        bytes.resize(size, 0);
        let mut at = 0;
        while at < bytes.len() {
            let n = blob.read_at(at as u64, &mut bytes[at..])?;
            if n == 0 {
                return Err(Error::Stale);
            }
            at += n;
        }
        if Hash::of(&bytes) != h {
            return Err(Error::Stale);
        }
        self.loaded.insert(h, (pin, bytes, true));
        Ok(())
    }
    pub(super) fn supply_inner(&mut self, need: Need, speculative: bool) -> Result<()> {
        match need {
            Need::Page(node, page, h) => {
                if self.loaded.contains_key(&h) {
                    return Err(Error::Stale);
                }
                let seg_hash = self.index.structures.get(&node).ok_or(Error::Stale)?.segment;
                let len = {
                    let seg = self.segments.get(&seg_hash).ok_or(Error::Stale)?;
                    let row = seg
                        .directory()
                        .get(page as usize)
                        .filter(|p| p.hash == h)
                        .ok_or(Error::Stale)?;
                    u64::from(row.byte_length)
                };
                let mut protected = if speculative {
                    let mut p = self.active_pages.clone();
                    p.extend(self.active_blobs.iter().copied());
                    p
                } else {
                    BTreeSet::new()
                };
                protected.insert(h);
                self.evict_unprotected(len, &protected);
                let pin = self.budget.reserve(Class::Pinned, len)?;
                let bytes = {
                    let seg = &self.segments[&seg_hash];
                    let _scratch = self.budget.reserve(Class::Scratch, 4 * len + 65536)?;
                    self.index.rebuild_gds_page(
                        node,
                        page as usize,
                        seg,
                        self.file.as_ref(),
                        self.file.as_ref(),
                    )?
                };
                let external_blobs = if speculative {
                    let seg = &self.segments[&seg_hash];
                    let mut blobs = Vec::new();
                    if let Ok(opened) = seg.open_page(page as usize, &bytes) {
                        for elem in opened.elements().flatten() {
                            if self.active_layer.is_some_and(|layer| elem.layer != Some(layer)) {
                                continue;
                            }
                            if let ElementData::External { hash, .. } = elem.data {
                                blobs.push(hash);
                            }
                        }
                    }
                    blobs
                } else {
                    Vec::new()
                };
                self.loaded.insert(h, (pin, bytes, false));
                if speculative {
                    // Best-effort preload of active-layer external blobs within the soft cache
                    // cap; never fail Need::Page or evict active pages/blobs.
                    let soft_cap = self.page_limit;
                    for blob_hash in external_blobs {
                        if self.loaded.contains_key(&blob_hash) {
                            self.active_blobs.insert(blob_hash);
                            protected.insert(blob_hash);
                            continue;
                        }
                        let Ok(Some(blob_len)) =
                            self.file.get(blob_hash).map(|opt| opt.map(|b| b.length()))
                        else {
                            break;
                        };
                        let protected_used: u64 = self
                            .loaded
                            .iter()
                            .filter(|(k, _)| protected.contains(k))
                            .map(|(_, (p, _, _))| p.bytes())
                            .sum();
                        if protected_used.saturating_add(blob_len) > soft_cap {
                            break;
                        }
                        protected.insert(blob_hash);
                        if self.load_blob(blob_hash, &protected, false).is_err() {
                            protected.remove(&blob_hash);
                            break;
                        }
                        self.active_blobs.insert(blob_hash);
                    }
                }
                Ok(())
            }
            Need::Blob(h) => {
                // Keep active transaction pages and blobs resident when loading an explicit blob.
                let mut protected: BTreeSet<Hash> = if speculative && !self.active_pages.is_empty()
                {
                    let mut p = self.active_pages.clone();
                    p.extend(self.active_blobs.iter().copied());
                    p
                } else {
                    self.loaded
                        .iter()
                        .filter(|(_, (_, _, is_blob))| !*is_blob)
                        .map(|(&k, _)| k)
                        .collect()
                };
                protected.insert(h);
                self.load_blob(h, &protected, true)?;
                if speculative {
                    self.active_blobs.insert(h);
                }
                Ok(())
            }
            _ => Err(Error::Stale),
        }
    }
}

impl Feed for Data<'_> {
    fn supply(&mut self, need: Need) -> Result<()> {
        self.supply_inner(need, true)
    }
}

type Stamp = (u64, SystemTime);
fn stamp(meta: fs::Metadata) -> io::Result<Stamp> {
    Ok((meta.len(), meta.modified()?))
}

fn trim_warm_pages(pages: &mut Vec<parallel::WarmPage>, limit: u64) {
    if limit == 0 {
        pages.clear();
        pages.shrink_to_fit();
        return;
    }
    let mut kept = 0u64;
    let mut keep_len = 0usize;
    for wp in pages.iter() {
        let next = kept.saturating_add(wp.accounted_bytes());
        if next > limit {
            break;
        }
        kept = next;
        keep_len += 1;
    }
    if keep_len < pages.len() {
        pages.truncate(keep_len);
        pages.shrink_to_fit();
    }
}

pub(super) struct PreparedData {
    pub(super) file: std::sync::Arc<FileSource>,
    pub(super) graph: Graph,
    pub(super) payloads: GraphPayloads,
    pub(super) skeleton: Hash,
    pub(super) segments: BTreeMap<Hash, Segment>,
    pub(super) bytes: std::sync::Arc<Vec<u8>>,
    pub(super) index: ContentIndex,
    pub(super) decoded_charge: Option<u64>,
    pub(super) cells: std::sync::Arc<Vec<crate::planner::CellInfo>>,
    pub(super) names: BTreeMap<Vec<u8>, (u32, Extent)>,
    pub(super) stats: std::sync::Arc<crate::planner::Stats>,
    pub(super) warm_pages: Vec<parallel::WarmPage>,
    #[cfg(test)]
    pub(super) flat_split_slices: u64,
}

/// Owned, pre-indexed GDS snapshot not bound to any active `Budget` lifetime.
/// Enables transactional opening/switching before dropping an active session or budget.
pub struct PreparedGds {
    options: GdsOptions,
    path: PathBuf,
    assets: Option<PathBuf>,
    observed: Stamp,
    base: Hash,
    content: Hash,
    dbu_um: f64,
    data: PreparedData,
    manifest: String,
    evidence: String,
    report: String,
    pending_cache: cache::PendingWriteDrop,
}

impl PreparedGds {
    pub fn prepare(path: PathBuf, options: GdsOptions, memory_limit: u64) -> io::Result<Self> {
        Self::prepare_with_assets(path, None, options, memory_limit)
    }

    /// Explicitly wait for any background `.llcache` write started by this cold open to finish.
    pub fn wait_cache_write(&self) {
        self.pending_cache.wait();
    }

    pub(crate) fn prepare_with_assets(
        path: PathBuf,
        assets: Option<PathBuf>,
        options: GdsOptions,
        memory_limit: u64,
    ) -> io::Result<Self> {
        let resolved = path.canonicalize()?;
        if assets.as_ref().is_some_and(|dir| resolved.starts_with(dir)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let temp_budget = Budget::new(Usage { limit: memory_limit, ..Default::default() }, None)
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        let file = FileSource::open(&resolved)?;
        let observed = file.stamp;
        let monitor = Monitor::new(&options, observed.0);
        monitor.stage(OpenStage::CheckingCache, 0, false)?;
        let key = options.cache.as_ref().and_then(|cfg| {
            cache::Key::new(cfg, &file, assets.as_deref(), options.read_policy).ok()
        });
        let loaded = key.as_ref().and_then(|k| k.load(&temp_budget, &file, &monitor).ok());
        monitor.check()?;
        let hit = loaded.is_some();
        let (data, dbu, digest, base) = match loaded {
            Some(cached) => cached.finish(file)?,
            None => {
                let result = build::record(&temp_budget, file, &monitor);
                if monitor.cancelled() {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "open cancelled"));
                }
                result.map_err(io::Error::other)?
            }
        };
        let mut md5 = String::new();
        digest.write_hex(&mut md5).map_err(io::Error::other)?;
        data.file.check()?;
        let content = Hash::of(&data.bytes);
        let name = Value::from(
            path.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy().as_ref(),
        );
        let length = observed.0;
        let mut logical = Vec::new();
        let mut roots = Vec::new();
        for &node in data.graph.roots() {
            let raw = data.graph.node(node).ok_or(io::ErrorKind::InvalidData)?.name;
            let (id, wire) = match std::str::from_utf8(raw) {
                Ok(s) => (Value::from(s), format!(r#"{{"utf8":{:?}}}"#, Value::from(s))),
                Err(_) => {
                    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
                    let escaped: String = raw
                        .iter()
                        .flat_map(|b| std::ascii::escape_default(*b))
                        .map(char::from)
                        .collect();
                    (Value::from(escaped.as_str()), format!(r#"{{"hex":"{hex}"}}"#))
                }
            };
            logical.push(format!(
                r#"{{"logical_root_id":{id:?},"final_strname":{wire},"gen_id":"gen:{}"}}"#,
                node - 1
            ));
            roots.push(id);
        }
        let manifest = format!(
            r#"{{"schema":"laylark-manifest/1","source_kind":"external_gds","gds_file":{name:?},"gds_md5":"{md5}","gds_length":{length},"logical_roots":[{}]}}"#,
            logical.join(",")
        );
        let unit = format!(r#"{{"num":"{}","den":"{}"}}"#, dbu.numerator(), dbu.denominator());
        let evidence = format!(
            r#"{{"schema":"laylark-evidence/1","eval_mode":"external_gds","entry_name":null,"bound_tech_impl":null,"gds_md5":"{md5}","effective_dbu_um":{unit},"effective_grid_um":{unit},"generations":[],"source_inputs":{{"roots":[],"sources":[],"netlists":[],"external_gds":[{{"name":{name:?},"rel_path":{name:?},"md5":"{md5}","bytes":{length},"structures":{},"layers":{},"roots":{:?}}}]}}}}"#,
            data.graph.node_count() - 1,
            data.graph.layers().len(),
            Value::Array(roots)
        );
        let report = format!(
            r#"{{"schema":"laylark-report/1","status":"ok","completed":true,"modes":{{"eval_mode":"external_gds"}},"diagnostics":[],"outputs":{{"gds_md5":"{md5}","gds_length":{length}}}}}"#
        );
        let count = data.cells.len() - 1;
        data.file.check()?;
        let pending_cache = if !hit && let Some(k) = key {
            monitor.stage(OpenStage::WritingCache, count, false)?;
            k.save_async(cache::SaveSnapshot {
                file: std::sync::Arc::clone(&data.file),
                bytes: std::sync::Arc::clone(&data.bytes),
                cells: std::sync::Arc::clone(&data.cells),
                stats: std::sync::Arc::clone(&data.stats),
                base,
                md5: digest,
                docs: [manifest.clone(), evidence.clone(), report.clone()],
            })
        } else {
            cache::PendingWriteDrop::default()
        };
        monitor.stage(OpenStage::Ready, count, hit)?;
        // Strip one-shot open lifecycle hooks so subsequent `refresh()` calls can never be
        // poisoned by an expired cancel flag or stale progress sink.
        let mut persistent_options = options;
        persistent_options.cancel = None;
        persistent_options.progress = None;
        let dbu_um = crate::planner::num_to_f64(&dbu).unwrap_or(0.0);
        Ok(Self {
            options: persistent_options,
            path,
            assets,
            observed,
            base,
            content,
            dbu_um,
            data,
            manifest,
            evidence,
            report,
            pending_cache,
        })
    }
}

pub struct GdsDesign<'a> {
    tiles: tiles::Cache,
    tile_lease: std::cell::Cell<Option<Lease<'a>>>,
    options: GdsOptions,
    path: PathBuf,
    assets: Option<PathBuf>,
    budget: &'a Budget<'a>,
    observed: Option<Stamp>,

    base: Hash,
    content: Hash,
    data: Data<'a>,
    parts: Storage<'a, Part<'static>>,
    generation: u64,
    diagnostic: Option<String>,
    manifest: String,
    evidence: String,
    report: String,
    pending_cache: cache::PendingWriteDrop,
}

impl<'a> GdsDesign<'a> {
    /// Explicitly wait for any background `.llcache` write started by this cold open to finish.
    pub fn wait_cache_write(&self) {
        self.pending_cache.wait();
    }
    pub fn new(budget: &'a Budget<'a>, path: PathBuf) -> io::Result<Self> {
        Self::open_with_options(budget, path, GdsOptions::default())
    }
    pub fn open(budget: &'a Budget<'a>, path: PathBuf) -> io::Result<Self> {
        Self::new(budget, path)
    }
    pub fn open_with_options(
        budget: &'a Budget<'a>,
        path: PathBuf,
        options: GdsOptions,
    ) -> io::Result<Self> {
        Self::with_assets(budget, path, None, options)
    }
    pub fn from_prepared(budget: &'a Budget<'a>, prepared: PreparedGds) -> io::Result<Self> {
        let PreparedGds {
            options,
            path,
            assets,
            observed,
            base,
            content,
            dbu_um,
            data,
            manifest,
            evidence,
            report,
            pending_cache,
        } = prepared;
        let decoded = match data.decoded_charge {
            Some(charge) => Some(
                budget
                    .reserve(Class::Decoded, charge)
                    .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?,
            ),
            None => None,
        };
        let pin = budget
            .reserve(Class::Pinned, data.bytes.len() as u64)
            .map_err(|_| io::Error::other("GDS sidecar exceeds memory budget"))?;
        let page_limit = options
            .page_cache_bytes
            .unwrap_or_else(|| (budget.usage().limit / 2).min(512 << 20))
            .min(budget.usage().limit);
        let mut warm_vec = data.warm_pages;
        trim_warm_pages(&mut warm_vec, page_limit);
        let warm_pages = (!warm_vec.is_empty()).then_some(warm_vec);
        let live_data = Data {
            rgba_pages: Default::default(),
            warm_pages: std::sync::Arc::new(std::sync::Mutex::new(warm_pages)),
            stamp_topos: Default::default(),
            budget,
            file: data.file,
            graph: data.graph.into(),
            payloads: data.payloads.into(),
            skeleton: data.skeleton,
            #[cfg(test)]
            flat_split_slices: data.flat_split_slices,
            segments: data.segments.into(),
            bytes: data.bytes,
            index: data.index.into(),
            _pin: pin,
            _decoded: decoded,
            page_limit,
            loaded: Default::default(),
            cells: data.cells,
            names: data.names.into(),
            stats: data.stats,
            dbu_um,
            selected: None,
            active_layer: None,
            active_pages: BTreeSet::new(),
            active_blobs: BTreeSet::new(),
        };
        Ok(Self {
            options,
            path,
            assets,
            budget,
            observed: Some(observed),
            base,
            content,
            data: live_data,
            tiles: Default::default(),
            tile_lease: Default::default(),
            parts: Storage::new(budget),
            generation: 1,
            diagnostic: None,
            manifest,
            evidence,
            report,
            pending_cache,
        })
    }
    /// Resident coverage included in the owner budget as pinned memory.
    /// Budget to use with page plans from Scene::prepare. Input leases are owner-bound.
    pub fn scene_budget(&self) -> &'a Budget<'a> {
        self.budget
    }
    pub fn physical_scene(&self) -> crate::PhysicalScene<'_> {
        crate::PhysicalScene(self.data.layout())
    }
    pub fn tile_cache_bytes(&self) -> u64 {
        self.tiles.bytes()
    }
    pub fn page_cache_usage(&self) -> (u64, u64) {
        let loaded: u64 = self.data.loaded.values().map(|(lease, _, _)| lease.bytes()).sum();
        let warm: u64 = self
            .data
            .warm_pages
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |pages| pages.iter().map(parallel::WarmPage::accounted_bytes).sum());
        (loaded.saturating_add(warm), self.data.page_limit)
    }
    pub fn set_runtime_limits(&mut self, page_cache_bytes: u64) {
        self.options.page_cache_bytes = Some(page_cache_bytes);
        self.data.page_limit = page_cache_bytes.min(self.budget.usage().limit);
        {
            let mut slot = self.data.warm_pages.lock().unwrap();
            if self.data.page_limit == 0 {
                *slot = None;
            } else if let Some(pages) = slot.as_mut() {
                trim_warm_pages(pages, self.data.page_limit);
                if pages.is_empty() {
                    *slot = None;
                }
            }
        }
        self.data.evict_unprotected(0, &BTreeSet::new());
    }
    pub fn set_cache_config(&mut self, cache: Option<GdsCacheConfig>) {
        self.options.cache = cache;
    }
    pub fn set_workers(&mut self, workers: Option<usize>) {
        self.options.workers = workers;
    }
    pub(crate) fn with_assets(
        budget: &'a Budget<'a>,
        path: PathBuf,
        assets: Option<PathBuf>,
        options: GdsOptions,
    ) -> io::Result<Self> {
        let prepared =
            PreparedGds::prepare_with_assets(path, assets, options, budget.usage().limit)?;
        Self::from_prepared(budget, prepared)
    }
    fn snapshot(&self) -> query::Snapshot<'_> {
        query::Snapshot {
            revision: self.generation,
            skeleton: self.data.skeleton,
            graph: &self.data.graph,
            store: &self.data,
        }
    }
}

impl Scene for GdsDesign<'_> {
    fn readonly_gds(&self) -> bool {
        true
    }
    fn query_source(&mut self) -> Option<crate::QuerySource<'_>> {
        self.data.selected = None;
        Some(crate::QuerySource::Live(&mut self.data))
    }
    fn query_sidecar(&self) -> Option<&[u8]> {
        Some(&self.data.bytes)
    }
    fn poll(&mut self) -> bool {
        self.refresh(false, &mut |_, _| Ok(())).unwrap_or(false)
    }
    fn invalidate(&mut self) -> Result<()> {
        self.refresh(true, &mut |_, _| Ok(())).map(|_| ())
    }
    fn refresh(
        &mut self,
        force: bool,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> Result<bool> {
        let observed = fs::metadata(&self.path).and_then(stamp).ok();
        if !force && observed == self.observed {
            return Ok(false);
        }
        let mut next = Self::with_assets(
            self.budget,
            self.path.clone(),
            self.assets.clone(),
            self.options.clone(),
        )
        .map_err(|e| {
            self.observed = observed;
            self.diagnostic = Some(e.to_string());
            Error::Unavailable("GDS reload failed")
        })?;
        next.generation = self.generation.checked_add(1).ok_or(Error::Capacity)?;
        let mut changes = Vec::new();
        query::changes(self.budget, self.snapshot(), next.snapshot(), |delta| {
            changes.try_reserve(1).map_err(|_| Error::Capacity)?;
            changes.push(delta.change());
            Ok(())
        })
        .and_then(|()| publish(&changes, next.verified_inputs()))
        .inspect_err(|_| {
            self.diagnostic = Some("Could not publish the new GDS revision".into());
        })?;
        *self = next;
        Ok(true)
    }
    fn select_entry(
        &mut self,
        _: &[u8],
        _: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> std::result::Result<(), EntryError> {
        Err(EntryError::Rejected(403))
    }
    fn status(&mut self, latest: Option<&str>) -> std::result::Result<Response<'_>, u16> {
        let diagnostic = self
            .diagnostic
            .as_deref()
            .map(|s| format!(r#"{{"severity":"error","message":{:?}}}"#, Value::from(s)))
            .unwrap_or_default();
        Ok(Response::Json(format!(
            r#"{{"generation":"{}","base":"{}","recorded_base":"{}","stale":{},"diagnostics":[{diagnostic}],"content":"{}","invalidation":{}}}"#,
            self.generation,
            self.base,
            self.base,
            self.diagnostic.is_some(),
            self.content,
            latest.unwrap_or("null")
        )))
    }
    fn request(&mut self, path: &str, body: &[u8]) -> std::result::Result<Response<'_>, u16> {
        match path {
            "/entry" | "/save" => return Err(403),
            "/check" | "/source" | "/file" | "/replay" | "/replay_interval" => return Err(404),
            "/node_refs" => {
                self.data.file.check().map_err(|_| 409u16)?;
                let refs = self.data.layout().node_refs(body, self.generation, self.budget)?;
                self.data.file.check().map_err(|_| 409u16)?;
                return Ok(Response::Json(refs));
            }
            _ if !body.is_empty() => return Err(400),
            _ => {}
        }
        Ok(match path {
            "/status" => return self.status(None),
            "/load" => Response::Json(format!(
                r#"{{"modules":[],"entry":-1,"entry_name":null,"readonly_gds":true,"has_inventory":true,"gds_bytes":{}}}"#,
                self.data.file.stamp.0
            )),
            "/manifest" => Response::Json(self.manifest.clone()),
            "/evidence" => Response::Json(self.evidence.clone()),
            "/report" => Response::Json(self.report.clone()),
            "/record" => Response::Data(Cow::Borrowed(&self.data.bytes)),
            "/inventory" => Response::Json(self.data.layout().inventory().map_err(|_| 503u16)?),
            "/gds" => {
                let bytes = self.data.file.download()?;
                if Hash::of(&bytes) != self.base {
                    return Err(409);
                }
                Response::Data(Cow::Owned(bytes))
            }
            _ => return Err(404),
        })
    }
    fn prepare(&mut self, begin: Begin, view: Viewport) -> Result<(Plan<'_>, &mut dyn Feed)> {
        self.parts = Storage::new(self.budget);
        self.data.selected = None;
        self.data.active_layer = Some(begin.scope.layer);
        self.data.active_blobs.clear();
        let visible = self.data.layout().plan(begin, view, &mut self.parts, self.budget)?;
        let hashes: std::collections::BTreeSet<_> = self
            .parts
            .rows
            .iter()
            .filter_map(|p| if let Part::Page(p) = p { Some(p.page_hash) } else { None })
            .collect();
        self.data.loaded.retain(|h, (_, _, blob)| *blob || hashes.contains(h));
        self.data.active_pages = hashes;
        Ok((visible.render(&self.parts.rows, self.content, 512), &mut self.data))
    }
}
