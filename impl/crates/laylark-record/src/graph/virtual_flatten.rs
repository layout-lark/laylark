//! Virtual flatten span metadata and D4 integer DBU transform helpers.

use std::{collections::BTreeMap, ops::Range};

use crate::{
    Bounds, Hash, RecordError, Result,
    graph::{Extent, NodeId, Placement, PlacementElements, PlacementTransform},
    sidecar::Json,
};

const INVALID: RecordError = RecordError::Format("invalid virtual flatten metadata");

/// One virtually flattened donor span embedded inside a parent node's GDS element stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VirtualSpan {
    /// Donor node ID in the generation graph.
    pub donor: NodeId,
    /// First parent GDS element ordinal covered by this span.
    pub first: u64,
    /// Number of parent GDS elements emitted by this span.
    pub count: u64,
    /// Total virtual elements emitted by strictly earlier spans in the same parent node.
    pub preceding_virtual: u64,
    /// D4 orientation code (`0..8`: `R0, R90, R180, R270, MX, MXR90, MY, MYR90`).
    pub orient: u8,
    /// Integer DBU translation applied after `orient`.
    pub offset_dbu: [i64; 2],
    /// Parent placement sequence number.
    pub place_seq: u64,
    /// Sorted donor GDS ordinals skipped during flatten (pin-rendered labels).
    pub skipped_donor: Vec<u64>,
    /// Sorted disjoint RLE ranges of donor GDS ordinals that are uncut `Shape::Box` elements.
    pub box_ranges: Vec<Range<u64>>,
    /// Optional content hash of a pre-filtered donor segment omitting skipped pin labels.
    pub flat_segment: Option<Hash>,
    /// Conservative parent-local extent of this span, if known.
    pub extent: Extent,
}

/// Physical storage location of a parent GDS element ordinal after resolving virtual flatten spans.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ElementLocation {
    /// Stored directly in `node`'s own segment at `own_ordinal`.
    Own { node: NodeId, own_ordinal: u64 },
    /// Stored in `donor`'s own segment at `donor_own_ordinal`, mapped into the queried parent
    /// coordinate space by `(orient, offset_dbu)`.
    Virtual {
        donor: NodeId,
        donor_own_ordinal: u64,
        orient: u8,
        offset_dbu: [i64; 2],
        is_uncut_box: bool,
    },
}

impl VirtualSpan {
    /// Map a 0-based physical offset within this span (`0..self.count`) to the donor's GDS ordinal.
    pub fn parent_offset_to_donor_ordinal(&self, offset: u64) -> Option<u64> {
        if offset >= self.count {
            return None;
        }
        if self.skipped_donor.is_empty() {
            return Some(offset);
        }
        let skipped = count_skipped_before(&self.skipped_donor, offset);
        offset.checked_add(skipped)
    }

    /// Map a donor's GDS ordinal to its 0-based physical offset within this span, or `None` if skipped.
    pub fn donor_ordinal_to_parent_offset(&self, donor_ordinal: u64) -> Option<u64> {
        if self.skipped_donor.is_empty() {
            return (donor_ordinal < self.count).then_some(donor_ordinal);
        }
        if self.skipped_donor.binary_search(&donor_ordinal).is_ok() {
            return None;
        }
        let skipped = self.skipped_donor.partition_point(|&s| s < donor_ordinal) as u64;
        let offset = donor_ordinal.checked_sub(skipped)?;
        (offset < self.count).then_some(offset)
    }

    /// True if `donor_gds_ordinal` was originally an uncut `Shape::Box` (re-canonicalized on D4).
    pub fn is_uncut_box(&self, donor_gds_ordinal: u64) -> bool {
        let idx = self.box_ranges.partition_point(|r| r.end <= donor_gds_ordinal);
        self.box_ranges.get(idx).is_some_and(|r| r.contains(&donor_gds_ordinal))
    }

    /// Encode canonical JSON bytes for `PlacementTransform::Exact` of a virtual flatten placement.
    pub fn encode_exact_payload(
        orient: u8,
        offset_dbu: [i64; 2],
        skipped_donor: &[u64],
        box_ranges: &[Range<u64>],
        flat_segment: Option<Hash>,
    ) -> Result<Vec<u8>> {
        if orient >= 8 {
            return Err(INVALID);
        }
        let mut map = BTreeMap::new();
        map.insert("virtual".to_owned(), Json::Bool(true));
        map.insert("orient".to_owned(), Json::Number(orient.to_string()));
        map.insert(
            "offset_dbu".to_owned(),
            Json::Array(vec![
                Json::Number(offset_dbu[0].to_string()),
                Json::Number(offset_dbu[1].to_string()),
            ]),
        );
        if !skipped_donor.is_empty() {
            map.insert(
                "skipped".to_owned(),
                Json::Array(
                    skipped_donor.iter().map(|n| Json::Number(n.to_string())).collect(),
                ),
            );
        }
        if !box_ranges.is_empty() {
            map.insert(
                "boxes".to_owned(),
                Json::Array(
                    box_ranges
                        .iter()
                        .map(|r| {
                            Json::Array(vec![
                                Json::Number(r.start.to_string()),
                                Json::Number(r.end.to_string()),
                            ])
                        })
                        .collect(),
                ),
            );
        }
        if let Some(hash) = flat_segment {
            map.insert("flat_segment".to_owned(), Json::String(hash.to_string()));
        }
        Ok(Json::Object(map).encode()?.into_bytes())
    }

