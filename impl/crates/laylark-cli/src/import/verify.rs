//! W24 owns both translation and verification. Never regenerate the manifest
//! with plain import_gds: verified manifests point at the exact report.
use super::{Request, failure, mounts};
use crate::output::{ExitCode, Failure, Sink};
use laylark_conformance::Json;
use laylark_host::Blob;
use laylark_import::{Environment, import_verified};

pub(super) const REPORT: &str = "import-report.json";

pub(super) struct Verdict {
    pub code: ExitCode,
    pub status: String,
}

fn field<'a>(doc: &'a Json, key: &str) -> Result<&'a Json, Failure> {
    if let Json::Object(map) = doc
        && let Some(value) = map.get(key)
    {
        return Ok(value);
    }
    Err(Failure::usage(format!("missing W24 field {key}")))
}

pub(super) fn run(
    r: &Request<'_>,
    input: Blob,
    package: &mut Vec<(String, String)>,
    sink: &mut Sink<'_>,
) -> Result<(bool, String, Verdict), Failure> {
    let limit = r.options.read.max_bytes;
    let mut env =
        Environment { max_staged_bytes: limit, max_model_bytes: limit, ..Default::default() };
    mounts::load(&r.roots, &mut env)?;
    let mut remaining = limit;
    let result = import_verified(input, &r.options, &env, |name, text| {
        remaining = remaining.checked_sub(text.len() as u64).ok_or(laylark_import::Error::Limit)?;
        package.push((name.to_owned(), text.to_owned()));
        Ok(())
    })
    .map_err(failure)?;
    let invalid = || Failure::usage("inconsistent W24 verification output");
    if package.last().is_none_or(|(n, s)| n != REPORT || *s != result.json) {
        return Err(invalid());
    }
    let report = Json::parse(&result.json).map_err(|_| invalid())?;
    let Json::String(status) = field(&report, "status")? else {
        return Err(invalid());
    };
    let verdict = Verdict { code: result.exit.into(), status: status.clone() };
    let Json::Array(warnings) = field(&report, "import_warnings")? else {
        return Err(invalid());
    };
    for warning in warnings {
        if let Json::String(w) = warning {
            sink.progress(w)?;
        }
    }
    // A translation error can produce just the report.
    let Some((_, text)) = package.iter().find(|(name, _)| name == "import-manifest.json") else {
        if result.passed() {
            return Err(invalid());
        }
        return Ok((false, "CONFIDENTIAL: import report".into(), verdict));
    };
    let doc = Json::parse(text).map_err(|_| invalid())?;
    let Json::Array(structures) = field(&doc, "structures")? else {
        return Err(invalid());
    };
    let external =
        structures.iter().any(|s| matches!(s,Json::Object(o) if o.contains_key("reference")));
    let raw = field(&doc, "raw_layers")?.encode().map_err(|_| invalid())?;
    Ok((external, format!("CONFIDENTIAL: raw_layers={raw}"), verdict))
}
