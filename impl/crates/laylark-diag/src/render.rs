//! Rendering diagnostics: terminal text in the style of rustc, and JSON in the shape of the
//! `diagnostics[]` of `eval-report.json` (toolchain.md 3.3, 4; appendix E.4.1).
//!
//! The core never renders: it hands [`Diagnostic`]s to the application, which renders them with
//! a [`Sources`] that knows how paths are shown and, for snippets, the source texts. Both
//! renderings are deterministic: the same diagnostic gives the same bytes on every platform.

use std::fmt::Write as _;

use crate::diagnostic::{Context, Diagnostic, Frame, Kind, PlacementStep, Value};
use crate::loc::{LineIndex, Loc};
use crate::path::VPath;

/// What the renderer needs to know about files.
pub trait Sources {
    /// Logical mount ID, independent of the terminal display name or directory.
    fn root_id(&self, _root: crate::RootId) -> Option<&str> {
        None
    }

    /// How a logical path is shown, e.g. relative to its root with the root's name in front.
    fn display(&self, path: &VPath) -> String;

    /// The text of a file, for source snippets; None leaves the snippet out.
    fn text(&self, _path: &VPath) -> Option<&str> {
        None
    }

    /// A reusable line index built from the same snapshot returned by `text(path)`.
    fn line_index(&self, _path: &VPath) -> Option<&LineIndex> {
        None
    }
}

/// Shows a path as `<root number>:<relative path>` and has no texts; for tests and as a
/// fallback.
pub struct PlainSources;

impl Sources for PlainSources {
    fn display(&self, path: &VPath) -> String {
        format!("{}:{}", path.root().0, path.rel())
    }
}

// ---------------------------------------------------------------------------------------------
// Text

/// Redact preflight diagnostics by construction. Only the registered reason,
/// step and pointer survive. The pointer must be constructed from JSON keys
/// and array indices, never from the submitted path value.
pub fn redacted(d: &Diagnostic) -> Diagnostic {
    if let Some(c @ Context::ConfigPreflight { .. }) = &d.context {
        let reason = match d.code {
            crate::Code::Error(code) => code.title(),
            _ => "configuration preflight failed",
        };
        return Diagnostic {
            message: reason.into(),
            loc: None,
            context: Some(c.clone()),
            suggestion: None,
            extra: Vec::new(),
            related: Vec::new(),
            kind: d.kind,
            code: d.code.clone(),
        };
    }
    d.clone()
}

/// The diagnostic as terminal text, ending in a newline.
pub fn to_text(d: &Diagnostic, sources: &dyn Sources) -> String {
    let mut out = String::new();
    let label = match d.kind {
        Kind::Error => "error",
        Kind::ResourceAbort => "resource abort",
        Kind::Warning => "warning",
        Kind::Hint => "hint",
        Kind::Adapter => "adapter",
        Kind::Cancelled => "cancelled",
    };
    let _ = writeln!(out, "{label}[{}]: {}", d.code, d.message);
    if let Some(loc) = &d.loc {
        let _ = writeln!(out, "  --> {}", loc_text(loc, sources));
        if let Loc::Text(t) = loc {
            snippet(&mut out, sources, &t.path, t.start.line, t.start.col, t.end);
        }
    }
    for (key, value) in &d.extra {
        let _ = writeln!(out, "   = {key}: {}", value_text(value, sources));
    }
    if let Some(s) = &d.suggestion {
        let _ = writeln!(out, "   = help: {s}");
    }
    for r in &d.related {
        let _ = writeln!(out, "   = note: {}: {}", loc_text(&r.loc, sources), r.note);
    }
    if let Some(c) = &d.context {
        context_text(&mut out, c, sources);
    }
    out
}

fn loc_text(loc: &Loc, sources: &dyn Sources) -> String {
    match loc {
        Loc::Text(t) => format!("{}:{}:{}", sources.display(&t.path), t.start.line, t.start.col),
        Loc::Binary { path, offset } => format!("{} at byte {offset}", sources.display(path)),
        Loc::File(path) => sources.display(path),
        Loc::Config { item } => format!("configuration item {item}"),
    }
}

