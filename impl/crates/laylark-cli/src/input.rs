//! Native input snapshots and explicit trusted roots.

use crate::output::{ExitCode, Failure};
use laylark_diag::{Diagnostic, Loc, render::Sources};
use laylark_gds::{GdsError, reader::ReadLimits};
use laylark_host::{Blob, Entry, Host, RootKind, VPath};
use laylark_host_fs::FsHost;
use std::path::Path;

pub(crate) const DEFAULT_BYTES: u64 = 268_435_456;

pub(crate) fn limits(bytes: u64) -> ReadLimits {
    ReadLimits {
        max_bytes: bytes,
        max_records: 10_000_000,
        max_structures: 1_000_000,
        max_record_bytes: 65_534,
        max_reference_depth: 1024,
    }
}

#[derive(Default)]
pub(crate) struct Files(FsHost);

impl Sources for Files {
    fn display(&self, path: &VPath) -> String {
        path.rel().to_owned()
    }
}

impl Files {
    pub(crate) fn snapshot(&mut self, name: &str, limit: u64) -> Result<(VPath, Blob), Failure> {
        self.read_file(name, limit, RootKind::GdsSearch, ExitCode::ResourceAbort)
    }

    pub(crate) fn source(&mut self, name: &str, limit: u64) -> Result<(VPath, Blob), Failure> {
        self.read_file(name, limit, RootKind::Workspace, ExitCode::ResourceAbort)
    }

    pub(crate) fn config(name: &str, limit: u64) -> Result<Blob, Failure> {
        crate::publish::destination(Path::new(name))?;
        Self::default()
            .read_file(name, limit, RootKind::Other, ExitCode::UsageOrHost)
            .map(|(_, bytes)| bytes)
    }

    fn read_file(
        &mut self,
        name: &str,
        limit: u64,
        kind: RootKind,
        over: ExitCode,
    ) -> Result<(VPath, Blob), Failure> {
        let (parent, leaf) = split_path(name)?;
        let name = crate::output::display_path(name);
        let host_error =
            |e: laylark_host::HostError| Failure::usage(format!("{name:?}: {:?}", e.kind));
        let root = self.0.add_root(kind, parent).map_err(host_error)?;
        let path = VPath::new(root, leaf).map_err(|e| Failure::usage(e.to_string()))?;
        let missing = || Failure::usage(format!("file not found: {name:?}"));
        let physical = self.0.canonical(&path).map_err(host_error)?.ok_or_else(missing)?;
        let Some(Entry::File { len }) = self.0.stat(&physical).map_err(host_error)? else {
            return Err(Failure::usage(format!("expected a regular file: {name:?}")));
        };
        if len > limit && kind == RootKind::Workspace {
            return Err(source_limit(self, path, limit));
        }
        if len > limit {
            return Err(Failure::new(
                over,
                format!("{name:?} exceeds snapshot limit of {limit} bytes"),
            ));
        }
        let bytes = self
            .0
            .read_range(&physical, 0, len.saturating_add(1))
            .map_err(host_error)?
            .ok_or_else(missing)?;
        if bytes.len() as u64 != len {
            return Err(Failure::usage(format!("file length changed during read: {name:?}")));
        }
        Ok((path, bytes))
    }

    pub(crate) fn gds_error(&self, path: &VPath, error: &GdsError) -> Failure {
        let location = |offset: Option<u64>| {
            offset.map_or_else(|| Loc::File(path.clone()), |n| Loc::binary(path.clone(), n))
        };
        match error {
            GdsError::Invalid { code, offset, related_offset, message } => {
                let mut d = Diagnostic::error(*code, message.clone()).at(location(*offset));
                if let Some(n) = related_offset {
                    d = d.with_related(Loc::binary(path.clone(), *n), "first definition");
                }
                Failure::diagnostic(ExitCode::Invalid, &d, self)
            }
            GdsError::Limit { offset, .. } => {
                let d = Diagnostic::resource_abort(
                    laylark_diag::OtherCode::new("limit:gds").expect("static identifier"),
                    error.to_string(),
                )
                .at(location(*offset));
                Failure::diagnostic(ExitCode::ResourceAbort, &d, self)
            }
            GdsError::Io { .. } => Failure::usage(error.to_string()),
            GdsError::NotImplemented => Failure::unsupported(error.to_string()),
            _ => Failure::new(ExitCode::Invalid, error.to_string()),
        }
    }
}

pub(crate) fn source_limit(files: &Files, path: VPath, limit: u64) -> Failure {
    let d = Diagnostic::resource_abort(
        laylark_diag::OtherCode::new("limit:syntax-source-bytes").expect("static identifier"),
        format!("source exceeds {limit} bytes"),
    )
    .at(Loc::File(path));
    Failure::diagnostic(ExitCode::ResourceAbort, &d, files)
}

pub(crate) fn split_path(name: &str) -> Result<(&Path, &str), Failure> {
    let native = Path::new(name);
    // file_name() strips a trailing separator, and a drive-relative path
    // would inherit that drive's process-specific working directory.
    if name.ends_with(std::path::is_separator)
        || name.rsplit(std::path::is_separator).next() == Some(".")
        || (cfg!(windows)
            && native
                .components()
                .next()
                .is_some_and(|c| matches!(c, std::path::Component::Prefix(_)))
            && !native.has_root())
    {
        return Err(Failure::usage("expected a file path"));
    }
    let leaf = native
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Failure::usage("expected a file path"))?;
    let parent = native.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    Ok((parent, leaf))
}
