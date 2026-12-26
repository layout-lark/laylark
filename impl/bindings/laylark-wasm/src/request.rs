//! Host-supplied sealed occurrence addresses. This module never generates geometry.
use super::*;
use laylark_raster::{
    Budget,
    engine::{Orientation, Page, Part, Plan},
};
use laylark_record::{Hash, cache::Admission, display::Capabilities};
use laylark_view::{
    budget::{Class, Lease},
    session::{ALL_PLANES, Offer, VECTOR_KINDS, control},
    vector::Limits,
};

pub(crate) const OFFER: Offer = Offer {
    lldb_version: 1,
    filter_groups: true,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    electrical: Capabilities { connectivity: false, assertions: false, check_full: false },
};

pub(crate) fn field<'s>(j: &'s Json, k: &str) -> Result<&'s Json> {
    let Json::Object(m) = j else { return Err(Failure::Invalid) };
    m.get(k).ok_or(Failure::Invalid)
}
pub(crate) fn op(j: &Json) -> Result<&str> {
    let Json::String(name) = field(j, "op")? else { return Err(Failure::Invalid) };
    Ok(name)
}
pub(crate) fn hash(j: &Json) -> Result<Hash> {
    let Json::String(s) = j else { return Err(Failure::Invalid) };
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err(Failure::Invalid);
    }
    let mut bytes = [0; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| Failure::Invalid)?;
    }
    Ok(Hash(bytes))
}
pub(crate) fn small<T: std::str::FromStr>(j: &Json) -> Result<T> {
    let Json::Number(s) = j else { return Err(Failure::Invalid) };
    s.parse().map_err(|_| Failure::Invalid)
}
fn pair(j: &Json) -> Result<&[Json; 2]> {
    let Json::Array(a) = j else { return Err(Failure::Invalid) };
    a.as_slice().try_into().map_err(|_| Failure::Invalid)
}
pub(crate) fn budget_check(j: &Json, limit: u32) -> Result<()> {
    if let control::Command::Budget(u, _) = control::decode(j)?
        && u.limit > u64::from(limit)
    {
        return Err(Failure::Invalid);
    }
    Ok(())
}

pub(crate) const STEPS: &[u32] = &[1, 2, 4, 8, 16];
pub(crate) const DECODE: Limits =
    Limits { unit_scale: true, frame_bytes: FRAME, path_scratch: 1 << 20, work: 1_000_000 };
pub(crate) const MANIFEST_BYTES: u64 = 256;

pub(crate) struct Manifest<'a> {
    parts: Vec<Part<'static>>,
    origins: Vec<((u32, Hash), Hash)>,
    tile: [u16; 2],
    admission: Admission,
    content: Hash,
    work: u64,
    _lease: Lease<'a>,
}

impl<'a> Manifest<'a> {
    pub(crate) fn parse(j: &Json, budget: &'a Budget<'a>) -> Result<Self> {
        let Json::Array(rows) = field(j, "pages")? else { return Err(Failure::Invalid) };
        if rows.len() > 256 {
            return Err(Failure::Invalid);
        }
        let [x, y] = pair(field(j, "tile")?)?;
        let tile = [small(x)?, small(y)?];
        let admission = match field(j, "bitmap")? {
            Json::Bool(false) => Admission::Cached,
            Json::Bool(true) => Admission::Bitmap,
            _ => return Err(Failure::Invalid),
        };
        let content = hash(field(j, "content")?)?;
        let work = control::unsigned(field(j, "work")?)?;
        if work == 0 {
            return Err(Failure::Reduce);
        }
        let n = u64::try_from(rows.len()).map_err(|_| Failure::Invalid)?;
        let lease = budget.reserve(Class::Scratch, n * MANIFEST_BYTES)?;
        let mut parts = Vec::new();
        let mut origins = Vec::new();
        parts.try_reserve_exact(rows.len()).map_err(|_| Failure::Reduce)?;
        origins.try_reserve_exact(rows.len()).map_err(|_| Failure::Reduce)?;
        for row in rows {
            let Json::Object(fields) = row else { return Err(Failure::Invalid) };
            let [a, b] = pair(field(row, "offset")?)?;
            // Optional row-major D4 matrix [a,b,c,d] of JSON integers.
            // Root dbu = [a*x+b*y, c*x+d*y] + offset. Omission is R0.
            let transform = match fields.get("transform") {
                None => Orientation::default(),
                Some(Json::Array(values)) => {
                    let [a, b, c, d] = values.as_slice() else { return Err(Failure::Invalid) };
                    Orientation::new([small(a)?, small(b)?, small(c)?, small(d)?])
                        .map_err(|_| Failure::Invalid)?
                }
                _ => return Err(Failure::Invalid),
            };
            let p = Page {
                transform,
                node: small(field(row, "node")?)?,
                page: small(field(row, "page")?)?,
                segment: hash(field(row, "segment_hash")?)?,
                page_hash: hash(field(row, "page_hash")?)?,
                offset: [control::signed(a)?, control::signed(b)?],
            };
            let origin = fields.get("origins").map(hash).transpose()?;
            if parts.iter().any(|part| match part {
                Part::Page(old) => old.node == p.node && old.segment == p.segment,
                _ => false,
            }) {
                if Self::lookup(&origins, p.node, p.segment) != origin {
                    return Err(Failure::Invalid);
                }
            } else if let Some(h) = origin {
                origins.push(((p.node, p.segment), h));
            }
            parts.push(Part::Page(p));
        }
        Ok(Self { parts, origins, tile, admission, content, work, _lease: lease })
    }
    fn lookup(rows: &[((u32, Hash), Hash)], node: u32, segment: Hash) -> Option<Hash> {
        rows.iter().find(|r| r.0 == (node, segment)).map(|r| r.1)
    }
    pub(crate) fn origins(&self, node: u32, segment: Hash) -> Option<Hash> {
        Self::lookup(&self.origins, node, segment)
    }
    pub(crate) fn plan(&self) -> Plan<'_> {
        Plan {
            parts: &self.parts,
            content: self.content,
            tile_samples: self.tile,
            steps: STEPS,
            admission: self.admission,
            work: self.work,
            limits: DECODE,
            preview: None,
        }
    }
}
