//! Bounded UTF-8 reader adapted from laylark-record's sidecar JSON framing.
//! E.1 admits integer tokens only. Keep arbitrary precision without a host cast.
use std::collections::BTreeMap;

use crate::{SchemaError, SchemaResult as Result, Value};

pub(crate) const MAX_DEPTH: usize = 96;
// The manifest carries two wire levels per nested list in cell arguments.
pub(crate) const MANIFEST_DEPTH: usize = 640;
const BAD: SchemaError = SchemaError::Invalid("invalid delivery JSON");

pub(crate) fn parse(input: &str, nodes: usize) -> Result<Value> {
    parse_bounded(input, nodes, MAX_DEPTH)
}

pub(crate) fn parse_bounded(input: &str, nodes: usize, max_depth: usize) -> Result<Value> {
    let mut parser = Parser(input, nodes, max_depth);
    let value = parser.value()?;
    if parser.space().is_empty() { Ok(value) } else { Err(BAD) }
}

fn integer_end(text: &str) -> Result<usize> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let n = digits.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 || (digits.starts_with('0') && (n != 1 || text.starts_with('-'))) {
        return Err(BAD);
    }
    Ok(n + (text.len() - digits.len()))
}

pub(crate) fn valid_integer(text: &str) -> bool {
    integer_end(text).is_ok_and(|n| n == text.len())
}

enum OpenContainer {
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>, String),
}

struct Parser<'a>(&'a str, usize, usize);

impl Parser<'_> {
    fn space(&mut self) -> &str {
        self.0 = self.0.trim_start_matches([' ', '\n', '\t', '\r']);
        self.0
    }

    fn take(&mut self, expected: &str) -> bool {
        if let Some(tail) = self.0.strip_prefix(expected) {
            self.0 = tail;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &str) -> Result<()> {
        self.take(expected).then_some(()).ok_or(BAD)
    }

    fn key(&mut self) -> Result<String> {
        self.space();
        let key = self.string()?;
        self.space();
        self.expect(":").map_err(|e| e.at(&key))?;
        Ok(key)
    }

    fn value(&mut self) -> Result<Value> {
        let mut open = Vec::new();
        self.parse_value(&mut open).map_err(|mut error| {
            for parent in open.iter().rev() {
                error = match parent {
                    OpenContainer::Array(items) => error.at(items.len()),
                    OpenContainer::Object(_, key) => error.at(key),
                };
            }
            error
        })
    }

    fn parse_value(&mut self, open: &mut Vec<OpenContainer>) -> Result<Value> {
        loop {
            if open.len() > self.2 || self.1 == 0 {
                return Err(SchemaError::Limit);
            }
            self.1 -= 1;
            let mut value = match self.space().as_bytes().first().copied() {
                Some(b'n') if self.take("null") => Value::Null,
                Some(b't') if self.take("true") => Value::Bool(true),
                Some(b'f') if self.take("false") => Value::Bool(false),
                Some(b'"') => Value::String(self.string()?),
                Some(b'[') => {
                    self.expect("[")?;
                    self.space();
                    if !self.take("]") {
                        open.try_reserve(1).map_err(|_| SchemaError::Limit)?;
                        open.push(OpenContainer::Array(Vec::new()));
                        continue;
                    }
                    Value::Array(Vec::new())
                }
                Some(b'{') => {
                    self.expect("{")?;
                    self.space();
                    if !self.take("}") {
                        open.try_reserve(1).map_err(|_| SchemaError::Limit)?;
                        open.push(OpenContainer::Object(BTreeMap::new(), self.key()?));
                        continue;
                    }
                    Value::Object(BTreeMap::new())
                }
                Some(b'-' | b'0'..=b'9') => {
                    let end = integer_end(self.0)?;
                    let value = self.0[..end].to_owned();
                    self.0 = &self.0[end..];
                    if self.0.starts_with(['.', 'e', 'E']) {
                        return Err(BAD);
                    }
                    Value::Integer(value)
                }
                _ => return Err(BAD),
            };
            // Attach completed children until a sibling or the root is reached.
            loop {
                self.space();
                match open.pop() {
                    None => return Ok(value),
                    Some(OpenContainer::Array(mut items)) => {
                        items.try_reserve(1).map_err(|_| SchemaError::Limit)?;
                        items.push(value);
                        if !self.take("]") {
                            self.expect(",")?;
                            open.push(OpenContainer::Array(items));
                            break;
                        }
                        value = Value::Array(items);
                    }
                    Some(OpenContainer::Object(mut fields, key)) => {
                        if fields.contains_key(&key) {
                            return Err(SchemaError::DuplicateKey(String::new()).at(key));
                        }
                        fields.insert(key, value);
                        if !self.take("}") {
                            self.expect(",")?;
                            open.push(OpenContainer::Object(fields, self.key()?));
                            break;
                        }
                        value = Value::Object(fields);
                    }
                }
            }
        }
    }

    fn string(&mut self) -> Result<String> {
        self.expect("\"")?;
        let mut out = String::new();
        loop {
            let ch = self.character()?;
            match ch {
                '"' => return Ok(out),
                '\\' => out.push(match self.character()? {
                    '"' => '"',
                    '\\' => '\\',
                    '/' => '/',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    't' => '\t',
                    'n' => '\n',
                    'r' => '\r',
                    'u' => self.unicode()?,
                    _ => return Err(BAD),
                }),
                '\0'..='\u{1f}' => return Err(BAD),
                _ => out.push(ch),
            }
        }
    }

    fn character(&mut self) -> Result<char> {
        let ch = self.0.chars().next().ok_or(BAD)?;
        self.0 = &self.0[ch.len_utf8()..];
        Ok(ch)
    }

    fn hex_unit(&mut self) -> Result<u32> {
        let mut value = 0;
        for _ in 0..4 {
            value = value * 16 + self.character()?.to_digit(16).ok_or(BAD)?;
        }
        Ok(value)
    }

    fn unicode(&mut self) -> Result<char> {
        let high = self.hex_unit()?;
        let scalar = if (0xd800..=0xdbff).contains(&high) {
            self.expect("\\u")?;
            let low = self.hex_unit()?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err(BAD);
            }
            0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
        } else {
            high
        };
        char::from_u32(scalar).ok_or(BAD)
    }
}