/// The first line of the range, with carets under it.
fn snippet(
    out: &mut String,
    sources: &dyn Sources,
    path: &VPath,
    line: u32,
    col: u32,
    end: crate::LineCol,
) {
    let Some(text) = sources.text(path) else { return };
    let fallback;
    let index = match sources.line_index(path) {
        Some(index) => index,
        None => {
            fallback = LineIndex::new(text);
            &fallback
        }
    };
    let Some(span) = index.line_span(text, line) else { return };
    let Some(body) = text.get(span.start as usize..span.end as usize) else { return };
    let chars: Vec<char> = body.chars().collect();
    let first = (col.max(1) - 1) as usize;
    let last = if end.line == line { (end.col.max(1) - 1) as usize } else { chars.len() };
    // Tabs are shown as four spaces, in the line and under it.
    let width = |c: &char| if *c == '\t' { 4 } else { 1 };
    let shown: String =
        chars.iter().map(|c| if *c == '\t' { "    ".to_string() } else { c.to_string() }).collect();
    let pad: usize = chars.iter().take(first).map(width).sum();
    let marks: usize = chars.iter().skip(first).take(last.saturating_sub(first)).map(width).sum();
    let gutter = " ".repeat(line.to_string().len());
    let _ = writeln!(out, "{gutter} |");
    let _ = writeln!(out, "{line} | {shown}");
    let _ = writeln!(out, "{gutter} | {}{}", " ".repeat(pad), "^".repeat(marks.max(1)));
}

fn context_text(out: &mut String, c: &Context, sources: &dyn Sources) {
    let frames = |out: &mut String, title: &str, frames: &[Frame]| {
        let _ = writeln!(out, "   = {title}:");
        for f in frames {
            match &f.loc {
                Some(loc) => {
                    let _ = writeln!(out, "       {} ({})", f.name, loc_text(loc, sources));
                }
                None => {
                    let _ = writeln!(out, "       {}", f.name);
                }
            }
        }
        let _ = writeln!(out, "     placement path: not applicable");
    };
    match c {
        Context::ConfigPreflight { stage, json_pointer } => {
            let _ = writeln!(
                out,
                "   = configuration preflight step {} ({}): {json_pointer}",
                *stage as u8,
                stage.as_str()
            );
            let _ = writeln!(out, "     placement path: not applicable");
        }
        Context::ModuleLoad(f) => frames(out, "module load stack", f),
        Context::EntryCall(f) => frames(out, "entry call stack", f),
        Context::Generation(f) => frames(out, "generation call stack", f),
        Context::Placement { root, path } => {
            let _ = writeln!(out, "   = placement path from output root {root}:");
            for s in path {
                let _ = writeln!(out, "       {}", step_text(s, sources));
            }
        }
    }
}

fn step_text(s: &PlacementStep, sources: &dyn Sources) -> String {
    let element = s.element.map_or(String::new(), |(c, r)| format!(" [{c}, {r}]"));
    format!("{}{element} placed #{} at {}", s.structure, s.seq, loc_text(&s.loc, sources))
}

