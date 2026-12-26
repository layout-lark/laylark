//! Preflight failure or resource termination is reported outside the exhausted evaluator.
//! Only report metadata may be built here. Never re-enter a binding provider.
use super::*;

/// An unsuccessful check. Invalid evidence and resource failures can carry an incomplete E.4 document.
#[derive(Debug)]
pub struct CheckFailure {
    pub error: Error,
    pub report: Option<CheckReport>,
}

pub type CheckResult = std::result::Result<CheckReport, CheckFailure>;

impl From<Error> for CheckFailure {
    fn from(error: Error) -> Self {
        Self { error, report: None }
    }
}

#[derive(Default)]
pub(super) struct Progress {
    pub trace: Option<Trace>,
    pub cell: Option<usize>,
    pub counts: Option<(u64, u64)>,
}

struct Note<'a> {
    code: &'a str,
    message: &'a str,
    loc: Option<&'a Value>,
    extra: Option<Value>,
}

impl Progress {
    fn incomplete(
        &self,
        c: &mut GeomContext,
        f: Option<&Object>,
        level: CheckLevel,
        note: Note<'_>,
    ) -> Result<Value> {
        let missing = Value::Null;
        let loc = note
            .loc
            .or_else(|| {
                self.cell
                    .and_then(|id| f?.get("generations")?.as_array()?.get(id)?.get("source_loc"))
            })
            .unwrap_or(&missing);
        let count = || match self.counts {
            Some((n, _)) => Ok(int(n)),
            None => vstr("unknown"),
        };
        let skipped = match (level, self.counts) {
            (CheckLevel::Full, _) => int(0),
            (_, Some((_, n))) => int(n),
            _ => vstr("unknown")?,
        };
        let mut diagnostic = object([
            ("code", vstr(note.code)?),
            ("message", vstr(note.message)?),
            ("loc", copy_value(c, loc)?),
        ])?;
        if let Some(extra) = note.extra {
            set(&mut diagnostic, "extra", extra)?;
        }
        let mut summary = object([
            ("check_level", level_value(level)?),
            ("abort_location", copy_value(c, loc)?),
            ("expected_instances", count()?),
            ("unvisited_instances", count()?),
            ("completed_instances", int(0)),
            ("skipped_subcell_assertions", skipped),
            ("state_counts", summary::states([0; 4])?),
        ])?;
        if note.code == "invalid_evidence" {
            set(&mut summary, "unexecuted_statements", vstr("unknown")?)?;
        }
        let mut top = object([
            ("completed", Value::Bool(false)),
            ("diagnostics", list([diagnostic])?),
            ("summary", summary),
            ("instances", list([])?),
            ("by_statement", list([])?),
            ("waivers", list([])?),
            ("unused_waivers", list([])?),
        ])?;
        if level == CheckLevel::Auto && self.trace.is_none() {
            set(
                &mut top,
                "auto_expansion_summary",
                object([
                    ("expanded_generations", int(0)),
                    ("truncated_placements", int(0)),
                    ("max_expanded_depth", int(0)),
                    ("decisions", list([])?),
                ])?,
            )?;
        }
        Ok(top)
    }

    pub(super) fn finish(
        self,
        job: &Job<'_>,
        failure: &Error,
        mut tops: Vec<Value>,
        pending: &[Value],
    ) -> Result<CheckReport> {
        let (kind, inv_msg, limit) = match failure {
            Invalid(msg) => ("invalid_evidence", *msg, None),
            Error::Limit(lim) => ("resource_abort", "", Some(lim)),
            _ => return Err(Invalid("not a reportable failure")),
        };
        // One logical unit per 256 bytes of available scratch, including
        // metadata keys, scalar bytes and container slots (copy_value).
        // Reserve fixed overhead before building each document and top.
        let mut c = GeomContext::new(GeomLimits {
            work: job.req.limits.geometry.scratch_bytes / 256,
            ..Default::default()
        });
        c.work(64)?;
        let mut decisions = Vec::new();
        if job.level == CheckLevel::Auto {
            // Rebuild from committed roots to avoid double-counting a partial merge.
            for t in &tops {
                c.work(1)?;
                for d in arr(field(field(t, "auto_expansion_summary")?, "decisions")?)? {
                    let v = copy_value(&mut c, d)?;
                    summary::merge(&mut c, &mut decisions, v)?;
                }
            }
        }
        let default_progress = Progress::default();
        let mut first_selected = true;
        for row in pending {
            c.work(1)?;
            let root_id = string(field(row, "logical_root_id")?)?;
            if !job.roots.contains(root_id) {
                continue;
            }
            let is_primary = std::mem::replace(&mut first_selected, false);
            c.work(256)?;
            let rendered;
            let (progress, message, loc_override, extra) = match limit {
                None => {
                    c.work(inv_msg.len() as u64)?;
                    (&default_progress, inv_msg, None, None)
                }
                Some(lim) if is_primary => {
                    rendered = precharged_report_message(&mut c, lim, root_id)?;
                    let extra = precharged_limit_extra(&mut c, lim, root_id)?;
                    (&self, rendered.as_str(), lim.loc(), Some(extra))
                }
                Some(lim) => {
                    let msg = "not visited after resource abort";
                    c.work(msg.len() as u64)?;
                    let mut fields = Object::new();
                    insert_str(&mut c, &mut fields, "resource", lim.resource(), true)?;
                    (&default_progress, msg, None, Some(Value::Object(fields)))
                }
            };
            let mut t = progress.incomplete(
                &mut c,
                Some(job.req.evidence.fields()),
                job.level,
                Note { code: kind, message, loc: loc_override, extra },
            )?;
            if job.level == CheckLevel::Auto
                && let Some(trace) = &progress.trace
            {
                let actual = summary::expansion(&mut c, trace, job.generations()?, &mut decisions)?;
                set(&mut t, "auto_expansion_summary", actual)?;
            }
            set(&mut t, "check_top", job.top(&mut c, row)?)?;
            set(&mut t, "inputs_md5", job.inputs(&mut c)?)?;
            push(&mut tops, t)?;
        }
        // I-05 measures the entire canonical document, including escaping,
        // the final LF and all completed roots, without encoding a second copy.
        let mut limits = laylark_evidence::Limits::default();
        limits.max_bytes =
            index(job.req.limits.geometry.scratch_bytes.min(limits.max_bytes as u64))?;
        document(job.level, false, tops, decisions, limits)
    }
}

