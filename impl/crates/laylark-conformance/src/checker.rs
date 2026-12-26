//! Check only from GDS and serialized E.3, including embedded netlists.
use super::{Json, assertions, audit::*};
use laylark_check::{self as check, CheckLevel, Limits, OfflineRequest, Request};
use laylark_evidence::CheckReport;

// The manifest defines the wire spellings consumed by the level checks below.
pub(super) fn contract(doc: &Json, rows: &[&Json]) -> Audit {
    let Json::Object(map) = doc.at("contract")? else {
        return Err("expected checker contract object".into());
    };
    let contract = doc.at("contract")?;
    for key in ["evidence", "report"] {
        contract.is(key, &Json::String("0.2".into()))?;
    }
    for key in ["auto", "full"] {
        contract.is(key, &Json::String(key.into()))?;
    }
    contract.is("0", &count(0))?;
    for (key, value) in map {
        if matches!(key.as_str(), "evidence" | "report" | "auto" | "full") {
            continue;
        }
        let depth = key.parse::<u64>().map_err(debug)?;
        if key != &depth.to_string() {
            return Err(format!("invalid depth {key}"));
        }
        same(key, value, &count(depth))?;
    }
    for row in rows {
        if let Some(depths) = row.opt("depths") {
            for depth in depths.list()? {
                let key = depth.text()?;
                contract.is(key, &count(key.parse::<u64>().map_err(debug)?))?;
            }
        }
    }
    Ok(())
}

fn options(want: &Json) -> Audit<Limits> {
    let mut limits = Limits::default();
    if let Some(options) = want.opt("options") {
        let [flag, n] = options.list()? else { return Err("invalid limits".into()) };
        if flag.text()? != "--max-occurrences" {
            return Err("unsupported limit".into());
        }
        limits.occurrences = n.text()?.parse().map_err(debug)?;
    }
    Ok(limits)
}

fn interrupted(top: &Json, want: &Json, row: &Json) -> Audit {
    top.is("completed", &Json::Bool(false))?;
    top.is("instances", &Json::Array(vec![]))?;
    let [diag] = top.rows("diagnostics")? else {
        return Err("expected one terminal diagnostic".into());
    };
    diag.is("code", want.at("incomplete")?)?;
    let file = row.name("file")?.rsplit('/').next().ok_or("filename")?;
    location(diag.at("loc")?, row, file)?;
    diag.at("loc")?.is("col", &count(5))?;
    if want.name("incomplete")? == "E16-2" {
        let mut message = diag.name("message")?;
        for net in want.rows("nets")? {
            message = message.split_once(net.text()?).ok_or("missing or unordered nets")?.1;
        }
    } else {
        for key in ["instance", "param"] {
            diag.is(key, want.at(key)?)?;
        }
        let src = diag.at("extra")?;
        src.is("file", want.at("netlist_file")?)?;
        src.is("line", want.at("netlist_line")?)?;
    }
    let summary = top.at("summary")?;
    summary.is("completed_instances", &count(0))?;
    summary.is("unexecuted_statements", want.opt("unexecuted").unwrap_or(&count(0)))?;
    summary.is("skipped_subcell_assertions", want.at("skipped")?)?;
    summary.is("expected_instances", want.at("scheduled")?)?;
    summary.is("unvisited_instances", want.at("scheduled")?)?;
    summary.is("abort_location", diag.at("loc")?)?;
    for state in ["satisfied", "violation", "unchecked", "waived"] {
        summary.at("state_counts")?.is(state, &count(0))?;
    }
    for k in ["covered_classes", "covered_named_assertions"] {
        summary.is(k, &Json::Array(vec![]))?;
    }
    Ok(())
}

fn exit(want: &Json, actual: u8) -> Audit {
    same("check exit", &count(actual), want.opt("exit").unwrap_or(&count(0)))
}

fn aborted(top: &Json, want: &Json) -> Audit {
    // Only these controls are consumed by mode/options for an enumeration abort.
    // Never silently accept an expectation for a completed or mixed-net root.
    let Json::Object(fields) = want else { return Err("expected abort object".into()) };
    for key in fields.keys() {
        if !matches!(key.as_str(), "options" | "exit" | "incomplete") {
            return Err(format!("unsupported resource_abort expectation: {key}"));
        }
    }
    for key in ["instances", "waivers", "unused_waivers"] {
        top.is(key, &Json::Array(vec![]))?;
    }
    top.is("completed", &Json::Bool(false))?;
    let [diag] = top.rows("diagnostics")? else { return Err("expected one resource abort".into()) };
    diag.is("code", &Json::String("resource_abort".into()))?;
    let summary = top.at("summary")?;
    for key in ["expected_instances", "unvisited_instances"] {
        summary.is(key, &Json::String("unknown".into()))?;
    }
    let rows = top.rows("instances")?;
    summary.is("completed_instances", &count(rows.len()))?;
    for state in ["satisfied", "violation", "unchecked", "waived"] {
        let n = rows.iter().filter(|r| r.name("status") == Ok(state)).count();
        summary.at("state_counts")?.is(state, &count(n))?;
    }
    Ok(())
}

