//! Pure Laylark 0.2 formatting (appendix C). All offsets refer to UTF-8 bytes.
//! Formatting changes file digests. Callers own publication.

#![forbid(unsafe_code)]

mod emit;
mod layout;

use laylark_diag::{Diagnostic, Span};
use laylark_syntax::{Limits, ParseOptions, Source, parse_v2};

#[derive(Clone, Copy, Debug)]
pub struct FormatOptions {
    /// Limits on the input snapshot. Output also respects source and token ceilings.
    pub limits: Limits,
    /// Optional soft width in Unicode scalars. By default keep authored breaks.
    pub line_width: Option<u32>,
    /// Independent ceiling for generated UTF-8, including the final LF.
    pub max_output_bytes: u64,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            line_width: None,
            max_output_bytes: u64::from(Limits::DEFAULT.source_bytes),
        }
    }
}

#[derive(Debug)]
pub enum FormatError {
    /// The original I-09 primary diagnostic, including syntax resource aborts.
    Syntax(Box<Diagnostic>),
    OutputLimit {
        limit: u64,
    },
    TokenLimit,
    Allocation,
    Overflow,
    InvalidTree,
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(d) => write!(f, "{} {}", d.code.as_str(), d.message),
            Self::OutputLimit { limit } => write!(f, "formatted source exceeds {limit} bytes"),
            Self::TokenLimit => f.write_str("formatted source exceeds the token budget"),
            Self::Allocation => f.write_str("could not reserve formatter storage"),
            Self::Overflow => f.write_str("formatter size overflow"),
            Self::InvalidTree => f.write_str("inconsistent checked syntax tree"),
        }
    }
}

impl std::error::Error for FormatError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TokenRange {
    pub original: Span,
    pub formatted: Span,
}

/// Ordered ranges of real code and comment tokens. Use the first token of a
/// statement or expression to translate its start between the two snapshots.
#[derive(Debug)]
pub struct FormattedSource {
    pub text: String,
    pub ranges: Vec<TokenRange>,
}

type Result<T> = std::result::Result<T, FormatError>;

/// Format a complete snapshot. No output escapes on failure.
pub fn format_source(source: &Source, options: &FormatOptions) -> Result<String> {
    Ok(format(source, options, false)?.text)
}

/// As [`format_source`], also mapping token ranges for diagnostics and edits.
pub fn format_with_map(source: &Source, options: &FormatOptions) -> Result<FormattedSource> {
    format(source, options, true)
}

/// Return true exactly when formatting would preserve all input bytes.
pub fn check_formatted(source: &Source, options: &FormatOptions) -> Result<bool> {
    Ok(format_source(source, options)?.as_bytes() == source.bytes())
}

fn format(source: &Source, options: &FormatOptions, map: bool) -> Result<FormattedSource> {
    let file = parse_v2(source.clone(), &ParseOptions { limits: options.limits });
    if let Some(d) = file.diagnostic {
        return Err(FormatError::Syntax(d));
    }
    let ast = file.ast.ok_or(FormatError::InvalidTree)?;
    let cst = file.cst.ok_or(FormatError::InvalidTree)?;
    let text = std::str::from_utf8(source.bytes()).map_err(|_| FormatError::InvalidTree)?;
    let plan = layout::plan(&ast, cst.tokens(), text, options.line_width)?;
    drop(ast);
    let limit = options
        .max_output_bytes
        .min(u64::from(options.limits.source_bytes.min(Limits::DEFAULT.source_bytes)));
    let tokens = u64::from(options.limits.tokens.min(Limits::MAX_TOKENS));
    emit::render(cst.tokens(), &plan, text, limit, tokens, map)
}

fn spelling(text: &str, span: Span) -> Result<&str> {
    text.get(span.start as usize..span.end as usize).ok_or(FormatError::InvalidTree)
}
