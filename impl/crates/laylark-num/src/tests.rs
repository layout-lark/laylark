//! The forms and the edges of the i64 fast path. The language-level cases of spec chapter 2
//! are in `tests/ch02.rs`; the comparison with the prototype in `tests/difftest.rs`.

use super::*;

fn n(text: &str) -> Num {
    Num::from_literal(text, 1 << 20).unwrap()
}

fn q(p: i64, d: i64) -> Num {
    Num::ratio(p, d).unwrap()
}

#[test]
fn truncate_toward_zero() {
    use std::fmt::Write;

    let mut record = String::new();
    for (x, integer, snapped) in [
        (q(7, 4), 1, q(3, 2)),
        (q(-7, 4), -1, q(-3, 2)),
        (q(-3, 2), -1, q(-3, 2)),
        (q(-1, 3), 0, Num::ZERO),
        (Num::ZERO, 0, Num::ZERO),
        (Num::from(i64::MIN), i64::MIN, Num::from(i64::MIN)),
    ] {
        assert_eq!(x.trunc(), Num::from(integer));
        let result = x.trunc_to(&q(1, 2)).unwrap();
        assert_eq!(result, snapped);
        for grid in [Num::ZERO, q(-1, 2)] {
            assert_eq!(x.trunc_to(&grid), Err(NumError::GridNotPositive));
        }
        writeln!(record, "{x} {} {result}", x.trunc()).unwrap();
    }
    assert_eq!(q(-7, 4).trunc_to(&q(2, 3)), Ok(q(-4, 3)));
    let big = n("1e100");
    assert_eq!(big.add(&q(9, 10)).neg().trunc(), big.neg());
    laylark_testkit::record_equal!("round/trunc", record.as_bytes()).unwrap();
}

#[test]
fn fixed_decimal_vectors() {
    use std::fmt::Write;

    let mut record = String::new();
    for (x, digits, expected) in [
        (Num::from(2), 3, "2.000"),
        (q(1, 3), 4, "0.3333"),
        (q(5, 2), 0, "3"),
        (q(-3, 2), 0, "-1"),
        (q(-5, 1000), 2, "0.00"),
        (q(9999, 1000), 2, "10.00"),
        (q(-2, 5), 0, "0"),
        (q(-3, 200), 2, "-0.01"),
        (q(-1, 8), 2, "-0.12"),
        (q(-1, 12), 3, "-0.083"),
        (q(-9999, 1000), 2, "-10.00"),
        (Num::from(i64::MIN), 2, "-9223372036854775808.00"),
    ] {
        let result = x.fixed_decimal_string(digits).unwrap();
        assert_eq!(result, expected, "{x} at {digits} places");
        writeln!(record, "{x} {digits} {result}").unwrap();
    }
    laylark_testkit::record_equal!("text/fixed-decimal", record.as_bytes()).unwrap();
}

#[test]
fn fixed_decimal_limits() {
    assert_eq!(FIXED_DECIMAL_MAX_DIGITS, 1000);
    let big = n("1e200").sub(&q(1, 200));
    let carry = big.fixed_decimal_string(2).unwrap();
    assert_eq!(carry, format!("1{}.00", "0".repeat(200)));
    let third = q(-1, 3).fixed_decimal_string(1000).unwrap();
    assert_eq!(third, format!("-0.{}", "3".repeat(1000)));
    let tiny = n("5e-1001").fixed_decimal_string(1000).unwrap();
    assert_eq!(tiny, format!("0.{}1", "0".repeat(999)));
    let mut record = format!("{carry}\n{third}\n{tiny}\n");
    for digits in [1001, u32::MAX] {
        for x in [Num::ZERO, big.clone()] {
            let error = x.fixed_decimal_string(digits).unwrap_err();
            assert_eq!(error, NumError::TooManyDecimalDigits);
            assert_eq!(error.code().as_str(), "E2-3");
            record.push_str(&format!("{digits} {} {error}\n", error.code()));
        }
    }
    laylark_testkit::record_equal!("text/fixed-decimal-limits", record.as_bytes()).unwrap();
}

