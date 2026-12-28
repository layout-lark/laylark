//! Compact client inventory. Neither geometry columns nor raw bytes cross
//! the JS boundary. Very large placement runs stay indexed on disk.
use super::*;
use laylark_evidence::Value;
use laylark_num::Num;
use laylark_raster::Budget;
use laylark_record::{
    Bounds, Hash, Layer,
    graph::{Extent, Placement, PlacementElements, PlacementOrigin, PlacementTransform},
    prov::{DefaultProvenance, OriginKind},
    sidecar::{Json, Sidecar},
};
use laylark_view::budget::Class;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt::{self, Write},
};

fn bbox(out: &mut String, extent: Extent) -> fmt::Result {
    match extent {
        Extent::Known(Bounds { min: [x, y], max: [u, v] }) => write!(out, "[{x},{y},{u},{v}]"),
        _ => out.write_str("null"),
    }
}
fn real(out: &mut String, key: &str, bits: Option<[u8; 8]>, default: i32) -> fmt::Result {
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
        // REAL8 is dyadic, with at most 312 binary fractional places.
        let s = n.fixed_decimal_string(312).map_err(|_| fmt::Error)?;
        write!(out, r#","{key}":{},"{key}Exact":null"#, s.trim_end_matches('0'))
    }
}
fn reference(out: &mut String, edge: &Placement) -> fmt::Result {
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
    real(out, "mag", transform.mag, 1)?;
    real(out, "angle", transform.angle, 0)?;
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

// Wire v2 only compresses plain, exactly representable D4 references.
// Keep the original REAL8 values for every transform outside this set.
fn sref(edge: &Placement) -> Option<(u64, u16, [i32; 2])> {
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

fn references<'a>(
    out: &mut String,
    edges: impl Iterator<Item = &'a Placement>,
    compact: bool,
) -> fmt::Result {
    out.push_str(r#","refs":["#);
    let mut flat = String::new();
    let mut first = true;
    for edge in edges {
        if compact && let Some((ordinal, flags, [x, y])) = sref(edge) {
            if !flat.is_empty() {
                flat.push(',');
            }
            write!(flat, "{ordinal},{},{flags},{x},{y}", edge.child)?;
        } else {
            if !first {
                out.push(',');
            }
            first = false;
            reference(out, edge)?;
        }
    }
    out.push(']');
    if compact {
        out.push_str(r#","srefs":["#);
        out.push_str(&flat);
        out.push(']');
    }
    Ok(())
}

pub(crate) trait LayoutInventoryExt {
    fn inventory(&self) -> std::result::Result<String, fmt::Error>;
    fn inventory_from(
        &self,
        sidecar_source: Option<&dyn laylark_record::blob::ReadAt>,
    ) -> std::result::Result<String, fmt::Error>;
    fn node_refs(
        &self,
        body: &[u8],
        generation: u64,
        budget: &Budget<'_>,
    ) -> std::result::Result<String, u16>;
}

impl LayoutInventoryExt for Layout<'_> {
    fn inventory(&self) -> std::result::Result<String, fmt::Error> {
        let sidecar = self.sidecar.as_ref().map(|b| b as &dyn laylark_record::blob::ReadAt);
        self.inventory_from(sidecar)
    }

    fn inventory_from(
        &self,
        sidecar_source: Option<&dyn laylark_record::blob::ReadAt>,
    ) -> std::result::Result<String, fmt::Error> {
        const INLINE_REFS: usize = 8_192;
        let compact = (0u32..)
            .zip(self.cells)
            .filter(|(_, c)| c.reachable)
            .flat_map(|(node, _)| self.edges(node))
            .nth(INLINE_REFS)
            .is_some();
        let mut out = String::from("{");
        if compact {
            out.push_str(r#""inventoryVersion":2,"#);
        }
        let mut emitted_layers_set = std::collections::BTreeSet::new();
        for &root in self.graph.roots() {
            if let Some(cell) = self.cells.get(root as usize) {
                emitted_layers_set.extend(cell.layers.iter().copied());
            }
        }
        let emitted_layers: Vec<Layer> = emitted_layers_set.into_iter().collect();
        write!(out, r#""roots":{:?},"layers":["#, self.graph.roots())?;
        for (i, Layer(l, d)) in emitted_layers.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(out, "[{l},{d}]")?;
        }
        write!(
            out,
            r#"],"nonD4":{},"fractionalArrays":{},"maxArray":{},"largeArrays":{},"structs":["#,
            self.stats.non_d4, self.stats.fractional, self.stats.max_array, self.stats.large_arrays
        )?;
        let sidecar = if let Some(src) = sidecar_source {
            Some(Sidecar::open(src, src.length()).map_err(|_| fmt::Error)?)
        } else {
            None
        };
        let standalone_gds = !self.graph.roots().is_empty()
            && self.graph.roots().iter().all(|&r| {
                self.graph.node(r).is_some_and(|n| n.external.is_some())
            });
        const MAX_LAYER_RUNS: usize = 65_536;
        let mut remaining_runs = MAX_LAYER_RUNS;
        let mut first = true;
        for (node, info) in self.cells.iter().enumerate().filter(|(_, c)| c.reachable) {
            if !first {
                out.push(',');
            }
            first = false;
            let node = u32::try_from(node).map_err(|_| fmt::Error)?;
            let n = self.graph.node(node).ok_or(fmt::Error)?;
            let hash = n.segment.ok_or(fmt::Error)?;
            let seg = self.store.segment(node, hash).ok_or(fmt::Error)?;
            let (display_name, name_hex) = match std::str::from_utf8(n.name) {
                Ok(s) => (Cow::Borrowed(s), None),
                Err(_) => (
                    Cow::Owned(n.name.escape_ascii().to_string()),
                    Some(n.name.iter().map(|b| format!("{b:02x}")).collect::<String>()),
                ),
            };
            write!(
                out,
                r#"{{"node":{node},"name":{:?},"segment":"{}","#,
                Value::from(display_name.as_ref()),
                hash
            )?;
            if let Some(hex) = name_hex {
                write!(out, r#""nameHex":"{hex}","#)?;
            }
            if !standalone_gds && n.external.is_some() {
                out.push_str(r#""external":true,"#);
            }
            if let Some(side) = &sidecar
                && let Some(&block) = self.index.provenance.get(&node)
            {
                let idx = usize::try_from(block).map_err(|_| fmt::Error)?;
                let desc = side.blocks().get(idx).ok_or(fmt::Error)?;
                let raw = side.block_bytes(idx, desc.length).map_err(|_| fmt::Error)?;
                write!(out, r#""originsDigest":"{}","#, Hash::of(&raw))?;
                if !standalone_gds {
                    let count = n.counts.iter().try_fold(0u64, |a, &c| a.checked_add(c));
                    if let Some(count) = count
                        && let Ok(defaults) = DefaultProvenance::decode(&raw, count)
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
                            out.push_str(r#""pinRanges":["#);
                            for (i, (rs, re)) in pin_ranges.iter().enumerate() {
                                if i != 0 {
                                    out.push(',');
                                }
                                if *re < (1u64 << 53) {
                                    write!(out, "[{rs},{re}]")?;
                                } else {
                                    write!(out, r#"["{rs}","{re}"]"#)?;
                                }
                            }
                            out.push_str("],");
                        }
                    }
                }
            }
            out.push_str(r#""bbox":"#);
            bbox(&mut out, n.extent)?;
            out.push_str(r#","ownBbox":"#);
            bbox(&mut out, info.own)?;
            write!(out, r#","pages":{},"ranges":["#, seg.directory().len())?;
            for (i, p) in seg.directory().iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                write!(out, "[{},{}]", p.first_element, p.first_element + p.element_count - 1)?;
            }
            out.push_str(r#"],"physical":{"#);
            for (i, p) in seg.directory().iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                write!(out, r#""{i}":["#)?;
                for (j, l) in p.layer_bounds.iter().enumerate() {
                    if j != 0 {
                        out.push(',');
                    }
                    write!(out, r#""{},{}""#, l.layer.0, l.layer.1)?;
                }
                out.push(']');
            }
            out.push('}');
            if seg.directory().len() > 16 {
                out.push_str(r#","pageBounds":["#);
                for (i, p) in seg.directory().iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    if p.uncullable || p.layer_bounds.iter().any(|row| row.has_absolute_width) {
                        out.push_str("null");
                    } else {
                        let mut ext = Extent::Empty;
                        for row in &p.layer_bounds {
                            ext = union(ext, Extent::Known(row.bounds));
                        }
                        bbox(&mut out, ext)?;
                    }
                }
                out.push(']');
            }
            if self.disk.is_none()
                && remaining_runs > 0
                && self.graph.virtual_flattens(node).is_empty()
                && let Some(side) = &sidecar
            {
                let mut runs: Vec<(u64, u64, usize)> = Vec::new();
                let mut ok = true;
                for (i, p) in seg.directory().iter().enumerate() {
                    let Some(packed) = self.index.packed.get(&p.hash) else {
                        ok = false;
                        break;
                    };
                    let Ok(page_bytes) = self.index.packed_bytes(side, p.hash, packed.length)
                    else {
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
                    out.push_str(r#","layerRuns":["#);
                    for (i, (start, end, li)) in runs.iter().enumerate() {
                        if i != 0 {
                            out.push(',');
                        }
                        if *end < (1u64 << 53) {
                            write!(out, "[{start},{end},{li}]")?;
                        } else {
                            write!(out, r#"["{start}","{end}",{li}]"#)?;
                        }
                    }
                    out.push(']');
                }
            }
            let mut elements = |key: &str, counts: &BTreeMap<Layer, u64>, exclude_own: bool| {
                let mut first = true;
                for (layer, &total) in counts {
                    let own = if exclude_own {
                        info.own_elements.get(layer).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    let count = total.saturating_sub(own);
                    if count == 0 {
                        continue;
                    }
                    let Ok(li) = emitted_layers.binary_search(layer) else {
                        continue;
                    };
                    if first {
                        write!(out, r#","{key}":["#)?;
                        first = false;
                    } else {
                        out.push(',');
                    }
                    write!(out, "[{li},{count}]")?;
                }
                if !first {
                    out.push(']');
                }
                Ok::<_, fmt::Error>(())
            };
            elements("layerElements", &info.own_elements, false)?;
            if !info.chunks.is_empty() {
                elements("diskSubtreeElements", &info.expanded_elements, true)?;
                out.push_str(r#","diskLayers":["#);
                for (i, Layer(l, d)) in info.disk_layers.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    write!(out, r#""{l},{d}""#)?;
                }
                out.push(']');
            }
            write!(
                out,
                r#","refsOnDisk":{},"refCount":{}"#,
                !info.chunks.is_empty(),
                n.counts[5] + n.counts[6]
            )?;
            references(&mut out, self.edges(node), compact)?;
            let vspans = self.graph.virtual_flattens(node);
            if !vspans.is_empty() {
                out.push_str(r#","virtualFlattens":["#);
                for (i, span) in vspans.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    let [a, b, c, d] = laylark_record::graph::d4_matrix(span.orient);
                    // Column-major JS matrix [m00, m10, m01, m11, tx, ty] = [a, c, b, d, tx, ty].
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
                        out.push_str(r#","skipped":["#);
                        for (j, &ord) in span.skipped_donor.iter().enumerate() {
                            if j != 0 {
                                out.push(',');
                            }
                            write!(out, "{ord}")?;
                        }
                        out.push(']');
                    }
                    if let Some(flat_h) = span.flat_segment {
                        write!(out, r#","flatSegment":"{flat_h}""#)?;
                    }
                    out.push('}');
                }
                out.push(']');
            }
            out.push('}');
        }
        out.push_str("]}");
        Ok(out)
    }
    /// The owner holds one immutable generation for the whole read. Clients can
    /// echo /status.generation as revision to reject a switch between pages.
    fn node_refs(
        &self,
        body: &[u8],
        generation: u64,
        budget: &Budget<'_>,
    ) -> std::result::Result<String, u16> {
        let Json::Object(fields) =
            Json::parse(std::str::from_utf8(body).map_err(|_| 400u16)?).map_err(|_| 400u16)?
        else {
            return Err(400);
        };
        if let Some(revision) = fields.get("revision") {
            let (Json::String(s) | Json::Number(s)) = revision else { return Err(400) };
            if s.parse::<u64>().map_err(|_| 400u16)? != generation {
                return Err(409);
            }
        }
        let field = |name: &str| match fields.get(name) {
            Some(Json::Number(n)) => n.parse::<usize>().map_err(|_| 400u16),
            _ => Err(400u16),
        };
        let node = u32::try_from(field("node")?).map_err(|_| 400u16)?;
        let offset = field("offset")?;
        let limit = field("limit")?.min(500);
        let info = self.cells.get(node as usize).filter(|c| c.reachable).ok_or(404u16)?;
        let counts = self.graph.node(node).ok_or(404u16)?.counts;
        let total = counts[5] + counts[6];
        let mut out = format!(r#"{{"node":{node},"total":{total},"offset":{offset},"refs":["#);
        let mut first = true;
        let mut emit = |edge: &Placement| {
            if !first {
                out.push(',');
            }
            first = false;
            reference(&mut out, edge).map_err(|_| 503u16)
        };
        if info.chunks.is_empty() {
            for edge in self.edges(node).skip(offset).take(limit) {
                emit(edge)?;
            }
        } else {
            let disk = self.disk.ok_or(503u16)?;
            let (mut skip, mut left) = (offset, limit);
            for chunk in &info.chunks {
                if left == 0 {
                    break;
                }
                if skip >= chunk.count {
                    skip -= chunk.count;
                    continue;
                }
                let _scratch = budget
                    .reserve(Class::Scratch, chunk.count as u64 * 256 + 65536)
                    .map_err(|_| 503u16)?;
                let edges = disk.read_edges(chunk).map_err(|_| 409u16)?;
                for edge in edges.iter().skip(skip).take(left) {
                    emit(edge)?;
                    left -= 1;
                }
                skip = 0;
            }
        }
        out.push_str("]}");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_gds::real8::Real8;
    use laylark_record::Transform;

    #[test]
    fn compact_ordinal_and_transform_boundaries() {
        let mut edge = Placement {
            child: 3,
            elements: PlacementElements::Reference { element: (1 << 53) - 1, page: 0 },
            transform: PlacementTransform::Gds {
                origin: [-1, 2],
                transform: Transform {
                    flags: 0x8002,
                    angle: Some(Real8::encode_exact(&Num::from(-90)).unwrap().bytes()),
                    mag: None,
                },
                array: None,
            },
            origin: PlacementOrigin::External,
            position: None,
            place_seq: None,
            extent: Extent::Empty,
        };
        assert_eq!(sref(&edge), Some(((1 << 53) - 1, 15, [-1, 2])));
        edge.place_seq = Some(0);
        assert!(sref(&edge).is_none());
        edge.place_seq = None;
        edge.origin = PlacementOrigin::FlattenCopy(1);
        assert!(sref(&edge).is_none());
        edge.origin = PlacementOrigin::External;
        edge.elements = PlacementElements::Reference { element: 1 << 53, page: 0 };
        assert!(sref(&edge).is_none());
        edge.elements = PlacementElements::Reference { element: 0, page: 0 };
        let PlacementTransform::Gds { transform, .. } = &mut edge.transform else { panic!() };
        transform.flags = 4;
        assert!(sref(&edge).is_none());
    }
}
