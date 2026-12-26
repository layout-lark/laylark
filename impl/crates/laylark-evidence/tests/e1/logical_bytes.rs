use std::{borrow::Cow, fmt};

use laylark_evidence::{
    ByteField, EvidenceError, LimitKind, decode_logical_bytes, write_logical_bytes,
};
use laylark_testkit::record_equal;

use super::{TestResult, next};

#[test]
fn logical_byte_choice_and_json_escapes() -> TestResult {
    for (bytes, expected) in [
        (b"".as_slice(), "{\"utf8\":\"\"}"),
        (b"A", "{\"utf8\":\"A\"}"),
        (b"A\0\0", "{\"bytes_hex\":\"410000\"}"),
        (b"\xff\x80", "{\"bytes_hex\":\"ff80\"}"),
        (
            "雪🪶\"\\\u{1}\u{8}\t\n\u{c}\r\u{1f}".as_bytes(),
            "{\"utf8\":\"雪🪶\\\"\\\\\\u0001\\b\\t\\n\\f\\r\\u001f\"}",
        ),
    ] {
        let mut json = String::new();
        write_logical_bytes(&mut json, bytes)?;
        assert_eq!(json, expected);
        assert_eq!(decode_emitted(&json)?, bytes);
    }
    assert!(matches!(decode_logical_bytes(ByteField::Utf8("雪"), 3)?, Cow::Borrowed(_)));
    assert_eq!(decode_logical_bytes(ByteField::BytesHex("41"), 1)?, b"A".as_slice());
    for bad in [
        ByteField::Utf8("A\0"),
        ByteField::BytesHex("0"),
        ByteField::BytesHex("Fa"),
        ByteField::BytesHex("AA"),
        ByteField::BytesHex("gg"),
        ByteField::BytesHex("a b "),
        ByteField::BytesHex("ø"),
    ] {
        assert!(matches!(decode_logical_bytes(bad, 16), Err(EvidenceError::InvalidLogicalBytes)));
    }
    for field in [ByteField::Utf8("雪"), ByteField::BytesHex("e99baa")] {
        assert!(matches!(
            decode_logical_bytes(field, 2),
            Err(EvidenceError::Limit { kind: LimitKind::LogicalBytes, limit: 2 })
        ));
    }
    assert!(decode_logical_bytes(ByteField::BytesHex(""), 0)?.is_empty());
    assert!(decode_logical_bytes(ByteField::Utf8(""), 0)?.is_empty());
    Ok(())
}

#[test]
fn seeded_arbitrary_logical_bytes_round_trip() -> TestResult {
    let mut seed = 0x315f_4259_5445_5321;
    let mut recorded = String::new();
    for i in 0..512 {
        let bits = next(&mut seed).to_le_bytes();
        let len = usize::from(u16::from_le_bytes([bits[0], bits[1]]) % 1800);
        let bytes = if i % 8 == 0 {
            format!("记录 {i}: \"\\\n\t{}", "界".repeat(len / 4)).into_bytes()
        } else {
            (0..len).map(|_| next(&mut seed).to_le_bytes()[0]).collect()
        };
        let mut json = String::new();
        write_logical_bytes(&mut json, &bytes)?;
        let decoded = decode_emitted(&json)?;
        assert_eq!(decoded, bytes);
        write_logical_bytes(&mut recorded, &decoded)?;
        recorded.push('\n');
    }
    record_equal!("e1/logical-bytes.jsonl", recorded.as_bytes())?;
    Ok(())
}

#[test]
fn sink_failures_are_distinct() {
    struct StopAfter(usize);
    impl fmt::Write for StopAfter {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            self.0 = self.0.checked_sub(text.len()).ok_or(fmt::Error)?;
            Ok(())
        }
    }
    for (bytes, budget) in [(b"abc".as_slice(), 13), (b"\x00\x80".as_slice(), 15)] {
        assert!(matches!(
            write_logical_bytes(&mut StopAfter(budget), bytes),
            Err(EvidenceError::Sink(_))
        ));
    }
    assert!(matches!(
        laylark_evidence::write_exact(&mut StopAfter(1), &laylark_num::Num::ONE),
        Err(EvidenceError::Sink(_))
    ));
}

fn decode_emitted(json: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let body = json.strip_suffix("\"}").ok_or("invalid scalar object")?;
    if let Some(hex) = body.strip_prefix("{\"bytes_hex\":\"") {
        return Ok(decode_logical_bytes(ByteField::BytesHex(hex), 10_000)?.into_owned());
    }
    let utf8 = body.strip_prefix("{\"utf8\":\"").ok_or("missing byte field")?;
    let mut decoded = String::new();
    let mut chars = utf8.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            if c == '"' || c < '\u{20}' {
                return Err("unescaped JSON character".into());
            }
            decoded.push(c);
            continue;
        }
        let escaped = match chars.next() {
            Some('"') => '"',
            Some('\\') => '\\',
            Some('b') => '\u{8}',
            Some('t') => '\t',
            Some('n') => '\n',
            Some('f') => '\u{c}',
            Some('r') => '\r',
            Some('u') => {
                let digits: String = chars.by_ref().take(4).collect();
                if digits.len() != 4 {
                    return Err("incomplete JSON unicode escape".into());
                }
                char::from_u32(u32::from_str_radix(&digits, 16)?).ok_or("invalid Unicode value")?
            }
            _ => return Err("invalid JSON escape".into()),
        };
        decoded.push(escaped);
    }
    Ok(decode_logical_bytes(ByteField::Utf8(&decoded), 10_000)?.into_owned())
}
