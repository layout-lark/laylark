use super::RunError;
use super::{Json, Observation, object};
use laylark_compare::{
    CompareError, ExitCode, RecordLimits, RecordScope, RecordStatus, compare_geometry,
    compare_record,
};
use laylark_diag::{Context, Diagnostic, Kind, Loc, RootId, VPath, Value};
use laylark_eval::{Config, EvalError, Event, evaluate_with_events};
use laylark_gds::{
    GdsError,
    reader::{Event as ReadEvent, Input, ReadLimits, Reader, Scope},
    record::RecordKind,
    writer::Writer,
};
use laylark_geom::{GeomContext, GeomLimits};
use laylark_host::Host;
use laylark_syntax::{Source, parse_v2, resolve};

/// Parse and resolve a single Laylark 0.2 module. Does not evaluate it.
pub fn frontend(name: &str, bytes: Vec<u8>) -> Result<Observation, String> {
    let path =
        VPath::new(RootId(0), &name.replace('\\', "/")).map_err(|_| "invalid module name")?;
    let file = parse_v2(Source::new(path, bytes.into()), &Default::default());
    let error = if let Some(error) = file.diagnostic {
        Some(error)
    } else {
        resolve(file.module().ok_or("missing parsed module")?, &Default::default()).err()
    };
    let Some(error) = error else { return Ok(Observation { exit: 0, report: object([]) }) };
    if error.kind == Kind::ResourceAbort {
        return Ok(Observation { exit: 2, report: diagnostic(&error) });
    }
    let Some(Loc::Text(loc)) = error.loc.as_ref() else {
        return Err(format!("unlocated diagnostic {}", error.code.as_str()));
    };
    Ok(Observation {
        exit: diagnostic_exit(error.kind),
        report: object([
            ("code", Json::String(error.code.as_str().into())),
            ("file", Json::String(loc.path.rel().into())),
            ("line", Json::Number(loc.start.line.to_string())),
            ("column", Json::Number(loc.start.col.to_string())),
        ]),
    })
}

fn diagnostic_exit(kind: Kind) -> u8 {
    if kind == Kind::ResourceAbort { 2 } else { 1 }
}

fn diagnostic(d: &Diagnostic) -> Json {
    let mut result = std::collections::BTreeMap::from([
        ("kind".into(), Json::String(d.kind.as_str().into())),
        ("code".into(), Json::String(d.code.as_str().into())),
    ]);
    if let Some(Loc::Text(loc)) = &d.loc {
        result.insert("file".into(), Json::String(loc.path.rel().into()));
        result.insert("line".into(), Json::Number(loc.start.line.to_string()));
        result.insert("column".into(), Json::Number(loc.start.col.to_string()));
    }
    if let Some(context) = &d.context {
        result.insert("context".into(), Json::String(context.kind_str().into()));
        if let Context::ModuleLoad(stack) | Context::EntryCall(stack) | Context::Generation(stack) =
            context
        {
            result.insert(
                "stack".into(),
                Json::Array(
                    stack.iter().map(|frame| Json::String(frame.name.replace('\\', "/"))).collect(),
                ),
            );
        }
    }
    for (key, value) in &d.extra {
        if key == "value"
            && let Value::Exact(x) = value
        {
            result.insert("value".into(), Json::String(x.text.clone()));
        }
    }
    Json::Object(result)
}

/// Cold module evaluation. Preserve the effect order even on a terminal diagnostic.
pub fn cold(host: &dyn Host, config: &Config) -> Result<Observation, RunError> {
    execute(host, config, None).map(|(obs, _)| obs)
}

/// Run one fresh layout request. No partial byte stream escapes a failed generation.
pub fn generate(
    host: &dyn Host,
    config: &Config,
    options: &laylark_eval::GenerateOptions,
) -> Result<(Observation, Option<Vec<u8>>), RunError> {
    execute(host, config, Some(options))
}

// A warning index is meaningful only with the slice supplied at that event.
// Project it immediately, including when evaluation later fails.
#[derive(Default)]
pub(super) struct Events {
    items: Vec<Json>,
    invalid: Option<usize>,
}

impl Events {
    pub(super) fn observe(&mut self, event: &Event, warnings: &[Diagnostic]) {
        self.items.push(match event {
            Event::Print(message) => object([("print", Json::String(message.clone()))]),
            Event::Warning(i) => {
                let Some(warning) = warnings.get(*i) else {
                    self.invalid = Some(*i);
                    return;
                };
                object([("warning", diagnostic(warning))])
            }
        });
    }

    pub(super) fn finish(
        self,
        outcome: Result<Option<Vec<u8>>, EvalError>,
    ) -> Result<(Observation, Option<Vec<u8>>), RunError> {
        if let Some(i) = self.invalid {
            return Err(RunError::Internal(format!("warning index {i} outside observer slice")));
        }
        finish(outcome, self.items)
    }
}

