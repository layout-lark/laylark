//! W06 adapter. W04 reads immutable snapshots, including on a second pass.

mod summary;

use crate::input::{self, Files};
use crate::output::{ExitCode, Failure, Reply, Sink};
use laylark_compare::{
    CompareError, FlatLimits, RecordLimits, RecordScope, Side, compare_flat, compare_geometry,
    compare_record,
};
use laylark_diag::Loc;
use laylark_gds::reader::Input;
use laylark_geom::{GeomContext, GeomLimits};
use laylark_host::VPath;

pub(crate) const HELP: &str = "\
Compare two GDS libraries
Usage: laylark compare A.gds B.gds [--mode record|geometry|flat] [--json]
  record    Compare records by structure (default)
  geometry  Compare hierarchical geometry by layer and datatype
  flat      Compare the unique top of each library after expansion
  --max-memory BYTES   Limit each snapshot, the model and scratch separately (default 268435456)
  --                   Treat all remaining arguments as file names
Exit: 0 equivalent, 1 invalid input, 2 resource limit, 4 usage or host error,
      5 different or uncompared. No files are written.";

struct Options<'a> {
    mode: &'a str,
    paths: [&'a str; 2],
    bytes: u64,
}

fn parse(args: &[String]) -> Result<Options<'_>, Failure> {
    let mut paths = Vec::new();
    let mut mode = None;
    let mut memory = None;
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        if arg == "--" {
            paths.extend(iter);
            break;
        }
        if !arg.starts_with('-') {
            paths.push(arg);
            continue;
        }
        let (key, inline) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
        let slot = match key {
            "--mode" => &mut mode,
            "--max-memory" => &mut memory,
            "--rename-map" => {
                return Err(Failure::unsupported("import rename maps are not implemented yet"));
            }
            _ => return Err(Failure::usage(format!("unknown compare option {key:?}"))),
        };
        if slot.is_some() {
            return Err(Failure::usage(format!("duplicate {key}")));
        }
        *slot = Some(
            inline
                .or_else(|| iter.next())
                .ok_or_else(|| Failure::usage(format!("{key} requires a value")))?,
        );
    }
    let mode = mode.unwrap_or("record");
    if !matches!(mode, "record" | "geometry" | "flat") {
        return Err(Failure::usage("expected --mode record, geometry or flat"));
    }
    let bytes = memory
        .map_or(Ok(input::DEFAULT_BYTES), str::parse::<u64>)
        .map_err(|_| Failure::usage("--max-memory requires a nonnegative byte count"))?;
    Ok(Options {
        mode,
        bytes,
        paths: paths.try_into().map_err(|_| Failure::usage("compare requires two GDS paths"))?,
    })
}

impl From<laylark_compare::ExitCode> for ExitCode {
    fn from(code: laylark_compare::ExitCode) -> Self {
        use laylark_compare::ExitCode as W06;
        match code {
            W06::Success => Self::Success,
            W06::Invalid => Self::Invalid,
            W06::ResourceAbort => Self::ResourceAbort,
            W06::NotImplemented => Self::NotImplemented,
            W06::UsageOrHost => Self::UsageOrHost,
            W06::VerificationFailed => Self::VerificationFailed,
            W06::Interrupted => Self::Interrupted,
        }
    }
}

impl Files {
    fn failure(&self, e: CompareError, left: &VPath, right: &VPath) -> Failure {
        let exit = e.exit_code().into();
        match &e {
            CompareError::Input { side, source } => self.gds_error(
                match side {
                    Side::Left => left,
                    Side::Right => right,
                },
                source,
            ),
            CompareError::Geometry { source, input, .. } => source.diagnostic().map_or_else(
                || Failure::new(exit, e.to_string()),
                |d| {
                    if d.loc.is_none()
                        && let Some((side, offset)) = input
                    {
                        let path = match side {
                            Side::Left => left,
                            Side::Right => right,
                        };
                        let located = d.clone().at(Loc::binary(path.clone(), *offset));
                        return Failure::diagnostic(exit, &located, self);
                    }
                    Failure::diagnostic(exit, d, self)
                },
            ),
            _ => Failure::new(exit, e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests;

pub(crate) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let opts = parse(args)?;
    let mut files = Files::default();
    let (a, left) = files.snapshot(opts.paths[0], opts.bytes)?;
    let (b, right) = files.snapshot(opts.paths[1], opts.bytes)?;
    let (left, right) = (Input::Slice(&left), Input::Slice(&right));
    let limits = RecordLimits { read: input::limits(opts.bytes), max_model_bytes: opts.bytes };
    let mut ctx = GeomContext::new(GeomLimits {
        scratch_bytes: opts.bytes,
        work: 1_000_000_000,
        vertices: 10_000_000,
        ..GeomLimits::default()
    });
    let failure = |e| files.failure(e, &a, &b);
    // The comparator owns the result schema and exit code, including incomplete flat comparisons.
    macro_rules! reply {
        ($report:expr, $summary:ident) => {{
            let report = $report.map_err(failure)?;
            let line = if sink.json {
                let mut line = String::new();
                report.write_json(&mut line).map_err(|e| Failure::usage(e.to_string()))?;
                line
            } else {
                summary::$summary(&report)
            };
            Ok(Reply { code: report.exit_code().into(), line })
        }};
    }
    match opts.mode {
        "record" => reply!(compare_record(left, right, RecordScope::Library, None, limits), record),
        "geometry" => reply!(compare_geometry(left, right, None, limits, &mut ctx), geometry),
        _ => reply!(
            compare_flat(
                left,
                right,
                None,
                FlatLimits {
                    record: limits,
                    max_instances: 1_000_000,
                    max_depth: limits.read.max_reference_depth
                },
                &mut ctx
            ),
            flat
        ),
    }
}
