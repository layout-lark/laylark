use laylark_diag::codes;

use super::{K, Lexer, Step, newline};
use crate::source::{Issue, Limit, Phase, span};

pub(super) struct Stack(Vec<(usize, usize)>);

impl Stack {
    pub(super) fn new() -> Self {
        Self(vec![(0, 0)])
    }

    pub(super) fn line_start(&mut self, lx: &mut Lexer<'_>) -> Step {
        let start = lx.at;
        let mut end = start;
        let mut width = 0;
        let mut alternate = 0;
        loop {
            match lx.bytes.get(end) {
                Some(b' ') => width += 1,
                Some(b'\t') => width = (width / 8 + 1) * 8,
                Some(0x0c) => {
                    width = 0;
                    alternate = 0;
                    end += 1;
                    continue;
                }
                _ => break,
            }
            alternate += 1;
            end += 1;
        }
        if end > start {
            lx.take(K::Space, end)?;
        }
        if end == lx.bytes.len() || lx.bytes[end] == b'#' || newline(lx.bytes, end) != 0 {
            return Ok(());
        }
        let (old_width, old_alt) = self.top();
        if width > old_width {
            if alternate <= old_alt {
                Self::bad(lx, start, end, "inconsistent use of tabs and spaces in indentation");
            }
            if self.0.len() > lx.limits.nesting as usize {
                return Err(Limit::new("syntax-nesting", end));
            }
            self.0.push((width, alternate));
            return lx.take(K::Indent, end);
        }
        while width < self.top().0 {
            self.0.pop();
            lx.take(K::Dedent, end)?;
        }
        let (new_width, new_alt) = self.top();
        if width != new_width {
            Self::bad(lx, start, end, "unindent does not match any outer indentation level");
        } else if alternate != new_alt {
            Self::bad(lx, start, end, "inconsistent use of tabs and spaces in indentation");
        }
        Ok(())
    }

    fn top(&self) -> (usize, usize) {
        *self.0.last().expect("base indentation")
    }

    pub(super) fn finish(&mut self, lx: &mut Lexer<'_>) -> Step {
        for _ in 1..self.0.len() {
            lx.take(K::Dedent, lx.at)?;
        }
        Ok(())
    }

    fn bad(lx: &mut Lexer<'_>, start: usize, end: usize, message: &'static str) {
        lx.issues.push(Issue {
            phase: Phase::Scan,
            code: codes::E1_2,
            span: span(start, end),
            message,
            suggestion: None,
            next_line: false,
            first_column: true,
        });
    }
}
