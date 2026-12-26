pub(crate) mod identifier;
mod indent;
mod number;
mod strings;

use laylark_diag::codes;

use crate::source::{Issue, Issues, Limit, Limits, Phase, scalar, span};
use crate::token::{Token, TokenKind as K, punctuation};

type Step = Result<(), Limit>;

pub(crate) fn run(bytes: &[u8], limits: Limits, issues: &mut Issues) -> Result<Vec<Token>, Limit> {
    run_mode(bytes, limits, issues, None)
}

/// Select a primary diagnostic without allocating a second token array.
pub(crate) enum Rescan {
    /// Include all lexical errors through the marker, including f-string fields.
    Header,
    /// Python 3.11 validates outer strings before parsing f-string fields in the body.
    OuterStrings,
}

pub(crate) fn rescan(bytes: &[u8], limits: Limits, mode: Rescan) -> Result<Issues, Limit> {
    let mut issues = Issues::new(Limits { diagnostics: 1, ..limits });
    run_mode(bytes, limits, &mut issues, Some(mode))?;
    Ok(issues)
}

fn run_mode(
    bytes: &[u8],
    limits: Limits,
    issues: &mut Issues,
    rescan: Option<Rescan>,
) -> Result<Vec<Token>, Limit> {
    if let Err(error) = std::str::from_utf8(bytes) {
        let start = error.valid_up_to();
        let end = error.error_len().map_or(bytes.len(), |len| start + len);
        issues.push(Issue {
            phase: Phase::Encoding,
            code: codes::E1_2,
            span: span(start, end),
            message: "invalid UTF-8 in source",
            suggestion: None,
            next_line: false,
            first_column: false,
        });
    }
    let tokens = rescan.is_none().then(Vec::new);
    let opaque = matches!(rescan, Some(Rescan::OuterStrings));
    let mut lx = Lexer { bytes, limits, issues, tokens, at: 0, opaque, emitted: 0 };
    lx.file()?;
    Ok(lx.tokens.unwrap_or_default())
}

struct Lexer<'a> {
    bytes: &'a [u8],
    limits: Limits,
    issues: &'a mut Issues,
    tokens: Option<Vec<Token>>,
    at: usize,
    opaque: bool,
    emitted: u32,
}

impl Lexer<'_> {
    fn file(&mut self) -> Step {
        let mut indent = indent::Stack::new();
        let mut depth = 0;
        let mut at_line_start = true;
        let mut has_code = false;
        let mut continued = false;
        while self.at < self.bytes.len() {
            if at_line_start && depth == 0 && !continued {
                indent.line_start(self)?;
            }
            at_line_start = false;
            // Indentation whitespace can reach EOF without a following token.
            let Some(&byte) = self.bytes.get(self.at) else { break };
            let start = self.at;
            match byte {
                b'\r' | b'\n' => {
                    let kind = if has_code && depth <= 0 { K::LineBreak } else { K::SoftLineBreak };
                    self.take(kind, start + newline(self.bytes, start))?;
                    if kind == K::LineBreak {
                        has_code = false;
                    }
                    continued = false;
                    at_line_start = true;
                }
                b'\\' if newline(self.bytes, start + 1) > 0 => {
                    let end = start + 1 + newline(self.bytes, start + 1);
                    self.take(K::Continuation, end)?;
                    continued = end == self.bytes.len();
                }
                _ => {
                    let kind = self.lexeme(false)?;
                    has_code |= !kind.is_trivia();
                    continued = false;
                    depth += delimiter_delta(kind);
                    if depth.unsigned_abs() > self.limits.nesting {
                        return Err(Limit::new("syntax-nesting", start));
                    }
                }
            }
        }
        if depth != 0 || continued {
            self.issues.push(Issue {
                phase: Phase::Scan,
                code: codes::E1_2,
                span: span(self.at, self.at),
                message: "EOF in multi-line statement",
                suggestion: None,
                next_line: true,
                first_column: true,
            });
        }
        if has_code {
            self.take(K::LineBreak, self.at)?;
        }
        indent.finish(self)?;
        self.take(K::Eof, self.at)
    }

    fn lexeme(&mut self, in_field: bool) -> Result<K, Limit> {
        let start = self.at;
        let byte = self.bytes[start];
        if is_space(byte) {
            self.space()?;
            Ok(K::Space)
        } else if byte == b'#' && !in_field {
            let mut end = start + 1;
            while end < self.bytes.len() && newline(self.bytes, end) == 0 {
                end += 1;
            }
            self.take(K::Comment, end)?;
            Ok(K::Comment)
        } else if let Some(quote) = strings::Quote::at(self.bytes, start) {
            self.quoted(quote, in_field)
        } else if byte.is_ascii_digit()
            || (byte == b'.' && self.bytes.get(start + 1).is_some_and(u8::is_ascii_digit))
        {
            self.number()?;
            Ok(K::Number)
        } else if let Some((kind, width)) = punctuation(&self.bytes[start..]) {
            self.take(kind, start + width)?;
            Ok(kind)
        } else {
            match scalar(self.bytes, start) {
                Ok(c) if identifier::start(c) => return self.name(c.len_utf8()),
                Ok(c) => {
                    let end = start + c.len_utf8();
                    self.note(Phase::Lexeme, start, end, "invalid character in source");
                    self.take(K::Error, end)?;
                }
                Err(width) => self.take(K::Error, start + width)?,
            }
            Ok(K::Error)
        }
    }

    fn name(&mut self, width: usize) -> Result<K, Limit> {
        let mut end = self.at + width;
        while end < self.bytes.len() {
            match scalar(self.bytes, end) {
                Ok(c) if identifier::rest(c) => end += c.len_utf8(),
                _ => break,
            }
        }
        let kind = K::name(&self.bytes[self.at..end]);
        self.take(kind, end)?;
        Ok(kind)
    }

    fn space(&mut self) -> Step {
        let mut end = self.at;
        while self.bytes.get(end).is_some_and(|&byte| is_space(byte)) {
            end += 1;
        }
        self.take(K::Space, end)
    }

    fn take(&mut self, kind: K, end: usize) -> Step {
        if self.emitted >= self.limits.tokens {
            return Err(Limit::new("syntax-tokens", self.at));
        }
        self.emitted += 1;
        if let Some(tokens) = &mut self.tokens {
            tokens.push(Token { kind, span: span(self.at, end) });
        }
        self.at = end;
        Ok(())
    }

    fn note(&mut self, phase: Phase, start: usize, end: usize, message: &'static str) {
        self.issues.push(Issue {
            phase,
            code: codes::E1_2,
            span: span(start, end),
            message,
            suggestion: None,
            next_line: false,
            first_column: false,
        });
    }
}

fn newline(bytes: &[u8], at: usize) -> usize {
    match bytes.get(at) {
        Some(b'\r') if bytes.get(at + 1) == Some(&b'\n') => 2,
        Some(b'\r' | b'\n') => 1,
        _ => 0,
    }
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | 0x0c)
}

fn delimiter_delta(kind: K) -> i32 {
    match kind {
        K::LParen | K::LBracket | K::LBrace => 1,
        K::RParen | K::RBracket | K::RBrace => -1,
        _ => 0,
    }
}
