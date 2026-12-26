//! Resolve occurrences from the trusted I-06 graph, never from HTTP page lists.
use super::*;
use crate::planner::{self, CellInfo, Layout, Stats, Storage, Visible};
use laylark_gds::record::RecordKind as K;
use laylark_record::{
    CompactElement, ElementData, Segment,
    display::VerifiedInputs,
    graph::{
        Graph, GraphBuilder, NodeDraft, Placement, PlacementElements, PlacementOrigin,
        PlacementTransform,
    },
    sidecar::{BlockDescriptor, BlockKind, ContentIndex, ExportId},
};
use laylark_view::{
    budget::{Class, InputBytes, Lease},
    query::{self, Need, Store},
    session::{Change, Target},
    traverse::Inventory,
    vector::raw,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

// W15's logical graph retains source routes, including flatten donors.
// Cache a separate physical projection with the same node and element IDs.
struct Physical<'a> {
    graph: Arc<Graph>,
    cells: Arc<Vec<CellInfo>>,
    stats: Arc<Stats>,
    _charges: Vec<Lease<'a>>,
}
pub(super) struct Data<'a> {
    physical: Option<Physical<'a>>,
    pub(super) snapshot: Snapshot,
    pub(super) budget: &'a Budget<'a>,
    pub(super) content: Hash,
    pub(super) verified: VerifiedInputs,
    skeleton: Hash,
    dbu_um: f64,
    metadata_charge: u64,
    graph_charge: u64,
    index: Arc<ContentIndex>,
    blocks: Arc<[BlockDescriptor]>,
    segments: BTreeMap<Hash, (Arc<Segment>, Lease<'a>)>,
    page_limit: u64,
    lru_clock: u64,
    lru_age: BTreeMap<u64, Hash>,
    loaded: BTreeMap<Hash, (Lease<'a>, Vec<u8>, bool, u64)>,
    page_meta: BTreeMap<Hash, (u32, u32)>,
    active_layer: Option<laylark_record::Layer>,
    plan_pages: Vec<(u32, u32, Hash)>,
    active_pages: BTreeSet<Hash>,
    active_blobs: BTreeSet<Hash>,
    query_pages: BTreeSet<Hash>,
}
impl super::Design<'_> {
    pub fn rgba_snapshot(&mut self) -> Result<crate::RgbaSnapshot> {
        self.ensure_initialized()?;
        let d = &self.data;
        let p = d.physical.as_ref().ok_or(Error::Stale)?;
        let (graph, cells, stats) = (p.graph.clone(), p.cells.clone(), p.stats.clone());
        let (index, blocks, content, recording, page_limit) = (
            d.index.clone(),
            d.blocks.clone(),
            d.content,
            d.snapshot.recording.clone(),
            d.page_limit,
        );
        let segments: Vec<_> = d.segments.iter().map(|(&h, (s, _))| (h, s.clone())).collect();
        Ok(Box::new(move |engines, q, memory, workers, cancel, publish| {
            let source = match recording.sidecar_store() {
                Some(store) => {
                    crate::gds_design::parallel::Source::Spilled(store, &blocks, page_limit)
                }
                None => crate::gds_design::parallel::Source::Packed(&recording.sidecar),
            };
            let scene = crate::gds_design::parallel::Shared {
                tiles: None,
                graph: &graph,
                index: &index,
                content,
                cells: &cells,
                stats: &stats,
                segments: segments.iter().map(|(h, s)| (*h, s.as_ref())).collect(),
                source,
            };
            engines.run(&scene, q, memory, workers, cancel, publish)
        }))
    }

    pub fn text_snapshot(&mut self) -> Result<crate::TextSnapshot> {
        self.ensure_initialized()?;
        let d = &self.data;
        let p = d.physical.as_ref().ok_or(Error::Stale)?;
        let (graph, cells, stats) = (p.graph.clone(), p.cells.clone(), p.stats.clone());
        let (index, blocks, content, recording, page_limit, dbu_um) = (
            d.index.clone(),
            d.blocks.clone(),
            d.content,
            d.snapshot.recording.clone(),
            d.page_limit,
            d.dbu_um,
        );
        let segments: Vec<_> = d.segments.iter().map(|(&h, (s, _))| (h, s.clone())).collect();
        Ok(Box::new(move |req, cancel| {
            let source = match recording.sidecar_store() {
                Some(store) => {
                    crate::gds_design::parallel::Source::Spilled(store, &blocks, page_limit)
                }
                None => crate::gds_design::parallel::Source::Packed(&recording.sidecar),
            };
            let scene = crate::gds_design::parallel::Shared {
                tiles: None,
                graph: &graph,
                index: &index,
                content,
                cells: &cells,
                stats: &stats,
                segments: segments.iter().map(|(h, s)| (*h, s.as_ref())).collect(),
                source,
            };
            scene
                .query_viewport_texts(req, dbu_um, cancel)
                .map_err(|e| io::Error::other(format!("{e:?}")))
        }))
    }

    /// Pinned page and blob payloads retained by the current generated scene.
    pub fn page_cache_bytes(&self) -> u64 {
        self.data.loaded.values().map(|(lease, _, _, _)| lease.bytes()).sum()
    }

    /// Configured soft cap for the lazy page LRU cache.
    pub fn page_cache_limit(&self) -> u64 {
        self.data.page_limit
    }

    /// True when the backing recording sidecar was spilled to a temporary file.
    pub fn is_sidecar_spilled(&self) -> bool {
        self.data.snapshot.recording.is_sidecar_spilled()
    }

    /// Disk bytes used by the spilled sidecar (0 for pure in-memory designs).
    pub fn sidecar_disk_bytes(&self) -> u64 {
        self.data.snapshot.recording.sidecar_disk_bytes()
    }

    /// Temporary spill file path when spilled to disk.
    pub fn sidecar_spill_path(&self) -> Option<&std::path::Path> {
        self.data.snapshot.recording.sidecar_spill_path()
    }
}

