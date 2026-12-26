//! Re-evaluate the exact staged package. W06 alone decides equivalence.
mod counts;
use super::*;
use counts::structure_counts;
use laylark_compare::{ExitCode, RecordLimits, RecordScope, compare_geometry, compare_record};
use laylark_diag::render::{PlainSources, to_json};
use laylark_eval::{EvalError, GenerateOptions};
use laylark_evidence::{EvalReport, Value};
use laylark_host::Blob;
use memory::{Job, md5, quoted};
use std::fmt::Write;

// A leading slash belongs to the pointer. Only a decoded token can be
// a host path. Keep non-path tokens in their original RFC 6901 spelling.
fn redact_pointer(pointer: &mut String) {
    *pointer =
        pointer
            .split('/')
            .map(|token| {
                if memory::host_absolute(&token.replace("~1", "/")) { "[redacted]" } else { token }
            })
            .collect::<Vec<_>>()
            .join("/");
}

// W15 has already serialized the diagnostic into its own typed document.
// Redact that copy too, then validate it before embedding it in I-12.
fn preflight_report(report: EvalReport) -> Result<EvalReport> {
    let mut fields = report.into_fields();
    if let Some(Value::Array(diagnostics)) = fields.get_mut("diagnostics") {
        for diagnostic in diagnostics {
            if let Value::Object(row) = diagnostic
                && let Some(Value::Object(context)) = row.get_mut("execution_context")
                && let Some(Value::String(pointer)) = context.get_mut("json_pointer")
            {
                redact_pointer(pointer);
            }
        }
    }
    EvalReport::from_fields(fields, Default::default()).map_err(|_| Error::Limit)
}

#[derive(Debug)]
pub struct Verification {
    pub exit: ExitCode,
    pub json: String,
}
impl Verification {
    pub fn passed(&self) -> bool {
        self.exit == ExitCode::Success
    }
}

struct Report {
    level: Level,
    input: String,
    output: Option<String>,
    files: manifest::Buffer,
    warnings: Vec<String>,
    diagnostics: Vec<String>,
    evaluation: Option<manifest::Buffer>,
    comparison: Option<String>,
    elements: Option<u64>,
    structures: String,
}
impl Report {
    fn diagnostic(mut self, stage: &str, d: &mut laylark_diag::Diagnostic) -> Result<Verification> {
        if let Some(laylark_diag::Context::ConfigPreflight { json_pointer, .. }) = &mut d.context {
            redact_pointer(json_pointer);
        }
        let code = if d.kind == laylark_diag::Kind::ResourceAbort {
            ExitCode::ResourceAbort
        } else {
            ExitCode::Invalid
        };
        push(&mut self.diagnostics, to_json(d, &PlainSources))?;
        self.finish(stage, code)
    }

