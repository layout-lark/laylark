use std::{error, fmt, io};

use laylark_diag::{ErrorCode, codes};

pub type Result<T> = std::result::Result<T, GdsError>;

/// The budget that stopped a GDS read or reference traversal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum LimitKind {
    Bytes,
    Records,
    Structures,
    RecordBytes,
    ReferenceDepth,
}

/// Stream errors carry zero-based absolute offsets when there is a record to point to.
#[derive(Debug)]
#[non_exhaustive]
pub enum GdsError {
    NotImplemented,
    FailedWriter,
    Invalid { code: ErrorCode, offset: Option<u64>, related_offset: Option<u64>, message: String },
    Limit { kind: LimitKind, limit: u64, offset: Option<u64> },
    Io { offset: u64, source: io::Error },
    Segment { offset: u64, source: laylark_record::RecordError },
}

impl GdsError {
    pub(crate) fn invalid(
        code: ErrorCode,
        offset: impl Into<Option<u64>>,
        message: impl Into<String>,
    ) -> Self {
        Self::Invalid { code, offset: offset.into(), related_offset: None, message: message.into() }
    }

    pub(crate) fn at(mut self, offset: u64) -> Self {
        if let Self::Invalid { offset: location, .. } = &mut self {
            *location = Some(offset);
        }
        self
    }
}

impl fmt::Display for GdsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => f.write_str("GDS operation not implemented"),
            Self::FailedWriter => f.write_str("GDS writer stopped after an error"),
            Self::Invalid { code, offset, message, .. } => {
                write!(f, "{code}: {message}")?;
                if let Some(offset) = offset {
                    write!(f, " at byte {offset}")?;
                }
                Ok(())
            }
            Self::Limit { kind, limit, offset } => {
                write!(f, "GDS {kind:?} limit exceeded ({limit})")?;
                if let Some(offset) = offset {
                    write!(f, " at byte {offset}")?;
                }
                Ok(())
            }
            Self::Io { offset, source } => write!(f, "GDS I/O at byte {offset}: {source}"),
            Self::Segment { offset, source } => write!(f, "GDS segment at byte {offset}: {source}"),
        }
    }
}

pub(crate) fn invalid(offset: u64, message: impl Into<String>) -> GdsError {
    GdsError::invalid(codes::E10_4, offset, message)
}

pub(crate) fn limit(kind: LimitKind, limit: u64, offset: u64) -> GdsError {
    GdsError::Limit { kind, limit, offset: Some(offset) }
}

impl error::Error for GdsError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Segment { source, .. } => Some(source),
            _ => None,
        }
    }
}
