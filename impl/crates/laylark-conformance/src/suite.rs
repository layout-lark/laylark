//! I-14 streaming boundary. A suite is a manifest file, or a tree containing manifests.
use super::audit::JsonFields;
use super::{Json, Observation, cold, field, reference, selected, stages, string};
use laylark_diag::VPath;
use laylark_eval::{ArgumentValue, Config, GenerateOptions, SingleCell, Tech};
use laylark_host::{Entry, Host, HostError};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Interpreter,
    Checker,
    Full,
}

#[derive(Debug)]
pub enum RunError {
    Host(HostError),
    Manifest(String),
    Internal(String),
    /// The caller can stop immediately when its output sink fails.
    Emit(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Pass,
    Fail,
    Unsupported,
    NotApplicable,
}

#[derive(Debug)]
pub struct CaseResult {
    pub id: String,
    pub verdict: Verdict,
    pub observation: Option<Observation>,
    pub reason: Option<String>,
}

#[derive(Debug, Default)]
pub struct Summary {
    /// None for unversioned development manifests. Never infer this from the language version.
    pub suite_version: Option<String>,
    pub features: Vec<&'static str>,
    pub passed: u64,
    pub failed: u64,
    pub unsupported: u64,
    pub not_applicable: u64,
}

fn invalid(message: impl Into<String>) -> RunError {
    RunError::Manifest(message.into())
}

fn require_file(host: &dyn Host, path: &VPath) -> Result<(), RunError> {
    if let Some(real) = host.canonical(path).map_err(RunError::Host)?
        && matches!(host.stat(&real).map_err(RunError::Host)?, Some(Entry::File { .. }))
    {
        return Ok(());
    }
    Err(invalid(format!("missing file {}", path.rel())))
}

fn prelude_matches(expect: &Json) -> Result<bool, RunError> {
    let digest = || -> laylark_evidence::Result<_> {
        let mut state = laylark_evidence::Md5State::new()?;
        state.update(laylark_eval::PRELUDE)?;
        state.finish()
    };
    let expected = laylark_evidence::Md5Digest::from_hex(string(expect, "md5").map_err(invalid)?)
        .map_err(|_| invalid("invalid prelude digest"))?;
    Ok(digest().map_err(|e| RunError::Internal(format!("{e:?}")))? == expected)
}

// The suite's single-cell numeric fixtures distinguish 1, 1.0 and 1e0.
// The JSON codec preserves number spellings, but sorts object keys.
fn numeric(value: &Json) -> Result<ArgumentValue, RunError> {
    let Json::Number(s) = value else { return Err(invalid("expected a numeric argument")) };
    let n = reference::exact(s).map_err(invalid)?;
    Ok(if s.contains(['.', 'e', 'E']) { ArgumentValue::Num(n) } else { ArgumentValue::Int(n) })
}

fn options(row: &Json, config: &mut Config) -> Result<Option<GenerateOptions>, RunError> {
    let mut options = GenerateOptions::default();
    let mut positional = vec![];
    let mut keywords = vec![];
    if let Ok(args) = field(row, "args") {
        let Json::Array(args) = args else { return Err(invalid("expected args array")) };
        for pair in args.chunks(2) {
            let [Json::String(key), Json::String(value)] = pair else {
                return Err(invalid("expected option pair"));
            };
            match key.as_str() {
                "--max-number-bits" => {
                    config.limits.number_bits = value.parse().map_err(|_| invalid(value))?
                }
                "--args" if field(row, "cell").is_ok() => {
                    let Ok(Json::Array(items)) = Json::parse(value) else {
                        return Err(invalid("invalid --args"));
                    };
                    if !items.iter().all(|x| matches!(x, Json::Number(_))) {
                        return Ok(None);
                    }
                    positional = items.iter().map(numeric).collect::<Result<_, _>>()?;
                }
                "--kwargs" if field(row, "cell").is_ok() => {
                    let Ok(Json::Object(items)) = Json::parse(value) else {
                        return Err(invalid("invalid --kwargs"));
                    };
                    // Only flat numeric objects with literal identifier keys are supported.
                    let mut ordered = vec![];
                    for (name, item) in items {
                        if !matches!(item, Json::Number(_))
                            || !name.chars().all(|c| c == '_' || c.is_alphanumeric())
                        {
                            return Ok(None);
                        }
                        let Some(index) = value.find(&format!("\"{name}\"")) else {
                            return Ok(None);
                        };
                        ordered.push((index, name, numeric(&item)?));
                    }
                    ordered.sort_by_key(|r| r.0);
                    keywords = ordered.into_iter().map(|(_, k, v)| (k, v)).collect();
                }
                _ => return Ok(None),
            }
        }
    }
    if let Ok(cell) = field(row, "cell") {
        let get = |key| string(cell, key).map_err(invalid);
        options.single_cell = Some(SingleCell {
            cell: get("name")?.into(),
            tech: Tech {
                class: get("tech")?.into(),
                root: config.entry_root.clone(),
                file: config.entry_file.clone(),
            },
            root: std::mem::take(&mut config.entry_root),
            file: std::mem::take(&mut config.entry_file),
            name: None,
            units: None,
            libname: None,
            gds_header: None,
            netlists: None,
            netlist_binding: None,
            dbu: reference::exact(get("dbu")?).map_err(invalid)?,
            grid: reference::exact(get("grid")?).map_err(invalid)?,
            args: positional,
            kwargs: keywords,
        });
    }
    Ok(Some(options))
}

fn discover(host: &dyn Host, suite: &VPath) -> Result<Vec<VPath>, RunError> {
    if suite.file_name().is_some_and(|s| s.ends_with(".json")) {
        return Ok(vec![suite.clone()]);
    }
    let mut directories = vec![suite.clone()];
    let mut paths = Vec::new();
    while let Some(dir) = directories.pop() {
        let entries = host.list(&dir).map_err(RunError::Host)?.ok_or_else(|| invalid(dir.rel()))?;
        for (name, entry) in entries {
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let path = dir.join(&name).map_err(|_| invalid(&name))?;
            match entry {
                Entry::Dir => directories.push(path),
                Entry::File { .. } if matches!(name.as_str(), "manifest.json" | "cases.json") => {
                    paths.push(path)
                }
                _ => {}
            }
        }
    }
    paths.sort_by(|a, b| a.rel().cmp(b.rel()));
    if paths.is_empty() {
        return Err(invalid("no manifests"));
    }
    Ok(paths)
}

fn matches_expected(expected: &Json, got: &Observation, module: bool) -> Result<bool, RunError> {
    let kind = string(expected, "result").map_err(invalid)?;
    let expected_exit = match kind {
        "success" => 0,
        "error" => 1,
        "abort" => 2,
        _ => return Err(invalid(kind)),
    };
    if got.exit != expected_exit {
        return Ok(false);
    }
    let diagnostic = field(&got.report, "diagnostic").ok();
    for key in ["code", "line", "column", "file", "events", "diagnostic"] {
        let Ok(value) = field(expected, key) else { continue };
        let seen = if matches!(key, "events" | "diagnostic") {
            field(&got.report, key).ok()
        } else {
            diagnostic.and_then(|d| field(d, key).ok())
        };
        if key == "file"
            && let Json::String(name) = value
        {
            let name = name.replace('\\', "/");
            let file = match field(expected, "root") {
                Ok(Json::String(root)) if !module || root != "workspace" => {
                    format!("{root}/{name}")
                }
                _ if module => name,
                _ => format!("workspace/{name}"),
            };
            if seen != Some(&Json::String(file)) {
                return Ok(false);
            }
        } else if seen != Some(value) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn execute(
    host: &dyn Host,
    dir: &VPath,
    row: &Json,
    id: String,
    role: Role,
    checker: bool,
) -> Result<CaseResult, RunError> {
    let mut result =
        CaseResult { id, verdict: Verdict::Unsupported, observation: None, reason: None };
    let target = match field(row, "role") {
        Ok(_) => string(row, "role").map_err(invalid)?,
        Err(_) if checker => "checker",
        Err(_) => "interpreter",
    };
    let checking = checker || target == "checker";
    match target {
        "full" if role != Role::Full => result.verdict = Verdict::NotApplicable,
        "checker" | "interpreter" | "full"
            if role == Role::Full || (role == Role::Checker) == checking =>
        {
            let mut expected = super::object([("result", Json::String("success".into()))]);
            if checking && let Ok(code) = field(row, "error") {
                expected = super::object([
                    ("result", Json::String("error".into())),
                    ("code", code.clone()),
                ]);
            } else if checking && field(row, "both").is_err() && field(row, "0").is_err() {
                result.reason = Some("no level expectations".into());
                return Ok(result);
            }
            let expect =
                if checking { &expected } else { field(row, "expect").map_err(invalid)? };
            let file = string(row, "file").map_err(invalid)?;
            let path = dir.join(file).map_err(|_| invalid(file))?;
            if string(expect, "result").map_err(invalid)? == "prelude-md5" {
                result.verdict =
                    if prelude_matches(expect)? { Verdict::Pass } else { Verdict::Fail };
                return Ok(result);
            }
            let module = matches!(field(row, "stage"), Ok(Json::String(s)) if s == "module");
            if module && (field(expect, "gds").is_ok() || field(row, "cell").is_ok()) {
                return Err(invalid("module-only case requests layout generation"));
            }
            if field(row, "stage").is_ok()
                && !module
                && string(row, "stage").map_err(invalid)? != "generation"
            {
                result.reason = Some("unsupported execution stage".into());
                return Ok(result);
            }
            if expect.opt("view").is_some() && (module || row.opt("config").is_some()) {
                return Err(invalid("provenance requires a direct generation request"));
            }
            require_file(host, &path)?;
            let mut config = Config::new(path);
            let configured = row
                .opt("config")
                .map(|v| {
                    let name = v.text().map_err(invalid)?;
                    super::configured::manifest_path(dir, name).map_err(invalid)
                })
                .transpose()?;
            if configured.is_some()
                && (module || field(row, "args").is_ok() || field(row, "cell").is_ok())
            {
                return Err(invalid("E.5 requires a standalone generation request"));
            }
            if configured.is_none()
                && (row.opt("cache").is_some()
                    || row.opt("fields").is_some()
                    || expect.opt("fields").is_some())
            {
                return Err(invalid("cache and fields require E.5"));
            }
            let Some(options) = options(row, &mut config)? else {
                result.reason = Some("unsupported invocation options".into());
                return Ok(result);
            };
            let mut mismatch = None;
            let (mut obs, bytes) = if module {
                (cold(host, &config)?, None)
            } else {
                // Capture the same run that produces the Appendix E documents.
                let mut events = stages::Events::default();
                let mut settings = None;
                let delivery = if let Some(config_path) = &configured {
                    let (d, raw) = super::configured::read(host, config_path).map_err(invalid)?;
                    super::configured::observe(host, config_path, &raw, &d, &mut events)
                        .map_err(RunError::Internal)?;
                    settings = Some((config_path, raw));
                    Ok(d)
                } else {
                    laylark_eval::deliver_with_events(
                        host,
                        &config,
                        &options,
                        &mut |_| true,
                        &mut |event, warnings| events.observe(event, warnings),
                    )
                };
                let outcome = match delivery {
                    Ok(d) => {
                        mismatch = super::delivery::verify(&d, row, checking)
                            .and_then(|()| {
                                if let Some(view) = expect.opt("view") {
                                    super::provenance::verify(host, &config, &options, &d, view)?;
                                }
                                if let Some((path, raw)) = settings {
                                    super::configured::verify(host, dir, path, &d, &raw, row)?;
                                }
                                Ok(())
                            })
                            .err();
                        d.outcome
                    }
                    Err(laylark_eval::EvalError::Internal(detail)) => {
                        result.verdict = Verdict::Fail;
                        result.reason = Some(format!("delivery: {detail}"));
                        return Ok(result);
                    }
                    Err(error) => Err(error),
                };
                events.finish(outcome.map(|g| Some(g.gds)))?
            };
            if obs.exit == 3 {
                result.reason = Some(string(&obs.report, "unsupported").map_err(invalid)?.into());
            } else {
                result.verdict = if matches_expected(expect, &obs, module)? {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                };
                if let Some(bytes) = bytes {
                    let reference = match field(expect, "gds") {
                        Ok(Json::Array(lines)) => Some(reference::encode(lines).map_err(invalid)?),
                        Ok(_) => return Err(invalid("expected GDS description array")),
                        Err(_) => None,
                    };
                    if let Err(error) = stages::verify_layout(&bytes, reference.as_deref()) {
                        if let Json::Object(fields) = &mut obs.report {
                            fields.insert(
                                "comparison_exit".into(),
                                Json::Number((error.exit as u8).to_string()),
                            );
                        }
                        result.verdict = if error.exit == laylark_compare::ExitCode::NotImplemented
                            && result.verdict == Verdict::Pass
                        {
                            Verdict::Unsupported
                        } else {
                            Verdict::Fail
                        };
                        result.reason = Some(error.detail);
                    }
                }
            }
            if let Some(reason) = mismatch
                && obs.exit != 3
            {
                result.verdict = Verdict::Fail;
                result.reason = Some(reason);
            }
            result.observation = Some(obs);
        }
        "checker" | "interpreter" | "viewer" => result.verdict = Verdict::NotApplicable,
        _ => return Err(invalid(format!("unknown case role {target}"))),
    }
    Ok(result)
}

/// Emit once per case, including inapplicable cases. No summary on partial output.
/// Cases are sorted by manifest path then ID; only the current manifest is materialized.
pub fn run_suite(
    host: &dyn Host,
    suite: &VPath,
    role: Role,
    emit: &mut dyn FnMut(&CaseResult) -> Result<(), RunError>,
) -> Result<Summary, RunError> {
    let mut summary = Summary::default();
    summary.features.push("laylark_0_2/appendix-e");
    if role != Role::Interpreter {
        summary.features.push("laylark_0_2/checker");
    }
    if role != Role::Checker {
        summary.features.push("laylark_0_2/cold-module");
        summary.features.push("laylark_0_2/generation");
    }
    let mut ids = BTreeSet::new();
    for (i, path) in discover(host, suite)?.into_iter().enumerate() {
        require_file(host, &path)?;
        let bytes = host.read(&path).map_err(RunError::Host)?.ok_or_else(|| invalid(path.rel()))?;
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid("non-UTF8 manifest"))?;
        let doc = Json::parse(text).map_err(|_| invalid(path.rel()))?;
        let version = field(&doc, "suite_version")
            .ok()
            .map(|_| string(&doc, "suite_version"))
            .transpose()
            .map_err(invalid)?;
        if i != 0 && summary.suite_version.as_deref() != version {
            return Err(invalid("mixed suite versions"));
        }
        summary.suite_version = version.map(str::to_owned);
        let checker = field(&doc, "contract").is_ok() || path.file_name() == Some("cases.json");
        let dir = path.parent().ok_or_else(|| invalid(path.rel()))?;
        let rows = selected(&doc, "").map_err(invalid)?;
        if checker {
            super::checker::contract(&doc, &rows).map_err(invalid)?;
        }
        for row in &rows {
            for key in ["files", "extra_files"] {
                if let Ok(files) = field(row, key) {
                    let Json::Array(files) = files else { return Err(invalid(key)) };
                    for file in files {
                        let Json::String(name) = file else { return Err(invalid(key)) };
                        if name.is_empty() {
                            return Err(invalid("empty auxiliary path"));
                        }
                        require_file(host, &dir.join(name).map_err(|_| invalid(name))?)?;
                    }
                }
            }
        }
        for row in rows {
            let id = string(row, "id").map_err(invalid)?.to_owned();
            if !ids.insert(id.clone()) {
                return Err(invalid(format!("duplicate ID {id}")));
            }
            let result = execute(host, &dir, row, id, role, checker)?;
            emit(&result)?;
            match result.verdict {
                Verdict::Pass => summary.passed += 1,
                Verdict::Fail => summary.failed += 1,
                Verdict::Unsupported => summary.unsupported += 1,
                Verdict::NotApplicable => summary.not_applicable += 1,
            }
        }
    }
    if ids.is_empty() {
        return Err(invalid("empty suite"));
    }
    Ok(summary)
}
