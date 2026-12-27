//! Lazily cached read-only physical scene state over an in-memory Snapshot sidecar.
//! Shared across pan/zoom/filter/text queries and cleared automatically on invalidate or record.
use super::*;
use laylark_raster::{
    Budget, Error, Layer,
    engine::Page,
    planner::{CellInfo, Stats, build_physical_projection, num_to_f64},
    rgba_direct::{LayerPlanner, LayerSource, RgbaPageStore, SceneView},
    viewport_texts::ViewportTextSource,
};
use laylark_record::{
    Hash, Segment,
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

pub(crate) struct CachedScene<'a> {
    pub(crate) graph: Arc<Graph>,
    pub(crate) cells: Arc<Vec<CellInfo>>,
    pub(crate) stats: Arc<Stats>,
    pub(crate) index: ContentIndex,
    pub(crate) segments: BTreeMap<Hash, (Arc<Segment>, Lease<'a>)>,
    pub(crate) dbu_um: f64,
    _charges: Vec<Lease<'a>>,
}

impl<'a> CachedScene<'a> {
    pub(crate) fn build(sidecar: &[u8], budget: &'a Budget<'a>) -> Result<Self> {
        let limit = sidecar.len() as u64;
        let side = Sidecar::open(&sidecar, limit).map_err(|_| Failure::Record)?;
        let index = side
            .content_index(limit)
            .map_err(|_| Failure::Record)?
            .ok_or(Failure::Record)?;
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
            _charges: proj.charges,
        })
    }
}

pub(crate) struct PackedLayerSource<'s, 'a> {
    pub(crate) scene: &'s CachedScene<'a>,
    pub(crate) sidecar: &'s [u8],
    pub(crate) view: Viewport,
    pub(crate) cancel: &'s AtomicBool,
}

struct PackedInventory<'s, 'a> {
    scene: &'s CachedScene<'a>,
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

struct PackedPageStore<'s, 'a, 'b> {
    scene: &'s CachedScene<'a>,
    sidecar: &'s [u8],
    budget: &'b Budget<'b>,
    cancel: &'s AtomicBool,
    loaded: BTreeMap<Hash, (Lease<'b>, Vec<u8>)>,
    defaults: BTreeMap<u32, (DefaultProvenance, Hash)>,
    flat_skips: BTreeMap<(u32, Hash), Vec<u64>>,
    active_pages: BTreeSet<Hash>,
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

    fn evict_all_unprotected(&mut self, protected: &BTreeSet<Hash>) {
        let victims: Vec<Hash> =
            self.loaded.keys().copied().filter(|k| !protected.contains(k)).collect();
        for victim in victims {
            if let Some((lease, _)) = self.loaded.remove(&victim) {
                self.used = self.used.saturating_sub(lease.bytes());
            }
        }
    }

    fn load_hash(&mut self, h: Hash, len: u64, protected: &BTreeSet<Hash>) -> laylark_raster::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        if self.loaded.contains_key(&h) {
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
        self.used = self.used.saturating_add(len);
        self.loaded.insert(h, (lease, bytes));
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
        let count = info
            .counts
            .iter()
            .try_fold(0u64, |a, &n| a.checked_add(n))
            .ok_or(Error::Capacity)?;
        let defaults = DefaultProvenance::decode(&payload, count)?;
        self.defaults.insert(node, (defaults, Hash::of(&payload)));
        Ok(())
    }

    fn ensure_origins_for_segment(&mut self, node: u32, segment: Hash) -> laylark_raster::Result<()> {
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
        self.loaded.contains_key(&h)
    }
    fn companion(&self, _node: u32, _page: u32) -> Option<&[Placement]> {
        None
    }
}

impl Store for PackedPageStore<'_, '_, '_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        let (lease, bytes) = self.loaded.get(&h)?;
        InputBytes::pinned(lease, bytes).ok()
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
        self.active_pages.insert(p.page_hash);
        if !self.loaded.contains_key(&p.page_hash) {
            let (seg, _) = self.scene.segments.get(&p.segment).ok_or(Error::Stale)?;
            let entry = seg.directory().get(p.page as usize).ok_or(Error::Stale)?;
            let len = u64::from(entry.byte_length);
            let mut protected = BTreeSet::new();
            protected.insert(p.page_hash);
            self.load_hash(p.page_hash, len, &protected)?;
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
        let mut protected = self.active_pages.clone();
        protected.extend(self.active_blobs.iter().copied());
        protected.insert(h);
        self.load_hash(h, len, &protected)?;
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
        let count = info
            .counts
            .iter()
            .try_fold(0u64, |a, &n| a.checked_add(n))
            .ok_or(Error::Capacity)?;
        Ok(Some(DefaultProvenance::decode(&payload, count)?))
    }
}
