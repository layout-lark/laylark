//! Read the trusted frozen corpus into a MemHost. Run from impl/ with
//! cargo run -p laylark-conformance --example frozen -- ../conformance
#![forbid(unsafe_code)]
use laylark_conformance::{Json, Role, RunError, Verdict, run_suite};
use laylark_diag::VPath;
use laylark_host::{MemHost, RootKind};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

struct Metadata {
    cohort: String,
    role: String,
    migration: String,
}

fn column(value: Option<&Json>, field: &str) -> Result<String, String> {
    match value {
        Some(Json::String(s)) if !s.is_empty() && !s.contains(['\t', '\r', '\n']) => Ok(s.clone()),
        _ => Err(format!("missing or invalid TSV column {field}")),
    }
}

// Migration metadata lives in the manifests. Only the runner supplies verdicts.
// Never consult a previous report, even when overwriting it in the suite tree.
fn index_manifest(bytes: &[u8], index: &mut BTreeMap<String, Metadata>) -> Result<(), String> {
    let Json::Object(doc) = Json::parse(std::str::from_utf8(bytes).map_err(|_| "manifest UTF-8")?)
        .map_err(|_| "manifest JSON")?
    else {
        return Err("expected manifest object".into());
    };
    let Some(Json::Array(cases)) = doc.get("cases") else { return Err("missing cases".into()) };
    let cohort = column(doc.get("cohort"), "cohort")?;
    for case in cases {
        let Json::Object(row) = case else { return Err("expected case object".into()) };
        let id = column(row.get("id"), "id")?;
        let meta = Metadata {
            cohort: cohort.clone(),
            role: column(row.get("role"), "role")?,
            migration: column(row.get("migration").or_else(|| doc.get("migration")), "migration")?,
        };
        if index.insert(id.clone(), meta).is_some() {
            return Err(format!("duplicate ID {id}"));
        }
    }
    Ok(())
}

fn main() -> Result<ExitCode, String> {
    let mut args = env::args_os().skip(1);
    let input = PathBuf::from(args.next().ok_or("expected suite directory")?);
    let results = match (args.next(), args.next(), args.next()) {
        (None, None, None) => None,
        (Some(flag), Some(path), None) if flag == "--results" => Some(PathBuf::from(path)),
        _ => return Err("usage: frozen SUITE [--results PATH]".into()),
    };
    let mut index = BTreeMap::new();
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, "suite"));
    let mut dirs = vec![(input, root.clone())];
    while let Some((dir, parent)) = dirs.pop() {
        for item in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = item.map_err(|e| e.to_string())?;
            let name = entry.file_name().into_string().map_err(|_| "non-UTF8 file name")?;
            if name.starts_with('.') {
                continue;
            }
            let path = parent.join(&name).map_err(|e| format!("{e:?}"))?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                dirs.push((entry.path(), path));
            } else if kind.is_file()
                && matches!(
                    entry.path().extension().and_then(|e| e.to_str()),
                    Some("lyk" | "json" | "gds" | "spi" | "sp" | "scs")
                )
            {
                let bytes = fs::read(entry.path()).map_err(|e| e.to_string())?;
                if results.is_some() && matches!(name.as_str(), "manifest.json" | "cases.json") {
                    index_manifest(&bytes, &mut index)
                        .map_err(|e| format!("{}: {e}", path.rel()))?;
                }
                host.insert_file(&path, bytes).map_err(|e| format!("{e:?}"))?;
            }
        }
    }
    let mut ledger = Vec::from(&b"id\tcohort\trole\tfull_verdict\tmigration\n"[..]);
    let mut output = io::stdout().lock();
    let summary = run_suite(&host, &root, Role::Full, &mut |case| {
        if results.is_some() {
            let info = index
                .remove(&case.id)
                .ok_or_else(|| RunError::Manifest(format!("missing metadata for {}", case.id)))?;
            let verdict = match case.verdict {
                Verdict::Pass => "pass",
                Verdict::Fail => "fail",
                Verdict::Unsupported => "unsupported",
                Verdict::NotApplicable => "skip",
            };
            writeln!(
                ledger,
                "{}\t{}\t{}\t{}\t{}",
                case.id, info.cohort, info.role, verdict, info.migration
            )
            .map_err(|e| RunError::Emit(e.to_string()))?;
        }
        if results.is_some() && case.verdict == Verdict::Pass {
            return Ok(());
        }
        let detail = if case.verdict == Verdict::Fail {
            format!("{:?} {:?}", case.reason, case.observation)
        } else {
            case.reason.clone().unwrap_or_default()
        };
        writeln!(output, "{:?}\t{}\t{}", case.verdict, case.id, detail)
            .map_err(|e| RunError::Emit(e.to_string()))
    })
    .map_err(|e| format!("{e:?}"))?;
    if let Some(path) = results {
        if !index.is_empty() {
            return Err("unreported case IDs".into());
        }
        fs::write(path, ledger).map_err(|e| e.to_string())?;
    }
    eprintln!("{summary:?}");
    Ok(ExitCode::from(if summary.failed > 0 {
        5
    } else if summary.unsupported > 0 {
        3
    } else {
        0
    }))
}