fn value_text(v: &Value, sources: &dyn Sources) -> String {
    match v {
        Value::Null => "none".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Str(s) => s.clone(),
        Value::Exact(e) => e.text.clone(),
        Value::Path(p) => sources.display(p),
        Value::List(items) => {
            let items: Vec<String> = items.iter().map(|i| value_text(i, sources)).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Map(items) => {
            let items: Vec<String> =
                items.iter().map(|(k, i)| format!("{k}: {}", value_text(i, sources))).collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// JSON
//
// One object per diagnostic, keys in a fixed order: kind, code, message, loc, context, extra,
// suggestion, related. Absent parts are null (loc, context, suggestion) or empty (extra,
// related). Integers are JSON numbers; exact numbers are {num, den, text} (appendix E.1).

/// The diagnostic as one line of JSON, without a line break.
pub fn to_json(d: &Diagnostic, sources: &dyn Sources) -> String {
    let mut out = String::new();
    out.push_str("{\"kind\":");
    string(&mut out, d.kind.as_str());
    out.push_str(",\"code\":");
    string(&mut out, d.code.as_str());
    out.push_str(",\"message\":");
    string(&mut out, &d.message);
    out.push_str(",\"loc\":");
    match &d.loc {
        Some(loc) => loc_json(&mut out, loc, sources),
        None => out.push_str("null"),
    }
    out.push_str(",\"context\":");
    match &d.context {
        Some(c) => context_json(&mut out, c, sources),
        None => out.push_str("null"),
    }
    out.push_str(",\"extra\":");
    map_json(&mut out, &d.extra, sources);
    out.push_str(",\"suggestion\":");
    match &d.suggestion {
        Some(s) => string(&mut out, s),
        None => out.push_str("null"),
    }
    out.push_str(",\"related\":[");
    for (i, r) in d.related.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"loc\":");
        loc_json(&mut out, &r.loc, sources);
        out.push_str(",\"note\":");
        string(&mut out, &r.note);
        out.push('}');
    }
    out.push_str("]}");
    out
}

fn path_fields(out: &mut String, path: &VPath, sources: &dyn Sources) {
    if let Some(id) = sources.root_id(path.root()) {
        out.push_str(r#""root":"#);
        string(out, id);
        out.push_str(r#","file":"#);
        string(out, path.rel());
        return;
    }
    out.push_str("\"file\":");
    string(out, &sources.display(path));
    let _ = write!(out, ",\"root\":{},\"rel\":", path.root().0);
    string(out, path.rel());
}

fn loc_json(out: &mut String, loc: &Loc, sources: &dyn Sources) {
    match loc {
        Loc::Text(t) => {
            out.push_str("{\"type\":\"text\",");
            path_fields(out, &t.path, sources);
            let _ = write!(
                out,
                ",\"line\":{},\"col\":{},\"end_line\":{},\"end_col\":{},\"start_byte\":{},\"end_byte\":{}}}",
                t.start.line, t.start.col, t.end.line, t.end.col, t.span.start, t.span.end
            );
        }
        Loc::Binary { path, offset } => {
            out.push_str("{\"type\":\"binary\",");
            path_fields(out, path, sources);
            let _ = write!(out, ",\"offset\":{offset}}}");
        }
        Loc::File(path) => {
            out.push_str("{\"type\":\"file\",");
            path_fields(out, path, sources);
            out.push('}');
        }
        Loc::Config { item } => {
            out.push_str("{\"type\":\"config\",\"item\":");
            string(out, item);
            out.push('}');
        }
    }
}

fn context_json(out: &mut String, c: &Context, sources: &dyn Sources) {
    out.push_str("{\"kind\":");
    string(out, c.kind_str());
    match c {
        Context::ConfigPreflight { stage, json_pointer } => {
            let _ = write!(
                out,
                r#","stage":"{}","step":{},"json_pointer":"#,
                stage.as_str(),
                *stage as u8
            );
            string(out, json_pointer);
            out.push_str(r#","placement_path":"not_applicable"}"#);
        }
        Context::ModuleLoad(f) | Context::EntryCall(f) | Context::Generation(f) => {
            out.push_str(",\"stack\":[");
            for (i, frame) in f.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"name\":");
                string(out, &frame.name);
                out.push_str(",\"loc\":");
                match &frame.loc {
                    Some(loc) => loc_json(out, loc, sources),
                    None => out.push_str("null"),
                }
                out.push('}');
            }
            out.push_str("],\"placement_path\":\"not_applicable\"}");
        }
        Context::Placement { root, path } => {
            out.push_str(",\"root\":");
            string(out, root);
            out.push_str(",\"placement_path\":[");
            for (i, s) in path.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"loc\":");
                loc_json(out, &s.loc, sources);
                let _ = write!(out, ",\"seq\":{},\"element\":", s.seq);
                match s.element {
                    Some((c, r)) => {
                        let _ = write!(out, "[{c},{r}]");
                    }
                    None => out.push_str("null"),
                }
                out.push_str(",\"structure\":");
                string(out, &s.structure);
                out.push('}');
            }
            out.push_str("]}");
        }
    }
}

fn map_json(out: &mut String, items: &[(String, Value)], sources: &dyn Sources) {
    out.push('{');
    for (i, (k, v)) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        string(out, k);
        out.push(':');
        value_json(out, v, sources);
    }
    out.push('}');
}

fn value_json(out: &mut String, v: &Value, sources: &dyn Sources) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(n) => {
            let _ = write!(out, "{n}");
        }
        Value::Str(s) => string(out, s),
        Value::Exact(e) => {
            out.push_str("{\"num\":");
            string(out, &e.num);
            out.push_str(",\"den\":");
            string(out, &e.den);
            out.push_str(",\"text\":");
            string(out, &e.text);
            out.push('}');
        }
        Value::Path(p) => {
            out.push('{');
            path_fields(out, p, sources);
            out.push('}');
        }
        Value::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                value_json(out, item, sources);
            }
            out.push(']');
        }
        Value::Map(items) => map_json(out, items, sources),
    }
}

/// A JSON string: `"` and `\` escaped, control characters as `\n`, `\r`, `\t` or `\u00XX`,
/// everything else as UTF-8.
pub fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
