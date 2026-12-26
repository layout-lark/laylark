//! Small UTF-8 JSON codec for the sidecar header. Numbers retain their exact lexemes.

use std::collections::BTreeMap;

use crate::{RecordError, Result};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

const DEPTH: usize = 64;
const BAD: RecordError = RecordError::Format("invalid sidecar JSON");

impl Json {
    pub fn parse(input: &str) -> Result<Self> {
        let mut parser = Parser(input);
        let value = parser.value(0)?;
        if parser.space().is_empty() { Ok(value) } else { Err(BAD) }
    }

    pub fn encode(&self) -> Result<String> {
        let mut out = String::new();
        self.write(&mut out, 0)?;
        Ok(out)
    }

    pub(super) fn write(&self, out: &mut String, depth: usize) -> Result<()> {
        if depth > DEPTH {
            return Err(RecordError::Limit);
        }
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => {
                if number_end(value.as_bytes())? != value.len() {
                    return Err(BAD);
                }
                out.push_str(value);
            }
            Self::String(value) => laylark_diag::render::string(out, value),
            Self::Array(values) => {
                out.push('[');
                for (i, value) in values.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    value.write(out, depth + 1)?;
                }
                out.push(']');
            }
            Self::Object(values) => {
                out.push('{');
                for (i, (key, value)) in values.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    laylark_diag::render::string(out, key);
                    out.push(':');
                    value.write(out, depth + 1)?;
                }
                out.push('}');
            }
        }
        Ok(())
    }
}

struct Parser<'a>(&'a str);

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

    fn value(&mut self, depth: usize) -> Result<Json> {
        if depth > DEPTH {
            return Err(RecordError::Limit);
        }
        match self.space().as_bytes().first().copied() {
            Some(b'n') if self.take("null") => Ok(Json::Null),
            Some(b't') if self.take("true") => Ok(Json::Bool(true)),
            Some(b'f') if self.take("false") => Ok(Json::Bool(false)),
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b'[') => self.array(depth + 1),
            Some(b'{') => self.object(depth + 1),
            Some(b'-' | b'0'..=b'9') => {
                let end = number_end(self.0.as_bytes())?;
                let value = self.0[..end].to_owned();
                self.0 = &self.0[end..];
                Ok(Json::Number(value))
            }
            _ => Err(BAD),
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json> {
        self.expect("[")?;
        self.space();
        let mut values = Vec::new();
        if !self.take("]") {
            loop {
                values.push(self.value(depth)?);
                self.space();
                if self.take("]") {
                    break;
                }
                self.expect(",")?;
            }
        }
        Ok(Json::Array(values))
    }

    fn object(&mut self, depth: usize) -> Result<Json> {
        self.expect("{")?;
        self.space();
        let mut values = BTreeMap::new();
        if !self.take("}") {
            loop {
                self.space();
                let key = self.string()?;
                self.space();
                self.expect(":")?;
                if values.insert(key, self.value(depth)?).is_some() {
                    return Err(RecordError::Format("duplicate sidecar JSON key"));
                }
                self.space();
                if self.take("}") {
                    break;
                }
                self.expect(",")?;
            }
        }
        Ok(Json::Object(values))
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

fn number_end(bytes: &[u8]) -> Result<usize> {
    let mut at = usize::from(bytes.first() == Some(&b'-'));
    match bytes.get(at) {
        Some(b'0') => at += 1,
        Some(b'1'..=b'9') => take_digits(bytes, &mut at)?,
        _ => return Err(BAD),
    }
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        take_digits(bytes, &mut at)?;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        at += usize::from(matches!(bytes.get(at), Some(b'+' | b'-')));
        take_digits(bytes, &mut at)?;
    }
    Ok(at)
}

fn take_digits(bytes: &[u8], at: &mut usize) -> Result<()> {
    let length = bytes[*at..].iter().take_while(|ch| ch.is_ascii_digit()).count();
    if length == 0 {
        return Err(BAD);
    }
    *at += length;
    Ok(())
}