#[test]
fn a_number_is_two_words() {
    assert!(std::mem::size_of::<Num>() <= 16);
}

/// F.1.3: integers stay integers, and every result folds back to its smallest form.
#[test]
fn each_value_has_one_form() {
    assert!(matches!(q(4, 2).0, Repr::Small(2)));
    assert!(matches!(q(1, 3).0, Repr::Ratio(_)));
    let max = Num::from(i64::MAX);
    let over = max.add(&Num::ONE);
    assert!(matches!(over.0, Repr::Big(_)));
    assert!(matches!(over.sub(&Num::ONE).0, Repr::Small(i64::MAX)));
    assert!(matches!(Num::from(i64::MIN).neg().neg().0, Repr::Small(i64::MIN)));
    assert!(matches!(q(1, 3).mul(&Num::from(3)).0, Repr::Small(1)));
    assert_eq!(Num::from(u64::MAX).to_string(), "18446744073709551615");
    assert_eq!(over.to_i64(), None);
    assert_eq!(max.to_i64(), Some(i64::MAX));
}

#[test]
fn the_edges_of_i64() {
    let min = Num::from(i64::MIN);
    let m1 = Num::from(-1);
    assert_eq!(min.neg().to_string(), "9223372036854775808");
    assert_eq!(min.abs().to_string(), "9223372036854775808");
    assert_eq!(min.div(&m1).unwrap().to_string(), "9223372036854775808");
    assert_eq!(min.floor_div(&m1).unwrap().to_string(), "9223372036854775808");
    assert_eq!(min.rem(&m1).unwrap(), Num::ZERO);
    assert_eq!(min.mul(&m1).to_string(), "9223372036854775808");
    assert_eq!(min.sub(&Num::ONE).to_string(), "-9223372036854775809");
    assert_eq!(
        Num::from(i64::MAX).mul(&Num::from(i64::MAX)).to_string(),
        "85070591730234615847396907784232501249"
    );
    assert_eq!(
        Num::from(3).pow(&Num::from(40), 1 << 20).unwrap().to_string(),
        "12157665459056928801"
    );
    assert_eq!(Num::ONE.shl(&Num::from(63), 1 << 20).unwrap().to_string(), "9223372036854775808");
    assert_eq!(Num::from(-1).shl(&Num::from(63), 1 << 20).unwrap(), Num::from(i64::MIN));
}

#[test]
fn big_operands_take_the_slow_paths() {
    let big = Num::ONE.shl(&Num::from(100), 1 << 20).unwrap();
    let neg = big.neg();
    assert_eq!(
        neg.floor_div(&Num::from(3)).unwrap().to_string(),
        "-422550200076076467165567735126"
    );
    assert_eq!(neg.rem(&Num::from(3)).unwrap().to_string(), "2");
    assert_eq!(big.rem(&Num::from(-3)).unwrap().to_string(), "-2");
    assert_eq!(neg.shr(&Num::from(99)).unwrap(), Num::from(-2));
    assert_eq!(neg.shr(&Num::from(1000)).unwrap(), Num::from(-1));
    assert_eq!(big.shr(&Num::from(1000)).unwrap(), Num::ZERO);
    assert_eq!(neg.bit_and(&Num::from(255)).unwrap(), Num::ZERO);
    assert_eq!(neg.bit_not().unwrap().to_string(), "1267650600228229401496703205375");
    assert!(big > Num::from(i64::MAX) && neg < Num::from(i64::MIN) && neg < q(-1, 3));
    assert_eq!(big.div(&big).unwrap(), Num::ONE);
}

#[test]
fn ordering_across_forms() {
    let mut v =
        [n("0.5"), Num::from(-1), q(-1, 3), Num::ONE.shl(&Num::from(70), 99).unwrap(), Num::ZERO];
    v.sort();
    let text: Vec<String> = v.iter().map(Num::to_string).collect();
    assert_eq!(text, ["-1", "-1/3", "0", "0.5", "1180591620717411303424"]);
}