fn execute(
    host: &dyn Host,
    config: &Config,
    options: Option<&laylark_eval::GenerateOptions>,
) -> Result<(Observation, Option<Vec<u8>>), RunError> {
    let mut events = Events::default();
    let mut observe = |event: &Event, warnings: &[Diagnostic]| events.observe(event, warnings);
    let outcome = if let Some(options) = options {
        laylark_eval::generate_with_events(host, config, options, &mut |_| true, &mut observe)
            .map(|generated| Some(generated.gds))
    } else {
        evaluate_with_events(host, config, &mut |_| true, &mut observe).map(|_| None)
    };
    events.finish(outcome)
}

fn finish(
    outcome: Result<Option<Vec<u8>>, EvalError>,
    events: Vec<Json>,
) -> Result<(Observation, Option<Vec<u8>>), RunError> {
    let mut bytes = None;
    let mut fields = std::collections::BTreeMap::from([("events".into(), Json::Array(events))]);
    let exit = match outcome {
        Ok(output) => {
            bytes = output;
            0
        }
        Err(EvalError::Diagnostic(d)) => {
            fields.insert("diagnostic".into(), diagnostic(&d));
            diagnostic_exit(d.kind)
        }
        Err(EvalError::NotImplemented(reason)) => {
            fields.insert("unsupported".into(), Json::String(reason.into()));
            3
        }
        Err(EvalError::Host(error)) => return Err(RunError::Host(error)),
        Err(error) => return Err(RunError::Internal(format!("{error:?}"))),
    };
    Ok((Observation { exit, report: Json::Object(fields) }, bytes))
}

#[derive(Debug)]
pub struct GdsFailure {
    pub exit: ExitCode,
    pub detail: String,
}

impl From<CompareError> for GdsFailure {
    fn from(error: CompareError) -> Self {
        Self { exit: error.exit_code(), detail: error.to_string() }
    }
}

impl From<GdsError> for GdsFailure {
    fn from(error: GdsError) -> Self {
        let exit = match error {
            GdsError::Limit { .. } => ExitCode::ResourceAbort,
            GdsError::NotImplemented => ExitCode::NotImplemented,
            GdsError::Io { .. } => ExitCode::UsageOrHost,
            _ => ExitCode::Invalid,
        };
        Self { exit, detail: format!("GDS: {error:?}") }
    }
}

// Spec 10.2.4 ignores valid timestamps. Each half independently accepts the
// frozen oracle's zero sentinel or a Gregorian date with years since 1900
// (W15's 100,1,1,0,0,0 is 2000-01-01). W04 checks wire width and type.
fn valid_stamp(bytes: &[u8]) -> bool {
    let [year, month, day, hour, minute, second] =
        std::array::from_fn(|i| i16::from_be_bytes([bytes[2 * i], bytes[2 * i + 1]]));
    if bytes.iter().all(|&b| b == 0) {
        return true;
    }
    let y = i32::from(year) + 1900;
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    year >= 0
        && (1..=days).contains(&day)
        && (0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..60).contains(&second)
}

fn validate(bytes: &[u8], mut copy: Option<&mut Writer<Vec<u8>>>) -> Result<(), GdsFailure> {
    let mut reader = Reader::new(Input::Slice(bytes), Scope::Library, limits().read);
    while let Some(event) = reader.next_event()? {
        match event {
            ReadEvent::Record { record, .. } => {
                if matches!(
                    record.kind(),
                    Some(RecordKind::BeginLibrary | RecordKind::BeginStructure)
                ) && !record.payload().chunks_exact(12).all(valid_stamp)
                {
                    return Err(GdsFailure {
                        exit: ExitCode::Invalid,
                        detail: format!("invalid timestamp at byte {}", record.offset()),
                    });
                }
                if let Some(w) = copy.as_deref_mut() {
                    w.copy_record(record)?;
                }
            }
            ReadEvent::Padding { bytes, .. } => {
                if let Some(w) = copy.as_deref_mut() {
                    w.write_padding(bytes)?;
                }
            }
            _ => {
                return Err(GdsFailure {
                    exit: ExitCode::NotImplemented,
                    detail: "unknown GDS reader event".into(),
                });
            }
        }
    }
    Ok(())
}

/// Spec 19.2. Compare structure names and raw UNITS without unit conversion.
/// Report geometry and record results separately. Invalid files are harness errors.
pub fn gds(left: &[u8], right: &[u8], scope: RecordScope) -> Result<Json, GdsFailure> {
    validate(left, None)?;
    validate(right, None)?;
    let limits = limits();
    let geometry = compare_geometry(
        Input::Slice(left),
        Input::Slice(right),
        None,
        limits,
        &mut GeomContext::new(GeomLimits::default()),
    )?;
    let record = compare_record(Input::Slice(left), Input::Slice(right), scope, None, limits)?;
    Ok(object([
        ("geometry", Json::Bool(geometry.is_equivalent())),
        ("record", Json::Bool(record.status() == RecordStatus::Equivalent)),
    ]))
}

