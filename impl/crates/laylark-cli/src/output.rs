//! The command boundary owns both streams and the one terminal result.

use laylark_diag::{Diagnostic, render};
use std::io::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ExitCode {
    Success = 0,
    Invalid = 1,
    ResourceAbort = 2,
    NotImplemented = 3,
    UsageOrHost = 4,
    VerificationFailed = 5,
    Interrupted = 130,
}

pub(crate) struct Reply {
    pub(crate) code: ExitCode,
    pub(crate) line: String,
}

impl Reply {
    pub(crate) fn info(key: &str, text: String, json: bool) -> Self {
        let line = if json {
            let mut out = format!(r#"{{"type":"result","status":"ok","{key}":"#);
            render::string(&mut out, &text);
            out.push('}');
            out
        } else {
            text
        };
        Self { code: ExitCode::Success, line }
    }
}

pub(crate) struct Failure {
    code: ExitCode,
    status: &'static str,
    message: String,
    diagnostic: Option<String>,
}

impl Failure {
    pub(crate) fn new(code: ExitCode, message: impl Into<String>) -> Self {
        let status = match code {
            ExitCode::ResourceAbort => "resource_abort",
            ExitCode::NotImplemented => "not_implemented",
            ExitCode::Interrupted => "cancelled",
            _ => "error",
        };
        Self { code, status, message: message.into(), diagnostic: None }
    }

    pub(crate) fn invalid_evidence(reason: &str) -> Self {
        Self { status: "invalid_evidence", ..Self::usage(format!("invalid_evidence: {reason}")) }
    }

    pub(crate) fn check_diagnostic(message: String, diagnostic: &laylark_evidence::Value) -> Self {
        Self {
            diagnostic: Some(format!("{diagnostic:?}")),
            ..Self::new(ExitCode::Invalid, message)
        }
    }

    pub(crate) fn is_limit(&self) -> bool {
        self.code == ExitCode::ResourceAbort
    }
    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self::new(ExitCode::UsageOrHost, message)
    }

    pub(crate) fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ExitCode::NotImplemented, message)
    }

    pub(crate) fn diagnostic(code: ExitCode, d: &Diagnostic, files: &dyn render::Sources) -> Self {
        Self {
            diagnostic: Some(render::to_json(d, files)),
            ..Self::new(code, render::to_text(d, files).trim_end())
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::usage(error.to_string())
    }
}

/// Do not export the directory of a native absolute argument.
pub(crate) fn display_path(name: &str) -> &str {
    let path = std::path::Path::new(name);
    if path.is_absolute() {
        path.file_name().and_then(|s| s.to_str()).unwrap_or("[local]")
    } else {
        name
    }
}

pub(crate) fn quote(value: &str) -> String {
    let mut out = String::new();
    render::string(&mut out, value);
    out
}

pub(crate) struct Sink<'a> {
    pub(crate) json: bool,
    stdout: &'a mut dyn Write,
    stderr: &'a mut dyn Write,
    stdout_failed: bool,
    stderr_failed: bool,
}

impl<'a> Sink<'a> {
    pub(crate) fn new(json: bool, stdout: &'a mut dyn Write, stderr: &'a mut dyn Write) -> Self {
        Self { json, stdout, stderr, stdout_failed: false, stderr_failed: false }
    }

    fn line(&mut self, args: std::fmt::Arguments<'_>) -> io::Result<()> {
        if self.stdout_failed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        writeln!(self.stdout, "{args}").inspect_err(|_| self.stdout_failed = true)
    }

