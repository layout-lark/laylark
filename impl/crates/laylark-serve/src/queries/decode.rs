use super::*;

pub(super) enum Args<'a> {
    Pick(Pick<'static>, Vec<Layer>, bool, ObjectFilter),
    Source(Source),
    Search(Search<'a>),
    Exact(u32, Option<u64>),
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) enum Tier {
    Resident,
    Default,
    Complete,
}

pub(super) struct Source {
    pub node: u32,
    pub ordinal: u64,
    pub tier: Tier,
    pub cold: Option<Option<u64>>,
    pub root: Option<u32>,
    pub path: Vec<Step>,
}

fn array<const N: usize>(j: &Json) -> Result<&[Json; N]> {
    let Json::Array(a) = j else { return Err(BAD) };
    a.as_slice().try_into().map_err(|_| BAD)
}
fn small<T: std::str::FromStr>(v: &Json) -> Result<T> {
    let Json::Number(n) = v else { return Err(BAD) };
    n.parse().map_err(|_| BAD)
}
fn optional(v: &Json) -> Result<Option<u64>> {
    if v == &Json::Null { Ok(None) } else { unsigned(v).map(Some) }
}
fn text(v: &Json) -> Result<&str> {
    let Json::String(s) = v else { return Err(BAD) };
    Ok(s)
}
fn flag(v: &Json) -> Result<bool> {
    let Json::Bool(b) = v else { return Err(BAD) };
    Ok(*b)
}
fn cell_display(v: &Json) -> Result<CellDisplay> {
    match text(v)? {
        "full" => Ok(CellDisplay::Full),
        "frame" => Ok(CellDisplay::Frame),
        "hide" => Ok(CellDisplay::Hide),
        _ => Err(BAD),
    }
}
fn object_filter(v: &Json) -> Result<ObjectFilter> {
    if v == &Json::Null {
        return Ok(ObjectFilter::default());
    }
    let Json::Object(m) = v else { return Err(BAD) };
    let mut out = ObjectFilter::default();
    for (k, val) in m {
        match k.as_str() {
            "shapes" => out.shapes = flag(val)?,
            "text" => out.text = flag(val)?,
            "pins" => out.pins = flag(val)?,
            "cells" => out.cells = cell_display(val)?,
            "external_gds" | "externalGds" => out.external_gds = cell_display(val)?,
            _ => return Err(BAD),
        }
    }
    Ok(out)
}
fn step(v: &Json) -> Result<Step> {
    let Json::Object(m) = v else { return Err(BAD) };
    let get = |k: &str| m.get(k).ok_or(BAD);
    Ok(Step {
        owner: small(get("owner")?)?,
        element: unsigned(get("element")?)?,
        child: small(get("child")?)?,
        place_seq: optional(get("place_seq")?)?,
        flatten_copy: optional(get("flatten_copy")?)?,
        array: match text(get("kind")?)? {
            "SREF" if m.len() == 6 => None,
            "AREF" if m.len() == 8 => Some([small(get("col")?)?, small(get("row")?)?]),
            _ => return Err(BAD),
        },
    })
}

pub(super) fn request(v: &Json) -> Result<(Args<'_>, u64)> {
    let Json::Object(m) = v else { return Err(BAD) };
    let get = |k: &str| m.get(k).ok_or(BAD);
    let fields = |names: &[&str]| {
        if m.keys().all(|k| {
            matches!(k.as_str(), "op" | "revision" | "view" | "request" | "group" | "work")
                || names.contains(&k.as_str())
        }) {
            Ok(())
        } else {
            Err(BAD)
        }
    };
    let tier = || match text(get("tier")?)? {
        "resident" => Ok(Tier::Resident),
        "default" => Ok(Tier::Default),
        "complete" => Ok(Tier::Complete),
        _ => Err(BAD),
    };
    let limit = || match small(get("limit")?)? {
        0 => Err(BAD),
        n => Ok(n),
    };
    let work = m.get("work").map(unsigned).transpose()?.unwrap_or(1_000_000_000).min(1_000_000_000);
    let args = match text(get("op")?)? {
        "pick" => {
            fields(&[
                "root",
                "window",
                "layers",
                "mode",
                "limit",
                "max_depth",
                "stop_depth",
                "path_scratch",
                "dedup_layers",
                "object_filter",
            ])?;
            let [x, y, u, w] = array(get("window")?)?;
            let window = Bounds { min: [signed(x)?, signed(y)?], max: [signed(u)?, signed(w)?] };
            let Json::Array(rows) = get("layers")? else { return Err(BAD) };
            let mut layers = Vec::new();
            for row in rows {
                let [a, b] = array(row)?;
                layers.push(Layer(small(a)?, small(b)?));
            }
            if layers.is_empty()
                || layers.windows(2).any(|p| p[0] >= p[1])
                || (0..2).any(|i| window.min[i] > window.max[i])
            {
                return Err(BAD);
            }
            let mode = match text(get("mode")?)? {
                "level" => Mode::Level,
                "through" => Mode::Through,
                _ => return Err(BAD),
            };
            let dedup_layers = match m.get("dedup_layers") {
                None | Some(Json::Null) => false,
                Some(Json::Bool(b)) => *b,
                _ => return Err(BAD),
            };
            let filter = match m.get("object_filter") {
                None => ObjectFilter::default(),
                Some(v) => object_filter(v)?,
            };
            Args::Pick(
                Pick {
                    root: small(get("root")?)?,
                    window,
                    layers: &[],
                    mode,
                    limit: limit()?,
                    max_depth: small(get("max_depth")?)?,
                    stop_depth: match m.get("stop_depth") {
                        None | Some(Json::Null) => None,
                        Some(n) => Some(small(n)?),
                    },
                    path_scratch: unsigned(get("path_scratch")?)?,
                    work,
                },
                layers,
                dedup_layers,
                filter,
            )
        }
        "exact" => {
            fields(&["node", "ordinal"])?;
            Args::Exact(small(get("node")?)?, m.get("ordinal").map(optional).transpose()?.flatten())
        }
        "source" => {
            fields(&["node", "ordinal", "tier", "cold", "root", "path"])?;
            let root = m.get("root").map(small).transpose()?;
            let cold = m.get("cold").map(optional).transpose()?;
            let path = match (root, m.get("path")) {
                (Some(_), Some(Json::Array(path))) if cold.is_none() => {
                    path.iter().map(step).collect::<Result<_>>()?
                }
                (None, None) => Vec::new(),
                _ => return Err(BAD),
            };
            Args::Source(Source {
                node: small(get("node")?)?,
                ordinal: unsigned(get("ordinal")?)?,
                tier: tier()?,
                cold,
                root,
                path,
            })
        }
        "search" => {
            fields(&["file", "lines", "bytes", "offset", "limit", "tier"])?;
            let span = match (m.get("lines"), m.get("bytes")) {
                (Some(v), None) => {
                    let [a, b] = array(v)?;
                    let r = small(a)?..small(b)?;
                    if r.start == 0 || r.is_empty() {
                        return Err(BAD);
                    }
                    Span::Lines(r)
                }
                (None, Some(v)) => {
                    let [a, b] = array(v)?;
                    let r = unsigned(a)?..unsigned(b)?;
                    if r.is_empty() {
                        return Err(BAD);
                    }
                    Span::Bytes(r)
                }
                _ => return Err(BAD),
            };
            let resident_only = match tier()? {
                Tier::Resident => true,
                Tier::Default => false,
                _ => return Err(BAD),
            };
            Args::Search(Search {
                file: text(get("file")?)?,
                span,
                offset: unsigned(get("offset")?)?,
                limit: limit()?,
                resident_only,
                work,
            })
        }
        _ => return Err(BAD),
    };
    Ok((args, work))
}
