mod escapes;
mod formatted;

use laylark_diag::codes;

use super::{K, Lexer, Step, newline};
use crate::source::{Issue, Phase, span};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prefix {
    String,
    Raw,
    Bytes,
    RawBytes,
    Format,
    RawFormat,
    Unsupported,
}

#[derive(Clone, Copy)]
pub(super) struct Quote {
    prefix: Prefix,
    mark: u8,
    width: usize,
    body: usize,
}

impl Quote {
    pub(super) fn at(b: &[u8], at: usize) -> Option<Self> {
        let c = b.get(at)?.to_ascii_lowercase();
        let n = b.get(at + 1).copied().map(|c| c.to_ascii_lowercase());
        let (prefix, offset) = match (c, n) {
            (b'\'' | b'"', _) => (Prefix::String, 0),
            (b'b', Some(b'r')) | (b'r', Some(b'b')) => (Prefix::RawBytes, 2),
            (b'f', Some(b'r')) | (b'r', Some(b'f')) => (Prefix::RawFormat, 2),
            (b'r', _) => (Prefix::Raw, 1),
            (b'b', _) => (Prefix::Bytes, 1),
            (b'f', _) => (Prefix::Format, 1),
            (b'u', _) => (Prefix::Unsupported, 1),
            _ => return None,
        };
        let mark = *b.get(at + offset)?;
        if !matches!(mark, b'\'' | b'"') {
            return None;
        }
        let width = if b.get(at + offset..at + offset + 3) == Some(&[mark; 3]) { 3 } else { 1 };
        Some(Self { prefix, mark, width, body: at + offset + width })
    }

    fn closes(self, b: &[u8], at: usize) -> bool {
        b.get(at) == Some(&self.mark)
            && (self.width == 1 || b.get(at..at + 3) == Some(&[self.mark; 3]))
    }
}

impl Lexer<'_> {
    pub(super) fn quoted(&mut self, q: Quote, in_field: bool) -> Result<K, crate::source::Limit> {
        let start = self.at;
        match q.prefix {
            Prefix::Format if !in_field && !self.opaque => {
                self.formatted(q)?;
                return Ok(K::FStringStart);
            }
            Prefix::Format if in_field => {
                self.note(Phase::Lexeme, start, q.body, "nested f-strings are not allowed")
            }
            Prefix::RawFormat => {
                self.note(Phase::Lexeme, start, q.body, "raw f-strings are not allowed")
            }
            Prefix::Unsupported => self.issues.push(Issue {
                phase: Phase::Lexeme,
                code: codes::E1_3,
                span: span(start, q.body),
                message: "unsupported string prefix",
                suggestion: None,
                next_line: false,
                first_column: false,
            }),
            _ => {}
        }
        let kind =
            if matches!(q.prefix, Prefix::Bytes | Prefix::RawBytes) { K::Bytes } else { K::String };
        self.plain(q, kind, in_field)?;
        Ok(kind)
    }

    fn plain(&mut self, q: Quote, kind: K, in_field: bool) -> Step {
        let mut i = q.body;
        let mut bad_escape = false;
        let mut field_escape = false;
        let raw = matches!(q.prefix, Prefix::Raw | Prefix::RawBytes | Prefix::RawFormat);
        while i < self.bytes.len() {
            if q.closes(self.bytes, i) {
                return self.take(kind, i + q.width);
            }
            if q.width == 1 && newline(self.bytes, i) != 0 {
                break;
            }
            if self.bytes[i] == b'\\' {
                let (next, issue) = escapes::scan(self.bytes, i, kind == K::Bytes, raw);
                if in_field && !field_escape {
                    self.note(Phase::Lexeme, i, next, "backslash in an f-string replacement field");
                    field_escape = true;
                }
                if let Some(message) = issue.filter(|_| !bad_escape) {
                    self.note(Phase::Lexeme, self.at, q.body, message);
                    bad_escape = true;
                }
                i = next;
            } else {
                i += 1;
            }
        }
        let phase = if q.width == 3 { Phase::Scan } else { Phase::Lexeme };
        self.note(phase, self.at, q.body, "unterminated string literal");
        // An unterminated short quote is one error token. Keep scanning the remainder of the
        // line, including any real closing delimiters or invalid continuation characters.
        self.take(K::Error, if q.width == 1 { q.body } else { i })
    }
}