// A resource stop is a failed call with a required E.4 attachment. Keep the
// failure distinct from an Ok report with an interrupted E16-2 root.
fn reports(
    direct: check::CheckResult,
    other: check::CheckResult,
) -> Audit<(CheckReport, Option<&'static str>)> {
    let (a, limit) = validated(direct)?;
    let (b, other_limit) = validated(other)?;
    if limit != other_limit || a.encode() != b.encode() {
        return Err("offline reports differ".into());
    }
    Ok((a, limit))
}

pub(super) fn validated(result: check::CheckResult) -> Audit<(CheckReport, Option<&'static str>)> {
    let (a, limit) = match result {
        Ok(report) => (report, None),
        Err(failure) => match failure.error {
            check::Error::Limit(x) => {
                let id = x.resource();
                (
                    failure.report.ok_or_else(|| format!("{x}: missing incomplete E.4 report"))?,
                    Some(id),
                )
            }
            error => return Err(debug(error)),
        },
    };
    let doc = parse(&a.encode())?;
    doc.is("schema_version", &Json::String("0.2".into()))?;
    let mut resource = false;
    for top in doc.rows("tops")? {
        for diag in top.rows("diagnostics")? {
            if diag.name("code")? == "resource_abort" {
                top.is("completed", &Json::Bool(false))?;
                resource = true;
            }
        }
    }
    if resource != limit.is_some() || (resource && doc.flag("completed")) {
        return Err("resource outcome disagrees with E.4 report".into());
    }
    Ok((a, limit))
}

fn incomplete(want: &Json, sibling: bool) -> Audit<Option<&str>> {
    let Json::Object(_) = want else { return Err("expected root expectation object".into()) };
    if sibling && ["exit", "options", "other"].iter().any(|key| want.opt(key).is_some()) {
        return Err("unexpected check controls in other".into());
    }
    match want.opt("incomplete").map(JsonFields::text).transpose()? {
        None => Ok(None),
        Some("resource_abort") => Ok(Some("resource_abort")),
        Some(code @ ("E16-2" | "E14-6" | "E14-7" | "spice:bad-multiplier")) if !sibling => {
            Ok(Some(code))
        }
        Some(code) => Err(format!("invalid incomplete expectation: {code}")),
    }
}

