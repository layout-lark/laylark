use std::{error, fmt};

pub type Result<T> = std::result::Result<T, EvidenceError>;

/// A budget for decoding input fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum LimitKind {
    ExactBits,
    ExactFieldBytes,
    LogicalBytes,
}

/// A scalar encoding or decoding failure. Callers attach locations and report context.
#[derive(Debug)]
#[non_exhaustive]
pub enum EvidenceError {
    NotImplemented { operation: &'static str },
    InvalidExact,
    InvalidLogicalBytes,
    InvalidMd5,
    Limit { kind: LimitKind, limit: u64 },
    Sink(fmt::Error),
}

impl fmt::Display for EvidenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented { operation } => write!(f, "{operation} is not implemented"),
            Self::InvalidExact => f.write_str("invalid E.1 exact number"),
            Self::InvalidLogicalBytes => f.write_str("invalid E.1 logical byte field"),
            Self::InvalidMd5 => f.write_str("invalid MD5 field"),
            Self::Limit { kind, limit } => write!(f, "E.1 {kind:?} limit exceeded ({limit})"),
            Self::Sink(err) => write!(f, "E.1 text sink failed: {err}"),
        }
    }
}

impl error::Error for EvidenceError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Sink(err) => Some(err),
            _ => None,
        }
    }
}

impl From<fmt::Error> for EvidenceError {
    fn from(err: fmt::Error) -> Self {
        Self::Sink(err)
    }
}

pub(crate) fn check_size(len: usize, kind: LimitKind, limit: u64) -> Result<()> {
    if u64::try_from(len).is_ok_and(|len| len <= limit) {
        Ok(())
    } else {
        Err(EvidenceError::Limit { kind, limit })
    }
}
