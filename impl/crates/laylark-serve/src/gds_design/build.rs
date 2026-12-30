//! Build a physical recording directly from validated GDS element intervals.
use super::*;
use crate::planner::{CellInfo, Chunk, Stats, placed, real8_f64, union};
use laylark_gds::{
    reader::{
        self, DEFAULT_SPLIT_STRIDE_BYTES, DEFAULT_SPLIT_THRESHOLD_BYTES, DEFAULT_WINDOW_BYTES,
        Input, LARGE_WINDOW_BYTES, RawReader, ReadLimits, StructureInfo,
    },
    record::RecordKind as K,
};
use laylark_record::{
    Bounds, Layer, RecordError, SealedSlice, SegmentBuilder, SegmentScratch, SegmentTables,
    Transform,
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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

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

/// Conservative upper bound on simultaneous in-flight `Placement` scratch bytes for a
/// parallel-sliced structure with edge retention budget `cap` across `slice_count` slices:
/// covers both concurrent per-slice `Vec` growth slack (`1.5 * cap + 32 * k`) and final
/// slice concatenation (`2 * cap`).
fn split_worst_bytes(cap: usize, slice_count: usize, placement_bytes: u64) -> u64 {
    if cap == 0 {
        return 0;
    }
    let scan_peak = (cap as u64)
        .saturating_add((cap as u64) / 2)
        .saturating_add((slice_count as u64).saturating_mul(32));
    let asm_peak = (cap as u64).saturating_mul(2);
    scan_peak.max(asm_peak).saturating_mul(placement_bytes)
}

fn warm_pages_cap(file_bytes: u64, budget_limit: u64, page_limit: u64) -> u64 {
    if budget_limit < (16 << 20) || page_limit == 0 || file_bytes > (256 << 20).min(page_limit / 2)
    {
        0
    } else {
        page_limit.min(budget_limit / 4).min(128 << 20)
    }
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

struct AbortSchedOnPanic<'a, 's, 'w> {
    monitor: &'a Monitor<'a>,
    sched: &'s Scheduler<'s, 'w>,
    msg: &'static str,
    armed: bool,
}

impl<'a, 's, 'w> AbortSchedOnPanic<'a, 's, 'w> {
    fn new(monitor: &'a Monitor<'a>, sched: &'s Scheduler<'s, 'w>, msg: &'static str) -> Self {
        Self { monitor, sched, msg, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AbortSchedOnPanic<'_, '_, '_> {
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
    Splitting,
    Dispatched,
    Done,
    Committed,
}

#[derive(Clone, Copy)]
enum WorkUnit {
    Whole { id: usize, cap: usize, worst: u64 },
    FlatSlice { id: usize, slice_idx: usize, cap: usize, worst: u64 },
}

struct SliceAccumulator<'a> {
    results: Vec<Option<FlatSliceResult<'a>>>,
    remaining: usize,
    aborted: bool,
}

struct SplitPlan<'a> {
    pre_tables: SegmentTables,
    ranges: Vec<laylark_gds::ByteRange>,
    shared_refs_seen: AtomicUsize,
    acc: Mutex<SliceAccumulator<'a>>,
}

struct SchedulerState {
    states: Vec<TaskState>,
    results: Vec<Option<Scanned>>,
    split_next_slice: Vec<usize>,
    split_cap_worst: Vec<(usize, u64)>,
    active_splits: Vec<usize>,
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

struct Scheduler<'a, 'w> {
    structures: &'a [StructureInfo],
    order: &'a [(usize, usize)],
    is_root: &'a [bool],
    by_size: &'a [usize],
    split_plans: &'a [Option<SplitPlan<'w>>],
    large: bool,
    budget_cap_bytes: u64,
    max_in_flight_edges: usize,
    placement_bytes: u64,
    max_split_worst: u64,
    mutex: Mutex<SchedulerState>,
    cvar: Condvar,
}

impl<'a, 'w> Scheduler<'a, 'w> {
    #[expect(clippy::too_many_arguments, reason = "internal cold-open work scheduler")]
    fn new(
        structures: &'a [StructureInfo],
        order: &'a [(usize, usize)],
        is_root: &'a [bool],
        by_size: &'a [usize],
        split_plans: &'a [Option<SplitPlan<'w>>],
        large: bool,
        allowance: usize,
        root_reserve: usize,
        budget_cap_bytes: u64,
        max_in_flight_edges: usize,
        placement_bytes: u64,
    ) -> Self {
        let n = order.len();
        let max_split_worst = split_plans
            .iter()
            .enumerate()
            .filter_map(|(id, plan)| {
                let plan = plan.as_ref()?;
                let s = &structures[order[id].0];
                let raw_cap = raw_edge_cap(is_root[id], allowance, root_reserve, large);
                let cap = raw_cap.min(max_in_flight_edges).min(max_possible_refs(s));
                Some(split_worst_bytes(cap, plan.ranges.len(), placement_bytes))
            })
            .max()
            .unwrap_or(0);
        Self {
            structures,
            order,
            is_root,
            by_size,
            split_plans,
            large,
            budget_cap_bytes,
            max_in_flight_edges,
            placement_bytes,
            max_split_worst,
            mutex: Mutex::new(SchedulerState {
                states: vec![TaskState::Pending; n],
                results: (0..n).map(|_| None).collect(),
                split_next_slice: vec![0; n],
                split_cap_worst: vec![(0, 0); n],
                active_splits: Vec::new(),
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
        let worst = if let Some(plan) = &self.split_plans[id] {
            split_worst_bytes(cap, plan.ranges.len(), self.placement_bytes)
        } else {
            (cap as u64).saturating_mul(self.placement_bytes)
        };
        (cap, worst)
    }

    fn dispatch_id(&self, st: &mut SchedulerState, id: usize, cap: usize, worst: u64) -> WorkUnit {
        if let Some(plan) = &self.split_plans[id] {
            st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_add(worst);
            st.split_cap_worst[id] = (cap, worst);
            let slice_idx = st.split_next_slice[id];
            st.split_next_slice[id] = slice_idx + 1;
            if st.split_next_slice[id] < plan.ranges.len() {
                st.states[id] = TaskState::Splitting;
                st.active_splits.push(id);
                self.cvar.notify_all();
            } else {
                st.states[id] = TaskState::Dispatched;
            }
            WorkUnit::FlatSlice { id, slice_idx, cap, worst }
        } else {
            st.states[id] = TaskState::Dispatched;
            st.inflight_reserved_bytes = st.inflight_reserved_bytes.saturating_add(worst);
            WorkUnit::Whole { id, cap, worst }
        }
    }

    fn try_pick(&self, st: &mut SchedulerState) -> Option<WorkUnit> {
        // Prioritize remaining slices of any already-started giant structure so all
        // workers collaborate to retire it quickly and release slice scratch buffers.
        while let Some(&id) = st.active_splits.first() {
            let Some(plan) = &self.split_plans[id] else {
                st.active_splits.remove(0);
                continue;
            };
            let slice_idx = st.split_next_slice[id];
            if slice_idx < plan.ranges.len() {
                st.split_next_slice[id] = slice_idx + 1;
                if st.split_next_slice[id] >= plan.ranges.len() {
                    st.active_splits.remove(0);
                    st.states[id] = TaskState::Dispatched;
                }
                let (cap, worst) = st.split_cap_worst[id];
                return Some(WorkUnit::FlatSlice { id, slice_idx, cap, worst });
            }
            st.active_splits.remove(0);
            st.states[id] = TaskState::Dispatched;
        }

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
        )
        .max(self.max_split_worst);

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
                    st.first_undispatched += 1;
                    return Some(self.dispatch_id(st, id, cap, worst));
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
                st.first_undispatched += 1;
                return Some(self.dispatch_id(st, id, cap, worst));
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
                st.size_cursor += 1;
                if id == st.first_undispatched {
                    st.first_undispatched += 1;
                }
                return Some(self.dispatch_id(st, id, cap, worst));
            }
        }

        // Fallback to contiguous wavefront head (`reserve = 0`).
        let id = st.first_undispatched;
        let (cap, worst) = self.task_cap_and_worst(st, id);
        if live_reserved.saturating_add(worst) <= self.budget_cap_bytes {
            st.first_undispatched += 1;
            return Some(self.dispatch_id(st, id, cap, worst));
        }

        None
    }

    fn next_task(&self, monitor: &Monitor<'_>) -> Option<WorkUnit> {
        let mut st = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.aborted || monitor.check().is_err() {
                return None;
            }
            if let Some(task) = self.try_pick(&mut st) {
                return Some(task);
            }
            if st.active_splits.is_empty() && st.first_undispatched >= self.order.len() {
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
    shape_layers: Vec<Option<BTreeSet<Layer>>>,
    nodes: BTreeMap<&'a [u8], (u32, Extent)>,
    builder: GraphBuilder,
    pack: Pack,
    segments: BTreeMap<Hash, Segment>,
    warm_pages: Vec<parallel::WarmPage>,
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
            shape_layers: vec![None],
            nodes: BTreeMap::new(),
            builder: GraphBuilder::default(),
            pack: Pack::default(),
            segments: BTreeMap::new(),
            warm_pages: Vec::new(),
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
            warm_pages,
            counts,
            strclass,
            mut edges,
            chunks: chunks_draft,
            multiplicity,
            stats: st,
            own_max_text_mag_um,
            own_has_default_text,
            own_has_abs_mag_text,
            own_shape_extent,
            own_shape_layers,
            tracked_bytes,
        } = row;
        let mut child_shape_extent = Extent::Empty;
        let chunks: Vec<Chunk> = if !edges.is_empty() {
            for edge in &mut edges {
                let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                    live_in_flight.fetch_sub(tracked_bytes, Ordering::Relaxed);
                    return Err("invalid GDS reference".into());
                };
                let child_cell = &self.cells[edge.child as usize];
                edge.extent =
                    placed(child_cell.extent, origin, transform, array).unwrap_or(Extent::Unknown);
                let shape_e = if child_cell.has_subtree_text {
                    placed(child_cell.shape_extent, origin, transform, array)
                        .unwrap_or(Extent::Unknown)
                } else {
                    edge.extent
                };
                child_shape_extent = union(child_shape_extent, shape_e);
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
            let mut resolved = Vec::with_capacity(chunks_draft.len());
            for draft in chunks_draft {
                let (chunk, chunk_shape_ext) = resolve_chunk_draft_with_shapes(draft, &self.cells);
                child_shape_extent = union(child_shape_extent, chunk_shape_ext);
                resolved.push(chunk);
            }
            resolved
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
        for (&child_id, &(times, max_mag, any_abs_mag)) in &multiplicity {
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
        if !info.has_subtree_text {
            info.shape_extent = extent;
            self.shape_layers.push(None);
        } else {
            let own_se = if counts[2] > 0 { own_shape_extent } else { info.own };
            info.shape_extent = union(own_se, child_shape_extent);
            let mut sl = BTreeSet::new();
            if counts[2] > 0 {
                sl.extend(own_shape_layers);
            } else {
                sl.extend(&info.own_layers);
            }
            for &child_id in multiplicity.keys() {
                if let Some(child_sl) = &self.shape_layers[child_id as usize] {
                    sl.extend(child_sl.iter().copied());
                } else {
                    sl.extend(self.cells[child_id as usize].layers.iter().copied());
                }
            }
            self.shape_layers.push(Some(sl));
        }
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
            self.warm_pages.extend(warm_pages);
        }
        Ok(tracked_bytes)
    }
}

pub(super) fn record(
    budget: &Budget<'_>,
    gds: FileSource,
    monitor: &Monitor<'_>,
) -> Build<(PreparedData, Num, Md5Digest, Hash)> {
    record_with_split(
        budget,
        gds,
        monitor,
        DEFAULT_SPLIT_THRESHOLD_BYTES,
        DEFAULT_SPLIT_STRIDE_BYTES,
    )
}

fn record_with_split(
    budget: &Budget<'_>,
    gds: FileSource,
    monitor: &Monitor<'_>,
    split_threshold: u64,
    split_stride: u64,
) -> Build<(PreparedData, Num, Md5Digest, Hash)> {
    #[cfg(test)]
    let flat_split_slices = AtomicU64::new(0);
    monitor.stage(OpenStage::Digesting, 0, false)?;
    let index_window =
        usize::try_from(gds.stamp.0.clamp(DEFAULT_WINDOW_BYTES as u64, LARGE_WINDOW_BYTES as u64))
            .unwrap_or(LARGE_WINDOW_BYTES);
    let indexer = || -> Build<_> {
        monitor.stage(OpenStage::Indexing, 0, false)?;
        let res = reader::index_library_with_options(
            Input::Source(&Counting { file: &gds, monitor }),
            LIMITS,
            monitor.options.read_policy,
            index_window,
            split_threshold,
            split_stride,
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
    let page_limit = monitor
        .options
        .page_cache_bytes
        .unwrap_or_else(|| (budget.usage().limit / 2).min(512 << 20))
        .min(budget.usage().limit);
    // Retain already-encoded W16 pages during cold open for small/medium GDS files strictly
    // within budget headroom (<= 25% of budget, <= page_limit, <= 128 MiB). Skip prewarm for
    // large (>256 MiB or >page_limit/2) chips to avoid RSS spikes and Frame-1 eviction churn.
    let warm_cap = warm_pages_cap(gds.stamp.0, budget.usage().limit, page_limit);
    let warm_collector = WarmPageCollector::new(warm_cap);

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
        let init_allowance = if large { 90_000 } else { 160_000 };
        let init_root_reserve = 8000usize;
        for (id, &(s_idx, _)) in order.iter().enumerate() {
            monitor.check()?;
            let s = &structures[s_idx];
            let is_root = !targets.contains(s.name.as_ref());
            let cap = raw_edge_cap(is_root, ctx.allowance, ctx.root_reserve, large)
                .min(max_in_flight_edges)
                .min(max_possible_refs(s));
            let row = if let Some(ranges) = eligible_split_ranges(
                s,
                is_root,
                init_allowance,
                init_root_reserve,
                large,
                max_in_flight_edges,
                placement_bytes,
                budget_cap_bytes,
            ) {
                let pre_tables = build_pre_tables(s).inspect_err(|_| monitor.fail())?;
                #[cfg(test)]
                flat_split_slices.fetch_add(ranges.len() as u64, Ordering::Relaxed);
                let shared_refs_seen = AtomicUsize::new(0);
                let mut slice_results = Vec::with_capacity(ranges.len());
                for range in &ranges {
                    monitor.check()?;
                    let sr = scan_flat_slice(
                        &local,
                        &direct,
                        *range,
                        &pre_tables,
                        &name_to_id,
                        cap,
                        &shared_refs_seen,
                        scan_window,
                        monitor,
                        &live_in_flight,
                        &peak_placement_bytes,
                        &warm_collector,
                        &mut scratch,
                    )
                    .inspect_err(|_| monitor.fail())?;
                    slice_results.push(sr);
                }
                match assemble_flat_slices(
                    pre_tables,
                    slice_results,
                    cap,
                    &live_in_flight,
                    &peak_placement_bytes,
                    &warm_collector,
                    monitor,
                )
                .inspect_err(|_| monitor.fail())?
                {
                    Some(scanned) => scanned,
                    None => scan(
                        &local,
                        &direct,
                        s,
                        &name_to_id,
                        cap,
                        scan_window,
                        monitor,
                        &live_in_flight,
                        &peak_placement_bytes,
                        &warm_collector,
                        &mut scratch,
                    )
                    .inspect_err(|_| monitor.fail())?,
                }
            } else {
                scan(
                    &local,
                    &direct,
                    s,
                    &name_to_id,
                    cap,
                    scan_window,
                    monitor,
                    &live_in_flight,
                    &peak_placement_bytes,
                    &warm_collector,
                    &mut scratch,
                )
                .inspect_err(|_| monitor.fail())?
            };
            let _ = ctx.commit(s, is_root, row, &live_in_flight)?;
            let _ = id;
        }
        let roots_names: Vec<Vec<u8>> = roots.iter().map(|r| r.name.to_vec()).collect();
        let nodes_owned: BTreeMap<Vec<u8>, (u32, Extent)> =
            ctx.nodes.into_iter().map(|(k, v)| (k.to_vec(), v)).collect();
        (
            (
                ctx.builder,
                ctx.pack,
                ctx.segments,
                ctx.cells,
                ctx.shape_layers,
                ctx.stats,
                nodes_owned,
                ctx.warm_pages,
            ),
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
            let split_plans = match build_split_plans(
                structures,
                &order,
                &is_root,
                init_allowance,
                init_root_reserve,
                large,
                max_in_flight_edges,
                placement_bytes,
                budget_cap_bytes,
            ) {
                Ok(plans) => plans,
                Err(e) => {
                    return Err(finish_err_before_scan(e, hash_handle, &mut outer_panic_guard));
                }
            };
            #[cfg(test)]
            {
                let split_slice_total: u64 = split_plans
                    .iter()
                    .filter_map(|p| p.as_ref())
                    .map(|p| p.ranges.len() as u64)
                    .sum();
                flat_split_slices.store(split_slice_total, Ordering::Relaxed);
            }
            let total_work_units: usize =
                split_plans.iter().map(|p| p.as_ref().map_or(1, |plan| plan.ranges.len())).sum();
            let sched = Scheduler::new(
                structures,
                &order,
                &is_root,
                &by_size,
                &split_plans,
                large,
                init_allowance,
                init_root_reserve,
                budget_cap_bytes,
                max_in_flight_edges,
                placement_bytes,
            );
            let worker_count = monitor.workers().min(total_work_units).max(1);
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
                        while let Some(unit) = sched.next_task(monitor) {
                            match unit {
                                WorkUnit::Whole { id, cap, worst } => {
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
                                        &warm_collector,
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
                                WorkUnit::FlatSlice { id, slice_idx, cap, worst } => {
                                    let Some(plan) = &split_plans[id] else {
                                        monitor.fail();
                                        sched.fail_task(worst, "missing split plan".into());
                                        break;
                                    };
                                    let range = plan.ranges[slice_idx];
                                    let slice_res = match scan_flat_slice(
                                        &local,
                                        &direct,
                                        range,
                                        &plan.pre_tables,
                                        &name_to_id,
                                        cap,
                                        &plan.shared_refs_seen,
                                        scan_window,
                                        monitor,
                                        &live_in_flight,
                                        &peak_placement_bytes,
                                        &warm_collector,
                                        &mut scratch,
                                    ) {
                                        Ok(res) => res,
                                        Err(e) => {
                                            let mut acc =
                                                plan.acc.lock().unwrap_or_else(|e| e.into_inner());
                                            acc.aborted = true;
                                            acc.results.clear();
                                            drop(acc);
                                            monitor.fail();
                                            sched.fail_task(worst, e);
                                            break;
                                        }
                                    };
                                    let completed = {
                                        let mut acc =
                                            plan.acc.lock().unwrap_or_else(|e| e.into_inner());
                                        if acc.aborted {
                                            None
                                        } else {
                                            acc.results[slice_idx] = Some(slice_res);
                                            acc.remaining -= 1;
                                            if acc.remaining == 0 {
                                                Some(std::mem::take(&mut acc.results))
                                            } else {
                                                None
                                            }
                                        }
                                    };
                                    if let Some(slots) = completed {
                                        let results: Vec<FlatSliceResult<'_>> =
                                            slots.into_iter().flatten().collect();
                                        if results.len() != plan.ranges.len() {
                                            monitor.fail();
                                            sched.fail_task(
                                                worst,
                                                "incomplete flat slice set".into(),
                                            );
                                            break;
                                        }
                                        let assembled = assemble_flat_slices(
                                            plan.pre_tables.clone(),
                                            results,
                                            cap,
                                            &live_in_flight,
                                            &peak_placement_bytes,
                                            &warm_collector,
                                            monitor,
                                        );
                                        match assembled {
                                            Ok(Some(row)) => sched.finish_task(id, worst, row),
                                            Ok(None) => {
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
                                                    &warm_collector,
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
                                            Err(e) => {
                                                monitor.fail();
                                                sched.fail_task(worst, e);
                                                break;
                                            }
                                        }
                                    }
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
                    (
                        ctx.builder,
                        ctx.pack,
                        ctx.segments,
                        ctx.cells,
                        ctx.shape_layers,
                        ctx.stats,
                        nodes_owned,
                        ctx.warm_pages,
                    ),
                    digest,
                    base,
                ))
            })?;
            let roots_names: Vec<Vec<u8>> = roots.iter().map(|r| r.name.to_vec()).collect();
            Ok((ctx_tuple, dbu, digest, base, roots_names))
        })?
    };

    let (mut builder, pack, segments, mut cells, shape_layers, stats, names, mut warm_pages) = ctx;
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
    for (id, sl) in shape_layers.into_iter().enumerate() {
        if let Some(set) = sl {
            cells[id].shape_layer_words = Some(crate::planner::pack_layer_words(&graph, &set));
        }
    }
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
    // Trim warm pages if the encoded sidecar itself consumed most of the budget.
    let max_warm_after_sidecar =
        (budget.usage().limit / 2).saturating_sub(bytes.len() as u64).min(warm_cap);
    let mut warm_total = 0u64;
    let mut keep = 0usize;
    for wp in &warm_pages {
        let sz = wp.accounted_bytes();
        if warm_total.saturating_add(sz) > max_warm_after_sidecar {
            break;
        }
        warm_total += sz;
        keep += 1;
    }
    warm_pages.truncate(keep);
    Ok((
        PreparedData {
            file: std::sync::Arc::new(gds),
            graph,
            payloads,
            segments,
            bytes: std::sync::Arc::new(bytes),
            index,
            decoded_charge: None,
            skeleton,
            cells: std::sync::Arc::new(cells),
            names,
            stats: std::sync::Arc::new(stats),
            warm_pages,
            #[cfg(test)]
            flat_split_slices: flat_split_slices.load(Ordering::Relaxed),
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

#[cfg(test)]
fn resolve_chunk_draft(draft: ChunkDraft, cells: &[CellInfo]) -> Chunk {
    resolve_chunk_draft_with_shapes(draft, cells).0
}

fn resolve_chunk_draft_with_shapes(mut draft: ChunkDraft, cells: &[CellInfo]) -> (Chunk, Extent) {
    let mut shape_extent = Extent::Empty;
    for ((child, key), group) in draft.groups {
        let cell = &cells[child as usize];
        let mut resolved_full = Extent::Empty;
        match cell.extent {
            Extent::Empty => {}
            Extent::Unknown => {
                draft.chunk.extent = Extent::Unknown;
                draft.chunk.max_span = u64::MAX;
                resolved_full = Extent::Unknown;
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
                    resolved_full = Extent::Known(bounds);
                    draft.chunk.extent = union(draft.chunk.extent, resolved_full);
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
                    resolved_full = Extent::Unknown;
                }
            }
        }
        if !cell.has_subtree_text {
            shape_extent = union(shape_extent, resolved_full);
        } else {
            match cell.shape_extent {
                Extent::Empty => {}
                Extent::Unknown => shape_extent = Extent::Unknown,
                Extent::Known(sb) => {
                    if let Some((local_min, local_max)) = local_transformed_box(sb, key)
                        && let (Ok(min0), Ok(min1), Ok(max0), Ok(max1)) = (
                            i64::try_from(local_min[0] + i128::from(group.min_shift[0])),
                            i64::try_from(local_min[1] + i128::from(group.min_shift[1])),
                            i64::try_from(local_max[0] + i128::from(group.max_shift[0])),
                            i64::try_from(local_max[1] + i128::from(group.max_shift[1])),
                        )
                    {
                        shape_extent = union(
                            shape_extent,
                            Extent::Known(Bounds { min: [min0, min1], max: [max0, max1] }),
                        );
                    } else {
                        shape_extent = Extent::Unknown;
                    }
                }
            }
        }
    }
    (draft.chunk, shape_extent)
}

struct WarmPageCollector {
    cap: u64,
    used: AtomicU64,
}

impl WarmPageCollector {
    fn new(cap: u64) -> Self {
        Self { cap, used: AtomicU64::new(0) }
    }

    fn try_claim(&self, bytes: u64) -> bool {
        if bytes == 0 || bytes > self.cap {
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

    fn release(&self, bytes: u64) {
        if bytes > 0 {
            self.used.fetch_sub(bytes, Ordering::AcqRel);
        }
    }
}

struct CapturedGuard<'a> {
    warm: &'a WarmPageCollector,
    items: Vec<(Hash, std::sync::Arc<[u8]>)>,
    claimed: u64,
}

impl<'a> CapturedGuard<'a> {
    fn new(warm: &'a WarmPageCollector) -> Self {
        Self { warm, items: Vec::new(), claimed: 0 }
    }

    fn push(&mut self, h: Hash, bytes: &[u8]) {
        let len = bytes.len() as u64;
        if self.warm.try_claim(len) {
            self.claimed = self.claimed.saturating_add(len);
            self.items.push((h, std::sync::Arc::<[u8]>::from(bytes)));
        }
    }

    fn finish(mut self) -> (Vec<(Hash, std::sync::Arc<[u8]>)>, u64) {
        let items = std::mem::take(&mut self.items);
        let claimed = self.claimed;
        self.claimed = 0;
        (items, claimed)
    }
}

impl Drop for CapturedGuard<'_> {
    fn drop(&mut self) {
        self.warm.release(self.claimed);
    }
}

struct Scanned {
    stats: Stats,
    segment: Segment,
    pages: Vec<Range<u64>>,
    page_spans: Vec<u64>,
    warm_pages: Vec<parallel::WarmPage>,
    counts: [u64; 7],
    strclass: Option<u16>,
    edges: Vec<Placement>,
    chunks: Vec<ChunkDraft>,
    multiplicity: BTreeMap<u32, (u64, f64, bool)>,
    own_max_text_mag_um: f32,
    own_has_default_text: bool,
    own_has_abs_mag_text: bool,
    own_shape_extent: Extent,
    own_shape_layers: Vec<Layer>,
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
    warm: &WarmPageCollector,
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
    let mut captured = CapturedGuard::new(warm);
    let mut builder = SegmentBuilder::with_scratch(
        |h, page_bytes: &[u8]| {
            events.push((h, cursor.get(), span.replace(0)));
            if page_bytes.len() <= laylark_record::PAGE_SIZE {
                captured.push(h, page_bytes);
            }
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
                    spill_edges_into_chunks(&mut edges, &mut chunks);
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
    let (own_shape_extent, own_shape_layers) =
        if counts[2] > 0 { builder.shape_summary() } else { (Extent::Empty, Vec::new()) };
    let (seg, seg_scratch) = builder.finish_with_scratch()?;
    let (captured_items, captured_claimed) = captured.finish();
    scratch.segment = seg_scratch;
    scratch.reader_buf = reader.into_buffer();
    let mut pages = Vec::new();
    let mut page_spans = Vec::new();
    let mut warm_pages = Vec::new();
    let mut kept_bytes = 0u64;
    let mut cap_cursor = 0usize;
    let mut events_iter = scratch.events.iter().copied();
    let mut from = start.unwrap_or_default();
    for (page_idx, page) in seg.directory().iter().enumerate() {
        let (_, end, max_span) =
            events_iter.find(|(h, _, _)| *h == page.hash).ok_or("missing sealed page")?;
        page_spans.push(max_span);
        pages.push(from..end);
        from = end;
        if let Some(rel) = captured_items[cap_cursor..]
            .iter()
            .position(|(h, b)| *h == page.hash && b.len() as u64 == u64::from(page.byte_length))
        {
            let idx = cap_cursor + rel;
            cap_cursor = idx + 1;
            let bytes = std::sync::Arc::clone(&captured_items[idx].1);
            let mut summary = seg.summarize_verified_page(page_idx, &bytes).ok();
            let sum_bytes = summary.as_ref().map_or(0, |s| s.allocated_bytes() as u64);
            if sum_bytes > 0 && !warm.try_claim(sum_bytes) {
                summary = None;
            }
            kept_bytes = kept_bytes.saturating_add(u64::from(page.byte_length));
            warm_pages.push(parallel::WarmPage {
                seg_hash: seg.hash(),
                page_hash: page.hash,
                len: u64::from(page.byte_length),
                page: std::sync::Arc::new(parallel::CachedPage::new(bytes, summary)),
            });
        }
    }
    if captured_claimed > kept_bytes {
        warm.release(captured_claimed - kept_bytes);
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
        warm_pages,
        counts,
        strclass,
        edges,
        chunks,
        multiplicity,
        own_max_text_mag_um,
        own_has_default_text,
        own_has_abs_mag_text,
        own_shape_extent,
        own_shape_layers,
        tracked_bytes,
    })
}

fn spill_edges_into_chunks(edges: &mut Vec<Placement>, chunks: &mut [ChunkDraft]) {
    let mut offset = 0usize;
    let total_existing = edges.len();
    for existing in chunks {
        let take = existing.chunk.count.min(total_existing - offset);
        for prev in &edges[offset..offset + take] {
            if let PlacementTransform::Gds { origin, transform, array } = prev.transform {
                existing.record_ref(prev.child, origin, transform, array);
            }
        }
        offset += take;
    }
    debug_assert_eq!(offset, total_existing);
    *edges = Vec::new();
}

struct FlatSliceResult<'a> {
    sealed: SealedSlice,
    pages: Vec<Range<u64>>,
    page_spans: Vec<u64>,
    captured: CapturedGuard<'a>,
    counts: [u64; 7],
    strclass: Option<u16>,
    stats: Stats,
    edges: Vec<Placement>,
    chunks: Vec<ChunkDraft>,
    multiplicity: BTreeMap<u32, (u64, f64, bool)>,
    spilled: bool,
    tracked: TrackedBytesGuard<'a>,
    own_max_text_mag_um: f32,
    own_has_default_text: bool,
    own_has_abs_mag_text: bool,
    own_shape_extent: Extent,
    own_shape_layers: Vec<Layer>,
}

fn split_plan_ranges(s: &StructureInfo) -> Vec<laylark_gds::ByteRange> {
    let mut ranges = Vec::with_capacity(s.split_offsets.len() + 1);
    let mut start = s.range.start;
    for &off in &s.split_offsets {
        ranges.push(laylark_gds::ByteRange { start, end: off });
        start = off;
    }
    ranges.push(laylark_gds::ByteRange { start, end: s.range.end });
    ranges
}

#[expect(clippy::too_many_arguments, reason = "deterministic budget-aware split gate")]
fn eligible_split_ranges(
    s: &StructureInfo,
    is_root: bool,
    init_allowance: usize,
    init_root_reserve: usize,
    large: bool,
    max_in_flight_edges: usize,
    placement_bytes: u64,
    budget_cap_bytes: u64,
) -> Option<Vec<laylark_gds::ByteRange>> {
    if s.split_offsets.is_empty() {
        return None;
    }
    let ranges = split_plan_ranges(s);
    if ranges.len() < 2 {
        return None;
    }
    let max_cap = raw_edge_cap(is_root, init_allowance, init_root_reserve, large)
        .min(max_in_flight_edges)
        .min(max_possible_refs(s));
    if split_worst_bytes(max_cap, ranges.len(), placement_bytes) > budget_cap_bytes {
        return None;
    }
    Some(ranges)
}

fn build_pre_tables(s: &StructureInfo) -> Build<SegmentTables> {
    let layers: Vec<Layer> = s.split_layers.iter().map(|&(l, d)| Layer(l, d)).collect();
    Ok(SegmentTables::new(layers, s.split_names.clone(), s.split_strings.clone())?)
}

#[expect(clippy::too_many_arguments, reason = "deterministic budget-aware split planner")]
fn build_split_plans<'a>(
    structures: &[StructureInfo],
    order: &[(usize, usize)],
    is_root: &[bool],
    init_allowance: usize,
    init_root_reserve: usize,
    large: bool,
    max_in_flight_edges: usize,
    placement_bytes: u64,
    budget_cap_bytes: u64,
) -> Build<Vec<Option<SplitPlan<'a>>>> {
    let mut plans = Vec::with_capacity(order.len());
    for (id, &(s_idx, _)) in order.iter().enumerate() {
        let s = &structures[s_idx];
        let Some(ranges) = eligible_split_ranges(
            s,
            is_root[id],
            init_allowance,
            init_root_reserve,
            large,
            max_in_flight_edges,
            placement_bytes,
            budget_cap_bytes,
        ) else {
            plans.push(None);
            continue;
        };
        let pre_tables = build_pre_tables(s)?;
        let k = ranges.len();
        plans.push(Some(SplitPlan {
            pre_tables,
            ranges,
            shared_refs_seen: AtomicUsize::new(0),
            acc: Mutex::new(SliceAccumulator {
                results: (0..k).map(|_| None).collect(),
                remaining: k,
                aborted: false,
            }),
        }));
    }
    Ok(plans)
}

#[expect(clippy::too_many_arguments, reason = "internal reusable-scratch slice scanner")]
fn scan_flat_slice<'a>(
    gds: &LocalReader<'_>,
    direct: &DirectSeqReader<'_>,
    range: laylark_gds::ByteRange,
    pre_tables: &SegmentTables,
    name_to_id: &BTreeMap<&[u8], u32>,
    cap: usize,
    shared_refs_seen: &AtomicUsize,
    scan_window: usize,
    monitor: &Monitor<'_>,
    live_in_flight: &'a AtomicU64,
    peak_placement_bytes: &AtomicU64,
    warm: &'a WarmPageCollector,
    scratch: &mut ScanScratch,
) -> Build<FlatSliceResult<'a>> {
    let placement_bytes = std::mem::size_of::<Placement>() as u64;
    let mut tracked = TrackedBytesGuard::new(live_in_flight);
    let mut stats = Stats::default();
    let mut progress = range.start;
    let slice_bytes = range.end.saturating_sub(range.start);
    let input = if slice_bytes > (1 << 20) { Input::Source(direct) } else { Input::Source(gds) };
    let window = if slice_bytes > (1 << 20) { scan_window } else { DEFAULT_WINDOW_BYTES };
    let mut reader = RawReader::with_buffer(
        input,
        range,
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
    let cursor = Cell::new(0);
    let span = Cell::new(0u64);
    let events = &mut scratch.events;
    events.clear();
    let mut captured = CapturedGuard::new(warm);
    let mut builder = SegmentBuilder::with_tables_and_scratch(
        |h, page_bytes: &[u8]| {
            events.push((h, cursor.get(), span.replace(0)));
            if page_bytes.len() <= laylark_record::PAGE_SIZE {
                captured.push(h, page_bytes);
            }
            Ok(())
        },
        pre_tables,
        std::mem::take(&mut scratch.segment),
    )?;
    let mut start = None;
    let mut counts = [0; 7];
    let mut strclass = None;
    let mut edges = Vec::new();
    let mut edges_active = cap > 0;
    let mut spilled = cap == 0;
    let mut ordinal = 0u64;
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
            if edges_active {
                let prev = shared_refs_seen.fetch_add(1, Ordering::Relaxed);
                if prev < cap {
                    if edges.len() == edges.capacity() {
                        // Bounded 1.5x step (<= cap - prev) keeps concurrent per-slice slack
                        // strictly inside `split_worst_bytes(cap, k, placement_bytes)`.
                        let remaining = (cap - edges.len()).min(cap - prev);
                        let step = (edges.capacity() / 2).max(32).min(remaining).max(1);
                        edges.try_reserve_exact(step)?;
                        tracked.update(&edges, placement_bytes, peak_placement_bytes);
                    }
                    edges.push(edge);
                } else {
                    edges_active = false;
                    spilled = true;
                    spill_edges_into_chunks(&mut edges, &mut chunks);
                    tracked.update(&edges, placement_bytes, peak_placement_bytes);
                    if let Some(last_draft) = chunks.last_mut() {
                        last_draft.record_ref(edge.child, origin, transform, array);
                    }
                }
            } else if let Some(last_draft) = chunks.last_mut() {
                last_draft.record_ref(edge.child, origin, transform, array);
            }
        }
        ordinal += 1;
    }
    monitor.advance(OpenStage::Scanning, range.end - progress, 0)?;
    for draft in &mut chunks {
        draft.chunk.children.sort_unstable();
        draft.chunk.children.dedup();
        draft.chunk.children.shrink_to_fit();
    }
    edges.shrink_to_fit();
    tracked.update(&edges, placement_bytes, peak_placement_bytes);
    let (own_shape_extent, own_shape_layers) = builder.shape_summary();
    let (sealed, seg_scratch) = builder.finish_slice_with_scratch(pre_tables)?;
    scratch.segment = seg_scratch;
    scratch.reader_buf = reader.into_buffer();
    let mut pages = Vec::with_capacity(sealed.directory().len());
    let mut page_spans = Vec::with_capacity(sealed.directory().len());
    let mut events_iter = scratch.events.iter().copied();
    let mut from = start.unwrap_or_default();
    for page in sealed.directory() {
        let (_, end, max_span) =
            events_iter.find(|(h, _, _)| *h == page.hash).ok_or("missing sealed page")?;
        page_spans.push(max_span);
        pages.push(from..end);
        from = end;
    }
    Ok(FlatSliceResult {
        sealed,
        pages,
        page_spans,
        captured,
        counts,
        strclass,
        stats,
        edges,
        chunks,
        multiplicity,
        spilled,
        tracked,
        own_max_text_mag_um,
        own_has_default_text,
        own_has_abs_mag_text,
        own_shape_extent,
        own_shape_layers,
    })
}