    fn new(input: &[u8], level: Level) -> Result<Self> {
        Ok(Self {
            level,
            input: md5(input)?,
            output: None,
            files: manifest::Buffer::default(),
            warnings: Vec::new(),
            diagnostics: Vec::new(),
            evaluation: None,
            comparison: None,
            elements: None,
            structures: String::new(),
        })
    }
    fn finish(self, status: &str, exit: ExitCode) -> Result<Verification> {
        let mode = if self.level == Level::L2 { "geometry" } else { "record" };
        let mut out = manifest::Buffer::default();
        write!(
            out,
            concat!(
                r#"{{"format":"laylark-import-report/1","schema_version":"0.2","level":"{:?}","mode":"{}","status":"{}","exit_code":{},"#,
                r#""source_md5":"{}","output_md5":{},"files_md5":{{{}}},"input_elements":{},"#,
                r#""structures":[{}],"import_warnings":[{}],"diagnostics":[{}],"evaluation":{},"comparator_a":{},"#,
                r#""comparator_b":{{"name":"KLayout","status":"not_run","reason":"pure core does not launch external tools"}}}}"#,
                "\n"
            ),
            self.level,
            mode,
            status,
            exit as u8,
            self.input,
            self.output.as_deref().map(quoted).unwrap_or_else(|| "null".into()),
            self.files.0,
            self.elements.map_or_else(|| "null".into(), |n| n.to_string()),
            self.structures,
            self.warnings.join(","),
            self.diagnostics.join(","),
            self.evaluation.as_ref().map_or("null", |doc| doc.0.trim_end()),
            self.comparison.as_deref().unwrap_or(r#"{"status":"not_run"}"#)
        )?;
        Ok(Verification { exit, json: out.0 })
    }
    fn failed(mut self, stage: &str, message: &str, exit: ExitCode) -> Result<Verification> {
        push(
            &mut self.diagnostics,
            format!(r#"{{"stage":"{stage}","message":{}}}"#, quoted(message)),
        )?;
        self.finish(stage, exit)
    }
}

fn import_exit(error: &Error) -> ExitCode {
    match error {
        Error::Limit
        | Error::Gds(GdsError::Limit { .. })
        | Error::Evidence(EvidenceError::Limit { .. }) => ExitCode::ResourceAbort,
        Error::Geometry(e)
            if e.diagnostic().is_some_and(|d| d.kind == laylark_diag::Kind::ResourceAbort) =>
        {
            ExitCode::ResourceAbort
        }
        Error::InvalidOption | Error::Snapshot | Error::RawLayers(_) | Error::Sink => {
            ExitCode::UsageOrHost
        }
        _ => ExitCode::Invalid,
    }
}

// Reserve the output namespace even for failed translations, which can
// otherwise publish the report over a source file or one of its ancestors.
pub(super) fn reserved(path: &str) -> bool {
    let root = path.split(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    matches!(
        root.as_str(),
        "import-report.json" | "import-manifest.json" | "main.lyk" | "tech.lyk" | "layers.lyk"
    ) || (root.starts_with("cell_") && root.ends_with(".lyk"))
}

fn output_collision(source: &str, env: &Environment) -> bool {
    reserved(source) || env.files.keys().any(|path| reserved(path))
}

/// Import and stage generated files, then publish the verification report last.
/// An Ok return includes failed checks. Inspect Verification::passed or exit.
pub fn import_verified(
    input: Blob,
    o: &Options<'_>,
    env: &Environment,
    mut sink: impl FnMut(&str, &str) -> Result,
) -> Result<Verification> {
    if output_collision(o.source_path, env) {
        return Report::new(&input, o.level)?.failed(
            "snapshot_failed",
            &Error::Snapshot.to_string(),
            ExitCode::UsageOrHost,
        );
    }
    let mut files = Files::new();
    // The lookup map sorts paths lexically. Keep translation order for the
    // callback, including numeric cell ordinals and the final manifest.
    let mut order = Vec::new();
    let mut remaining = env.max_staged_bytes;
    let imported = translate(&input, o, ModuleBuilder::new_v2, true, |path, text| {
        remaining = remaining.checked_sub(text.len() as u64).ok_or(Error::Limit)?;
        push(&mut order, path.to_owned())?;
        files.insert(path.to_owned(), Blob::from(text.as_bytes()));
        Ok(())
    });
    let report = match imported {
        Err(e) => Report::new(&input, o.level)?.failed(
            "import_failed",
            &e.to_string(),
            import_exit(&e),
        )?,
        Ok(summary) => {
            let report = verify(input, o, env, &files, Some(summary))?;
            for path in order {
                let data = files.remove(&path).ok_or(Error::Snapshot)?;
                sink(&path, std::str::from_utf8(&data).map_err(|_| Error::Syntax)?)?;
            }
            report
        }
    };
    sink("import-report.json", &report.json)?;
    Ok(report)
}

/// Verify independently edited source modules. The source GDS is supplied
/// separately so a staged file cannot replace the comparison reference.
pub fn verify_package(
    input: Blob,
    o: &Options<'_>,
    env: &Environment,
    files: &Files,
) -> Result<Verification> {
    verify(input, o, env, files, None)
}

fn verify(
    input: Blob,
    o: &Options<'_>,
    env: &Environment,
    files: &Files,
    summary: Option<Summary>,
) -> Result<Verification> {
    let mut report = Report::new(&input, o.level)?;
    let edited = summary.is_none();
    if let Some(s) = summary {
        report.elements = Some(s.elements);
        for w in s.warnings {
            push(&mut report.warnings, quoted(w))?;
        }
    }
    let setup = || -> Result<Job> {
        let mut job = Job::new(env)?;
        if !files.contains_key("main.lyk") || output_collision(o.source_path, env) {
            return Err(Error::Snapshot);
        }
        match env.files.get(o.source_path) {
            Some(data) if data != &input => return Err(Error::Snapshot),
            Some(_) => {}
            None => job.insert(o.source_path, input.clone())?,
        }
        for (name, data) in files {
            if (!name.ends_with(".lyk") && name != "import-manifest.json")
                || name.split_once('/').is_some_and(|(root, _)| {
                    root.eq_ignore_ascii_case("import-report.json")
                        || root.eq_ignore_ascii_case("import-manifest.json")
                })
            {
                return Err(Error::Snapshot);
            }
            job.insert(name, data.clone())?;
        }
        Ok(job)
    };
    let job = match setup() {
        Ok(j) => j,
        Err(e) => return report.failed("snapshot_failed", &e.to_string(), import_exit(&e)),
    };
    for (idx, (name, data)) in files.iter().chain(&env.files).enumerate() {
        if idx != 0 {
            report.files.write_char(',')?;
        }
        write!(report.files, r#"{}:"{}""#, quoted(name), md5(data)?)?;
    }
    let outcome = match laylark_eval::deliver(&job.host, &job.config, &GenerateOptions::default()) {
        Ok(delivery) => {
            let mut doc = manifest::Buffer::default();
            let evaluation = match &delivery.outcome {
                Err(EvalError::Diagnostic(d))
                    if matches!(d.context, Some(laylark_diag::Context::ConfigPreflight { .. })) =>
                {
                    preflight_report(delivery.report)?
                }
                _ => delivery.report,
            };
            evaluation.write_json(&mut doc).map_err(|_| Error::Limit)?;
            report.evaluation = Some(doc);
            delivery.outcome
        }
        Err(e) => Err(e),
    };
    let generated = match outcome {
        Ok(g) => g,
        Err(EvalError::Diagnostic(mut d)) => {
            return report.diagnostic("evaluation_failed", &mut d);
        }
        Err(e) => {
            let code = if matches!(e, EvalError::Host(_)) {
                ExitCode::UsageOrHost
            } else {
                ExitCode::NotImplemented
            };
            return report.failed("evaluation_failed", &memory::eval_message(&e), code);
        }
    };
    for d in &generated.evaluation.warnings {
        push(&mut report.diagnostics, to_json(d, &PlainSources))?;
    }
    // render() checks every emitted file. Edits or redirects can disconnect
    // modules from main. Validate the submitted sources without executing
    // unused modules or scanning caller-supplied environment files.
    if edited {
        for (name, data) in files.iter().filter(|(name, _)| name.ends_with(".lyk")) {
            let path =
                laylark_host::VPath::new(job.workspace, name).map_err(|_| Error::Snapshot)?;
            let source = laylark_syntax::Source::new(path, data.clone());
            if let Some(mut d) = laylark_syntax::parse_v2(source, &Default::default()).diagnostic {
                return report.diagnostic("syntax_failed", &mut d);
            }
        }
    }
    report.output = Some(md5(&generated.gds)?);
    if generated.gds.is_empty() || generated.roots.is_empty() || generated.structures.is_empty() {
        return report.failed("evaluation_failed", "no generated layout", ExitCode::Invalid);
    }
    let mut json = String::new();
    let limits = RecordLimits { read: o.read, max_model_bytes: env.max_model_bytes };
    let (a, b) = (Input::Slice(&input), Input::Slice(&generated.gds));
    let compared = match o.level {
        Level::L0 | Level::L1 => compare_record(a, b, RecordScope::Library, None, limits)
            .map(|r| (r.exit_code(), r.write_json(&mut json))),
        Level::L2 => {
            compare_geometry(a, b, None, limits, &mut laylark_geom::GeomContext::new(env.geometry))
                .map(|r| (r.exit_code(), r.write_json(&mut json)))
        }
    };
    let (exit, written) = match compared {
        Ok(result) => result,
        Err(e) => {
            report.comparison = Some(r#"{"status":"failed"}"#.into());
            return report.failed("comparison_failed", &e.to_string(), e.exit_code());
        }
    };
    written?;
    report.comparison = Some(json);
    report.structures =
        structure_counts(&input, &generated.gds, o.read, exit == ExitCode::Success)?;
    report.finish(if exit == ExitCode::Success { "equivalent" } else { "different" }, exit)
}