impl Inventory for Data<'_> {
    fn certified_subtree(&self, node: u32) -> bool {
        self.physical.as_ref().is_some_and(|p| p.stats.non_d4 == 0 && p.stats.fractional == 0)
            && self.cull_safe(node)
    }
    fn cull_safe(&self, node: u32) -> bool {
        self.physical
            .as_ref()
            .and_then(|p| p.cells.get(node as usize))
            .is_some_and(|c| c.safe && c.reachable)
    }
    fn segment(&self, _: u32, h: Hash) -> Option<&Segment> {
        self.segments.get(&h).map(|(seg, _)| seg.as_ref())
    }
    fn has_page(&self, h: Hash) -> bool {
        self.loaded.contains_key(&h)
    }
    fn companion(&self, _: u32, _: u32) -> Option<&[Placement]> {
        None
    }
}
impl Store for Data<'_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        let (lease, bytes, _, _) = self.loaded.get(&h)?;
        InputBytes::pinned(lease, bytes).ok()
    }
}
impl<'a> Data<'a> {
    fn touch_lru(&mut self, h: Hash) {
        if let Some((_, _, _, stamp)) = self.loaded.get_mut(&h) {
            self.lru_age.remove(stamp);
            self.lru_clock = self.lru_clock.wrapping_add(1);
            *stamp = self.lru_clock;
            self.lru_age.insert(*stamp, h);
        }
    }

    fn insert_lru(&mut self, h: Hash, lease: Lease<'a>, bytes: Vec<u8>, external: bool) {
        if let Some((_, _, _, old_stamp)) = self.loaded.remove(&h) {
            self.lru_age.remove(&old_stamp);
        }
        self.lru_clock = self.lru_clock.wrapping_add(1);
        let stamp = self.lru_clock;
        self.loaded.insert(h, (lease, bytes, external, stamp));
        self.lru_age.insert(stamp, h);
    }

    fn evict_lru(&mut self, incoming: u64, protected: &BTreeSet<Hash>) {
        let mut used: u64 = self.loaded.values().map(|(l, _, _, _)| l.bytes()).sum();
        while used.saturating_add(incoming) > self.page_limit {
            let Some((&stamp, &victim)) =
                self.lru_age.iter().find(|(_, h)| !protected.contains(h))
            else {
                break;
            };
            self.lru_age.remove(&stamp);
            if let Some((lease, _, _, _)) = self.loaded.remove(&victim) {
                used = used.saturating_sub(lease.bytes());
            }
            self.page_meta.remove(&victim);
        }
    }