    pub(super) fn parse_from_placement(placement: &Placement) -> Result<Option<Self>> {
        let PlacementElements::Flatten { first, count } = placement.elements else {
            return Ok(None);
        };
        let PlacementTransform::Exact(bytes) = &placement.transform else {
            return Ok(None);
        };
        if !bytes.starts_with(b"{") {
            return Ok(None);
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Ok(None);
        };
        let Ok(Json::Object(map)) = Json::parse(text) else {
            return Ok(None);
        };
        if !matches!(map.get("virtual"), Some(Json::Bool(true))) {
            return Ok(None);
        }
        let orient = match map.get("orient") {
            Some(Json::Number(n)) => n.parse::<u8>().map_err(|_| INVALID)?,
            _ => return Err(INVALID),
        };
        if orient >= 8 {
            return Err(INVALID);
        }
        let offset_dbu = match map.get("offset_dbu") {
            Some(Json::Array(items)) if items.len() == 2 => {
                let x = match &items[0] {
                    Json::Number(n) => n.parse::<i64>().map_err(|_| INVALID)?,
                    _ => return Err(INVALID),
                };
                let y = match &items[1] {
                    Json::Number(n) => n.parse::<i64>().map_err(|_| INVALID)?,
                    _ => return Err(INVALID),
                };
                [x, y]
            }
            _ => return Err(INVALID),
        };
        let skipped_donor = match map.get("skipped") {
            None => Vec::new(),
            Some(Json::Array(items)) => {
                let mut out = crate::wire::vector(items.len())?;
                for item in items {
                    let Json::Number(n) = item else {
                        return Err(INVALID);
                    };
                    let val = n.parse::<u64>().map_err(|_| INVALID)?;
                    if out.last().is_some_and(|&prev| prev >= val) {
                        return Err(INVALID);
                    }
                    out.push(val);
                }
                out
            }
            _ => return Err(INVALID),
        };
        let box_ranges = match map.get("boxes") {
            None => Vec::new(),
            Some(Json::Array(items)) => {
                let mut out: Vec<Range<u64>> = crate::wire::vector(items.len())?;
                for item in items {
                    let Json::Array(pair) = item else { return Err(INVALID) };
                    if pair.len() != 2 {
                        return Err(INVALID);
                    }
                    let (Json::Number(a), Json::Number(b)) = (&pair[0], &pair[1]) else {
                        return Err(INVALID);
                    };
                    let start = a.parse::<u64>().map_err(|_| INVALID)?;
                    let end = b.parse::<u64>().map_err(|_| INVALID)?;
                    if start >= end || out.last().is_some_and(|prev| prev.end > start) {
                        return Err(INVALID);
                    }
                    out.push(start..end);
                }
                out
            }
            _ => return Err(INVALID),
        };
        let flat_segment = match map.get("flat_segment") {
            None => None,
            Some(Json::String(s)) => Some(parse_hash_hex(s)?),
            _ => return Err(INVALID),
        };
        let place_seq = placement.place_seq.ok_or(INVALID)?;
        Ok(Some(Self {
            donor: placement.child,
            first,
            count,
            preceding_virtual: 0,
            orient,
            offset_dbu,
            place_seq,
            skipped_donor,
            box_ranges,
            flat_segment,
            extent: placement.extent,
        }))
    }
}

/// Extract sorted, validated `VirtualSpan` lists for every node in the graph.
pub(super) fn collect_virtual_spans(placements: &[Vec<Placement>]) -> Result<Vec<Vec<VirtualSpan>>> {
    let mut all = crate::wire::vector(placements.len())?;
    for edges in placements {
        let mut spans = Vec::new();
        for edge in edges {
            if let Some(span) = VirtualSpan::parse_from_placement(edge)? {
                spans.push(span);
            }
        }
        spans.sort_by_key(|s| s.first);
        let mut preceding = 0u64;
        for i in 0..spans.len() {
            if i > 0 {
                let prev_end = spans[i - 1]
                    .first
                    .checked_add(spans[i - 1].count)
                    .ok_or(RecordError::Limit)?;
                if prev_end > spans[i].first {
                    return Err(INVALID);
                }
            }
            spans[i].preceding_virtual = preceding;
            preceding = preceding.checked_add(spans[i].count).ok_or(RecordError::Limit)?;
        }
        all.push(spans);
    }
    Ok(all)
}

