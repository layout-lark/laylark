use super::*;
use laylark_diag::{LineCol, Span, VPath};

pub(super) struct Line {
    pub dialect: Dialect,
    pub mega: bool,
    pub bus: (char, char),
    pub title: bool,
    pub text: String,
    pub loc: TextLoc,
}
fn language(s: &str, d: Dialect) -> Option<DialectSwitch> {
    let (word, rest) = s.split_once(char::is_whitespace)?;
    if d.key(word) != "simulator" {
        return None;
    }
    let (key, value) = rest.split_once('=')?;
    if d.key(key.trim()) != "lang" {
        return None;
    }
    let lang = value.trim_start().split(|c: char| !c.is_alphanumeric() && c != '_').next()?;
    match d.key(lang).as_str() {
        "spectre" => Some(DialectSwitch::Use(Dialect::Spectre)),
        "spice" => Some(DialectSwitch::Use(Dialect::Spice)),
        "" => None,
        _ => Some(DialectSwitch::Skip),
    }
}
enum DialectSwitch {
    Use(Dialect),
    Skip,
}

pub(super) fn lines(
    path: VPath,
    bytes: &[u8],
    mut d: Dialect,
    main: bool,
    // None marks a language boundary or EOF. Flush the previous logical
    // statement and validate its block before changing lexical rules.
    mut visit: impl FnMut(Option<Line>) -> Result<()>,
) -> Result<TextLoc> {
    let first = LineCol { line: 1, col: 1 };
    let root = TextLoc::new(path.clone(), Span { start: 0, end: 0 }, first, first);
    let len = u32::try_from(bytes.len()).map_err(|_| limit(&root, "limit:source-size"))?;
    let text = std::str::from_utf8(bytes).map_err(|e| {
        let prefix = std::str::from_utf8(&bytes[..e.valid_up_to()])
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let start = u32::try_from(e.valid_up_to()).unwrap_or(len);
        let end = e.error_len().and_then(|n| u32::try_from(n).ok()).map_or(len, |n| start + n);
        let pos = LineCol {
            line: u32::try_from(prefix.matches('\n').count() + 1).unwrap_or(u32::MAX),
            col: u32::try_from(prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1)
                .unwrap_or(u32::MAX),
        };
        d.error(
            &TextLoc::new(path.clone(), Span { start, end }, pos, pos),
            "encoding",
            "invalid UTF-8",
        )
    })?;
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut pending: Option<Line> = None;
    let mut continued = false;
    let mut skipping = false;
    let mut line = 1u32;
    while !rest.is_empty() {
        let start = len - u32::try_from(rest.len()).unwrap_or(len);
        let n = rest.find(['\r', '\n']).unwrap_or(rest.len());
        let raw = &rest[..n];
        rest = &rest[n..];
        rest = rest.strip_prefix("\r\n").or_else(|| rest.get(1..)).unwrap_or("");
        let end = start + u32::try_from(n).unwrap_or_default();
        let loc = TextLoc::new(
            path.clone(),
            Span { start, end },
            LineCol { line, col: 1 },
            LineCol { line, col: u32::try_from(raw.chars().count() + 1).unwrap_or(u32::MAX) },
        );
        line = line.saturating_add(1);
        let s = raw.trim();
        if let Some(switch) = language(s, d) {
            if continued {
                return Err(d.error(&loc, "continuation", "language switch inside a continuation"));
            }
            if pending.is_some() {
                visit(pending.take())?;
            }
            visit(None)?;
            skipping = match switch {
                DialectSwitch::Use(next) => {
                    d = next;
                    false
                }
                DialectSwitch::Skip => true,
            };
            continue;
        }
        if skipping {
            continue;
        }
        if s.starts_with('*') && !(d == Dialect::Cdl && s.starts_with("*.")) {
            continue;
        }
        let s = uncomment(s, d, &loc)?.trim();
        if s.is_empty() {
            continue;
        }
        let more = d == Dialect::Spectre && s.ends_with('\\');
        let s = if more { &s[..s.len() - 1] } else { s };
        if continued || s.starts_with('+') {
            let prev = pending
                .as_mut()
                .ok_or_else(|| d.error(&loc, "continuation", "orphan continuation"))?;
            prev.text
                .try_reserve(s.len().saturating_add(1))
                .map_err(|_| limit(&loc, "limit:netlist-memory"))?;
            if !prev.text.is_empty() {
                prev.text.push(' ');
            }
            let body = if continued { s } else { s.strip_prefix('+').unwrap_or(s) };
            prev.text.push_str(body.trim());
        } else {
            if pending.is_some() {
                visit(pending.take())?;
            }
            pending = Some(Line {
                dialect: d,
                mega: false,
                bus: ('<', '>'),
                title: main && d == Dialect::Spice && loc.start.line == 1,
                text: s.to_owned(),
                loc,
            })
        }
        continued = more;
    }
    if continued {
        return Err(d.error(
            pending.as_ref().map_or(&root, |l| &l.loc),
            "continuation",
            "dangling continuation",
        ));
    }
    if pending.is_some() {
        visit(pending)?;
    }
    visit(None)?;
    Ok(root)
}

