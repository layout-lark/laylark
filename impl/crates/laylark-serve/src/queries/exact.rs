use super::*;
use laylark_record::{CompactElement as C, ElementData, PathEnds, Transform};

/// Only expose the W15 v1 frozen argument schema. Preserve the producer's
/// exact lexemes, including any values too wide for a JS number.
pub(super) fn frozen(out: &mut Reply, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_REPLY {
        return Err(Error::Reduce);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Stale)?;
    let Json::Object(fields) = Json::parse(text)? else { return Err(Error::Stale) };
    if !matches!(fields.get("version"),Some(Json::Number(n)) if n=="1")
        || !matches!(fields.get("formals"), Some(Json::Array(_)))
        || !matches!(fields.get("slots"), Some(Json::Array(_)))
    {
        return Err(Error::Unavailable("unknown frozen value schema"));
    }
    out.push(text.trim_end())
}

pub(super) fn write(
    out: &mut Reply,
    q: &Query<'_>,
    node: u32,
    ordinal: Option<u64>,
    work: u64,
    disk_backed: bool,
) -> Result<()> {
    let structure = q.structure(node)?;
    out.push(format_args!(r#""status":"ok","node":{node},"structure":{structure},"args":"#))?;
    let args = q.arguments(node)?;
    if args.is_empty() {
        out.push("null")?;
    } else {
        frozen(out, args)?;
    }
    // Opaque W15 bytes preserve annotation fields without reinterpreting
    // logical quantities as local dbu or losing large integer lexemes.
    out.push(r#","annotation_bytes":"#)?;
    match q.annotations(node) {
        Ok(bytes) => out.push(Name(bytes))?,
        Err(Error::Unavailable(_)) => out.push("null")?,
        Err(e) => return Err(e),
    }
    out.push(r#","element":"#)?;
    if let Some(i) = ordinal {
        q.exact_with_work(node, i, work, |e| element(out, &e, disk_backed))?;
    } else {
        out.push("null")?;
    }
    out.push("}")
}

fn transform(out: &mut Reply, t: Transform) -> Result<()> {
    out.push(format_args!(r#","transform":{{"flags":{}"#, t.flags))?;
    for (name, value) in [("mag", t.mag), ("angle", t.angle)] {
        out.push(format_args!(r#","{name}":"#))?;
        if let Some(bytes) = value {
            out.push(format_args!("{bytes:?}"))?;
        } else {
            out.push("null")?;
        }
    }
    out.push("}")
}
fn stroke(out: &mut Reply, width: i32, ends: PathEnds) -> Result<()> {
    let (kind, start, end) = match ends {
        PathEnds::Flush => (0, 0, 0),
        PathEnds::Round => (1, 0, 0),
        PathEnds::Square => (2, 0, 0),
        PathEnds::Extended { start, end } => (4, start, end),
    };
    out.push(format_args!(r#","width":{width},"pathtype":{kind},"start":{start},"end":{end}"#))
}

fn write_raw(out: &mut Reply, e: &ExactElement<'_>, bytes: &[u8], include_raw: bool) -> Result<()> {
    let raw = e.raw.as_ref().ok_or(Error::Stale)?;
    let kind = raw.kind_name();
    out.push(format_args!(r#","rawKind":"{kind}""#))?;
    if include_raw {
        out.push(format_args!(r#","kind":"raw","raw":{},"points":["#, Name(bytes)))?;
    } else {
        out.push(format_args!(
            r#","kind":"raw","raw":null,"raw_bytes":{},"points":["#,
            bytes.len()
        ))?;
    }
    for p in raw.points() {
        out.comma()?;
        out.push(format_args!("{p:?}"))?;
    }
    out.push("]")?;
    if let Some(text) = raw.text {
        out.push(format_args!(r#","text":{}"#, Name(text)))?;
    }
    if let Some(pres) = raw.presentation {
        out.push(format_args!(r#","presentation":{pres}"#))?;
    }
    if raw.strans.is_some() || raw.mag_bytes.is_some() || raw.angle_bytes.is_some() {
        transform(
            out,
            Transform {
                flags: raw.strans.unwrap_or(0),
                mag: raw.mag_bytes,
                angle: raw.angle_bytes,
            },
        )?;
    }
    stroke(out, raw.width, raw.ends)
}

fn finish_element(out: &mut Reply, e: &ExactElement<'_>) -> Result<()> {
    let dimensions = match e.boundary() {
        Ok(m) => {
            out.push(format_args!(r#","area":"{}""#, m.area))?;
            Some(Dimensions { min: m.min, max: m.max, width: m.width, height: m.height })
        }
        Err(Error::Unavailable(_)) => {
            out.push(r#","area":null"#)?;
            match e.dimensions() {
                Ok(d) => Some(d),
                Err(Error::Unavailable(_)) => None,
                Err(error) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    if let Some(d) = dimensions {
        out.push(format_args!(
            r#","dimensions":{{"min":["{}","{}"],"max":["{}","{}"],"width":"{}","height":"{}"}}"#,
            d.min[0], d.min[1], d.max[0], d.max[1], d.width, d.height
        ))?;
    } else {
        out.push(r#","dimensions":null"#)?;
    }
    out.push("}")
}

fn element(out: &mut Reply, e: &ExactElement<'_>, disk_backed: bool) -> Result<()> {
    out.push(format_args!(r#"{{"ordinal":"{}","layer":"#, e.ordinal))?;
    if let Some(Layer(a, b)) = e.layer {
        out.push(format_args!("[{a},{b}]"))?;
    } else {
        out.push("null")?;
    }
    match &e.data {
        ElementData::Rectangle { min, max, orientation } => {
            out.push(format_args!(
                r#","kind":"rectangle","points":[{min:?},{max:?}],"orientation":{orientation}"#
            ))?;
        }
        ElementData::Polygon(points) | ElementData::Compact(C::Boundary { points, .. }) => {
            out.push(format_args!(r#","kind":"boundary","points":{points:?}"#))?;
        }
        ElementData::Compact(C::Path { points, width, ends, .. }) => {
            out.push(format_args!(r#","kind":"path","points":{points:?}"#))?;
            stroke(out, *width, *ends)?;
        }
        ElementData::Compact(C::Text { origin, text, .. }) => {
            out.push(format_args!(
                r#","kind":"text","points":[{origin:?}],"text":{}"#,
                Name(text)
            ))?;
        }
        ElementData::Compact(C::SRef { name, origin, transform: t }) => {
            out.push(format_args!(
                r#","kind":"sref","points":[{origin:?}],"name":{}"#,
                Name(name)
            ))?;
            transform(out, *t)?;
        }
        ElementData::Compact(C::ARef { name, points, columns, rows, transform: t }) => {
            out.push(format_args!(
                r#","kind":"aref","points":{points:?},"name":{},"columns":{columns},"rows":{rows}"#,
                Name(name)
            ))?;
            transform(out, *t)?;
        }
        ElementData::Raw(bytes) => {
            let checkpoint = out.0.len();
            // Keep exact geometry and measurements even when raw bytes plus
            // the surrounding JSON envelope would exceed MAX_REPLY.
            let try_raw = !(disk_backed && bytes.len() >= MAX_REPLY / 2)
                && bytes.len().saturating_mul(2) < MAX_REPLY.saturating_sub(checkpoint);
            if try_raw {
                match write_raw(out, e, bytes, true).and_then(|()| finish_element(out, e)) {
                    Ok(()) if out.0.len() < MAX_REPLY => return Ok(()),
                    Ok(()) | Err(Error::Reduce) => out.0.truncate(checkpoint),
                    Err(err) => return Err(err),
                }
            }
            write_raw(out, e, bytes, false)?;
            return finish_element(out, e);
        }
        ElementData::External { .. } => return Err(Error::Stale),
    }
    finish_element(out, e)
}
