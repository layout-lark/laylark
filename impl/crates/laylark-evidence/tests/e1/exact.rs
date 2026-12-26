use laylark_evidence::{
    EvidenceError, ExactFields, ExactLimits, LimitKind, decode_exact, write_exact,
};
use laylark_num::Num;
use laylark_testkit::record_equal;

use super::{TestResult, next};

const LIMITS: ExactLimits = ExactLimits { max_bits: 4096, max_field_bytes: 8192 };

fn emitted_fields(json: &str) -> Option<ExactFields<'_>> {
    // Exact fields contain only numeric text, so there are no escapes to resolve.
    let payload = json.strip_prefix("{\"num\":\"")?.strip_suffix("\"}")?;
    let (num, tail) = payload.split_once("\",\"den\":\"")?;
    let (den, text) = tail.split_once("\",\"text\":\"")?;
    Some(ExactFields { num, den, text })
}

#[test]
fn canonical_number_examples() -> TestResult {
    let cases = [
        (Num::ZERO, "{\"num\":\"0\",\"den\":\"1\",\"text\":\"0\"}"),
        (Num::ratio(-3, 2)?, "{\"num\":\"-3\",\"den\":\"2\",\"text\":\"-1.5\"}"),
        (Num::ratio(1, 3)?, "{\"num\":\"1\",\"den\":\"3\",\"text\":\"1/3\"}"),
        (
            Num::from(9_007_199_254_740_993_i64),
            "{\"num\":\"9007199254740993\",\"den\":\"1\",\"text\":\"9007199254740993\"}",
        ),
        (
            Num::from(i64::MIN),
            "{\"num\":\"-9223372036854775808\",\"den\":\"1\",\"text\":\"-9223372036854775808\"}",
        ),
    ];
    for (number, expected) in cases {
        let mut emitted = String::new();
        write_exact(&mut emitted, &number)?;
        assert_eq!(emitted, expected);
        assert_eq!(
            decode_exact(emitted_fields(&emitted).ok_or("bad JSON object")?, LIMITS)?,
            number
        );
    }
    Ok(())
}

#[test]
fn seeded_large_rationals_round_trip() -> TestResult {
    let mut seed = 0x4c41_594c_4152_4b05;
    let mut recorded = String::new();
    for i in 0..512 {
        let random = next(&mut seed);
        let magnitude = &Num::from(2).pow(&Num::from(129 + random % 896), LIMITS.max_bits)?
            + &Num::from(random);
        let numerator = if random & 0x10000 == 0 { magnitude } else { -&magnitude };
        let base = [2, 3, 5, 10][i % 4];
        let denominator =
            Num::from(base).pow(&Num::from(65 + next(&mut seed) % 512), LIMITS.max_bits)?;
        let value = numerator.div(&denominator)?;
        let mut encoded = String::new();
        write_exact(&mut encoded, &value)?;
        let fields = emitted_fields(&encoded).ok_or("bad JSON object")?;
        let decoded = decode_exact(fields, LIMITS)?;
        assert_eq!(decoded, value);
        assert!(decoded.bit_size() > 64);
        write_exact(&mut recorded, &decoded)?;
        recorded.push('\n');
    }
    record_equal!("e1/exact.jsonl", recorded.as_bytes())?;
    Ok(())
}

#[test]
fn invalid_exact_fields_and_budget_boundaries() -> TestResult {
    for (num, den, text) in [
        ("", "1", "0"),
        ("+1", "1", "1"),
        ("-0", "1", "0"),
        ("00", "1", "0"),
        ("01", "2", "0.5"),
        ("1", "00", "1"),
        ("1", "0", "1"),
        ("1", "-2", "-0.5"),
        ("1", "+2", "0.5"),
        ("0", "2", "0"),
        ("2", "4", "0.5"),
        ("1", "3", "1/03"),
        ("1", "2", "1/2"),
        ("1", "2", "0.50"),
        ("1", "1", "1.0"),
        ("1", "1", "1x"),
        ("1", "1", ""),
        ("0", "1", "-0"),
        ("1e2", "1", "100"),
        ("1.0", "1", "1"),
        ("0x1", "1", "1"),
        ("1", "1 ", "1"),
        ("１", "1", "1"),
    ] {
        assert!(
            matches!(
                decode_exact(ExactFields { num, den, text }, LIMITS),
                Err(EvidenceError::InvalidExact)
            ),
            "{num}/{den} as {text:?}"
        );
    }
    let small = ExactLimits { max_bits: 7, max_field_bytes: 8 };
    assert_eq!(
        decode_exact(ExactFields { num: "-127", den: "1", text: "-127" }, small)?,
        Num::from(-127)
    );
    assert_eq!(
        decode_exact(ExactFields { num: "1", den: "127", text: "1/127" }, small)?,
        Num::ratio(1, 127)?
    );
    for fields in [
        ExactFields { num: "-128", den: "1", text: "-128" },
        ExactFields { num: "1", den: "128", text: "1/128" },
        ExactFields { num: "128", den: "128", text: "1" },
    ] {
        assert!(matches!(
            decode_exact(fields, small),
            Err(EvidenceError::Limit { kind: LimitKind::ExactBits, limit: 7 })
        ));
    }
    for fields in [
        ExactFields { num: "123", den: "1", text: "1" },
        ExactFields { num: "1", den: "123", text: "1" },
        ExactFields { num: "1", den: "3", text: "1/3" },
    ] {
        let bytes = ExactLimits { max_field_bytes: 2, ..LIMITS };
        assert!(matches!(
            decode_exact(fields, bytes),
            Err(EvidenceError::Limit { kind: LimitKind::ExactFieldBytes, limit: 2 })
        ));
    }
    Ok(())
}
