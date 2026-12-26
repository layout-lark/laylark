//! Bounded JSON decoding for LSP requests.
use crate::{INVALID, LIMIT, PARSE, Result};

// Batch exhaustion ends the push. Per-message limits remain recoverable.
pub(crate) const BATCH_FULL: crate::Error = crate::Error::new(-32803, "Input batch full");

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    // LSP uses signed 32-bit integers. Validate other JSON numbers lexically
    // so unrelated capabilities can contain decimals without rounding them.
    Number(Option<i32>),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub(crate) fn get(&self, key: &str) -> Option<&Self> {
        let Self::Object(o) = self else { return None };
        let i = o.binary_search_by(|(k, _)| k.as_str().cmp(key)).ok()?;
        o.get(i).map(|(_, v)| v)
    }

    pub(crate) fn text(&self) -> Option<&str> {
        if let Self::String(s) = self { Some(s) } else { None }
    }

    pub(crate) fn int(&self) -> Option<i32> {
        if let Self::Number(n) = self { *n } else { None }
    }

    pub(crate) fn id(&self) -> bool {
        matches!(self, Self::String(_) | Self::Number(Some(_)))
    }
}

pub(crate) fn parse(bytes: &[u8], queued: &mut u64) -> Result<Json> {
    let mut p =
        Parser { rest: std::str::from_utf8(bytes).map_err(|_| PARSE)?, nodes: 65_536, queued };
    let value = p.value(0)?;
    p.space();
    if !p.rest.is_empty() {
        return Err(PARSE);
    }
    Ok(value)
}

struct Parser<'a> {
    rest: &'a str,
    nodes: u64,
    queued: &'a mut u64,
}

impl Parser<'_> {
    fn space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\r', '\n', '\t']);
    }

    fn eat(&mut self, token: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn charge_value(&mut self, depth: u8) -> Result<()> {
        if depth >= 48 {
            return Err(LIMIT);
        }
        self.nodes = self.nodes.checked_sub(1).ok_or(LIMIT)?;
        *self.queued = self
            .queued
            .checked_add(64)
            .filter(|&n| n <= crate::wire::BATCH_LIMIT)
            .ok_or(BATCH_FULL)?;
        Ok(())
    }

    fn value(&mut self, depth: u8) -> Result<Json> {
        self.charge_value(depth)?;
        self.charged_value(depth)
    }

    fn charged_value(&mut self, depth: u8) -> Result<Json> {
        self.space();
        if self.eat("{") {
            let mut fields = Vec::new();
            self.space();
            if !self.eat("}") {
                loop {
                    // Reserve the child once, before allocating even its key.
                    self.charge_value(depth + 1)?;
                    self.space();
                    let name = self.string()?;
                    self.space();
                    if !self.eat(":") {
                        return Err(PARSE);
                    }
                    let value = self.charged_value(depth + 1)?;
                    fields.try_reserve(1)?;
                    fields.push((name, value));
                    self.space();
                    if self.eat("}") {
                        break;
                    }
                    if !self.eat(",") {
                        return Err(PARSE);
                    }
                }
                fields.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                if fields.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                    return Err(INVALID);
                }
            }
            Ok(Json::Object(fields))
        } else if self.eat("[") {
            let mut values = Vec::new();
            self.space();
            if !self.eat("]") {
                loop {
                    let value = self.value(depth + 1)?;
                    values.try_reserve(1)?;
                    values.push(value);
                    self.space();
                    if self.eat("]") {
                        break;
                    }
                    if !self.eat(",") {
                        return Err(PARSE);
                    }
                }
            }
            Ok(Json::Array(values))
        } else if self.eat("null") {
            Ok(Json::Null)
        } else if self.eat("true") {
            Ok(Json::Bool(true))
        } else if self.eat("false") {
            Ok(Json::Bool(false))
        } else if self.rest.starts_with('"') {
            self.string().map(Json::String)
        } else {
            self.number()
        }
    }

    fn digits(&mut self) -> Result<()> {
        let prior = self.rest.len();
        self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        if self.rest.len() < prior { Ok(()) } else { Err(PARSE) }
    }

    fn number(&mut self) -> Result<Json> {
        let start = self.rest;
        self.eat("-");
        if !self.eat("0") {
            self.digits()?;
        }
        if self.eat(".") {
            self.digits()?;
        }
        if self.eat("E") || self.eat("e") {
            if !self.eat("+") {
                self.eat("-");
            }
            self.digits()?;
        }
        let len = start.len().checked_sub(self.rest.len()).ok_or(PARSE)?;
        Ok(Json::Number(start.get(..len).ok_or(PARSE)?.parse().ok()))
    }

    fn next(&mut self) -> Result<char> {
        let mut chars = self.rest.chars();
        let next = chars.next().ok_or(PARSE)?;
        self.rest = chars.as_str();
        Ok(next)
    }

    fn unit(&mut self) -> Result<u32> {
        let mut value = 0;
        for _ in 0..4 {
            value = value << 4 | self.next()?.to_digit(16).ok_or(PARSE)?;
        }
        Ok(value)
    }

    fn unicode(&mut self) -> Result<char> {
        let mut u = self.unit()?;
        if (0xd800..=0xdbff).contains(&u) {
            if !self.eat("\\u") {
                return Err(PARSE);
            }
            let low = self.unit()?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err(PARSE);
            }
            u = 0x10000 + ((u - 0xd800) << 10) + (low - 0xdc00);
        }
        char::from_u32(u).ok_or(PARSE)
    }

    fn string(&mut self) -> Result<String> {
        if !self.eat("\"") {
            return Err(PARSE);
        }
        // Framing precharged Content-Length. Each decoded scalar occupies at
        // most the bytes consumed from that body, including surrogate escapes.
        let mut out = String::new();
        loop {
            let c = match self.next()? {
                '"' => return Ok(out),
                '\\' => match self.next()? {
                    c @ ('"' | '\\' | '/') => c,
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => self.unicode()?,
                    _ => return Err(PARSE),
                },
                '\0'..='\x1f' => return Err(PARSE),
                c => c,
            };
            out.try_reserve(c.len_utf8())?;
            out.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::BATCH_LIMIT;

    #[test]
    fn exhausted_value_budget_leaves_object_keys_unread() {
        let key = "k".repeat(1024 * 1024);
        for (prefix, cost, suffix) in
            [("{", 64, "}"), (r#"{"outer":{"#, 128, "}}"), (r#"{"first":0,"#, 128, "}")]
        {
            let input = format!("{prefix}\"{key}\":0{suffix}");
            let mut queued = BATCH_LIMIT - cost;
            let mut p = Parser { rest: &input, nodes: 65_536, queued: &mut queued };
            assert_eq!(p.value(0), Err(BATCH_FULL));
            assert_eq!(p.rest.len(), input.len() - prefix.len());
        }
        // The frame has already paid for all string bytes. Two values fit exactly.
        let mut queued = BATCH_LIMIT - 128;
        assert!(parse(br#"{"key":"\ud83d\ude00"}"#, &mut queued).is_ok());
        assert_eq!(queued, BATCH_LIMIT);
    }
}
