//! Build a physical recording directly from validated GDS element intervals.
use super::*;
use crate::planner::{CellInfo, Chunk, Stats, placed, real8_f64, union};
use laylark_gds::{
    reader::{
        self, DEFAULT_WINDOW_BYTES, Input, LARGE_WINDOW_BYTES, RawReader, ReadLimits, StructureInfo,
    },
    record::RecordKind as K,
};
use laylark_record::{
    Bounds, RecordError, SegmentBuilder, SegmentScratch, Transform,
    graph::{
        ArrayReference, ExternalStructure, GraphBuilder, NodeDraft, PlacementElements,
        PlacementOrigin, PlacementTransform, Residency,
    },
    sidecar::{
        self, Block, BlockKind, CompanionIndex, CompanionLocation, ContentIndex, ExportId,
        GdsStructure, Header, IdentityMap, LogicalValue, PackedBlob, Sidecar,
    },
};
use laylark_view::traverse::Orientation;
use std::{
    cell::Cell,
    cmp::Reverse,
    collections::BTreeSet,
    sync::{Condvar, Mutex},
    time::Duration,
};

type Build<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(super) const LIMITS: ReadLimits = ReadLimits {
    max_bytes: 16 << 30,
    max_records: u64::MAX,
    max_structures: 1_000_000,
    max_record_bytes: u16::MAX,
    max_reference_depth: 512,
};

use super::file::{Counting, DirectSeqReader, LocalReader};
use laylark_evidence::Md5Digest;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
pub(super) static LAST_PEAK_PLACEMENT_BYTES: AtomicU64 = AtomicU64::new(0);

fn is_interrupted(mut err: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if let Some(io) = err.downcast_ref::<io::Error>()
            && io.kind() == io::ErrorKind::Interrupted
        {
            return true;
        }
        match err.source() {
            Some(next) => err = next,
            None => return false,
        }
    }
}

fn first_priority_error(
    monitor: &Monitor<'_>,
    errors: Vec<Box<dyn std::error::Error + Send + Sync>>,
) -> Box<dyn std::error::Error + Send + Sync> {
    if monitor.cancelled() {
        return Box::new(io::Error::new(io::ErrorKind::Interrupted, "open cancelled"));
    }
    let mut fallback = None;
    for err in errors {
        if !is_interrupted(err.as_ref()) {
            return err;
        }
        if fallback.is_none() {
            fallback = Some(err);
        }
    }
    fallback.unwrap_or_else(|| Box::new(io::Error::other("parallel build failed")))
}

/// Sound upper bound on the number of SREF/AREF elements a validated GDS structure can contain.
/// Every SREF requires at least SREF(4) + SNAME(>=6) + XY(>=12) + ENDEL(4) = 26 bytes;
/// dividing by 24 gives a conservative margin, and leaf structures with zero references yield 0.
fn max_possible_refs(s: &StructureInfo) -> usize {
    if s.references.is_empty() {
        return 0;
    }
    usize::try_from((s.range.end - s.range.start) / 24).unwrap_or(usize::MAX)
}

fn raw_edge_cap(is_root: bool, allowance: usize, root_reserve: usize, large: bool) -> usize {
    if is_root {
        root_reserve.max(allowance.min(50_000))
    } else {
        allowance.min(if large { 128 } else { 50_000 })
    }
}

fn max_single_task_worst_bytes(
    allowance: usize,
    root_reserve: usize,
    max_in_flight_edges: usize,
    placement_bytes: u64,
) -> u64 {
    let cap = root_reserve.max(allowance.min(50_000)).min(max_in_flight_edges);
    (cap as u64).saturating_mul(placement_bytes)
}

const WAVEFRONT_PREFER_BUFFERED: usize = 256;
const MAX_OUT_OF_ORDER_BUFFERED: usize = 512;
const MAX_COMMIT_BATCH: usize = 64;

struct FailOnPanic<'a> {
    monitor: &'a Monitor<'a>,
    armed: bool,
}

impl<'a> FailOnPanic<'a> {
    fn new(monitor: &'a Monitor<'a>) -> Self {
        Self { monitor, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for FailOnPanic<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.monitor.fail();
        }
    }
}

struct AbortSchedOnPanic<'a> {
    monitor: &'a Monitor<'a>,
    sched: &'a Scheduler<'a>,
    msg: &'static str,
    armed: bool,
}

impl<'a> AbortSchedOnPanic<'a> {
    fn new(monitor: &'a Monitor<'a>, sched: &'a Scheduler<'a>, msg: &'static str) -> Self {
        Self { monitor, sched, msg, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AbortSchedOnPanic<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.monitor.fail();
            self.sched.abort(Some(self.msg.into()));
        }
    }
}

struct IndexingGuard<'a>(&'a FileSource);

impl<'a> IndexingGuard<'a> {
    fn new(file: &'a FileSource, at: u64) -> Self {
        file.indexing(Some(at));
        Self(file)
    }
}

impl Drop for IndexingGuard<'_> {
    fn drop(&mut self) {
        self.0.indexing(None);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskState {
    Pending,
    Dispatched,
    Done,
    Committed,
}

struct SchedulerState {
    states: Vec<TaskState>,
    results: Vec<Option<Scanned>>,
    first_undispatched: usize,
    size_cursor: usize,
    next_commit: usize,
    buffered_results: usize,
    allowance: usize,
    root_reserve: usize,
    inflight_reserved_bytes: u64,
    pending_actual_bytes: u64,
    aborted: bool,
    errors: Vec<Box<dyn std::error::Error + Send + Sync>>,
}

struct Scheduler<'a> {
    structures: &'a [StructureInfo],
    order: &'a [(usize, usize)],
    is_root: &'a [bool],
    by_size: &'a [usize],
    large: bool,
    budget_cap_bytes: u64,
    max_in_flight_edges: usize,
    placement_bytes: u64,
    mutex: Mutex<SchedulerState>,
    cvar: Condvar,
}

impl<'a> Scheduler<'a> {
    #[expect(clippy::too_many_arguments, reason = "internal cold-open work scheduler")]
    fn new(
        structures: &'a [StructureInfo],
        order: &'a [(usize, usize)],
        is_root: &'a [bool],
        by_size: &'a [usize],
        large: bool,
        allowance: usize,
        root_reserve: usize,
        budget_cap_bytes: u64,
        max_in_flight_edges: usize,
        placement_bytes: u64,
    ) -> Self {
        let n = order.len();
        Self {
            structures,
            order,
            is_root,
            by_size,
            large,
            budget_cap_bytes,
            max_in_flight_edges,
            placement_bytes,
            mutex: Mutex::new(SchedulerState {
                states: vec![TaskState::Pending; n],
                results: (0..n).map(|_| None).collect(),
                first_undispatched: 0,
                size_cursor: 0,
                next_commit: 0,
                buffered_results: 0,
                allowance,
                root_reserve,
                inflight_reserved_bytes: 0,
                pending_actual_bytes: 0,
                aborted: false,
                errors: Vec::new(),
            }),
            cvar: Condvar::new(),
        }
    }

    fn task_cap_and_worst(&self, st: &SchedulerState, id: usize) -> (usize, u64) {
        let s = &self.structures[self.order[id].0];
        let raw_cap = raw_edge_cap(self.is_root[id], st.allowance, st.root_reserve, self.large);
        let cap = raw_cap.min(self.max_in_flight_edges).min(max_possible_refs(s));
        let worst = (cap as u64).saturating_mul(self.placement_bytes);
        (cap, worst)
    }

    fn try_pick(&self, st: &mut SchedulerState) -> Option<(usize, usize, u64)> {
        let n = self.order.len();
        while st.first_undispatched < n && st.states[st.first_undispatched] != TaskState::Pending {
            st.first_undispatched += 1;
        }
        if st.first_undispatched >= n {
            return None;
        }
        while st.size_cursor < n && st.states[self.by_size[st.size_cursor]] != TaskState::Pending {
            st.size_cursor += 1;
        }

        let live_reserved = st.pending_actual_bytes.saturating_add(st.inflight_reserved_bytes);
        let max_single_worst = max_single_task_worst_bytes(
            st.allowance,
            st.root_reserve,
            self.max_in_flight_edges,
            self.placement_bytes,
        );

        // Keep DFS commits streaming smoothly when buffered results or memory grow:
        // prioritize the contiguous wavefront head once memory passes 50% cap or
        // `WAVEFRONT_PREFER_BUFFERED` out-of-order results are waiting to commit.
        // Once `MAX_OUT_OF_ORDER_BUFFERED` is reached, apply hard backpressure so even
        // zero-ref leaf cells (`worst == 0`) stop accumulating `Segment`/`ChunkDraft`s
        // while `next_commit` or the overlapped digest finishes; only `next_commit` itself
        // (when still `Pending`) may advance.
        let hard_buffered_cap = st.buffered_results >= MAX_OUT_OF_ORDER_BUFFERED;
        if hard_buffered_cap {
            if st.first_undispatched == st.next_commit {
                let id = st.next_commit;
                let (cap, worst) = self.task_cap_and_worst(st, id);
                if live_reserved.saturating_add(worst) <= self.budget_cap_bytes {
                    st.states[id] = TaskState::Dispatched;
                    st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_add(worst);
                    st.first_undispatched += 1;
                    return Some((id, cap, worst));
                }
            }
            return None;
        }

        let prefer_wavefront = st.buffered_results >= WAVEFRONT_PREFER_BUFFERED
            || live_reserved.saturating_mul(2) >= self.budget_cap_bytes;

        if prefer_wavefront {
            let id = st.first_undispatched;
            let (cap, worst) = self.task_cap_and_worst(st, id);
            if live_reserved.saturating_add(worst) <= self.budget_cap_bytes {
                st.states[id] = TaskState::Dispatched;
                st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_add(worst);
                st.first_undispatched += 1;
                return Some((id, cap, worst));
            }
        }

        // Longest-tail-first speculative dispatch guarded by Banker's Algorithm headroom:
        // reserve `max_single_worst` so `first_undispatched` can ALWAYS run once active
        // workers finish, making deadlock mathematically impossible. Zero-ref leaf structures
        // (`worst == 0`) consume no placement budget and may always start immediately
        // (while bounded by `MAX_OUT_OF_ORDER_BUFFERED` above).
        if st.size_cursor < n {
            let id = self.by_size[st.size_cursor];
            let (cap, worst) = self.task_cap_and_worst(st, id);
            let reserve =
                if id == st.first_undispatched || worst == 0 { 0 } else { max_single_worst };
            if live_reserved.saturating_add(worst).saturating_add(reserve) <= self.budget_cap_bytes
            {
                st.states[id] = TaskState::Dispatched;
                st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_add(worst);
                st.size_cursor += 1;
                if id == st.first_undispatched {
                    st.first_undispatched += 1;
                }
                return Some((id, cap, worst));
            }
        }

        // Fallback to contiguous wavefront head (`reserve = 0`).
        let id = st.first_undispatched;
        let (cap, worst) = self.task_cap_and_worst(st, id);
        if live_reserved.saturating_add(worst) <= self.budget_cap_bytes {
            st.states[id] = TaskState::Dispatched;
            st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_add(worst);
            st.first_undispatched += 1;
            return Some((id, cap, worst));
        }

        None
    }

