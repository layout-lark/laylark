//! W18 works on immutable I-09 sources. All file inputs must format before publication.
use crate::input::{Files, source_limit, split_path};
use crate::output::{ExitCode, Failure, Reply, Sink, quote};
use crate::publish::{self, Staged};
use laylark_diag::{Diagnostic, Kind, Loc, OtherCode, RootId, VPath};
use laylark_fmt::{FormatError, FormatOptions, check_formatted, format_source};
use laylark_syntax::Source;
use std::{io::Read, path::Path};

pub(crate) const HELP: &str = "Format Laylark 0.2 sources
Usage: laylark fmt [--check | --write | --in-place] [--width N] FILE... [--json]
       laylark fmt --stdin [--check] [--width N] [--json]
Files default to --check (exit 5 if changes are needed). Stdin defaults to formatted output.";

fn failure(e: FormatError, path: &VPath, files: &Files) -> Failure {
    let d = match e {
        FormatError::Syntax(d) => *d,
        FormatError::InvalidTree => return Failure::usage(e.to_string()),
        _ => Diagnostic::resource_abort(
            OtherCode::new("limit:format").expect("static identifier"),
            e.to_string(),
        )
        .at(Loc::File(path.clone())),
    };
    Failure::diagnostic(
        if d.kind == Kind::ResourceAbort { ExitCode::ResourceAbort } else { ExitCode::Invalid },
        &d,
        files,
    )
}

pub(crate) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let mut opts = FormatOptions::default();
    let (mut stdin, mut check, mut write) = (false, false, false);
    let mut names = Vec::new();
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        if arg == "--" {
            names.extend(iter);
            break;
        }
        if !arg.starts_with('-') {
            names.push(arg);
            continue;
        }
        match arg {
            "--check" if !check => check = true,
            "--write" | "--in-place" if !write => write = true,
            "--stdin" if !stdin => stdin = true,
            _ if (arg == "--width" || arg.starts_with("--width=")) && opts.line_width.is_none() => {
                let value = arg.strip_prefix("--width=").or_else(|| iter.next());
                opts.line_width = Some(
                    value
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| Failure::usage("expected --width N (u32)"))?,
                );
            }
            _ => return Err(Failure::usage("invalid or duplicate fmt option")),
        }
    }
    if stdin != names.is_empty() || (write && (check || stdin)) {
        return Err(Failure::usage(HELP));
    }
    for name in &names {
        split_path(name)?;
        publish::spelling(Path::new(name))?;
    }
    if write {
        let mut seen = std::collections::BTreeSet::new();
        for name in &names {
            publish::check(Path::new(name), true, None)?;
            if !seen.insert(std::fs::canonicalize(name)?) {
                return Err(Failure::usage("duplicate format target"));
            }
        }
    }
    let mut files = Files::default();
    let limit = u64::from(opts.limits.source_bytes);
    if stdin {
        names.push("<stdin>");
    }
    let mut staged = Vec::new();
    let mut changed = 0;
    for name in names {
        let (path, bytes) = if stdin {
            let path = VPath::new(RootId(0), name).map_err(|e| Failure::usage(e.to_string()))?;
            let mut bytes = Vec::new();
            std::io::stdin().lock().take(limit + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Err(source_limit(&files, path, limit));
            }
            (path, bytes.into())
        } else {
            files.source(name, limit)?
        };
        let source = Source::new(path, bytes);
        let error = |e| failure(e, source.path(), &files);
        let dirty = if write || (stdin && !check) {
            let mut text = format_source(&source, &opts).map_err(error)?;
            if stdin {
                // The sink supplies the terminal LF in human mode.
                if !sink.json && text.ends_with('\n') {
                    text.pop();
                }
                return Ok(Reply::info("source", text, sink.json));
            }
            let dirty = text.as_bytes() != source.bytes();
            if dirty {
                staged.push(Staged::new(name.into(), text.as_bytes(), true)?);
            }
            dirty
        } else {
            !check_formatted(&source, &opts).map_err(error)?
        };
        if dirty {
            changed += 1;
        }
        if !write {
            let name = crate::output::display_path(name);
            let state = if dirty { "needs formatting" } else { "formatted" };
            sink.row(
                format_args!("{name}: {state}"),
                format_args!(r#""event":"format","path":{},"changed":{dirty}"#, quote(name)),
            )?;
        }
    }
    if !staged.is_empty() {
        for item in staged {
            item.commit(sink)?;
        }
    }
    if !write && changed > 0 {
        return Ok(Reply {
            code: ExitCode::VerificationFailed,
            line: if sink.json {
                format!(r#"{{"type":"result","status":"needs_formatting","changed":{changed}}}"#)
            } else {
                String::new()
            },
        });
    }
    Ok(sink.count("changed", changed))
}
