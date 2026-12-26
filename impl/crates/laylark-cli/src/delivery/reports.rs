//! E.4 presentation and comparison on schema-validated documents.
use super::*;
fn reply(bytes: Vec<u8>, code: ExitCode) -> Result<Reply, Failure> {
    let data = String::from_utf8(bytes).map_err(|_| Failure::usage("invalid report encoding"))?;
    let status = match code {
        ExitCode::Success => "ok",
        ExitCode::ResourceAbort => "resource_abort",
        ExitCode::UsageOrHost => "invalid_evidence",
        _ => "failed",
    };
    Ok(Reply {
        code,
        line: format!(
            r#"{{"type":"result","status":"{status}","exit_code":{},"report":{}}}"#,
            code as u8,
            data.trim_end()
        ),
    })
}
pub(super) fn checked(doc: &CheckReport, code: ExitCode, json: bool) -> Result<Reply, Failure> {
    if json {
        return reply(doc.encode(), code);
    }
    Ok(Reply { code, line: laylark_check::report(doc).map_err(checker::error)? })
}
enum Report {
    Evaluation(EvalReport),
    Check(CheckReport),
}
impl Report {
    fn read(name: &str) -> Result<Self, Failure> {
        let data = paths::snapshot(name, DEFAULT_BYTES)?;
        if let Ok(d) = CheckReport::decode(&data, Default::default()) {
            return Ok(Self::Check(d));
        }
        EvalReport::decode(&data, Default::default()).map(Self::Evaluation).map_err(|e| match e {
            laylark_evidence::SchemaError::Limit => {
                Failure::new(ExitCode::ResourceAbort, "report limit")
            }
            _ => Failure::usage("expected E.4 check or evaluation report"),
        })
    }
    fn show(self, json: bool) -> Result<Reply, Failure> {
        match self {
            Self::Check(d) => checked(&d, ExitCode::Success, json),
            Self::Evaluation(d) if json => reply(d.encode(), ExitCode::Success),
            Self::Evaluation(d) => {
                let mut line =
                    format!("Evaluation: {}", text(d.fields(), "status").unwrap_or("unknown"));
                for (k, v) in d.fields() {
                    line.push_str(&format!("\n{k}: {v:?}"));
                }
                Ok(Reply { code: ExitCode::Success, line })
            }
        }
    }
    fn fields(self) -> Object {
        match self {
            Self::Evaluation(d) => d.into_fields(),
            Self::Check(d) => {
                let mut f = d.into_fields();
                f.remove("disclaimer");
                if let Some(Value::Array(tops)) = f.get_mut("tops") {
                    for t in tops {
                        if let Value::Object(o) = t {
                            diff::normalize_top(o);
                        }
                    }
                }
                f
            }
        }
    }
}
pub(crate) fn report(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let mut operands = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if options && arg.starts_with('-') {
            return Err(Failure::usage(REPORT));
        }
        operands.push(arg.as_str());
    }
    match operands.as_slice() {
        ["show", name] => Report::read(name)?.show(sink.json),
        ["diff", a, b] => {
            paths::file(a)?;
            paths::file(b)?;
            let left = Report::read(a)?;
            let right = Report::read(b)?;
            if std::mem::discriminant(&left) != std::mem::discriminant(&right) {
                return Err(Failure::usage("different report types"));
            }
            let x = left.fields();
            let y = right.fields();
            let differences = diff::differences(&x, &y)?;
            let equal = differences.is_empty();
            let code = if equal { ExitCode::Success } else { ExitCode::VerificationFailed };
            let fields = differences.iter().map(|k| quote(k)).collect::<Vec<_>>().join(",");
            let line = if sink.json {
                format!(r#"{{"type":"result","equal":{equal},"differences":[{fields}]}}"#)
            } else if equal {
                "Reports match".into()
            } else {
                format!("Reports differ in {fields}")
            };
            Ok(Reply { code, line })
        }
        _ => Err(Failure::usage(REPORT)),
    }
}
