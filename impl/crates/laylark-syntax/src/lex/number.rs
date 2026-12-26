use laylark_diag::codes;

use super::{K, Lexer, Step, identifier};
use crate::source::{Issue, Limit, Phase, scalar, span};

// The prototype bounds the written exponent before attempting exact construction.
const MAX_EXPONENT: u32 = 100_000;

impl Lexer<'_> {
    pub(super) fn number(&mut self) -> Step {
        let start = self.at;
        let b = self.bytes;
        let (mut end, mut problem, exp) = match (b[start], b.get(start + 1).copied()) {
            (b'0', Some(b'b' | b'B')) => (start + 2, Some("binary literals are not allowed"), None),
            (b'0', Some(b'x' | b'X')) => radix_digits(b, start + 2, u8::is_ascii_hexdigit),
            (b'0', Some(b'o' | b'O')) => radix_digits(b, start + 2, |c| matches!(c, b'0'..=b'7')),
            _ => decimal(b, start),
        };
        let digits_end = end;
        while end < b.len() {
            match scalar(b, end) {
                Ok(c) if identifier::rest(c) => end += c.len_utf8(),
                _ => break,
            }
        }
        if problem.is_none() && end > digits_end {
            if matches!(
                &b[digits_end..end],
                b"in" | b"is" | b"not" | b"if" | b"else" | b"and" | b"or" | b"for"
            ) {
                // A separate keyword can touch the end of a number, as in `0in xs`.
                end = digits_end;
            } else {
                problem = Some("invalid suffix on a numeric literal");
            }
        }
        if let Some(message) = problem {
            let suggestion = matches!(b.get(start..start + 2), Some(b"0b" | b"0B"))
                .then_some("use int(\"...\", 2) or int(\"0b...\", 0)");
            let suffix = &b[digits_end..end];
            let phase = if suggestion.is_some()
                || matches!(suffix, b"j" | b"J")
                || (suffix.first() == Some(&b'_') && suffix.get(1).is_some_and(u8::is_ascii_digit))
            {
                Phase::Lexeme
            } else {
                Phase::GrammarLexeme
            };
            self.issues.push(Issue {
                phase,
                code: codes::E1_2,
                span: span(start, end),
                message,
                suggestion,
                next_line: false,
                first_column: false,
            });
        } else if let Some((lo, hi)) = exp {
            let mut value = 0u32;
            for &digit in &b[lo..hi] {
                value = value * 10 + u32::from(digit - b'0');
                if value > MAX_EXPONENT {
                    return Err(Limit::new("syntax-exponent", start));
                }
            }
        }
        self.take(K::Number, end)
    }
}

type Number = (usize, Option<&'static str>, Option<(usize, usize)>);

fn radix_digits(b: &[u8], start: usize, test: impl Fn(&u8) -> bool) -> Number {
    let end = take_digits(b, start, test);
    (end, (end == start).then_some("expected digits after the radix prefix"), None)
}

fn decimal(b: &[u8], start: usize) -> Number {
    let whole = take_digits(b, start, u8::is_ascii_digit);
    let dot = b.get(whole) == Some(&b'.');
    let end = if dot { take_digits(b, whole + 1, u8::is_ascii_digit) } else { whole };
    if matches!(b.get(end), Some(b'e' | b'E')) && !b[end..].starts_with(b"else") {
        let mut power = end + 1;
        if matches!(b.get(power), Some(b'+' | b'-')) {
            power += 1;
        }
        let end = take_digits(b, power, u8::is_ascii_digit);
        return (end, (end == power).then_some("expected a decimal exponent"), Some((power, end)));
    }
    let problem = (!dot && b[start] == b'0' && whole > start + 1)
        .then_some("leading zeros are not allowed in a decimal integer");
    (end, problem, None)
}

fn take_digits(b: &[u8], mut at: usize, test: impl Fn(&u8) -> bool) -> usize {
    while b.get(at).is_some_and(&test) {
        at += 1;
    }
    at
}