    fn next_task(&self, monitor: &Monitor<'_>) -> Option<(usize, usize, u64)> {
        let mut st = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.aborted || monitor.check().is_err() {
                return None;
            }
            if let Some(task) = self.try_pick(&mut st) {
                return Some(task);
            }
            if st.first_undispatched >= self.order.len() {
                return None;
            }
            let (guard, _) = self
                .cvar
                .wait_timeout(st, Duration::from_millis(5))
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
        }
    }

    fn finish_task(&self, id: usize, worst: u64, scanned: Scanned) {
        let mut st = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_sub(worst);
        st.pending_actual_bytes = st.pending_actual_bytes.saturating_add(scanned.tracked_bytes);
        st.results[id] = Some(scanned);
        st.states[id] = TaskState::Done;
        st.buffered_results += 1;
        self.cvar.notify_all();
    }

    fn fail_task(&self, worst: u64, err: Box<dyn std::error::Error + Send + Sync>) {
        let mut st = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_sub(worst);
        st.aborted = true;
        st.errors.push(err);
        self.cvar.notify_all();
    }

    fn abort(&self, err: Option<Box<dyn std::error::Error + Send + Sync>>) {
        let mut st = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.aborted = true;
        if let Some(e) = err {
            st.errors.push(e);
        }
        self.cvar.notify_all();
    }

    fn take_ready_batch(
        &self,
        monitor: &Monitor<'_>,
        out: &mut Vec<(usize, Scanned)>,
    ) -> Build<bool> {
        let mut st = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.aborted {
                let errs = std::mem::take(&mut st.errors);
                return Err(first_priority_error(monitor, errs));
            }
            if let Err(e) = monitor.check() {
                st.aborted = true;
                self.cvar.notify_all();
                let mut errs = std::mem::take(&mut st.errors);
                errs.push(Box::new(e));
                return Err(first_priority_error(monitor, errs));
            }
            if st.next_commit >= self.order.len() {
                return Ok(false);
            }
            if st.results[st.next_commit].is_some() {
                while st.next_commit < self.order.len() && out.len() < MAX_COMMIT_BATCH {
                    let id = st.next_commit;
                    let Some(row) = st.results[id].take() else {
                        break;
                    };
                    st.states[id] = TaskState::Committed;
                    st.buffered_results = st.buffered_results.saturating_sub(1);
                    st.next_commit += 1;
                    out.push((id, row));
                }
                return Ok(true);
            }
            let (guard, _) = self
                .cvar
                .wait_timeout(st, Duration::from_millis(5))
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
        }
    }

    fn release_committed(&self, freed_bytes: u64, allowance: usize, root_reserve: usize) {
        let mut st = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.pending_actual_bytes = st.pending_actual_bytes.saturating_sub(freed_bytes);
        st.allowance = allowance;
        st.root_reserve = root_reserve;
        self.cvar.notify_all();
    }
}

struct CommitCtx<'a> {
    md5: [u8; 16],
    large: bool,
    max_in_flight_edges: usize,
    allowance: usize,
    root_reserve: usize,
    stats: Stats,
    cells: Vec<CellInfo>,
    nodes: BTreeMap<&'a [u8], (u32, Extent)>,
    builder: GraphBuilder,
    pack: Pack,
    segments: BTreeMap<Hash, Segment>,
}

impl<'a> CommitCtx<'a> {
    fn new(md5: [u8; 16], large: bool, max_in_flight_edges: usize) -> Self {
        Self {
            md5,
            large,
            max_in_flight_edges,
            allowance: if large { 90_000 } else { 160_000 },
            root_reserve: 8000,
            stats: Stats::default(),
            cells: vec![CellInfo::default()],
            nodes: BTreeMap::new(),
            builder: GraphBuilder::default(),
            pack: Pack::default(),
            segments: BTreeMap::new(),
        }
    }

    fn commit(
        &mut self,
        s: &'a StructureInfo,
        is_root: bool,
        row: Scanned,
        live_in_flight: &AtomicU64,
    ) -> Build<u64> {
        let cap = raw_edge_cap(is_root, self.allowance, self.root_reserve, self.large)
            .min(self.max_in_flight_edges);
        let Scanned {
            segment,
            pages,
            page_spans,
            counts,
            strclass,
            mut edges,
            chunks: chunks_draft,
            multiplicity,
            stats: st,
            own_max_text_mag_um,
            own_has_default_text,
            own_has_abs_mag_text,
            tracked_bytes,
        } = row;
        let chunks: Vec<Chunk> = if !edges.is_empty() {
            for edge in &mut edges {
                let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                    live_in_flight.fetch_sub(tracked_bytes, Ordering::Relaxed);
                    return Err("invalid GDS reference".into());
                };
                let bounds = self.cells[edge.child as usize].extent;
                edge.extent = placed(bounds, origin, transform, array).unwrap_or(Extent::Unknown);
            }
            if edges.len() > cap {
                let mut resolved = Vec::with_capacity(chunks_draft.len());
                let mut offset = 0usize;
                for mut draft in chunks_draft {
                    let slice = &edges[offset..offset + draft.chunk.count];
                    offset += draft.chunk.count;
                    for edge in slice {
                        draft.chunk.extent = union(draft.chunk.extent, edge.extent);
                        match edge.extent {
                            Extent::Known(b) => {
                                let size =
                                    b.min[0].abs_diff(b.max[0]).max(b.min[1].abs_diff(b.max[1]));
                                draft.chunk.max_span = draft.chunk.max_span.max(size);
                            }
                            Extent::Empty => (),
                            Extent::Unknown => draft.chunk.max_span = u64::MAX,
                        }
                    }
                    resolved.push(draft.chunk);
                }
                debug_assert_eq!(offset, edges.len());
                edges.clear();
                resolved
            } else {
                Vec::new()
            }
        } else {
            chunks_draft.into_iter().map(|draft| resolve_chunk_draft(draft, &self.cells)).collect()
        };
        self.stats.non_d4 += st.non_d4;
        self.stats.max_array = self.stats.max_array.max(st.max_array);
        self.stats.large_arrays += st.large_arrays;
        self.stats.fractional += st.fractional;
        if is_root {
            self.root_reserve = self.root_reserve.saturating_sub(edges.len());
        }
        self.allowance = self.allowance.saturating_sub(edges.len());
        let hash = segment.hash();
        let mut info = CellInfo::local(&segment);
        info.set_own_counts(counts, true);
        info.set_own_text_heights(own_max_text_mag_um, own_has_default_text, own_has_abs_mag_text);
        info.chunks = chunks;
        info.page_spans = page_spans;
        for (child_id, (times, max_mag, any_abs_mag)) in multiplicity {
            let child = &self.cells[child_id as usize];
            info.include(child, times);
            info.include_text_heights(child, max_mag, any_abs_mag);
        }
        if !edges.is_empty() || !info.chunks.is_empty() {
            info.has_children = true;
        }
        if !info.chunks.is_empty() {
            for chunk in &info.chunks {
                for &child in &chunk.children {
                    info.disk_layers.extend(&self.cells[child as usize].layers);
                }
            }
        }
        let mut extent = info.own;
        for chunk in &info.chunks {
            extent = union(extent, chunk.extent);
        }
        let node = self.builder.add_node(NodeDraft {
            external: Some(ExternalStructure {
                md5: self.md5,
                original_name: s.name.to_vec(),
                strclass,
            }),
            name: s.name.to_vec(),
            segment: Some(hash),
            counts,
            local_extent: extent,
            local_layers: info.layers.iter().copied().collect(),
            residency: [
                Residency::Resident,
                Residency::Absent,
                Residency::Absent,
                Residency::Absent,
            ],
            ..Default::default()
        })?;
        for edge in edges {
            extent = union(extent, edge.extent);
            self.builder.place(node, edge)?;
        }
        live_in_flight.fetch_sub(tracked_bytes, Ordering::Relaxed);
        info.safe &= extent != Extent::Unknown;
        info.extent = extent;
        debug_assert_eq!(node as usize, self.cells.len());
        self.cells.push(info);
        self.nodes.insert(s.name.as_ref(), (node, extent));
        self.pack
            .index
            .structures
            .insert(node, GdsStructure { segment: hash, bgnstr: s.range.start, pages });
        if let std::collections::btree_map::Entry::Vacant(slot) = self.segments.entry(hash) {
            self.pack.put(hash, &segment.encode_header()?)?;
            slot.insert(segment);
        }
        Ok(tracked_bytes)
    }
}

