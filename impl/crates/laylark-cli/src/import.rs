//! W24's callback lends complete sibling files. Buffer a bounded package and
//! preflight all names and collisions before creating even the first temp file.
pub(crate) mod mounts;
mod names;
mod verify;

use crate::input::{DEFAULT_BYTES, Files, split_path};
use crate::output::{ExitCode, Failure, Reply, Sink, quote};
use crate::publish::{self, Staged};
use laylark_import::{Error, Level, Options, import_gds};
use std::{collections::BTreeSet, fs, path::Path};

pub(crate) const HELP: &str = "Import GDS into a private source package
Usage: laylark import gds INPUT.gds --out DIR [--level L0|L1|L2] [--json]
  --no-raw-layers  Reject unbound layers
  --reference-fractional-arrays  Keep off-grid arrays external
  --reference-threshold N  Reference structures above N elements (default 20000)
  --max-memory BYTES  Limit input and generated text separately
  --force  Replace existing regular outputs
  --verify  Verify the generated package in process (optional --workspace-root DIR and repeated --mount SLOT=DIR)
Default level L1. KLayout is not run.
Usage: laylark import layer-names --interface MODULE:CLASS --impl MODULE:CLASS\n  [--workspace-root DIR] [--mount SLOT=DIR]...
  [--out FILE] [--force] [--max-candidates N] [--max-probe-runs N] [--json]
The layer mapping is private. Both probe caps default to 256.";

#[derive(Default)]
struct Request<'a> {
    source: &'a str,
    dir: &'a str,
    options: Options<'a>,
    force: bool,
    verify: bool,
    roots: mounts::Roots<'a>,
}

fn parse(args: &[String]) -> Result<Request<'_>, Failure> {
    let mut r = Request::default();
    r.options.read.max_bytes = DEFAULT_BYTES;
    let mut seen = BTreeSet::new();
    let mut iter = args.iter().map(String::as_str);
    let mut flags = true;
    while let Some(arg) = iter.next() {
        if flags && arg == "--" {
            flags = false;
            continue;
        }
        if !flags || !arg.starts_with('-') {
            if !r.source.is_empty() {
                return Err(Failure::usage(HELP));
            }
            split_path(arg)?;
            r.source = arg;
            continue;
        }
        let (key, inline) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
        let key = if key == "-o" { "--out" } else { key };
        if key != "--mount" && !seen.insert(key) {
            return Err(Failure::usage(format!("duplicate {key}")));
        }
        let mut value = || {
            inline
                .or_else(|| iter.next().filter(|v| !v.starts_with('-')))
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Failure::usage(format!("missing value for {key}")))
        };
        match key {
            "--mount" | "--workspace-root" => mounts::add(&mut r.roots, key, value()?)?,
            "--out" => r.dir = value()?,
            "--level" => {
                r.options.level = match value()? {
                    "L0" => Level::L0,
                    "L1" => Level::L1,
                    "L2" => Level::L2,
                    _ => return Err(Failure::usage(HELP)),
                }
            }
            "--reference-threshold" => {
                r.options.reference_threshold =
                    value()?.parse().map_err(|_| Failure::usage("invalid threshold"))?
            }
            "--max-memory" => {
                r.options.read.max_bytes =
                    value()?.parse().map_err(|_| Failure::usage("invalid memory limit"))?
            }
            "--no-raw-layers" if inline.is_none() => r.options.forbid_raw_layers = true,
            "--reference-fractional-arrays" if inline.is_none() => {
                r.options.reference_fractional_arrays = true
            }
            "--force" if inline.is_none() => r.force = true,
            "--verify" if inline.is_none() => r.verify = true,
            _ => return Err(Failure::usage(format!("invalid import option {key:?}"))),
        }
    }
    if r.source.is_empty() || r.dir.is_empty() {
        return Err(Failure::usage(HELP));
    }
    if !r.verify && !r.roots.is_empty() {
        return Err(Failure::usage("mounts require --verify"));
    }
    publish::spelling(Path::new(r.source))?;
    output_directory(Path::new(r.dir))?;
    Ok(r)
}

pub(crate) fn output_directory(path: &Path) -> Result<(), Failure> {
    publish::spelling(path)?;
    // Avoid creating unrelated intermediate directories for paths like missing/../out.
    if path
        .components()
        .skip_while(|c| matches!(c, std::path::Component::CurDir | std::path::Component::ParentDir))
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Failure::usage("unexpected parent component in output directory"));
    }
    Ok(())
}

