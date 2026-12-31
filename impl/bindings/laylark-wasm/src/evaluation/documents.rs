use super::*;
use laylark_record::{
    Hash,
    sidecar::{ExportId, Sidecar},
};
use std::fmt::{self, Write};

// A limit on each staged result, including JSON expansion.
pub(super) struct Sink {
    text: String,
    limit: u64,
}
impl Sink {
    pub(super) fn new(limit: u64) -> Self {
        Self { text: String::new(), limit }
    }
    pub(super) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    pub(super) fn as_str(&self) -> &str {
        &self.text
    }
    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.text.into_bytes()
    }
    pub(super) fn quoted(&mut self, text: &str) -> fmt::Result {
        self.write_char('"')?;
        for c in text.chars() {
            match c {
                '"' | '\\' => {
                    self.write_char('\\')?;
                    self.write_char(c)?;
                }
                c if c < ' ' => write!(self, "\\u{:04x}", u32::from(c))?,
                _ => self.write_char(c)?,
            }
        }
        self.write_char('"')
    }
    fn warnings(&mut self, ds: &[Diagnostic], config: &Config, logical: bool) -> fmt::Result {
        self.write_str(r#"],"warnings":["#)?;
        for (i, d) in ds.iter().enumerate() {
            if i != 0 {
                self.write_char(',')?;
            }
            self.write_str(&diagnostics::render(d, config, logical))?;
        }
        self.write_str("]}")
    }
}
impl Write for Sink {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.text.len().checked_add(s.len()).is_none_or(|n| n as u64 > self.limit) {
            return Err(fmt::Error);
        }
        self.text.try_reserve(s.len()).map_err(|_| fmt::Error)?;
        self.text.push_str(s);
        Ok(())
    }
}
impl From<fmt::Error> for Problem {
    fn from(_: fmt::Error) -> Self {
        Failure::Reduce.into()
    }
}

