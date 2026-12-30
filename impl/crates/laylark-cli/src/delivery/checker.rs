//! One W21 boundary for generated and detached pairs. Never re-encode offline E.3.
use super::*;
use laylark_check::{CheckLevel, Error, Limits, OfflineRequest};
use std::collections::BTreeSet;

pub(crate) fn policy(value: &str) -> Result<BTreeSet<&str>, Failure> {
    let mut states = BTreeSet::new();
    for s in value.split(',') {
        if !matches!(s, "violation" | "unchecked") || !states.insert(s) {
            return Err(Failure::usage("expected violation,unchecked"));
        }
    }
    Ok(states)
}
fn number(s: &str) -> Result<u64, Failure> {
    if s.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = s.parse()
    {
        return Ok(n);
    }
    Err(Failure::usage("expected a nonnegative integer"))
}
pub(crate) fn validate_top(top: &str) -> Result<(), Failure> {
    number(top.strip_prefix("root:").ok_or_else(|| Failure::usage("expected --top root:N"))?)?;
    Ok(())
}
fn level(s: &str) -> Result<CheckLevel, Failure> {
    Ok(match s {
        "auto" => CheckLevel::Auto,
        "full" => CheckLevel::Full,
        _ => CheckLevel::Depth(number(s)?),
    })
}
pub(super) fn error(e: Error) -> Failure {
    match e {
        Error::InvalidEvidence(s) => Failure::invalid_evidence(s),
        Error::Limit(l) => diagnostic(&l.to_diagnostic()),
        Error::Diagnostic(d) | Error::Netlist(laylark_netlist::OpenError::Diagnostic(d)) => {
            diagnostic(&d)
        }
        Error::Geometry(ref g) => {
            if let Some(d) = g.diagnostic()
                && d.kind == laylark_diag::Kind::ResourceAbort
            {
                diagnostic(d)
            } else {
                Failure::usage(format!("{e:?}"))
            }
        }
        _ => Failure::usage(format!("{e:?}")),
    }
}
// W21 returns deterministic aborts inside an otherwise successful E.4.
// Keep the exact object for JSONL. Deferred reads already carry W21's
// multi-line rendering, including the triggering Laylark assertion.
fn emit_aborts(doc: &CheckReport, sink: &mut Sink<'_>) -> Result<(), Failure> {
    for top in array(doc.fields(), "tops") {
        if top.get("completed") != Some(&Value::Bool(false)) {
            continue;
        }
        for d in top.get("diagnostics").and_then(Value::as_array).unwrap_or_default() {
            let code = field(d, "code")?;
            if matches!(code, "resource_abort" | "invalid_evidence") {
                // These are reported by CheckFailure, once for the operation.
                continue;
            }
            let message = field(d, "message")?.trim_end();
            let rendered = if d.get("laylark_loc").is_some() {
                message.to_owned()
            } else {
                let mut text = format!("error[{code}]: {message}");
                if let Some(loc) = d.get("loc").and_then(Value::as_object) {
                    let file = super::text(loc, "file").unwrap_or("?");
                    let root = super::text(loc, "root").unwrap_or("?");
                    let line = loc.get("line").and_then(Value::as_u64).unwrap_or_default();
                    let col = loc.get("col").and_then(Value::as_u64).unwrap_or_default();
                    text.push_str(&format!("\n  --> {root}/{file}:{line}:{col}"));
                }
                text
            };
            sink.diag(&Failure::check_diagnostic(rendered, d))?;
        }
    }
    Ok(())
}

const LARGE_GDS_RECORDS_THRESHOLD_BYTES: u64 = 512 * 1024 * 1024;

/// Scale the checker's GDS record budget proportionally when `gds_bytes > 512 MiB`
/// so large designs (>512 MiB) are not prematurely capped by the 10M default,
/// while preserving exact cache-key parity between online `build --check` and offline `assert`.
pub(crate) fn effective_gds_records(default_records: u64, gds_bytes: u64) -> u64 {
    if gds_bytes > LARGE_GDS_RECORDS_THRESHOLD_BYTES {
        default_records.max(gds_bytes / 16)
    } else {
        default_records
    }
}