/// Without a valid E.3 header there is no trusted top identity or input list.
pub(super) fn undecodable(level: CheckLevel, limits: Limits, message: &str) -> Result<CheckReport> {
    let mut c = GeomContext::new(GeomLimits {
        work: limits.geometry.scratch_bytes / 256,
        ..Default::default()
    });
    c.work(320)?;
    c.work(message.len() as u64)?;
    let mut top = Progress::default().incomplete(
        &mut c,
        None,
        level,
        Note { code: "invalid_evidence", message, loc: None, extra: None },
    )?;
    set(&mut top, "check_top", Value::Null)?;
    set(&mut top, "inputs_md5", Value::Null)?;
    let mut bounds = laylark_evidence::Limits::default();
    bounds.max_bytes = index(limits.geometry.scratch_bytes.min(bounds.max_bytes as u64))?;
    document(level, false, vec![top], Vec::new(), bounds)
}

struct ByteCount(usize);

impl std::fmt::Write for ByteCount {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0 = self.0.saturating_add(s.len());
        Ok(())
    }
}

fn decimal_len(mut n: u128) -> u64 {
    let mut len = 1;
    while n >= 10 {
        n /= 10;
        len += 1;
    }
    len
}

fn precharged_report_message(
    c: &mut GeomContext,
    lim: &LimitError,
    default_root: &str,
) -> Result<String> {
    let mut count = ByteCount(0);
    let _ = lim.write_report_message(default_root, &mut count);
    c.work(count.0 as u64)?;
    let mut out = String::new();
    out.try_reserve_exact(count.0).map_err(|_| Error::limit("limit:report-memory"))?;
    let _ = lim.write_report_message(default_root, &mut out);
    Ok(out)
}

fn insert_str(
    c: &mut GeomContext,
    fields: &mut Object,
    key: &str,
    val: &str,
    charge_container: bool,
) -> Result<()> {
    c.work(u64::from(charge_container) + 1 + (key.len() + val.len()) as u64)?;
    fields.insert(text(key)?, vstr(val)?);
    Ok(())
}

fn insert_u128(c: &mut GeomContext, fields: &mut Object, key: &str, val: u128) -> Result<()> {
    let digits_len = decimal_len(val);
    c.work(1 + key.len() as u64 + digits_len)?;
    let mut digits = String::new();
    append(&mut digits, format_args!("{val}"))?;
    fields.insert(text(key)?, Value::Integer(digits));
    Ok(())
}

fn precharged_limit_extra(
    c: &mut GeomContext,
    lim: &LimitError,
    default_root: &str,
) -> Result<Value> {
    let mut fields = Object::new();
    insert_str(c, &mut fields, "resource", lim.resource(), true)?;
    if let Some(stage) = lim.stage() {
        insert_str(c, &mut fields, "stage", stage, false)?;
    }
    if let Some(req) = lim.requested() {
        insert_u128(c, &mut fields, "requested", req)?;
    }
    if let Some(cap) = lim.limit() {
        insert_u128(c, &mut fields, "limit", u128::from(cap))?;
    }
    if let Some(root) = lim.effective_root(default_root) {
        insert_str(c, &mut fields, "logical_root_id", root, false)?;
    }
    if let Some(cls) = lim.assertion_class() {
        insert_str(c, &mut fields, "assertion_class", cls, false)?;
    }
    if let Some(name) = lim.assertion_name() {
        insert_str(c, &mut fields, "assertion_name", name, false)?;
    }
    if let Some(path) = lim.instance_path() {
        insert_str(c, &mut fields, "instance_path", path, false)?;
    }
    Ok(Value::Object(fields))
}
