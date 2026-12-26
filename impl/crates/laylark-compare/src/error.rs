use std::{error, fmt};

use laylark_gds::GdsError;
use laylark_geom::GeomError;

/// A snapshot's role in the comparison.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Left,
    Right,
}

/// Application exit categories from toolchain §3.3. The library never exits the process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ExitCode {
    Success = 0,
    Invalid = 1,
    ResourceAbort = 2,
    NotImplemented = 3,
    UsageOrHost = 4,
    VerificationFailed = 5,
    Interrupted = 130,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum CompareError {
    Input { side: Side, source: GdsError },
    ModelLimit { side: Side, offset: u64, limit: u64 },
    RenameCollision { name: Box<[u8]>, first_offset: u64, offset: u64 },
    InvalidUnitTarget,
    FlatRoot { side: Side, message: String },
    FlatReference { side: Side, offset: u64, target: Box<[u8]>, reason: &'static str },
    ExpansionLimit { side: Side, offset: u64, resource: &'static str, limit: u64 },
    Geometry { structure: Box<[u8]>, input: Option<(Side, u64)>, source: GeomError },
}

impl CompareError {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            Self::ModelLimit { .. }
            | Self::ExpansionLimit { .. }
            | Self::Input { source: GdsError::Limit { .. }, .. } => ExitCode::ResourceAbort,
            Self::InvalidUnitTarget
            | Self::FlatRoot { .. }
            | Self::RenameCollision { .. }
            | Self::Input { source: GdsError::Io { .. }, .. } => ExitCode::UsageOrHost,
            Self::Input { source: GdsError::NotImplemented, .. } => ExitCode::NotImplemented,
            Self::Geometry { source: GeomError::NotImplemented { .. }, .. } => {
                ExitCode::NotImplemented
            }
            Self::Geometry { source, .. }
                if source
                    .diagnostic()
                    .is_some_and(|diag| diag.kind.as_str() == "resource_abort") =>
            {
                ExitCode::ResourceAbort
            }
            Self::Geometry { .. } => ExitCode::Invalid,
            Self::Input { .. } | Self::FlatReference { .. } => ExitCode::Invalid,
        }
    }
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input { side, source } => write!(f, "{side:?} GDS: {source}"),
            Self::ModelLimit { side, offset, limit } => {
                write!(f, "{side:?} GDS at byte {offset}: comparison model exceeds {limit} bytes")
            }
            Self::RenameCollision { name, first_offset, offset } => write!(
                f,
                "left STRNAME at byte {offset} maps to {name:?}, already used at byte {first_offset}"
            ),
            Self::InvalidUnitTarget => f.write_str("comparison target units must both be positive"),
            Self::FlatRoot { side, message } => write!(f, "{side:?} flat root: {message}"),
            Self::FlatReference { side, offset, target, reason } => {
                write!(f, "{side:?} reference at byte {offset} to {target:?}: {reason}")
            }
            Self::ExpansionLimit { side, offset, resource, limit } => {
                write!(f, "{side:?} reference at byte {offset}: {resource} limit {limit} exceeded")
            }
            Self::Geometry { structure, input, source } => {
                write!(f, "geometry for STRNAME {structure:?}")?;
                if let Some((side, offset)) = input {
                    write!(f, " in {side:?} GDS at byte {offset}")?;
                }
                write!(f, ": {source}")
            }
        }
    }
}

impl error::Error for CompareError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Input { source, .. } => Some(source),
            Self::Geometry { source, .. } => Some(source),
            _ => None,
        }
    }
}
