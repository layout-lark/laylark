use laylark_diag::{Diagnostic, ErrorCode, LineCol, Span, TextLoc};

use super::{Limits, Source, scalar};

/// The phase that reports the primary error. Within a phase, source order wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Encoding,
    Scan,
    Lexeme,
    GrammarLexeme,
    Tree,
}

pub(crate) struct Issue {
    pub(crate) phase: Phase,
    pub(crate) code: ErrorCode,
    pub(crate) span: Span,
    pub(crate) message: &'static str,
    pub(crate) suggestion: Option<&'static str>,
    pub(crate) next_line: bool,
    pub(crate) first_column: bool,
}

pub(crate) struct Issues {
    items: Vec<Issue>,
    max: usize,
}

impl Issues {
    pub(crate) fn first_phase(&self) -> Option<Phase> {
        self.items.first().map(|item| item.phase)
    }

    pub(crate) fn new(limits: Limits) -> Self {
        Self { items: Vec::new(), max: limits.diagnostics as usize }
    }

    pub(crate) fn push(&mut self, issue: Issue) {
        if self.items.len() == self.max {
            let last = self.items.last().expect("positive diagnostic limit");
            if (last.phase, last.span.start) <= (issue.phase, issue.span.start) {
                return;
            }
            self.items.pop();
        }
        let at = self
            .items
            .partition_point(|d| (d.phase, d.span.start) <= (issue.phase, issue.span.start));
        self.items.insert(at, issue);
    }

    pub(crate) fn finish(self, source: &Source) -> Vec<Diagnostic> {
        // Walk sorted byte endpoints once. A long line with many diagnostics costs one scan.
        let mut offsets: Vec<_> =
            self.items.iter().flat_map(|d| [d.span.start, d.span.end]).collect();
        offsets.sort_unstable();
        offsets.dedup();
        let mut cursor = Position::default();
        let coords: Vec<_> = offsets.iter().map(|&p| cursor.advance(source.bytes(), p)).collect();
        let at = |p| coords[offsets.binary_search(&p).expect("collected diagnostic endpoint")];
        self.items
            .into_iter()
            .map(|issue| {
                let mut start = at(issue.span.start);
                let mut end = at(issue.span.end);
                if issue.next_line
                    && !source.bytes().ends_with(b"\n")
                    && !source.bytes().ends_with(b"\r")
                {
                    start.line += 1;
                    end.line += 1;
                }
                if issue.first_column {
                    start.col = 1;
                    if issue.span.start == issue.span.end {
                        end = start;
                    }
                }
                let loc = TextLoc::new(source.path.clone(), issue.span, start, end);
                let d = Diagnostic::error(issue.code, issue.message).at(loc);
                match issue.suggestion {
                    Some(s) => d.with_suggestion(s),
                    None => d,
                }
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Position {
    pos: usize,
    scalar_end: usize,
    lines: u32,
    scalars: u32,
}

impl Position {
    pub(super) fn advance(&mut self, bytes: &[u8], offset: u32) -> LineCol {
        let end = offset as usize;
        while self.pos < end {
            if self.pos < self.scalar_end {
                self.pos = self.scalar_end.min(end);
                continue;
            }
            match bytes[self.pos] {
                b'\r' if bytes.get(self.pos + 1) == Some(&b'\n') => self.scalars += 1,
                b'\n' | b'\r' => {
                    self.lines += 1;
                    self.scalars = 0;
                }
                b if b.is_ascii() => self.scalars += 1,
                _ => {
                    let width =
                        scalar(bytes, self.pos).map_or_else(|invalid| invalid, char::len_utf8);
                    self.scalar_end = self.pos + width;
                    self.scalars += 1;
                }
            }
            self.pos += 1;
        }
        LineCol { line: self.lines + 1, col: self.scalars + 1 }
    }
}