pub(super) fn record(
    budget: &Budget<'_>,
    gds: FileSource,
    monitor: &Monitor<'_>,
) -> Build<(PreparedData, Num, Md5Digest, Hash)> {
    monitor.stage(OpenStage::Digesting, 0, false)?;
    let index_window =
        usize::try_from(gds.stamp.0.clamp(DEFAULT_WINDOW_BYTES as u64, LARGE_WINDOW_BYTES as u64))
            .unwrap_or(LARGE_WINDOW_BYTES);
    let indexer = || -> Build<_> {
        monitor.stage(OpenStage::Indexing, 0, false)?;
        let res = reader::index_library_with_window(
            Input::Source(&Counting { file: &gds, monitor }),
            LIMITS,
            monitor.options.read_policy,
            index_window,
        )
        .map(|(index, _)| index);
        if res.is_err() {
            monitor.fail();
        }
        Ok(res?)
    };

    let large = gds.stamp.0 > 512 << 20;
    let placement_bytes = std::mem::size_of::<Placement>() as u64;
    // Cap simultaneous in-flight Placement scratch allocations strictly within budget / 4.
    let budget_cap_bytes = budget.usage().limit / 4;
    let max_in_flight_edges =
        usize::try_from(budget_cap_bytes / placement_bytes).unwrap_or(usize::MAX);
    let scan_window =
        usize::try_from((budget.usage().limit / 32).clamp(DEFAULT_WINDOW_BYTES as u64, 1 << 20))
            .unwrap_or(DEFAULT_WINDOW_BYTES);

    let live_in_flight = AtomicU64::new(0);
    let peak_placement_bytes = AtomicU64::new(0);

    let (ctx, dbu, digest, base, roots_names) = if monitor.workers() == 1 {
        let (digest, base) = gds.digests(monitor)?;
        let index = indexer()?;
        let (_, dbu) = index.units.identified_values()?;
        let structures = &index.structures;
        if structures.is_empty() {
            return Err("GDS library contains no structures".into());
        }
        let targets: BTreeSet<_> =
            structures.iter().flat_map(|s| s.references.iter().map(|r| r.name.as_ref())).collect();
        let roots: Vec<_> =
            structures.iter().filter(|s| !targets.contains(s.name.as_ref())).collect();
        let order = validate_all_references(structures, &roots, LIMITS)?;
        let mut name_to_id: BTreeMap<&[u8], u32> = BTreeMap::new();
        for (id, &(s_idx, _)) in order.iter().enumerate() {
            name_to_id.insert(structures[s_idx].name.as_ref(), u32::try_from(id + 1)?);
        }
        monitor.stage(OpenStage::Scanning, structures.len(), false)?;
        let mut ctx = CommitCtx::new(digest.bytes(), large, max_in_flight_edges);
        let local = LocalReader {
            file: &gds,
            cancel: monitor.options.cancel.as_deref(),
            abort: Some(monitor.abort_flag()),
        };
        let direct = DirectSeqReader {
            file: &gds,
            cancel: monitor.options.cancel.as_deref(),
            abort: Some(monitor.abort_flag()),
        };
        let mut scratch = ScanScratch::default();
        for (id, &(s_idx, _)) in order.iter().enumerate() {
            monitor.check()?;
            let s = &structures[s_idx];
            let is_root = !targets.contains(s.name.as_ref());
            let cap = raw_edge_cap(is_root, ctx.allowance, ctx.root_reserve, large)
                .min(max_in_flight_edges)
                .min(max_possible_refs(s));
            let row = scan(
                &local,
                &direct,
                s,
                &name_to_id,
                cap,
                scan_window,
                monitor,
                &live_in_flight,
                &peak_placement_bytes,
                &mut scratch,
            )
            .inspect_err(|_| monitor.fail())?;
            let _ = ctx.commit(s, is_root, row, &live_in_flight)?;
            let _ = id;
        }
        let roots_names: Vec<Vec<u8>> = roots.iter().map(|r| r.name.to_vec()).collect();
        let nodes_owned: BTreeMap<Vec<u8>, (u32, Extent)> =
            ctx.nodes.into_iter().map(|(k, v)| (k.to_vec(), v)).collect();
        (
            (ctx.builder, ctx.pack, ctx.segments, ctx.cells, ctx.stats, nodes_owned),
            dbu,
            digest,
            base,
            roots_names,
        )
    } else {
        std::thread::scope(|outer| -> Build<_> {
            let hash_handle = std::thread::Builder::new().spawn_scoped(outer, || {
                let mut panic_guard = FailOnPanic::new(monitor);
                let res = gds.digests(monitor);
                if res.is_err() {
                    monitor.fail();
                }
                panic_guard.disarm();
                res
            })?;
            let mut outer_panic_guard = FailOnPanic::new(monitor);
            let finish_err_before_scan =
                |err: Box<dyn std::error::Error + Send + Sync>,
                 handle: std::thread::ScopedJoinHandle<
                    '_,
                    io::Result<(laylark_evidence::Md5Digest, Hash)>,
                >,
                 guard: &mut FailOnPanic<'_>| {
                    monitor.fail();
                    let mut errs = vec![err];
                    match handle.join() {
                        Ok(Ok(_)) => {}
                        Ok(Err(he)) => errs.push(Box::new(he)),
                        Err(_) => errs.push("digest thread failed".into()),
                    }
                    guard.disarm();
                    first_priority_error(monitor, errs)
                };
            let index = match indexer() {
                Ok(idx) => idx,
                Err(e) => {
                    return Err(finish_err_before_scan(e, hash_handle, &mut outer_panic_guard));
                }
            };
            let (_, dbu) = match index.units.identified_values() {
                Ok(v) => v,
                Err(e) => {
                    return Err(finish_err_before_scan(
                        Box::new(e),
                        hash_handle,
                        &mut outer_panic_guard,
                    ));
                }
            };
            let structures = &index.structures;
            if structures.is_empty() {
                return Err(finish_err_before_scan(
                    "GDS library contains no structures".into(),
                    hash_handle,
                    &mut outer_panic_guard,
                ));
            }
            let targets: BTreeSet<_> = structures
                .iter()
                .flat_map(|s| s.references.iter().map(|r| r.name.as_ref()))
                .collect();
            let roots: Vec<_> =
                structures.iter().filter(|s| !targets.contains(s.name.as_ref())).collect();
            let order = match validate_all_references(structures, &roots, LIMITS) {
                Ok(o) => o,
                Err(e) => {
                    return Err(finish_err_before_scan(e, hash_handle, &mut outer_panic_guard));
                }
            };
            let mut name_to_id: BTreeMap<&[u8], u32> = BTreeMap::new();
            let mut is_root = Vec::with_capacity(order.len());
            for (id, &(s_idx, _)) in order.iter().enumerate() {
                let name = structures[s_idx].name.as_ref();
                let node_id = match u32::try_from(id + 1) {
                    Ok(v) => v,
                    Err(e) => {
                        return Err(finish_err_before_scan(
                            Box::new(e),
                            hash_handle,
                            &mut outer_panic_guard,
                        ));
                    }
                };
                name_to_id.insert(name, node_id);
                is_root.push(!targets.contains(name));
            }
            // Start giant long-tail structures first; small (< 64 KiB) structures stay in
            // file offset order for sequential I/O locality.
            let mut by_size: Vec<usize> = (0..order.len()).collect();
            by_size.sort_unstable_by_key(|&id| {
                let r = structures[order[id].0].range;
                (Reverse((r.end - r.start) >> 16), r.start)
            });

            if let Err(e) = monitor.stage(OpenStage::Scanning, structures.len(), false) {
                return Err(finish_err_before_scan(
                    Box::new(e),
                    hash_handle,
                    &mut outer_panic_guard,
                ));
            }
            let init_allowance = if large { 90_000 } else { 160_000 };
            let init_root_reserve = 8000usize;
            let sched = Scheduler::new(
                structures,
                &order,
                &is_root,
                &by_size,
                large,
                init_allowance,
                init_root_reserve,
                budget_cap_bytes,
                max_in_flight_edges,
                placement_bytes,
            );
            let worker_count = monitor.workers().min(order.len());
            let (ctx_tuple, digest, base) = std::thread::scope(|inner| -> Build<_> {
                let mut main_panic_guard =
                    AbortSchedOnPanic::new(monitor, &sched, "coordinator panicked");
                let mut handles = Vec::with_capacity(worker_count);
                for _ in 0..worker_count {
                    match std::thread::Builder::new().spawn_scoped(inner, || {
                        let mut worker_panic_guard =
                            AbortSchedOnPanic::new(monitor, &sched, "scan worker panicked");
                        let local = LocalReader {
                            file: &gds,
                            cancel: monitor.options.cancel.as_deref(),
                            abort: Some(monitor.abort_flag()),
                        };
                        let direct = DirectSeqReader {
                            file: &gds,
                            cancel: monitor.options.cancel.as_deref(),
                            abort: Some(monitor.abort_flag()),
                        };
                        let mut scratch = ScanScratch::default();
                        while let Some((id, cap, worst)) = sched.next_task(monitor) {
                            let s = &structures[order[id].0];
                            match scan(
                                &local,
                                &direct,
                                s,
                                &name_to_id,
                                cap,
                                scan_window,
                                monitor,
                                &live_in_flight,
                                &peak_placement_bytes,
                                &mut scratch,
                            ) {
                                Ok(row) => sched.finish_task(id, worst, row),
                                Err(e) => {
                                    monitor.fail();
                                    sched.fail_task(worst, e);
                                    break;
                                }
                            }
                        }
                        worker_panic_guard.disarm();
                    }) {
                        Ok(h) => handles.push(h),
                        Err(e) => {
                            monitor.fail();
                            sched.abort(Some(Box::new(e)));
                            break;
                        }
                    }
                }

                // Join the overlapped digest thread while workers are already scanning structures.
                let digest_res = match hash_handle.join() {
                    Ok(Ok(pair)) => Ok(pair),
                    Ok(Err(e)) => Err(Box::<dyn std::error::Error + Send + Sync>::from(e)),
                    Err(_) => Err("digest thread failed".into()),
                };
                outer_panic_guard.disarm();
                let (digest, base) = match digest_res {
                    Ok(pair) => pair,
                    Err(e) => {
                        monitor.fail();
                        sched.abort(Some(e));
                        for h in handles {
                            let _ = h.join();
                        }
                        main_panic_guard.disarm();
                        let errs = std::mem::take(
                            &mut sched.mutex.lock().unwrap_or_else(|e| e.into_inner()).errors,
                        );
                        return Err(first_priority_error(monitor, errs));
                    }
                };

                let mut ctx = CommitCtx::new(digest.bytes(), large, max_in_flight_edges);
                let mut ready_batch: Vec<(usize, Scanned)> = Vec::with_capacity(MAX_COMMIT_BATCH);
                let mut commit_err: Option<Box<dyn std::error::Error + Send + Sync>> = None;
                loop {
                    ready_batch.clear();
                    match sched.take_ready_batch(monitor, &mut ready_batch) {
                        Ok(false) => break,
                        Ok(true) => {
                            let mut freed_total = 0u64;
                            for (id, row) in ready_batch.drain(..) {
                                if let Err(e) = monitor.check() {
                                    monitor.fail();
                                    sched.abort(Some(Box::new(e)));
                                    commit_err = Some("commit cancelled".into());
                                    break;
                                }
                                let s = &structures[order[id].0];
                                match ctx.commit(s, is_root[id], row, &live_in_flight) {
                                    Ok(freed) => freed_total = freed_total.saturating_add(freed),
                                    Err(e) => {
                                        monitor.fail();
                                        sched.abort(Some(e));
                                        commit_err = Some("commit failed".into());
                                        break;
                                    }
                                }
                            }
                            if commit_err.is_some() {
                                break;
                            }
                            sched.release_committed(freed_total, ctx.allowance, ctx.root_reserve);
                        }
                        Err(e) => {
                            monitor.fail();
                            sched.abort(Some(e));
                            commit_err = Some("scheduler aborted".into());
                            break;
                        }
                    }
                }

                let mut panic_errs: Vec<Box<dyn std::error::Error + Send + Sync>> = Vec::new();
                for h in handles {
                    if h.join().is_err() {
                        monitor.fail();
                        panic_errs.push("scan worker failed".into());
                    }
                }
                main_panic_guard.disarm();
                let mut errs = std::mem::take(
                    &mut sched.mutex.lock().unwrap_or_else(|e| e.into_inner()).errors,
                );
                errs.extend(panic_errs);
                if commit_err.is_some() || !errs.is_empty() {
                    return Err(first_priority_error(monitor, errs));
                }

                let nodes_owned: BTreeMap<Vec<u8>, (u32, Extent)> =
                    ctx.nodes.into_iter().map(|(k, v)| (k.to_vec(), v)).collect();
                Ok((
                    (ctx.builder, ctx.pack, ctx.segments, ctx.cells, ctx.stats, nodes_owned),
                    digest,
                    base,
                ))
            })?;
            let roots_names: Vec<Vec<u8>> = roots.iter().map(|r| r.name.to_vec()).collect();
            Ok((ctx_tuple, dbu, digest, base, roots_names))
        })?
    };

    let (mut builder, pack, segments, cells, stats, names) = ctx;
    let md5 = digest.bytes();
    #[cfg(test)]
    LAST_PEAK_PLACEMENT_BYTES
        .store(peak_placement_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
    monitor.stage(OpenStage::BuildingGraph, names.len(), false)?;
    for root_name in &roots_names {
        builder.commit_root(names[root_name].0)?;
    }
    monitor.check()?;
    let (graph, payloads) = builder.finish()?;
    let header = Header {
        gds_md5: md5,
        gds_length: gds.stamp.0,
        dbu: Some(dbu.clone()),
        dbu_um: Some(dbu.clone()),
        grid: Some(dbu.clone()),
        ..Default::default()
    };
    let (bytes, index, skeleton) = pack.encode(&header, &graph, &payloads)?;
    let _pin_check = budget
        .reserve(Class::Pinned, bytes.len() as u64)
        .map_err(|_| "GDS sidecar exceeds memory budget")?;
    Ok((
        PreparedData {
            file: gds,
            graph,
            payloads,
            segments,
            bytes,
            index,
            decoded_charge: None,
            skeleton,
            cells,
            names,
            stats,
        },
        dbu,
        digest,
        base,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ChunkTransformKey {
    D4([i8; 4]),
    D4AbsAngle,
    NonD4(Option<[u8; 8]>),
}

#[derive(Clone, Copy, Debug)]
struct ChunkGroup {
    min_shift: [i64; 2],
    max_shift: [i64; 2],
    max_spread: [u64; 2],
}

#[derive(Default)]
struct ChunkDraft {
    chunk: Chunk,
    groups: BTreeMap<(u32, ChunkTransformKey), ChunkGroup>,
}

impl ChunkDraft {
    fn record_ref(
        &mut self,
        child: u32,
        origin: [i32; 2],
        t: Transform,
        array: Option<ArrayReference>,
    ) {
        let key = match Orientation::default().child(t) {
            Ok(linear) if t.flags & 2 == 0 => ChunkTransformKey::D4(linear.matrix()),
            Ok(_) => ChunkTransformKey::D4AbsAngle,
            Err(_) => ChunkTransformKey::NonD4(t.mag),
        };
        let mut min_delta = [0i64; 2];
        let mut max_delta = [0i64; 2];
        if let Some(array) = array {
            for i in 0..2 {
                for (p, n) in [(array.points[1], array.columns), (array.points[2], array.rows)] {
                    let span = i64::from(p[i]) - i64::from(origin[i]);
                    let delta = span - span / i64::from(n);
                    min_delta[i] += delta.min(0);
                    max_delta[i] += delta.max(0);
                }
            }
        }
        let shift_min = [i64::from(origin[0]) + min_delta[0], i64::from(origin[1]) + min_delta[1]];
        let shift_max = [i64::from(origin[0]) + max_delta[0], i64::from(origin[1]) + max_delta[1]];
        let spread = [max_delta[0].abs_diff(min_delta[0]), max_delta[1].abs_diff(min_delta[1])];
        self.groups
            .entry((child, key))
            .and_modify(|g| {
                for i in 0..2 {
                    g.min_shift[i] = g.min_shift[i].min(shift_min[i]);
                    g.max_shift[i] = g.max_shift[i].max(shift_max[i]);
                    g.max_spread[i] = g.max_spread[i].max(spread[i]);
                }
            })
            .or_insert(ChunkGroup {
                min_shift: shift_min,
                max_shift: shift_max,
                max_spread: spread,
            });
    }
}

fn local_transformed_box(b: Bounds, key: ChunkTransformKey) -> Option<([i128; 2], [i128; 2])> {
    match key {
        ChunkTransformKey::D4([a, bb, c, d]) => {
            let p0 = [
                i128::from(a) * i128::from(b.min[0]) + i128::from(bb) * i128::from(b.min[1]),
                i128::from(c) * i128::from(b.min[0]) + i128::from(d) * i128::from(b.min[1]),
            ];
            let p1 = [
                i128::from(a) * i128::from(b.max[0]) + i128::from(bb) * i128::from(b.max[1]),
                i128::from(c) * i128::from(b.max[0]) + i128::from(d) * i128::from(b.max[1]),
            ];
            Some(([p0[0].min(p1[0]), p0[1].min(p1[1])], [p0[0].max(p1[0]), p0[1].max(p1[1])]))
        }
        ChunkTransformKey::D4AbsAngle => {
            let m = [b.min[0], b.max[0], b.min[1], b.max[1]]
                .into_iter()
                .try_fold(0i64, |acc, v| Some(acc.max(v.checked_abs()?)))?;
            let m = i128::from(m);
            Some(([-m, -m], [m, m]))
        }
        ChunkTransformKey::NonD4(mag_bits) => {
            let mag = match mag_bits {
                Some(raw) => laylark_gds::real8::Real8::from_bytes_with_policy(
                    raw,
                    laylark_gds::ReadPolicy::TapeoutCompat,
                )
                .ok()?
                .to_num()
                .ok()?
                .max(Num::ONE),
                None => Num::ONE,
            };
            let radius = |i: usize| Some(b.min[i].checked_abs()?.max(b.max[i].checked_abs()?));
            let r = (&Num::from(radius(0)?.checked_add(radius(1)?)?) * &mag).ceil().to_i64()?;
            let r = i128::from(r);
            Some(([-r, -r], [r, r]))
        }
    }
}

fn resolve_chunk_draft(mut draft: ChunkDraft, cells: &[CellInfo]) -> Chunk {
    for ((child, key), group) in draft.groups {
        match cells[child as usize].extent {
            Extent::Empty => {}
            Extent::Unknown => {
                draft.chunk.extent = Extent::Unknown;
                draft.chunk.max_span = u64::MAX;
            }
            Extent::Known(b) => {
                if let Some((local_min, local_max)) = local_transformed_box(b, key)
                    && let (Ok(min0), Ok(min1), Ok(max0), Ok(max1)) = (
                        i64::try_from(local_min[0] + i128::from(group.min_shift[0])),
                        i64::try_from(local_min[1] + i128::from(group.min_shift[1])),
                        i64::try_from(local_max[0] + i128::from(group.max_shift[0])),
                        i64::try_from(local_max[1] + i128::from(group.max_shift[1])),
                    )
                {
                    let bounds = Bounds { min: [min0, min1], max: [max0, max1] };
                    draft.chunk.extent = union(draft.chunk.extent, Extent::Known(bounds));
                    let span0 = u64::try_from(local_max[0] - local_min[0])
                        .unwrap_or(u64::MAX)
                        .saturating_add(group.max_spread[0]);
                    let span1 = u64::try_from(local_max[1] - local_min[1])
                        .unwrap_or(u64::MAX)
                        .saturating_add(group.max_spread[1]);
                    draft.chunk.max_span = draft.chunk.max_span.max(span0.max(span1));
                } else {
                    draft.chunk.extent = Extent::Unknown;
                    draft.chunk.max_span = u64::MAX;
                }
            }
        }
    }
    draft.chunk
}

struct Scanned {
    stats: Stats,
    segment: Segment,
    pages: Vec<Range<u64>>,
    page_spans: Vec<u64>,
    counts: [u64; 7],
    strclass: Option<u16>,
    edges: Vec<Placement>,
    chunks: Vec<ChunkDraft>,
    multiplicity: BTreeMap<u32, (u64, f64, bool)>,
    own_max_text_mag_um: f32,
    own_has_default_text: bool,
    own_has_abs_mag_text: bool,
    tracked_bytes: u64,
}

#[derive(Default)]
struct ScanScratch {
    segment: SegmentScratch,
    raw: Vec<u8>,
    events: Vec<(Hash, u64, u64)>,
    reader_buf: Vec<u8>,
    last: LastNameId,
}

#[derive(Default)]
struct LastNameId {
    name: Vec<u8>,
    value: Option<u32>,
}

#[derive(Default)]
struct ScanReference {
    child: Option<u32>,
    transform: Transform,
    points: [[i32; 2]; 3],
    dims: Option<(u16, u16)>,
}

impl ScanReference {
    fn field(
        &mut self,
        kind: Option<K>,
        b: &[u8],
        name_to_id: &BTreeMap<&[u8], u32>,
        last: &mut LastNameId,
    ) -> Build<()> {
        match kind {
            Some(K::ReferenceName) => {
                let name = b.strip_suffix(&[0]).unwrap_or(b);
                if last.name != name || last.value.is_none() {
                    last.name.clear();
                    last.name.extend_from_slice(name);
                    last.value = name_to_id.get(name).copied();
                }
                self.child = last.value;
            }
            Some(K::Transform) => self.transform.flags = u16::from_be_bytes(b.try_into()?),
            Some(K::Magnification) => self.transform.mag = Some(b.try_into()?),
            Some(K::Angle) => self.transform.angle = Some(b.try_into()?),
            Some(K::ColumnsRows) => {
                let &[a, b, c, d] = b else { return Err("invalid COLROW".into()) };
                self.dims = Some((u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])));
            }
            Some(K::Xy) => {
                for (coord, bytes) in self.points.iter_mut().flatten().zip(b.as_chunks::<4>().0) {
                    *coord = i32::from_be_bytes(*bytes);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn into_edge(self, element: u64) -> Build<Placement> {
        let child = self.child.ok_or("missing child structure")?;
        let origin = self.points[0];
        let array =
            self.dims.map(|(columns, rows)| ArrayReference { points: self.points, columns, rows });
        let transform = self.transform;
        Ok(Placement {
            child,
            elements: PlacementElements::Reference { element, page: 0 },
            transform: PlacementTransform::Gds { origin, transform, array },
            origin: PlacementOrigin::External,
            position: None,
            place_seq: None,
            extent: Extent::Empty,
        })
    }
}

struct TrackedBytesGuard<'a> {
    live: &'a AtomicU64,
    bytes: u64,
}

impl<'a> TrackedBytesGuard<'a> {
    fn new(live: &'a AtomicU64) -> Self {
        Self { live, bytes: 0 }
    }

    fn update(&mut self, edges: &Vec<Placement>, placement_bytes: u64, peak: &AtomicU64) {
        let now = (edges.capacity() as u64).saturating_mul(placement_bytes);
        if now > self.bytes {
            let delta = now - self.bytes;
            let total = self.live.fetch_add(delta, Ordering::Relaxed).saturating_add(delta);
            peak.fetch_max(total, Ordering::Relaxed);
            self.bytes = now;
        } else if now < self.bytes {
            let delta = self.bytes - now;
            self.live.fetch_sub(delta, Ordering::Relaxed);
            self.bytes = now;
        }
    }

    fn disarm(mut self) -> u64 {
        let out = self.bytes;
        self.bytes = 0;
        out
    }
}

impl Drop for TrackedBytesGuard<'_> {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.live.fetch_sub(self.bytes, Ordering::Relaxed);
        }
    }
}

/// Validate missing targets, reference cycles (including disconnected cycles),
/// and `limits.max_reference_depth` across the entire library in O(V + E).
fn validate_all_references(
    structures: &[StructureInfo],
    roots: &[&StructureInfo],
    limits: ReadLimits,
) -> Build<Vec<(usize, usize)>> {
    let mut order = Vec::with_capacity(structures.len());
    #[derive(Clone, Copy)]
    enum Visit {
        New,
        Active,
        Done(u64),
    }
    struct Frame {
        node: usize,
        next: usize,
        height: u64,
    }
    let lookup: BTreeMap<&[u8], usize> =
        structures.iter().enumerate().map(|(i, s)| (s.name.as_ref(), i)).collect();
    let mut visits = vec![Visit::New; structures.len()];
    let mut stack = Vec::<Frame>::new();
    let mut visit_from = |start: usize| -> Build<()> {
        if !matches!(visits[start], Visit::New) {
            return Ok(());
        }
        visits[start] = Visit::Active;
        stack.push(Frame { node: start, next: 0, height: 0 });
        while !stack.is_empty() {
            let depth = u64::try_from(stack.len()).unwrap_or(u64::MAX);
            let Some(frame) = stack.last_mut() else { break };
            let Some(reference) = structures[frame.node].references.get(frame.next) else {
                order.push((frame.node, usize::try_from(frame.height)?));
                visits[frame.node] = Visit::Done(frame.height);
                stack.pop();
                continue;
            };
            let &target = lookup
                .get(reference.name.as_ref())
                .ok_or("reference target is absent from the library")?;
            match visits[target] {
                Visit::Active => return Err("GDS reference cycle".into()),
                Visit::Done(height) => {
                    if depth
                        .checked_add(height)
                        .is_none_or(|value| value > limits.max_reference_depth)
                    {
                        return Err("GDS reference depth limit exceeded".into());
                    }
                    frame.height = frame.height.max(1 + height);
                    frame.next += 1;
                }
                Visit::New => {
                    if depth > limits.max_reference_depth {
                        return Err("GDS reference depth limit exceeded".into());
                    }
                    visits[target] = Visit::Active;
                    stack.push(Frame { node: target, next: 0, height: 0 });
                }
            }
        }
        Ok(())
    };
    for root in roots {
        if let Some(&idx) = lookup.get(root.name.as_ref()) {
            visit_from(idx)?;
        }
    }
    for idx in 0..structures.len() {
        visit_from(idx)?;
    }
    Ok(order)
}
#[expect(clippy::too_many_arguments, reason = "internal reusable-scratch scanner")]
fn scan(
    gds: &LocalReader<'_>,
    direct: &DirectSeqReader<'_>,
    s: &StructureInfo,
    name_to_id: &BTreeMap<&[u8], u32>,
    cap: usize,
    scan_window: usize,
    monitor: &Monitor<'_>,
    live_in_flight: &AtomicU64,
    peak_placement_bytes: &AtomicU64,
    scratch: &mut ScanScratch,
) -> Build<Scanned> {
    let placement_bytes = std::mem::size_of::<Placement>() as u64;
    let mut tracked = TrackedBytesGuard::new(live_in_flight);
    let mut stats = Stats::default();
    let mut progress = s.range.start;
    let struct_bytes = s.range.end.saturating_sub(s.range.start);
    let input = if struct_bytes > (1 << 20) { Input::Source(direct) } else { Input::Source(gds) };
    let window = if struct_bytes > (1 << 20) { scan_window } else { DEFAULT_WINDOW_BYTES };
    let mut reader = RawReader::with_buffer(
        input,
        s.range,
        LIMITS,
        std::mem::take(&mut scratch.reader_buf),
        window,
    );
    let raw = &mut scratch.raw;
    if raw.capacity() < 128 {
        raw.reserve(128 - raw.capacity());
    }
    let last = &mut scratch.last;
    let mut chunks = Vec::<ChunkDraft>::new();
    let mut multiplicity = BTreeMap::<u32, (u64, f64, bool)>::new();
    let mut own_max_text_mag_um = 0.0f32;
    let mut own_has_default_text = false;
    let mut own_has_abs_mag_text = false;
    // A push can seal the previous page before adding this element.
    // Retain one offset per page, never one per polygon.
    let cursor = Cell::new(0);
    let span = Cell::new(0u64);
    let events = &mut scratch.events;
    events.clear();
    let mut builder = SegmentBuilder::with_scratch(
        |h, _: &[u8]| {
            events.push((h, cursor.get(), span.replace(0)));
            Ok(())
        },
        std::mem::take(&mut scratch.segment),
    );
    let mut start = None;
    let mut counts = [0; 7];
    let mut strclass = None;
    let mut edges = Vec::new();
    let mut edges_active = cap > 0;
    let mut ordinal = 0;
    while let Some(record) = reader.next_record()? {
        let kind = match record.kind() {
            Some(K::StructureClass) => {
                strclass = Some(u16::from_be_bytes(record.payload().try_into()?));
                continue;
            }
            Some(K::Boundary) => 0,
            Some(K::Path) => 1,
            Some(K::Text) => 2,
            Some(K::Box) => 3,
            Some(K::Node) => 4,
            Some(K::SRef) => 5,
            Some(K::ARef) => 6,
            _ => continue,
        };
        raw.clear();
        raw.extend_from_slice(record.bytes());
        let at = record.offset();
        if ordinal & 1023 == 1023 {
            monitor.advance(OpenStage::Scanning, at - progress, 0)?;
            progress = at;
        }
        start.get_or_insert(at);
        cursor.set(at);
        counts[kind] += 1;
        let mut reference = ScanReference::default();
        let mut text_mag: Option<f64> = None;
        let mut text_abs_mag = false;
        let mut text_streamed = false;
        // The builder seals the previous page before adding this row.
        // Measure only unambiguous planar outlines. Keep all other geometry.
        let mut size = if kind >= 5 { 0 } else { u64::MAX };
        let end = loop {
            let r = reader.next_record()?.ok_or("missing ENDEL")?;
            raw.extend_from_slice(r.bytes());
            if matches!(kind, 0 | 3) && r.kind() == Some(K::Xy) {
                let mut lo = [i32::MAX; 2];
                let mut hi = [i32::MIN; 2];
                for pair in r.payload().as_chunks::<8>().0 {
                    for (axis, v) in pair.as_chunks::<4>().0.iter().enumerate() {
                        let n = i32::from_be_bytes(*v);
                        lo[axis] = lo[axis].min(n);
                        hi[axis] = hi[axis].max(n);
                    }
                }
                size = u64::from(lo[0].abs_diff(hi[0]).max(lo[1].abs_diff(hi[1])));
            }
            if kind == 2 {
                match r.kind() {
                    Some(K::Transform) if r.payload().len() == 2 => {
                        let flags = u16::from_be_bytes([r.payload()[0], r.payload()[1]]);
                        if (flags & 0x0004) != 0 {
                            text_abs_mag = true;
                        }
                    }
                    Some(K::Magnification) if r.payload().len() == 8 => {
                        let mut bytes = [0u8; 8];
                        bytes.copy_from_slice(r.payload());
                        if let Some(m) = real8_f64(bytes)
                            && m > 0.0
                        {
                            text_mag = Some(m);
                        }
                    }
                    _ => {}
                }
            }
            if kind >= 5 {
                reference.field(r.kind(), r.payload(), name_to_id, last)?;
            }
            if raw.len() >= laylark_record::PAGE_SIZE / 2 {
                size = u64::MAX;
                if kind == 2 {
                    text_streamed = true;
                }
                let _indexing = IndexingGuard::new(gds.file, at);
                let mut stream = builder.begin_gds_element(gds.file)?;
                stream.push_chunk(raw)?;
                let mut r = r;
                while r.kind() != Some(K::EndElement) {
                    r = reader.next_record()?.ok_or("missing ENDEL")?;
                    if kind >= 5 {
                        reference.field(r.kind(), r.payload(), name_to_id, last)?;
                    }
                    stream.push_chunk(r.bytes())?;
                }
                stream.finish()?;
                break r.offset() + 4;
            }
            if r.kind() == Some(K::EndElement) {
                builder.push_gds_element(raw)?;
                break r.offset() + 4;
            }
        };
        if kind == 2 {
            if text_streamed || text_abs_mag {
                own_has_abs_mag_text = true;
            } else if let Some(m) = text_mag {
                let upper = (m as f32).next_up();
                if upper.is_finite() {
                    own_max_text_mag_um = own_max_text_mag_um.max(upper);
                } else {
                    own_has_abs_mag_text = true;
                }
            } else {
                own_has_default_text = true;
            }
        }
        span.set(span.get().max(size));
        cursor.set(end);
        if kind >= 5 {
            let edge = reference.into_edge(ordinal)?;
            let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                return Err("invalid GDS reference".into());
            };
            let instances =
                stats.record(transform, array).map_err(|_| "invalid array dimensions")?;
            let edge_abs_mag = (transform.flags & 0x0004) != 0;
            let edge_mag = transform.mag.and_then(real8_f64).filter(|&v| v > 0.0).unwrap_or(1.0);
            let mult = multiplicity.entry(edge.child).or_insert((0, 0.0, false));
            mult.0 += instances;
            mult.1 = mult.1.max(edge_mag);
            mult.2 |= edge_abs_mag;
            if chunks
                .last()
                .is_none_or(|c| c.chunk.count >= 1024 || end - c.chunk.range.start > 256 << 10)
            {
                chunks.push(ChunkDraft {
                    chunk: Chunk { range: at..end, ordinal, ..Default::default() },
                    groups: BTreeMap::new(),
                });
            }
            let draft = chunks.last_mut().ok_or("missing chunk")?;
            draft.chunk.range.end = end;
            draft.chunk.count += 1;
            if draft.chunk.children.last() != Some(&edge.child) {
                draft.chunk.children.push(edge.child);
            }
            if edges_active && counts[5] + counts[6] <= cap as u64 {
                if edges.len() == edges.capacity() {
                    // Grow in bounded exact steps never exceeding `cap` so `Vec` capacity
                    // never geometrically doubles past `cap` (e.g. 50,000 -> 65,536).
                    let remaining = cap - edges.len();
                    let step = edges.capacity().max(64).min(remaining);
                    edges.try_reserve_exact(step)?;
                    tracked.update(&edges, placement_bytes, peak_placement_bytes);
                }
                edges.push(edge);
            } else {
                if edges_active {
                    edges_active = false;
                    // Spill already-collected edges into exact per-chunk transform summaries
                    // before freeing `edges` so chunk extents resolve identically at commit.
                    let mut offset = 0usize;
                    let total_existing = edges.len();
                    for existing in &mut chunks {
                        let take = existing.chunk.count.min(total_existing - offset);
                        for prev in &edges[offset..offset + take] {
                            if let PlacementTransform::Gds { origin, transform, array } =
                                prev.transform
                            {
                                existing.record_ref(prev.child, origin, transform, array);
                            }
                        }
                        offset += take;
                    }
                    edges = Vec::new();
                    tracked.update(&edges, placement_bytes, peak_placement_bytes);
                }
                if let Some(last_draft) = chunks.last_mut() {
                    last_draft.record_ref(edge.child, origin, transform, array);
                }
            }
        }
        ordinal += 1;
    }
    monitor.advance(OpenStage::Scanning, s.range.end - progress, 1)?;
    for draft in &mut chunks {
        draft.chunk.children.sort_unstable();
        draft.chunk.children.dedup();
        draft.chunk.children.shrink_to_fit();
    }
    let (seg, seg_scratch) = builder.finish_with_scratch()?;
    scratch.segment = seg_scratch;
    scratch.reader_buf = reader.into_buffer();
    let mut pages = Vec::new();
    let mut page_spans = Vec::new();
    let mut events_iter = scratch.events.iter().copied();
    let mut from = start.unwrap_or_default();
    for page in seg.directory() {
        let (_, end, max_span) =
            events_iter.find(|(h, _, _)| *h == page.hash).ok_or("missing sealed page")?;
        page_spans.push(max_span);
        pages.push(from..end);
        from = end;
    }
    for edge in &mut edges {
        if let PlacementElements::Reference { element, page } = &mut edge.elements {
            *page = u32::try_from(seg.page_for_element(*element).ok_or("missing reference page")?)?;
        }
    }
    edges.shrink_to_fit();
    tracked.update(&edges, placement_bytes, peak_placement_bytes);
    let tracked_bytes = tracked.disarm();
    Ok(Scanned {
        stats,
        segment: seg,
        pages,
        page_spans,
        counts,
        strclass,
        edges,
        chunks,
        multiplicity,
        own_max_text_mag_um,
        own_has_default_text,
        own_has_abs_mag_text,
        tracked_bytes,
    })
}