pub(crate) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    match args.first().map(String::as_str) {
        Some("layer-names") => return names::run(&args[1..], sink),
        Some("virtuoso") => {
            return Err(Failure::unsupported("this import backend is not implemented yet"));
        }
        Some("gds") => {}
        _ => return Err(Failure::usage(HELP)),
    }
    let r = parse(&args[1..])?;
    if r.verify {
        mounts::preflight(&r.roots, Path::new(r.dir))?;
    }
    let mut files = Files::default();
    let mut remaining = r.options.read.max_bytes;
    let (path, bytes) = files.snapshot(r.source, remaining)?;
    let mut package = Vec::new();
    let (referenced, notice, verification) = if r.verify {
        let (external, notice, verdict) = verify::run(&r, bytes.clone(), &mut package, sink)?;
        (external, notice, Some(verdict))
    } else {
        let summary = import_gds(&bytes, &r.options, |name, text| {
            remaining = remaining.checked_sub(text.len() as u64).ok_or(Error::Limit)?;
            package.push((name.to_owned(), text.to_owned()));
            Ok(())
        })
        .map_err(|e| match &e {
            Error::Gds(error) => files.gds_error(&path, error),
            _ => failure(e),
        })?;
        for warning in summary.warnings {
            sink.progress(warning)?;
        }
        (
            summary.referenced > 0,
            format!(
                "CONFIDENTIAL: raw_layers={} files={:?}",
                summary.raw_layers, summary.raw_files
            ),
            None,
        )
    };
    let dir = Path::new(r.dir);
    let input = fs::canonicalize(r.source)?;
    let mut targets = Vec::new();
    let mut names = Vec::new();
    let external = referenced.then_some((r.options.source_path, bytes.as_ref()));
    for (name, data) in
        external.into_iter().chain(package.iter().map(|(n, s)| (n.as_str(), s.as_bytes())))
    {
        if name.is_empty()
            || name.starts_with('.')
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(Failure::usage("invalid or duplicate import filename"));
        }
        names.push(name);
        let target = dir.join(name);
        publish::check(&target, r.force, Some(&input))?;
        targets.push((target, data));
    }
    publish::check_names(dir, names.into_iter())?;
    sink.progress(&notice)?;
    fs::create_dir_all(dir)?;
    let count = targets.len() as u64;
    let staged = targets
        .into_iter()
        .map(|(path, data)| Staged::new(path, data, r.force))
        .collect::<Result<Vec<_>, _>>()?;
    let report = if let Some(verdict) = verification {
        let digest = staged
            .iter()
            .find(|file| file.file_name() == Some(verify::REPORT))
            .ok_or_else(|| Failure::usage("missing report"))?
            .digest_hex()?;
        Some((verdict, digest))
    } else {
        None
    };
    for file in staged {
        file.commit(sink)?;
    }
    sink.progress(&notice)?;
    if let Some((verdict, md5)) = report {
        let code = verdict.code;
        let status = verdict.status;
        let line = if sink.json {
            format!(
                r#"{{"type":"result","status":{},"exit_code":{},"artifacts":{count},"report_md5":"{md5}"}}"#,
                quote(&status),
                code as u8
            )
        } else {
            format!("Verification: {status} (import-report.json MD5 {md5})")
        };
        return Ok(Reply { line, code });
    }
    Ok(sink.count("artifacts", count))
}

fn failure(e: Error) -> Failure {
    use laylark_eval::EvalError;
    match &e {
        Error::Evaluation(EvalError::Diagnostic(d)) => Failure::diagnostic(
            if d.kind == laylark_diag::Kind::ResourceAbort {
                ExitCode::ResourceAbort
            } else {
                ExitCode::Invalid
            },
            d,
            &laylark_diag::render::PlainSources,
        ),
        Error::Evaluation(EvalError::Host(_)) | Error::Snapshot => Failure::usage(e.to_string()),
        Error::Limit | Error::Evidence(laylark_evidence::EvidenceError::Limit { .. }) => {
            Failure::new(ExitCode::ResourceAbort, e.to_string())
        }
        Error::InvalidOption | Error::Sink => Failure::usage(e.to_string()),
        Error::Geometry(g)
            if g.diagnostic().is_some_and(|d| d.kind == laylark_diag::Kind::ResourceAbort) =>
        {
            Failure::new(ExitCode::ResourceAbort, e.to_string())
        }
        _ => Failure::new(ExitCode::Invalid, e.to_string()),
    }
}