fn uncomment<'a>(s: &'a str, d: Dialect, loc: &TextLoc) -> Result<&'a str> {
    let mut quote = None;
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None
            }
            continue;
        }
        match c {
            '"' => quote = Some(c),
            '\'' if d != Dialect::Spectre => quote = Some(c),
            '/' if d == Dialect::Spectre && s[i..].starts_with("//") => return Ok(&s[..i]),
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ';' if d != Dialect::Spectre && depth == 0 => return Ok(&s[..i]),
            '$' if d != Dialect::Spectre
                && depth == 0
                && (i == 0 || s[..i].ends_with(char::is_whitespace)) =>
            {
                let key = &s[i + 1..];
                let n = key
                    .find(|x: char| !x.is_alphanumeric() && !matches!(x, '_' | '.' | '$'))
                    .unwrap_or(key.len());
                if d != Dialect::Cdl || n == 0 || !key[n..].trim_start().starts_with('=') {
                    return Ok(&s[..i]);
                }
            }
            _ => (),
        }
    }
    if quote.is_some() {
        return Err(d.error(loc, "unclosed-quote", "unclosed quote"));
    }
    if depth > 0 && d != Dialect::Spectre {
        return Err(d.error(loc, "unclosed-brace", "unclosed brace"));
    }
    Ok(s)
}

pub(super) fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
}

fn words_vec<'a>(words: impl Iterator<Item = &'a str>, loc: &TextLoc) -> Result<Vec<&'a str>> {
    let mut out = Vec::new();
    for w in words {
        reserve(&mut out, 1, loc)?;
        out.push(w)
    }
    Ok(out)
}

/// H.4.1: consume one optional node group, independent of adjacent whitespace.
pub(super) fn spectre_words<'a>(s: &'a str, keyword: &str, loc: &TextLoc) -> Result<Vec<&'a str>> {
    let Some((before, rest)) = s.split_once('(') else {
        return words_vec(s.split_whitespace(), loc);
    };
    let bad = || Dialect::Spectre.error(loc, "bad-statement", "invalid node list");
    let (nodes, after) = rest.split_once(')').ok_or_else(bad)?;
    let header = keyword == "subckt";
    if nodes.contains('(')
        || after.contains(['(', ')'])
        || before.split_whitespace().count() != usize::from(header)
        || after.split_whitespace().count() != usize::from(!header)
    {
        return Err(bad());
    }
    words_vec(
        before.split_whitespace().chain(nodes.split_whitespace()).chain(after.split_whitespace()),
        loc,
    )
}

/// Keep whitespace inside positional expressions, including passive device values.
pub(super) fn words<'a>(s: &'a str, loc: &TextLoc) -> Result<Vec<&'a str>> {
    let mut quote = None;
    let mut depth = 0usize;
    words_vec(
        s.split(|c: char| {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else {
                match c {
                    '\'' | '"' => quote = Some(c),
                    '{' | '(' => depth += 1,
                    '}' | ')' => depth = depth.saturating_sub(1),
                    _ => return depth == 0 && c.is_whitespace(),
                }
            }
            false
        })
        .filter(|word| !word.is_empty()),
        loc,
    )
}

/// H.4.1 permits bare required names between two assignments.
pub(super) fn declaration<'a>(value: &'a str, loc: &TextLoc) -> Result<(&'a str, Vec<&'a str>)> {
    let mut expr = value;
    let mut required = Vec::new();
    while let Some((prefix, last)) = expr.rsplit_once(char::is_whitespace) {
        let prefix = prefix.trim_end();
        if !identifier(last)
            || prefix.ends_with([
                '+', '-', '*', '/', '^', '(', ',', '?', ':', '!', '<', '>', '=', '&', '|',
            ])
        {
            break;
        }
        reserve(&mut required, 1, loc)?;
        required.push(last);
        expr = prefix;
    }
    required.reverse();
    Ok((expr, required))
}

/// Find assignments only at word boundaries outside grouped expressions (G.2.7, H.2.6).
pub(super) fn split<'a>(
    s: &'a str,
    d: Dialect,
    loc: &TextLoc,
) -> Result<(&'a str, Vec<(&'a str, &'a str)>)> {
    let mut marks = Vec::new();
    let mut quote = None;
    let mut close = Vec::new();
    let mut boundary = true;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None
            }
            continue;
        }
        if boundary && close.is_empty() && (c.is_alphanumeric() || matches!(c, '_' | '$' | '.')) {
            let rest = &s[i..];
            let n = rest
                .find(|x: char| !x.is_alphanumeric() && !matches!(x, '_' | '$' | '.'))
                .unwrap_or(rest.len());
            let tail = rest[n..].trim_start();
            if tail.starts_with('=') && !tail.starts_with("==") {
                let key = &rest[..n];
                let key =
                    if d == Dialect::Cdl { key.strip_prefix('$').unwrap_or(key) } else { key };
                if !identifier(key) {
                    return Err(d.error(loc, "bad-parameter", "invalid parameter name"));
                }
                reserve(&mut marks, 1, loc)?;
                marks.push((i, key, s.len() - tail.len() + 1));
            }
        }
        boundary = c.is_whitespace();
        match c {
            '"' => quote = Some(c),
            '\'' if d != Dialect::Spectre => quote = Some(c),
            '(' | '{' => {
                reserve(&mut close, 1, loc)?;
                close.push(if c == '(' { ')' } else { '}' });
            }
            ')' | '}' if close.pop() != Some(c) => {
                return Err(d.error(
                    loc,
                    if marks.is_empty() { "delimiter" } else { "bad-expression" },
                    "unexpected closing delimiter",
                ));
            }
            _ => (),
        }
    }
    if quote.is_some() || !close.is_empty() {
        return Err(d.error(
            loc,
            if marks.is_empty() { "delimiter" } else { "bad-expression" },
            "unclosed delimiter",
        ));
    }
    let mut pairs = Vec::new();
    for (i, &(_, key, start)) in marks.iter().enumerate() {
        let end = marks.get(i + 1).map_or(s.len(), |m| m.0);
        let value = s[start..end].trim();
        if value.is_empty() {
            return Err(d.error(loc, "bad-param", "empty assignment"));
        }
        reserve(&mut pairs, 1, loc)?;
        pairs.push((key, value));
    }
    Ok((&s[..marks.first().map_or(s.len(), |m| m.0)], pairs))
}