#[derive(Default)]
struct LastName {
    name: Vec<u8>,
    value: Option<(u32, Extent)>,
}
#[derive(Default)]
struct Reference {
    child: Option<(u32, Extent)>,
    transform: Transform,
    points: [[i32; 2]; 3],
    dims: Option<(u16, u16)>,
}
impl Reference {
    fn field(
        &mut self,
        kind: Option<K>,
        b: &[u8],
        nodes: &BTreeMap<impl std::borrow::Borrow<[u8]> + Ord, (u32, Extent)>,
        last: &mut LastName,
    ) -> Build<()> {
        match kind {
            Some(K::ReferenceName) => {
                let name = b.strip_suffix(&[0]).unwrap_or(b);
                if last.name != name || last.value.is_none() {
                    last.name.clear();
                    last.name.extend_from_slice(name);
                    last.value = nodes.get(name).copied();
                }
                self.child = last.value;
            }
            Some(K::Transform) => self.transform.flags = u16::from_be_bytes(b.try_into()?),
            Some(K::Magnification) => self.transform.mag = Some(b.try_into()?),
            Some(K::Angle) => self.transform.angle = Some(b.try_into()?),
            Some(K::ColumnsRows) => {
                let &[a, b, c, d] = b else { return Err("invalid COLROW".into()) };
                self.dims = Some((u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])));
            }
            Some(K::Xy) => {
                for (coord, bytes) in self.points.iter_mut().flatten().zip(b.as_chunks::<4>().0) {
                    *coord = i32::from_be_bytes(*bytes);
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn into_edge(self, element: u64) -> Build<Placement> {
        let (child, bounds) = self.child.ok_or("missing child structure")?;
        let origin = self.points[0];
        let array =
            self.dims.map(|(columns, rows)| ArrayReference { points: self.points, columns, rows });
        let transform = self.transform;
        Ok(Placement {
            child,
            elements: PlacementElements::Reference { element, page: 0 },
            transform: PlacementTransform::Gds { origin, transform, array },
            origin: PlacementOrigin::External,
            position: None,
            place_seq: None,
            extent: placed(bounds, origin, transform, array).unwrap_or(Extent::Unknown),
        })
    }
}

#[derive(Default)]
struct Pack {
    index: ContentIndex,
    blocks: Vec<(BlockKind, Vec<u8>)>,
}
impl Pack {
    fn push(&mut self, kind: BlockKind, bytes: Vec<u8>) -> laylark_record::Result<u32> {
        self.blocks.push((kind, bytes));
        // The skeleton precedes these blocks at ordinal zero.
        u32::try_from(self.blocks.len()).map_err(|_| RecordError::Limit)
    }
    fn put(&mut self, hash: Hash, bytes: &[u8]) -> laylark_record::Result<()> {
        if !self.index.packed.contains_key(&hash) {
            let block = self.push(BlockKind::SegmentPack, bytes.to_vec())?;
            self.index
                .packed
                .insert(hash, PackedBlob { block, offset: 0, length: bytes.len() as u64 });
        }
        Ok(())
    }
    fn encode(
        mut self,
        header: &Header,
        graph: &Graph,
        payloads: &GraphPayloads,
    ) -> Build<(Vec<u8>, ContentIndex, Hash)> {
        let skeleton = graph.encode_skeleton()?;
        let digest = Hash::of(&skeleton);
        // Node zero is ENTRY. The wire identity map requires gapless
        // generation IDs beginning at zero, even for direct imports.
        let rows = self
            .index
            .structures
            .keys()
            .map(|&node| {
                (
                    ExportId::Generation(u64::from(node) - 1),
                    LogicalValue { node, cold: None, legacy_seal: None },
                )
            })
            .collect();
        let ids = IdentityMap { skeleton: digest, rows };
        ids.validate(graph)?;
        self.push(BlockKind::IdentityMap, ids.encode()?)?;
        let mut companions = CompanionIndex { skeleton: digest, pages: BTreeMap::new() };
        for &(node, page) in payloads.placements.keys() {
            let bytes = payloads.encode_placement_page(node, page)?.ok_or("missing companion")?;
            let length = bytes.len() as u64;
            let digest = Hash::of(&bytes);
            let block = self.push(BlockKind::PlacementCompanion, bytes)?;
            let segment = self.index.structures[&node].segment;
            companions.pages.insert(
                (node, page),
                CompanionLocation {
                    segment,
                    digest,
                    range: PackedBlob { block, offset: 0, length },
                },
            );
        }
        if !companions.pages.is_empty() {
            self.push(BlockKind::CompanionIndex, companions.encode()?)?;
        }
        self.push(BlockKind::ContentIndex, self.index.encode()?)?;
        let skeleton_slice = skeleton.as_slice();
        let slices: Vec<_> = self.blocks.iter().map(|(k, b)| (*k, b.as_slice())).collect();
        let mut blocks = vec![Block::new(BlockKind::Skeleton, false, &skeleton_slice)];
        blocks.extend(slices.iter().map(|(k, b)| Block::new(*k, true, b)));
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(
            128 + header.encode()?.len()
                + skeleton.len()
                + self.blocks.iter().map(|(_, b)| b.len() + 32).sum::<usize>(),
        )?;
        sidecar::write(header, &blocks, &mut bytes)?;
        drop(self.blocks);
        let slice = bytes.as_slice();
        let side = Sidecar::open(&slice, bytes.len() as u64)?;
        self.index.validate(&side)?;
        Ok((bytes, self.index, digest))
    }
}

impl crate::planner::Disk for Data<'_> {
    fn read_edges(&self, chunk: &Chunk) -> Result<std::sync::Arc<Vec<Placement>>> {
        if let Some(cache) = self.rgba_pages.lock().unwrap().upgrade() {
            return cache.pick_edges(chunk, &self.file, &self.names);
        }
        self.file
            .with_chunk(chunk.range.clone(), &std::sync::atomic::AtomicBool::new(false), |buf| {
                read_chunk(Input::Slice(buf), &self.names, chunk)
            })
            .map(std::sync::Arc::new)
    }
}
pub(super) fn read_chunk(
    input: Input<'_>,
    names: &BTreeMap<Vec<u8>, (u32, Extent)>,
    chunk: &Chunk,
) -> Result<Vec<Placement>> {
    let mut last = LastName::default();
    let range = match input {
        Input::Source(_) => chunk.range.clone(),
        Input::Slice(bytes) => 0..bytes.len() as u64,
    };
    let mut reader = RawReader::new(
        input,
        laylark_gds::ByteRange { start: range.start, end: range.end },
        LIMITS,
    );
    let mut ordinal = chunk.ordinal;
    let mut edges = Vec::with_capacity(chunk.count);
    let mut reference = None;
    while let Some(r) = reader.next_record().map_err(|_| Error::Stale)? {
        match r.kind() {
            Some(K::SRef | K::ARef) => reference = Some(Reference::default()),
            Some(K::EndElement) => {
                if let Some(r) = reference.take() {
                    edges.push(r.into_edge(ordinal).map_err(|_| Error::Stale)?);
                }
                ordinal += 1;
            }
            _ => {
                if let Some(ref mut reference) = reference {
                    reference
                        .field(r.kind(), r.payload(), names, &mut last)
                        .map_err(|_| Error::Stale)?;
                }
            }
        }
    }
    if edges.len() != chunk.count {
        return Err(Error::Stale);
    }
    Ok(edges)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempGds(PathBuf);
    impl TempGds {
        fn write(tag: &str, bytes: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "laylark-build-r2-{tag}-{}-{}.gds",
                std::process::id(),
                TEST_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&path, bytes).unwrap();
            Self(path)
        }
    }
    impl Drop for TempGds {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn rec(kind: u8, dtype: u8, payload: &[u8]) -> Vec<u8> {
        let len = u16::try_from(4 + payload.len()).unwrap();
        let mut out = Vec::with_capacity(usize::from(len));
        out.extend_from_slice(&len.to_be_bytes());
        out.push(kind);
        out.push(dtype);
        out.extend_from_slice(payload);
        out
    }

