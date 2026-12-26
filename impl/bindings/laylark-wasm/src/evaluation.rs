//! Snapshot ownership is local to one ABI session. Publish only after the
//! evaluator and the sidecar reader have both accepted the new recording.
use super::*;
use buffers::Input;
use laylark_diag::Diagnostic;
use laylark_eval::{self as eval, Config, GenerateOptions, Recording};
use laylark_host::{MemHost, RootKind, VPath};
use laylark_raster::{Budget, engine::Engine};
use laylark_view::{
    budget::{Class, Lease},
    session::control,
};
use request::{field, hash, op, small};
use std::borrow::Cow;

mod diagnostics;
mod documents;
pub(crate) mod duplicate;
mod inventory;
mod workspace;
use documents::{artifact, check, describe, load_result};
use workspace::Source;

pub(crate) struct Snapshot<'a> {
    source: Source<'a>,
    record: Recording,
    _held: Lease<'a>,
}

impl Snapshot<'_> {
    pub(crate) fn query_input(&self) -> queries::Input<'_> {
        queries::Input {
            record: &self.record,
            host: &self.source.host,
            config: &self.source.config,
            options: &self.source.options,
        }
    }
}

enum Problem {
    Diagnostic(Box<Diagnostic>),
    Binding(Failure),
    Rendered(String),
}
impl From<Failure> for Problem {
    fn from(e: Failure) -> Self {
        Self::Binding(e)
    }
}
impl From<eval::EvalError> for Problem {
    fn from(e: eval::EvalError) -> Self {
        match e {
            eval::EvalError::Diagnostic(d) => Self::Diagnostic(d),
            eval::EvalError::NotImplemented(_) => Failure::Unsupported.into(),
            _ => Failure::Record.into(),
        }
    }
}
impl From<eval::ReplayError> for Problem {
    fn from(e: eval::ReplayError) -> Self {
        match e {
            eval::ReplayError::Mismatch => Failure::Stale.into(),
            eval::ReplayError::Evaluation(e) => e.into(),
        }
    }
}
impl From<laylark_record::RecordError> for Problem {
    fn from(_: laylark_record::RecordError) -> Self {
        Failure::Record.into()
    }
}
type Job<T> = std::result::Result<T, Problem>;
type Product<'s> = (&'static str, Cow<'s, [u8]>);
fn text(j: &Json) -> Result<&str> {
    if let Json::String(v) = j { Ok(v) } else { Err(Failure::Invalid) }
}
fn number(j: &Json, k: &str) -> Result<u64> {
    Ok(control::unsigned(field(j, k)?)?)
}

pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "load"
            | "record"
            | "replay"
            | "replay_interval"
            | "check"
            | "check_all"
            | "check_with"
            | "artifact"
    )
}

fn execute<'a, 's>(
    b: &'a Budget<'a>,
    engine: &mut Engine<'a>,
    saved: &'s mut Option<Snapshot<'a>>,
    j: &Json,
    data: Input,
    share: u64,
) -> Job<Product<'s>> {
    let name = op(j)?;
    if matches!(name, "load" | "record") {
        let session_limit = b.usage().limit;
        let source = Source::new(j, data, b, share)?;
        if name == "load" {
            let mut config = source.config;
            // I-10 inspects the target module only. Technology binding belongs to I-10a.
            if let Some(cell) = source.options.single_cell {
                config.entry_root = cell.root;
                config.entry_file = cell.file;
            }
            let host = workspace::LoadHost::new(&source.host, &mut config)?;
            let project = eval::load(&host, &config)
                .map_err(|e| diagnostics::error(e, &config, false, session_limit))?;
            return Ok(("load", load_result(&project, &config, &host, share)?.into()));
        }
        let mut sink = std::io::sink();
        let record = eval::record_to(&source.host, &source.config, &source.options, &mut sink)
            .map_err(|e| diagnostics::error(e, &source.config, true, session_limit))?;
        let out = describe(&record, &source.config, share)?;
        // Keep storage for the original run live across a verified rerun.
        let held = b.reserve(Class::Decoded, share).map_err(Failure::from)?;
        engine.invalidate(&[], Default::default()).map_err(Failure::from)?;
        *saved = Some(Snapshot { source, record, _held: held });
        return Ok(("record", out.into()));
    }
    let snapshot = saved.as_ref().ok_or(Failure::Stale)?;
    let Source { host, config, options, .. } = &snapshot.source;
    let previous = &snapshot.record;
    match name {
        "artifact" => artifact(snapshot, j, share),
        "check" | "check_all" | "check_with" => Ok(("check", check(snapshot, j, share)?.into())),
        "replay" | "replay_interval" => {
            snapshot.source.verify(j)?;
            if share < config.limits.memory_bytes {
                return Err(Failure::Reduce.into());
            }
            if name == "replay" {
                let verified = eval::replay(host, config, options, previous)?;
                return Ok(("replay", describe(&verified, config, share)?.into()));
            }
            let trace = eval::TraceRequest {
                node: small(field(j, "node")?)?,
                cold: number(j, "cold")?,
                elements: number(j, "start")?..number(j, "end")?,
                expected: laylark_record::prov::RerunIdentity {
                    segment: hash(field(j, "segment")?)?,
                    default_provenance: hash(field(j, "default_provenance")?)?,
                },
            };
            if trace.elements.is_empty() {
                return Err(Failure::Invalid.into());
            }
            let complete = eval::replay_interval(host, config, options, previous, trace)?;
            let out = complete.encode()?;
            if out.len() as u64 > share {
                return Err(Failure::Reduce.into());
            }
            Ok(("trace", out.into()))
        }
        _ => Err(Failure::Unsupported.into()),
    }
}

