use std::fmt;

use laylark_diag::{Diagnostic, ErrorCode, Exact, OtherCode};

pub type GeomResult<T> = Result<T, GeomError>;

/// I-04 failures. A development stub is distinguishable without parsing its message.
#[derive(Debug)]
#[non_exhaustive]
pub enum GeomError {
    /// The caller attaches the location and execution context (spec 3.6.3).
    Diagnostic(Box<Diagnostic>),
    /// The named entry point has a public signature pending its implementation.
    NotImplemented { operation: &'static str },
    /// A canonical component violated an internal splitter invariant.
    SplitterInvariant(&'static str),
}

impl GeomError {
    pub fn diagnostic(&self) -> Option<&Diagnostic> {
        match self {
            Self::Diagnostic(d) => Some(d),
            Self::NotImplemented { .. } | Self::SplitterInvariant(_) => None,
        }
    }

    pub fn into_diagnostic(self) -> Option<Diagnostic> {
        match self {
            Self::Diagnostic(d) => Some(*d),
            Self::NotImplemented { .. } | Self::SplitterInvariant(_) => None,
        }
    }

    pub(crate) fn invalid(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Diagnostic(Box::new(Diagnostic::error(code, message)))
    }

    pub(crate) fn resource(id: &'static str, message: &'static str) -> Self {
        let code = OtherCode::new(id).expect("static resource id");
        Self::Diagnostic(Box::new(Diagnostic::resource_abort(code, message)))
    }

    pub(crate) fn limit(id: &'static str, requested: u128, maximum: u64) -> Self {
        let code = OtherCode::new(id).expect("static resource id");
        let exact = |n: u128| {
            let digits = n.to_string();
            Exact::new(digits.clone(), "1", digits).expect("unsigned decimal integer")
        };
        let diagnostic =
            Diagnostic::resource_abort(code, format!("requested {requested}, limit {maximum}"))
                .with_extra("requested", exact(requested))
                .with_extra("limit", exact(u128::from(maximum)));
        Self::Diagnostic(Box::new(diagnostic))
    }
}

impl fmt::Display for GeomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostic(d) => write!(f, "{}: {}", d.code, d.message),
            Self::NotImplemented { operation } => write!(f, "{operation} is not implemented"),
            Self::SplitterInvariant(reason) => write!(f, "boundary splitter invariant: {reason}"),
        }
    }
}

impl std::error::Error for GeomError {}
