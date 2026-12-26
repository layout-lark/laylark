//! Where a diagnostic points (spec 20.2.2 item 2).
//!
//! In a text file (a `.lyk` source, a netlist) a location is a byte range plus the line and
//! column of each end. Lines count from 1 and end at `\n`, `\r\n` or `\r` (spec 1.1.1).
//! Columns count from 1 in Unicode scalar values, as the prototype does (`source.char_col`);
//! the spec does not say which unit, see ISSUES.md. A language server wanting UTF-16 columns
//! converts from the byte range with [`LineIndex`].
//!
//! Text offsets are `u32`: source snapshots must be smaller than 4 GiB. A [`LineIndex`]
//! holds one `u32` per line. Binary offsets are absolute `u64` positions.

use crate::path::VPath;

/// A line and a column, both counted from 1; the column in Unicode scalar values.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LineCol {
    pub line: u32,
    pub col: u32,
}

/// A byte range in a file as read, `start..end`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

/// A range of a text file.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct TextLoc {
    pub path: VPath,
    pub span: Span,
    pub start: LineCol,
    pub end: LineCol,
}

impl TextLoc {
    pub fn root(&self) -> crate::RootId {
        self.path.root()
    }
    /// A range whose lines and columns the caller already knows.
    ///
    /// For malformed UTF-8, anchor the bad bytes at the line and column after the valid
    /// prefix. For a parser's compatibility line beyond EOF, use an empty span at the end
    /// of the original snapshot with the caller-supplied line and column.
    pub fn new(path: VPath, span: Span, start: LineCol, end: LineCol) -> TextLoc {
        TextLoc { path, span, start, end }
    }

    /// A range of `text`, the contents of `path`, with lines and columns from `index`.
    pub fn of(path: VPath, text: &str, index: &LineIndex, span: Span) -> TextLoc {
        let start = index.line_col(text, span.start);
        let end = index.line_col(text, span.end);
        TextLoc { path, span, start, end }
    }
}

/// Where a diagnostic points.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Loc {
    /// A range of a text file: a source file or a netlist.
    Text(TextLoc),
    /// A zero-based absolute byte offset in a binary file, such as an external GDS library.
    /// A truncated record points to its start. An absent record at EOF points to file length.
    #[non_exhaustive]
    Binary { path: VPath, offset: u64 },
    /// A file or directory as a whole: a package root, a lockfile, a missing file.
    File(VPath),
    /// An item of the evaluation configuration, e.g. `gds_search_paths[1]`.
    #[non_exhaustive]
    Config { item: String },
}

impl Loc {
    pub fn root(&self) -> Option<crate::RootId> {
        self.path().map(VPath::root)
    }
    /// A zero-based absolute byte offset in the original binary file.
    pub fn binary(path: VPath, offset: u64) -> Loc {
        Loc::Binary { path, offset }
    }

    /// An item of the evaluation configuration.
    pub fn config(item: impl Into<String>) -> Loc {
        Loc::Config { item: item.into() }
    }

    /// The file this location is in, if any.
    pub fn path(&self) -> Option<&VPath> {
        match self {
            Loc::Text(t) => Some(&t.path),
            Loc::Binary { path, .. } | Loc::File(path) => Some(path),
            Loc::Config { .. } => None,
        }
    }
}

impl From<TextLoc> for Loc {
    fn from(t: TextLoc) -> Loc {
        Loc::Text(t)
    }
}

/// Where each line of a text starts, to turn byte offsets into lines and columns.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LineIndex {
    /// Byte offset of the start of each line; the first is 0.
    starts: Vec<u32>,
}

impl LineIndex {
    /// The lines of `text`, ended by `\n`, `\r\n` or `\r`.
    pub fn new(text: &str) -> LineIndex {
        let b = text.as_bytes();
        let mut starts = vec![0];
        let mut i = 0;
        while i < b.len() {
            let end = match b[i] {
                b'\n' => i + 1,
                b'\r' if b.get(i + 1) == Some(&b'\n') => i + 2,
                b'\r' => i + 1,
                _ => {
                    i += 1;
                    continue;
                }
            };
            starts.push(offset(end));
            i = end;
        }
        LineIndex { starts }
    }