    fn str_rec(kind: u8, name: &[u8]) -> Vec<u8> {
        let mut payload = name.to_vec();
        if payload.len() % 2 == 1 {
            payload.push(0);
        }
        rec(kind, 6, &payload)
    }

    fn i16_rec(kind: u8, values: &[i16]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(values.len() * 2);
        for v in values {
            payload.extend_from_slice(&v.to_be_bytes());
        }
        rec(kind, 2, &payload)
    }

    fn i32_rec(kind: u8, values: &[i32]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(values.len() * 4);
        for v in values {
            payload.extend_from_slice(&v.to_be_bytes());
        }
        rec(kind, 3, &payload)
    }

    fn leaf_cell() -> Vec<u8> {
        let mut body = Vec::new();
        body.extend(rec(0x08, 0, &[])); // BOUNDARY
        body.extend(i16_rec(0x0d, &[1])); // LAYER 1
        body.extend(i16_rec(0x0e, &[0])); // DATATYPE 0
        body.extend(i32_rec(0x10, &[0, 0, 10, 0, 10, 10, 0, 10, 0, 0])); // XY
        body.extend(rec(0x11, 0, &[])); // ENDEL
        wrap_cell(b"LEAF", &body)
    }

    fn sref_leaf() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(rec(0x0a, 0, &[])); // SREF
        out.extend(str_rec(0x12, b"LEAF")); // SNAME
        out.extend(i32_rec(0x10, &[0, 0])); // XY
        out.extend(rec(0x11, 0, &[])); // ENDEL
        out
    }

