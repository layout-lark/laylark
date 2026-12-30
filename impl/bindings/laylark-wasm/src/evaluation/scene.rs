//! Lazily cached read-only physical scene state over an in-memory Snapshot sidecar.
//! Shared across pan/zoom/filter/text queries and cleared automatically on invalidate or record.
use super::*;
use laylark_raster::{
    Budget, Error, Layer,
    engine::Page,
    planner::{CellInfo, Stats, build_physical_projection, num_to_f64},
    rgba_direct::{LayerPlanner, LayerSource, RgbaPageStore, SceneView, SharedLeaves},
    viewport_texts::ViewportTextSource,
};
use laylark_record::{
    Hash, PageSummary, Segment,
    graph::{Graph, Placement},
    prov::DefaultProvenance,
    sidecar::{ContentIndex, Sidecar},
};
use laylark_view::{
    budget::{Class, InputBytes, Lease},
    query::Store,
    session::Viewport,
    traverse::Inventory,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type StampTopoCache<'a> =
    std::cell::RefCell<BTreeMap<Option<u32>, (Arc<laylark_raster::StampTopology>, Lease<'a>)>>;

pub(crate) struct CachedScene<'a> {
    pub(crate) graph: Arc<Graph>,
    pub(crate) cells: Arc<Vec<CellInfo>>,
    pub(crate) stats: Arc<Stats>,
    pub(crate) index: ContentIndex,
    pub(crate) segments: BTreeMap<Hash, (Arc<Segment>, Lease<'a>)>,
    pub(crate) dbu_um: f64,
    stamp_topos: StampTopoCache<'a>,
    _charges: Vec<Lease<'a>>,
}

impl<'a> CachedScene<'a> {
    pub(crate) fn stamp_topology(
        &self,
        root: Option<u32>,
        roots: &[u32],
        budget: &'a Budget<'a>,
    ) -> Arc<laylark_raster::StampTopology> {
        if root.is_some_and(|r| {
            r == 0 || r as usize >= self.cells.len() || self.graph.node(r).is_none()
        }) {
            return Arc::new(laylark_raster::StampTopology::empty());
        }
        if let Some((topo, _)) = self.stamp_topos.borrow().get(&root) {
            return Arc::clone(topo);
        }
        let inv = PackedInventory { scene: self };
        let built =
            Arc::new(laylark_raster::StampTopology::build(&self.graph, &self.cells, &inv, roots));
        let mut map = self.stamp_topos.borrow_mut();
        if let Some((existing, _)) = map.get(&root) {
            return Arc::clone(existing);
        }
        if map.len() >= laylark_raster::stamp::MAX_STAMP_TOPOS {
            let victim =
                map.keys().copied().find(|k| k.is_some()).or_else(|| map.keys().next().copied());
            if let Some(k) = victim {
                map.remove(&k);
            }
        }
        if let Ok(lease) = budget.reserve(Class::Decoded, built.approx_bytes() as u64) {
            map.insert(root, (Arc::clone(&built), lease));
        }
        built
    }

    pub(crate) fn build(sidecar: &[u8], budget: &'a Budget<'a>) -> Result<Self> {
        let limit = sidecar.len() as u64;
        let side = Sidecar::open(&sidecar, limit).map_err(|_| Failure::Record)?;
        let index =
            side.content_index(limit).map_err(|_| Failure::Record)?.ok_or(Failure::Record)?;
        let dbu_um = side.header.dbu_um.as_ref().and_then(num_to_f64).unwrap_or(0.0);
        let mut segments = BTreeMap::new();
        let proj = build_physical_projection(&side, limit, &index, budget, &mut segments)
            .map_err(Failure::from)?;
        Ok(Self {
            graph: proj.graph,
            cells: proj.cells,
            stats: proj.stats,
            index,
            segments,
            dbu_um,
            stamp_topos: std::cell::RefCell::new(BTreeMap::new()),
            _charges: proj.charges,
        })
    }
}

pub(crate) struct PackedLayerSource<'s, 'a> {
    pub(crate) scene: &'s CachedScene<'a>,
    pub(crate) sidecar: &'s [u8],
    pub(crate) view: Viewport,
    pub(crate) cancel: &'s AtomicBool,
    pub(crate) leaves: SharedLeaves,
    pub(crate) stamps: laylark_raster::SharedStamps,
    pub(crate) stamp_eligible: Vec<bool>,
}

pub(crate) struct PackedInventory<'s, 'a> {
    pub(crate) scene: &'s CachedScene<'a>,
}

impl Inventory for PackedInventory<'_, '_> {
    fn segment(&self, _node: u32, h: Hash) -> Option<&Segment> {
        self.scene.segments.get(&h).map(|(seg, _)| seg.as_ref())
    }
    fn has_page(&self, _h: Hash) -> bool {
        false
    }
    fn companion(&self, _node: u32, _page: u32) -> Option<&[Placement]> {
        None
    }
}

impl LayerPlanner for PackedInventory<'_, '_> {}

const BLOB_SEG: Hash = Hash([0; 32]);

struct PackedPageStore<'s, 'a, 'b> {
    scene: &'s CachedScene<'a>,
    sidecar: &'s [u8],
    budget: &'b Budget<'b>,
    cancel: &'s AtomicBool,
    loaded: BTreeMap<(Hash, Hash), (Lease<'b>, Option<Lease<'b>>, Vec<u8>, Option<PageSummary>)>,
    defaults: BTreeMap<u32, (DefaultProvenance, Hash)>,
    flat_skips: BTreeMap<(u32, Hash), Vec<u64>>,
    active_pages: BTreeSet<(Hash, Hash)>,
    active_blobs: BTreeSet<Hash>,
    used: u64,
}

impl<'s, 'a, 'b> PackedPageStore<'s, 'a, 'b> {
    fn new(
        scene: &'s CachedScene<'a>,
        sidecar: &'s [u8],
        budget: &'b Budget<'b>,
        cancel: &'s AtomicBool,
    ) -> Self {
        Self {
            scene,
            sidecar,
            budget,
            cancel,
            loaded: BTreeMap::new(),
            defaults: BTreeMap::new(),
            flat_skips: BTreeMap::new(),
            active_pages: BTreeSet::new(),
            active_blobs: BTreeSet::new(),
            used: 0,
        }
    }

    fn soft_cap(&self) -> u64 {
        (24 << 20).min(self.budget.usage().limit / 3)
    }

    fn evict_unprotected(&mut self, incoming: u64, protected: &BTreeSet<(Hash, Hash)>) {
        let cap = self.soft_cap();
        while self.used.saturating_add(incoming) > cap {
            let Some(&victim) = self.loaded.keys().find(|k| !protected.contains(k)) else {
                break;
            };
            if let Some((lease, summary_lease, _, _)) = self.loaded.remove(&victim) {
                let extra = summary_lease.as_ref().map_or(0, Lease::bytes);
                self.used = self.used.saturating_sub(lease.bytes().saturating_add(extra));
            }
        }
    }

    fn evict_all_unprotected(&mut self, protected: &BTreeSet<(Hash, Hash)>) {
        let victims: Vec<(Hash, Hash)> =
            self.loaded.keys().copied().filter(|k| !protected.contains(k)).collect();
        for victim in victims {
            if let Some((lease, summary_lease, _, _)) = self.loaded.remove(&victim) {
                let extra = summary_lease.as_ref().map_or(0, Lease::bytes);
                self.used = self.used.saturating_sub(lease.bytes().saturating_add(extra));
            }
        }
    }

    fn load_hash(
        &mut self,
        h: Hash,
        len: u64,
        protected: &BTreeSet<(Hash, Hash)>,
        page: Option<(Hash, usize)>,
    ) -> laylark_raster::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        let seg_key = page.map_or(BLOB_SEG, |(seg_hash, _)| seg_hash);
        let lkey = (h, seg_key);
        if self.loaded.contains_key(&lkey) {
            return Ok(());
        }
        self.evict_unprotected(len, protected);
        let lease = match self.budget.reserve(Class::Pinned, len) {
            Ok(lease) => lease,
            Err(_) => {
                self.evict_all_unprotected(protected);
                self.budget.reserve(Class::Pinned, len)?
            }
        };
        let side = Sidecar::open(&self.sidecar, self.sidecar.len() as u64)?;
        let bytes = self.scene.index.packed_bytes(&side, h, len)?;
        let (summary, summary_lease) = if let Some((seg_hash, page_idx)) = page {
            let (seg, _) = self.scene.segments.get(&seg_hash).ok_or(Error::Stale)?;
            let summary = seg.validate_page(page_idx, &bytes)?;
            let summary_bytes = summary.allocated_bytes() as u64;
            if summary_bytes == 0 {
                (Some(summary), None)
            } else {
                match self.budget.reserve(Class::Pinned, summary_bytes) {
                    Ok(slease) => (Some(summary), Some(slease)),
                    Err(_) => (None, None),
                }
            }
        } else {
            (None, None)
        };
        let extra = summary_lease.as_ref().map_or(0, Lease::bytes);
        self.used = self.used.saturating_add(len).saturating_add(extra);
        self.loaded.insert(lkey, (lease, summary_lease, bytes, summary));
        Ok(())
    }

    fn ensure_origins(&mut self, node: u32) -> laylark_raster::Result<()> {
        if self.defaults.contains_key(&node) {
            return Ok(());
        }
        let Some(&block) = self.scene.index.provenance.get(&node) else {
            return Ok(());
        };
        let side = Sidecar::open(&self.sidecar, self.sidecar.len() as u64)?;
        let payload = side.block_bytes(block as usize, self.sidecar.len() as u64)?;
        let info = self.scene.graph.node(node).ok_or(Error::Stale)?;
        let count =
            info.counts.iter().try_fold(0u64, |a, &n| a.checked_add(n)).ok_or(Error::Capacity)?;
        let defaults = DefaultProvenance::decode(&payload, count)?;
        self.defaults.insert(node, (defaults, Hash::of(&payload)));
        Ok(())
    }

    fn ensure_origins_for_segment(
        &mut self,
        node: u32,
        segment: Hash,
    ) -> laylark_raster::Result<()> {
        self.ensure_origins(node)?;
        if self.scene.graph.node(node).and_then(|n| n.segment) != Some(segment)
            && !self.flat_skips.contains_key(&(node, segment))
        {
            let mut own_skips = Vec::new();
            let count = self.scene.graph.node_count();
            'outer: for owner in 0..count {
                let Ok(owner_id) = u32::try_from(owner) else {
                    break;
                };
                for span in self.scene.graph.virtual_flattens(owner_id) {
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
}

impl Inventory for PackedPageStore<'_, '_, '_> {
    fn segment(&self, _node: u32, h: Hash) -> Option<&Segment> {
        self.scene.segments.get(&h).map(|(seg, _)| seg.as_ref())
    }
    fn has_page(&self, h: Hash) -> bool {
        self.loaded.range((h, Hash([0; 32]))..=(h, Hash([0xff; 32]))).next().is_some()
    }
    fn companion(&self, _node: u32, _page: u32) -> Option<&[Placement]> {
        None
    }
}

impl Store for PackedPageStore<'_, '_, '_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        let (_, (lease, _, bytes, _)) =
            self.loaded.range((h, Hash([0; 32]))..=(h, Hash([0xff; 32]))).next()?;
        InputBytes::pinned(lease, bytes).ok()
    }
    fn verified_page_summary(&self, seg_hash: Hash, page_hash: Hash) -> Option<&PageSummary> {
        self.loaded.get(&(page_hash, seg_hash)).and_then(|(_, _, _, summary)| summary.as_ref())
    }
    fn origins(&self, node: u32) -> Option<(&DefaultProvenance, Hash)> {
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

impl RgbaPageStore for PackedPageStore<'_, '_, '_> {
    fn check_cancel(&self) -> laylark_raster::Result<()> {
        if self.cancel.load(Ordering::Relaxed) { Err(Error::Stale) } else { Ok(()) }
    }
    fn clear_active(&mut self) {
        self.active_pages.clear();
        self.active_blobs.clear();
    }
    fn load_page(&mut self, p: Page, need_prov: bool) -> laylark_raster::Result<()> {
        let key = (p.page_hash, p.segment);
        self.active_pages.insert(key);
        if !self.loaded.contains_key(&key) {
            let (seg, _) = self.scene.segments.get(&p.segment).ok_or(Error::Stale)?;
            let entry = seg.directory().get(p.page as usize).ok_or(Error::Stale)?;
            let len = u64::from(entry.byte_length);
            let mut protected = BTreeSet::new();
            protected.insert(key);
            self.load_hash(p.page_hash, len, &protected, Some((p.segment, p.page as usize)))?;
        }
        if need_prov {
            self.ensure_origins_for_segment(p.node, p.segment)?;
        }
        Ok(())
    }
    fn supply_blob(&mut self, h: Hash) -> laylark_raster::Result<bool> {
        if self.active_blobs.contains(&h) {
            return Ok(false);
        }
        let len = self.scene.index.packed.get(&h).ok_or(Error::Stale)?.length;
        let bkey = (h, BLOB_SEG);
        let mut protected = self.active_pages.clone();
        protected.extend(self.active_blobs.iter().map(|&bh| (bh, BLOB_SEG)));
        protected.insert(bkey);
        self.load_hash(h, len, &protected, None)?;
        self.active_blobs.insert(h);
        Ok(true)
    }
}

impl LayerSource for PackedLayerSource<'_, '_> {
    fn scene(&self) -> SceneView<'_> {
        SceneView {
            graph: &self.scene.graph,
            index: &self.scene.index,
            cells: &self.scene.cells,
            stats: &self.scene.stats,
            sidecar: Some(self.sidecar),
        }
    }
    fn view(&self) -> Viewport {
        self.view
    }
    fn cancel(&self) -> &AtomicBool {
        self.cancel
    }
    fn shared_leaves(&self) -> Option<&SharedLeaves> {
        Some(&self.leaves)
    }
    fn shared_stamps(&self) -> Option<&laylark_raster::SharedStamps> {
        self.stamps.enabled().then_some(&self.stamps)
    }
    fn stamp_eligible(&self) -> Option<&[bool]> {
        (!self.stamp_eligible.is_empty()).then_some(self.stamp_eligible.as_slice())
    }
    fn with_layer_workers<'b, R>(
        &self,
        _band: usize,
        _layer: Layer,
        _attempt: u32,
        budget: &'b Budget<'b>,
        run: impl FnOnce(&dyn LayerPlanner, &mut dyn RgbaPageStore) -> laylark_raster::Result<R>,
    ) -> laylark_raster::Result<R> {
        let planner = PackedInventory { scene: self.scene };
        let mut pages = PackedPageStore::new(self.scene, self.sidecar, budget, self.cancel);
        run(&planner, &mut pages)
    }
}