pub(super) struct Options {
    tops: Vec<String>,
    level: CheckLevel,
    fail: Option<String>,
    cache: Option<String>,
    out: Option<String>,
    limits: Limits,
}
impl Options {
    pub(super) fn build(a: &mut Actions, f: &Object) -> Result<Self, Failure> {
        let mut tops: Vec<_> = a.top.take().into_iter().collect();
        if a.check && tops.is_empty() {
            let mut seen = BTreeSet::new();
            for id in array(f, "check_tops") {
                let id = id.as_str().ok_or_else(|| Failure::usage("invalid check_tops"))?;
                if !seen.insert(id) {
                    return Err(Failure::usage("duplicate check_tops selection"));
                }
                tops.push(id.to_owned());
            }
        }
        let level = match f.get("check_level") {
            Some(Value::Integer(n) | Value::String(n)) => level(n)?,
            _ => CheckLevel::Auto,
        };
        let mut limits = Limits::default();
        if a.check {
            if let Some(n) = f.get("resource_limits").and_then(|v| v.get("max_occurrences")) {
                limits.occurrences =
                    n.as_u64().ok_or_else(|| Failure::usage("invalid max_occurrences"))?;
            }
            if let Some(n) = f.get("resource_limits").and_then(|v| v.get("max_check_work")) {
                limits.geometry.work =
                    n.as_u64().ok_or_else(|| Failure::usage("invalid max_check_work"))?;
            }
        }
        if let Some(n) = limit(f, "max_vertices") {
            if !a.check {
                return Err(Failure::unsupported("max_vertices requires a checker"));
            }
            limits.geometry.vertices = n;
        }
        if let Some(n) = limit(f, "memory_bytes").or_else(|| limit(f, "memory")) {
            limits.geometry.scratch_bytes = n;
            limits.gds_bytes = n;
            limits.gds_records = effective_gds_records(limits.gds_records, n);
        }
        if let Some(n) = limit(f, "rational_bits") {
            limits.geometry.number_bits = n;
        }
        let out = if a.check {
            a.dir.as_deref().map(|d| paths::child(d, "check-report.json")).transpose()?
        } else {
            None
        };
        let opts =
            Self { tops, level, limits, out, fail: a.fail.take(), cache: a.cache_dir.take() };
        opts.validate()?;
        Ok(opts)
    }
    fn validate(&self) -> Result<(), Failure> {
        if let Some(name) = &self.out {
            paths::file(name)?;
        }
        if let Some(dir) = &self.cache {
            crate::import::output_directory(Path::new(dir))?;
            if self.tops.len() != 1 {
                return Err(Failure::usage("--cache-dir requires exactly one explicit top"));
            }
        }
        for top in &self.tops {
            validate_top(top)?;
        }
        if let Some(s) = &self.fail {
            policy(s)?;
        }
        Ok(())
    }
    pub(super) fn has_tops(&self) -> bool {
        !self.tops.is_empty()
    }
    pub(super) fn emit_connectivity_warnings(
        &self,
        evidence: &laylark_evidence::CheckEvidence,
        sink: &mut Sink<'_>,
    ) -> Result<(), Failure> {
        let tops: Vec<&str> = self.tops.iter().map(String::as_str).collect();
        for w in laylark_check::unmodeled_connectivity_layer_warnings(evidence, &tops) {
            sink.diag(&super::diagnostic(&w))?;
        }
        Ok(())
    }
    // A bad selection is a usage error, not a failed check. Reject it
    // before publishing any of the otherwise successful build's outputs.
    pub(super) fn validate_roots(
        &self,
        evidence: &laylark_evidence::CheckEvidence,
    ) -> Result<(), Failure> {
        let mut pending: BTreeSet<_> = self.tops.iter().map(String::as_str).collect();
        for root in array(evidence.fields(), "logical_roots") {
            if pending.is_empty() {
                break;
            }
            pending.remove(field(root, "logical_root_id")?);
        }
        if let Some(id) = pending.first() {
            return Err(Failure::usage(format!("unknown logical root: {id}")));
        }
        Ok(())
    }
    pub(super) fn preflight(&self, out: &mut paths::Outputs) -> Result<(), Failure> {
        if let Some(name) = &self.out {
            out.target(name)?;
        }
        // Register the cache last. Directory registration checks both directions
        // against all artifacts, even on a hit where no cache file is staged.
        if let Some(dir) = &self.cache {
            out.directory(dir)?;
        }
        Ok(())
    }
    pub(super) fn run_in_memory(
        self,
        gds: &[u8],
        evidence: &laylark_evidence::CheckEvidence,
        outputs: paths::Outputs,
        sink: &mut Sink<'_>,
    ) -> Result<Reply, Failure> {
        let root = self.tops.first().map(String::as_str).unwrap_or_default();
        let req = laylark_check::Request { evidence, gds, root, limits: self.limits };
        if let Some(dir) = &self.cache {
            let key = match laylark_check::cache_key(&req, self.level, b"", b"", b"") {
                Ok(key) => key,
                Err(Error::InvalidEvidence(_)) => {
                    return self.finish(
                        laylark_check::check_with_incomplete(req, self.level, None),
                        outputs,
                        sink,
                    );
                }
                Err(e) => return Err(error(e)),
            };
            return self.run_cached(dir, key, outputs, sink);
        }
        let result = if self.tops.is_empty() {
            laylark_check::check_all_with_incomplete(req, self.level, None)
        } else if self.tops.len() == 1 {
            laylark_check::check_with_incomplete(req, self.level, None)
        } else {
            let ids: Vec<&str> = self.tops.iter().map(String::as_str).collect();
            laylark_check::check_roots(req, &ids, self.level, None)
        };
        self.finish(result, outputs, sink)
    }

