//! File-local selection and include syntax (G.6, H.6).
use super::*;
use crate::lex::Line;
use laylark_diag::VPath;

fn unquote(s: &str) -> &str {
    for q in ['\'', '"'] {
        if let Some(path) = s.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return path;
        }
    }
    s
}

fn split(line: &Line) -> (String, &str) {
    let cut = line
        .text
        .find(|c: char| c.is_whitespace() || (line.dialect == Dialect::Spectre && c == '('))
        .unwrap_or(line.text.len());
    let (head, rest) = line.text.split_at(cut);
    (line.dialect.key(head), rest.trim())
}

/// H.1.2. Skip nonstructural statements before interpreting include and
/// section directives. Keep names in structural headers out of this test.
fn simulation(cmd: &str, rest: &str, loc: &TextLoc, selected: bool) -> Result<bool> {
    if matches!(
        cmd,
        "parameters"
            | "subckt"
            | "inline"
            | "ends"
            | "global"
            | "include"
            | "section"
            | "endsection"
            | "library"
            | "endlibrary"
            | "model"
            | "if"
            | "else"
            | "paramset"
            | "real"
            | "function"
            | "export"
            | "subcktmodel"
    ) || cmd.starts_with('.')
    {
        return Ok(false);
    }
    if rest.starts_with('(') {
        return Ok(false);
    }
    let direct = matches!(
        cmd,
        "save"
            | "ahdl_include"
            | "statistics"
            | "montecarlo"
            | "altergroup"
            | "sweep"
            | "simulatorOptions"
            | "options"
            | "saveOptions"
    );
    let kind = rest.split_whitespace().next().unwrap_or_default();
    if !direct {
        if !analysis(kind) {
            return Ok(false);
        }
        let tail = rest[kind.len()..].trim_start();
        // Extra positional tokens are nodes and a master, even if the
        // first node happens to be named after an analysis.
        let key_end = tail
            .find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.'))
            .unwrap_or(tail.len());
        if tail.is_empty() {
            // Resolve ambiguous two-word statements against forward declarations.
            return Ok(matches!(kind, "montecarlo" | "altergroup" | "sweep"));
        }
        if !tail.starts_with('{')
            && (key_end == 0 || !tail[key_end..].trim_start().starts_with('='))
        {
            return Ok(false);
        }
    }
    let options =
        matches!(cmd, "simulatorOptions" | "options" | "saveOptions") || kind == "options";
    if selected
        && options
        && lex::split(rest, Dialect::Spectre, loc)?
            .1
            .iter()
            .any(|(key, _)| matches!(*key, "scale" | "scalem"))
    {
        return Err(Dialect::Spectre.error(loc, "scale-option", "unsupported scale"));
    }
    Ok(true)
}

pub(super) fn analysis(kind: &str) -> bool {
    matches!(
        kind,
        "options"
            | "tran"
            | "ac"
            | "dc"
            | "noise"
            | "sp"
            | "xf"
            | "pss"
            | "pac"
            | "pnoise"
            | "pxf"
            | "psp"
            | "qpss"
            | "qpac"
            | "qpnoise"
            | "qpxf"
            | "qpsp"
            | "hb"
            | "hbac"
            | "hbnoise"
            | "hbsp"
            | "envlp"
            | "stb"
            | "sens"
            | "fourier"
            | "info"
            | "set"
            | "shell"
            | "alter"
            | "altergroup"
            | "check"
            | "checklimit"
            | "dcmatch"
            | "loadpull"
            | "reliability"
            | "sweep"
            | "montecarlo"
            | "uti"
            | "pz"
            | "pstb"
            | "hbxf"
            | "hbstb"
            | "sparam"
            | "stbmargin"
            | "dcmismatch"
            | "spnoise"
            | "rnoise"
            | "rapidip3"
            | "captab"
            | "dcOp"
            | "tdr"
            | "et"
            | "assert"
    )
}

fn brace_depth(text: &str, mut depth: u64) -> u64 {
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '{' if !quoted => depth += 1,
            '}' if !quoted => depth = depth.saturating_sub(1),
            _ => (),
        }
    }
    depth
}

fn unclosed(d: Dialect, loc: &TextLoc) -> Box<Diagnostic> {
    if d == Dialect::Spectre {
        d.error(loc, "unclosed-brace", "unclosed Spectre block")
    } else {
        d.error(loc, "unclosed-control", "unclosed .control block")
    }
}

