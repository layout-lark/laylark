//! Deterministic case selection and comparison for spec 19.6.
//! No filesystem or process dependency. The binary supplies the host adapter.
#![forbid(unsafe_code)]

pub use laylark_record::sidecar::Json;
use std::collections::BTreeMap;

mod assertions;
mod audit;
mod cache;
mod checker;
mod configured;
mod provenance;
pub use configured::check_config;
mod delivery;
mod metadata;
mod policy;
mod reference;
mod soundness;
mod stages;
mod suite;
mod typed;
pub use stages::{GdsFailure, cold, frontend, gds, generate};
pub use suite::{CaseResult, Role, RunError, Summary, Verdict, run_suite};

pub fn object<const N: usize>(fields: [(&str, Json); N]) -> Json {
    Json::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn field<'a>(row: &'a Json, key: &str) -> Result<&'a Json, String> {
    if let Json::Object(map) = row
        && let Some(value) = map.get(key)
    {
        return Ok(value);
    }
    Err(format!("missing {key}"))
}

fn string<'a>(row: &'a Json, key: &str) -> Result<&'a str, String> {
    match field(row, key)? {
        Json::String(s) if !s.is_empty() => Ok(s),
        _ => Err(format!("expected nonempty string for {key}")),
    }
}

/// Keep the full case, including stage-specific fields and provenance.
/// Validate the entire manifest before filtering. IDs are exact and case-sensitive.
pub fn select(input: &str, prefix: &str) -> Result<Vec<Json>, String> {
    let doc = Json::parse(input).map_err(|_| "invalid manifest JSON")?;
    Ok(selected(&doc, prefix)?.into_iter().cloned().collect())
}

fn selected<'a>(doc: &'a Json, prefix: &str) -> Result<Vec<&'a Json>, String> {
    let Json::Array(rows) = field(doc, "cases")? else {
        return Err("expected cases array".into());
    };
    let mut cases = BTreeMap::new();
    for row in rows {
        let id = string(row, "id")?;
        let file = string(row, "file")?;
        if file.contains(['\\', ':', '\0']) || file.split('/').any(|s| matches!(s, "" | "." | ".."))
        {
            return Err(format!("{id}: unsafe relative file"));
        }
        if cases.insert(id, row).is_some() {
            return Err(format!("duplicate case {id}"));
        }
    }
    Ok(cases.into_iter().filter(|(id, _)| id.starts_with(prefix)).map(|(_, row)| row).collect())
}

/// An adapter projects the required fields for its stage, excluding host prose.
/// Exit 3 on the oracle is uncovered. Candidate exit 3 is a difference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub exit: u8,
    pub report: Json,
}

impl Observation {
    fn read(row: &Json) -> Result<Self, String> {
        let Json::Number(n) = field(row, "exit")? else {
            return Err("expected numeric exit".into());
        };
        let exit = n.parse::<u8>().map_err(|_| "invalid exit")?;
        let report = field(row, "report")?;
        if !matches!(report, Json::Object(_)) {
            return Err("expected report object".into());
        }
        Ok(Self { exit, report: report.clone() })
    }

    pub fn json(&self) -> Json {
        object([("exit", Json::Number(self.exit.to_string())), ("report", self.report.clone())])
    }
}

fn differences(path: &str, a: &Json, b: &Json, out: &mut Vec<Json>) {
    match (a, b) {
        (Json::Object(x), Json::Object(y)) => {
            for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                let pointer = format!("{path}/{}", k.replace('~', "~0").replace('/', "~1"));
                match (x.get(k), y.get(k)) {
                    (Some(l), Some(r)) => differences(&pointer, l, r, out),
                    _ => out.push(Json::String(pointer)),
                }
            }
        }
        (Json::Array(x), Json::Array(y)) if x.len() == y.len() => {
            for (i, (l, r)) in x.iter().zip(y).enumerate() {
                differences(&format!("{path}/{i}"), l, r, out);
            }
        }
        _ if a != b => out.push(Json::String(path.to_owned())),
        _ => {}
    }
}

/// Compare normalized observations, retaining both sides and differing JSON pointers.
pub fn compare(reference: &Observation, candidate: &Observation) -> Json {
    let mut paths = vec![];
    let left = reference.json();
    let right = candidate.json();
    differences("", &left, &right, &mut paths);
    let status = if reference.exit == 3 {
        "uncovered"
    } else if paths.is_empty() {
        "match"
    } else {
        "difference"
    };
    object([
        ("status", Json::String(status.into())),
        ("paths", Json::Array(paths)),
        ("oracle", left),
        ("candidate", right),
    ])
}

/// Produce a stable ID-keyed report for any backend implementing the observation contract.
pub fn summarize(batch: &Json) -> Result<Json, String> {
    let Json::Array(rows) = batch else { return Err("expected array of observations".into()) };
    let mut results = BTreeMap::new();
    let mut counts = BTreeMap::new();
    for row in rows {
        let id = string(row, "id")?;
        let result = compare(
            &Observation::read(field(row, "oracle")?)?,
            &Observation::read(field(row, "candidate")?)?,
        );
        *counts.entry(string(&result, "status")?.to_owned()).or_insert(0_u64) += 1;
        if results.insert(id.to_owned(), result).is_some() {
            return Err(format!("duplicate result {id}"));
        }
    }
    let counts = counts.into_iter().map(|(k, v)| (k, Json::Number(v.to_string()))).collect();
    Ok(object([("counts", Json::Object(counts)), ("cases", Json::Object(results))]))
}
