use super::*;
use laylark_record::prov::RerunIdentity;

enum Backing<'a> {
    Inline {
        pin: Lease<'a>,
        bytes: &'a [u8],
    },
    Spilled {
        source: laylark_eval::SidecarSource<'a>,
        loaded: BTreeMap<Hash, (Lease<'a>, Vec<u8>)>,
    },
}

/// The retained sidecar is immutable. Borrow packed pages directly from
/// pinned inline block ranges, or lazily load exact ranges from spilled stores.
pub(super) struct Data<'a> {
    pub(super) certified: Option<&'a dyn Inventory>,
    backing: Backing<'a>,
    index: &'a ContentIndex,
    side: &'a Sidecar<'a>,
    segments: BTreeMap<Hash, Segment>,
    companions: BTreeMap<(u32, u32), Vec<Placement>>,
    defaults: BTreeMap<u32, (DefaultProvenance, Hash)>,
    complete: Option<(Occurrence, u64, Lease<'a>, Vec<u8>)>,
}

impl Inventory for Data<'_> {
    fn certified_subtree(&self, node: u32) -> bool {
        self.certified.is_some_and(|c| c.certified_subtree(node))
    }
    fn cull_safe(&self, node: u32) -> bool {
        self.certified.is_some_and(|c| c.cull_safe(node))
    }
    fn segment(&self, _: u32, hash: Hash) -> Option<&Segment> {
        self.segments.get(&hash)
    }
    fn has_page(&self, hash: Hash) -> bool {
        match &self.backing {
            Backing::Inline { .. } => self.index.packed.contains_key(&hash),
            Backing::Spilled { loaded, .. } => loaded.contains_key(&hash),
        }
    }
    fn companion(&self, node: u32, page: u32) -> Option<&[Placement]> {
        self.companions.get(&(node, page)).map(Vec::as_slice)
    }
}
impl Store for Data<'_> {
    fn bytes(&self, hash: Hash) -> Option<InputBytes<'_>> {
        match &self.backing {
            Backing::Inline { pin, bytes } => {
                let packed = self.index.packed.get(&hash)?;
                // content_index validated the enclosing block and the entire range.
                let block = self.side.blocks().get(packed.block as usize)?;
                let start = block.offset.checked_add(packed.offset)?;
                let end = start.checked_add(packed.length)?;
                let range = usize::try_from(start).ok()?..usize::try_from(end).ok()?;
                InputBytes::pinned(pin, bytes.get(range)?).ok()
            }
            Backing::Spilled { loaded, .. } => {
                let (lease, bytes) = loaded.get(&hash)?;
                InputBytes::pinned(lease, bytes).ok()
            }
        }
    }
    fn origins(&self, node: u32) -> Option<(&DefaultProvenance, Hash)> {
        self.defaults.get(&node).map(|(d, h)| (d, *h))
    }
    fn complete(&self, owner: Occurrence, ordinal: u64) -> Option<InputBytes<'_>> {
        let (expected, i, lease, bytes) = self.complete.as_ref()?;
        if (*expected, *i) != (owner, ordinal) {
            return None;
        }
        InputBytes::pinned(lease, bytes).ok()
    }
}

impl<'a> Data<'a> {
    pub(super) fn load_inline(
        pin: Lease<'a>,
        bytes: &'a [u8],
        side: &'a Sidecar<'a>,
        stored: &StoredGraph<'_, '_>,
        index: &'a ContentIndex,
        args: &Args<'_>,
        work: &mut u64,
    ) -> Result<Self> {
        let limit = bytes.len() as u64;
        Self::load_inner(Backing::Inline { pin, bytes }, limit, side, stored, index, args, work)
    }

    pub(super) fn load_spilled(
        source: laylark_eval::SidecarSource<'a>,
        limit: u64,
        side: &'a Sidecar<'a>,
        stored: &StoredGraph<'_, '_>,
        index: &'a ContentIndex,
        args: &Args<'_>,
        work: &mut u64,
    ) -> Result<Self> {
        Self::load_inner(
            Backing::Spilled { source, loaded: BTreeMap::new() },
            limit,
            side,
            stored,
            index,
            args,
            work,
        )
    }

    pub(super) fn supply_spilled(&mut self, budget: &'a Budget<'a>, need: Need) -> Result<()> {
        let Backing::Spilled { source, loaded } = &mut self.backing else {
            return Err(Error::Stale);
        };
        let hash = match need {
            Need::Page(_, _, h) | Need::Blob(h) => h,
            _ => return Err(Error::Stale),
        };
        if loaded.contains_key(&hash) {
            return Err(Error::Stale);
        }
        let len = self.index.packed.get(&hash).ok_or(Error::Stale)?.length;
        let lease = budget.reserve(Class::Pinned, len)?;
        let bytes = self.index.packed_bytes_at(source, self.side.blocks(), hash, len)?;
        loaded.insert(hash, (lease, bytes));
        Ok(())
    }