pub(super) fn limits() -> RecordLimits {
    RecordLimits {
        read: ReadLimits {
            max_bytes: 64 << 20,
            max_records: 1_000_000,
            max_structures: 10_000,
            max_record_bytes: 65_534,
            max_reference_depth: 128,
        },
        max_model_bytes: 128 << 20,
    }
}

/// Validate the original records before ignoring timestamp values (10.2.4, 19.2).
/// The independent suite reference only specifies geometry, not the library header.
pub(super) fn verify_layout(bytes: &[u8], reference: Option<&[u8]>) -> Result<(), GdsFailure> {
    let mut writer = Writer::new(Vec::new());
    validate(bytes, Some(&mut writer))?;
    if let Some(expected) = reference {
        validate(expected, None)?;
    }
    let rewritten = writer.finish()?;
    let report = compare_record(
        Input::Slice(bytes),
        Input::Slice(&rewritten),
        RecordScope::Library,
        None,
        limits(),
    )?;
    if report.status() != RecordStatus::Equivalent {
        return Err(GdsFailure {
            exit: ExitCode::VerificationFailed,
            detail: "record round trip differs".into(),
        });
    }
    if let Some(expected) = reference {
        let report = compare_geometry(
            Input::Slice(expected),
            Input::Slice(bytes),
            None,
            limits(),
            &mut GeomContext::new(GeomLimits::default()),
        )?;
        if !report.is_equivalent() {
            let mut details = String::new();
            report.write_json(&mut details).map_err(|e| GdsFailure {
                exit: ExitCode::UsageOrHost,
                detail: format!("comparison report: {e:?}"),
            })?;
            return Err(GdsFailure { exit: ExitCode::VerificationFailed, detail: details });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_compare::Side;

    #[test]
    fn missing_warning_in_callback_slice_is_an_internal_error() {
        let mut events = Events::default();
        events.observe(&Event::Warning(0), &[]);
        assert!(matches!(events.finish(Ok(None)), Err(RunError::Internal(_))));
    }

    #[test]
    fn comparison_categories_survive_the_adapter() {
        let limit = CompareError::ModelLimit { side: Side::Left, offset: 0, limit: 1 };
        assert_eq!(GdsFailure::from(limit).exit, ExitCode::ResourceAbort);
        let pending = CompareError::Input { side: Side::Right, source: GdsError::NotImplemented };
        assert_eq!(GdsFailure::from(pending).exit, ExitCode::NotImplemented);
    }

    // Spec 10.2.4 and 19.2: check both halves of both record types before
    // comparing either input. Zero is a sentinel only for a whole half.
    #[test]
    fn calendar_checks_precede_equivalence() {
        let bytes = crate::reference::encode(&[Json::String("structures top".into())]).unwrap();
        let mut offset = 0;
        let mut headers = 0;
        while offset < bytes.len() {
            let len = usize::from(u16::from_be_bytes([bytes[offset], bytes[offset + 1]]));
            if matches!(bytes[offset + 2], 1 | 5) {
                headers += 1;
                for start in [offset + 4, offset + 16] {
                    for (valid, stamp) in [
                        (true, [0_i16; 6]),
                        (true, [100, 2, 29, 23, 59, 59]),
                        (true, [124, 2, 29, 0, 0, 0]),
                        (true, [0, 1, 1, 0, 0, 0]),
                        (false, [0, 2, 29, 0, 0, 0]),
                        (false, [200, 2, 29, 0, 0, 0]),
                        (false, [-1, 1, 1, 0, 0, 0]),
                        (false, [124, 13, 1, 0, 0, 0]),
                        (false, [124, 2, 30, 0, 0, 0]),
                        (false, [124, 4, 31, 0, 0, 0]),
                        (false, [124, 1, 1, 24, 0, 0]),
                        (false, [124, 1, 1, 0, 60, 0]),
                        (false, [124, 1, 1, 0, 0, -1]),
                        (false, [0, 0, 0, 0, 0, 1]),
                    ] {
                        let mut changed = bytes.clone();
                        for (pair, value) in
                            changed[start..start + 12].chunks_exact_mut(2).zip(stamp)
                        {
                            pair.copy_from_slice(&value.to_be_bytes());
                        }
                        for (a, b) in [(&bytes, &changed), (&changed, &bytes)] {
                            if valid {
                                let report = gds(a, b, RecordScope::Library).unwrap();
                                assert_eq!(
                                    report,
                                    object([
                                        ("record", Json::Bool(true)),
                                        ("geometry", Json::Bool(true))
                                    ])
                                );
                                verify_layout(a, Some(b)).unwrap();
                            } else {
                                assert_eq!(
                                    gds(a, b, RecordScope::Library).unwrap_err().exit,
                                    ExitCode::Invalid
                                );
                                assert_eq!(
                                    verify_layout(a, Some(b)).unwrap_err().exit,
                                    ExitCode::Invalid
                                );
                            }
                        }
                    }
                }
            }
            offset += len;
        }
        assert_eq!(headers, 2);
    }
}
