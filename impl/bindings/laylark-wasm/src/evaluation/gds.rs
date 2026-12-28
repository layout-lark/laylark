//! Direct read-only GDSII snapshot builder for WebAssembly sessions.
//! Pure in-memory (zero threads, zero OS filesystem) and bounded by `Budget`.
use super::*;
use documents::Sink;
use inventory::{local_extent, placed, union};
use laylark_gds::{
    GdsError,
    reader::{self, Input as GdsInput, RawReader, ReadLimits, StructureInfo},
    record::RecordKind as K,
};
use laylark_record::{
    Hash, RecordError, Segment, SegmentBuilder, Transform,
    blob::{BlobStore, MemoryBlobStore},
    graph::{
        ArrayReference, Extent, ExternalStructure, Graph, GraphBuilder, GraphPayloads, NodeDraft,
        Placement, PlacementElements, PlacementOrigin, PlacementTransform, Residency,
    },
    sidecar::{
        self, Block, BlockKind, CompanionIndex, CompanionLocation, ContentIndex, ExportId,
        GdsStructure, Header, IdentityMap, LogicalValue, PackedBlob, Sidecar,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

pub(crate) struct GdsSnapshot<'a> {
    pub(super) sidecar: Vec<u8>,
    pub(super) manifest: Vec<u8>,
    pub(super) evidence: Vec<u8>,
    pub(super) report: Vec<u8>,
    pub(super) _held: Lease<'a>,
}

fn gds_error_json(message: &str, share: u64) -> Problem {
    let mut out = Sink::new(share.max(1024));
    let _ = out.write_str(r#"{"kind":"error","code":"gds:invalid","message":"#);
    let _ = out.quoted(message);
    let _ = out.write_str(r#","loc":null,"context":null,"extra":{},"suggestion":null,"related":[]}"#);
    Problem::Rendered(out.as_str().to_owned())
}

fn map_gds_err(err: GdsError, share: u64) -> Problem {
    match err {
        GdsError::Limit { .. } => Failure::Reduce.into(),
        other => gds_error_json(&other.to_string(), share),
    }
}

/// Pure RFC 1321 MD5 digest (zero external crate dependency).
fn md5_digest(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K_TAB: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    let mut compress = |block: &[u8; 64]| {
        let mut m = [0u32; 16];
        for (slot, chunk) in m.iter_mut().zip(block.chunks_exact(4)) {
            *slot = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) & 15),
                32..=47 => (b ^ c ^ d, (3 * i + 5) & 15),
                _ => (c ^ (b | (!d)), (7 * i) & 15),
            };
            let temp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f).wrapping_add(K_TAB[i]).wrapping_add(m[g]).rotate_left(S[i]),
            );
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    };

    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        let block: &[u8; 64] = chunk.try_into().expect("64-byte chunk");
        compress(block);
    }
    let rem = chunks.remainder();
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total_blocks = if rem.len() < 56 { 1 } else { 2 };
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let len_off = total_blocks * 64 - 8;
    tail[len_off..len_off + 8].copy_from_slice(&bit_len.to_le_bytes());
    for idx in 0..total_blocks {
        let block: &[u8; 64] = tail[idx * 64..(idx + 1) * 64].try_into().expect("64-byte tail");
        compress(block);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn validate_all_references(
    structures: &[StructureInfo],
    roots: &[&StructureInfo],
    limits: ReadLimits,
    share: u64,
) -> Job<Vec<usize>> {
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
    let mut visit_from = |start: usize| -> Job<()> {
        if !matches!(visits[start], Visit::New) {
            return Ok(());
        }
        visits[start] = Visit::Active;
        stack.push(Frame { node: start, next: 0, height: 0 });
        while !stack.is_empty() {
            let depth = u64::try_from(stack.len()).unwrap_or(u64::MAX);
            let Some(frame) = stack.last_mut() else { break };
            let Some(reference) = structures[frame.node].references.get(frame.next) else {
                order.push(frame.node);
                visits[frame.node] = Visit::Done(frame.height);
                stack.pop();
                continue;
            };
            let Some(&target) = lookup.get(reference.name.as_ref()) else {
                return Err(gds_error_json("GDS reference target is absent from the library", share));
            };
            match visits[target] {
                Visit::Active => return Err(gds_error_json("GDS reference cycle", share)),
                Visit::Done(height) => {
                    if depth
                        .checked_add(height)
                        .is_none_or(|value| value > limits.max_reference_depth)
                    {
                        return Err(gds_error_json("GDS reference depth limit exceeded", share));
                    }
                    frame.height = frame.height.max(1 + height);
                    frame.next += 1;
                }
                Visit::New => {
                    if depth > limits.max_reference_depth {
                        return Err(gds_error_json("GDS reference depth limit exceeded", share));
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
        nodes: &BTreeMap<&[u8], (u32, Extent)>,
        share: u64,
    ) -> Job<()> {
        match kind {
            Some(K::ReferenceName) => {
                let name = b.strip_suffix(&[0]).unwrap_or(b);
                self.child = nodes.get(name).copied();
            }
            Some(K::Transform) => {
                let raw: [u8; 2] =
                    b.try_into().map_err(|_| gds_error_json("invalid STRANS record", share))?;
                self.transform.flags = u16::from_be_bytes(raw);
            }
            Some(K::Magnification) => {
                let raw: [u8; 8] =
                    b.try_into().map_err(|_| gds_error_json("invalid MAG record", share))?;
                self.transform.mag = Some(raw);
            }
            Some(K::Angle) => {
                let raw: [u8; 8] =
                    b.try_into().map_err(|_| gds_error_json("invalid ANGLE record", share))?;
                self.transform.angle = Some(raw);
            }
            Some(K::ColumnsRows) => {
                let &[a, b, c, d] = b else {
                    return Err(gds_error_json("invalid COLROW record", share));
                };
                self.dims = Some((u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])));
            }
            Some(K::Xy) => {
                for (coord, bytes) in self.points.iter_mut().flatten().zip(b.chunks_exact(4)) {
                    *coord = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn into_edge(self, element: u64, share: u64) -> Job<Placement> {
        let Some((child, bounds)) = self.child else {
            return Err(gds_error_json("missing child structure reference", share));
        };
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
    total_bytes: u64,
}

impl Pack {
    fn push(&mut self, kind: BlockKind, bytes: Vec<u8>, limit: u64) -> laylark_record::Result<u32> {
        let next = self
            .total_bytes
            .checked_add(bytes.len() as u64 + 32)
            .ok_or(RecordError::Limit)?;
        if next > limit {
            return Err(RecordError::Limit);
        }
        self.total_bytes = next;
        self.blocks.push((kind, bytes));
        // The skeleton precedes these blocks at ordinal zero.
        u32::try_from(self.blocks.len()).map_err(|_| RecordError::Limit)
    }

    fn put(&mut self, hash: Hash, bytes: &[u8], limit: u64) -> laylark_record::Result<()> {
        if !self.index.packed.contains_key(&hash) {
            let mut owned = Vec::new();
            owned.try_reserve_exact(bytes.len()).map_err(|_| RecordError::Limit)?;
            owned.extend_from_slice(bytes);
            let block = self.push(BlockKind::SegmentPack, owned, limit)?;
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
        limit: u64,
    ) -> Job<Vec<u8>> {
        let skeleton = graph.encode_skeleton()?;
        let digest = Hash::of(&skeleton);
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
        self.push(BlockKind::IdentityMap, ids.encode()?, limit).map_err(|_| Failure::Reduce)?;

        let mut companions = CompanionIndex { skeleton: digest, pages: BTreeMap::new() };
        for &(node, page) in payloads.placements.keys() {
            let bytes =
                payloads.encode_placement_page(node, page)?.ok_or(Failure::Record)?;
            let length = bytes.len() as u64;
            let c_digest = Hash::of(&bytes);
            let block = self
                .push(BlockKind::PlacementCompanion, bytes, limit)
                .map_err(|_| Failure::Reduce)?;
            let segment = self.index.structures[&node].segment;
            companions.pages.insert(
                (node, page),
                CompanionLocation {
                    segment,
                    digest: c_digest,
                    range: PackedBlob { block, offset: 0, length },
                },
            );
        }
        if !companions.pages.is_empty() {
            self.push(BlockKind::CompanionIndex, companions.encode()?, limit)
                .map_err(|_| Failure::Reduce)?;
        }
        self.push(BlockKind::ContentIndex, self.index.encode()?, limit)
            .map_err(|_| Failure::Reduce)?;

        let header_len = header.encode()?.len();
        let estimated = 128usize
            .saturating_add(header_len)
            .saturating_add(skeleton.len())
            .saturating_add(self.blocks.iter().map(|(_, b)| b.len() + 32).sum::<usize>());
        if estimated as u64 > limit {
            return Err(Failure::Reduce.into());
        }
        let skeleton_slice = skeleton.as_slice();
        let slices: Vec<_> = self.blocks.iter().map(|(k, b)| (*k, b.as_slice())).collect();
        let mut blocks = vec![Block::new(BlockKind::Skeleton, false, &skeleton_slice)];
        blocks.extend(slices.iter().map(|(k, b)| Block::new(*k, true, b)));
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(estimated).map_err(|_| Failure::Reduce)?;
        sidecar::write(header, &blocks, &mut bytes)?;
        drop(self.blocks);
        if bytes.len() as u64 > limit {
            return Err(Failure::Reduce.into());
        }
        let slice = bytes.as_slice();
        let side = Sidecar::open(&slice, bytes.len() as u64)?;
        self.index.validate(&side)?;
        Ok(bytes)
    }
}

fn describe_gds(sidecar: &[u8], gds_length: u64, limit: u64) -> Job<Vec<u8>> {
    let sc = Sidecar::open(&sidecar, limit)?;
    let index = sc.content_index(limit)?.ok_or(Failure::Record)?;
    let stored = sc.load_graph(limit)?;
    let graph = stored.graph();
    let ids = stored.identities(limit)?.ok_or(Failure::Record)?;
    let mut out = Sink::new(limit);
    write!(out, r#"{{"content":"{}","roots":["#, Hash::of(sidecar))?;
    for (i, node) in graph.roots().iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        write!(out, "{node}")?;
    }
    out.write_str(r#"],"nodes":["#)?;
    let mut first = true;
    for idx in 1..graph.node_count() {
        let node = u32::try_from(idx).map_err(|_| Failure::Record)?;
        let Some(addr) = graph.node(node).and_then(|n| n.segment) else {
            continue;
        };
        if !first {
            out.write_char(',')?;
        }
        first = false;
        let seg = index.load_segment(&sc, addr, limit)?;
        write!(
            out,
            r#"{{"node":{node},"segment":"{addr}","elements":"{}","pages":["#,
            seg.element_count()
        )?;
        for (k, p) in seg.directory().iter().enumerate() {
            if k != 0 {
                out.write_char(',')?;
            }
            write!(out, r#""{}""#, p.hash)?;
        }
        out.write_str("]}")?;
    }
    out.write_str(r#"],"occurrences":["#)?;
    for (i, (id, v)) in ids.rows.iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        let (namespace, n) = match id {
            ExportId::Generation(n) => ("gen", n),
            ExportId::Trial(n) => ("trial", n),
            ExportId::Aborted(n) => ("aborted", n),
        };
        write!(out, r#"{{"id":"{namespace}:{n}","node":{},"cold":null}}"#, v.node)?;
    }
    write!(
        out,
        r#"],"sources":[],"warnings":[],"readonly_gds":true,"gds_bytes":{gds_length}}}"#
    )?;
    Ok(out.into_bytes())
}

fn build_documents(
    file_name: &str,
    md5_hex: &str,
    gds_length: u64,
    dbu: &laylark_num::Num,
    graph: &Graph,
    limit: u64,
) -> Job<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let mut manifest = Sink::new(limit);
    manifest.write_str(r#"{"schema":"laylark-manifest/1","source_kind":"external_gds","gds_file":"#)?;
    manifest.quoted(file_name)?;
    write!(manifest, r#","gds_md5":"{md5_hex}","gds_length":{gds_length},"logical_roots":["#)?;

    let mut root_names: Vec<String> = Vec::with_capacity(graph.roots().len());
    for (i, &node) in graph.roots().iter().enumerate() {
        if i != 0 {
            manifest.write_char(',')?;
        }
        let raw = graph.node(node).ok_or(Failure::Record)?.name;
        manifest.write_str(r#"{"logical_root_id":"#)?;
        match std::str::from_utf8(raw) {
            Ok(s) => {
                manifest.quoted(s)?;
                manifest.write_str(r#","final_strname":{"utf8":"#)?;
                manifest.quoted(s)?;
                manifest.write_char('}')?;
                root_names.push(s.to_owned());
            }
            Err(_) => {
                let escaped = raw.escape_ascii().to_string();
                let hex = hex_bytes(raw);
                manifest.quoted(&escaped)?;
                write!(manifest, r#","final_strname":{{"hex":"{hex}"}}"#)?;
                root_names.push(escaped);
            }
        }
        write!(manifest, r#","gen_id":"gen:{}"}}"#, node - 1)?;
    }
    manifest.write_str("]}")?;

    let mut evidence = Sink::new(limit);
    let unit = format!(r#"{{"num":"{}","den":"{}"}}"#, dbu.numerator(), dbu.denominator());
    write!(
        evidence,
        r#"{{"schema":"laylark-evidence/1","eval_mode":"external_gds","entry_name":null,"bound_tech_impl":null,"gds_md5":"{md5_hex}","effective_dbu_um":{unit},"effective_grid_um":{unit},"generations":[],"source_inputs":{{"roots":[],"sources":[],"netlists":[],"external_gds":[{{"name":"#
    )?;
    evidence.quoted(file_name)?;
    evidence.write_str(r#","rel_path":"#)?;
    evidence.quoted(file_name)?;
    write!(
        evidence,
        r#","md5":"{md5_hex}","bytes":{gds_length},"structures":{},"layers":{},"roots":["#,
        graph.node_count().saturating_sub(1),
        graph.layers().len()
    )?;
    for (i, name) in root_names.iter().enumerate() {
        if i != 0 {
            evidence.write_char(',')?;
        }
        evidence.quoted(name)?;
    }
    evidence.write_str("]}]}}")?;

    let mut report = Sink::new(limit);
    write!(
        report,
        r#"{{"schema":"laylark-report/1","status":"ok","completed":true,"modes":{{"eval_mode":"external_gds"}},"diagnostics":[],"outputs":{{"gds_md5":"{md5_hex}","gds_length":{gds_length}}}}}"#
    )?;
    Ok((manifest.into_bytes(), evidence.into_bytes(), report.into_bytes()))
}

pub(super) fn record_gds<'a>(
    b: &'a Budget<'a>,
    j: &Json,
    data: Input,
    share: u64,
) -> Job<(GdsSnapshot<'a>, Vec<u8>)> {
    let Json::Object(fields) = j else {
        return Err(Failure::Invalid.into());
    };
    let file_name = match fields.get("name") {
        None => "input.gds",
        Some(v) => {
            let s = text(v)?;
            if s.is_empty() || s.len() > 1024 || s.contains('\0') {
                return Err(Failure::Invalid.into());
            }
            s
        }
    };
    if data.len == 0 {
        return Err(gds_error_json("GDS file is empty", share));
    }
    if u64::from(data.len) > share {
        return Err(Failure::Reduce.into());
    }
    let _input_pin = b.reserve(Class::Pinned, u64::from(data.len)).map_err(Failure::from)?;
    let gds_len = u64::from(data.len);
    let sidecar_cap = share;
    let built: Job<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)> = data
        .read(|bytes| {
            Ok(build_from_bytes(bytes, file_name, share, sidecar_cap))
        })?;
    let (sidecar, manifest, evidence, report) = built?;
    let out = describe_gds(&sidecar, gds_len, share)?;
    let held_bytes = (sidecar.len() + manifest.len() + evidence.len() + report.len()) as u64;
    let held = b.reserve(Class::Decoded, held_bytes).map_err(Failure::from)?;
    let snapshot = GdsSnapshot { sidecar, manifest, evidence, report, _held: held };
    Ok((snapshot, out))
}

fn build_from_bytes(
    bytes: &[u8],
    file_name: &str,
    share: u64,
    sidecar_cap: u64,
) -> Job<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)> {
    let limits = ReadLimits {
        max_bytes: share,
        max_records: u64::MAX,
        max_structures: 200_000,
        max_record_bytes: u16::MAX,
        max_reference_depth: 512,
    };
    let (index, _) = reader::index_library_with_policy(
        GdsInput::Slice(bytes),
        limits,
        laylark_gds::ReadPolicy::TapeoutCompat,
    )
    .map_err(|e| map_gds_err(e, share))?;
    let (_, dbu) = index
        .units
        .identified_values()
        .map_err(|e| map_gds_err(e, share))?;
    let structures = &index.structures;
    if structures.is_empty() {
        return Err(gds_error_json("GDS library contains no structures", share));
    }
    let targets: BTreeSet<&[u8]> =
        structures.iter().flat_map(|s| s.references.iter().map(|r| r.name.as_ref())).collect();
    let roots: Vec<&StructureInfo> =
        structures.iter().filter(|s| !targets.contains(s.name.as_ref())).collect();
    let order = validate_all_references(structures, &roots, limits, share)?;

    let md5 = md5_digest(bytes);
    let md5_hex = hex_bytes(&md5);

    let mut nodes: BTreeMap<&[u8], (u32, Extent)> = BTreeMap::new();
    let mut builder = GraphBuilder::default();
    let mut pack = Pack::default();
    let mut edge_bytes_used: u64 = 0;
    let edge_cap = share / 2;
    let placement_size = std::mem::size_of::<Placement>() as u64;

    for &s_idx in &order {
        let s = &structures[s_idx];
        let blobs = MemoryBlobStore::default();
        let mut reader = RawReader::new(GdsInput::Slice(bytes), s.range, limits);
        let mut raw = Vec::with_capacity(128);
        let mut counts = [0u64; 7];
        let mut strclass = None;
        let mut edges = Vec::new();
        let mut ordinal = 0u64;
        let mut seg_builder = SegmentBuilder::new(|h, page_bytes: &[u8]| {
            pack.put(h, page_bytes, sidecar_cap)
        });

        while let Some(record) = reader.next_record().map_err(|e| map_gds_err(e, share))? {
            let kind = match record.kind() {
                Some(K::StructureClass) => {
                    let payload: [u8; 2] = record
                        .payload()
                        .try_into()
                        .map_err(|_| gds_error_json("invalid STRCLASS record", share))?;
                    strclass = Some(u16::from_be_bytes(payload));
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
            counts[kind] += 1;
            let mut reference = Reference::default();
            loop {
                let r = reader
                    .next_record()
                    .map_err(|e| map_gds_err(e, share))?
                    .ok_or_else(|| gds_error_json("GDS element missing ENDEL", share))?;
                raw.extend_from_slice(r.bytes());
                if kind >= 5 {
                    reference.field(r.kind(), r.payload(), &nodes, share)?;
                }
                if raw.len() >= laylark_record::PAGE_SIZE / 2 {
                    let mut stream = seg_builder
                        .begin_gds_element(&blobs)
                        .map_err(|e| map_record_err(e, share))?;
                    stream.push_chunk(&raw).map_err(|e| map_record_err(e, share))?;
                    let mut r = r;
                    while r.kind() != Some(K::EndElement) {
                        r = reader
                            .next_record()
                            .map_err(|e| map_gds_err(e, share))?
                            .ok_or_else(|| gds_error_json("GDS element missing ENDEL", share))?;
                        if kind >= 5 {
                            reference.field(r.kind(), r.payload(), &nodes, share)?;
                        }
                        stream.push_chunk(r.bytes()).map_err(|e| map_record_err(e, share))?;
                    }
                    stream.finish().map_err(|e| map_record_err(e, share))?;
                    break;
                }
                if r.kind() == Some(K::EndElement) {
                    seg_builder.push_gds_element(&raw).map_err(|e| map_record_err(e, share))?;
                    break;
                }
            }
            if kind >= 5 {
                edge_bytes_used = edge_bytes_used.saturating_add(placement_size);
                if edge_bytes_used > edge_cap {
                    return Err(Failure::Reduce.into());
                }
                edges.push(reference.into_edge(ordinal, share)?);
            }
            ordinal += 1;
        }

        let seg: Segment = seg_builder.finish().map_err(|e| map_record_err(e, share))?;
        for info in blobs.list().map_err(|e| map_record_err(e, share))? {
            if let Some(reader) = blobs.get(info.hash).map_err(|e| map_record_err(e, share))? {
                let size = usize::try_from(info.length).map_err(|_| Failure::Reduce)?;
                let mut buf = Vec::new();
                buf.try_reserve_exact(size).map_err(|_| Failure::Reduce)?;
                buf.resize(size, 0);
                let mut at = 0usize;
                while at < buf.len() {
                    let n = reader
                        .read_at(at as u64, &mut buf[at..])
                        .map_err(|e| map_record_err(e, share))?;
                    if n == 0 {
                        return Err(Failure::Record.into());
                    }
                    at += n;
                }
                pack.put(info.hash, &buf, sidecar_cap).map_err(|e| map_record_err(e, share))?;
            }
        }

        for edge in &mut edges {
            if let PlacementElements::Reference { element, page } = &mut edge.elements {
                let p = seg.page_for_element(*element).ok_or(Failure::Record)?;
                *page = u32::try_from(p).map_err(|_| Failure::Record)?;
            }
        }

        let seg_hash = seg.hash();
        let own = local_extent(&seg);
        let mut extent = own;
        for edge in &edges {
            extent = union(extent, edge.extent);
        }
        let local_layers: Vec<_> = seg.layers().to_vec();
        let node = builder
            .add_node(NodeDraft {
                external: Some(ExternalStructure {
                    md5,
                    original_name: s.name.to_vec(),
                    strclass,
                }),
                name: s.name.to_vec(),
                segment: Some(seg_hash),
                counts,
                local_extent: own,
                local_layers,
                residency: [
                    Residency::Resident,
                    Residency::Absent,
                    Residency::Absent,
                    Residency::Absent,
                ],
                ..Default::default()
            })
            .map_err(|e| map_record_err(e, share))?;
        for edge in edges {
            builder.place(node, edge).map_err(|e| map_record_err(e, share))?;
        }
        nodes.insert(s.name.as_ref(), (node, extent));
        pack.index.structures.insert(
            node,
            GdsStructure { segment: seg_hash, bgnstr: s.range.start, pages: Vec::new() },
        );
        let seg_header = seg.encode_header().map_err(|e| map_record_err(e, share))?;
        pack.put(seg_hash, &seg_header, sidecar_cap).map_err(|e| map_record_err(e, share))?;
    }

    for root in roots {
        let (node, _) = nodes[root.name.as_ref()];
        builder.commit_root(node).map_err(|e| map_record_err(e, share))?;
    }
    let (graph, payloads) = builder.finish().map_err(|e| map_record_err(e, share))?;
    let header = Header {
        gds_md5: md5,
        gds_length: bytes.len() as u64,
        dbu: Some(dbu.clone()),
        dbu_um: Some(dbu.clone()),
        grid: Some(dbu.clone()),
        ..Default::default()
    };
    let sidecar = pack.encode(&header, &graph, &payloads, sidecar_cap)?;
    let (manifest, evidence, report) =
        build_documents(file_name, &md5_hex, bytes.len() as u64, &dbu, &graph, share)?;
    Ok((sidecar, manifest, evidence, report))
}

fn map_record_err(err: RecordError, share: u64) -> Problem {
    match err {
        RecordError::Limit => Failure::Reduce.into(),
        other => gds_error_json(&other.to_string(), share),
    }
}