    fn load_inner(
        backing: Backing<'a>,
        limit: u64,
        side: &'a Sidecar<'a>,
        stored: &StoredGraph<'_, '_>,
        index: &'a ContentIndex,
        args: &Args<'_>,
        work: &mut u64,
    ) -> Result<Self> {
        let mut data = Self {
            certified: None,
            backing,
            index,
            side,
            segments: BTreeMap::new(),
            companions: BTreeMap::new(),
            defaults: BTreeMap::new(),
            complete: None,
        };
        let graph = stored.graph();
        let nodes = u32::try_from(graph.node_count()).map_err(|_| Error::Capacity)?;
        let range: Vec<u32> = match args {
            Args::Exact(node, Some(ordinal)) => {
                let mut list = vec![*node];
                if let Some(laylark_record::graph::ElementLocation::Virtual { donor, .. }) =
                    graph.locate_element(*node, *ordinal)
                    && donor != *node
                {
                    list.push(donor);
                }
                list
            }
            Args::Exact(_, None) => return Ok(data),
            Args::Search(r) if r.resident_only => return Ok(data),
            _ => (1..nodes).collect(),
        };
        for node in range {
            consume(work, 1)?;
            let info = graph.node(node).ok_or(BAD)?;
            if let Some(hash) = info.segment {
                let segment = match data.segments.entry(hash) {
                    std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        let Some(blob) = index.packed.get(&hash) else { continue };
                        consume(work, blob.length.div_ceil(64))?;
                        slot.insert(index.load_segment(side, hash, limit)?)
                    }
                };
                if !matches!(args, Args::Exact(..)) {
                    for summary in graph.reference_pages(node).ok_or(Error::Stale)? {
                        consume(work, 1)?;
                        consume(work, summary.count)?;
                        if let Some(rows) = stored.placements(node, summary.page, segment, limit)? {
                            data.companions.insert((node, summary.page), rows);
                        }
                    }
                }
            }
            if matches!(args, Args::Source(s) if s.tier != Tier::Resident)
                || matches!(args, Args::Search(_))
                || matches!(args, Args::Pick(_, _, _, f) if !f.pins || !f.shapes)
            {
                let Some(&block) = index.provenance.get(&node) else { continue };
                consume(
                    work,
                    side.blocks().get(block as usize).ok_or(Error::Stale)?.length.div_ceil(64),
                )?;
                let payload = side.block_bytes(block as usize, limit)?;
                let count = info
                    .counts
                    .iter()
                    .try_fold(0u64, |a, &n| a.checked_add(n))
                    .ok_or(Error::Capacity)?;
                let defaults = DefaultProvenance::decode(&payload, count)?;
                data.defaults.insert(node, (defaults, Hash::of(&payload)));
            }
        }
        Ok(data)
    }

    pub(super) fn rerun(
        &mut self,
        budget: &'a Budget<'a>,
        input: &Input<'_>,
        graph: &Graph,
        owner: Occurrence,
        ordinal: u64,
        work: &mut u64,
    ) -> Result<()> {
        let cold = owner.cold.ok_or(Error::Unavailable("external occurrence"))?;
        let node = owner.node;
        let segment =
            graph.node(node).and_then(|n| n.segment).ok_or(Error::Unavailable("no segment"))?;
        let (_, default_provenance) = self.origins(node).ok_or(Error::Need(Need::Default(node)))?;
        let expected = RerunIdentity { segment, default_provenance };
        let elements = ordinal..ordinal.checked_add(1).ok_or(BAD)?;
        // Replay is one bounded evaluator run against the same I-01 host.
        consume(work, input.record.evaluation_steps())?;
        let _job = budget.reserve(Class::Scratch, input.config.limits.effective().memory_bytes)?;
        let answer = input
            .record
            .replay_interval(
                input.host,
                input.config,
                input.options,
                TraceRequest { node, cold, elements, expected },
            )
            .map_err(|_| Error::Unavailable("cannot verify replay"))?;
        let bytes = answer.encode()?;
        let lease = budget.reserve(Class::Pinned, bytes.len() as u64)?;
        self.complete = Some((owner, ordinal, lease, bytes));
        Ok(())
    }
}
