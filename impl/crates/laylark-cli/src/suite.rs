//! W07 owns discovery, execution and verdicts. Only completed suites get counts.
use crate::input::split_path;
use crate::output::{ExitCode, Failure, Reply, Sink, quote};
use laylark_conformance::{CaseResult, Role, RunError, Summary, Verdict, run_suite};
use laylark_host::{HostErrorKind, RootKind, VPath};
use laylark_host_fs::FsHost;

pub(crate) const HELP: &str = "Run a conformance suite
Usage: laylark conformance run SUITE --role interpreter|checker|full [--json]
SUITE is a directory or a JSON manifest. Unsupported cases are counted separately.";

fn parse(args: &[String]) -> Result<(&str, Role), Failure> {
    let mut args = args.iter().map(String::as_str);
    if args.next() != Some("run") {
        return Err(Failure::usage(HELP));
    }
    let mut role = None;
    let mut suite = None;
    let mut options = true;
    while let Some(arg) = args.next() {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if options && arg.starts_with('-') {
            let (key, value) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
            if key != "--role" {
                return Err(Failure::usage(format!("unknown option {key:?}")));
            }
            if role.is_some() {
                return Err(Failure::usage("duplicate --role"));
            }
            role = Some(match value.or_else(|| args.next()) {
                Some("interpreter") => Role::Interpreter,
                Some("checker") => Role::Checker,
                Some("full") => Role::Full,
                _ => return Err(Failure::usage(HELP)),
            });
        } else if suite.replace(arg).is_some() {
            return Err(Failure::usage(HELP));
        }
    }
    Ok((suite.ok_or_else(|| Failure::usage(HELP))?, role.ok_or_else(|| Failure::usage(HELP))?))
}

fn emit(sink: &mut Sink<'_>, case: &CaseResult) -> Result<(), RunError> {
    let verdict = match case.verdict {
        Verdict::Pass => "pass",
        Verdict::Fail => "fail",
        Verdict::Unsupported => "unsupported",
        Verdict::NotApplicable => "not_applicable",
    };
    let id = quote(&case.id);
    let mut details = String::new();
    if let Some(obs) = &case.observation {
        let encoded = obs.json().encode().map_err(|e| RunError::Internal(e.to_string()))?;
        if sink.json {
            details.push_str(&format!(r#","observation":{encoded}"#));
        } else {
            details.push_str(&format!(" observation={encoded}"));
        }
    }
    if let Some(reason) = &case.reason {
        if sink.json {
            details.push_str(&format!(r#","reason":{}"#, quote(reason)));
        } else {
            details.push_str(&format!(" reason={}", quote(reason)));
        }
    }
    sink.row(
        format_args!("{verdict} {id}{details}"),
        format_args!(r#""event":"case","id":{id},"verdict":"{verdict}"{details}"#),
    )
    .map_err(|e| RunError::Emit(e.to_string()))
}

fn summary(s: Summary, json: bool) -> Reply {
    let Summary { suite_version, features, passed, failed, unsupported, not_applicable } = s;
    let version = suite_version.as_deref().map_or_else(|| "null".into(), quote);
    let features = features.into_iter().map(quote).collect::<Vec<_>>().join(",");
    let (status, code) = if failed > 0 {
        ("failed", ExitCode::VerificationFailed)
    } else {
        ("completed", ExitCode::Success)
    };
    let line = if json {
        format!(
            r#"{{"type":"result","status":"{status}","suite_version":{version},"features":[{features}],"passed":{passed},"failed":{failed},"unsupported":{unsupported},"not_applicable":{not_applicable}}}"#
        )
    } else {
        format!(
            "{status}: suite_version={version} features=[{features}] passed={passed} failed={failed} unsupported={unsupported} not_applicable={not_applicable}"
        )
    };
    Reply { code, line }
}

pub(crate) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let (name, role) = parse(args)?;
    let (parent, leaf) = split_path(name)?;
    crate::publish::spelling(std::path::Path::new(name))?;
    let mut host = FsHost::default();
    let suite = match host.add_root(RootKind::Workspace, name) {
        Ok(root) => VPath::root_dir(root),
        Err(e) if e.kind == HostErrorKind::NotADirectory && leaf.ends_with(".json") => {
            let root = host.add_root(RootKind::Workspace, parent).map_err(|e| {
                Failure::usage(format!("cannot grant suite directory: {:?}", e.kind))
            })?;
            VPath::new(root, leaf).map_err(|e| Failure::usage(e.to_string()))?
        }
        Err(e) => return Err(Failure::usage(format!("cannot open suite: {:?}", e.kind))),
    };
    run_suite(&host, &suite, role, &mut |case| emit(sink, case))
        .map(|s| summary(s, sink.json))
        .map_err(|e| {
            Failure::usage(match e {
                RunError::Host(e) => e.to_string(),
                RunError::Manifest(msg) => format!("invalid suite: {msg}"),
                RunError::Emit(msg) | RunError::Internal(msg) => msg,
            })
        })
}