pub(super) fn load_result(
    p: &eval::Project,
    config: &Config,
    host: &workspace::LoadHost<'_>,
    limit: u64,
) -> Job<Vec<u8>> {
    let mut out = Sink::new(limit);
    write!(out, r#"{{"entry":{},"modules":["#, p.entry())?;
    for (i, m) in p.sources().iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        out.write_str(r#"{"path":"#)?;
        out.quoted(host.physical(m.path()).map_err(|_| Failure::Record)?.rel())?;
        out.write_str(r#","root":"#)?;
        out.quoted(m.root())?;
        out.write_str(r#","file":"#)?;
        out.quoted(m.file())?;
        out.write_str(r#","exports":["#)?;
        for (k, name) in m.exports().enumerate() {
            if k != 0 {
                out.write_char(',')?;
            }
            let value = p.export(i, name).ok_or(Failure::Record)?;
            out.write_str(r#"{"name":"#)?;
            out.quoted(name)?;
            out.write_str(r#","type":"#)?;
            out.quoted(value.type_name())?;
            if let Some(sig) = value.signature() {
                let kind = match sig.kind {
                    eval::FunctionKind::Entry => "entry",
                    eval::FunctionKind::Cell => "cell",
                    eval::FunctionKind::Function => "function",
                };
                write!(out, r#","kind":"{kind}","parameters":["#)?;
                for (j, param) in sig.parameters().enumerate() {
                    if j != 0 {
                        out.write_char(',')?;
                    }
                    out.quoted(param.name)?;
                }
                out.write_char(']')?;
            }
            out.write_char('}')?;
        }
        out.write_str("]}")?;
    }
    out.warnings(&p.evaluation().warnings, config, false)?;
    Ok(out.text.into_bytes())
}

pub(super) fn describe(r: &Recording, config: &Config, limit: u64) -> Job<Vec<u8>> {
    let bytes = r.sidecar.as_slice();
    let sc = Sidecar::open(&bytes, limit)?;
    let index = sc.content_index(limit)?.ok_or(Failure::Record)?;
    let stored = sc.load_graph(limit)?;
    let graph = stored.graph();
    let ids = stored.identities(limit)?.ok_or(Failure::Record)?;
    let mut out = Sink::new(limit);
    write!(out, r#"{{"content":"{}","roots":["#, Hash::of(bytes))?;
    for (i, node) in graph.roots().iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        write!(out, "{node}")?;
    }
    out.write_str(r#"],"nodes":["#)?;
    for (i, (&node, &block)) in index.provenance.iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        let addr = graph.node(node).and_then(|n| n.segment).ok_or(Failure::Record)?;
        let seg = index.load_segment(&sc, addr, limit)?;
        let origins = Hash::of(&sc.block_bytes(block as usize, limit)?);
        write!(
            out,
            r#"{{"node":{node},"segment":"{addr}","default_provenance":"{origins}","elements":"{}","pages":["#,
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
    let mut flat_segments = std::collections::BTreeMap::new();
    for idx in 0..graph.node_count() {
        let Ok(node) = u32::try_from(idx) else { break };
        for span in graph.virtual_flattens(node) {
            if let Some(flat_h) = span.flat_segment
                && !flat_segments.contains_key(&flat_h)
            {
                flat_segments.insert(flat_h, index.load_segment(&sc, flat_h, limit)?);
            }
        }
    }
    if !flat_segments.is_empty() {
        out.write_str(r#"],"flat_segments":{"#)?;
        for (i, (flat_h, seg)) in flat_segments.iter().enumerate() {
            if i != 0 {
                out.write_char(',')?;
            }
            write!(out, r#""{flat_h}":{{"segment":"{flat_h}","pages":["#)?;
            for (k, p) in seg.directory().iter().enumerate() {
                if k != 0 {
                    out.write_char(',')?;
                }
                write!(out, r#""{}""#, p.hash)?;
            }
            out.write_str(r#"],"physical":{"#)?;
            for (k, p) in seg.directory().iter().enumerate() {
                if k != 0 {
                    out.write_char(',')?;
                }
                write!(out, r#""{k}":["#)?;
                for (j, l) in p.layer_bounds.iter().enumerate() {
                    if j != 0 {
                        out.write_char(',')?;
                    }
                    write!(out, r#""{},{}""#, l.layer.0, l.layer.1)?;
                }
                out.write_char(']')?;
            }
            out.write_str("}}")?;
        }
        out.write_str(r#"},"occurrences":["#)?;
    } else {
        out.write_str(r#"],"occurrences":["#)?;
    }
    for (i, (id, v)) in ids.rows.iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        let (namespace, n) = match id {
            ExportId::Generation(n) => ("gen", n),
            ExportId::Trial(n) => ("trial", n),
            ExportId::Aborted(n) => ("aborted", n),
        };
        write!(out, r#"{{"id":"{namespace}:{n}","node":{},"cold":"#, v.node)?;
        if let Some(cold) = v.cold {
            write!(out, r#""{cold}""#)?;
        } else {
            out.write_str("null")?;
        }
        out.write_char('}')?;
    }
    out.write_str(r#"],"sources":["#)?;
    let sources = r
        .evidence
        .fields()
        .get("source_inputs")
        .and_then(|v| v.get("sources"))
        .and_then(|v| v.as_array())
        .ok_or(Failure::Record)?;
    for (i, source) in sources.iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        let get = |k| source.get(k).and_then(|v| v.as_str()).ok_or(Failure::Record);
        out.write_str(r#"{"root":"#)?;
        out.quoted(get("root")?)?;
        out.write_str(r#","file":"#)?;
        out.quoted(get("file")?)?;
        out.write_char('}')?;
    }
    if !r.missing_netlists.is_empty() {
        out.write_str(r#"],"missing_netlists":["#)?;
        for (i, m) in r.missing_netlists.iter().enumerate() {
            if i != 0 {
                out.write_char(',')?;
            }
            out.write_str(r#"{"name":"#)?;
            out.quoted(&m.name)?;
            out.write_str(r#","declared_path":"#)?;
            out.quoted(&m.declared_path)?;
            out.write_char('}')?;
        }
    }
    out.warnings(&r.generated.evaluation.warnings, config, true)?;
    Ok(out.text.into_bytes())
}

fn materialize_gds(source: &Source<'_>, r: &Recording, limit: u64) -> Job<Vec<u8>> {
    if r.generated.gds_length > limit {
        return Err(Failure::Reduce.into());
    }
    let generated = eval::generate(&source.host, &source.config, &source.options)
        .map_err(|e| diagnostics::error(e, &source.config, true, source.session_limit))?;
    if generated.gds_md5 != r.generated.gds_md5 || generated.gds_length != r.generated.gds_length {
        return Err(Failure::Stale.into());
    }
    if generated.gds.len() as u64 > limit {
        return Err(Failure::Reduce.into());
    }
    Ok(generated.gds)
}

pub(super) fn artifact<'s>(snapshot: &'s Snapshot<'_>, j: &Json, limit: u64) -> Job<Product<'s>> {
    let kind = text(field(j, "kind")?)?;
    let mut out = Sink::new(limit);
    let sidecar_bytes = snapshot.sidecar_bytes();
    let name = match kind {
        "gds" => {
            let SnapshotBody::Eval { source, record: r, .. } = &snapshot.body else {
                return Err(Failure::Unsupported.into());
            };
            if !r.missing_netlists.is_empty() {
                let names: Vec<&str> = r.missing_netlists.iter().map(|m| m.name.as_str()).collect();
                return Err(Problem::Diagnostic(Box::new(Diagnostic::error(
                    laylark_diag::codes::E14_1,
                    format!(
                        "cannot export GDS while netlist(s) are missing: {}",
                        names.join(", ")
                    ),
                ))));
            }
            if !r.generated.gds.is_empty() || r.generated.gds_length == 0 {
                return Ok(("gds", Cow::Borrowed(&r.generated.gds)));
            }
            return Ok(("gds", materialize_gds(source, r, limit)?.into()));
        }
        "sidecar" => return Ok(("sidecar", Cow::Borrowed(sidecar_bytes))),
        "inventory" => return Ok(("inventory", inventory::build_sidecar(sidecar_bytes, limit)?.into())),
        "manifest" => match &snapshot.body {
            SnapshotBody::Eval { record: r, .. } => {
                r.manifest.write_json(&mut out).map_err(|_| Failure::Reduce)?;
                "manifest"
            }
            SnapshotBody::Gds(g) => return Ok(("manifest", Cow::Borrowed(&g.manifest))),
        },
        "evidence" => match &snapshot.body {
            SnapshotBody::Eval { record: r, .. } => {
                r.evidence.write_json(&mut out).map_err(|_| Failure::Reduce)?;
                "evidence"
            }
            SnapshotBody::Gds(g) => return Ok(("evidence", Cow::Borrowed(&g.evidence))),
        },
        "report" => match &snapshot.body {
            SnapshotBody::Eval { record: r, .. } => {
                r.report.write_json(&mut out).map_err(|_| Failure::Reduce)?;
                "report"
            }
            SnapshotBody::Gds(g) => return Ok(("report", Cow::Borrowed(&g.report))),
        },
        "segment" | "origins" | "page" => {
            let node = small(field(j, "node")?)?;
            let bytes = sidecar_bytes;
            let sc = Sidecar::open(&bytes, limit)?;
            let index = sc.content_index(limit)?.ok_or(Failure::Record)?;
            if kind == "origins" {
                if matches!(snapshot.body, SnapshotBody::Gds(_)) {
                    return Err(Failure::Unsupported.into());
                }
                let block = *index.provenance.get(&node).ok_or(Failure::Invalid)?;
                return Ok(("origins", sc.block_bytes(block as usize, limit)?.into()));
            }
            let addr = if let Json::Object(fields) = j
                && let Some(seg_hash) = fields.get("segment")
            {
                hash(seg_hash)?
            } else {
                let graph = sc.load_graph(limit)?;
                graph.graph().node(node).and_then(|n| n.segment).ok_or(Failure::Invalid)?
            };
            if kind == "segment" {
                return Ok(("segment", index.packed_bytes(&sc, addr, limit)?.into()));
            }
            let page: u32 = small(field(j, "page")?)?;
            let seg = index.load_segment(&sc, addr, limit)?;
            let hash = seg.directory().get(page as usize).ok_or(Failure::Invalid)?.hash;
            return Ok(("page", index.packed_bytes(&sc, hash, limit)?.into()));
        }
        _ => return Err(Failure::Invalid.into()),
    };
    Ok((name, out.text.into_bytes().into()))
}

pub(super) fn check(snapshot: &Snapshot<'_>, j: &Json, share: u64) -> Job<Vec<u8>> {
    use laylark_check::{self as checker, CheckLevel};
    let SnapshotBody::Eval { source, record: r, .. } = &snapshot.body else {
        return Err(Failure::Unsupported.into());
    };
    let Json::Object(fields) = j else { return Err(Failure::Invalid.into()) };
    let level = match fields.get("level") {
        None => source.level,
        Some(Json::String(name)) if name == "auto" => CheckLevel::Auto,
        Some(Json::String(name)) if name == "full" => CheckLevel::Full,
        Some(v @ Json::Object(m)) if m.len() == 1 => CheckLevel::Depth(number(v, "depth")?),
        _ => return Err(Failure::Invalid.into()),
    };
    let root = if op(j)? == "check_with" { Some(text(field(j, "root")?)?) } else { None };
    let tops = if op(j)? == "check" { source.tops.as_slice() } else { &[] };
    let roots = r
        .evidence
        .fields()
        .get("logical_roots")
        .and_then(|v| v.as_array())
        .ok_or(Failure::Record)?;
    for id in root.into_iter().chain(tops.iter().map(String::as_str)) {
        if !roots.iter().any(|v| v.get("logical_root_id").and_then(|v| v.as_str()) == Some(id)) {
            return Err(Failure::Invalid.into());
        }
    }
    let mut limits = checker::Limits::default();
    limits.geometry.scratch_bytes = limits.geometry.scratch_bytes.min(share);
    limits.geometry.vertices =
        limits.geometry.vertices.min(share / 32).min(source.vertices);
    limits.occurrences = limits.occurrences.min(share / 256).min(source.occurrences);
    limits.gds_records = limits.gds_records.min(share / 16);
    limits.gds_bytes = limits.gds_bytes.min(share);
    // Replay from the same bytes as artifact("evidence"), including the final LF.
    let mut evidence = Sink::new(share);
    r.evidence.write_json(&mut evidence).map_err(|_| Failure::Reduce)?;
    let bytes = evidence.text.as_bytes();
    let owned_gds;
    let gds: &[u8] = if !r.generated.gds.is_empty() || r.generated.gds_length == 0 {
        &r.generated.gds
    } else {
        owned_gds = materialize_gds(source, r, share)?;
        &owned_gds
    };
    let error = |e| match e {
        checker::Error::Diagnostic(d) => Problem::Diagnostic(d),
        checker::Error::Limit(_) => Failure::Abort.into(),
        _ => Failure::Record.into(),
    };
    let result = if tops.is_empty() {
        checker::check_offline(bytes, gds, root, level, limits)
    } else {
        let ids: Vec<_> = tops.iter().map(String::as_str).collect();
        checker::OfflineRequest::decode(bytes, gds, "", limits)
            .map_err(error)?
            .check_roots(&ids, level, None)
    };
    let report = match result {
        Ok(report) => report,
        Err(failure) => failure.report.ok_or_else(|| error(failure.error))?,
    };
    let mut out = Sink::new(share);
    report.write_json(&mut out).map_err(|_| Failure::Reduce)?;
    Ok(out.text.into_bytes())
}