    fn wrap_cell(name: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(i16_rec(0x05, &[2026, 1, 1, 0, 0, 0, 2026, 1, 1, 0, 0, 0])); // BGNSTR
        out.extend(str_rec(0x06, name)); // STRNAME
        out.extend_from_slice(body);
        out.extend(rec(0x07, 0, &[])); // ENDSTR
        out
    }

    fn build_library(cells: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(i16_rec(0x00, &[600])); // HEADER
        out.extend(i16_rec(0x01, &[2026, 1, 1, 0, 0, 0, 2026, 1, 1, 0, 0, 0])); // BGNLIB
        out.extend(str_rec(0x02, b"TEST")); // LIBNAME
        // UNITS: 1e-3 user unit, 1e-9 meter (GDS real8)
        let units: [u8; 16] = [
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, // 0.001
            0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b, 0x5a, 0x52, // 1e-9
        ];
        out.extend(rec(0x03, 5, &units));
        for c in cells {
            out.extend_from_slice(c);
        }
        out.extend(rec(0x04, 0, &[])); // ENDLIB
        out
    }

    #[test]
    fn review_r2_placement_allocation_peak_and_determinism() {
        // Part A: 100 independent roots x 50,000 SREFs under a 256 MiB budget.
        // Without exact non-doubling capacity + strict budget/4 clamping, 7 workers
        // geometrically grew Vec<Placement> to 65,536 (~77 MiB > 64 MiB).
        let one = sref_leaf();
        let body_50k = one.repeat(50_000);
        let mut cells_100 = Vec::with_capacity(101);
        cells_100.push(leaf_cell());
        for i in 0..100u32 {
            cells_100.push(wrap_cell(format!("R{i:03}").as_bytes(), &body_50k));
        }
        let gds_100 = TempGds::write("100x50k", &build_library(&cells_100));
        drop(cells_100);
        drop(body_50k);

        let budget_256m = Budget::new(
            laylark_view::budget::Usage { limit: 256 << 20, ..Default::default() },
            None,
        )
        .unwrap();
        LAST_PEAK_PLACEMENT_BYTES.store(0, Ordering::Relaxed);
        let d4_big = GdsDesign::open_with_options(
            &budget_256m,
            gds_100.0.clone(),
            GdsOptions { workers: Some(4), ..Default::default() },
        )
        .unwrap();
        let peak_256m = LAST_PEAK_PLACEMENT_BYTES.load(Ordering::Relaxed);
        assert!(peak_256m > 0, "expected tracked in-flight placement allocations");
        assert!(
            peak_256m <= 64 << 20,
            "in-flight placement peak {peak_256m} exceeded 256 MiB / 4 (64 MiB)"
        );
        drop(d4_big);

        // Part B: Tight 4 MiB budget (budget / 4 = 1 MiB, max_in_flight_edges < 10,000) forces
        // even the very first task's `cap` to clamp strictly within budget / 4, while remaining
        // 100% byte-identical between 1 worker and 4 workers.
        let body_10k = one.repeat(10_000);
        let mut cells_tight = Vec::with_capacity(13);
        cells_tight.push(leaf_cell());
        for i in 0..12u32 {
            cells_tight.push(wrap_cell(format!("T{i:03}").as_bytes(), &body_10k));
        }
        let gds_tight = TempGds::write("12x10k-tight", &build_library(&cells_tight));
        let budget_4m =
            Budget::new(laylark_view::budget::Usage { limit: 4 << 20, ..Default::default() }, None)
                .unwrap();
        LAST_PEAK_PLACEMENT_BYTES.store(0, Ordering::Relaxed);
        let d1 = GdsDesign::open_with_options(
            &budget_4m,
            gds_tight.0.clone(),
            GdsOptions { workers: Some(1), ..Default::default() },
        )
        .unwrap();
        let peak_1 = LAST_PEAK_PLACEMENT_BYTES.load(Ordering::Relaxed);
        assert!(
            peak_1 <= 1 << 20,
            "1-worker tight-budget peak {peak_1} exceeded 4 MiB / 4 (1 MiB)"
        );

        LAST_PEAK_PLACEMENT_BYTES.store(0, Ordering::Relaxed);
        let d4 = GdsDesign::open_with_options(
            &budget_4m,
            gds_tight.0.clone(),
            GdsOptions { workers: Some(4), ..Default::default() },
        )
        .unwrap();
        let peak_4 = LAST_PEAK_PLACEMENT_BYTES.load(Ordering::Relaxed);
        assert!(
            peak_4 <= 1 << 20,
            "4-worker tight-budget peak {peak_4} exceeded 4 MiB / 4 (1 MiB)"
        );
        assert_eq!(
            d1.query_sidecar(),
            d4.query_sidecar(),
            "tight-budget clamped builds must remain byte-identical across 1 vs 4 workers"
        );
    }

