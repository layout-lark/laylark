//! E.5 paths are relative to the configuration directory. Pass the original
//! bytes to the evaluator so duplicate keys and staged errors retain precedence.
use super::{Json, audit::*, object};
use laylark_check::{CheckLevel, Limits, OfflineRequest};
use laylark_diag::{Context, PreflightStage, VPath};
use laylark_eval::{Delivery, EvalError};
use laylark_host::Host;

// Allow the explicit relative spelling without widening the manifest's
// capability to ancestors or accepting absolute paths.
pub(super) fn manifest_path(dir: &VPath, name: &str) -> Audit<VPath> {
    let rel = name.strip_prefix("./").unwrap_or(name);
    if rel.is_empty() {
        return Err("empty config path".into());
    }
    dir.join(rel).map_err(debug)
}

pub(super) fn read(host: &dyn Host, path: &VPath) -> Audit<(Delivery, std::sync::Arc<[u8]>)> {
    let bytes = host.read(path).map_err(debug)?.ok_or("missing E.5 configuration")?;
    let dir = path.parent().ok_or("configuration directory")?;
    let d = laylark_eval::deliver_config(host, &bytes, &|s| dir.resolve(s).ok()).map_err(debug)?;
    Ok((d, bytes))
}

/// Deliver a Laylark 0.2 E.5 request. Returns only `evaluation` on evaluation
/// failure (including configuration diagnostics). Success also yields
/// `manifest`, `evidence` and an array `checks` with one offline check report.
pub fn check_config(host: &dyn Host, path: &VPath) -> Result<Json, String> {
    let (d, raw) = read(host, path)?;
    super::delivery::verify(&d, &object([("file", Json::String(path.rel().into()))]), false)?;
    documents(&d, &raw)
}

fn documents(d: &Delivery, raw: &[u8]) -> Audit<Json> {
    let report = parse(&d.report.encode())?;
    let (Some(m), Some(e), Ok(g)) = (&d.manifest, &d.evidence, &d.outcome) else {
        return Ok(object([("evaluation", report)]));
    };
    // The E.5 decoder has already validated this input. Only check controls
    // are needed after evaluation. No host is supplied to the checker.
    let doc = parse(raw)?;
    let level = match doc.opt("check_level") {
        None => CheckLevel::Auto,
        Some(v) if v.text() == Ok("auto") => CheckLevel::Auto,
        Some(v) if v.text() == Ok("full") => CheckLevel::Full,
        Some(v) => CheckLevel::Depth(v.num()?),
    };
    let mut limits = Limits::default();
    if let Some(n) = doc.opt("resource_limits").and_then(|v| v.opt("max_occurrences")) {
        limits.occurrences = n.num()?;
    }
    if let Some(n) = doc.opt("resource_limits").and_then(|v| v.opt("max_check_work")) {
        limits.geometry.work = n.num()?;
    }
    let eb = e.encode();
    let offline = OfflineRequest::decode(&eb, &g.gds, "", limits).map_err(debug)?;
    let outcome = if let Some(selected) = doc.opt("check_tops") {
        let ids = selected.list()?.iter().map(JsonFields::text).collect::<Audit<Vec<_>>>()?;
        offline.check_roots(&ids, level, None)
    } else {
        offline.check_all_with_incomplete(level, None)
    };
    let (checked, _) = super::checker::validated(outcome)?;
    Ok(object([
        ("evaluation", report),
        ("manifest", parse(&m.encode())?),
        ("evidence", parse(&eb)?),
        ("checks", Json::Array(vec![parse(&checked.encode())?])),
    ]))
}

// Exact values at named JSON pointers. Arrays are indexed in delivery order.
fn fields_match(d: &Delivery, raw: &[u8], fields: &Json) -> Audit {
    let Json::Object(fields) = fields else { return Err("expected fields object".into()) };
    let docs = documents(d, raw)?;
    for (path, value) in fields {
        let mut current = &docs;
        for key in path.strip_prefix('/').ok_or("expected JSON pointer")?.split('/') {
            let key = key.replace("~1", "/").replace("~0", "~");
            current = match current {
                Json::Array(a) => a.get(key.parse::<usize>().map_err(debug)?).ok_or(path)?,
                _ => current.at(&key)?,
            };
        }
        same(path, current, value)?;
    }
    Ok(())
}

pub(super) fn verify(
    host: &dyn Host,
    dir: &VPath,
    path: &VPath,
    d: &Delivery,
    raw: &[u8],
    row: &Json,
) -> Audit {
    if let Some(cache) = row.opt("cache") {
        super::cache::verify(host, dir, path, raw, d, cache)?;
    }
    if let Some(fields) =
        row.opt("expect").and_then(|v| v.opt("fields")).or_else(|| row.opt("fields"))
    {
        fields_match(d, raw, fields)?;
    }
    Ok(())
}

// deliver_config has no observer. Successful requests retain their event log,
// but after an error only E.4 survives. Replay just those failed requests that
// reached source loading, and verify the replay before accepting its events.
pub(super) fn observe(
    host: &dyn Host,
    path: &VPath,
    raw: &[u8],
    d: &Delivery,
    events: &mut super::stages::Events,
) -> Audit {
    if let Ok(g) = &d.outcome {
        for event in &g.evaluation.events {
            events.observe(event, &g.evaluation.warnings);
        }
        return Ok(());
    }
    let sources = d.report.fields()["inputs"].get("sources").and_then(|v| v.as_array());
    if sources.is_none_or(|s| s.is_empty()) {
        return Ok(());
    }
    let (cfg, options) = super::typed::request(path, raw)?;
    let replay = laylark_eval::deliver_with_events(
        host,
        &cfg,
        &options,
        &mut |_| true,
        &mut |event, warnings| events.observe(event, warnings),
    )
    .map_err(debug)?;
    // The raw decoder can diagnose a malformed netlist map more precisely
    // than the typed API. Both must stop at step 6 with the same loaded inputs
    // and warnings. The original E.4 remains authoritative in all cases.
    let step_six = |d: &Delivery| {
        matches!(&d.outcome, Err(EvalError::Diagnostic(e)) if matches!(
        e.context, Some(Context::ConfigPreflight{stage:PreflightStage::NetlistMap,..})))
    };
    if step_six(d) && step_six(&replay) {
        for key in ["inputs", "warnings"] {
            if d.report.fields()[key] != replay.report.fields()[key] {
                return Err(format!("configured replay changed {key}"));
            }
        }
    } else if d.report != replay.report {
        return Err("configured event replay diverged from E.4".into());
    }
    Ok(())
}