    /// The number of lines; a text ending in a line break has an empty last line.
    pub fn line_count(&self) -> u32 {
        offset(self.starts.len())
    }

    /// The line and column of a byte offset of `text` (the text the index was built from). An
    /// offset inside a line break or a UTF-8 sequence counts the characters before it; an
    /// offset past the end is taken as the end.
    pub fn line_col(&self, text: &str, at: u32) -> LineCol {
        let at = at.min(offset(text.len()));
        let line = self.starts.partition_point(|&s| s <= at).max(1) - 1;
        let start = self.starts[line] as usize;
        let upto = &text.as_bytes()[start..at as usize];
        // Count scalar values: every byte that does not continue a UTF-8 sequence starts one.
        let col = upto.iter().filter(|&&b| b & 0xC0 != 0x80).count();
        LineCol { line: offset(line) + 1, col: offset(col) + 1 }
    }

    /// The byte range of a line (counted from 1) without its line break; None past the end.
    pub fn line_span(&self, text: &str, line: u32) -> Option<Span> {
        let i = usize::try_from(line).ok()?.checked_sub(1)?;
        let start = *self.starts.get(i)?;
        let next = self.starts.get(i + 1).copied().unwrap_or(offset(text.len()));
        let body = text.as_bytes().get(start as usize..next as usize)?;
        let brk = if body.ends_with(b"\r\n") {
            2
        } else {
            usize::from(body.ends_with(b"\n") || body.ends_with(b"\r"))
        };
        Some(Span { start, end: next - offset(brk) })
    }
}

/// A length or index as a `u32` offset; texts are under 4 GiB (module docs), so this saturates
/// only on inputs that were refused anyway.
fn offset(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lc(line: u32, col: u32) -> LineCol {
        LineCol { line, col }
    }

    /// spec 1.1.1: `\n`, `\r\n` and `\r` all end a line.
    #[test]
    fn lines_end_at_every_kind_of_break() {
        let t = "a\nbc\r\nd\re";
        let ix = LineIndex::new(t);
        assert_eq!(ix.line_count(), 4);
        assert_eq!(ix.line_col(t, 0), lc(1, 1));
        assert_eq!(ix.line_col(t, 2), lc(2, 1));
        assert_eq!(ix.line_col(t, 3), lc(2, 2));
        assert_eq!(ix.line_col(t, 6), lc(3, 1));
        assert_eq!(ix.line_col(t, 7), lc(3, 2));
        assert_eq!(ix.line_col(t, 8), lc(4, 1));
        assert_eq!(ix.line_col(t, 9), lc(4, 2));
        assert_eq!(ix.line_col(t, 99), lc(4, 2));
        assert_eq!(ix.line_span(t, 2), Some(Span { start: 2, end: 4 }));
        assert_eq!(ix.line_span(t, 3), Some(Span { start: 6, end: 7 }));
        assert_eq!(ix.line_span(t, 4), Some(Span { start: 8, end: 9 }));
        assert_eq!(ix.line_span(t, 5), None);
        assert_eq!(ix.line_span(t, 0), None);
    }

    /// Columns count Unicode scalar values, like the prototype's `source.char_col`.
    #[test]
    fn columns_count_characters_not_bytes() {
        let t = "x = \"é中😀\" + y\n";
        let ix = LineIndex::new(t);
        let y = u32::try_from(t.find('y').unwrap()).unwrap();
        assert_eq!(ix.line_col(t, y), lc(1, 13));
        assert_eq!(LineIndex::new("").line_col("", 0), lc(1, 1));
    }

    #[test]
    fn text_locations_carry_both_ends() {
        let t = "a\n  place(b)\n";
        let ix = LineIndex::new(t);
        let path = VPath::new(crate::RootId(0), "top.lyk").unwrap();
        let loc = TextLoc::of(path, t, &ix, Span { start: 4, end: 12 });
        assert_eq!((loc.start, loc.end), (lc(2, 3), lc(2, 11)));
    }
}
