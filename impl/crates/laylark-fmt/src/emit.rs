//! Bounded, iterative emission from the layout plan.

use laylark_diag::Span;
use laylark_syntax::{Token, TokenKind as K};

use crate::layout::{Style, closes, opens};
use crate::{FormatError as Error, FormattedSource, Result, TokenRange, spelling};

struct Output {
    text: String,
    limit: u64,
    remaining: u64,
    ranges: Vec<TokenRange>,
    map: bool,
}

impl Output {
    fn charge(&mut self, tokens: u64) -> Result<()> {
        self.remaining = self.remaining.checked_sub(tokens).ok_or(Error::TokenLimit)?;
        Ok(())
    }

    fn reserve(&mut self, bytes: u64) -> Result<usize> {
        let end = (self.text.len() as u64).checked_add(bytes).ok_or(Error::Overflow)?;
        if end > self.limit {
            return Err(Error::OutputLimit { limit: self.limit });
        }
        let n = usize::try_from(bytes).map_err(|_| Error::Overflow)?;
        self.text.try_reserve(n).map_err(|_| Error::Allocation)?;
        Ok(n)
    }

    fn repeat(&mut self, c: char, count: u64) -> Result<()> {
        // An indentation or separating run is one Space. Each LF is a
        // separate break, including the LF that completes a continuation.
        self.charge(if c == ' ' { count.min(1) } else { count })?;
        let n = self.reserve(count)?;
        self.text.extend(std::iter::repeat_n(c, n));
        Ok(())
    }

    fn token(&mut self, token: &Token, raw: &str) -> Result<()> {
        let start = u32::try_from(self.text.len()).map_err(|_| Error::Overflow)?;
        // Normalize physical newlines only. Escapes and every other literal
        // byte stay intact, including whitespace inside triple quotes.
        let mut rest = raw;
        while let Some((part, tail)) = rest.split_once('\r') {
            self.reserve((part.len() as u64).checked_add(1).ok_or(Error::Overflow)?)?;
            self.text.push_str(part);
            self.text.push('\n');
            rest = tail.strip_prefix('\n').unwrap_or(tail);
        }
        self.reserve(rest.len() as u64)?;
        self.text.push_str(rest);
        if self.map && (!token.kind.is_trivia() || token.kind == K::Comment) {
            let end = u32::try_from(self.text.len()).map_err(|_| Error::Overflow)?;
            self.ranges.push(TokenRange { original: token.span, formatted: Span { start, end } });
        }
        Ok(())
    }
}

pub(super) fn render(
    tokens: &[Token],
    plan: &[Style],
    text: &str,
    limit: u64,
    remaining: u64,
    map: bool,
) -> Result<FormattedSource> {
    let mut out = Output { text: String::new(), limit, remaining, ranges: Vec::new(), map };
    if map {
        out.ranges.try_reserve_exact(tokens.len()).map_err(|_| Error::Allocation)?;
    }
    let mut groups = Vec::<bool>::new();
    let mut indents = Vec::new();
    let mut lines = 0_u8;
    let mut continuation = false;
    let mut split_after = false;
    let mut leading_space = 0;
    let mut suite = false;
    for (token, style) in tokens.iter().zip(plan) {
        let k = token.kind;
        let raw = spelling(text, token.span)?;
        if style.opaque
            || !matches!(k, K::Space | K::SoftLineBreak | K::LineBreak | K::Continuation)
        {
            out.charge(1)?;
        }
        if style.opaque {
            out.token(token, raw)?;
            continue;
        }
        match k {
            K::Indent => {
                indents.try_reserve(1).map_err(|_| Error::Allocation)?;
                indents.push(leading_space);
                suite = false;
                continue;
            }
            K::Dedent => {
                indents.pop().ok_or(Error::InvalidTree)?;
                continue;
            }
            K::Space => {
                // Match the lexer's eight-column tab stops and form-feed reset.
                leading_space = raw
                    .bytes()
                    .try_fold(0_u64, |col, byte| match byte {
                        b'\x0c' => Some(0),
                        b'\t' => col.checked_add(8 - col % 8),
                        _ => col.checked_add(1),
                    })
                    .ok_or(Error::Overflow)?;
                continue;
            }
            K::LineBreak | K::SoftLineBreak => {
                lines = lines.saturating_add(1).min(3);
                leading_space = 0;
                continuation = false;
                continue;
            }
            K::Eof => break,
            _ => {}
        }

        let split = groups.last().copied().unwrap_or(false);
        let comment = k == K::Comment;
        let slash = k == K::Continuation;
        if !comment
            && !slash
            && (split_after || (split && (closes(k) || matches!(raw, "for" | "if"))))
        {
            lines = lines.max(1);
        }
        if closes(k) {
            groups.pop().ok_or(Error::InvalidTree)?;
        }
        if continuation || lines > 0 || out.text.is_empty() {
            let mut level =
                (indents.len() as u64).checked_add(groups.len() as u64).ok_or(Error::Overflow)?;
            if groups.is_empty() {
                if comment && leading_space == 0 {
                    level = 0;
                } else if continuation || (comment && suite) {
                    level = level.checked_add(1).ok_or(Error::Overflow)?;
                } else if comment && let Ok(i) = indents.binary_search(&leading_space) {
                    // Comment-only lines precede the next statement's Dedent tokens.
                    level = (i as u64).checked_add(1).ok_or(Error::Overflow)?;
                }
            }
            // The escaped LF already starts this line. A section break here
            // would detach the target from its explicit continuation.
            if !continuation && !out.text.is_empty() {
                let max = if level == 0 { 3 } else { 2 };
                let breaks = lines.min(max).max(style.blank.saturating_add(1));
                out.repeat('\n', u64::from(breaks))?;
            }
            out.repeat(' ', level.checked_mul(4).ok_or(Error::Overflow)?)?;
            lines = 0;
        } else if comment {
            out.repeat(' ', 2)?;
        } else if style.space || slash {
            out.repeat(' ', 1)?;
        }
        leading_space = 0;
        continuation = slash;
        if slash {
            out.token(token, "\\")?;
            // Charge the escaped LF independently of the final physical LF.
            out.repeat('\n', 1)?;
        } else if comment {
            out.token(token, raw.trim_end_matches([' ', '\t']))?;
        } else {
            out.token(token, raw)?;
            if opens(k) {
                groups.try_reserve(1).map_err(|_| Error::Allocation)?;
                groups.push(style.split);
            }
            split_after = style.split || (split && k == K::Comma);
            suite = k == K::Colon && groups.is_empty();
        }
    }
    out.repeat('\n', 1)?;
    Ok(FormattedSource { text: out.text, ranges: out.ranges })
}
