use super::super::delimiter_delta;
use super::{K, Lexer, Phase, Quote, Step, escapes, newline};
use crate::source::Limit;

impl Lexer<'_> {
    pub(super) fn formatted(&mut self, q: Quote) -> Step {
        let start = self.at;
        self.take(K::FStringStart, q.body)?;
        let mut i = self.at;
        while i < self.bytes.len() {
            if q.closes(self.bytes, i) {
                self.text_until(i)?;
                return self.take(K::FStringEnd, i + q.width);
            }
            if q.width == 1 && newline(self.bytes, i) != 0 {
                break;
            }
            match self.bytes[i] {
                b @ (b'{' | b'}') if self.bytes.get(i + 1) == Some(&b) => i += 2,
                b'{' => {
                    self.text_until(i)?;
                    self.take(K::FieldStart, i + 1)?;
                    i = self.replacement(q)?;
                }
                b'}' => {
                    self.note(Phase::Lexeme, i, i + 1, "single closing brace in f-string text");
                    i += 1;
                }
                b'\\' => {
                    let (next, issue) = escapes::scan(self.bytes, i, false, false);
                    if let Some(message) = issue {
                        self.note(Phase::Lexeme, start, q.body, message);
                    }
                    // A brace still starts or ends a field after an invalid escape.
                    i = if matches!(self.bytes.get(i + 1), Some(b'{' | b'}')) {
                        i + 1
                    } else {
                        next
                    };
                }
                _ => i += 1,
            }
        }
        self.text_until(i)?;
        let phase = if q.width == 3 { Phase::Scan } else { Phase::Lexeme };
        self.note(phase, start, q.body, "unterminated f-string");
        Ok(())
    }

    fn text_until(&mut self, end: usize) -> Step {
        if self.at < end {
            self.take(K::FStringText, end)?;
        }
        Ok(())
    }

    fn replacement(&mut self, outer: Quote) -> Result<usize, Limit> {
        let begin = self.at - 1;
        let mut depth = 0i32;
        let mut braces = 0usize;
        let mut has_code = false;
        while self.at < self.bytes.len() {
            let start = self.at;
            let b = self.bytes[start];
            if b == b'}' && braces == 0 {
                if !has_code {
                    self.note(Phase::Lexeme, begin, start + 1, "empty f-string replacement field");
                } else if depth != 0 {
                    self.note(
                        Phase::Lexeme,
                        begin,
                        start + 1,
                        "unbalanced delimiter in f-string replacement field",
                    );
                }
                self.take(K::FieldEnd, start + 1)?;
                return Ok(self.at);
            }
            if outer.closes(self.bytes, start) {
                break;
            }
            let nl = newline(self.bytes, start);
            if nl != 0 {
                if outer.width == 1 {
                    break;
                }
                self.take(K::SoftLineBreak, start + nl)?;
                continue;
            }
            let next = self.bytes.get(start + 1);
            if b == b'!' && next != Some(&b'=') {
                self.note(
                    Phase::Lexeme,
                    start,
                    start + 1,
                    "conversion in an f-string replacement field",
                );
                self.take(K::Error, start + 1)?;
                continue;
            }
            if depth == 0 && matches!(b, b':' | b'=') && next != Some(&b'=') {
                self.note(
                    Phase::Lexeme,
                    start,
                    start + 1,
                    "format specifier or debug expression in an f-string field",
                );
            }
            let kind = self.lexeme(true)?;
            has_code |= !kind.is_trivia();
            depth += delimiter_delta(kind);
            match kind {
                K::LBrace => braces += 1,
                K::RBrace => braces -= 1,
                _ => {}
            }
            if depth.unsigned_abs().max(crate::source::offset(braces)) > self.limits.nesting {
                return Err(Limit::new("syntax-nesting", start));
            }
        }
        self.note(Phase::Lexeme, begin, self.at, "unclosed f-string replacement field");
        Ok(self.at)
    }
}
