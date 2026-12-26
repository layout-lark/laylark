//! Appendix E.2-E.4. Validate the cross-document links in addition to I-05 decoding.
use super::{Json, audit::*, checker};
use laylark_diag::Loc;
use laylark_eval::{Delivery, EvalError};
use laylark_evidence::{CheckEvidence, EvalReport, StructureManifest};

fn warnings(report: &Json, want: &Json, file: &str, success: bool) -> Audit {
    for (field, category) in
        [("cast_warnings", "int_from_num"), ("bbox_warnings", "bbox_redefined")]
    {
        let Some(expected) = want.opt(field) else { continue };
        let group = report.at("warnings")?.at(category)?;
        group.is("enabled", &Json::Bool(true))?;
        let items = group.rows("items")?;
        let sites = expected.list()?;
        if items.len() != sites.len() {
            return Err(format!("{field} count {} != {}", items.len(), sites.len()));
        }
        for (item, site) in items.iter().zip(sites) {
            location(item.at("loc")?, site, file)?;
            let (prefix, name) = if category == "int_from_num" {
                item.is("phase", site.at("phase")?)?;
                let value = item.at("value")?;
                for key in ["text", "num"] {
                    value.is(key, site.at("value")?)?;
                }
                value.is("den", &Json::String("1".into()))?;
                (site.at("generation")?.text().ok(), site.at("strname")?.text().ok())
            } else {
                let old = site.at("previous")?;
                location(item.at("previous_loc")?, old, file)?;
                for (key, src) in [("previous_bbox", old), ("new_bbox", site)] {
                    same(key, &coordinates(item.at(key)?)?, src.at("box")?)?;
                }
                if success { (Some("gen"), Some("top")) } else { (None, None) }
            };
            let gen_id = item.at("gen_id")?;
            match prefix {
                Some(p) => {
                    let suffix = gen_id
                        .text()?
                        .strip_prefix(&format!("{p}:"))
                        .ok_or("wrong warning generation")?;
                    suffix.parse::<u64>().map_err(debug)?;
                }
                None => same("unsealed generation", gen_id, &Json::Null)?,
            }
            let actual = item.at("strname")?;
            match name {
                Some(n) => same(
                    "warning structure",
                    actual.opt("utf8").unwrap_or(actual),
                    &Json::String(n.into()),
                )?,
                None => same("warning structure", actual, &Json::Null)?,
            }
        }
    }
    Ok(())
}

