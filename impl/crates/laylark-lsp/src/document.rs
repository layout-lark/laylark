//! Open in-memory snapshots and zero-based UTF-16 coordinates.
use std::fmt::{self, Write};

use laylark_diag::{Diagnostic, LineIndex, Loc, RootId, Span, VPath, render};
use laylark_syntax::{Import, LoadPath, ParsedFile, Resolution, Source, parse_v2, resolve};

use crate::wire::{Buffer, Quoted};
use crate::{LIMIT, PARAMS, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, r#"{{"line":{},"character":{}}}"#, self.line, self.character)
    }
}

/// Return None for a non-boundary byte. CRLF is a single line break.
pub fn position(text: &str, byte: u32) -> Option<Position> {
    at_byte(text, &LineIndex::new(text), byte)
}

fn at_byte(text: &str, index: &LineIndex, byte: u32) -> Option<Position> {
    text.get(..byte as usize)?;
    let line = index.line_col(text, byte).line;
    let span = index.line_span(text, line)?;
    let prefix = text.get(span.start as usize..byte.min(span.end) as usize)?;
    Some(Position {
        line: line.checked_sub(1)?,
        character: u32::try_from(prefix.encode_utf16().count()).ok()?,
    })
}

/// Clamp overlong columns to the line end. Reject split surrogate pairs.
pub fn byte_offset(text: &str, position: Position) -> Option<u32> {
    at_position(text, &LineIndex::new(text), position)
}