    pub(crate) fn progress(&mut self, message: &str) -> io::Result<()> {
        if self.json {
            self.line(format_args!(r#"{{"type":"progress","message":{}}}"#, quote(message)))
        } else {
            if self.stderr_failed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            writeln!(self.stderr, "{message}").inspect_err(|_| self.stderr_failed = true)
        }
    }

    // Rows are command data in human mode. In JSON mode each row records
    // progress, and only the terminal result certifies a complete stream.
    pub(crate) fn row(
        &mut self,
        human: impl std::fmt::Display,
        fields: impl std::fmt::Display,
    ) -> io::Result<()> {
        if self.json {
            self.line(format_args!(r#"{{"type":"progress",{fields}}}"#))
        } else {
            self.line(format_args!("{human}"))
        }
    }

    pub(crate) fn artifact(&mut self, path: &str, md5: [u8; 16]) -> io::Result<()> {
        let path = display_path(path);
        let digest = md5.map(|b| format!("{b:02x}")).concat();
        if self.json {
            self.line(format_args!(
                r#"{{"type":"artifact","path":{},"md5":"{digest}"}}"#,
                quote(path)
            ))
        } else {
            self.line(format_args!("{path} {digest}"))
        }
    }

    pub(crate) fn diag(&mut self, err: &Failure) -> io::Result<()> {
        // A closed diagnostic stream must not suppress machine output.
        self.stderr_failed =
            self.stderr_failed || writeln!(self.stderr, "laylark: {}", err.message).is_err();
        if self.json {
            if let Some(d) = &err.diagnostic {
                self.line(format_args!(r#"{{"type":"diag","diagnostic":{d}}}"#))?;
            } else {
                self.line(format_args!(
                    r#"{{"type":"diag","kind":"{}","message":{}}}"#,
                    err.status,
                    quote(&err.message)
                ))?;
            }
        }
        Ok(())
    }

    pub(crate) fn count(&self, key: &str, count: u64) -> Reply {
        let line = if self.json {
            format!(r#"{{"type":"result","status":"ok","{key}":{count}}}"#)
        } else {
            String::new()
        };
        Reply { code: ExitCode::Success, line }
    }

    pub(crate) fn finish(&mut self, result: Result<Reply, Failure>) -> io::Result<ExitCode> {
        if self.stdout_failed {
            return Ok(ExitCode::UsageOrHost);
        }
        let result = if self.stderr_failed && result.is_ok() {
            Err(Failure::usage("cannot write diagnostics"))
        } else {
            result
        };
        let code = match result {
            Ok(reply) => {
                if !reply.line.is_empty() {
                    self.line(format_args!("{}", reply.line))?;
                }
                reply.code
            }
            Err(mut err) => {
                self.diag(&err)?;
                if self.stderr_failed {
                    err.code = ExitCode::UsageOrHost;
                }
                if self.json {
                    self.line(format_args!(
                        r#"{{"type":"result","status":"{}","exit_code":{}}}"#,
                        err.status, err.code as u8
                    ))?;
                }
                err.code
            }
        };
        self.stdout.flush().inspect_err(|_| self.stdout_failed = true)?;
        Ok(code)
    }
}

#[test]
fn progress_failure_stops_all_stderr_writes() {
    #[derive(Default)]
    struct Closed(usize);
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.0 += 1;
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut err = Closed::default();
    let mut out = Vec::new();
    let mut sink = Sink::new(false, &mut out, &mut err);
    let failure = sink.progress("first").unwrap_err();
    assert!(sink.progress("second").is_err());
    assert_eq!(sink.finish(Err(failure.into())).unwrap(), ExitCode::UsageOrHost);
    assert_eq!(err.0, 1);
}

#[test]
fn successful_reply_after_stderr_failure_exits_four() {
    let mut out = Vec::new();
    let mut closed = &mut [][..];
    let mut sink = Sink::new(true, &mut out, &mut closed);
    sink.diag(&Failure::usage("notice")).unwrap();
    assert_eq!(sink.finish(Ok(sink.count("files", 1))).unwrap(), ExitCode::UsageOrHost);
    assert!(String::from_utf8(out).unwrap().ends_with("\"exit_code\":4}\n"));
}

#[test]
fn stream_order_and_empty_human_result() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut sink = Sink::new(false, &mut out, &mut err);
    sink.progress("working").unwrap();
    sink.finish(Ok(sink.count("records", 0))).unwrap();
    assert!(out.is_empty());
    assert_eq!(err, b"working\n");
    let mut sink = Sink::new(true, &mut out, &mut err);
    sink.row("item", r#""step":1"#).unwrap();
    sink.diag(&Failure::usage("a\nb")).unwrap();
    sink.artifact("a\"b", [0xab; 16]).unwrap();
    sink.finish(Ok(sink.count("records", 1))).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].contains("progress"));
    assert!(lines[1].contains("a\\nb"));
    assert!(lines[2].contains(r#""path":"a\"b","md5":"abababababababababababababababab""#));
    assert!(lines[3].contains("result"));
}

#[test]
fn never_retry_after_partial_stdout_failure() {
    #[derive(Default)]
    struct Broken(usize);
    impl Write for Broken {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += 1;
            match self.0 {
                1 => Ok(bytes.len().min(1)),
                2 => Err(io::ErrorKind::BrokenPipe.into()),
                _ => panic!("retried stdout"),
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            panic!("flushed poisoned stdout")
        }
    }
    for json in [false, true] {
        let mut out = Broken::default();
        let mut err = Vec::new();
        let mut sink = Sink::new(json, &mut out, &mut err);
        let failure = sink.row("case", "fields").unwrap_err();
        assert!(sink.artifact("file", [0; 16]).is_err());
        assert_eq!(sink.finish(Err(failure.into())).unwrap(), ExitCode::UsageOrHost);
        assert_eq!(out.0, 2);
    }
}

#[test]
fn broken_stderr_preserves_json_diagnostic_and_terminal_result() {
    let mut out = Vec::new();
    let mut closed = &mut [][..];
    let mut sink = Sink::new(true, &mut out, &mut closed);
    sink.row("case", r#""event":"case""#).unwrap();
    let code = sink.finish(Err(Failure::usage("bad manifest"))).unwrap();
    assert_eq!(code, ExitCode::UsageOrHost);
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[1].starts_with(r#"{"type":"diag","#));
    assert_eq!(lines[2], r#"{"type":"result","status":"error","exit_code":4}"#);
}