    fn run_request(
        &self,
        req: &OfflineRequest<'_>,
        outputs: paths::Outputs,
        sink: &mut Sink<'_>,
    ) -> Result<Reply, Failure> {
        if let Some(dir) = &self.cache {
            // Embedded replay needs no external binding identity. The key binds raw E.3.
            let key = match req.cache_key(self.level, b"", b"", b"") {
                Ok(key) => key,
                // A mismatched GDS fails key construction before evaluation.
                // Let the checker retain the root-specific invalid evidence report.
                Err(Error::InvalidEvidence(_)) => {
                    return self.finish(req.check_with_incomplete(self.level, None), outputs, sink);
                }
                Err(e) => return Err(error(e)),
            };
            return self.run_cached(dir, key, outputs, sink);
        }
        let result = if self.tops.is_empty() {
            req.check_all_with_incomplete(self.level, None)
        } else if self.tops.len() == 1 {
            req.check_with_incomplete(self.level, None)
        } else {
            let ids: Vec<&str> = self.tops.iter().map(String::as_str).collect();
            req.check_roots(&ids, self.level, None)
        };
        self.finish(result, outputs, sink)
    }

    fn run_cached(
        &self,
        dir: &str,
        key: laylark_check::CacheKey<'_>,
        mut outputs: paths::Outputs,
        sink: &mut Sink<'_>,
    ) -> Result<Reply, Failure> {
        let mut digest = String::new();
        key.digest().write_hex(&mut digest).map_err(|_| Failure::usage("cache digest"))?;
        let file = paths::child(dir, &format!("{digest}.bin"))?;
        crate::publish::destination(Path::new(&file))?;
        let exists = Path::new(&file).try_exists()?;
        let restored = if exists {
            match paths::snapshot(&file, DEFAULT_BYTES) {
                Ok(bytes) => laylark_check::restore_report(&key, &bytes).map_err(error)?,
                Err(e) if e.is_limit() => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let result = if let Some(doc) = restored {
            sink.progress("checker cache hit")?;
            Ok(doc)
        } else {
            sink.progress("checker cache miss")?;
            match key.evaluate_with_incomplete(None) {
                Ok((doc, entry)) => {
                    if let Some(entry) = entry
                        && (!exists || outputs.force)
                    {
                        outputs.target(&file)?;
                        outputs.publish(vec![(&file, &entry)], sink)?;
                    }
                    Ok(doc)
                }
                Err(failure) => Err(failure),
            }
        };
        self.finish(result, outputs, sink)
    }

    fn finish(
        &self,
        result: laylark_check::CheckResult,
        outputs: paths::Outputs,
        sink: &mut Sink<'_>,
    ) -> Result<Reply, Failure> {
        let (doc, code) = match result {
            Ok(doc) => {
                let counts = laylark_check::state_totals(&doc).map_err(error)?;
                let reject = self.fail.as_deref().map(policy).transpose()?.unwrap_or_default();
                let code = if array(doc.fields(), "tops")
                    .iter()
                    .any(|t| t.get("completed") == Some(&Value::Bool(false)))
                {
                    ExitCode::Invalid
                } else if (counts.violation > 0 && reject.contains("violation"))
                    || (counts.unchecked > 0 && reject.contains("unchecked"))
                {
                    ExitCode::VerificationFailed
                } else {
                    ExitCode::Success
                };
                (doc, code)
            }
            Err(failure) => {
                let invalid = matches!(failure.error, Error::InvalidEvidence(_));
                let err = error(failure.error);
                let Some(doc) = failure.report else { return Err(err) };
                let code = if invalid {
                    ExitCode::UsageOrHost
                } else if err.is_limit() {
                    ExitCode::ResourceAbort
                } else {
                    return Err(err);
                };
                sink.diag(&err)?;
                (doc, code)
            }
        };
        emit_aborts(&doc, sink)?;
        if let Some(name) = self.out.as_deref() {
            let encoded = doc.encode();
            outputs.publish(vec![(name, &encoded)], sink)?;
        }
        reports::checked(&doc, code, sink.json)
    }
}

pub(crate) fn offline(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let mut opt = Options {
        tops: Vec::new(),
        level: CheckLevel::Auto,
        fail: None,
        cache: None,
        out: None,
        limits: Limits::default(),
    };
    let mut names = Vec::new();
    let mut seen = BTreeSet::new();
    let mut flags = true;
    let mut outputs = paths::Outputs::default();
    let mut args = args.iter().map(String::as_str);
    let mut cap = DEFAULT_BYTES;
    while let Some(arg) = args.next() {
        if flags && arg == "--" {
            flags = false;
            continue;
        }
        if !flags || !arg.starts_with('-') {
            paths::file(arg)?;
            names.push(arg);
            continue;
        }
        let (k, v) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
        let k = match k {
            "-o" => "--out",
            "--overwrite" => "--force",
            other => other,
        };
        if !seen.insert(k) {
            return Err(Failure::usage(format!("duplicate {k}")));
        }
        if k == "--force" {
            if v.is_some() {
                return Err(Failure::usage(format!("{arg} takes no value")));
            }
            outputs.force = true;
            continue;
        }
        let v = v
            .or_else(|| args.next().filter(|v| !v.starts_with('-')))
            .filter(|v| !v.is_empty())
            .ok_or_else(|| Failure::usage(format!("missing value for {k}")))?;
        match k {
            "--top" => opt.tops.push(v.into()),
            "--check-level" => opt.level = level(v)?,
            "--fail-on" => opt.fail = Some(v.into()),
            "--cache-dir" => opt.cache = Some(v.into()),
            "--out" => opt.out = Some(v.into()),
            "--max-occurrences" => opt.limits.occurrences = number(v)?,
            "--max-check-work" => opt.limits.geometry.work = number(v)?,
            "--max-vertices" => opt.limits.geometry.vertices = number(v)?,
            "--max-memory" => {
                cap = number(v)?;
                opt.limits.geometry.scratch_bytes = cap;
                opt.limits.gds_bytes = cap;
                opt.limits.gds_records = effective_gds_records(opt.limits.gds_records, cap);
            }
            _ => return Err(Failure::usage(format!("unknown option {k}"))),
        }
    }
    let [gds, evidence] = names.as_slice() else {
        return Err(Failure::usage(ASSERT));
    };
    opt.validate()?;
    outputs.protect(gds)?;
    outputs.protect(evidence)?;
    opt.preflight(&mut outputs)?;
    let g = paths::snapshot(gds, cap)?;
    let e = paths::snapshot(evidence, cap.saturating_sub(g.len() as u64))?;
    let root = opt.tops.first().map(String::as_str);
    match OfflineRequest::decode(&e, &g, root.unwrap_or_default(), opt.limits) {
        Ok(req) => {
            if opt.validate_roots(req.evidence()).is_ok() {
                opt.emit_connectivity_warnings(req.evidence(), sink)?;
            }
            opt.run_request(&req, outputs, sink)
        }
        Err(_) => {
            let result = laylark_check::check_offline(&e, &g, root, opt.level, opt.limits);
            opt.finish(result, outputs, sink)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_gds_records_scales_above_512_mib_and_preserves_default_below() {
        let default = Limits::default().gds_records;
        assert_eq!(default, 10_000_000);
        assert_eq!(effective_gds_records(default, 256 << 20), default);
        assert_eq!(effective_gds_records(default, 512 << 20), default);
        assert_eq!(effective_gds_records(default, (512 << 20) + 1), (512 << 20) / 16);
        assert_eq!(effective_gds_records(default, 1 << 30), (1 << 30) / 16);
        assert_eq!(effective_gds_records(default, 2 << 30), (2 << 30) / 16);
        assert_eq!(effective_gds_records(default, 4 << 30), (4 << 30) / 16);

        // Verify online Options::build scales gds_records deterministically from memory_bytes.
        let mut actions = Actions::default();
        actions.check = true;
        let mut rl = Object::new();
        rl.insert("memory_bytes".into(), Value::Integer((2u64 << 30).to_string()));
        let mut root = Object::new();
        root.insert("resource_limits".into(), Value::Object(rl));
        let built = match Options::build(&mut actions, &root) {
            Ok(v) => v,
            Err(_) => panic!("build checker options failed"),
        };
        assert_eq!(built.limits.gds_bytes, 2u64 << 30);
        assert_eq!(built.limits.gds_records, (2u64 << 30) / 16);
    }
}