fn at_position(text: &str, index: &LineIndex, position: Position) -> Option<u32> {
    let line = index.line_span(text, position.line.checked_add(1)?)?;
    let mut units = position.character as usize;
    for (at, c) in text.get(line.start as usize..line.end as usize)?.char_indices() {
        if units == 0 {
            return line.start.checked_add(u32::try_from(at).ok()?);
        }
        units = units.checked_sub(c.len_utf16())?;
    }
    Some(line.end)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Range(Position, Position);

impl Range {
    pub(crate) fn new(text: &str, lines: &LineIndex, span: Span) -> Result<Self> {
        Ok(Self(
            at_byte(text, lines, span.start).ok_or(PARAMS)?,
            at_byte(text, lines, span.end).ok_or(PARAMS)?,
        ))
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, r#"{{"start":{},"end":{}}}"#, self.0, self.1)
    }
}

pub(crate) struct Document {
    pub uri: String,
    // Physical overlay keys under all overlapping host grants. The source
    // path independently identifies the logical module used for imports.
    pub paths: Vec<VPath>,
    pub root: String,
    pub version: i32,
    pub source: Source,
    pub blob: laylark_host::Blob,
    lines: LineIndex,
}

pub(crate) struct Analysis {
    pub file: ParsedFile,
    pub resolution: Option<Resolution>,
}

impl Document {
    pub(crate) fn new(uri: &str, version: i32, text: &str) -> Result<Self> {
        let path = crate::workspace::standalone_path(uri).ok_or(PARAMS)?;
        let mut key = String::new();
        key.try_reserve_exact(uri.len())?;
        key.push_str(uri);
        let blob: laylark_host::Blob = text.as_bytes().into();
        Ok(Self {
            uri: key,
            paths: Vec::new(),
            root: "workspace".into(),
            version,
            source: Source::new(path, blob.clone()),
            blob,
            lines: LineIndex::new(text),
        })
    }

    pub(crate) fn text(&self) -> Result<&str> {
        std::str::from_utf8(self.source.bytes()).map_err(|_| PARAMS)
    }

    pub(crate) fn offset(&self, cursor: Position) -> Result<u32> {
        at_position(self.text()?, &self.lines, cursor).ok_or(PARAMS)
    }

    pub(crate) fn range(&self, span: Span) -> Result<Range> {
        Range::new(self.text()?, &self.lines, span)
    }

    pub(crate) fn analyze(&self) -> Analysis {
        let mut file = parse_v2(self.source.clone(), &Default::default());
        let resolution = match file.module().map(|m| resolve(m, &Default::default())) {
            Some(Ok(r)) => Some(r),
            Some(Err(error)) => {
                file.diagnostic = Some(error);
                None
            }
            None => None,
        };
        Analysis { file, resolution }
    }

    fn location(&self, loc: Option<&Loc>) -> Result<Range> {
        match loc {
            // A bad byte in a closed dependency maps to the start of U+FFFD.
            Some(Loc::Text(t)) => self
                .range(t.span)
                .or_else(|_| self.range(Span { start: t.span.start, end: t.span.start })),
            _ => self.range(Span { start: 0, end: 0 }),
        }
    }

    // Only refine the range of an error already raised by I-10. An invalid
    // path in a later statement must not hide an earlier execution failure.
    fn load_range(&self, d: &Diagnostic) -> Option<Range> {
        if !matches!(d.code.as_str(), "E4-1" | "E4-9") {
            return None;
        }
        let Loc::Text(loc) = d.loc.as_ref()? else { return None };
        let file = parse_v2(self.source.clone(), &Default::default());
        let ast = file.ast.as_ref()?;
        for Import::Load { statement, path, .. } in &ast.info().imports {
            if ast.statement(*statement).head.span != loc.span {
                continue;
            }
            let raw = crate::browse::literal(ast, *path)?;
            let normalized = LoadPath::parse(raw).and_then(|p| p.canonical_from_path(&loc.path));
            if normalized.is_none() || d.code.as_str() == "E4-9" {
                return self.range(ast.expression(*path).head.span).ok();
            }
        }
        None
    }

    pub(crate) fn diagnostic(
        &self,
        out: &mut Buffer,
        d: &Diagnostic,
        project: Option<&crate::reports::Reports<'_>>,
    ) -> Result<()> {
        let range = match project.and_then(|_| self.load_range(d)) {
            Some(range) => range,
            None => self.location(d.loc.as_ref())?,
        };
        let severity = match d.kind {
            laylark_diag::Kind::Warning => 2,
            laylark_diag::Kind::Hint => 4,
            _ => 1,
        };
        write!(
            out,
            r#"{{"range":{range},"severity":{severity},"source":"laylark","code":{},"message":{}"#,
            Quoted(d.code.as_str()),
            Quoted(&d.message)
        )?;
        if !d.related.is_empty() {
            out.write_str(",\"relatedInformation\":[")?;
            for (i, r) in d.related.iter().enumerate() {
                if i != 0 {
                    out.write_char(',')?;
                }
                let other = if let (Some(reports), Loc::Text(loc)) = (project, &r.loc) {
                    reports.document(reports.snapshot.physical(&loc.path)?)?
                } else {
                    None
                };
                let target = other.as_deref().unwrap_or(self);
                write!(
                    out,
                    r#"{{"location":{{"uri":{},"range":{}}},"message":{}}}"#,
                    Quoted(&target.uri),
                    target.location(Some(&r.loc))?,
                    Quoted(&r.note)
                )?;
            }
            out.write_char(']')?;
        }
        // Preserve the full I-00 context, suggestions and source coordinates
        // separately from the UTF-16 ranges used by the editor.
        let sources: &dyn render::Sources = match project {
            Some(r) => r.workspace,
            None => self,
        };
        write!(out, ",\"data\":{}}}", render::to_json(d, sources))?;
        Ok(())
    }

    pub(crate) fn publish(
        &self,
        diagnostic: Option<&Diagnostic>,
        output: &mut Buffer,
    ) -> Result<()> {
        let mut body = Buffer::default();
        write!(
            body,
            r#"{{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{{"uri":{},"version":{},"diagnostics":["#,
            Quoted(&self.uri),
            self.version
        )?;
        if let Some(d) = diagnostic {
            self.diagnostic(&mut body, d, None)?;
        }
        body.write_str("]}}")?;
        output.frame(&body.0)
    }

    pub(crate) fn formatting(&self, out: &mut Buffer) -> Result<()> {
        let formatted = match laylark_fmt::format_source(&self.source, &Default::default()) {
            Err(laylark_fmt::FormatError::Syntax(d))
                if d.kind != laylark_diag::Kind::ResourceAbort =>
            {
                return Ok(out.write_str("[]")?);
            }
            Err(_) => return Err(LIMIT),
            Ok(s) => s,
        };
        if formatted == self.text()? {
            out.write_str("[]")?;
        } else {
            let end = u32::try_from(self.source.bytes().len()).map_err(|_| LIMIT)?;
            write!(
                out,
                r#"[{{"range":{},"newText":{}}}]"#,
                self.range(Span { start: 0, end })?,
                Quoted(&formatted)
            )?;
        }
        Ok(())
    }
}

impl render::Sources for Document {
    fn root_id(&self, _: RootId) -> Option<&str> {
        Some(&self.root)
    }

    fn display(&self, _: &VPath) -> String {
        self.uri.clone()
    }
}