/// Check the whole section directory before expanding any selected include.
pub(super) fn selected(
    path: VPath,
    bytes: &[u8],
    initial: Dialect,
    section: Option<&str>,
    site: Option<&TextLoc>,
) -> Result<(TextLoc, Vec<Line>)> {
    let mut names = BTreeSet::new();
    let mut active: Option<(String, TextLoc)> = None;
    let mut output = Vec::new();
    let mut block: Option<(Dialect, TextLoc, u64)> = None;
    let mut pending_block = false;
    let mut mega = false;
    let mut bus = ('<', '>');
    let root = lex::lines(path, bytes, initial, site.is_none(), |event| {
        let Some(mut line) = event else {
            pending_block = false;
            if let Some((d, loc, _)) = &block {
                return Err(unclosed(*d, loc));
            }
            return Ok(());
        };
        let d = line.dialect;
        let (cmd, rest) = split(&line);
        let spectre = d == Dialect::Spectre;
        let start = if spectre {
            cmd == "section"
        } else {
            cmd == ".lib" && lex::words(rest, &line.loc)?.len() == 1
        };
        let end = if spectre { cmd == "endsection" } else { cmd == ".endl" };
        if let Some((opened, loc, depth)) = &mut block {
            if start || end {
                return Err(unclosed(*opened, loc));
            }
            if spectre {
                *depth = brace_depth(&line.text, *depth);
                if *depth == 0 {
                    block = None
                }
            } else if cmd == ".endc" {
                block = None
            }
            return Ok(());
        }
        if !spectre && cmd == ".control" {
            block = Some((d, line.loc, 0));
            return Ok(());
        }
        let selected = active.as_ref().map(|(name, _)| name.as_str()) == section;
        let standalone = pending_block && line.text.starts_with('{');
        pending_block = false;
        if spectre && (standalone || simulation(&cmd, rest, &line.loc, selected)? || cmd == "model")
        {
            let depth = brace_depth(&line.text, 0);
            if depth > 0 {
                block = Some((d, line.loc.clone(), depth))
            }
            pending_block = depth == 0 && !line.text.contains('{');
            if cmd != "model" {
                return Ok(());
            }
        }
        if spectre && matches!(cmd.as_str(), "library" | "endlibrary") {
            return Ok(());
        }
        if start {
            if active.is_some() {
                return Err(d.error(&line.loc, "nested-section", "nested library section"));
            }
            if rest.split_whitespace().count() != 1 || unquote(rest) != rest {
                return Err(d.error(
                    &line.loc,
                    if spectre { "bad-section" } else { "lib-without-section" },
                    "expected a section name",
                ));
            }
            let name = d.name(rest);
            if !names.insert(name.clone()) {
                return Err(d.error(&line.loc, "duplicate-section", name));
            }
            active = Some((name, line.loc));
        } else if end {
            let Some((name, _)) = active.take() else {
                return Err(d.error(&line.loc, "section-mismatch", "no open section"));
            };
            if !rest.is_empty() && d.name(rest) != name {
                return Err(d.error(&line.loc, "section-mismatch", name));
            }
        } else if selected {
            // A directive in another library section must not change this selection.
            if d == Dialect::Cdl {
                match cmd.as_str() {
                    "*.mega" => {
                        mega = true;
                        return Ok(());
                    }
                    "*.busdelimiter" => {
                        let mut chars = rest.chars();
                        let bad =
                            || d.error(&line.loc, "bad-busdelimiter", "expected two delimiters");
                        bus = (chars.next().ok_or_else(bad)?, chars.next().ok_or_else(bad)?);
                        if chars.next().is_some() {
                            return Err(bad());
                        }
                        return Ok(());
                    }
                    _ => (),
                }
                line.mega = mega;
                line.bus = bus;
            }
            reserve(&mut output, 1, &line.loc)?;
            output.push(line);
        }
        Ok(())
    })?;
    if let Some((name, loc)) = active {
        return Err(initial.error(&loc, "unclosed-section", name));
    }
    let loc = site.unwrap_or(&root);
    if let Some(section) = section {
        if !names.contains(section) {
            let id = if site.is_none() && names.is_empty() {
                "section-without-sections"
            } else {
                "section-not-found"
            };
            return Err(initial.error(
                loc,
                id,
                format!("missing section {section} in {}", root.path.rel()),
            ));
        }
    } else if !names.is_empty() {
        let id = if site.is_none() { "section-required" } else { "include-with-sections" };
        return Err(initial.error(loc, id, format!("select a section of {}", root.path.rel())));
    }
    Ok((root, output))
}

pub(super) struct Include<'a> {
    pub path: &'a str,
    pub section: Option<String>,
}

pub(super) fn include(line: &Line) -> Result<Option<Include<'_>>> {
    let d = line.dialect;
    let (cmd, rest) = split(line);
    let bad = || d.error(&line.loc, "bad-include", "invalid include or library selection");
    let (path, section) = if d == Dialect::Spectre {
        if cmd != "include" {
            return Ok(None);
        }
        let (pos, pairs) = lex::split(rest, d, &line.loc)?;
        let words = lex::words(pos, &line.loc)?;
        let [path] = words.as_slice() else { return Err(bad()) };
        let section = match pairs.as_slice() {
            [] => None,
            [("section", value)] if value.split_whitespace().count() == 1 => {
                Some((*value).to_owned())
            }
            _ => return Err(bad()),
        };
        (*path, section)
    } else {
        match cmd.as_str() {
            ".include" | ".inc" | ".lib" => {
                let (_, pairs) = lex::split(rest, d, &line.loc)?;
                if !pairs.is_empty() {
                    return Err(bad());
                }
                match (cmd.as_str(), lex::words(rest, &line.loc)?.as_slice()) {
                    (".lib", [path, section]) => (*path, Some(d.name(section))),
                    (".include" | ".inc", [path]) => (*path, None),
                    _ => return Err(bad()),
                }
            }
            _ => return Ok(None),
        }
    };
    Ok(Some(Include { path: unquote(path), section }))
}
