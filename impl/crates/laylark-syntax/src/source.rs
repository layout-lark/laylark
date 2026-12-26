mod diagnostics;

use diagnostics::Position;
pub(crate) use diagnostics::{Issue, Issues, Phase};

use std::sync::Arc;

use laylark_diag::{Diagnostic, LineCol, OtherCode, Span, TextLoc, VPath};

/// One source snapshot. Offsets refer to the original bytes.
#[derive(Clone, Debug)]
pub struct Source {
    path: VPath,
    bytes: Arc<[u8]>,
}

impl Source {
    pub fn new(path: VPath, bytes: Arc<[u8]>) -> Self {
        Self { path, bytes }
    }

    pub fn path(&self) -> &VPath {
        &self.path
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn slice(&self, span: Span) -> Option<&[u8]> {
        self.bytes.get(span.start as usize..span.end as usize)
    }
}

/// Per-file bounds. Callers may lower the defaults and raise the token budget up to
/// `MAX_TOKENS` for larger snapshots. The other bounds cannot exceed their defaults.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub source_bytes: u32,
    pub tokens: u32,
    pub nodes: u32,
    pub nesting: u32,
    pub diagnostics: u32,
}

impl Limits {
    pub const MAX_TOKENS: u32 = 2_000_000;

    pub const DEFAULT: Self = Self {
        source_bytes: 16 * 1024 * 1024,
        tokens: 1_000_000,
        nodes: 1_000_000,
        nesting: 256,
        diagnostics: 32,
    };

    pub(crate) fn capped(self) -> Self {
        let max = Self::DEFAULT;
        Self {
            source_bytes: self.source_bytes.min(max.source_bytes),
            tokens: self.tokens.min(Self::MAX_TOKENS),
            nodes: self.nodes.min(max.nodes),
            nesting: self.nesting.min(max.nesting),
            diagnostics: self.diagnostics.clamp(1, max.diagnostics),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The input exceeded a syntax resource limit. Its original bytes remain available.
#[derive(Debug)]
pub struct Abort {
    pub source: Source,
    pub diagnostic: Box<Diagnostic>,
}

#[derive(Clone, Copy)]
pub(crate) struct Limit {
    pub(crate) name: &'static str,
    pub(crate) at: u32,
}

impl Limit {
    pub(crate) fn new(name: &'static str, at: usize) -> Self {
        Self { name, at: u32::try_from(at).unwrap_or(u32::MAX) }
    }

    pub(crate) fn abort(self, source: Source) -> Abort {
        let code = OtherCode::from_parts("limit", self.name).expect("static limit name");
        let loc = if self.name == "syntax-source-bytes" {
            let first = LineCol { line: 1, col: 1 };
            TextLoc::new(source.path.clone(), span(0, 0), first, first)
        } else {
            let at = Position::default().advance(source.bytes(), self.at);
            TextLoc::new(source.path.clone(), Span { start: self.at, end: self.at }, at, at)
        };
        let diagnostic = Diagnostic::resource_abort(code, "source exceeds a syntax limit").at(loc);
        Abort { source, diagnostic: Box::new(diagnostic) }
    }
}

pub(crate) fn span(start: usize, end: usize) -> Span {
    Span { start: offset(start), end: offset(end) }
}

pub(crate) fn offset(value: usize) -> u32 {
    u32::try_from(value).expect("source and index budgets fit u32")
}

pub(crate) fn scalar(bytes: &[u8], at: usize) -> Result<char, usize> {
    let first = bytes[at];
    let width = match first {
        0..=0x7f => return Ok(char::from(first)),
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Err(1),
    };
    let slice = &bytes[at..(at + width).min(bytes.len())];
    match std::str::from_utf8(slice) {
        Ok(text) => Ok(text.chars().next().expect("nonempty scalar")),
        Err(error) => Err(error.error_len().unwrap_or(slice.len())),
    }
}
