use super::*;
use laylark_record::{
    prov::{CompleteEntry, OriginKind, SourcePosition},
    sidecar::ExportId,
};

fn occurrence(
    q: &Query<'_>,
    s: &Sources<'_>,
    graph: &Graph,
    req: &decode::Source,
    work: &mut u64,
) -> Result<Occurrence> {
    let ids = s.identities.ok_or(Error::Need(Need::Identities))?;
    consume(work, ids.rows.len() as u64)?;
    let node = req.node;
    let owner = if let Some(root) = req.root {
        let root = root as usize;
        let start = Occurrence {
            node: *graph.roots().get(root).ok_or(BAD)?,
            cold: graph.root_generation(root),
        };
        consume(work, req.path.len() as u64)?;
        q.resolve(s, start, &req.path, |_| consume(work, 1))?
    } else if let Some(cold) = req.cold {
        Occurrence { node, cold }
    } else {
        let mut matches = ids.rows.values().filter(|v| v.node == node);
        let row = matches.next().ok_or(Error::Unavailable("no occurrence"))?;
        if matches.next().is_some() {
            return Err(Error::Unavailable("ambiguous occurrence"));
        }
        Occurrence { node, cold: row.cold }
    };
    if owner.node != node {
        return Err(BAD);
    }
    Ok(owner)
}

fn location(out: &mut Reply, s: &Sources<'_>, p: Option<SourcePosition>) -> Result<()> {
    let Some(p) = p else { return out.push("null") };
    let file = s.source_at(p).ok_or(Error::Unavailable("unknown module"))?;
    let quote = |value: &str| Json::String(value.into()).encode();
    out.push(format_args!(
        r#"{{"root":{},"file":{},"line":{},"column":{},"byte":"#,
        quote(file.root)?,
        quote(file.file)?,
        p.line,
        p.column
    ))?;
    search::decimal(out, p.byte)?;
    out.push("}")
}

// Pin labels are optional. Bind only a unique W15 annotation at the
// verified placement site. Repeated sites with different labels stay null.
fn pin_name(
    q: &Query<'_>,
    s: &Sources<'_>,
    trace: &Trace<'_>,
    work: &mut u64,
) -> Result<Option<String>> {
    let Some(p) = trace.loc else { return Ok(None) };
    let Some(file) = s.source_at(p) else { return Ok(None) };
    let bytes = q.annotations(trace.owner.node)?;
    consume(work, (bytes.len() as u64).div_ceil(64))?;
    if bytes.len() > MAX_REPLY {
        return Ok(None);
    }
    let Json::Object(mut fields) =
        Json::parse(std::str::from_utf8(bytes).map_err(|_| Error::Stale)?)?
    else {
        return Ok(None);
    };
    if !matches!(fields.get("version"),Some(Json::Number(v)) if v=="1") {
        return Ok(None);
    }
    let Some(Json::Array(rows)) = fields.remove("pins") else { return Ok(None) };
    let mut name = None;
    for row in rows {
        consume(work, 1)?;
        let Json::Object(mut row) = row else { continue };
        let Some(Json::Object(loc)) = row.get("loc") else { continue };
        if matches!(loc.get("root"),Some(Json::String(v)) if v==file.root)
            && matches!(loc.get("file"),Some(Json::String(v)) if v==file.file)
            && matches!(loc.get("line"),Some(Json::Number(v)) if *v==p.line.to_string())
            && matches!(loc.get("col"),Some(Json::Number(v)) if *v==p.column.to_string())
            && let Some(Json::String(label)) = row.remove("pin_name")
        {
            if name.as_ref().is_some_and(|n| n != &label) {
                return Ok(None);
            }
            name = Some(label);
        }
    }
    Ok(name)
}

pub(super) fn write<'a>(
    out: &mut Reply,
    q: &Query<'a>,
    s: &Sources<'a>,
    graph: &Graph,
    req: &decode::Source,
    work: &mut u64,
) -> Result<Occurrence> {
    let node = req.node;
    let info = graph.node(node).ok_or(BAD)?;
    if req.ordinal
        >= info.counts.iter().try_fold(0u64, |a, &n| a.checked_add(n)).ok_or(Error::Capacity)?
    {
        return Err(BAD);
    }
    let owner = occurrence(q, s, graph, req, work)?;
    let (kind, n) = match q.identity(s, owner)? {
        ExportId::Generation(n) => ("gen", n),
        ExportId::Trial(n) => ("trial", n),
        ExportId::Aborted(n) => ("aborted", n),
    };
    out.push(format_args!(
        r#""status":"ok","node":{node},"ordinal":"{}","owner":"{kind}:{n}","cold":"#,
        req.ordinal
    ))?;
    search::decimal(out, owner.cold)?;
    out.push(r#","definition":"#)?;
    let definition = info
        .cell
        .and_then(|id| graph.cell(id))
        .and_then(|c| c.definition)
        .and_then(|id| s.tables.position(id));
    location(out, s, definition)?;
    if req.tier == Tier::Resident {
        let ranges = info
            .statements
            .and_then(|id| s.resident.ranges(id))
            .ok_or(Error::Unavailable("no statements"))?;
        out.push(r#","statements":["#)?;
        for r in ranges {
            consume(work, 1)?;
            out.comma()?;
            let file = s.files.get(r.file as usize).ok_or(Error::Stale)?;
            out.push(format_args!(
                r#"{{"file":{},"first":{},"last":{}}}"#,
                Json::String((*file).into()).encode()?,
                r.first,
                r.last
            ))?;
        }
        out.push("]")?;
    } else {
        out.push(r#","trace":["#)?;
        q.trace(s, owner, req.ordinal, |trace| {
            consume(work, 1 + trace.stack.len() as u64)?;
            consume(work, trace.cuts().size_hint().1.ok_or(Error::Reduce)? as u64)?;
            let name = if matches!(trace.origin.kind, OriginKind::RenderPin { .. }) {
                pin_name(q, s, &trace, work)?
            } else {
                None
            };
            out.comma()?;
            out.push(r#"{"source":"#)?;
            location(out, s, trace.loc)?;
            out.push(r#","render_source":"#)?;
            location(out, s, trace.render_loc)?;
            out.push(r#","origin":"#)?;
            origin(out, trace, name.as_deref())?;
            out.push("}")
        })?;
        out.push("]")?;
    }
    Ok(owner)
}

fn origin<'a>(out: &mut Reply, mut trace: Trace<'a>, name: Option<&'a str>) -> Result<()> {
    trace.pin_name = name;
    out.push(trace)
}

pub(super) fn complete(out: &mut Reply, entry: &CompleteEntry) -> Result<()> {
    out.push(format_args!(r#","complete":{{"place_seq":"{}","arguments":"#, entry.place_seq))?;
    exact::frozen(out, &entry.arguments)?;
    out.push(r#","loops":["#)?;
    for row in &entry.loops {
        out.comma()?;
        out.push(format_args!(r#"{{"iteration":"{}","bindings":"#, row.iteration))?;
        exact::frozen(out, &row.bindings)?;
        out.push("}")?;
    }
    out.push(r#"],"expression_trace":"#)?;
    if let Some(bytes) = &entry.expression_trace {
        out.push(Name(bytes))?;
    } else {
        out.push("null")?;
    }
    out.push("}")
}