pub(crate) async fn dispatch<'a>(
    b: &'a Budget<'a>,
    engine: &mut Engine<'a>,
    saved: &mut Option<Snapshot<'a>>,
    j: Json,
    data: Input,
) -> Result<()> {
    let name = op(&j)?;
    if !matches!(name, "load" | "record") && data.len != 0 {
        return Err(Failure::Invalid);
    }
    if number(&j, "revision")? != engine.session().stamp().revision {
        return Err(Failure::Stale);
    }
    // A prior recording, synchronous work and publication can overlap.
    let session_limit = b.usage().limit;
    let is_eval_op = matches!(name, "load" | "record");
    let share = session_limit / 5;
    let revision = engine.session().stamp().revision;
    let reserve_eval = |res: laylark_raster::Result<Lease<'a>>| -> std::result::Result<Lease<'a>, Failure> {
        res.map_err(Failure::from)
    };
    if share == 0 {
        if is_eval_op {
            let text = diagnostics::memory_limit_json(share, session_limit);
            return port::product("diagnostic", revision, text.as_bytes()).await;
        }
        return Err(Failure::Reduce);
    }
    let _job = match reserve_eval(b.reserve(Class::Scratch, share)) {
        Ok(lease) => lease,
        Err(Failure::Reduce) if is_eval_op => {
            let text = diagnostics::memory_limit_json(share, session_limit);
            return port::product("diagnostic", revision, text.as_bytes()).await;
        }
        Err(e) => return Err(e),
    };
    let _output = match reserve_eval(b.reserve(Class::Transfer, share)) {
        Ok(lease) => lease,
        Err(Failure::Reduce) if is_eval_op => {
            let text = diagnostics::memory_limit_json(share, session_limit);
            return port::product("diagnostic", revision, text.as_bytes()).await;
        }
        Err(e) => return Err(e),
    };
    let result = execute(b, engine, saved, &j, data, share);
    drop(j);
    let (kind, bytes) = match result {
        Ok(p) => p,
        Err(Problem::Binding(Failure::Reduce)) if is_eval_op => (
            "diagnostic",
            Cow::Owned(diagnostics::memory_limit_json(share, session_limit).into_bytes()),
        ),
        Err(Problem::Binding(e)) => return Err(e),
        Err(Problem::Rendered(d)) => ("diagnostic", Cow::Owned(d.into_bytes())),
        Err(Problem::Diagnostic(d)) => (
            "diagnostic",
            Cow::Owned(
                laylark_diag::render::to_json(&d, &laylark_diag::render::PlainSources).into_bytes(),
            ),
        ),
    };
    let (kind, bytes) = if bytes.len() as u64 > share {
        if is_eval_op && kind != "diagnostic" {
            (
                "diagnostic",
                Cow::Owned(diagnostics::memory_limit_json(share, session_limit).into_bytes()),
            )
        } else {
            return Err(Failure::Reduce);
        }
    } else {
        (kind, bytes)
    };
    if bytes.len() as u64 > share && !is_eval_op {
        return Err(Failure::Reduce);
    }
    port::product(kind, engine.session().stamp().revision, &bytes).await
}