/// Binary search for the number of entries `s` in strictly-sorted `skipped` such that
/// `s - idx <= offset` (i.e. skipped positions that precede the `offset`-th surviving item).
pub fn count_skipped_before(skipped: &[u64], offset: u64) -> u64 {
    let mut lo = 0usize;
    let mut hi = skipped.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if skipped[mid].saturating_sub(mid as u64) <= offset {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo as u64
}

/// Parse a 64-character lowercase hex BLAKE3 hash string.
fn parse_hash_hex(s: &str) -> Result<Hash> {
    let bytes = s.as_bytes();
    if bytes.len() != 64 {
        return Err(INVALID);
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[2 * i]).ok_or(INVALID)?;
        let lo = hex_nibble(bytes[2 * i + 1]).ok_or(INVALID)?;
        *slot = (hi << 4) | lo;
    }
    Ok(Hash(out))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// D4 2x2 row-major matrix `[a, b, c, d]` for orientation code `0..8`.
pub fn d4_matrix(orient: u8) -> [i8; 4] {
    match orient {
        0 => [1, 0, 0, 1],   // R0
        1 => [0, -1, 1, 0],  // R90
        2 => [-1, 0, 0, -1], // R180
        3 => [0, 1, -1, 0],  // R270
        4 => [1, 0, 0, -1],  // MX
        5 => [0, 1, 1, 0],   // MXR90
        6 => [-1, 0, 0, 1],  // MY
        7 => [0, -1, -1, 0], // MYR90
        _ => [1, 0, 0, 1],
    }
}

/// Recover D4 orientation code `0..8` from a 2x2 orthogonal integer matrix.
pub fn d4_from_matrix(m: [i8; 4]) -> Option<u8> {
    match m {
        [1, 0, 0, 1] => Some(0),
        [0, -1, 1, 0] => Some(1),
        [-1, 0, 0, -1] => Some(2),
        [0, 1, -1, 0] => Some(3),
        [1, 0, 0, -1] => Some(4),
        [0, 1, 1, 0] => Some(5),
        [-1, 0, 0, 1] => Some(6),
        [0, -1, -1, 0] => Some(7),
        _ => None,
    }
}

/// Inverse D4 orientation code (`M^-1 = M^T`).
pub fn d4_inverse(orient: u8) -> u8 {
    let [a, b, c, d] = d4_matrix(orient);
    d4_from_matrix([a, c, b, d]).unwrap_or(0)
}

/// Apply `(orient, offset)` to a 64-bit integer DBU point.
pub fn d4_apply(orient: u8, offset: [i64; 2], p: [i64; 2]) -> Option<[i64; 2]> {
    let [a, b, c, d] = d4_matrix(orient);
    let x = i64::from(a).checked_mul(p[0])?.checked_add(i64::from(b).checked_mul(p[1])?)?;
    let y = i64::from(c).checked_mul(p[0])?.checked_add(i64::from(d).checked_mul(p[1])?)?;
    Some([x.checked_add(offset[0])?, y.checked_add(offset[1])?])
}

/// Apply `(orient, offset)` to a 32-bit integer DBU point.
pub fn d4_apply_i32(orient: u8, offset: [i64; 2], p: [i32; 2]) -> Option<[i32; 2]> {
    let q = d4_apply(orient, offset, [i64::from(p[0]), i64::from(p[1])])?;
    Some([i32::try_from(q[0]).ok()?, i32::try_from(q[1]).ok()?])
}

/// Apply the inverse of `(orient, offset)` to a 64-bit integer DBU point: `M^T * (p - offset)`.
pub fn d4_apply_inv(orient: u8, offset: [i64; 2], p: [i64; 2]) -> Option<[i64; 2]> {
    let dx = p[0].checked_sub(offset[0])?;
    let dy = p[1].checked_sub(offset[1])?;
    let inv = d4_inverse(orient);
    d4_apply(inv, [0, 0], [dx, dy])
}

/// Compose `outer(inner(p))`.
pub fn d4_compose(outer: (u8, [i64; 2]), inner: (u8, [i64; 2])) -> Option<(u8, [i64; 2])> {
    let [a, b, c, d] = d4_matrix(outer.0);
    let [e, f, g, h] = d4_matrix(inner.0);
    let orient = d4_from_matrix([a * e + b * g, a * f + b * h, c * e + d * g, c * f + d * h])?;
    let offset = d4_apply(outer.0, outer.1, inner.1)?;
    Some((orient, offset))
}

/// Transform an axis-aligned `Bounds` by `(orient, offset)`.
pub fn d4_transform_bounds(orient: u8, offset: [i64; 2], b: Bounds) -> Option<Bounds> {
    let p = d4_apply(orient, offset, b.min)?;
    let q = d4_apply(orient, offset, b.max)?;
    Some(Bounds { min: [p[0].min(q[0]), p[1].min(q[1])], max: [p[0].max(q[0]), p[1].max(q[1])] })
}

/// Transform an axis-aligned `Bounds` by the inverse of `(orient, offset)`.
pub fn d4_transform_bounds_inv(orient: u8, offset: [i64; 2], b: Bounds) -> Option<Bounds> {
    let p = d4_apply_inv(orient, offset, b.min)?;
    let q = d4_apply_inv(orient, offset, b.max)?;
    Some(Bounds { min: [p[0].min(q[0]), p[1].min(q[1])], max: [p[0].max(q[0]), p[1].max(q[1])] })
}