fn assemble_flat_slices<'a>(
    pre_tables: SegmentTables,
    slices: Vec<FlatSliceResult<'a>>,
    cap: usize,
    live_in_flight: &'a AtomicU64,
    peak_placement_bytes: &AtomicU64,
    warm: &'a WarmPageCollector,
    monitor: &Monitor<'_>,
) -> Build<Option<Scanned>> {
    if slices.iter().any(|s| !s.sealed.tables_unchanged()) {
        // Dropping `slices` releases all `CapturedGuard` and `TrackedBytesGuard` claims.
        return Ok(None);
    }
    let placement_bytes = std::mem::size_of::<Placement>() as u64;
    let total_pages: usize = slices.iter().map(|s| s.sealed.directory().len()).sum();
    let total_refs: u64 = slices.iter().map(|s| s.counts[5] + s.counts[6]).sum();
    let keep_edges = cap > 0 && total_refs <= cap as u64;
    debug_assert!(!keep_edges || slices.iter().all(|s| !s.spilled));

    let mut sealed_vec = Vec::with_capacity(slices.len());
    let mut pages = Vec::with_capacity(total_pages);
    let mut page_spans = Vec::with_capacity(total_pages);
    let mut slice_captures = Vec::with_capacity(slices.len());
    let mut counts = [0u64; 7];
    let mut strclass = None;
    let mut stats = Stats::default();
    let mut chunks = Vec::with_capacity(slices.iter().map(|s| s.chunks.len()).sum());
    let mut multiplicity = BTreeMap::<u32, (u64, f64, bool)>::new();
    let mut own_max_text_mag_um = 0.0f32;
    let mut own_has_default_text = false;
    let mut own_has_abs_mag_text = false;
    let mut own_shape_extent = Extent::Empty;
    let mut own_shape_layers_set = BTreeSet::new();

    let mut assembled_tracked = TrackedBytesGuard::new(live_in_flight);
    let non_empty_edge_slices = slices.iter().filter(|s| !s.edges.is_empty()).count();
    let mut edges = Vec::new();
    if keep_edges && non_empty_edge_slices >= 2 {
        edges.try_reserve_exact(usize::try_from(total_refs)?)?;
        assembled_tracked.update(&edges, placement_bytes, peak_placement_bytes);
    }

    let mut elem_offset = 0u64;
    for mut slice in slices {
        let slice_elems = slice.sealed.element_count();
        let page_count = slice.sealed.directory().len();
        sealed_vec.push(slice.sealed);
        pages.extend(slice.pages);
        page_spans.extend(slice.page_spans);
        slice_captures.push((page_count, slice.captured));
        for (dst, src) in counts.iter_mut().zip(slice.counts) {
            *dst += src;
        }
        if strclass.is_none() {
            strclass = slice.strclass;
        }
        stats.non_d4 += slice.stats.non_d4;
        stats.max_array = stats.max_array.max(slice.stats.max_array);
        stats.large_arrays += slice.stats.large_arrays;
        stats.fractional += slice.stats.fractional;
        for (child, (times, max_mag, abs_mag)) in slice.multiplicity {
            let mult = multiplicity.entry(child).or_insert((0, 0.0, false));
            mult.0 += times;
            mult.1 = mult.1.max(max_mag);
            mult.2 |= abs_mag;
        }
        for draft in &mut slice.chunks {
            draft.chunk.ordinal += elem_offset;
        }
        if keep_edges {
            if non_empty_edge_slices == 1 && !slice.edges.is_empty() {
                for edge in &mut slice.edges {
                    if let PlacementElements::Reference { element, .. } = &mut edge.elements {
                        *element += elem_offset;
                    }
                }
                edges = slice.edges;
                assembled_tracked = slice.tracked;
            } else {
                for mut edge in slice.edges {
                    if let PlacementElements::Reference { element, .. } = &mut edge.elements {
                        *element += elem_offset;
                    }
                    edges.push(edge);
                }
                drop(slice.tracked);
            }
        } else {
            if !slice.spilled && !slice.edges.is_empty() {
                spill_edges_into_chunks(&mut slice.edges, &mut slice.chunks);
            }
            drop(slice.edges);
            drop(slice.tracked);
        }
        chunks.extend(slice.chunks);
        own_max_text_mag_um = own_max_text_mag_um.max(slice.own_max_text_mag_um);
        own_has_default_text |= slice.own_has_default_text;
        own_has_abs_mag_text |= slice.own_has_abs_mag_text;
        own_shape_extent = union(own_shape_extent, slice.own_shape_extent);
        own_shape_layers_set.extend(slice.own_shape_layers);
        elem_offset += slice_elems;
    }

    let seg = Segment::assemble_slices(pre_tables, sealed_vec)?;
    for edge in &mut edges {
        if let PlacementElements::Reference { element, page } = &mut edge.elements {
            *page = u32::try_from(seg.page_for_element(*element).ok_or("missing reference page")?)?;
        }
    }
    edges.shrink_to_fit();
    assembled_tracked.update(&edges, placement_bytes, peak_placement_bytes);
    let tracked_bytes = assembled_tracked.disarm();

    let mut warm_pages = Vec::new();
    let mut page_base = 0usize;
    for (slice_page_count, captured_guard) in slice_captures {
        let (captured_items, captured_claimed) = captured_guard.finish();
        let mut kept_bytes = 0u64;
        let mut cap_cursor = 0usize;
        for local_idx in 0..slice_page_count {
            let global_idx = page_base + local_idx;
            let page = &seg.directory()[global_idx];
            if let Some(rel) = captured_items[cap_cursor..]
                .iter()
                .position(|(h, b)| *h == page.hash && b.len() as u64 == u64::from(page.byte_length))
            {
                let idx = cap_cursor + rel;
                cap_cursor = idx + 1;
                let bytes = std::sync::Arc::clone(&captured_items[idx].1);
                let mut summary = seg.summarize_verified_page(global_idx, &bytes).ok();
                let sum_bytes = summary.as_ref().map_or(0, |s| s.allocated_bytes() as u64);
                if sum_bytes > 0 && !warm.try_claim(sum_bytes) {
                    summary = None;
                }
                kept_bytes = kept_bytes.saturating_add(u64::from(page.byte_length));
                warm_pages.push(parallel::WarmPage {
                    seg_hash: seg.hash(),
                    page_hash: page.hash,
                    len: u64::from(page.byte_length),
                    page: std::sync::Arc::new(parallel::CachedPage::new(bytes, summary)),
                });
            }
        }
        if captured_claimed > kept_bytes {
            warm.release(captured_claimed - kept_bytes);
        }
        page_base += slice_page_count;
    }
    monitor.advance(OpenStage::Scanning, 0, 1)?;
    let own_shape_layers =
        if counts[2] > 0 { own_shape_layers_set.into_iter().collect() } else { Vec::new() };
    Ok(Some(Scanned {
        stats,
        segment: seg,
        pages,
        page_spans,
        warm_pages,
        counts,
        strclass,
        edges,
        chunks,
        multiplicity,
        own_max_text_mag_um,
        own_has_default_text,
        own_has_abs_mag_text,
        own_shape_extent,
        own_shape_layers,
        tracked_bytes,
    }))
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
            laylark_view::budget::Usage { limit: 128 << 20, ..Default::default() },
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

    #[test]
    fn async_llcache_reopen_clear_and_initial_page_cache_prewarm_work_deterministically() {
        use crate::{
            EngineMode, Fill, GdsCacheConfig, OpenProgress, OpenStage, ResolvedPass, RgbaEngines,
            RgbaRenderRequest, RgbaStage, StyleSnapshot, gds_cache_clear, gds_cache_stats,
        };
        use laylark_view::{query::ObjectFilter, session::Ratio};
        use std::sync::{Arc, Mutex, atomic::AtomicBool};

        let rect_boundary = |layer: i16, x0: i32, y0: i32, x1: i32, y1: i32| {
            let mut out = Vec::new();
            out.extend(rec(0x08, 0, &[]));
            out.extend(i16_rec(0x0d, &[layer]));
            out.extend(i16_rec(0x0e, &[0]));
            out.extend(i32_rec(0x10, &[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]));
            out.extend(rec(0x11, 0, &[]));
            out
        };
        let mut leaf_body = Vec::new();
        for i in 0..80i32 {
            leaf_body.extend(rect_boundary(
                1,
                (i % 10) * 20,
                (i / 10) * 20,
                (i % 10) * 20 + 12,
                (i / 10) * 20 + 12,
            ));
        }
        let mut top_body = Vec::new();
        for i in 0..8i32 {
            top_body.extend(sref_to(b"LEAF", i * 300, 0, None, None, None));
        }
        let raw_gds =
            build_library(&[wrap_cell(b"LEAF", &leaf_body), wrap_cell(b"TOP", &top_body)]);
        let gds = TempGds::write("async-llcache-warm", &raw_gds);
        let cache_dir = std::env::temp_dir().join(format!(
            "laylark-async-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();

        let budget = Budget::new(
            laylark_view::budget::Usage { limit: 128 << 20, ..Default::default() },
            None,
        )
        .unwrap();
        let stages = Arc::new(Mutex::new(Vec::<OpenProgress>::new()));
        let stages_cb = Arc::clone(&stages);
        let opts = GdsOptions {
            workers: Some(2),
            page_cache_bytes: Some(32 << 20),
            cache: Some(GdsCacheConfig { dir: cache_dir.clone(), max_bytes: 32 << 20 }),
            progress: Some(Arc::new(move |p| stages_cb.lock().unwrap().push(p))),
            ..Default::default()
        };

        // 1. Cold open populates initial warm pages (counted in page_cache_usage) and starts
        //    non-blocking .llcache write.
        let mut cold = GdsDesign::open_with_options(&budget, gds.0.clone(), opts.clone()).unwrap();
        let (warm_before, limit_before) = cold.page_cache_usage();
        assert!(warm_before > 0, "cold open must account retained warm_pages in page_cache_usage");
        assert!(warm_before <= limit_before);
        // Shrinking runtime limit trims excess warm_pages cleanly, then restoring retains headroom.
        let tight = warm_before / 2;
        cold.set_runtime_limits(tight);
        assert!(
            cold.page_cache_usage().0 <= tight,
            "set_runtime_limits must trim warm_pages to new cap"
        );
        cold.set_runtime_limits(32 << 20);
        drop(cold);
        let _ = gds_cache_clear(&cache_dir).unwrap();

        let cold = GdsDesign::open_with_options(&budget, gds.0.clone(), opts.clone()).unwrap();
        assert!(cold.page_cache_usage().0 > 0);
        // Frame 1 render should hit prewarmed PageCache with zero page rebuilds/misses and
        // clear the design's unhanded-off warm_pages slot.
        let engines = RgbaEngines::default();
        let req = RgbaRenderRequest {
            root: None,
            max_depth: None,
            generation: "warm-f1".into(),
            token: 1,
            attempt: 1,
            dbu_per_px: Ratio { num: 10, den: 1 },
            anchor_dbu: [1000, 100],
            anchor_world_px: [0, 0],
            rect_rel_px: [-128, -64, 128, 64],
            ks: 1,
            precision_px: 1,
            stage: RgbaStage::Center,
            engine_mode: EngineMode::Cached,
            exact_strict: false,
            viewport_override: None,
            object_filter: ObjectFilter::default(),
            style: StyleSnapshot {
                background: [10, 10, 10],
                passes: vec![ResolvedPass {
                    layers: vec![laylark_record::Layer(1, 0)],
                    fill: Some(Fill::new([200, 50, 50], 1.0f64.to_bits(), |s, _| s)),
                    frame: Some([255, 100, 100]),
                    width: 1,
                    ..Default::default()
                }],
                ..Default::default()
            },
        };
        let cancel = AtomicBool::new(false);
        let summary = cold.render_rgba(&engines, &req, 64 << 20, 2, &cancel, &|_| {}).unwrap();
        assert!(!summary.cancelled && summary.degraded_layers.is_empty());
        assert_eq!(cold.page_cache_usage().0, 0, "warm_pages must be handed off on Frame 1");
        let cache_stats = engines.cache_stats();
        assert!(cache_stats.entries_bytes > 0, "PageCache must retain prewarmed pages");
        assert!(cache_stats.hits > 0, "Frame 1 must hit prewarmed PageCache entries");
        assert_eq!(cache_stats.misses, 0, "Frame 1 must not miss prewarmed pages");
        assert_eq!(cache_stats.rebuilds, 0, "Frame 1 must not rebuild prewarmed pages");

        // Reusing an existing same-content PageCache on another cold-opened design must drop its
        // redundant warm_pages immediately instead of holding them until drop.
        let cold_reuse = GdsDesign::open_with_options(
            &budget,
            gds.0.clone(),
            GdsOptions { workers: Some(2), page_cache_bytes: Some(32 << 20), ..Default::default() },
        )
        .unwrap();
        assert!(cold_reuse.page_cache_usage().0 > 0);
        let _ = cold_reuse.render_rgba(&engines, &req, 64 << 20, 2, &cancel, &|_| {}).unwrap();
        assert_eq!(
            cold_reuse.page_cache_usage().0,
            0,
            "reusing existing same-content PageCache must immediately release redundant warm_pages"
        );
        drop(cold_reuse);

        // 2. Explicit wait_cache_write + gds_cache_stats confirms atomic .llcache with zero .tmp left.
        cold.wait_cache_write();
        let disk_stats = gds_cache_stats(&cache_dir, 32 << 20).unwrap();
        assert_eq!(disk_stats.entries, 1);
        assert!(disk_stats.total_bytes > 0);
        let leftover_tmp = std::fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.path().extension().is_some_and(|ext| ext == "tmp"));
        assert!(!leftover_tmp, "no orphaned .tmp file may remain after background cache write");

        // 3. Second open hits the warm .llcache deterministically (`cache_hit == true`).
        stages.lock().unwrap().clear();
        let warm = GdsDesign::open_with_options(&budget, gds.0.clone(), opts.clone()).unwrap();
        assert!(
            stages.lock().unwrap().iter().any(|p| p.stage == OpenStage::Ready && p.cache_hit),
            "second open must hit warm .llcache"
        );
        assert_eq!(cold.query_sidecar(), warm.query_sidecar());
        drop(warm);
        drop(cold);

        // 4. Clearing cache right after a cold open cancels/drains any in-flight background write
        //    so no cache file is resurrected after `gds_cache_clear` returns.
        let cleared = gds_cache_clear(&cache_dir).unwrap();
        assert_eq!(cleared.entries, 0);
        let cold2 = GdsDesign::open_with_options(&budget, gds.0.clone(), opts).unwrap();
        let after_clear = gds_cache_clear(&cache_dir).unwrap();
        assert_eq!(after_clear.entries, 0);
        cold2.wait_cache_write();
        assert_eq!(gds_cache_stats(&cache_dir, 32 << 20).unwrap().entries, 0);
        drop(cold2);

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn concurrent_save_async_and_gds_cache_clear_never_deadlock_or_resurrect() {
        use crate::{GdsCacheConfig, PreparedGds, gds_cache_clear, gds_cache_stats};
        use std::sync::{Arc, Barrier};

        // Build a ~2,400-rect GDS so background .llcache serialization + fsync overlaps with clear.
        let rect_boundary = |layer: i16, x0: i32, y0: i32, x1: i32, y1: i32| {
            let mut out = Vec::new();
            out.extend(rec(0x08, 0, &[]));
            out.extend(i16_rec(0x0d, &[layer]));
            out.extend(i16_rec(0x0e, &[0]));
            out.extend(i32_rec(0x10, &[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]));
            out.extend(rec(0x11, 0, &[]));
            out
        };
        let mut cells = Vec::new();
        let mut top_body = Vec::new();
        for c in 0..8i32 {
            let name = format!("C{c:02}");
            let mut body = Vec::new();
            for i in 0..300i32 {
                let x = (i % 20) * 20;
                let y = (i / 20) * 20;
                body.extend(rect_boundary((c as i16) + 1, x, y, x + 12, y + 12));
            }
            cells.push(wrap_cell(name.as_bytes(), &body));
            top_body.extend(sref_to(name.as_bytes(), c * 500, 0, None, None, None));
        }
        cells.push(wrap_cell(b"TOP", &top_body));
        let raw_gds = build_library(&cells);
        let gds = TempGds::write("concurrent-clear", &raw_gds);
        let cache_dir = std::env::temp_dir().join(format!(
            "laylark-conc-clear-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();

        let opts = GdsOptions {
            workers: Some(2),
            cache: Some(GdsCacheConfig { dir: cache_dir.clone(), max_bytes: 32 << 20 }),
            ..Default::default()
        };

        // Interleave concurrent cold opens (`save_async`) with `gds_cache_clear` across 10 rounds.
        // Any AB-BA deadlock between DIRECTORY and PENDING_WRITES would hang immediately.
        for round in 0..10u64 {
            let barrier = Arc::new(Barrier::new(2));
            let b_clear = Arc::clone(&barrier);
            let dir_clear = cache_dir.clone();
            let clearer = std::thread::spawn(move || {
                b_clear.wait();
                if round % 3 == 1 {
                    std::thread::sleep(std::time::Duration::from_micros(250));
                } else if round % 3 == 2 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                gds_cache_clear(&dir_clear).unwrap()
            });

            let prepared = PreparedGds::prepare(gds.0.clone(), opts.clone(), 128 << 20).unwrap();
            barrier.wait();
            let cleared = clearer.join().unwrap();
            assert_eq!(cleared.entries, 0, "clear must report 0 entries (round {round})");
            prepared.wait_cache_write();
            drop(prepared);

            // Because `gds_cache_clear` ran after `PreparedGds::prepare` captured `clear_epoch`
            // and started `save_async`, the background write must NEVER resurrect a cache entry.
            let stats = gds_cache_stats(&cache_dir, 32 << 20).unwrap();
            assert_eq!(
                stats.entries, 0,
                "stale save_async resurrected a .llcache entry after gds_cache_clear (round {round})"
            );
            let has_tmp = std::fs::read_dir(&cache_dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.path().extension().is_some_and(|ext| ext == "tmp"));
            assert!(!has_tmp, "orphaned .tmp remained after cancelled save_async (round {round})");
        }

        // A subsequent fresh open after all clears completes cleanly and writes a valid cache.
        let fresh = PreparedGds::prepare(gds.0.clone(), opts, 128 << 20).unwrap();
        fresh.wait_cache_write();
        assert_eq!(gds_cache_stats(&cache_dir, 32 << 20).unwrap().entries, 1);
        drop(fresh);

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn giant_flat_structure_parallel_slices_match_1t_deterministically_with_compat_warnings_and_cancel()
     {
        use crate::OpenStage;
        use laylark_gds::ReadPolicy;
        use std::sync::{Arc, atomic::AtomicBool};

        let rect_boundary = |layer: i16, dtype: i16, x0: i32, y0: i32, x1: i32, y1: i32| {
            let mut out = Vec::new();
            out.extend(rec(0x08, 0, &[]));
            out.extend(i16_rec(0x0d, &[layer]));
            out.extend(i16_rec(0x0e, &[dtype]));
            out.extend(i32_rec(0x10, &[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]));
            out.extend(rec(0x11, 0, &[]));
            out
        };
        let plain_text = |layer: i16, ttype: i16, x: i32, y: i32, text: &[u8]| {
            let mut out = Vec::new();
            out.extend(rec(0x0c, 0, &[]));
            out.extend(i16_rec(0x0d, &[layer]));
            out.extend(i16_rec(0x16, &[ttype]));
            out.extend(i32_rec(0x10, &[x, y]));
            out.extend(str_rec(0x19, text));
            out.extend(rec(0x11, 0, &[]));
            out
        };
        // Oversized >10 KiB closed polygon (> PAGE_SIZE / 2) to exercise `IndexingGuard` +
        // `begin_gds_element` external blob streaming across parallel slices.
        let oversized_polygon = |layer: i16, base_x: i32| {
            let mut pts = Vec::with_capacity(1400 * 2);
            for i in 0..700i32 {
                pts.push(base_x + i * 2);
                pts.push(0);
            }
            for i in (0..700i32).rev() {
                pts.push(base_x + i * 2);
                pts.push(50);
            }
            pts.push(base_x);
            pts.push(0);
            let mut out = Vec::new();
            out.extend(rec(0x08, 0, &[]));
            out.extend(i16_rec(0x0d, &[layer]));
            out.extend(i16_rec(0x0e, &[0]));
            out.extend(i32_rec(0x10, &pts));
            out.extend(rec(0x11, 0, &[]));
            out
        };

        // Part A: ~180 KiB single-structure flat GDS containing STRCLASS, canonical rects,
        // non-canonical reordered boundaries, plain TEXT, attributed TEXT with MAG=0 +
        // non-normalized zero Real8 ANGLE, and an oversized external-blob polygon.
        let mut body = Vec::new();
        body.extend(rec(0x34, 1, &0x0001u16.to_be_bytes())); // STRCLASS
        for i in 0..2400i32 {
            let l = (i % 4) as i16 + 1;
            let d = (i % 2) as i16;
            let x = (i % 60) * 30;
            let y = (i / 60) * 30;
            body.extend(rect_boundary(l, d, x, y, x + 20, y + 20));
            if i == 400 {
                body.extend(plain_text(6, 0, x, y, b"NET_CLK"));
                body.extend(plain_text(6, 0, x + 5, y, b"PIN_1"));
            }
            if i == 900 {
                let nonnorm_zero: [u8; 8] = [0x41, 0, 0, 0, 0, 0, 0, 0];
                body.extend(rec(0x0c, 0, &[]));
                body.extend(i16_rec(0x0d, &[7]));
                body.extend(i16_rec(0x16, &[0]));
                body.extend(rec(0x1a, 1, &0u16.to_be_bytes()));
                body.extend(rec(0x1b, 5, &[0; 8]));
                body.extend(rec(0x1c, 5, &nonnorm_zero));
                body.extend(i32_rec(0x10, &[x, y]));
                body.extend(str_rec(0x19, b"COMPAT_WARN"));
                body.extend(rec(0x11, 0, &[]));
            }
            if i == 1500 {
                body.extend(oversized_polygon(8, 2000));
            }
            if i == 1900 {
                // Non-canonical BOUNDARY with PROPATTR/PROPVALUE -> raw row fallback path.
                body.extend(rec(0x08, 0, &[]));
                body.extend(i16_rec(0x0d, &[9]));
                body.extend(i16_rec(0x0e, &[2]));
                body.extend(i32_rec(0x10, &[x, y, x + 15, y, x + 15, y + 15, x, y + 15, x, y]));
                body.extend(i16_rec(0x2b, &[7]));
                body.extend(str_rec(0x2c, b"P1"));
                body.extend(rec(0x11, 0, &[]));
            }
        }
        let raw_gds = build_library(&[wrap_cell(b"GIANT", &body)]);
        let gds = TempGds::write("giant-flat-slices", &raw_gds);
        let budget = Budget::new(
            laylark_view::budget::Usage { limit: 128 << 20, ..Default::default() },
            None,
        )
        .unwrap();

        // Strict policy must still reject the TEXT MAG=0 inside the giant flat cell.
        {
            let opts = GdsOptions {
                workers: Some(4),
                read_policy: ReadPolicy::Strict,
                ..Default::default()
            };
            let file = FileSource::open(&gds.0).unwrap();
            let monitor = Monitor::new(&opts, file.stamp.0);
            assert!(record_with_split(&budget, file, &monitor, 64 << 10, 16 << 10).is_err());
        }

        // TapeoutCompat across 1T, 4T, 8T must produce 100% byte-identical PreparedData.
        let run_split = |workers: usize| {
            let opts = GdsOptions {
                workers: Some(workers),
                read_policy: ReadPolicy::TapeoutCompat,
                ..Default::default()
            };
            let file = FileSource::open(&gds.0).unwrap();
            let monitor = Monitor::new(&opts, file.stamp.0);
            let res = record_with_split(&budget, file, &monitor, 64 << 10, 16 << 10).unwrap();
            let slices = res.0.flat_split_slices;
            assert!(slices >= 4, "expected >= 4 flat slices at workers={workers}, got {slices}");
            res
        };
        let (p1, dbu1, md5_1, base1) = run_split(1);
        let (p4, dbu4, md5_4, base4) = run_split(4);
        let (p8, dbu8, md5_8, base8) = run_split(8);

        assert_eq!(dbu1, dbu4);
        assert_eq!(dbu1, dbu8);
        assert_eq!(md5_1, md5_4);
        assert_eq!(md5_1, md5_8);
        assert_eq!(base1, base4);
        assert_eq!(base1, base8);
        assert_eq!(p1.skeleton, p4.skeleton);
        assert_eq!(p1.skeleton, p8.skeleton);
        assert_eq!(p1.bytes, p4.bytes, "sidecar bytes differ between 1T and 4T");
        assert_eq!(p1.bytes, p8.bytes, "sidecar bytes differ between 1T and 8T");
        assert_eq!(p1.cells[1].own, p4.cells[1].own);
        assert_eq!(p1.cells[1].own, p8.cells[1].own);
        assert_eq!(p1.cells[1].page_spans, p4.cells[1].page_spans);
        assert_eq!(p1.cells[1].page_spans, p8.cells[1].page_spans);
        assert_eq!(p1.index.structures[&1].pages, p4.index.structures[&1].pages);
        assert_eq!(p1.index.structures[&1].pages, p8.index.structures[&1].pages);

        // Every page recorded in the assembled segment (including slice boundary pages and the
        // external-blob page) must rebuild from disk via `rebuild_page_with_summary` identically.
        let seg_hash = p4.index.structures[&1].segment;
        let seg = &p4.segments[&seg_hash];
        let pages = &p4.index.structures[&1].pages;
        assert_eq!(pages.len(), seg.directory().len());
        for (page_idx, range) in pages.iter().enumerate() {
            let slice = &raw_gds[range.start as usize..range.end as usize];
            let (rebuilt, summary) =
                seg.rebuild_page_with_summary(page_idx, slice, p4.file.as_ref()).unwrap();
            let validated = seg.validate_page(page_idx, &rebuilt).unwrap();
            assert_eq!(summary.layers(), validated.layers());
        }

        // Mid-scan cancellation at 4T must abort cleanly with Interrupted and zero deadlock.
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_cb = Arc::clone(&cancel);
        let cancel_opts = GdsOptions {
            workers: Some(4),
            read_policy: ReadPolicy::TapeoutCompat,
            cancel: Some(cancel),
            progress: Some(Arc::new(move |p| {
                if p.stage == OpenStage::Scanning {
                    cancel_cb.store(true, Ordering::Relaxed);
                }
            })),
            ..Default::default()
        };
        let file_cancel = FileSource::open(&gds.0).unwrap();
        let monitor_cancel = Monitor::new(&cancel_opts, file_cancel.stamp.0);
        let cancel_err =
            record_with_split(&budget, file_cancel, &monitor_cancel, 64 << 10, 16 << 10)
                .err()
                .expect("cancelled split scan must fail");
        assert!(is_interrupted(cancel_err.as_ref()), "expected Interrupted, got {cancel_err}");

        // Part B: Real >16 MiB default-threshold single-structure flat GDS open at 1T vs 4T.
        // 270,000 canonical 64-byte rectangles = ~17.28 MiB -> splits into >= 4 slices under
        // DEFAULT_SPLIT_THRESHOLD_BYTES (16 MiB) / DEFAULT_SPLIT_STRIDE_BYTES (4 MiB).
        let mut big_body = Vec::with_capacity(270_000 * 64);
        for i in 0..270_000i32 {
            let x = (i % 1000) * 20;
            let y = (i / 1000) * 20;
            big_body.extend(rect_boundary((i % 3) as i16 + 1, 0, x, y, x + 12, y + 12));
        }
        let big_gds_bytes = build_library(&[wrap_cell(b"MEGAFLAT", &big_body)]);
        drop(big_body);
        assert!(big_gds_bytes.len() > DEFAULT_SPLIT_THRESHOLD_BYTES as usize);
        let big_gds = TempGds::write("mega-flat-17m", &big_gds_bytes);
        drop(big_gds_bytes);

        let d1 = GdsDesign::open_with_options(
            &budget,
            big_gds.0.clone(),
            GdsOptions { workers: Some(1), ..Default::default() },
        )
        .unwrap();
        let slices_1t = d1.data.flat_split_slices;
        assert!(slices_1t >= 4, "17 MiB flat GDS at 1T must split into >= 4 slices");

        let d4 = GdsDesign::open_with_options(
            &budget,
            big_gds.0.clone(),
            GdsOptions { workers: Some(4), ..Default::default() },
        )
        .unwrap();
        let slices_4t = d4.data.flat_split_slices;
        assert_eq!(slices_4t, slices_1t);
        assert_eq!(d1.query_sidecar(), d4.query_sidecar(), "17 MiB flat GDS 1T != 4T sidecar");

        // Rendered RGBA pixels must also match 100% identically between 1T and 4T opens.
        let render_pixels = |design: &GdsDesign<'_>| {
            use crate::{
                EngineMode, Fill, ResolvedPass, RgbaEngines, RgbaRenderRequest, RgbaStage,
                StyleSnapshot,
            };
            use laylark_view::{query::ObjectFilter, session::Ratio};
            let engines = RgbaEngines::default();
            let req = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "mega-flat".into(),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 20, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [0, 0, 256, 128],
                ks: 1,
                precision_px: 0,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Cached,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: StyleSnapshot {
                    background: [10, 10, 10],
                    passes: vec![
                        ResolvedPass {
                            layers: vec![Layer(1, 0)],
                            fill: Some(Fill::new([220, 60, 40], 1.0f64.to_bits(), |s, _| s)),
                            frame: Some([255, 120, 80]),
                            width: 1,
                            ..Default::default()
                        },
                        ResolvedPass {
                            layers: vec![Layer(2, 0), Layer(3, 0)],
                            fill: Some(Fill::new([40, 180, 220], 1.0f64.to_bits(), |s, _| s)),
                            frame: Some([90, 220, 255]),
                            width: 1,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            };
            let buf = Mutex::new(vec![[0u8; 4]; 256 * 128]);
            let cancel = AtomicBool::new(false);
            let sum = design
                .render_rgba(&engines, &req, 64 << 20, 4, &cancel, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = buf.lock().unwrap();
                        for row in 0..bh {
                            let off = (b as usize + row) * 256 + a as usize;
                            dst[off..off + bw].copy_from_slice(&p.rgba[row * bw..(row + 1) * bw]);
                        }
                    }
                })
                .unwrap();
            assert!(!sum.cancelled && sum.degraded_layers.is_empty());
            buf.into_inner().unwrap()
        };
        assert!(
            render_pixels(&d1) == render_pixels(&d4),
            "17 MiB flat GDS rendered RGBA pixels differ between 1T and 4T"
        );
    }

    #[test]
    fn warm_pages_cap_gates_large_files_and_caps_small_medium_files() {
        const MIB: u64 = 1 << 20;
        // Tight budgets or disabled page cache disable warm pre-retention.
        assert_eq!(warm_pages_cap(1 * MIB, 15 * MIB, 8 * MIB), 0);
        assert_eq!(warm_pages_cap(1 * MIB, 512 * MIB, 0), 0);

        // Small and medium chips (<= 256 MiB and <= page_limit / 2) are capped at 128 MiB.
        assert_eq!(warm_pages_cap(4 * MIB, 2048 * MIB, 512 * MIB), 128 * MIB);
        assert_eq!(warm_pages_cap(170 * MIB, 2048 * MIB, 512 * MIB), 128 * MIB);
        assert_eq!(warm_pages_cap(256 * MIB, 2048 * MIB, 512 * MIB), 128 * MIB);

        // Respects smaller `budget_limit / 4` and `page_limit / 2` thresholds.
        assert_eq!(warm_pages_cap(64 * MIB, 256 * MIB, 128 * MIB), 64 * MIB);
        assert_eq!(warm_pages_cap(64 * MIB + 1, 256 * MIB, 128 * MIB), 0);
        assert_eq!(warm_pages_cap(16 * MIB, 128 * MIB, 32 * MIB), 32 * MIB);
        assert_eq!(warm_pages_cap(16 * MIB + 1, 128 * MIB, 32 * MIB), 0);

        // Large chips (> 256 MiB) always disable cold-open warm_pages regardless of budget.
        assert_eq!(warm_pages_cap(256 * MIB + 1, 8192 * MIB, 2048 * MIB), 0);
        assert_eq!(warm_pages_cap(512 * MIB, 8192 * MIB, 2048 * MIB), 0);
        assert_eq!(warm_pages_cap(2048 * MIB, 16384 * MIB, 4096 * MIB), 0);
    }

    #[test]
    fn giant_mixed_sref_aref_parallel_slices_match_1t_and_nonsplit_under_and_over_cap() {
        use crate::{
            EngineMode, Fill, ResolvedPass, RgbaEngines, RgbaRenderRequest, RgbaStage,
            StyleSnapshot,
        };
        use laylark_view::{query::ObjectFilter, session::Ratio};
        use std::sync::atomic::AtomicBool;

        let rect_boundary = |layer: i16, dtype: i16, x0: i32, y0: i32, x1: i32, y1: i32| {
            let mut out = Vec::new();
            out.extend(rec(0x08, 0, &[]));
            out.extend(i16_rec(0x0d, &[layer]));
            out.extend(i16_rec(0x0e, &[dtype]));
            out.extend(i32_rec(0x10, &[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]));
            out.extend(rec(0x11, 0, &[]));
            out
        };
        let sref_el = |name: &[u8], x: i32, y: i32, flags: u16, angle: Option<[u8; 8]>| {
            let mut out = Vec::new();
            out.extend(rec(0x0a, 0, &[]));
            out.extend(str_rec(0x12, name));
            if flags != 0 || angle.is_some() {
                out.extend(rec(0x1a, 1, &flags.to_be_bytes()));
            }
            if let Some(a) = angle {
                out.extend(rec(0x1c, 5, &a));
            }
            out.extend(i32_rec(0x10, &[x, y]));
            out.extend(rec(0x11, 0, &[]));
            out
        };
        let aref_el = |name: &[u8],
                       cols: i16,
                       rows: i16,
                       ox: i32,
                       oy: i32,
                       cx: i32,
                       cy: i32,
                       rx: i32,
                       ry: i32| {
            let mut out = Vec::new();
            out.extend(rec(0x0b, 0, &[]));
            out.extend(str_rec(0x12, name));
            out.extend(i16_rec(0x13, &[cols, rows]));
            out.extend(i32_rec(0x10, &[ox, oy, cx, cy, rx, ry]));
            out.extend(rec(0x11, 0, &[]));
            out
        };
        let plain_text = |layer: i16, ttype: i16, x: i32, y: i32, text: &[u8]| {
            let mut out = Vec::new();
            out.extend(rec(0x0c, 0, &[]));
            out.extend(i16_rec(0x0d, &[layer]));
            out.extend(i16_rec(0x16, &[ttype]));
            out.extend(i32_rec(0x10, &[x, y]));
            out.extend(str_rec(0x19, text));
            out.extend(rec(0x11, 0, &[]));
            out
        };

        // Part A: Mixed flat geometry + cross-slice SREF/AREF + external blob (under cap -> edges kept).
        let leaf_a = wrap_cell(b"LEAF_A", &rect_boundary(3, 0, 0, 0, 40, 30));
        let leaf_b = wrap_cell(b"B1O", &rect_boundary(4, 0, 0, 0, 25, 25)); // odd-length name
        let mut mixed_body = Vec::new();
        let rot90 = [0x42, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        for i in 0..1600i32 {
            let gx = (i % 40) * 60;
            let gy = (i / 40) * 60;
            mixed_body.extend(rect_boundary(1 + (i % 2) as i16, 0, gx, gy, gx + 20, gy + 20));
            if i % 25 == 5 {
                let flags = if i % 50 == 5 { 0x8000 } else { 0 };
                let ang = if i % 75 == 5 { Some(rot90) } else { None };
                mixed_body.extend(sref_el(b"LEAF_A", gx + 5, gy + 10, flags, ang));
            }
            if i % 40 == 12 {
                mixed_body.extend(sref_el(b"B1O", gx + 15, gy + 15, 0, None));
            }
            if i % 160 == 20 {
                mixed_body.extend(aref_el(
                    b"LEAF_A",
                    3,
                    2,
                    gx,
                    gy + 25,
                    gx + 150,
                    gy + 25,
                    gx,
                    gy + 105,
                ));
            }
            if i == 500 {
                mixed_body.extend(plain_text(5, 0, gx, gy, b"MIX_PIN"));
                // Raw-only SREF with PROPATTR/PROPVALUE must keep tables unchanged.
                mixed_body.extend(rec(0x0a, 0, &[]));
                mixed_body.extend(str_rec(0x12, b"B1O"));
                mixed_body.extend(i32_rec(0x10, &[gx + 2, gy + 2]));
                mixed_body.extend(i16_rec(0x2b, &[1]));
                mixed_body.extend(str_rec(0x2c, b"RAW_REF"));
                mixed_body.extend(rec(0x11, 0, &[]));
            }
            if i == 1000 {
                // >16 KiB external-blob boundary inside mixed structure.
                let mut pts = Vec::with_capacity(2201 * 2);
                for k in 0..2200i32 {
                    pts.push(k);
                    pts.push((k % 7) * 2);
                }
                pts.push(0);
                pts.push(0);
                mixed_body.extend(rec(0x08, 0, &[]));
                mixed_body.extend(i16_rec(0x0d, &[1]));
                mixed_body.extend(i16_rec(0x0e, &[0]));
                mixed_body.extend(i32_rec(0x10, &pts));
                mixed_body.extend(rec(0x11, 0, &[]));
            }
        }
        let mixed_raw =
            build_library(&[leaf_a.clone(), leaf_b.clone(), wrap_cell(b"MIXED", &mixed_body)]);
        let mixed_gds = TempGds::write("giant-mixed-under-cap", &mixed_raw);
        let budget = Budget::new(
            laylark_view::budget::Usage { limit: 128 << 20, ..Default::default() },
            None,
        )
        .unwrap();

        let run_mixed = |workers: usize, threshold: u64, stride: u64| {
            let opts = GdsOptions { workers: Some(workers), ..Default::default() };
            let file = FileSource::open(&mixed_gds.0).unwrap();
            let monitor = Monitor::new(&opts, file.stamp.0);
            record_with_split(&budget, file, &monitor, threshold, stride).unwrap()
        };
        let (p_ns, dbu_ns, md5_ns, base_ns) = run_mixed(1, 0, 0);
        assert_eq!(p_ns.flat_split_slices, 0);
        let (p1, dbu1, md5_1, base1) = run_mixed(1, 32 << 10, 16 << 10);
        let (p4, dbu4, md5_4, base4) = run_mixed(4, 32 << 10, 16 << 10);
        let (p8, dbu8, md5_8, base8) = run_mixed(8, 32 << 10, 16 << 10);

        assert!(p1.flat_split_slices >= 5, "mixed cell must split into >= 5 slices");
        assert_eq!(p4.flat_split_slices, p1.flat_split_slices);
        assert_eq!(p8.flat_split_slices, p1.flat_split_slices);

        assert_eq!((&dbu1, md5_1, base1), (&dbu_ns, md5_ns, base_ns));
        assert_eq!((&dbu4, md5_4, base4), (&dbu1, md5_1, base1));
        assert_eq!((&dbu8, md5_8, base8), (&dbu1, md5_1, base1));
        assert_eq!(p1.bytes, p4.bytes, "mixed under-cap sidecar differs 1T vs 4T");
        assert_eq!(p1.bytes, p8.bytes, "mixed under-cap sidecar differs 1T vs 8T");
        assert_eq!(p1.skeleton, p4.skeleton);
        assert_eq!(p1.skeleton, p8.skeleton);

        // Verify semantic equivalence against single-pass non-split scan.
        let mixed_id = p4.graph.roots()[0];
        assert_eq!(p4.cells[mixed_id as usize].own, p_ns.cells[mixed_id as usize].own);
        assert_eq!(p4.cells[mixed_id as usize].extent, p_ns.cells[mixed_id as usize].extent);
        assert_eq!(p4.cells[mixed_id as usize].layers, p_ns.cells[mixed_id as usize].layers);
        assert_eq!(
            p4.graph.node(mixed_id).unwrap().counts,
            p_ns.graph.node(mixed_id).unwrap().counts
        );
        assert_eq!(p4.cells[mixed_id as usize].chunks.len(), 0);
        assert_eq!(p_ns.cells[mixed_id as usize].chunks.len(), 0);
        let edges_4 = p4.graph.placements(mixed_id).unwrap();
        let edges_ns = p_ns.graph.placements(mixed_id).unwrap();
        assert_eq!(edges_4.len(), edges_ns.len());
        assert!(!edges_4.is_empty());
        for (e4, ens) in edges_4.iter().zip(edges_ns.iter()) {
            assert_eq!(e4.child, ens.child);
            assert_eq!(e4.transform, ens.transform);
            assert_eq!(e4.extent, ens.extent);
            let PlacementElements::Reference { element: el4, page: pg4 } = e4.elements else {
                panic!("expected reference placement");
            };
            let PlacementElements::Reference { element: el_ns, .. } = ens.elements else {
                panic!("expected reference placement");
            };
            assert_eq!(el4, el_ns, "rebased reference element ordinal must match non-split");
            let seg = &p4.segments[&p4.index.structures[&mixed_id].segment];
            assert_eq!(seg.page_for_element(el4), Some(pg4 as usize));
        }

        // Every page in the assembled segment rebuilds & validates cleanly.
        let seg = &p4.segments[&p4.index.structures[&mixed_id].segment];
        let pages = &p4.index.structures[&mixed_id].pages;
        assert_eq!(pages.len(), seg.directory().len());
        for (page_idx, range) in pages.iter().enumerate() {
            let slice = &mixed_raw[range.start as usize..range.end as usize];
            let (rebuilt, summary) =
                seg.rebuild_page_with_summary(page_idx, slice, p4.file.as_ref()).unwrap();
            let validated = seg.validate_page(page_idx, &rebuilt).unwrap();
            assert_eq!(summary.layers(), validated.layers());
        }

        // Render RGBA parity between split (4T) and non-split (1T) across Cached and Direct.
        let render_prepared = |path: PathBuf,
                               data: PreparedData,
                               dbu: Num,
                               _md5: Md5Digest,
                               base: Hash,
                               mode: EngineMode| {
            let prepared = PreparedGds {
                options: GdsOptions::default(),
                path,
                assets: None,
                observed: data.file.stamp,
                base,
                content: base,
                dbu_um: crate::planner::num_to_f64(&dbu).unwrap_or(0.0),
                data,
                manifest: String::new(),
                evidence: String::new(),
                report: String::new(),
                pending_cache: cache::PendingWriteDrop::default(),
            };
            let design = GdsDesign::from_prepared(&budget, prepared).unwrap();
            let engines = RgbaEngines::default();
            let req = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "mixed-split".into(),
                token: 1,
                attempt: 1,
                dbu_per_px: Ratio { num: 10, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [0, 0, 256, 256],
                ks: 1,
                precision_px: 0,
                stage: RgbaStage::Center,
                engine_mode: mode,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter::default(),
                style: StyleSnapshot {
                    background: [10, 12, 14],
                    passes: vec![
                        ResolvedPass {
                            layers: vec![Layer(1, 0), Layer(2, 0)],
                            fill: Some(Fill::new([220, 60, 40], 1.0f64.to_bits(), |s, _| s)),
                            frame: Some([255, 120, 80]),
                            width: 1,
                            ..Default::default()
                        },
                        ResolvedPass {
                            layers: vec![Layer(3, 0), Layer(4, 0)],
                            fill: Some(Fill::new([40, 180, 220], 1.0f64.to_bits(), |s, _| s)),
                            frame: Some([90, 220, 255]),
                            width: 1,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            };
            let buf = Mutex::new(vec![[0u8; 4]; 256 * 256]);
            let cancel = AtomicBool::new(false);
            let sum = design
                .render_rgba(&engines, &req, 32 << 20, 4, &cancel, &|p| {
                    if p.complete && !p.rgba.is_empty() {
                        let [a, b, c, d] = p.rect_rel_px;
                        let bw = (c - a) as usize;
                        let bh = (d - b) as usize;
                        let mut dst = buf.lock().unwrap();
                        for row in 0..bh {
                            let off = (b as usize + row) * 256 + a as usize;
                            dst[off..off + bw].copy_from_slice(&p.rgba[row * bw..(row + 1) * bw]);
                        }
                    }
                })
                .unwrap();
            assert!(!sum.cancelled && sum.degraded_layers.is_empty());
            buf.into_inner().unwrap()
        };
        let (p_ns_d, dbu_ns_d, md5_ns_d, base_ns_d) = run_mixed(1, 0, 0);
        let (p4_d, dbu4_d, md5_4_d, base4_d) = run_mixed(4, 32 << 10, 16 << 10);
        let px_ns_cached =
            render_prepared(mixed_gds.0.clone(), p_ns, dbu_ns, md5_ns, base_ns, EngineMode::Cached);
        let px_4t_cached =
            render_prepared(mixed_gds.0.clone(), p4, dbu4, md5_4, base4, EngineMode::Cached);
        assert!(
            px_ns_cached == px_4t_cached,
            "mixed under-cap Cached RGBA differs split vs non-split"
        );
        let px_ns_direct = render_prepared(
            mixed_gds.0.clone(),
            p_ns_d,
            dbu_ns_d,
            md5_ns_d,
            base_ns_d,
            EngineMode::Direct,
        );
        let px_4t_direct = render_prepared(
            mixed_gds.0.clone(),
            p4_d,
            dbu4_d,
            md5_4_d,
            base4_d,
            EngineMode::Direct,
        );
        assert!(
            px_ns_direct == px_4t_direct,
            "mixed under-cap Direct RGBA differs split vs non-split"
        );

        // Part B: Over-cap (> 50_000 refs across >= 5 slices) forces cross-slice edge spill to
        // ChunkDrafts deterministically across 1T, 4T, 8T and matches non-split RGBA pixel-for-pixel.
        let mut spill_body = Vec::with_capacity(52_000 * 32);
        for i in 0..52_000i32 {
            let x = (i % 250) * 50;
            let y = (i / 250) * 50;
            if i % 200 == 0 {
                spill_body.extend(rect_boundary(1, 0, x, y, x + 20, y + 20));
            }
            if i % 500 == 1 {
                spill_body.extend(aref_el(b"B1O", 2, 2, x, y, x + 60, y, x, y + 60));
            } else {
                let target = if i % 3 == 0 { &b"B1O"[..] } else { &b"LEAF_A"[..] };
                spill_body.extend(sref_el(target, x, y, 0, None));
            }
        }
        let spill_raw = build_library(&[leaf_a, leaf_b, wrap_cell(b"SPILL", &spill_body)]);
        drop(spill_body);
        let spill_gds = TempGds::write("giant-mixed-over-cap", &spill_raw);
        drop(spill_raw);

        let run_spill = |workers: usize, threshold: u64, stride: u64| {
            let opts = GdsOptions { workers: Some(workers), ..Default::default() };
            let file = FileSource::open(&spill_gds.0).unwrap();
            let monitor = Monitor::new(&opts, file.stamp.0);
            record_with_split(&budget, file, &monitor, threshold, stride).unwrap()
        };
        let (sp_ns, sdbu_ns, smd5_ns, sbase_ns) = run_spill(1, 0, 0);
        let (sp1, _, _, _) = run_spill(1, 256 << 10, 256 << 10);
        let (sp4, sdbu4, smd5_4, sbase4) = run_spill(4, 256 << 10, 256 << 10);
        let (sp8, _, _, _) = run_spill(8, 256 << 10, 256 << 10);

        assert!(
            sp1.flat_split_slices >= 5,
            "over-cap spill cell must split into >= 5 slices, got {}",
            sp1.flat_split_slices
        );
        assert_eq!(sp4.flat_split_slices, sp1.flat_split_slices);
        assert_eq!(sp8.flat_split_slices, sp1.flat_split_slices);
        assert_eq!(sp1.bytes, sp4.bytes, "over-cap spilled sidecar differs 1T vs 4T");
        assert_eq!(sp1.bytes, sp8.bytes, "over-cap spilled sidecar differs 1T vs 8T");
        let spill_id = sp4.graph.roots()[0];
        assert!(
            sp4.graph.placements(spill_id).unwrap().is_empty(),
            "over-cap cell must spill all edges"
        );
        assert!(!sp4.cells[spill_id as usize].chunks.is_empty(), "over-cap cell must emit chunks");
        let chunk_sig = |chunks: &[Chunk]| {
            chunks
                .iter()
                .map(|c| {
                    (c.max_span, c.range.clone(), c.ordinal, c.extent, c.children.clone(), c.count)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            chunk_sig(&sp4.cells[spill_id as usize].chunks),
            chunk_sig(&sp1.cells[spill_id as usize].chunks)
        );
        assert_eq!(
            chunk_sig(&sp4.cells[spill_id as usize].chunks),
            chunk_sig(&sp8.cells[spill_id as usize].chunks)
        );
        assert_eq!(
            sp4.graph.node(spill_id).unwrap().counts,
            sp_ns.graph.node(spill_id).unwrap().counts
        );
        assert_eq!(sp4.cells[spill_id as usize].extent, sp_ns.cells[spill_id as usize].extent);

        // Rendered RGBA must match pixel-for-pixel between spilled split (4T) and non-split (1T).
        let px_spill_ns = render_prepared(
            spill_gds.0.clone(),
            sp_ns,
            sdbu_ns,
            smd5_ns,
            sbase_ns,
            EngineMode::Cached,
        );
        let px_spill_4t =
            render_prepared(spill_gds.0.clone(), sp4, sdbu4, smd5_4, sbase4, EngineMode::Cached);
        assert!(
            px_spill_ns == px_spill_4t,
            "over-cap spilled Cached RGBA differs between split 4T and non-split 1T"
        );
    }
}