    fn sref_to(
        name: &[u8],
        x: i32,
        y: i32,
        flags: Option<u16>,
        mag: Option<[u8; 8]>,
        angle: Option<[u8; 8]>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(rec(0x0a, 0, &[])); // SREF
        out.extend(str_rec(0x12, name)); // SNAME
        if let Some(f) = flags {
            out.extend(rec(0x1a, 1, &f.to_be_bytes())); // STRANS
            if let Some(m) = mag {
                out.extend(rec(0x1b, 5, &m)); // MAG
            }
            if let Some(a) = angle {
                out.extend(rec(0x1c, 5, &a)); // ANGLE
            }
        }
        out.extend(i32_rec(0x10, &[x, y])); // XY
        out.extend(rec(0x11, 0, &[])); // ENDEL
        out
    }

    fn aref_to(name: &[u8], pts: [i32; 6], cols: i16, rows: i16) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(rec(0x0b, 0, &[])); // AREF
        out.extend(str_rec(0x12, name)); // SNAME
        out.extend(i16_rec(0x13, &[cols, rows])); // COLROW
        out.extend(i32_rec(0x10, &pts)); // XY
        out.extend(rec(0x11, 0, &[])); // ENDEL
        out
    }

    fn box_geom(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend(rec(0x08, 0, &[])); // BOUNDARY
        body.extend(i16_rec(0x0d, &[1])); // LAYER 1
        body.extend(i16_rec(0x0e, &[0])); // DATATYPE 0
        body.extend(i32_rec(0x10, &[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0])); // XY
        body.extend(rec(0x11, 0, &[])); // ENDEL
        body
    }

    #[test]
    fn chunk_draft_matches_direct_placed_across_transforms_and_arrays() {
        let real8_90: [u8; 8] = [0x42, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // 90.0
        let real8_45: [u8; 8] = [0x42, 0x2d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // 45.0
        let real8_2: [u8; 8] = [0x41, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // 2.0
        let mut cells = vec![CellInfo::default()];
        let child_extents = [
            Extent::Known(Bounds { min: [-20, -10], max: [50, 80] }),
            Extent::Empty,
            Extent::Known(Bounds { min: [100, -300], max: [400, 120] }),
            Extent::Unknown,
        ];
        for ext in child_extents {
            cells.push(CellInfo { extent: ext, ..Default::default() });
        }
        let samples: Vec<(u32, [i32; 2], Transform, Option<ArrayReference>)> = vec![
            (1, [0, 0], Transform::default(), None),
            (1, [500, -250], Transform { flags: 0x8000, mag: None, angle: Some(real8_90) }, None),
            (1, [-100, 300], Transform { flags: 0x0002, mag: None, angle: Some(real8_90) }, None),
            (
                1,
                [10, 20],
                Transform { flags: 0, mag: Some(real8_2), angle: Some(real8_45) },
                Some(ArrayReference {
                    points: [[10, 20], [100, 20], [10, -70]],
                    columns: 3,
                    rows: 4,
                }),
            ),
            (
                3,
                [-1000, 2000],
                Transform { flags: 0, mag: None, angle: None },
                Some(ArrayReference {
                    points: [[-1000, 2000], [-1305, 2000], [-1000, 2407]],
                    columns: 5,
                    rows: 7,
                }),
            ),
            (2, [99, 99], Transform::default(), None),
        ];

        // Subcase 1: finite/empty children only
        let mut draft = ChunkDraft::default();
        let mut expected_extent = Extent::Empty;
        let mut expected_max_span = 0u64;
        for &(child, origin, t, arr) in &samples {
            draft.record_ref(child, origin, t, arr);
            let e = placed(cells[child as usize].extent, origin, t, arr).unwrap_or(Extent::Unknown);
            expected_extent = union(expected_extent, e);
            match e {
                Extent::Known(b) => {
                    let s = b.min[0].abs_diff(b.max[0]).max(b.min[1].abs_diff(b.max[1]));
                    expected_max_span = expected_max_span.max(s);
                }
                Extent::Empty => {}
                Extent::Unknown => expected_max_span = u64::MAX,
            }
        }
        let resolved = resolve_chunk_draft(draft, &cells);
        assert_eq!(resolved.extent, expected_extent);
        assert_eq!(resolved.max_span, expected_max_span);

        // Subcase 2: unknown child propagates Unknown + u64::MAX
        let mut draft_unk = ChunkDraft::default();
        draft_unk.record_ref(1, [0, 0], Transform::default(), None);
        draft_unk.record_ref(4, [10, 10], Transform::default(), None);
        let resolved_unk = resolve_chunk_draft(draft_unk, &cells);
        assert_eq!(resolved_unk.extent, Extent::Unknown);
        assert_eq!(resolved_unk.max_span, u64::MAX);
    }

    #[test]
    fn barrier_free_deep_chain_long_tail_determinism_backpressure_and_cancel() {
        // Deep 14-level hierarchy chain + giant long-tail leaf + chunked rotated/array root,
        // tested across 1 vs 4 workers under both normal and tight backpressure budgets, plus
        // mid-flight cancellation without deadlock.
        let mut cells = Vec::new();
        let big_leaf_body: Vec<u8> =
            (0..2000i32).flat_map(|i| box_geom(i * 10, 0, i * 10 + 5, 5)).collect();
        cells.push(wrap_cell(b"BIG_LEAF", &big_leaf_body));
        cells.push(leaf_cell());

        // 14-level topological chain C0 -> C1 -> ... -> C13 -> BIG_LEAF & LEAF
        for lvl in 0..14usize {
            let mut body = box_geom(lvl as i32 * 5, 0, lvl as i32 * 5 + 4, 4);
            if lvl == 0 {
                body.extend(sref_to(b"BIG_LEAF", 10, 20, None, None, None));
                body.extend(aref_to(b"LEAF", [0, 0, 100, 0, 0, 80], 4, 4));
            } else {
                let prev = format!("CHAIN_{}", lvl - 1);
                body.extend(sref_to(prev.as_bytes(), 100, -50, Some(0x8000), None, None));
                body.extend(sref_to(b"LEAF", 5, 5, None, None, None));
            }
            cells.push(wrap_cell(format!("CHAIN_{lvl}").as_bytes(), &body));
        }

        // Multiple roots with thousands of SREFs/AREFs (forces chunk spilling under tight budget)
        let real8_90: [u8; 8] = [0x42, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        let mut top_body = Vec::new();
        top_body.extend(sref_to(b"CHAIN_13", 0, 0, None, None, None));
        for i in 0..4000i32 {
            let angle = if i % 2 == 0 { None } else { Some(real8_90) };
            let flags = angle.map(|_| 0u16);
            top_body.extend(sref_to(b"LEAF", i * 20, (i % 17) * 30, flags, None, angle));
        }
        top_body.extend(aref_to(b"CHAIN_5", [0, 0, 200, 0, 0, 300], 3, 5));
        for r in 0..8u32 {
            cells.push(wrap_cell(format!("TOP_{r}").as_bytes(), &top_body));
        }

        let gds = TempGds::write("barrier-free-chain", &build_library(&cells));
        let tight =
            Budget::new(laylark_view::budget::Usage { limit: 2 << 20, ..Default::default() }, None)
                .unwrap();

        LAST_PEAK_PLACEMENT_BYTES.store(0, Ordering::Relaxed);
        let d1 = GdsDesign::open_with_options(
            &tight,
            gds.0.clone(),
            GdsOptions { workers: Some(1), ..Default::default() },
        )
        .unwrap();
        let p1 = LAST_PEAK_PLACEMENT_BYTES.load(Ordering::Relaxed);
        assert!(p1 <= 512 << 10, "1-worker peak {p1} exceeded 2 MiB / 4 (512 KiB)");

        LAST_PEAK_PLACEMENT_BYTES.store(0, Ordering::Relaxed);
        let d4 = GdsDesign::open_with_options(
            &tight,
            gds.0.clone(),
            GdsOptions { workers: Some(4), ..Default::default() },
        )
        .unwrap();
        let p4 = LAST_PEAK_PLACEMENT_BYTES.load(Ordering::Relaxed);
        assert!(p4 <= 512 << 10, "4-worker peak {p4} exceeded 2 MiB / 4 (512 KiB)");
        assert_eq!(
            d1.query_sidecar(),
            d4.query_sidecar(),
            "barrier-free 4-worker sidecar must be byte-identical to 1-worker sidecar"
        );

        // Mid-flight cancellation under multi-worker scanning must occur while workers are
        // actively scanning (`bytes_done > 0`) and terminate cleanly without deadlock.
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cancel.clone();
        let saw_mid_scan = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_flag = saw_mid_scan.clone();
        let err = GdsDesign::open_with_options(
            &tight,
            gds.0.clone(),
            GdsOptions {
                workers: Some(4),
                cancel: Some(cancel),
                progress: Some(std::sync::Arc::new(move |p| {
                    if p.stage == OpenStage::Scanning {
                        if p.bytes_done == 0 {
                            // Ensure the 50 ms progress throttle elapses before workers emit
                            // their first in-flight scan advance, even in fast release builds.
                            std::thread::sleep(Duration::from_millis(55));
                        } else {
                            saw_flag.store(true, Ordering::Relaxed);
                            flag.store(true, Ordering::Relaxed);
                        }
                    }
                })),
                ..Default::default()
            },
        )
        .err()
        .unwrap();
        assert!(
            saw_mid_scan.load(Ordering::Relaxed),
            "cancellation must trigger mid-scan after workers advance bytes_done > 0"
        );
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(err.to_string(), "open cancelled");
    }

    #[test]
    fn worker_panic_aborts_cleanly_without_deadlock_or_partial_cache() {
        let mut cells = Vec::with_capacity(64);
        let leaf_body = box_geom(0, 0, 10, 10).repeat(500);
        cells.push(wrap_cell(b"LEAF", &leaf_body));
        for i in 0..48usize {
            let body = sref_to(b"LEAF", i as i32 * 20, 0, None, None, None).repeat(200);
            cells.push(wrap_cell(format!("CELL_{i:02}").as_bytes(), &body));
        }
        let gds = TempGds::write("worker-panic", &build_library(&cells));
        let cache_dir = std::env::temp_dir().join(format!(
            "laylark-worker-panic-cache-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = CleanDir(cache_dir.clone());

        let budget = Budget::new(
            laylark_view::budget::Usage { limit: 64 << 20, ..Default::default() },
            None,
        )
        .unwrap();
        let injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let injected_flag = injected.clone();
        let started = std::time::Instant::now();
        let result = GdsDesign::open_with_options(
            &budget,
            gds.0.clone(),
            GdsOptions {
                workers: Some(4),
                cache: Some(GdsCacheConfig { dir: cache_dir.clone(), max_bytes: 16 << 20 }),
                progress: Some(std::sync::Arc::new(move |p| {
                    if p.stage == OpenStage::Scanning {
                        if p.bytes_done == 0 {
                            std::thread::sleep(Duration::from_millis(55));
                        } else if !injected_flag.swap(true, Ordering::Relaxed) {
                            panic!("injected scan worker panic");
                        }
                    }
                })),
                ..Default::default()
            },
        );
        assert!(started.elapsed() < Duration::from_secs(10), "worker panic must not deadlock");
        assert!(injected.load(Ordering::Relaxed), "expected panic to fire inside a scan worker");
        assert!(result.is_err(), "worker panic must surface as an open error");
        assert_eq!(
            std::fs::read_dir(&cache_dir).unwrap().count(),
            0,
            "worker panic must never publish a partial .llcache"
        );
    }

    #[test]
    #[ignore = "release cold-open microbenchmark; run with --release -- --ignored --nocapture"]
    fn bench_cold_open_large_gds() {
        // Synthetic ~100 MiB multi-level GDS:
        // - 8 giant long-tail leaf macros (~8 MiB each, 125k polygons each)
        // - 20-level deep hierarchy chain (defeats level-barrier mini-batches!)
        // - 4,000 small standard cells
        // - 4 large routing/top roots with 25k SREFs each
        let mut cells = Vec::with_capacity(4035);
        let poly_unit = box_geom(0, 0, 10, 10);
        let big_leaf_body = poly_unit.repeat(120_000); // ~7.7 MiB each
        for i in 0..8usize {
            cells.push(wrap_cell(format!("GIANT_MACRO_{i}").as_bytes(), &big_leaf_body));
        }
        drop(big_leaf_body);

        let small_leaf_body = poly_unit.repeat(60);
        for i in 0..4000usize {
            cells.push(wrap_cell(format!("STD_{i:04}").as_bytes(), &small_leaf_body));
        }
        drop(small_leaf_body);

        // 20-level deep chain where each level also has a medium geometry payload
        let chain_geom = poly_unit.repeat(500);
        for lvl in 0..20usize {
            let mut body = chain_geom.clone();
            if lvl == 0 {
                for m in 0..8usize {
                    body.extend(sref_to(
                        format!("GIANT_MACRO_{m}").as_bytes(),
                        m as i32 * 1000,
                        0,
                        None,
                        None,
                        None,
                    ));
                }
            } else {
                body.extend(sref_to(
                    format!("DEEP_{}", lvl - 1).as_bytes(),
                    lvl as i32 * 100,
                    0,
                    None,
                    None,
                    None,
                ));
            }
            for k in 0..200usize {
                let target = format!("STD_{:04}", (lvl * 200 + k) % 4000);
                body.extend(sref_to(
                    target.as_bytes(),
                    k as i32 * 20,
                    lvl as i32 * 20,
                    None,
                    None,
                    None,
                ));
            }
            cells.push(wrap_cell(format!("DEEP_{lvl}").as_bytes(), &body));
        }

        let mut top_body = sref_to(b"DEEP_19", 0, 0, None, None, None);
        for i in 0..25_000usize {
            let target = format!("STD_{:04}", i % 4000);
            top_body.extend(sref_to(
                target.as_bytes(),
                (i % 200) as i32 * 50,
                (i / 200) as i32 * 50,
                None,
                None,
                None,
            ));
        }
        for r in 0..4usize {
            cells.push(wrap_cell(format!("TOP_{r}").as_bytes(), &top_body));
        }
        drop(top_body);

        let raw_gds = build_library(&cells);
        let size_mib = raw_gds.len() as f64 / (1024.0 * 1024.0);
        let gds = TempGds::write("bench-cold-open", &raw_gds);
        drop(raw_gds);
        drop(cells);

        let budget = Budget::new(
            laylark_view::budget::Usage { limit: 512 << 20, ..Default::default() },
            None,
        )
        .unwrap();

        let t1 = std::time::Instant::now();
        let d1 = GdsDesign::open_with_options(
            &budget,
            gds.0.clone(),
            GdsOptions { workers: Some(1), ..Default::default() },
        )
        .unwrap();
        let dt1 = t1.elapsed();

        let t8 = std::time::Instant::now();
        let d8 = GdsDesign::open_with_options(
            &budget,
            gds.0.clone(),
            GdsOptions { workers: Some(8), ..Default::default() },
        )
        .unwrap();
        let dt8 = t8.elapsed();

        assert_eq!(d1.query_sidecar(), d8.query_sidecar());
        eprintln!(
            "BENCH_COLD_OPEN size={size_mib:.1}MiB 1T={:.1}ms 8T={:.1}ms speedup={:.2}x",
            dt1.as_secs_f64() * 1000.0,
            dt8.as_secs_f64() * 1000.0,
            dt1.as_secs_f64() / dt8.as_secs_f64()
        );
    }
}