/// 3.6.2: what could blow up is refused before it is built.
#[test]
fn limits_are_checked_before_building() {
    let limit = 1000;
    assert_eq!(Num::from(2).pow(&Num::from(10_000), limit), Err(NumError::TooLarge));
    assert_eq!(q(1, 2).pow(&Num::from(-10_000), limit), Err(NumError::TooLarge));
    assert_eq!(Num::from(2).pow(&Num::from(999), limit).unwrap().bit_size(), 1000);
    assert_eq!(Num::from(-1).pow(&n("1e30"), limit), Ok(Num::from(1)));
    assert_eq!(Num::from(-1).pow(&n("1e30").add(&Num::ONE), limit), Ok(Num::from(-1)));
    assert_eq!(Num::ONE.shl(&Num::from(2000), limit), Err(NumError::TooLarge));
    assert_eq!(Num::ZERO.shl(&n("1e30"), limit), Ok(Num::ZERO));
    assert_eq!(Num::from_literal("1e999999999999999999999", limit), Err(NumError::TooLarge));
    assert_eq!(Num::from_literal("1e-400", limit), Err(NumError::TooLarge));
    assert_eq!(Num::from_literal("0e999999999999999999999", limit), Ok(Num::ZERO));
    assert_eq!(Num::from_literal("1e300", limit).unwrap().bit_size(), 997);
}

#[test]
fn default_limit_includes_exact_power_and_decimal_boundaries() {
    let limit = DEFAULT_NUMBER_BITS;
    for exp in [-332, 332] {
        assert_eq!(Num::from(2).pow(&Num::from(exp), limit).unwrap().bit_size(), 333);
    }
    for exp in [-333, 333] {
        assert_eq!(Num::from(2).pow(&Num::from(exp), limit), Err(NumError::TooLarge));
    }
    // The cheap lower bound fits, but the exact power needs 335 bits.
    assert_eq!(Num::from(3).pow(&Num::from(211), limit), Err(NumError::TooLarge));
    assert_eq!(Num::from_literal("1e-100", limit).unwrap().bit_size(), 333);
    assert_eq!(Num::from_literal("1e-101", limit), Err(NumError::TooLarge));
}

#[test]
fn bit_sizes() {
    assert_eq!(Num::ZERO.bit_size(), 0);
    assert_eq!(Num::from(-1).bit_size(), 1);
    assert_eq!(Num::from(255).bit_size(), 8);
    assert_eq!(Num::from(i64::MIN).bit_size(), 64);
    assert_eq!(q(1, 3).bit_size(), 2);
    assert_eq!(q(-1000, 3).bit_size(), 10);
    assert_eq!(q(7, 6).add(&q(7, 5)), q(77, 30));
    assert_eq!(q(77, 30).bit_size(), 7);
}

/// 3.6.2: all literal forms enforce the exact size and bound allocation before parsing.
#[test]
fn literal_size_limits() {
    let digits = "7".repeat(32_768);
    for text in [
        digits.clone(),
        format!("0x{digits}"),
        format!("0o{digits}"),
        format!("{digits}.5e-1"),
        format!(".{digits}"),
    ] {
        assert_eq!(Num::from_literal(&text, 32), Err(NumError::TooLarge));
    }
    assert_eq!(Num::from_literal(&format!("0o{digits}8"), 32), Err(NumError::BadLiteral));
    assert_eq!(Num::from_literal(&format!(".{digits}e+"), 32), Err(NumError::BadLiteral));

    for (text, bits) in [
        ("0xff", 8),
        ("0X000ff", 8),
        ("0o000377", 8),
        ("255", 8),
        ("9223372036854775808", 64),
        ("81e-1", 7),
        ("12.5e-1", 3),
        ("1e-2", 7),
    ] {
        assert_eq!(Num::from_literal(text, bits).unwrap().bit_size(), bits);
        assert_eq!(Num::from_literal(text, bits - 1), Err(NumError::TooLarge));
    }
    for zero in ["0", "0x000", "0o00", ".000e-99999999999999999999999"] {
        assert_eq!(Num::from_literal(zero, 0), Ok(Num::ZERO));
    }
    assert_eq!(Num::from_literal("1", 0), Err(NumError::TooLarge));
    let zeros = "0".repeat(32_768);
    assert_eq!(Num::from_literal(&format!("1{zeros}e-32768"), 1), Ok(Num::ONE));
    assert_eq!(Num::from_literal(&format!(".5{zeros}"), 2), Ok(q(1, 2)));

    // The raw mantissa can be wider than the final reduced fraction.
    for (factor, denominator) in [(5, 2), (2, 5)] {
        let mantissa = Num::from(factor).pow(&Num::from(80), 300).unwrap();
        let denominator = Num::from(denominator).pow(&Num::from(80), 300).unwrap();
        let reduced = Num::ONE.div(&denominator).unwrap();
        let text = format!("{mantissa}e-80");
        let bits = reduced.bit_size();
        assert_eq!(Num::from_literal(&text, bits), Ok(reduced));
        assert_eq!(Num::from_literal(&text, bits - 1), Err(NumError::TooLarge));
    }
}

