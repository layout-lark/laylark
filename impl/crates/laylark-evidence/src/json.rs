//! Bounded UTF-8 reader adapted from laylark-record's sidecar JSON framing.
//! E.1 admits integer tokens only. Keep arbitrary precision without a host cast.
use std::collections::BTreeMap;

use crate::{Limits, Schema, SchemaError, SchemaResult as Result, Value};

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

/// Zero-DOM single-pass validator for canonical sorted-key Appendix E JSON objects
/// ending with a single LF. Enforces the exact same `max_bytes`, `max_nodes`,
/// `max_depth`, `max_logical_bytes`, and `exact` limits as full `decode()`, while
/// using only O(depth) stack space.
pub(crate) fn validate_canonical_object(text: &str, schema: Schema, limits: Limits) -> Result<()> {
    let body = text.strip_suffix('\n').ok_or(SchemaError::Invalid("missing trailing LF"))?;
    let bytes = body.as_bytes();
    if bytes.first() != Some(&b'{') {
        return Err(SchemaError::Invalid("expected object"));
    }
    let max_depth = schema.max_depth();
    let mut nodes = limits.max_nodes;
    let mut pos = 0usize;
    let mut open: Vec<ScanFrame> = Vec::new();
    let mut scratch_a = String::new();
    let mut scratch_b = String::new();

    enum KeyRef {
        Slice(usize, usize),
        Escaped(String),
    }
    impl KeyRef {
        fn as_str<'a>(&'a self, src: &'a str) -> &'a str {
            match self {
                Self::Slice(a, b) => &src[*a..*b],
                Self::Escaped(s) => s.as_str(),
            }
        }
    }

    enum ObjKind {
        TopLevel {
            saw_schema: bool,
            saw_version: bool,
        },
        LogicalUtf8 {
            decoded_len: usize,
            has_nul: bool,
        },
        LogicalHex {
            raw_len: usize,
            valid_hex: bool,
        },
        Exact {
            stage: u8,
            den: (usize, usize),
            num: (usize, usize),
            text_len: usize,
            den_escaped: bool,
            num_escaped: bool,
            text_escaped: bool,
        },
        Other,
    }

    enum ScanFrame {
        Array,
        Object { last_key: KeyRef, key_count: u32, kind: ObjKind },
    }

    struct ScannedStr {
        raw_start: usize,
        raw_end: usize,
        escaped: bool,
        decoded_len: usize,
        has_nul: bool,
    }

    fn scan_hex4(bytes: &[u8], pos: &mut usize) -> Result<u32> {
        if *pos + 4 > bytes.len() {
            return Err(BAD);
        }
        let mut val = 0u32;
        for &b in &bytes[*pos..*pos + 4] {
            let d = match b {
                b'0'..=b'9' => u32::from(b - b'0'),
                b'a'..=b'f' => u32::from(b - b'a' + 10),
                b'A'..=b'F' => u32::from(b - b'A' + 10),
                _ => return Err(BAD),
            };
            val = (val << 4) | d;
        }
        *pos += 4;
        Ok(val)
    }

    fn scan_string(bytes: &[u8], pos: &mut usize, decode_into: Option<&mut String>) -> Result<ScannedStr> {
        if bytes.get(*pos) != Some(&b'"') {
            return Err(BAD);
        }
        *pos += 1;
        let raw_start = *pos;
        let mut i = *pos;
        // Fast scan: unescaped strings (nearly all keys/scalars) take one tight pass.
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'"' {
                *pos = i + 1;
                if let Some(buf) = decode_into {
                    buf.clear();
                    buf.push_str(std::str::from_utf8(&bytes[raw_start..i]).map_err(|_| BAD)?);
                }
                return Ok(ScannedStr {
                    raw_start,
                    raw_end: i,
                    escaped: false,
                    decoded_len: i - raw_start,
                    has_nul: false,
                });
            }
            if b == b'\\' || b < 0x20 {
                break;
            }
            i += 1;
        }
        if i >= bytes.len() || bytes[i] < 0x20 {
            return Err(BAD);
        }
        // Slow path: string contains escape sequences.
        let mut decoded_len = i - raw_start;
        let mut has_nul = false;
        let mut buf = decode_into;
        if let Some(out) = buf.as_deref_mut() {
            out.clear();
            out.push_str(std::str::from_utf8(&bytes[raw_start..i]).map_err(|_| BAD)?);
        }
        *pos = i;
        while *pos < bytes.len() {
            let b = bytes[*pos];
            match b {
                b'"' => {
                    let raw_end = *pos;
                    *pos += 1;
                    return Ok(ScannedStr { raw_start, raw_end, escaped: true, decoded_len, has_nul });
                }
                b'\\' => {
                    *pos += 1;
                    let esc = *bytes.get(*pos).ok_or(BAD)?;
                    *pos += 1;
                    let ch = match esc {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b't' => '\t',
                        b'n' => '\n',
                        b'r' => '\r',
                        b'u' => {
                            let high = scan_hex4(bytes, pos)?;
                            let scalar = if (0xd800..=0xdbff).contains(&high) {
                                if bytes.get(*pos..*pos + 2) != Some(b"\\u") {
                                    return Err(BAD);
                                }
                                *pos += 2;
                                let low = scan_hex4(bytes, pos)?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err(BAD);
                                }
                                0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
                            } else {
                                high
                            };
                            char::from_u32(scalar).ok_or(BAD)?
                        }
                        _ => return Err(BAD),
                    };
                    if ch == '\0' {
                        has_nul = true;
                    }
                    decoded_len += ch.len_utf8();
                    if let Some(out) = buf.as_deref_mut() {
                        out.push(ch);
                    }
                }
                0..=0x1f => return Err(BAD),
                _ => {
                    let start = *pos;
                    *pos += 1;
                    while *pos < bytes.len() {
                        let c = bytes[*pos];
                        if c == b'"' || c == b'\\' || c < 0x20 {
                            break;
                        }
                        *pos += 1;
                    }
                    decoded_len += *pos - start;
                    if let Some(out) = buf.as_deref_mut() {
                        out.push_str(std::str::from_utf8(&bytes[start..*pos]).map_err(|_| BAD)?);
                    }
                }
            }
        }
        Err(BAD)
    }

    fn scan_key(bytes: &[u8], pos: &mut usize, scratch: &mut String) -> Result<KeyRef> {
        let s = scan_string(bytes, pos, None)?;
        if bytes.get(*pos) != Some(&b':') {
            return Err(BAD);
        }
        *pos += 1;
        if !s.escaped {
            Ok(KeyRef::Slice(s.raw_start, s.raw_end))
        } else {
            let mut p = s.raw_start - 1;
            let _ = scan_string(bytes, &mut p, Some(scratch))?;
            Ok(KeyRef::Escaped(scratch.clone()))
        }
    }

    fn check_exact_term(digits: &str, max_bits: u64) -> Result<()> {
        let digits = digits.strip_prefix('-').unwrap_or(digits);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(());
        }
        if (digits.len() as u64).saturating_mul(4) <= max_bits {
            return Ok(());
        }
        laylark_num::Num::from_literal(digits, max_bits).map(|_| ()).map_err(|err| {
            if err == laylark_num::NumError::TooLarge {
                SchemaError::Limit
            } else {
                SchemaError::Invalid("invalid E.1 scalar")
            }
        })
    }

    fn finish_object(kind: &ObjKind, body: &str, limits: Limits) -> Result<()> {
        match kind {
            ObjKind::TopLevel { saw_schema, saw_version } => {
                if !saw_schema || !saw_version {
                    return Err(SchemaError::Invalid("missing schema envelope"));
                }
            }
            ObjKind::LogicalUtf8 { decoded_len, has_nul } => {
                if *has_nul {
                    return Err(SchemaError::Invalid("invalid E.1 scalar"));
                }
                if *decoded_len as u64 > limits.max_logical_bytes {
                    return Err(SchemaError::Limit);
                }
            }
            ObjKind::LogicalHex { raw_len, valid_hex } => {
                if !*valid_hex {
                    return Err(SchemaError::Invalid("invalid E.1 scalar"));
                }
                if (*raw_len / 2) as u64 > limits.max_logical_bytes {
                    return Err(SchemaError::Limit);
                }
            }
            ObjKind::Exact {
                stage: 3,
                den,
                num,
                text_len,
                den_escaped,
                num_escaped,
                text_escaped,
            } => {
                let den_len = den.1 - den.0;
                let num_len = num.1 - num.0;
                if *den_escaped || *num_escaped || *text_escaped {
                    return Err(SchemaError::Invalid("invalid E.1 scalar"));
                }
                if den_len as u64 > limits.exact.max_field_bytes
                    || num_len as u64 > limits.exact.max_field_bytes
                    || *text_len as u64 > limits.exact.max_field_bytes
                {
                    return Err(SchemaError::Limit);
                }
                check_exact_term(&body[den.0..den.1], limits.exact.max_bits)?;
                check_exact_term(&body[num.0..num.1], limits.exact.max_bits)?;
            }
            _ => {}
        }
        Ok(())
    }

    loop {
        if open.len() > max_depth || nodes == 0 {
            return Err(SchemaError::Limit);
        }
        nodes -= 1;
        let mut str_val: Option<ScannedStr> = None;
        match bytes.get(pos).copied() {
            Some(b'n') if bytes[pos..].starts_with(b"null") => pos += 4,
            Some(b't') if bytes[pos..].starts_with(b"true") => pos += 4,
            Some(b'f') if bytes[pos..].starts_with(b"false") => pos += 5,
            Some(b'"') => {
                str_val = Some(scan_string(bytes, &mut pos, None)?);
            }
            Some(b'[') => {
                pos += 1;
                if bytes.get(pos) == Some(&b']') {
                    pos += 1;
                } else {
                    open.try_reserve(1).map_err(|_| SchemaError::Limit)?;
                    open.push(ScanFrame::Array);
                    continue;
                }
            }
            Some(b'{') => {
                pos += 1;
                if bytes.get(pos) == Some(&b'}') {
                    pos += 1;
                    if open.is_empty() {
                        return Err(SchemaError::Invalid("missing schema envelope"));
                    }
                } else {
                    let is_top = open.is_empty();
                    let first_key = scan_key(bytes, &mut pos, &mut scratch_a)?;
                    let kind = if is_top {
                        ObjKind::TopLevel { saw_schema: false, saw_version: false }
                    } else {
                        match first_key.as_str(body) {
                            "utf8" => ObjKind::LogicalUtf8 { decoded_len: 0, has_nul: false },
                            "bytes_hex" => ObjKind::LogicalHex { raw_len: 0, valid_hex: false },
                            "den" => ObjKind::Exact {
                                stage: 0,
                                den: (0, 0),
                                num: (0, 0),
                                text_len: 0,
                                den_escaped: false,
                                num_escaped: false,
                                text_escaped: false,
                            },
                            _ => ObjKind::Other,
                        }
                    };
                    open.try_reserve(1).map_err(|_| SchemaError::Limit)?;
                    open.push(ScanFrame::Object { last_key: first_key, key_count: 1, kind });
                    continue;
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let end = integer_end(&body[pos..])?;
                pos += end;
                if matches!(bytes.get(pos), Some(b'.' | b'e' | b'E')) {
                    return Err(BAD);
                }
            }
            _ => return Err(BAD),
        }

        // Attach completed value to parent container(s).
        loop {
            match open.last_mut() {
                None => {
                    return if pos == bytes.len() { Ok(()) } else { Err(BAD) };
                }
                Some(ScanFrame::Array) => {
                    str_val = None;
                    match bytes.get(pos).copied() {
                        Some(b',') => {
                            pos += 1;
                            break;
                        }
                        Some(b']') => {
                            pos += 1;
                            open.pop();
                        }
                        _ => return Err(BAD),
                    }
                }
                Some(ScanFrame::Object { last_key, key_count, kind }) => {
                    let key_str = last_key.as_str(body);
                    match kind {
                        ObjKind::TopLevel { saw_schema, saw_version } => {
                            if key_str == "schema" {
                                let s = str_val
                                    .as_ref()
                                    .ok_or(SchemaError::Invalid("expected string"))?;
                                let actual = if !s.escaped {
                                    &body[s.raw_start..s.raw_end]
                                } else {
                                    let mut p = s.raw_start - 1;
                                    let _ = scan_string(bytes, &mut p, Some(&mut scratch_b))?;
                                    scratch_b.as_str()
                                };
                                if actual != schema.name() {
                                    return Err(SchemaError::Invalid("schema mismatch"));
                                }
                                *saw_schema = true;
                            } else if key_str == "schema_version" {
                                let s = str_val
                                    .as_ref()
                                    .ok_or(SchemaError::Invalid("expected string"))?;
                                let actual = if !s.escaped {
                                    &body[s.raw_start..s.raw_end]
                                } else {
                                    let mut p = s.raw_start - 1;
                                    let _ = scan_string(bytes, &mut p, Some(&mut scratch_b))?;
                                    scratch_b.as_str()
                                };
                                if actual != crate::SCHEMA_VERSION {
                                    return Err(SchemaError::Invalid("schema version mismatch"));
                                }
                                *saw_version = true;
                            }
                        }
                        ObjKind::LogicalUtf8 { decoded_len, has_nul } => {
                            if *key_count == 1 && let Some(s) = &str_val {
                                *decoded_len = s.decoded_len;
                                *has_nul = s.has_nul;
                            } else {
                                *kind = ObjKind::Other;
                            }
                        }
                        ObjKind::LogicalHex { raw_len, valid_hex } => {
                            if *key_count == 1 && let Some(s) = &str_val {
                                if !s.escaped {
                                    let hex = &bytes[s.raw_start..s.raw_end];
                                    *raw_len = hex.len();
                                    *valid_hex = hex.len().is_multiple_of(2)
                                        && hex.iter().all(|b| b.is_ascii_hexdigit());
                                } else {
                                    *valid_hex = false;
                                }
                            } else {
                                *kind = ObjKind::Other;
                            }
                        }
                        ObjKind::Exact {
                            stage,
                            den,
                            num,
                            text_len,
                            den_escaped,
                            num_escaped,
                            text_escaped,
                        } => match (*stage, key_str, &str_val) {
                            (0, "den", Some(s)) => {
                                *den = (s.raw_start, s.raw_end);
                                *den_escaped = s.escaped;
                                *stage = 1;
                            }
                            (1, "num", Some(s)) => {
                                *num = (s.raw_start, s.raw_end);
                                *num_escaped = s.escaped;
                                *stage = 2;
                            }
                            (2, "text", Some(s)) => {
                                *text_len = s.decoded_len;
                                *text_escaped = s.escaped;
                                *stage = 3;
                            }
                            _ => *kind = ObjKind::Other,
                        },
                        ObjKind::Other => {}
                    }
                    str_val = None;
                    match bytes.get(pos).copied() {
                        Some(b',') => {
                            pos += 1;
                            let next_key = scan_key(bytes, &mut pos, &mut scratch_a)?;
                            match next_key.as_str(body).cmp(last_key.as_str(body)) {
                                std::cmp::Ordering::Equal => {
                                    return Err(SchemaError::DuplicateKey(String::new()));
                                }
                                std::cmp::Ordering::Less => {
                                    return Err(SchemaError::Invalid(
                                        "unsorted canonical object keys",
                                    ));
                                }
                                std::cmp::Ordering::Greater => {}
                            }
                            *last_key = next_key;
                            *key_count = key_count.saturating_add(1);
                            if matches!(kind, ObjKind::LogicalUtf8 { .. } | ObjKind::LogicalHex { .. }) {
                                *kind = ObjKind::Other;
                            }
                            break;
                        }
                        Some(b'}') => {
                            pos += 1;
                            let Some(ScanFrame::Object { kind, .. }) = open.pop() else {
                                unreachable!()
                            };
                            finish_object(&kind, body, limits)?;
                        }
                        _ => return Err(BAD),
                    }
                }
            }
        }
    }
}
