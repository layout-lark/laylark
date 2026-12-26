use super::*;
use laylark_record::{Hash, Layer, display::Capabilities};

pub(super) fn offer(v: &Json) -> Result<Offer> {
    let flag = |object, k| match field(object, k)? {
        Json::Bool(b) => Ok(*b),
        _ => Err(BAD),
    };
    let e = field(v, "electrical")?;
    Ok(Offer {
        lldb_version: small(field(v, "lldb_version")?)?,
        filter_groups: flag(v, "filter_groups")?,
        vectors: small(field(v, "vectors")?)?,
        planes: small(field(v, "planes")?)?,
        electrical: Capabilities {
            connectivity: flag(e, "connectivity")?,
            assertions: flag(e, "assertions")?,
            check_full: flag(e, "check_full")?,
        },
    })
}

pub fn retained_page(value: &Json) -> Result<RetainedPage> {
    let Json::String(s) = field(value, "segment_hash")? else { return Err(BAD) };
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err(BAD);
    }
    let mut hash = [0u8; 32];
    for (i, b) in hash.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| BAD)?;
    }
    Ok(RetainedPage {
        node: small(field(value, "node")?)?,
        page: small(field(value, "page")?)?,
        segment_hash: Hash(hash),
    })
}

/// A received begin with its wire metadata, independent of the producer's private intent.
#[derive(Debug, Eq, PartialEq)]
pub struct DecodedBegin<'a> {
    pub begin: Begin,
    pub preview: bool,
    pub retained_pages: &'a [Json],
}

pub fn decode_begin(v: &Json) -> Result<DecodedBegin<'_>> {
    if operation(v)? != "tx_begin" {
        return Err(BAD);
    }
    let Json::Object(fields) = v else { return Err(BAD) };
    let preview = match fields.get("preview") {
        None => false,
        Some(Json::Bool(value)) => *value,
        Some(_) => return Err(BAD),
    };
    let [a, b, c, d] = array(field(v, "covered_box")?)?;
    let [layer, purpose] = array(field(v, "layer")?)?;
    let Json::String(name) = field(v, "target")? else { return Err(BAD) };
    let target = match name.as_str() {
        "page" => Target::Page {
            node: small(field(v, "node")?)?,
            page: small(field(v, "page")?)?,
            kinds: small(field(v, "kinds")?)?,
        },
        "tiles" => Target::Tiles { plane_mask: small(field(v, "plane_mask")?)? },
        "vectors" if small::<u16>(field(v, "kinds")?)? == VECTOR_KINDS => Target::Vectors,
        _ => return Err(BAD),
    };
    let expected = match field(v, "expected")? {
        Json::Null => None,
        x => Some(unsigned(x)?),
    };
    let scope = Scope {
        covered_box: Bounds { min: [signed(a)?, signed(b)?], max: [signed(c)?, signed(d)?] },
        target,
        group: small(field(v, "group")?)?,
        layer: Layer(small(layer)?, small(purpose)?),
        step: small(field(v, "step")?)?,
    };
    let retained_pages = if let Some(pages) = fields.get("retained_pages") {
        let Json::Array(rows) = pages else { return Err(BAD) };
        if target != Target::Vectors {
            return Err(BAD);
        }
        let mut previous = None;
        for row in rows {
            let page = retained_page(row)?;
            let addr = (page.node, page.page);
            if previous.is_some_and(|p| p >= addr) {
                return Err(BAD);
            }
            previous = Some(addr);
        }
        rows.as_slice()
    } else {
        &[]
    };
    Ok(DecodedBegin { begin: Begin { key: key(v)?, scope, expected }, preview, retained_pages })
}