#[test]
fn literals() {
    let bad = |t: &str| Num::from_literal(t, 1 << 20) == Err(NumError::BadLiteral);
    for t in [
        "", "0b1", "1_000", "07", "1e", "1e+", ".", "e5", "1.2.3", "0x", "0o8", "1j", "-1", " 1",
        "1 ",
    ] {
        assert!(bad(t), "{t:?}");
    }
    for (t, want) in [
        ("0", "0"),
        ("0x1F", "31"),
        ("0O17", "15"),
        ("1.", "1"),
        (".5", "0.5"),
        ("007.50", "7.5"),
        ("2.5E6", "2500000"),
        ("1e-3", "0.001"),
        ("12.5e-1", "1.25"),
        ("0.000", "0"),
        ("99999999999999999999", "99999999999999999999"),
    ] {
        assert_eq!(n(t).to_string(), want, "{t}");
    }
}

#[test]
fn int_strings() {
    let ok = |s: &str, b: i64| Num::parse_int(s, b).map(|v| v.to_string());
    assert_eq!(ok("+0x1F", 0), Ok("31".into()));
    assert_eq!(ok("-0b101", 0), Ok("-5".into()));
    assert_eq!(ok("0x1f", 16), Ok("31".into()));
    assert_eq!(ok("z", 36), Ok("35".into()));
    assert_eq!(ok("0", 0), Ok("0".into()));
    assert_eq!(ok("-0", 10), Ok("0".into()));
    for (s, b) in [
        ("010", 0),
        ("0x1f", 10),
        ("1_0", 10),
        ("", 10),
        ("-", 10),
        (" 1", 10),
        ("12", 2),
        ("0x", 0),
    ] {
        assert_eq!(Num::parse_int(s, b), Err(NumError::BadIntString), "{s:?} {b}");
    }
    for b in [1, 37, -1] {
        assert_eq!(Num::parse_int("1", b), Err(NumError::BadBase), "{b}");
    }
}

#[test]
fn exact_form_for_reports() {
    let e = q(-1, 3).to_exact();
    assert_eq!((e.num.as_str(), e.den.as_str(), e.text.as_str()), ("-1", "3", "-1/3"));
    let e = Num::from(7).to_exact();
    assert_eq!((e.num.as_str(), e.den.as_str(), e.text.as_str()), ("7", "1", "7"));
    assert_eq!(q(5, 2).numerator(), Num::from(5));
    assert_eq!(q(5, 2).denominator(), Num::from(2));
}

#[test]
fn error_codes() {
    use laylark_diag::Code;
    let id = |e: NumError| match e.code() {
        Code::Error(c) => c.id().to_string(),
        other => other.as_str().to_string(),
    };
    assert_eq!(id(NumError::DivisionByZero), "E2-1");
    assert_eq!(id(NumError::NotIntegerOperand), "E2-2");
    assert_eq!(id(NumError::GridNotPositive), "E2-3");
    assert_eq!(id(NumError::BadBase), "E2-10");
    assert_eq!(id(NumError::BadLiteral), "E1-2");
    assert_eq!(id(NumError::TooLarge), "limit:number-size");
}