    fn reserve_pin_with_evict(
        &mut self,
        len: u64,
        protected: &BTreeSet<Hash>,
    ) -> Result<Lease<'a>> {
        self.evict_lru(len, protected);
        match self.budget.reserve(Class::Pinned, len) {
            Ok(lease) => Ok(lease),
            Err(_) => {
                // Under tight session budgets, evict every unprotected cached entry once.
                let victims: Vec<(u64, Hash)> = self
                    .lru_age
                    .iter()
                    .filter(|(_, h)| !protected.contains(h))
                    .map(|(&s, &h)| (s, h))
                    .collect();
                for (stamp, victim) in victims {
                    self.lru_age.remove(&stamp);
                    self.loaded.remove(&victim);
                    self.page_meta.remove(&victim);
                }
                self.budget.reserve(Class::Pinned, len)
            }
        }
    }

    fn supply_inner(&mut self, need: Need, speculative: bool) -> Result<()> {
        let (h, external, page_loc) = match need {
            Need::Page(node, page, h) => (h, false, Some((node, page))),
            Need::Blob(h) => (h, true, None),
            _ => return Err(Error::Stale),
        };
        if self.loaded.contains_key(&h) {
            self.touch_lru(h);
            return Err(Error::Stale);
        }
        let len = self.index.packed.get(&h).ok_or(Error::Stale)?.length;
        let mut protected = if speculative {
            match need {
                // Engine::advance processes one page at a time; only protect the page
                // being loaded now so zoomed-out multi-page views stay strictly bounded
                // by `self.page_limit`. Keep `active_pages` holding the current page so
                // any follow-up `Need::Blob` does not evict the page referencing it.
                Need::Page(..) => BTreeSet::new(),
                Need::Blob(_) => {
                    let mut p = self.active_pages.clone();
                    p.extend(self.active_blobs.iter().copied());
                    p
                }
                _ => BTreeSet::new(),
            }
        } else {
            // Protect every page/blob loaded during the active query's retry cycle
            // so a narrow soft cache never evicts page A while fetching page B.
            self.query_pages.clone()
        };
        protected.insert(h);
        let lease = self.reserve_pin_with_evict(len, &protected)?;
        let recording = Arc::clone(&self.snapshot.recording);
        let src = recording.sidecar_source();
        let bytes = self.index.packed_bytes_at(&src, &self.blocks, h, len)?;
        self.insert_lru(h, lease, bytes, external);
        if !speculative {
            self.query_pages.insert(h);
        }
        if let Some(loc) = page_loc {
            self.page_meta.insert(h, loc);
            if speculative {
                self.active_pages.clear();
                self.active_pages.insert(h);
                self.active_blobs.clear();
            }
        } else {
            if speculative {
                self.active_blobs.insert(h);
            }
            if !speculative {
                return Ok(());
            }
            // Best-effort preload external blobs across every page in the active
            // plan for the active layer so multi-page external designs need at
            // most one RetryWithNewKey round-trip while staying within budget.
            let mut extra = Vec::new();
            let mut seen = BTreeSet::new();
            let scan_pages: Vec<(u32, u32, Hash)> = if !self.plan_pages.is_empty() {
                self.plan_pages.clone()
            } else {
                self.page_meta.iter().map(|(&ph, &(n, p))| (n, p, ph)).collect()
            };
            for (node, page, page_hash) in scan_pages {
                let Some(seg_hash) = self.index.structures.get(&node).map(|s| s.segment) else {
                    continue;
                };
                let Some((seg, _)) = self.segments.get(&seg_hash) else {
                    continue;
                };
                let temp_bytes;
                let page_bytes: &[u8] =
                    if let Some((_, bytes, false, _)) = self.loaded.get(&page_hash) {
                        bytes.as_slice()
                    } else {
                        let Some(packed) = self.index.packed.get(&page_hash) else {
                            continue;
                        };
                        let Ok(_scratch) = self.budget.reserve(Class::Scratch, packed.length)
                        else {
                            break;
                        };
                        let Ok(bytes) =
                            self.index.packed_bytes_at(&src, &self.blocks, page_hash, packed.length)
                        else {
                            continue;
                        };
                        temp_bytes = bytes;
                        temp_bytes.as_slice()
                    };
                if let Ok(opened) = seg.open_page(page as usize, page_bytes) {
                    for elem in opened.elements().flatten() {
                        if self.active_layer.is_some_and(|layer| elem.layer != Some(layer)) {
                            continue;
                        }
                        if let ElementData::External { hash, .. } = elem.data
                            && !self.loaded.contains_key(&hash)
                            && seen.insert(hash)
                        {
                            extra.push(hash);
                        }
                    }
                }
            }
            for blob_hash in extra {
                if self.loaded.contains_key(&blob_hash) {
                    self.active_blobs.insert(blob_hash);
                    protected.insert(blob_hash);
                    continue;
                }
                let Some(blob_len) = self.index.packed.get(&blob_hash).map(|p| p.length) else {
                    continue;
                };
                let protected_used: u64 = self
                    .loaded
                    .iter()
                    .filter(|(k, _)| protected.contains(k))
                    .map(|(_, (l, _, _, _))| l.bytes())
                    .sum();
                if protected_used.saturating_add(blob_len) > self.page_limit {
                    break;
                }
                protected.insert(blob_hash);
                self.evict_lru(blob_len, &protected);
                let Ok(blob_lease) = self.budget.reserve(Class::Pinned, blob_len) else {
                    protected.remove(&blob_hash);
                    break;
                };
                let Ok(blob_bytes) =
                    self.index.packed_bytes_at(&src, &self.blocks, blob_hash, blob_len)
                else {
                    protected.remove(&blob_hash);
                    break;
                };
                self.insert_lru(blob_hash, blob_lease, blob_bytes, true);
                self.active_blobs.insert(blob_hash);
            }
        }
        Ok(())
    }
}
impl Feed for Data<'_> {
    fn supply(&mut self, need: Need) -> Result<()> {
        self.supply_inner(need, true)
    }
}
impl crate::QueryFeed for Data<'_> {
    fn prepare_pick(&mut self, _pick: query::Pick<'_>) -> Result<()> {
        self.query_pages.clear();
        self.evict_lru(0, &BTreeSet::new());
        self.initialize()
    }
    fn finish_pick(&mut self) {
        self.query_pages.clear();
        self.evict_lru(0, &BTreeSet::new());
    }
    fn recording_input(&self) -> Option<crate::QueryInput<'_>> {
        let s = &self.snapshot;
        Some(crate::QueryInput {
            record: &s.recording,
            host: s.host(),
            config: &s.cfg,
            options: &s.opts,
        })
    }
    fn snapshot(&self, revision: u64) -> query::Snapshot<'_> {
        query::Snapshot {
            revision,
            skeleton: self.skeleton,
            graph: &self.physical.as_ref().expect("initialized").graph,
            store: self,
        }
    }
    fn supply_query(&mut self, need: Need) -> Result<()> {
        self.supply_inner(need, false)
    }
}
pub(super) struct PreparedData {
    snapshot: Snapshot,
    content: Hash,
    verified: VerifiedInputs,
    skeleton: Hash,
    dbu_um: f64,
    metadata_charge: u64,
    graph_charge: u64,
    index: ContentIndex,
    blocks: Arc<[BlockDescriptor]>,
}
impl PreparedData {
    pub(super) fn new(snapshot: Snapshot) -> io::Result<Self> {
        let src = snapshot.recording.sidecar_source();
        let limit = snapshot.recording.sidecar_len();
        let bad = |_| io::Error::other("invalid recording");
        let side = Sidecar::open(&src, limit).map_err(bad)?;
        // W15 binds E.3 to the exact generated bytes. Require the sidecar
        // to address that same library before publishing any page.
        let digest = snapshot
            .recording
            .evidence
            .fields()
            .get("gds_md5")
            .and_then(|v| v.as_str())
            .ok_or(io::ErrorKind::InvalidData)?;
        let md5 = side.header.gds_md5.map(|b| format!("{b:02x}")).concat();
        if digest != md5 || side.header.gds_length != snapshot.recording.generated.gds_length {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let index = side.content_index(limit).map_err(bad)?.ok_or(io::ErrorKind::InvalidData)?;
        index.validate(&side).map_err(bad)?;
        let stored = side.load_graph(limit).map_err(bad)?;
        // During initial snapshot verification record the allocation sizes
        // needed to reopen this immutable graph. Planning can then reserve
        // before even parsing the header or allocating descriptor rows.
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let metadata_charge = side
            .blocks()
            .first()
            .ok_or_else(invalid)?
            .offset
            .checked_mul(16)
            .ok_or_else(invalid)?;
        let encoded = side
            .blocks()
            .iter()
            .filter(|b| b.is(BlockKind::Skeleton) || b.is(BlockKind::CompanionIndex))
            .map(|b| b.length)
            .sum::<u64>();
        let graph = stored.graph();
        let count = u32::try_from(graph.node_count()).map_err(|_| invalid())?;
        let placements = (0..count)
            .try_fold(0u64, |sum, node| {
                let rows = graph.placements(node)?;
                sum.checked_add(std::mem::size_of_val(rows) as u64)
            })
            .ok_or_else(invalid)?;
        let graph_charge =
            encoded.checked_mul(16).and_then(|n| n.checked_add(placements)).ok_or_else(invalid)?;
        let ids = stored.identities(limit).map_err(bad)?;
        let skeleton = match &ids {
            Some(ids) => ids.skeleton,
            None => Hash::of(&side.block_bytes(0, limit).map_err(bad)?),
        };
        // W15 produced these validated documents together. Verify the E.4
        // binding and the E.3 generation join against this exact skeleton.
        let r = &snapshot.recording;
        let evidence = r.evidence.fields();
        let mut digest = String::new();
        r.evidence
            .md5()
            .map_err(|_| io::ErrorKind::InvalidData)?
            .write_hex(&mut digest)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let complete_evidence = r
            .report
            .fields()
            .get("outputs")
            .and_then(|v| v.get("check_evidence_md5"))
            .and_then(|v| v.as_str())
            == Some(digest.as_str());
        let generations = evidence
            .get("generations")
            .and_then(|v| v.as_array())
            .ok_or(io::ErrorKind::InvalidData)?;
        let identity_map = ids.is_some_and(|ids| {
            let mut names = ids.rows.keys().filter_map(|id| match id {
                ExportId::Generation(n) => Some(format!("gen:{n}")),
                _ => None,
            });
            generations
                .iter()
                .all(|g| g.get("gen_id").and_then(|v| v.as_str()) == names.next().as_deref())
                && names.next().is_none()
        });
        let connectivity_rules =
            evidence.get("connectivity_md5").and_then(|v| v.as_str()).is_some();
        let verified = VerifiedInputs { identity_map, complete_evidence, connectivity_rules };
        let blocks: Arc<[BlockDescriptor]> = Arc::from(side.blocks());
        let content = snapshot.recording.sidecar_hash().map_err(bad)?;
        let dbu_um = side.header.dbu_um.as_ref().and_then(planner::num_to_f64).unwrap_or(0.0);
        Ok(Self {
            snapshot,
            content,
            verified,
            skeleton,
            dbu_um,
            metadata_charge,
            graph_charge,
            index,
            blocks,
        })
    }
}
fn scan_segment_text_heights(
    seg: &Segment,
    expected_texts: u64,
    index: &ContentIndex,
    side: &Sidecar<'_>,
) -> (f32, bool, bool) {
    if expected_texts == 0 {
        return (0.0, false, false);
    }
    const MAX_SCAN_PAGES: usize = 256;
    let mut max_mag_um = 0.0f32;
    let mut has_default = false;
    let mut seen = 0u64;
    for (page_idx, entry) in seg.directory().iter().enumerate() {
        if page_idx >= MAX_SCAN_PAGES {
            return (max_mag_um, has_default, true);
        }
        let Ok(page_bytes) = index.packed_bytes(side, entry.hash, u64::from(entry.byte_length))
        else {
            return (max_mag_um, has_default, true);
        };
        let Ok(opened) = seg.open_page(page_idx, &page_bytes) else {
            return (max_mag_um, has_default, true);
        };
        for elem in opened.elements() {
            let Ok(elem) = elem else {
                return (max_mag_um, has_default, true);
            };
            match elem.data {
                ElementData::Compact(CompactElement::Text { .. }) => {
                    has_default = true;
                    seen += 1;
                }
                ElementData::Raw(raw_bytes) => {
                    let Ok(parsed) = raw::parse(raw_bytes, || Ok(())) else {
                        return (max_mag_um, has_default, true);
                    };
                    if parsed.kind == K::Text {
                        seen += 1;
                        match parsed.text_attrs {
                            Some(a) if a.abs_mag => return (max_mag_um, has_default, true),
                            Some(a) => {
                                if let Some(m) = a.mag
                                    && m.is_finite()
                                    && m > 0.0
                                {
                                    let upper = (m as f32).next_up();
                                    if upper.is_finite() {
                                        max_mag_um = max_mag_um.max(upper);
                                    } else {
                                        return (max_mag_um, has_default, true);
                                    }
                                } else {
                                    has_default = true;
                                }
                            }
                            None => has_default = true,
                        }
                    }
                }
                ElementData::External { hash, length } => {
                    let Ok(raw_bytes) = index.packed_bytes(side, hash, length) else {
                        return (max_mag_um, has_default, true);
                    };
                    let Ok(parsed) = raw::parse(&raw_bytes, || Ok(())) else {
                        return (max_mag_um, has_default, true);
                    };
                    if parsed.kind == K::Text {
                        seen += 1;
                        match parsed.text_attrs {
                            Some(a) if a.abs_mag => return (max_mag_um, has_default, true),
                            Some(a) => {
                                if let Some(m) = a.mag
                                    && m.is_finite()
                                    && m > 0.0
                                {
                                    let upper = (m as f32).next_up();
                                    if upper.is_finite() {
                                        max_mag_um = max_mag_um.max(upper);
                                    } else {
                                        return (max_mag_um, has_default, true);
                                    }
                                } else {
                                    has_default = true;
                                }
                            }
                            None => has_default = true,
                        }
                    }
                }
                _ => {}
            }
        }
        if seen >= expected_texts {
            break;
        }
    }
    if seen < expected_texts {
        return (max_mag_um, has_default, true);
    }
    (max_mag_um, has_default, false)
}
impl<'a> Data<'a> {
    pub(super) fn from_prepared(
        budget: &'a Budget<'a>,
        p: PreparedData,
        page_cache_bytes: Option<u64>,
    ) -> Self {
        let cap = page_cache_bytes.unwrap_or(p.snapshot.spill.page_cache_bytes);
        let page_limit = cap.min(budget.usage().limit);
        Self {
            physical: None,
            budget,
            snapshot: p.snapshot,
            content: p.content,
            verified: p.verified,
            skeleton: p.skeleton,
            dbu_um: p.dbu_um,
            metadata_charge: p.metadata_charge,
            graph_charge: p.graph_charge,
            index: p.index.into(),
            blocks: p.blocks,
            segments: BTreeMap::new(),
            page_limit,
            lru_clock: 0,
            lru_age: BTreeMap::new(),
            loaded: BTreeMap::new(),
            page_meta: BTreeMap::new(),
            active_layer: None,
            plan_pages: Vec::new(),
            active_pages: BTreeSet::new(),
            active_blobs: BTreeSet::new(),
            query_pages: BTreeSet::new(),
        }
    }
    pub(super) fn changes(&self, next: &Self, generation: u64) -> Result<Vec<Change>> {
        let _old = self.reserve_graph()?;
        let _new = next.reserve_graph()?;
        let old_src = self.snapshot.recording.sidecar_source();
        let new_src = next.snapshot.recording.sidecar_source();
        let old_len = self.snapshot.recording.sidecar_len();
        let new_len = next.snapshot.recording.sidecar_len();
        let old_side = Sidecar::open(&old_src, old_len)?;
        let new_side = Sidecar::open(&new_src, new_len)?;
        let old_graph = old_side.load_graph(old_len)?;
        let new_graph = new_side.load_graph(new_len)?;
        let mut changes = Vec::new();
        query::changes(
            self.budget,
            query::Snapshot {
                revision: generation,
                skeleton: self.skeleton,
                graph: old_graph.graph(),
                store: self,
            },
            query::Snapshot {
                revision: generation.checked_add(1).ok_or(Error::Capacity)?,
                skeleton: next.skeleton,
                graph: new_graph.graph(),
                store: next,
            },
            |delta| {
                changes.try_reserve(1).map_err(|_| Error::Capacity)?;
                changes.push(delta.change());
                Ok(())
            },
        )?;
        Ok(changes)
    }

