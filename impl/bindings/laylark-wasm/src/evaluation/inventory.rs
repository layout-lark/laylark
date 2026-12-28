//! Direct prebuilt scene inventory JSON from the recorded sidecar.
//! Emits the exact schema consumed by `viewer/ui/render/scene.js` so the Wasm
//! viewer never pulls or scans a full in-memory `.gds` stream during load.
use super::*;
use documents::Sink;
use laylark_num::Num;
use laylark_raster::engine::Orientation;
use laylark_record::{
    Bounds, Hash, Layer, Segment, Transform,
    graph::{
        ArrayReference, Extent, Placement, PlacementElements, PlacementOrigin, PlacementTransform,
        d4_matrix,
    },
    prov::{DefaultProvenance, OriginKind},
    sidecar::Sidecar,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write},
};

#[derive(Default)]
struct Stats {
    non_d4: u64,
    max_array: u64,
    large_arrays: u64,
    fractional: u64,
}

impl Stats {
    fn record(&mut self, transform: Transform, array: Option<ArrayReference>) -> Result<()> {
        if Orientation::default().child(transform).is_err() {
            self.non_d4 += 1;
        }
        let Some(a) = array else {
            return Ok(());
        };
        if a.columns == 0 || a.rows == 0 {
            return Err(Failure::Record);
        }
        let n = u64::from(a.columns) * u64::from(a.rows);
        self.max_array = self.max_array.max(n);
        if n > 4096 {
            self.large_arrays += 1;
        }
        if [a.columns, a.rows].iter().enumerate().any(|(j, n)| {
            (0..2).any(|i| {
                (i64::from(a.points[j + 1][i]) - i64::from(a.points[0][i])) % i64::from(*n) != 0
            })
        }) {
            self.fractional += 1;
        }
        Ok(())
    }
}

pub(super) fn union(a: Extent, b: Extent) -> Extent {
    match (a, b) {
        (Extent::Unknown, _) | (_, Extent::Unknown) => Extent::Unknown,
        (Extent::Empty, v) | (v, Extent::Empty) => v,
        (Extent::Known(a), Extent::Known(b)) => Extent::Known(Bounds {
            min: std::array::from_fn(|i| a.min[i].min(b.min[i])),
            max: std::array::from_fn(|i| a.max[i].max(b.max[i])),
        }),
    }
}

