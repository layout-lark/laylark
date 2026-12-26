//! Shallow wire access for the parts of E.5 that I-05 withholds on error.
//! Never use this projection to evaluate a design or grant access.
use super::{Document, validate_path};

// Split a single object or array without decoding its children, collapsing
// duplicate keys, or imposing the sidecar codec's 64-level nesting limit.
// I-05 and W15 alone determine validity and diagnostic order.
fn members(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let offset = text.len() - text.trim_start().len() + 1;
    let text = text.trim();
    // Recover complete members even if the closing delimiter is missing
    // or followed by invalid bytes. W15 receives the untouched document.
    let inner = text.strip_prefix(['{', '[']).unwrap_or_default();
    let mut start = 0;
    let mut depth = 0usize;
    let mut quoted = false;
    let mut iter = inner.bytes().enumerate();
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        while let Some((i, ch)) = iter.next() {
            match ch {
                b'\\' if quoted => {
                    iter.next()?;
                }
                b'"' => quoted = !quoted,
                _ if quoted => {}
                b'{' | b'[' => depth += 1,
                b',' | b'}' | b']' if depth == 0 => {
                    done = ch != b',';
                    let member = &inner[start..i];
                    let pos = offset + start;
                    start = i + 1;
                    return Some((pos, member));
                }
                b'}' | b']' => depth -= 1,
                _ => {}
            }
        }
        done = true;
        Some((offset + start, &inner[start..]))
    })
}

fn string(token: &str) -> Option<String> {
    use laylark_serve::ArgumentJson;
    let token = token.trim();
    if !token.starts_with('"') {
        return None;
    }
    let ArgumentJson::String(s) = ArgumentJson::parse(token).ok()? else { return None };
    Some(s)
}

fn quoted_prefix(member: &str) -> Option<(&str, &str)> {
    // A key itself may contain a colon or an escaped quote.
    let token = member.trim_start();
    let text = token.strip_prefix('"')?;
    let mut bytes = text.bytes().enumerate();
    while let Some((i, b)) = bytes.next() {
        match b {
            b'\\' => {
                bytes.next()?;
            }
            b'"' => {
                return Some(token.split_at(i + 2));
            }
            _ => {}
        }
    }
    None
}

fn pair(member: &str) -> Option<(String, &str)> {
    let (key, rest) = quoted_prefix(member)?;
    Some((string(key)?, rest.trim_start().strip_prefix(':')?))
}

// A partial scan may miss grants. Only permit replacement if we can
// account for a whole, unambiguous object. Duplicates are intentionally
// retained by members(), and only W15 interprets the number lexemes.
fn framed_value(mut text: &str, depth: u8) -> Option<&str> {
    if depth > 96 {
        return None;
    }
    text = text.trim_start();
    let close = match text.as_bytes().first()? {
        b'{' => '}',
        b'[' => ']',
        b'"' => {
            let (quoted, rest) = quoted_prefix(text)?;
            string(quoted)?;
            return Some(rest);
        }
        _ => {
            let end = text.find([',', ']', '}']).unwrap_or(text.len());
            laylark_serve::ArgumentJson::parse(text[..end].trim()).ok()?;
            return Some(&text[end..]);
        }
    };
    text = text[1..].trim_start();
    if let Some(rest) = text.strip_prefix(close) {
        return Some(rest);
    }
    loop {
        if close == '}' {
            text = pair(text)?.1;
        }
        text = framed_value(text, depth + 1)?.trim_start();
        if let Some(rest) = text.strip_prefix(close) {
            return Some(rest);
        }
        text = text.strip_prefix(',')?.trim_start();
    }
}

pub(super) fn raw_member<'a>(bytes: &'a [u8], wanted: &str) -> Option<(usize, &'a str)> {
    members(std::str::from_utf8(bytes).ok()?)
        .find(|(_, row)| pair(row).is_some_and(|(key, _)| key == wanted))
}

fn fields(text: &str) -> impl Iterator<Item = (String, &str)> {
    members(text).filter_map(|(_, row)| pair(row))
}

impl Document {
    // Only reserve destinations. Never turn a declaration into a host grant.
    // A rejected assembly or a withheld step-6 map can still name inputs.
    // Entry-relative paths (including single_cell.netlists and its search
    // paths) are contained by their declared root under sections 4 and 14.
    pub(super) fn reserve_rejected_inputs(&mut self) {
        self.can_replace_report = false;
        let Ok(text) = std::str::from_utf8(&self.bytes) else { return };
        self.can_replace_report = text.trim_start().starts_with('{')
            && framed_value(text, 0).is_some_and(|tail| tail.trim().is_empty());
        let mut reserve = |token: &str| {
            if let Some(s) = string(token)
                && let Ok(path) = validate_path(&s)
            {
                self.input_dirs.insert(self.base.join(path));
            }
        };
        for (key, table) in fields(text) {
            match key.as_str() {
                "roots" | "netlist_map" => {
                    for (_, row) in fields(table) {
                        for (k, v) in fields(row) {
                            match (key.as_str(), k.as_str()) {
                                ("roots", "path") => reserve(v),
                                ("netlist_map", "roots") => {
                                    for (_, dir) in members(v) {
                                        reserve(dir);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                "gds_search_paths" => {
                    for (_, dir) in members(table) {
                        reserve(dir);
                    }
                }
                _ => {}
            }
        }
    }
}