pub(super) fn verify(d: &Delivery, row: &Json, checking: bool) -> Audit {
    let report_bytes = d.report.encode();
    let decoded = EvalReport::decode(&report_bytes, Default::default()).map_err(debug)?;
    if decoded != d.report {
        return Err("evaluation report round trip".into());
    }
    let report = parse(&report_bytes)?;
    report.is("schema_version", &Json::String("0.2".into()))?;
    let outputs = report.at("outputs")?;
    let file = row.name("file")?.rsplit('/').next().ok_or("filename")?;
    let success = d.outcome.is_ok();
    report.is("completed", &Json::Bool(success))?;
    if let Some(want) = row.opt("expect") {
        warnings(&report, want, file, success)?;
    }
    match &d.outcome {
        Err(EvalError::Diagnostic(diagnostic)) => {
            if d.manifest.is_some() || d.evidence.is_some() {
                return Err("partial delivery".into());
            }
            for key in ["gds_md5", "structure_manifest_md5", "check_evidence_md5"] {
                outputs.is(key, &Json::String("not_generated".into()))?;
            }
            let abort = diagnostic.kind == laylark_diag::Kind::ResourceAbort;
            report.is(
                "status",
                &Json::String(if abort { "resource_abort" } else { "error" }.into()),
            )?;
            let [error] = report.rows("diagnostics")? else {
                return Err("expected one terminal diagnostic".into());
            };
            error.is("code", &Json::String(diagnostic.code.as_str().into()))?;
            if checking && row.opt("error").is_none() {
                return Err(format!(
                    "unexpected evaluation diagnostic {}",
                    diagnostic.code.as_str()
                ));
            }
            if checking {
                error.is("code", row.at("error")?)?;
                if row.opt("line").is_some() {
                    location(error.at("loc")?, row, file)?;
                }
            }
            if let Some(want) = row.opt("expect")
                && let Some(sites) = want.opt("related")
            {
                error.at("execution_context")?.is("kind", &Json::String("module_load".into()))?;
                location(error.at("loc")?, want, file)?;
                // A case that names related sites requires both I-00 and the encoded E.4.
                if sites.list()?.len() != diagnostic.related.len() {
                    return Err("related count".into());
                }
                for (expected, related) in sites.list()?.iter().zip(&diagnostic.related) {
                    let Loc::Text(loc) = &related.loc else {
                        return Err("non-text related".into());
                    };
                    expected.is("line", &count(loc.start.line))?;
                    expected.is("col", &count(loc.start.col))?;
                    if loc.path.file_name() != Some(file) {
                        return Err("wrong related file".into());
                    }
                }
                report_related(error, sites, file)?;
            }
        }
        Ok(g) => {
            if checking && row.opt("error").is_some() {
                return Err("expected evaluation rejection".into());
            }
            report.is("status", &Json::String("ok".into()))?;
            report.is("diagnostics", &Json::Array(vec![]))?;
            report.at("inputs")?.at("prelude")?.is("md5", &digest(laylark_eval::PRELUDE)?)?;
            let versions = report.at("implementation_defined")?.rows("loaded_file_versions")?;
            if versions.is_empty() || versions.iter().any(|v| v.name("lang_version") != Ok("0.2")) {
                return Err("invalid language versions".into());
            }
            if let Some(vector) = row.opt("h2") {
                let md5 = digest(vector.name("text")?.as_bytes())?;
                vector.is("md5", &md5)?;
                let prefix = md5.text()?.get(..12).ok_or("short MD5")?;
                if !matches!(&g.roots[..], [root] if root.ends_with(prefix.as_bytes())) {
                    return Err("root does not carry H2 prefix".into());
                }
            }
            let m = d.manifest.as_ref().ok_or("missing E.2")?;
            let e = d.evidence.as_ref().ok_or("missing E.3")?;
            let mb = m.encode();
            let eb = e.encode();
            if StructureManifest::decode(&mb, Default::default()).map_err(debug)? != *m
                || CheckEvidence::decode(&eb, Default::default()).map_err(debug)? != *e
            {
                return Err("E.2/E.3 round trip".into());
            }
            let gds = digest(&g.gds)?;
            outputs.is("gds_md5", &gds)?;
            outputs.is("structure_manifest_md5", &digest(&mb)?)?;
            outputs.is("check_evidence_md5", &digest(&eb)?)?;
            let manifest = parse(&mb)?;
            let evidence = parse(&eb)?;
            for product in [&manifest, &evidence] {
                product.is("schema_version", report.at("schema_version")?)?;
            }
            manifest.is("gds_md5", &gds)?;
            evidence.is("gds_md5", &gds)?;
            manifest.is("logical_roots", evidence.at("logical_roots")?)?;
            if checking {
                if row.opt("both").is_some_and(|w| {
                    w.opt("other").is_some() && w.name("incomplete") == Ok("E16-2")
                }) {
                    let [warning] = report.at("warnings")?.at("int_from_num")?.rows("items")?
                    else {
                        return Err("expected warning before mixed-net interruption".into());
                    };
                    warning.at("value")?.is("text", &Json::String("1".into()))?;
                    warning.at("loc")?.is("line", &count(16))?;
                }
                checker::verify(row, &eb, &evidence, &g.gds)?;
            }
        }
        Err(other) => return Err(debug(other)),
    }
    Ok(())
}

fn report_related(error: &Json, sites: &Json, file: &str) -> Audit {
    let rows = error.rows("related").map_err(|_| "missing or invalid E.4 related")?;
    if rows.len() != sites.list()?.len() {
        return Err("report related count".into());
    }
    for (a, b) in rows.iter().zip(sites.list()?) {
        location(a, b, file)?;
    }
    Ok(())
}

#[test]
fn required_related_sites_must_survive_encoding() {
    let sites = Json::parse(r#"[{"line":2,"col":5}]"#).unwrap();
    for raw in [r#"{}"#, r#"{"related":[]}"#, r#"{"related":[{"file":"m.lyk","line":3,"col":5}]}"#]
    {
        assert!(report_related(&Json::parse(raw).unwrap(), &sites, "m.lyk").is_err());
    }
    let good = Json::parse(r#"{"related":[{"file":"m.lyk","line":2,"col":5}]}"#).unwrap();
    report_related(&good, &sites, "m.lyk").unwrap();
}
