use std::{borrow::Cow, fmt};

use crate::{EvidenceError, LimitKind, Result, error::check_size, hex};

/// The single string member of a parsed E.1 logical byte object.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ByteField<'a> {
    Utf8(&'a str),
    BytesHex(&'a str),
}

pub(crate) fn readable(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok().filter(|_| !bytes.contains(&0))
}

/// Write one compact JSON object. Prefer `utf8` for valid UTF-8 with no NUL.
pub fn write_logical_bytes(out: &mut (impl fmt::Write + ?Sized), bytes: &[u8]) -> Result<()> {
    if let Some(text) = readable(bytes) {
        out.write_str("{\"utf8\":\"")?;
        write_escaped(out, text)?;
    } else {
        out.write_str("{\"bytes_hex\":\"")?;
        hex::write(out, bytes)?;
    }
    out.write_str("\"}")?;
    Ok(())
}

/// Decode either legal representation, including hex for otherwise readable bytes.
/// The limit counts decoded logical bytes. The UTF-8 branch can borrow its bytes.
pub fn decode_logical_bytes(field: ByteField<'_>, max_bytes: u64) -> Result<Cow<'_, [u8]>> {
    match field {
        ByteField::Utf8(text) => {
            let bytes = text.as_bytes();
            check_size(bytes.len(), LimitKind::LogicalBytes, max_bytes)?;
            if bytes.contains(&0) {
                return Err(EvidenceError::InvalidLogicalBytes);
            }
            Ok(Cow::Borrowed(bytes))
        }
        ByteField::BytesHex(text) => {
            let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
            if !remainder.is_empty() {
                return Err(EvidenceError::InvalidLogicalBytes);
            }
            check_size(pairs.len(), LimitKind::LogicalBytes, max_bytes)?;
            let mut bytes = Vec::new();
            bytes.try_reserve(pairs.len()).map_err(|_| EvidenceError::Limit {
                kind: LimitKind::LogicalBytes,
                limit: max_bytes,
            })?;
            for &pair in pairs {
                bytes.push(hex::decode_byte(pair).ok_or(EvidenceError::InvalidLogicalBytes)?);
            }
            Ok(Cow::Owned(bytes))
        }
    }
}

pub(crate) fn write_escaped(out: &mut (impl fmt::Write + ?Sized), text: &str) -> fmt::Result {
    let mut start = 0;
    for (i, byte) in text.bytes().enumerate() {
        let escape = match byte {
            b'"' => Some("\\\""),
            b'\\' => Some("\\\\"),
            b'\x08' => Some("\\b"),
            b'\t' => Some("\\t"),
            b'\n' => Some("\\n"),
            b'\x0c' => Some("\\f"),
            b'\r' => Some("\\r"),
            0..=31 => None,
            _ => continue,
        };
        // The escaped bytes are all ASCII, so i and i + 1 are UTF-8 boundaries.
        out.write_str(&text[start..i])?;
        if let Some(escape) = escape {
            out.write_str(escape)?;
        } else {
            write!(out, "\\u{byte:04x}")?;
        }
        start = i + 1;
    }
    out.write_str(&text[start..])
}