pub(super) fn placed(
    extent: Extent,
    origin: [i32; 2],
    t: Transform,
    array: Option<ArrayReference>,
) -> Option<Extent> {
    if array.is_some_and(|a| a.columns == 0 || a.rows == 0) {
        return None;
    }
    let Extent::Known(b) = extent else { return Some(extent) };
    let offset = origin.map(i64::from);
    let (a, b) = if let Ok(linear) = Orientation::default().child(t) {
        if t.flags & 2 == 0 {
            (linear.apply(offset, b.min).ok()?, linear.apply(offset, b.max).ok()?)
        } else {
            let m = [b.min[0], b.max[0], b.min[1], b.max[1]]
                .into_iter()
                .try_fold(0i64, |acc, v| Some(acc.max(v.checked_abs()?)))?;
            let identity = Orientation::default();
            (identity.apply(offset, [-m; 2]).ok()?, identity.apply(offset, [m; 2]).ok()?)
        }
    } else {
        let mag = match t.mag {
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
        let identity = Orientation::default();
        (identity.apply(offset, [-r; 2]).ok()?, identity.apply(offset, [r; 2]).ok()?)
    };
    let mut bounds = Bounds { min: a, max: b };
    for i in 0..2 {
        bounds.min[i] = a[i].min(b[i]);
        bounds.max[i] = a[i].max(b[i]);
        if let Some(array) = array {
            for (p, n) in [(array.points[1], array.columns), (array.points[2], array.rows)] {
                let span = i64::from(p[i]) - i64::from(origin[i]);
                let delta = span - span / i64::from(n);
                bounds.min[i] = bounds.min[i].checked_add(delta.min(0))?;
                bounds.max[i] = bounds.max[i].checked_add(delta.max(0))?;
            }
        }
    }
    Some(Extent::Known(bounds))
}

pub(super) fn local_extent(seg: &Segment) -> Extent {
    let mut own = Extent::Empty;
    for page in seg.directory() {
        if page.uncullable {
            own = Extent::Unknown;
        }
        for row in &page.layer_bounds {
            own = union(own, Extent::Known(row.bounds));
        }
    }
    own
}

fn write_bbox(out: &mut Sink, extent: Extent) -> fmt::Result {
    match extent {
        Extent::Known(Bounds { min: [x, y], max: [u, v] }) => write!(out, "[{x},{y},{u},{v}]"),
        _ => out.write_str("null"),
    }
}

fn write_real(out: &mut Sink, key: &str, bits: Option<[u8; 8]>, default: i32) -> fmt::Result {
    let Some(bits) = bits else {
        return write!(out, r#","{key}":{default},"{key}Exact":"{default}""#);
    };
    let n = laylark_gds::real8::Real8::from_bytes_with_policy(
        bits,
        laylark_gds::ReadPolicy::TapeoutCompat,
    )
    .and_then(|r| r.to_num())
    .map_err(|_| fmt::Error)?;
    if n.is_integer() {
        write!(out, r#","{key}":{n},"{key}Exact":"{n}""#)
    } else {
        let s = n.fixed_decimal_string(312).map_err(|_| fmt::Error)?;
        write!(out, r#","{key}":{},"{key}Exact":null"#, s.trim_end_matches('0'))
    }
}

fn write_reference(out: &mut Sink, edge: &Placement) -> fmt::Result {
    let PlacementElements::Reference { element, .. } = edge.elements else {
        return Err(fmt::Error);
    };
    let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
        return Err(fmt::Error);
    };
    write!(
        out,
        r#"{{"ordinal":"{element}","s":{},"strans":{},"origin":{origin:?}"#,
        edge.child, transform.flags
    )?;
    write_real(out, "mag", transform.mag, 1)?;
    write_real(out, "angle", transform.angle, 0)?;
    if let Some(a) = array {
        write!(out, r#","cols":{},"rows":{},"arefPoints":{:?}"#, a.columns, a.rows, a.points)?;
    }
    if let Some(seq) = edge.place_seq {
        write!(out, r#","place_seq":"{seq}""#)?;
    }
    if let PlacementOrigin::FlattenCopy(copy) = edge.origin {
        write!(out, r#","flatten_copy":"{copy}""#)?;
    }
    out.write_char('}')
}

fn compact_sref(edge: &Placement) -> Option<(u64, u16, [i32; 2])> {
    let PlacementElements::Reference { element, .. } = edge.elements else { return None };
    let PlacementTransform::Gds { origin, transform, array: None } = edge.transform else {
        return None;
    };
    if element >= 1 << 53
        || edge.place_seq.is_some()
        || matches!(edge.origin, PlacementOrigin::FlattenCopy(_))
        || transform.flags & !0x8002 != 0
    {
        return None;
    }
    let number = |bits| {
        laylark_gds::real8::Real8::from_bytes_with_policy(
            bits,
            laylark_gds::ReadPolicy::TapeoutCompat,
        )
        .and_then(|r| r.to_num())
        .ok()
    };
    if let Some(bits) = transform.mag
        && number(bits)? != Num::ONE
    {
        return None;
    }
    let turns = match transform.angle {
        None => 0,
        Some(bits) => {
            let angle = number(bits)?;
            if !angle.is_integer() {
                return None;
            }
            match angle.rem(&Num::from(360)).ok()?.to_i64()?.rem_euclid(360) {
                0 => 0,
                90 => 1,
                180 => 2,
                270 => 3,
                _ => return None,
            }
        }
    };
    let flags = turns | ((transform.flags & 0x8000) >> 13) | ((transform.flags & 2) << 2);
    Some((element, flags, origin))
}

fn write_references(out: &mut Sink, edges: &[Placement], compact: bool, limit: u64) -> fmt::Result {
    out.write_str(r#","refs":["#)?;
    let mut flat = Sink::new(limit);
    let mut first = true;
    for edge in edges {
        if compact && let Some((ordinal, flags, [x, y])) = compact_sref(edge) {
            if !flat.is_empty() {
                flat.write_char(',')?;
            }
            write!(flat, "{ordinal},{},{flags},{x},{y}", edge.child)?;
        } else {
            if !first {
                out.write_char(',')?;
            }
            first = false;
            write_reference(out, edge)?;
        }
    }
    out.write_char(']')?;
    if compact {
        out.write_str(r#","srefs":["#)?;
        out.write_str(flat.as_str())?;
        out.write_char(']')?;
    }
    Ok(())
}

#[derive(Default)]
struct NodeData {
    reachable: bool,
    own: Extent,
    extent: Extent,
    refs: Vec<Placement>,
    layers: BTreeSet<Layer>,
    own_layers: BTreeSet<Layer>,
    virtual_layers: BTreeSet<Layer>,
}

pub(super) fn build_sidecar(bytes: &[u8], limit: u64) -> Job<Vec<u8>> {
    let sc = Sidecar::open(&bytes, limit)?;
    let index = sc.content_index(limit)?.ok_or(Failure::Record)?;
    let stored = sc.load_graph(limit)?;
    let graph = stored.graph();

    let node_count = graph.node_count();
    let mut cells: Vec<NodeData> = (0..node_count).map(|_| NodeData::default()).collect();
    let mut segments: BTreeMap<Hash, Segment> = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    let mut stats = Stats::default();
    let mut stack: Vec<(u32, bool)> = graph.roots().iter().map(|&node| (node, false)).collect();

    while let Some((node, finish)) = stack.pop() {
        if cells.get(node as usize).is_none_or(|c| c.reachable) {
            continue;
        }
        let hash = graph.node(node).and_then(|n| n.segment).ok_or(Failure::Record)?;
        if !segments.contains_key(&hash) {
            let seg = index.load_segment(&sc, hash, limit)?;
            segments.insert(hash, seg);
        }
        if !finish {
            if !visiting.insert(node) {
                return Err(Failure::Record.into());
            }
            let seg = segments.get(&hash).ok_or(Failure::Record)?;
            let mut refs = Vec::new();
            for edge in graph.placements(node).ok_or(Failure::Record)? {
                if matches!(edge.elements, PlacementElements::Reference { .. }) {
                    refs.push(edge.clone());
                }
            }
            for page in graph.reference_pages(node).ok_or(Failure::Record)? {
                refs.extend(stored.placements(node, page.page, seg, limit)?.ok_or(Failure::Record)?);
            }
            stack.push((node, true));
            for span in graph.virtual_flattens(node).iter().rev() {
                if let Some(flat_h) = span.flat_segment
                    && !segments.contains_key(&flat_h)
                {
                    let flat_seg = index.load_segment(&sc, flat_h, limit)?;
                    segments.insert(flat_h, flat_seg);
                }
                stack.push((span.donor, false));
            }
            for edge in refs.iter().rev() {
                stack.push((edge.child, false));
            }
            cells[node as usize].refs = refs;
            continue;
        }
        visiting.remove(&node);
        let seg = segments.get(&hash).ok_or(Failure::Record)?;
        let mut own = local_extent(seg);
        let mut layers: BTreeSet<Layer> = seg.layers().iter().copied().collect();
        let mut virtual_layers = BTreeSet::new();
        for span in graph.virtual_flattens(node) {
            own = union(own, span.extent);
            let donor = cells.get(span.donor as usize).ok_or(Failure::Record)?;
            if let Some(flat_h) = span.flat_segment {
                if let Some(flat_seg) = segments.get(&flat_h) {
                    layers.extend(flat_seg.layers().iter().copied());
                    virtual_layers.extend(flat_seg.layers().iter().copied());
                }
                layers.extend(donor.virtual_layers.iter().copied());
                virtual_layers.extend(donor.virtual_layers.iter().copied());
            } else {
                layers.extend(donor.own_layers.iter().copied());
                virtual_layers.extend(donor.own_layers.iter().copied());
            }
        }
        let own_layers = layers.clone();
        let mut extent = own;
        let refs = std::mem::take(&mut cells[node as usize].refs);
        for edge in &refs {
            let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                return Err(Failure::Record.into());
            };
            let child = cells.get(edge.child as usize).ok_or(Failure::Record)?;
            let edge_extent =
                placed(child.extent, origin, transform, array).unwrap_or(Extent::Unknown);
            extent = union(extent, edge_extent);
            layers.extend(child.layers.iter().copied());
            stats.record(transform, array)?;
        }
        cells[node as usize] =
            NodeData { reachable: true, own, extent, refs, layers, own_layers, virtual_layers };
    }

    let mut emitted_layers_set = BTreeSet::new();
    for &root in graph.roots() {
        if let Some(cell) = cells.get(root as usize) {
            emitted_layers_set.extend(cell.layers.iter().copied());
        }
    }
    let emitted_layers: Vec<Layer> = emitted_layers_set.into_iter().collect();

    const INLINE_REFS: usize = 8_192;
    let total_refs: usize = cells.iter().filter(|c| c.reachable).map(|c| c.refs.len()).sum();
    let compact = total_refs > INLINE_REFS;

    let mut out = Sink::new(limit);
    out.write_char('{')?;
    if compact {
        out.write_str(r#""inventoryVersion":2,"#)?;
    }
    write!(out, r#""roots":{:?},"layers":["#, graph.roots())?;
    for (i, Layer(l, d)) in emitted_layers.iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        write!(out, "[{l},{d}]")?;
    }
    write!(
        out,
        r#"],"nonD4":{},"fractionalArrays":{},"maxArray":{},"largeArrays":{},"structs":["#,
        stats.non_d4, stats.fractional, stats.max_array, stats.large_arrays
    )?;

    let standalone_gds = !graph.roots().is_empty()
        && graph.roots().iter().all(|&r| graph.node(r).is_some_and(|n| n.external.is_some()));

    const MAX_LAYER_RUNS: usize = 65_536;
    let mut remaining_runs = MAX_LAYER_RUNS;
    let mut first = true;
    for (idx, info) in cells.iter().enumerate().filter(|(_, c)| c.reachable) {
        if !first {
            out.write_char(',')?;
        }
        first = false;
        let node = u32::try_from(idx).map_err(|_| Failure::Record)?;
        let n = graph.node(node).ok_or(Failure::Record)?;
        let hash = n.segment.ok_or(Failure::Record)?;
        let seg = segments.get(&hash).ok_or(Failure::Record)?;
        let (display_name, name_hex) = match std::str::from_utf8(n.name) {
            Ok(s) => (Cow::Borrowed(s), None),
            Err(_) => (
                Cow::Owned(n.name.escape_ascii().to_string()),
                Some(n.name.iter().map(|b| format!("{b:02x}")).collect::<String>()),
            ),
        };
        write!(out, r#"{{"node":{node},"name":"#)?;
        out.quoted(&display_name)?;
        write!(out, r#","segment":"{hash}","#)?;
        if let Some(hex) = name_hex {
            write!(out, r#""nameHex":"{hex}","#)?;
        }
        if !standalone_gds && n.external.is_some() {
            out.write_str(r#""external":true,"#)?;
        }
        if let Some(&block) = index.provenance.get(&node) {
            let desc =
                sc.blocks().get(usize::try_from(block).map_err(|_| Failure::Record)?).ok_or(Failure::Record)?;
            let start = usize::try_from(desc.offset).map_err(|_| Failure::Record)?;
            let end = desc
                .offset
                .checked_add(desc.length)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or(Failure::Record)?;
            let raw = bytes.get(start..end).ok_or(Failure::Record)?;
            write!(out, r#""originsDigest":"{}","#, Hash::of(raw))?;
            if !standalone_gds {
                let count = n.counts.iter().try_fold(0u64, |a, &c| a.checked_add(c));
                if let Some(count) = count
                    && let Ok(defaults) = DefaultProvenance::decode(raw, count)
                {
                    let mut pin_ranges: Vec<(u64, u64)> = Vec::new();
                    for run in defaults.runs() {
                        if run
                            .items()
                            .next()
                            .is_some_and(|e| matches!(e.kind, OriginKind::RenderPin { .. }))
                        {
                            let rs = run.first_element;
                            let round_elems: u64 = run.items().map(|e| e.elements).sum();
                            let re = rs.saturating_add(run.rounds.saturating_mul(round_elems));
                            if let Some(last) = pin_ranges.last_mut()
                                && last.1 == rs
                            {
                                last.1 = re;
                            } else if re > rs {
                                pin_ranges.push((rs, re));
                            }
                        }
                    }
                    if !pin_ranges.is_empty() {
                        out.write_str(r#""pinRanges":["#)?;
                        for (i, (rs, re)) in pin_ranges.iter().enumerate() {
                            if i != 0 {
                                out.write_char(',')?;
                            }
                            if *re < (1u64 << 53) {
                                write!(out, "[{rs},{re}]")?;
                            } else {
                                write!(out, r#"["{rs}","{re}"]"#)?;
                            }
                        }
                        out.write_str("],")?;
                    }
                }
            }
        }
        out.write_str(r#""bbox":"#)?;
        write_bbox(&mut out, info.extent)?;
        out.write_str(r#","ownBbox":"#)?;
        write_bbox(&mut out, info.own)?;
        write!(out, r#","pages":{},"ranges":["#, seg.directory().len())?;
        for (i, p) in seg.directory().iter().enumerate() {
            if i != 0 {
                out.write_char(',')?;
            }
            write!(out, "[{},{}]", p.first_element, p.first_element + p.element_count - 1)?;
        }
        out.write_str(r#"],"physical":{"#)?;
        for (i, p) in seg.directory().iter().enumerate() {
            if i != 0 {
                out.write_char(',')?;
            }
            write!(out, r#""{i}":["#)?;
            for (j, l) in p.layer_bounds.iter().enumerate() {
                if j != 0 {
                    out.write_char(',')?;
                }
                write!(out, r#""{},{}""#, l.layer.0, l.layer.1)?;
            }
            out.write_char(']')?;
        }
        out.write_char('}')?;
        if seg.directory().len() > 16 {
            out.write_str(r#","pageBounds":["#)?;
            for (i, p) in seg.directory().iter().enumerate() {
                if i != 0 {
                    out.write_char(',')?;
                }
                if p.uncullable || p.layer_bounds.iter().any(|row| row.has_absolute_width) {
                    out.write_str("null")?;
                } else {
                    let mut ext = Extent::Empty;
                    for row in &p.layer_bounds {
                        ext = union(ext, Extent::Known(row.bounds));
                    }
                    write_bbox(&mut out, ext)?;
                }
            }
            out.write_char(']')?;
        }
        let vspans = graph.virtual_flattens(node);
        if remaining_runs > 0 && vspans.is_empty() {
            let mut runs: Vec<(u64, u64, usize)> = Vec::new();
            let mut ok = true;
            for (i, p) in seg.directory().iter().enumerate() {
                let Some(packed) = index.packed.get(&p.hash) else {
                    ok = false;
                    break;
                };
                let Ok(page_bytes) = index.packed_bytes(&sc, p.hash, packed.length) else {
                    ok = false;
                    break;
                };
                let Ok(opened) = seg.open_page(i, &page_bytes) else {
                    ok = false;
                    break;
                };
                for row in opened.elements() {
                    let Ok(elem) = row else {
                        ok = false;
                        break;
                    };
                    let Some(layer) = elem.layer else {
                        continue;
                    };
                    let Ok(li) = emitted_layers.binary_search(&layer) else {
                        continue;
                    };
                    if let Some(last) = runs.last_mut()
                        && last.2 == li
                        && last.1 == elem.ordinal
                    {
                        last.1 = elem.ordinal.saturating_add(1);
                    } else if runs.len() < remaining_runs {
                        runs.push((elem.ordinal, elem.ordinal.saturating_add(1), li));
                    } else {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            if ok {
                remaining_runs = remaining_runs.saturating_sub(runs.len());
                out.write_str(r#","layerRuns":["#)?;
                for (i, (start, end, li)) in runs.iter().enumerate() {
                    if i != 0 {
                        out.write_char(',')?;
                    }
                    if *end < (1u64 << 53) {
                        write!(out, "[{start},{end},{li}]")?;
                    } else {
                        write!(out, r#"["{start}","{end}",{li}]"#)?;
                    }
                }
                out.write_char(']')?;
            }
        }
        write!(out, r#","refsOnDisk":false,"refCount":{}"#, n.counts[5] + n.counts[6])?;
        write_references(&mut out, &info.refs, compact, limit)?;
        if !vspans.is_empty() {
            out.write_str(r#","virtualFlattens":["#)?;
            for (i, span) in vspans.iter().enumerate() {
                if i != 0 {
                    out.write_char(',')?;
                }
                let [a, b, c, d] = d4_matrix(span.orient);
                write!(
                    out,
                    r#"{{"donor":{},"first":{},"count":{},"m":[{a},{c},{b},{d},{},{}]"#,
                    span.donor,
                    span.first,
                    span.count,
                    span.offset_dbu[0],
                    span.offset_dbu[1]
                )?;
                if !span.skipped_donor.is_empty() {
                    out.write_str(r#","skipped":["#)?;
                    for (j, &ord) in span.skipped_donor.iter().enumerate() {
                        if j != 0 {
                            out.write_char(',')?;
                        }
                        write!(out, "{ord}")?;
                    }
                    out.write_char(']')?;
                }
                if let Some(flat_h) = span.flat_segment {
                    write!(out, r#","flatSegment":"{flat_h}""#)?;
                }
                out.write_char('}')?;
            }
            out.write_char(']')?;
        }
        out.write_char('}')?;
    }
    out.write_str("]}")?;
    Ok(out.into_bytes())
}