    fn reserve_graph(&self) -> Result<(Lease<'a>, Lease<'a>)> {
        Ok((
            self.budget.reserve(Class::Scratch, self.metadata_charge)?,
            self.budget.reserve(Class::Decoded, self.graph_charge)?,
        ))
    }

    pub(super) fn projection(&self) -> Option<&Graph> {
        self.physical.as_ref().map(|v| v.graph.as_ref())
    }
    pub(super) fn initialize(&mut self) -> Result<()> {
        if self.physical.is_some() {
            return Ok(());
        }
        let (_meta, charge) = self.reserve_graph()?;
        let src = self.snapshot.recording.sidecar_source();
        let limit = self.snapshot.recording.sidecar_len();
        let side = Sidecar::open(&src, limit)?;
        let stored = side.load_graph(limit)?;
        let graph = stored.graph();
        let mut charges = vec![charge];
        let mut cells: Vec<_> = (0..graph.node_count()).map(|_| CellInfo::default()).collect();
        let mut rows: BTreeMap<u32, Vec<Placement>> = BTreeMap::new();
        let mut stats = Stats::default();
        let mut stack: Vec<_> = graph.roots().iter().map(|&node| (node, false)).collect();
        while let Some((node, finish)) = stack.pop() {
            if cells[node as usize].reachable {
                continue;
            }
            let hash = graph.node(node).and_then(|n| n.segment).ok_or(Error::Stale)?;
            let (seg, _) = match self.segments.entry(hash) {
                std::collections::btree_map::Entry::Vacant(v) => {
                    let len = self.index.packed.get(&hash).ok_or(Error::Stale)?.length;
                    let lease = self.budget.reserve(Class::Decoded, 256 + 64 * len)?;
                    v.insert((self.index.load_segment(&side, hash, limit)?.into(), lease))
                }
                std::collections::btree_map::Entry::Occupied(v) => v.into_mut(),
            };
            if !finish {
                if rows.contains_key(&node) {
                    return Err(Error::Stale);
                }
                let mut edges = Vec::new();
                let mut flattened = 0u64;
                let vspans = graph.virtual_flattens(node);
                for edge in graph.placements(node).ok_or(Error::Stale)? {
                    match edge.elements {
                        PlacementElements::Reference { .. } => edges.push(edge.clone()),
                        PlacementElements::Flatten { first, count } => {
                            flattened += 1;
                            if vspans
                                .binary_search_by_key(&first, |v| v.first)
                                .ok()
                                .is_some_and(|i| vspans[i].count == count)
                            {
                                edges.push(edge.clone());
                            }
                        }
                    }
                }
                cells[node as usize].flatten_work = flattened;
                for page in graph.reference_pages(node).ok_or(Error::Stale)? {
                    charges.push(self.budget.reserve(
                        Class::Decoded,
                        page.count.checked_mul(256).ok_or(Error::Capacity)?,
                    )?);
                    edges.extend(
                        stored.placements(node, page.page, seg, limit)?.ok_or(Error::Stale)?,
                    );
                }
                stack.push((node, true));
                for span in vspans.iter().rev() {
                    if let Some(flat_h) = span.flat_segment
                        && !self.segments.contains_key(&flat_h)
                    {
                        let len = self.index.packed.get(&flat_h).ok_or(Error::Stale)?.length;
                        let lease = self.budget.reserve(Class::Decoded, 256 + 64 * len)?;
                        let flat_seg = self.index.load_segment(&side, flat_h, limit)?;
                        self.segments.insert(flat_h, (flat_seg.into(), lease));
                    }
                    stack.push((span.donor, false));
                }
                stack.extend(edges.iter().rev().filter_map(|e| match e.elements {
                    PlacementElements::Reference { .. } => Some((e.child, false)),
                    PlacementElements::Flatten { .. } => None,
                }));
                rows.insert(node, edges);
                continue;
            }
            let n = graph.node(node).ok_or(Error::Stale)?;
            let mut info = CellInfo::local(seg);
            info.set_own_counts(*n.counts, n.external.is_some());
            if n.counts[2] > 0 {
                let (max_mag, has_def, has_abs) =
                    scan_segment_text_heights(seg, n.counts[2], &self.index, &side);
                info.set_own_text_heights(max_mag, has_def, has_abs);
            }
            info.flatten_work = cells[node as usize].flatten_work;
            for span in graph.virtual_flattens(node) {
                let donor = &cells[span.donor as usize];
                info.has_own_shapes |= donor.has_subtree_shapes;
                info.has_own_text |= donor.has_subtree_text;
                info.has_subtree_shapes |= donor.has_subtree_shapes;
                info.has_subtree_text |= donor.has_subtree_text;
                info.has_subtree_external |= donor.has_subtree_external;
                info.include_text_heights(donor, 1.0, false);
                info.own = planner::union(info.own, span.extent);
                info.extent = planner::union(info.extent, span.extent);
                if let Some(flat_h) = span.flat_segment {
                    if let Some((flat_seg, _)) = self.segments.get(&flat_h) {
                        for &layer in flat_seg.layers() {
                            info.layers.insert(layer);
                            info.own_layers.insert(layer);
                        }
                        for page in flat_seg.directory() {
                            for row in &page.layer_bounds {
                                *info.expanded.entry(row.layer).or_default() += 1;
                                *info.own_expanded.entry(row.layer).or_default() += 1;
                                *info.virtual_expanded.entry(row.layer).or_default() += 1;
                                let c = info.own_elements.entry(row.layer).or_default();
                                *c = c.saturating_add(page.element_count);
                                let ce = info.expanded_elements.entry(row.layer).or_default();
                                *ce = ce.saturating_add(page.element_count);
                                let cv = info.virtual_elements.entry(row.layer).or_default();
                                *cv = cv.saturating_add(page.element_count);
                            }
                        }
                    }
                    for (&layer, &count) in &donor.virtual_expanded {
                        info.layers.insert(layer);
                        info.own_layers.insert(layer);
                        *info.expanded.entry(layer).or_default() += count;
                        *info.own_expanded.entry(layer).or_default() += count;
                        *info.virtual_expanded.entry(layer).or_default() += count;
                    }
                    for (&layer, &count) in &donor.virtual_elements {
                        let c = info.own_elements.entry(layer).or_default();
                        *c = c.saturating_add(count);
                        let ce = info.expanded_elements.entry(layer).or_default();
                        *ce = ce.saturating_add(count);
                        let cv = info.virtual_elements.entry(layer).or_default();
                        *cv = cv.saturating_add(count);
                    }
                } else {
                    for &layer in &donor.own_layers {
                        info.layers.insert(layer);
                        info.own_layers.insert(layer);
                    }
                    for (&layer, &count) in &donor.own_expanded {
                        *info.expanded.entry(layer).or_default() += count;
                        *info.own_expanded.entry(layer).or_default() += count;
                        *info.virtual_expanded.entry(layer).or_default() += count;
                    }
                    for (&layer, &count) in &donor.own_elements {
                        let c = info.own_elements.entry(layer).or_default();
                        *c = c.saturating_add(count);
                        let ce = info.expanded_elements.entry(layer).or_default();
                        *ce = ce.saturating_add(count);
                        let cv = info.virtual_elements.entry(layer).or_default();
                        *cv = cv.saturating_add(count);
                    }
                }
                info.safe &= donor.safe;
            }
            for edge in rows.get_mut(&node).ok_or(Error::Stale)? {
                if matches!(edge.elements, PlacementElements::Flatten { .. }) {
                    if matches!(edge.origin, PlacementOrigin::Call(_)) {
                        edge.origin = PlacementOrigin::External;
                    }
                    continue;
                }
                let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                    return Err(Error::Stale);
                };
                let child = &cells[edge.child as usize];
                edge.extent = planner::placed(child.extent, origin, transform, array)
                    .unwrap_or(laylark_record::graph::Extent::Unknown);
                info.extent = planner::union(info.extent, edge.extent);
                let times = stats.record(transform, array)?;
                info.include(child, times);
                let edge_abs_mag = (transform.flags & 0x0004) != 0;
                let edge_mag = transform
                    .mag
                    .and_then(planner::real8_f64)
                    .filter(|&v| v > 0.0)
                    .unwrap_or(1.0);
                info.include_text_heights(child, edge_mag, edge_abs_mag);
                // Physical traversal only uses sequence and flatten-copy IDs.
                if matches!(edge.origin, PlacementOrigin::Call(_)) {
                    edge.origin = PlacementOrigin::External;
                }
            }
            info.safe &= info.extent != laylark_record::graph::Extent::Unknown;
            cells[node as usize] = info;
        }
        let mut builder = GraphBuilder::new(usize::MAX);
        for (id, cell) in cells.iter().enumerate().skip(1) {
            let n =
                graph.node(u32::try_from(id).map_err(|_| Error::Capacity)?).ok_or(Error::Stale)?;
            builder.add_node(NodeDraft {
                name: n.name.to_vec(),
                external: n.external.cloned(),
                segment: n.segment,
                counts: *n.counts,
                local_extent: cell.own,
                local_layers: cell.layers.iter().copied().collect(),
                ..Default::default()
            })?;
        }
        for (node, edges) in rows {
            for edge in edges {
                builder.place(node, edge)?;
            }
        }
        for &root in graph.roots() {
            builder.commit_root(root)?;
        }
        self.physical = Some(Physical {
            graph: builder.finish()?.0.into(),
            cells: cells.into(),
            stats: stats.into(),
            _charges: charges,
        });
        Ok(())
    }
    pub(super) fn shared(&self) -> Result<crate::gds_design::parallel::Shared<'_>> {
        let p = self.physical.as_ref().ok_or(Error::Stale)?;
        let source = match self.snapshot.recording.sidecar_store() {
            Some(store) => {
                crate::gds_design::parallel::Source::Spilled(store, &self.blocks, self.page_limit)
            }
            None => crate::gds_design::parallel::Source::Packed(&self.snapshot.recording.sidecar),
        };
        Ok(crate::gds_design::parallel::Shared {
            tiles: None,
            graph: &p.graph,
            cells: &p.cells,
            stats: &p.stats,
            index: &self.index,
            content: self.content,
            segments: self.segments.iter().map(|(&h, (seg, _))| (h, seg.as_ref())).collect(),
            source,
        })
    }
    pub(super) fn layout(&mut self) -> Result<Layout<'_>> {
        self.initialize()?;
        let p = self.physical.as_ref().ok_or(Error::Stale)?;
        Ok(Layout {
            graph: &p.graph,
            cells: &p.cells,
            stats: &p.stats,
            store: self,
            index: &self.index,
            disk: None,
            sidecar: self.snapshot.recording.sidecar_slice(),
        })
    }
    pub(super) fn inventory(&mut self) -> Result<String> {
        self.initialize()?;
        let src = self.snapshot.recording.sidecar_source();
        let p = self.physical.as_ref().ok_or(Error::Stale)?;
        let layout = Layout {
            graph: &p.graph,
            cells: &p.cells,
            stats: &p.stats,
            store: self,
            index: &self.index,
            disk: None,
            sidecar: self.snapshot.recording.sidecar_slice(),
        };
        layout.inventory_from(Some(&src)).map_err(|_| Error::Capacity)
    }
    pub(super) fn plan(
        &mut self,
        begin: Begin,
        view: Viewport,
        parts: &mut Storage<'a, Part<'static>>,
    ) -> Result<Visible> {
        if begin.scope.group != 0 {
            return Err(Error::Protocol("no filter installed"));
        }
        let budget = self.budget;
        let layout = self.layout()?;
        // Preserve the W15 work ceiling for filtered flatten provenance.
        // This charge is independent of physical array expansion.
        if matches!(begin.scope.target, Target::Tiles { .. })
            && layout.graph.roots().iter().any(|&n| layout.cells[n as usize].flatten_work > 100_000)
        {
            return Err(Error::Reduce);
        }
        let visible = layout.plan(begin, view, parts, budget)?;
        // Protect the active plan's pages and bound resident cache via LRU.
        let _keys = self.budget.reserve(Class::Scratch, parts.rows.len() as u64 * 64)?;
        let mut pages = BTreeSet::new();
        let mut plan_pages = Vec::new();
        for part in &parts.rows {
            if let Part::Page(p) = part
                && pages.insert(p.page_hash)
            {
                plan_pages.push((p.node, p.page, p.page_hash));
            }
        }
        self.active_layer = Some(begin.scope.layer);
        self.plan_pages = plan_pages;
        self.active_pages.clear();
        self.active_blobs.clear();
        self.query_pages.clear();
        for &h in &pages {
            self.touch_lru(h);
        }
        if !self.snapshot.recording.is_sidecar_spilled() {
            // Preserve exact non-spilled release behavior for tight-budget tests.
            let drop_keys: Vec<(u64, Hash)> = self
                .loaded
                .iter()
                .filter(|(h, (_, _, external, _))| !*external && !pages.contains(h))
                .map(|(&h, (_, _, _, stamp))| (*stamp, h))
                .collect();
            for (stamp, h) in drop_keys {
                self.lru_age.remove(&stamp);
                self.loaded.remove(&h);
                self.page_meta.remove(&h);
            }
        } else {
            self.evict_lru(0, &BTreeSet::new());
        }
        Ok(visible)
    }
}
