//! Build a physical recording directly from validated GDS element intervals.
use super::*;
use crate::planner::{CellInfo, Chunk, Stats, placed, real8_f64, union};
use laylark_gds::{
    reader::{self, Input, RawReader, ReadLimits, StructureInfo},
    record::RecordKind as K,
};
use laylark_record::{
    RecordError, SegmentBuilder, Transform,
    graph::{
        ArrayReference, ExternalStructure, GraphBuilder, NodeDraft, PlacementElements,
        PlacementOrigin, PlacementTransform, Residency,
    },
    sidecar::{
        self, Block, BlockKind, CompanionIndex, CompanionLocation, ContentIndex, ExportId,
        GdsStructure, Header, IdentityMap, LogicalValue, PackedBlob, Sidecar,
    },
};
use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap},
};

type Build<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(super) const LIMITS: ReadLimits = ReadLimits {
    max_bytes: 16 << 30,
    max_records: u64::MAX,
    max_structures: 1_000_000,
    max_record_bytes: u16::MAX,
    max_reference_depth: 512,
};

use super::file::{Counting, LocalReader};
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

pub(super) fn record(
    budget: &Budget<'_>,
    gds: FileSource,
    monitor: &Monitor<'_>,
) -> Build<(PreparedData, Num, Md5Digest, Hash)> {
    monitor.stage(OpenStage::Digesting, 0, false)?;
    let indexer = || -> Build<_> {
        monitor.stage(OpenStage::Indexing, 0, false)?;
        let res = reader::index_library(Input::Source(&Counting { file: &gds, monitor }), LIMITS);
        if res.is_err() {
            monitor.fail();
        }
        Ok(res?)
    };
    let ((digest, base), index) = if monitor.workers() == 1 {
        (gds.digests(monitor)?, indexer()?)
    } else {
        std::thread::scope(|scope| -> Build<_> {
            let hash = std::thread::Builder::new().spawn_scoped(scope, || {
                let res = gds.digests(monitor);
                if res.is_err() {
                    monitor.fail();
                }
                res
            })?;
            let index_res = indexer();
            let hash_res = hash.join().map_err(|_| {
                monitor.fail();
                Box::<dyn std::error::Error + Send + Sync>::from("digest thread failed")
            })?;
            match (hash_res, index_res) {
                (Ok(h), Ok(i)) => Ok((h, i)),
                (h, i) => {
                    let mut errs: Vec<Box<dyn std::error::Error + Send + Sync>> = Vec::new();
                    if let Err(e) = i {
                        errs.push(e);
                    }
                    if let Err(e) = h {
                        errs.push(Box::new(e));
                    }
                    Err(first_priority_error(monitor, errs))
                }
            }
        })?
    };
    let md5 = digest.bytes();
    let (_, dbu) = index.units.identified_values()?;
    let structures = &index.structures;
    if structures.is_empty() {
        return Err("GDS library contains no structures".into());
    }
    let targets: BTreeSet<_> =
        structures.iter().flat_map(|s| s.references.iter().map(|r| r.name.as_ref())).collect();
    let roots: Vec<_> = structures.iter().filter(|s| !targets.contains(s.name.as_ref())).collect();
    let order = validate_all_references(structures, &roots, LIMITS)?;

    // Build reverse dependency table over DFS postorder indices (all children have index < id).
    let mut name_to_id: BTreeMap<&[u8], usize> = BTreeMap::new();
    for (id, &(s_idx, _)) in order.iter().enumerate() {
        name_to_id.insert(structures[s_idx].name.as_ref(), id);
    }
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); order.len()];
    let mut remaining_deps: Vec<usize> = vec![0; order.len()];
    for (id, &(s_idx, _)) in order.iter().enumerate() {
        let mut child_ids: Vec<usize> = structures[s_idx]
            .references
            .iter()
            .filter_map(|r| name_to_id.get(r.name.as_ref()).copied())
            .collect();
        child_ids.sort_unstable();
        child_ids.dedup();
        remaining_deps[id] = child_ids.len();
        for child_id in child_ids {
            parents[child_id].push(id);
        }
    }
    let mut ready: BinaryHeap<Reverse<usize>> = BinaryHeap::new();
    for (id, &deps) in remaining_deps.iter().enumerate() {
        if deps == 0 {
            ready.push(Reverse(id));
        }
    }

    monitor.stage(OpenStage::Scanning, structures.len(), false)?;
    let large = gds.stamp.0 > 512 << 20;
    let mut nodes = BTreeMap::new();
    let mut results: Vec<Option<Scanned>> = (0..order.len()).map(|_| None).collect();
    let mut builder = GraphBuilder::default();
    let mut pack = Pack::default();
    let mut segments = BTreeMap::new();
    let mut cells = vec![CellInfo::default()];
    let mut stats = Stats::default();
    // Bound both graph and JSON space. Prefer upper-level links and
    // small, reusable cells over giant repetitive placement lists.
    let mut allowance: usize = if large { 90_000 } else { 160_000 };
    let mut root_reserve: usize = 8000;
    let placement_bytes = std::mem::size_of::<Placement>() as u64;
    // Cap simultaneous in-flight Placement scratch allocations strictly within budget / 4.
    let budget_cap_bytes = budget.usage().limit / 4;
    let max_in_flight_edges =
        usize::try_from(budget_cap_bytes / placement_bytes).unwrap_or(usize::MAX);
    let max_single_task_bytes =
        (50_000usize.min(max_in_flight_edges) as u64).saturating_mul(placement_bytes);
    let mut pending_edges_bytes: u64 = 0;
    #[cfg(test)]
    let mut peak_placement_bytes: u64 = 0;
    let mut next_commit: usize = 0;
    let max_batch_len = (monitor.workers() * 4).max(64);

    while next_commit < order.len() {
        monitor.check()?;
        let mut batch: Vec<(usize, usize)> = Vec::new();
        let mut batch_worst_bytes: u64 = 0;
        let mut contiguous_next = next_commit;
        while let Some(&Reverse(id)) = ready.peek() {
            let s = &structures[order[id].0];
            let is_root = !targets.contains(s.name.as_ref());
            // Sound upper bound on edges `id` may retain when committed in exact DFS order,
            // deterministically clamped by `max_in_flight_edges` for both 1 and N workers.
            let raw_cap = if is_root {
                root_reserve.max(allowance.min(50_000))
            } else {
                allowance.min(if large { 128 } else { 50_000 })
            };
            let cap = raw_cap.min(max_in_flight_edges);
            let worst = (cap as u64).saturating_mul(placement_bytes);
            let is_contiguous = id == contiguous_next;
            // Reserve headroom for the next contiguous commit when scheduling speculative nodes
            // so even the very first task of the next mini-batch stays within `budget_cap_bytes`.
            let reserve = if is_contiguous { 0 } else { max_single_task_bytes };
            if !batch.is_empty()
                && (batch.len() >= max_batch_len
                    || pending_edges_bytes
                        .saturating_add(batch_worst_bytes)
                        .saturating_add(worst)
                        .saturating_add(reserve)
                        > budget_cap_bytes)
            {
                break;
            }
            ready.pop();
            batch.push((id, cap));
            batch_worst_bytes = batch_worst_bytes.saturating_add(worst);
            if is_contiguous {
                contiguous_next += 1;
            }
        }
        if batch.is_empty() {
            return Err("internal dependency scheduling error".into());
        }
        #[cfg(test)]
        {
            peak_placement_bytes =
                peak_placement_bytes.max(pending_edges_bytes.saturating_add(batch_worst_bytes));
        }
        // Start the longest tails first within this mini-batch; small structures remain
        // in file order for locality. Node IDs always commit in original DFS order.
        batch.sort_unstable_by_key(|&(id, _)| {
            let r = structures[order[id].0].range;
            (Reverse((r.end - r.start) >> 20), r.start)
        });

        let live_in_flight = AtomicU64::new(pending_edges_bytes);
        let peak_in_batch = AtomicU64::new(pending_edges_bytes);
        let scanned_rows: Vec<(usize, Scanned)> = if monitor.workers() == 1 || batch.len() == 1 {
            let local = LocalReader {
                file: &gds,
                cancel: monitor.options.cancel.as_deref(),
                abort: Some(monitor.abort_flag()),
            };
            let mut out = Vec::with_capacity(batch.len());
            for (id, cap) in batch {
                monitor.check()?;
                let s = &structures[order[id].0];
                let row = scan(&local, s, &nodes, cap, monitor, &live_in_flight, &peak_in_batch)
                    .inspect_err(|_| monitor.fail())?;
                out.push((id, row));
            }
            out
        } else {
            let next = AtomicUsize::new(0);
            let batches = std::thread::scope(|scope| -> Build<_> {
                let mut handles = Vec::new();
                for _ in 0..monitor.workers().min(batch.len()) {
                    handles.push(std::thread::Builder::new().spawn_scoped(
                        scope,
                        || -> Build<_> {
                            let local = LocalReader {
                                file: &gds,
                                cancel: monitor.options.cancel.as_deref(),
                                abort: Some(monitor.abort_flag()),
                            };
                            let mut out = Vec::new();
                            while let Some(&(id, cap)) =
                                batch.get(next.fetch_add(1, Ordering::Relaxed))
                            {
                                monitor.check()?;
                                let s = &structures[order[id].0];
                                let row = scan(
                                    &local,
                                    s,
                                    &nodes,
                                    cap,
                                    monitor,
                                    &live_in_flight,
                                    &peak_in_batch,
                                )
                                .inspect_err(|_| monitor.fail())?;
                                out.push((id, row));
                            }
                            Ok(out)
                        },
                    )?);
                }
                let mut ok = Vec::new();
                let mut errs = Vec::new();
                for h in handles {
                    match h.join() {
                        Ok(Ok(rows)) => ok.push(rows),
                        Ok(Err(e)) => {
                            monitor.fail();
                            errs.push(e);
                        }
                        Err(_) => {
                            monitor.fail();
                            errs.push("scan worker failed".into());
                        }
                    }
                }
                if !errs.is_empty() {
                    return Err(first_priority_error(monitor, errs));
                }
                Ok(ok)
            })?;
            batches.into_iter().flatten().collect()
        };
        #[cfg(test)]
        {
            peak_placement_bytes = peak_placement_bytes.max(peak_in_batch.load(Ordering::Relaxed));
        }

        for (id, row) in scanned_rows {
            let s = &structures[order[id].0];
            let mut extent = CellInfo::local(&row.segment).own;
            for c in &row.chunks {
                extent = union(extent, c.extent);
            }
            nodes.insert(s.name.as_ref(), (u32::try_from(id + 1)?, extent));
            pending_edges_bytes = pending_edges_bytes
                .saturating_add((row.edges.capacity() as u64).saturating_mul(placement_bytes));
            results[id] = Some(row);
            for &parent in &parents[id] {
                remaining_deps[parent] -= 1;
                if remaining_deps[parent] == 0 {
                    ready.push(Reverse(parent));
                }
            }
        }

        // Immediately commit contiguous DFS-ordered nodes so `edges` buffers are freed
        // and `allowance`/`root_reserve` tighten before scheduling the next mini-batch.
        while next_commit < order.len()
            && let Some(row) = results[next_commit].take()
        {
            monitor.check()?;
            pending_edges_bytes = pending_edges_bytes
                .saturating_sub((row.edges.capacity() as u64).saturating_mul(placement_bytes));
            let s = &structures[order[next_commit].0];
            let is_root = !targets.contains(s.name.as_ref());
            let cap = if is_root {
                root_reserve.max(allowance.min(50_000))
            } else {
                allowance.min(if large { 128 } else { 50_000 })
            }
            .min(max_in_flight_edges);
            let Scanned {
                segment,
                pages,
                page_spans,
                counts,
                strclass,
                mut edges,
                mut chunks,
                multiplicity,
                stats: st,
                own_max_text_mag_um,
                own_has_default_text,
                own_has_abs_mag_text,
            } = row;
            if edges.len() > cap {
                edges.clear();
            }
            if !edges.is_empty() {
                chunks.clear();
            }
            stats.non_d4 += st.non_d4;
            stats.max_array = stats.max_array.max(st.max_array);
            stats.large_arrays += st.large_arrays;
            stats.fractional += st.fractional;
            if is_root {
                root_reserve = root_reserve.saturating_sub(edges.len());
            }
            allowance = allowance.saturating_sub(edges.len());
            let hash = segment.hash();
            let mut info = CellInfo::local(&segment);
            info.set_own_counts(counts, true);
            info.set_own_text_heights(
                own_max_text_mag_um,
                own_has_default_text,
                own_has_abs_mag_text,
            );
            info.chunks = chunks;
            info.page_spans = page_spans;
            for (child_id, (times, max_mag, any_abs_mag)) in multiplicity {
                let child = &cells[child_id as usize];
                info.include(child, times);
                info.include_text_heights(child, max_mag, any_abs_mag);
            }
            if !edges.is_empty() || !info.chunks.is_empty() {
                info.has_children = true;
            }
            if !info.chunks.is_empty() {
                for chunk in &info.chunks {
                    for &child in &chunk.children {
                        info.disk_layers.extend(&cells[child as usize].layers);
                    }
                }
            }
            let mut extent = info.own;
            for chunk in &info.chunks {
                extent = union(extent, chunk.extent);
            }
            let node = builder.add_node(NodeDraft {
                external: Some(ExternalStructure { md5, original_name: s.name.to_vec(), strclass }),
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
                builder.place(node, edge)?;
            }
            info.safe &= extent != Extent::Unknown;
            info.extent = extent;
            cells.push(info);
            debug_assert_eq!(nodes[s.name.as_ref()], (node, extent));
            pack.index
                .structures
                .insert(node, GdsStructure { segment: hash, bgnstr: s.range.start, pages });
            if let std::collections::btree_map::Entry::Vacant(slot) = segments.entry(hash) {
                pack.put(hash, &segment.encode_header()?)?;
                slot.insert(segment);
            }
            next_commit += 1;
        }
    }
    #[cfg(test)]
    LAST_PEAK_PLACEMENT_BYTES.store(peak_placement_bytes, Ordering::Relaxed);
    monitor.stage(OpenStage::BuildingGraph, structures.len(), false)?;
    for root in roots {
        builder.commit_root(nodes[root.name.as_ref()].0)?;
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
    let names = nodes.into_iter().map(|(k, v)| (k.to_vec(), v)).collect();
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

struct Scanned {
    stats: Stats,
    segment: Segment,
    pages: Vec<Range<u64>>,
    page_spans: Vec<u64>,
    counts: [u64; 7],
    strclass: Option<u16>,
    edges: Vec<Placement>,
    chunks: Vec<Chunk>,
    multiplicity: BTreeMap<u32, (u64, f64, bool)>,
    own_max_text_mag_um: f32,
    own_has_default_text: bool,
    own_has_abs_mag_text: bool,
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
fn scan(
    gds: &LocalReader<'_>,
    s: &StructureInfo,
    nodes: &BTreeMap<&[u8], (u32, Extent)>,
    cap: usize,
    monitor: &Monitor<'_>,
    live_in_flight: &AtomicU64,
    peak_in_batch: &AtomicU64,
) -> Build<Scanned> {
    let placement_bytes = std::mem::size_of::<Placement>() as u64;
    let mut tracked_bytes = 0u64;
    let update_tracked = |edges: &Vec<Placement>, tracked: &mut u64| {
        let now = (edges.capacity() as u64).saturating_mul(placement_bytes);
        if now > *tracked {
            let delta = now - *tracked;
            let total = live_in_flight.fetch_add(delta, Ordering::Relaxed).saturating_add(delta);
            peak_in_batch.fetch_max(total, Ordering::Relaxed);
            *tracked = now;
        } else if now < *tracked {
            let delta = *tracked - now;
            live_in_flight.fetch_sub(delta, Ordering::Relaxed);
            *tracked = now;
        }
    };
    let mut last = LastName::default();
    let mut stats = Stats::default();
    let mut progress = s.range.start;
    let mut reader = RawReader::new(Input::Source(gds), s.range, LIMITS);
    let mut raw = Vec::with_capacity(128);
    let mut chunks = Vec::<Chunk>::new();
    let mut multiplicity = BTreeMap::<u32, (u64, f64, bool)>::new();
    let mut own_max_text_mag_um = 0.0f32;
    let mut own_has_default_text = false;
    let mut own_has_abs_mag_text = false;
    // A push can seal the previous page before adding this element.
    // Retain one offset per page, never one per polygon.
    let cursor = Cell::new(0);
    let span = Cell::new(0u64);
    let mut events = Vec::new();
    let mut builder = SegmentBuilder::new(|h, _: &[u8]| {
        events.push((h, cursor.get(), span.replace(0)));
        Ok(())
    });
    let mut start = None;
    let mut counts = [0; 7];
    let mut strclass = None;
    let mut edges = Vec::new();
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
        let mut reference = Reference::default();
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
                reference.field(r.kind(), r.payload(), nodes, &mut last)?;
            }
            if raw.len() >= laylark_record::PAGE_SIZE / 2 {
                size = u64::MAX;
                if kind == 2 {
                    text_streamed = true;
                }
                gds.file.indexing(Some(at));
                let mut stream = builder.begin_gds_element(gds.file)?;
                stream.push_chunk(&raw)?;
                let mut r = r;
                while r.kind() != Some(K::EndElement) {
                    r = reader.next_record()?.ok_or("missing ENDEL")?;
                    if kind >= 5 {
                        reference.field(r.kind(), r.payload(), nodes, &mut last)?;
                    }
                    stream.push_chunk(r.bytes())?;
                }
                stream.finish()?;
                gds.file.indexing(None);
                break r.offset() + 4;
            }
            if r.kind() == Some(K::EndElement) {
                builder.push_gds_element(&raw)?;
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
            let PlacementTransform::Gds { transform, array, .. } = edge.transform else {
                return Err("invalid GDS reference".into());
            };
            let instances =
                stats.record(transform, array).map_err(|_| "invalid array dimensions")?;
            let edge_abs_mag = (transform.flags & 0x0004) != 0;
            let edge_mag =
                transform.mag.and_then(real8_f64).filter(|&v| v > 0.0).unwrap_or(1.0);
            let mult = multiplicity.entry(edge.child).or_insert((0, 0.0, false));
            mult.0 += instances;
            mult.1 = mult.1.max(edge_mag);
            mult.2 |= edge_abs_mag;
            if chunks.last().is_none_or(|c| c.count >= 1024 || end - c.range.start > 256 << 10) {
                chunks.push(Chunk { range: at..end, ordinal, ..Default::default() });
            }
            let chunk = chunks.last_mut().ok_or("missing chunk")?;
            chunk.range.end = end;
            chunk.count += 1;
            chunk.extent = union(chunk.extent, edge.extent);
            match edge.extent {
                Extent::Known(b) => {
                    let size = b.min[0].abs_diff(b.max[0]).max(b.min[1].abs_diff(b.max[1]));
                    chunk.max_span = chunk.max_span.max(size);
                }
                Extent::Empty => (),
                Extent::Unknown => chunk.max_span = u64::MAX,
            }
            if chunk.children.last() != Some(&edge.child) {
                chunk.children.push(edge.child);
            }
            if counts[5] + counts[6] <= cap as u64 {
                if edges.len() == edges.capacity() {
                    // Grow in bounded exact steps never exceeding `cap` so `Vec` capacity
                    // never geometrically doubles past `cap` (e.g. 50,000 -> 65,536).
                    let remaining = cap - edges.len();
                    let step = edges.capacity().max(64).min(remaining);
                    edges.try_reserve_exact(step)?;
                    update_tracked(&edges, &mut tracked_bytes);
                }
                edges.push(edge);
            } else if !edges.is_empty() {
                edges = Vec::new();
                update_tracked(&edges, &mut tracked_bytes);
            }
        }
        ordinal += 1;
    }
    monitor.advance(OpenStage::Scanning, s.range.end - progress, 1)?;
    for chunk in &mut chunks {
        chunk.children.sort_unstable();
        chunk.children.dedup();
        chunk.children.shrink_to_fit();
    }
    let seg = builder.finish()?;
    let mut pages = Vec::new();
    let mut page_spans = Vec::new();
    let mut events = events.into_iter();
    let mut from = start.unwrap_or_default();
    for page in seg.directory() {
        let (_, end, max_span) =
            events.find(|(h, _, _)| *h == page.hash).ok_or("missing sealed page")?;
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
    update_tracked(&edges, &mut tracked_bytes);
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
}