pub(crate) struct PackedTextSource<'s, 'a> {
    pub(crate) scene: &'s CachedScene<'a>,
    pub(crate) sidecar: &'s [u8],
}

impl ViewportTextSource for PackedTextSource<'_, '_> {
    fn graph(&self) -> &Graph {
        &self.scene.graph
    }
    fn cells(&self) -> &[CellInfo] {
        &self.scene.cells
    }
    fn segment(&self, hash: Hash) -> Option<&Segment> {
        self.scene.segments.get(&hash).map(|(seg, _)| seg.as_ref())
    }
    fn load_raw_bytes(
        &self,
        hash: Hash,
        len: u64,
        _page: Option<(u32, usize)>,
        cancel: &AtomicBool,
    ) -> laylark_raster::Result<Vec<u8>> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        let side = Sidecar::open(&self.sidecar, self.sidecar.len() as u64)?;
        Ok(self.scene.index.packed_bytes(&side, hash, len)?)
    }
    fn load_provenance(&self, node: u32) -> laylark_raster::Result<Option<DefaultProvenance>> {
        let Some(&block) = self.scene.index.provenance.get(&node) else {
            return Ok(None);
        };
        let side = Sidecar::open(&self.sidecar, self.sidecar.len() as u64)?;
        let payload = side.block_bytes(block as usize, self.sidecar.len() as u64)?;
        let info = self.scene.graph.node(node).ok_or(Error::Stale)?;
        let count =
            info.counts.iter().try_fold(0u64, |a, &n| a.checked_add(n)).ok_or(Error::Capacity)?;
        Ok(Some(DefaultProvenance::decode(&payload, count)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_eval::{Config, GenerateOptions, MountedRoot, record_to};
    use laylark_host::{MemHost, RootKind, VPath};
    use laylark_view::budget::Usage;

    #[test]
    fn wasm_stamp_topology_cache_bounds_leases_and_invalid_roots() {
        let mut host = MemHost::new();
        let root = host.add_root(RootKind::Workspace, "");
        let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="c1", tech=T)
def c1(): place(box((0, 0), (10, 10)), layer=M1)
@cell(name="c2", tech=T)
def c2(): place(box((0, 0), (10, 10)), layer=M1)
@cell(name="c3", tech=T)
def c3(): place(box((0, 0), (10, 10)), layer=M1)
@cell(name="c4", tech=T)
def c4(): place(box((0, 0), (10, 10)), layer=M1)
@cell(name="c5", tech=T)
def c5(): place(box((0, 0), (10, 10)), layer=M1)
@cell(name="top", tech=T)
def top():
    place(c1(), x=0)
    place(c2(), x=20)
    place(c3(), x=40)
    place(c4(), x=60)
    place(c5(), x=80)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
        let entry = VPath::new(root, "main.lyk").unwrap();
        host.insert_file(&entry, src.as_bytes()).unwrap();
        let mut cfg = Config::default();
        cfg.roots.insert("work".into(), MountedRoot::new(VPath::root_dir(root)));
        cfg.entry_root = "work".into();
        cfg.entry_file = "main.lyk".into();
        let rec =
            record_to(&host, &cfg, &GenerateOptions::default(), &mut std::io::sink()).unwrap();

        let budget = Budget::new(Usage { limit: 64 << 20, ..Default::default() }, None).unwrap();
        let scene = CachedScene::build(&rec.sidecar, &budget).unwrap();
        let base_bytes = budget.managed_bytes();

        // Invalid/out-of-range roots do not insert or charge budget.
        let empty = scene.stamp_topology(Some(0), &[0], &budget);
        assert_eq!(empty.root_extent(), laylark_record::graph::Extent::Empty);
        let _ = scene.stamp_topology(Some(9999), &[9999], &budget);
        assert_eq!(scene.stamp_topos.borrow().len(), 0);
        assert_eq!(budget.managed_bytes(), base_bytes);

        // Caching default root + 5 valid child roots caps at MAX_STAMP_TOPOS (4), keeps `None`,
        // and releases evicted Lease bytes cleanly.
        let _ = scene.stamp_topology(None, scene.graph.roots(), &budget);
        let mut peak_entries = 0usize;
        for id in 1..scene.cells.len() as u32 {
            let _ = scene.stamp_topology(Some(id), &[id], &budget);
            let map = scene.stamp_topos.borrow();
            peak_entries = peak_entries.max(map.len());
            assert!(map.len() <= laylark_raster::stamp::MAX_STAMP_TOPOS);
            assert!(map.contains_key(&None), "default root None must survive eviction");
        }
        assert_eq!(peak_entries, laylark_raster::stamp::MAX_STAMP_TOPOS);
        let expected_charged: u64 =
            scene.stamp_topos.borrow().values().map(|(t, _)| t.approx_bytes() as u64).sum();
        assert_eq!(budget.managed_bytes(), base_bytes + expected_charged);

        // Tight budget that cannot fit another topology still succeeds uncached without OOM.
        let tight = Budget::new(Usage { limit: 16 << 20, ..Default::default() }, None).unwrap();
        let tight_scene = CachedScene::build(&rec.sidecar, &tight).unwrap();
        let rem = tight.usage().limit.saturating_sub(tight.managed_bytes());
        let _pin = tight.reserve(Class::Scratch, rem).unwrap();
        let uncached = tight_scene.stamp_topology(None, tight_scene.graph.roots(), &tight);
        assert_ne!(uncached.root_extent(), laylark_record::graph::Extent::Empty);
        assert_eq!(tight_scene.stamp_topos.borrow().len(), 0);
    }
}
