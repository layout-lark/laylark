use std::fmt;

use laylark_diag::{Diagnostic, ErrorCode, OtherCode};
use laylark_gds::GdsError;
use laylark_geom::GeomError;
use laylark_num::Num;
use laylark_record::RecordError;

pub type Result<T> = std::result::Result<T, LayoutError>;

/// W15 adds the source and call stack to language diagnostics. Store and
/// implementation failures must never be reclassified as bad input.
#[derive(Debug)]
#[non_exhaustive]
pub enum LayoutError {
    Diagnostic(Box<Diagnostic>),
    Geometry(GeomError),
    Record(RecordError),
    Gds(GdsError),
    NotImplemented(&'static str),
}

impl LayoutError {
    pub fn diagnostic(&self) -> Option<&Diagnostic> {
        match self {
            Self::Diagnostic(d) => Some(d),
            _ => None,
        }
    }

    pub(crate) fn invalid(code: ErrorCode, message: impl Into<String>) -> Self {
        Diagnostic::error(code, message).into()
    }

    pub(crate) fn limit(kind: &'static str, maximum: u64) -> Self {
        Diagnostic::resource_abort(
            OtherCode::new("limit:layout").expect("static code"),
            format!("layout {kind} limit exceeded"),
        )
        .with_extra("counter", kind)
        .with_extra("limit", &Num::from(maximum))
        .into()
    }

    pub(crate) fn is(&self, code: ErrorCode) -> bool {
        self.diagnostic().is_some_and(|d| d.code.as_str() == code.id())
    }
    pub(crate) fn at_copy(mut self, copy: Option<u64>) -> Self {
        if let (Self::Diagnostic(d), Some(i)) = (&mut self, copy) {
            d.extra.push(("flatten_copy".into(), (&Num::from(i)).into()));
        }
        self
    }
    pub(crate) fn at_sequence(mut self, seq: u64) -> Self {
        if let Self::Diagnostic(d) = &mut self {
            d.extra.push(("place_seq".into(), (&Num::from(seq)).into()));
        }
        self
    }
}

impl From<Diagnostic> for LayoutError {
    fn from(d: Diagnostic) -> Self {
        Self::Diagnostic(Box::new(d))
    }
}

impl From<GeomError> for LayoutError {
    fn from(e: GeomError) -> Self {
        match e {
            GeomError::Diagnostic(d) => Self::Diagnostic(d),
            _ => Self::Geometry(e),
        }
    }
}

impl From<RecordError> for LayoutError {
    fn from(e: RecordError) -> Self {
        if matches!(e, RecordError::Capacity) {
            return crate::budget::capacity();
        }
        Self::Record(e)
    }
}

impl From<GdsError> for LayoutError {
    fn from(e: GdsError) -> Self {
        Self::Gds(e)
    }
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostic(d) => write!(f, "{}: {}", d.code, d.message),
            Self::Geometry(e) => e.fmt(f),
            Self::Record(e) => e.fmt(f),
            Self::Gds(e) => e.fmt(f),
            Self::NotImplemented(op) => write!(f, "{op} is not implemented"),
        }
    }
}
impl std::error::Error for LayoutError {}