fn mode(req: Request<'_>, bytes: &[u8], evidence: &Json, row: &Json, key: &str) -> Audit<Json> {
    let want = row.opt("both").map_or_else(|| row.at(key), Ok)?;
    let primary_inc = incomplete(want, false)?;
    let sibling = want.opt("other");
    let other_inc = sibling.map(|v| incomplete(v, true)).transpose()?.flatten();
    let expect_resource = [primary_inc, other_inc].contains(&Some("resource_abort"));
    let req = Request { limits: options(want)?, ..req };
    let level = match key {
        "full" => CheckLevel::Full,
        "auto" => CheckLevel::Auto,
        n => CheckLevel::Depth(n.parse().map_err(debug)?),
    };
    let offline = OfflineRequest::decode(bytes, req.gds, req.root, req.limits).map_err(debug)?;
    let (report, limit) = reports(
        check::check_offline(bytes, req.gds, None, level, req.limits),
        offline.check_all_with_incomplete(level, None),
    )?;
    if expect_resource && limit != Some("limit:occurrences") {
        return Err(format!("expected occurrence limit, got {limit:?}"));
    }
    let encoded = report.encode();
    if CheckReport::decode(&encoded, Default::default()).map_err(debug)? != report {
        return Err("offline or E.4 roundtrip mismatch".into());
    }
    let doc = parse(&encoded)?;
    if level == CheckLevel::Auto && limit.is_none() {
        super::policy::verify(&doc, evidence)?;
    }
    let expected_level = match level {
        CheckLevel::Depth(n) => count(n),
        _ => Json::String(key.into()),
    };
    doc.is("check_level", &expected_level)?;
    doc.is("completed", &Json::Bool(primary_inc.is_none() && other_inc.is_none()))?;
    let tops = doc.rows("tops")?;
    let status = if limit.is_some() {
        2
    } else if doc.flag("completed") {
        0
    } else {
        1
    };
    exit(want, status)?;
    if tops.len() != 1 + usize::from(sibling.is_some())
        || tops.len() != evidence.rows("logical_roots")?.len()
    {
        return Err("root count".into());
    }
    if tops.len() == 1 {
        let (single, single_limit) = reports(
            check::check_offline(bytes, req.gds, Some(req.root), level, req.limits),
            offline.check_with_incomplete(level, None),
        )?;
        if single_limit != limit {
            return Err("single-root limit mismatch".into());
        }
        // The report cache excludes resource aborts.
        if limit.is_none() {
            let cache = offline.cache_key(level, &[], &[], &[]).map_err(debug)?;
            let (miss, entry) = cache.evaluate(None).map_err(debug)?;
            if miss != single {
                return Err("cache evaluation mismatch".into());
            }
            if let Some(data) = entry {
                if check::restore_report(&cache, &data).map_err(debug)?.as_ref() != Some(&single) {
                    return Err("cache restoration mismatch".into());
                }
            } else if doc.flag("completed") {
                return Err("completed report not cached".into());
            }
        }
        let data = parse(&single.encode())?;
        let [one] = data.rows("tops")? else { return Err("selected root count".into()) };
        for field in ["summary", "instances", "waivers", "diagnostics"] {
            one.is(field, tops[0].at(field)?)?;
        }
    }
    let (mut saw_top, mut saw_good) = (false, false);
    for (top, root) in tops.iter().zip(evidence.rows("logical_roots")?) {
        top.at("check_top")?.is("logical_root_id", root.at("logical_root_id")?)?;
        let inputs = top.at("inputs_md5")?;
        inputs.is("gds", &digest(req.gds)?)?;
        inputs.is("check_evidence", &digest(bytes)?)?;
        top.at("summary")?.is("check_level", &expected_level)?;
        let name = top.at("check_top")?.at("final_strname")?.name("utf8")?;
        match name {
            "top" if !saw_top => saw_top = true,
            "good" if !saw_good => saw_good = true,
            "top" | "good" => return Err(format!("duplicate {name} root")),
            _ => return Err("unexpected check top".into()),
        }
        match name {
            "good" if other_inc.is_some() => aborted(top, want.at("other")?)?,
            "good" => assertions::completed(top, want.at("other")?)?,
            _ if primary_inc == Some("resource_abort") => {
                let Json::Object(mut primary) = want.clone() else {
                    return Err("expected object".into());
                };
                primary.remove("other");
                aborted(top, &Json::Object(primary))?;
            }
            _ if primary_inc.is_some() => interrupted(top, want, row)?,
            _ => assertions::completed(top, want)?,
        }
    }
    if !saw_top || saw_good != sibling.is_some() {
        return Err("root expectations not consumed exactly once".into());
    }
    Ok(doc)
}

pub(super) fn verify(row: &Json, bytes: &[u8], doc: &Json, gds: &[u8]) -> Audit {
    let root = doc.rows("logical_roots")?.first().ok_or("no root")?.name("logical_root_id")?;
    let limits = Limits::default();
    let offline = OfflineRequest::decode(bytes, gds, root, limits).map_err(debug)?;
    let request = Request { evidence: offline.evidence(), gds, root, limits };
    let mut issues = vec![];
    if let Err(e) = super::metadata::verify(doc, row, request) {
        issues.push(format!("evidence: {e}"));
    }
    let mut levels = vec!["0"];
    if let Some(depths) = row.opt("depths") {
        for k in depths.list()? {
            levels.push(k.text()?);
        }
    }
    levels.extend(["auto", "full"]);
    let mut partials = vec![];
    for key in levels {
        match mode(request, bytes, doc, row, key) {
            Err(error) => issues.push(format!("{key}: {error}")),
            Ok(full) if key == "full" => {
                for (level, partial) in partials.drain(..) {
                    if let Err(e) = super::soundness::verify(&partial, &full) {
                        issues.push(format!("{level}/full: {e}"));
                    }
                }
            }
            Ok(partial) => partials.push((key, partial)),
        }
    }
    if issues.is_empty() { Ok(()) } else { Err(issues.join(" | ")) }
}

#[test]
fn matching_limit_errors_are_not_incomplete_reports() {
    let limit = || Err(check::Error::limit("limit:occurrences").into());
    assert!(reports(limit(), limit()).unwrap_err().contains("missing incomplete E.4"));
    let wrong = Json::parse(r#"{"exit":0,"incomplete":"resource_abort"}"#).unwrap();
    assert!(exit(&wrong, 2).unwrap_err().contains("check exit"));
    let top = r#"{"completed":false,"instances":[],"waivers":[],"unused_waivers":[],"diagnostics":[{"code":"resource_abort"}],
        "summary":{"expected_instances":"unknown","unvisited_instances":"unknown","completed_instances":0,
        "state_counts":{"satisfied":0,"violation":0,"waived":0,"unchecked":0}}}"#;
    let want = Json::parse(r#"{"exit":2,"incomplete":"resource_abort"}"#).unwrap();
    aborted(&Json::parse(top).unwrap(), &want).unwrap();
    assert!(aborted(&Json::parse(&top.replace("\"unknown\"", "0")).unwrap(), &want).is_err());
}
