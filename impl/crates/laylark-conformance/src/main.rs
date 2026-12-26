//! Host adapter for tools/difftest. A successful invocation emits one JSON value.
#![forbid(unsafe_code)]
use laylark_compare::RecordScope;
use laylark_conformance::{Json, cold, frontend, gds, generate, select, summarize};
use laylark_diag::VPath;
use laylark_eval::Config;
use laylark_host::{MemHost, RootKind};
use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

fn input() -> Result<Json, String> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).map_err(|e| e.to_string())?;
    Json::parse(&input).map_err(|_| "invalid JSON input".into())
}

struct Failure(u8, String);

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self(1, message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self(1, message.into())
    }
}

impl From<laylark_conformance::GdsFailure> for Failure {
    fn from(error: laylark_conformance::GdsFailure) -> Self {
        Self(error.exit as u8, error.detail)
    }
}

fn inputs(entry: &str) -> Result<(MemHost, VPath), Failure> {
    let Json::Object(files) = input()? else { return Err("expected module map".into()) };
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "workspace");
    let path = |name: &str| {
        VPath::new(root, &name.replace('\\', "/")).map_err(|_| format!("invalid path {name}"))
    };
    for (name, value) in files {
        let Json::String(text) = value else { return Err("expected source text".into()) };
        host.insert_file(&path(&name)?, text).map_err(|e| format!("{e:?}"))?;
    }
    Ok((host, path(entry)?))
}

fn module(entry: &str, reference: Option<&[u8]>) -> Result<Json, Failure> {
    let (host, path) = inputs(entry)?;
    let config = Config::new(path);
    if let Some(expected) = reference {
        let (mut obs, bytes) =
            generate(&host, &config, &Default::default()).map_err(|e| format!("{e:?}"))?;
        if let Some(bytes) = bytes
            && let Json::Object(report) = &mut obs.report
        {
            report.insert("gds".into(), gds(expected, &bytes, RecordScope::Library)?);
        }
        return Ok(obs.json());
    }
    Ok(cold(&host, &config).map_err(|e| format!("{e:?}"))?.json())
}

fn run(args: &[String]) -> Result<Json, Failure> {
    let read = |path: &String| fs::read(path).map_err(|e| format!("{path}: {e}"));
    match args {
        [cmd, path, prefix] if cmd == "select" => {
            let text = String::from_utf8(read(path)?).map_err(|_| "invalid UTF-8 manifest")?;
            Ok(Json::Array(select(&text, prefix)?))
        }
        [cmd] if cmd == "compare" => Ok(summarize(&input()?)?),
        [cmd, entry] if cmd == "module" => module(entry, None),
        [cmd, path] if cmd == "check" => {
            let (host, config) = inputs(path)?;
            Ok(laylark_conformance::check_config(&host, &config)?)
        }
        [cmd, entry, reference] if cmd == "generate" => module(entry, Some(&read(reference)?)),
        [cmd, name, path] if cmd == "frontend" => Ok(frontend(name, read(path)?)?.json()),
        [cmd, left, right] if cmd == "gds" => {
            Ok(gds(&read(left)?, &read(right)?, RecordScope::Library)?)
        }
        _ => Err(concat!(
            "expected select MANIFEST PREFIX | frontend NAME SOURCE | check CONFIG < FILES | ",
            "gds LEFT RIGHT | compare < BATCH | module ENTRY < FILES | generate ENTRY REF < FILES"
        )
        .into()),
    }
}

fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>())
        .and_then(|v| v.encode().map_err(|_| "cannot encode result".into()))
    {
        Ok(s) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Err(Failure(code, message)) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}
