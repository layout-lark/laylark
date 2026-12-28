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
    assert_eq!(std::mem::size_of::<Num>(), 16);
}

/// F.1.3: integers stay integers, and every result folds back to its smallest form.
#[test]
fn each_value_has_one_form() {
    assert!(matches!(q(4, 2).0, Repr::Small(2)));
    assert!(matches!(q(1, 3).0, Repr::SmallRatio(1, d) if d.get() == 3));
    assert!(matches!(q(i64::from(i32::MAX) + 1, 3).0, Repr::Ratio(_)));
    let max = Num::from(i64::MAX);
    let over = max.add(&Num::ONE);
    assert!(matches!(over.0, Repr::Big(_)));
    assert!(matches!(over.sub(&Num::ONE).0, Repr::Small(i64::MAX)));
    assert!(matches!(Num::from(i64::MIN).neg().neg().0, Repr::Small(i64::MIN)));
    assert!(matches!(q(1, 3).mul(&Num::from(3)).0, Repr::Small(1)));
    assert!(matches!(q(i64::from(i32::MIN), 3).0, Repr::SmallRatio(i32::MIN, d) if d.get() == 3));
    assert!(matches!(q(i64::from(i32::MIN), 3).neg().0, Repr::Ratio(_)));
    assert!(matches!(
        q(i64::from(i32::MIN), 3).neg().neg().0,
        Repr::SmallRatio(i32::MIN, d) if d.get() == 3
    ));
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

fn assert_canonical_and_matches_rbig(actual: &Num, expected: &RBig, ctx: &str) {
    assert_eq!(actual.to_rbig(), *expected, "value mismatch: {ctx}");
    // Verify canonical uniqueness against from_rbig.
    let via_rbig = Num::from_rbig(expected.clone());
    assert_eq!(actual, &via_rbig, "equality mismatch: {ctx}");
    assert_eq!(
        std::mem::discriminant(&actual.0),
        std::mem::discriminant(&via_rbig.0),
        "non-canonical form: {ctx}"
    );
    assert_eq!(actual.to_string(), via_rbig.to_string(), "display mismatch: {ctx}");
    assert_eq!(actual.bit_size(), via_rbig.bit_size(), "bit_size mismatch: {ctx}");
    assert_eq!(actual.signum(), via_rbig.signum(), "signum mismatch: {ctx}");
    assert_eq!(actual.is_integer(), via_rbig.is_integer(), "is_integer mismatch: {ctx}");
    assert_eq!(actual.numerator(), via_rbig.numerator(), "numerator mismatch: {ctx}");
    assert_eq!(actual.denominator(), via_rbig.denominator(), "denominator mismatch: {ctx}");
    assert_eq!(actual.to_exact(), via_rbig.to_exact(), "to_exact mismatch: {ctx}");
    let mut h1 = std::collections::hash_map::DefaultHasher::new();
    let mut h2 = std::collections::hash_map::DefaultHasher::new();
    actual.hash(&mut h1);
    via_rbig.hash(&mut h2);
    assert_eq!(h1.finish(), h2.finish(), "hash mismatch: {ctx}");
}

#[test]
fn small_ratio_differential_edges_and_randomized() {
    use dashu_int::UBig;
    use dashu_int::ops::Abs;

    let mut samples: Vec<Num> = vec![
        Num::ZERO,
        Num::ONE,
        Num::from(-1),
        Num::from(2),
        Num::from(-2),
        Num::from(1000),
        Num::from(-1000),
        Num::from(i32::MIN),
        Num::from(i32::MAX),
        Num::from(i64::MIN),
        Num::from(i64::MAX),
        Num::from(i64::MAX).add(&Num::ONE),
        Num::from(i64::MIN).sub(&Num::ONE),
        q(1, 2),
        q(-1, 2),
        q(3, 2),
        q(-3, 2),
        q(1, 3),
        q(-1, 3),
        q(2, 3),
        q(-2, 3),
        q(1, 1000),
        q(-1, 1000),
        q(600, 1000),
        q(-600, 1000),
        q(1, 10),
        q(2, 10),
        q(3, 10),
        q(i64::from(i32::MIN), 3),
        q(i64::from(i32::MIN), 5),
        q(i64::from(i32::MAX), 2),
        q(i64::from(i32::MAX), i64::from(u32::MAX)),
        q(i64::from(i32::MIN), i64::from(u32::MAX)),
        q(1, i64::from(u32::MAX)),
        q(-1, i64::from(u32::MAX)),
        q(1, 1 << 31),
        q(-1, 1 << 31),
        q(1, 1_220_703_125), // 5^13
        q(i64::from(i32::MAX) + 1, 3),
        q(i64::from(i32::MIN) - 1, 3),
        q(1, i64::from(u32::MAX) + 1),
    ];

    // Deterministic LCG for pseudo-random coverage across small, boundary and promoted rationals.
    let mut seed: u64 = 0x5eed_cafe_1234_5678;
    let mut next_u64 = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed
    };
    let dens = [1i64, 2, 3, 4, 5, 7, 8, 10, 12, 100, 1000, 65535, 65536, 1_000_000_000, i64::from(u32::MAX)];
    for _ in 0..48 {
        let r = next_u64();
        let d = dens[usize::try_from(r % (dens.len() as u64)).unwrap()];
        let raw_n = i64::from_ne_bytes(next_u64().to_ne_bytes());
        let raw_i32 = i32::from_ne_bytes(next_u64().to_ne_bytes()[..4].try_into().unwrap());
        let n = match r % 4 {
            0 => raw_n % 10_000,
            1 => i64::from(raw_i32),
            2 => raw_n,
            _ => i64::from(i32::MIN) + i64::from(raw_i32.unsigned_abs() % 5),
        };
        samples.push(q(n, d));
    }

    // Confirm 0.1 + 0.2 == 0.3 stays exact in SmallRatio.
    assert_eq!(n("0.1").add(&n("0.2")), n("0.3"));
    assert!(matches!(n("0.3").0, Repr::SmallRatio(3, d) if d.get() == 10));

    let half = RBig::from_parts(IBig::ONE, UBig::from(2u8));
    let grids = [q(1, 1000), q(5, 1000), q(1, 2), q(2, 3), Num::ONE, Num::from(10), q(1, i64::from(u32::MAX))];

    for a in &samples {
        let ra = a.to_rbig();
        assert_canonical_and_matches_rbig(&a.neg(), &(-ra.clone()), "neg");
        assert_canonical_and_matches_rbig(&a.abs(), &ra.clone().abs(), "abs");
        assert_canonical_and_matches_rbig(&a.floor(), &RBig::from(ra.floor()), "floor");
        assert_canonical_and_matches_rbig(&a.ceil(), &RBig::from(ra.ceil()), "ceil");
        assert_canonical_and_matches_rbig(
            &a.round_half_up(),
            &RBig::from((ra.clone() + half.clone()).floor()),
            "round_half_up",
        );
        for g in &grids {
            let rg = g.to_rbig();
            assert_canonical_and_matches_rbig(
                &a.floor_to(g).unwrap(),
                &(RBig::from((ra.clone() / rg.clone()).floor()) * rg.clone()),
                "floor_to",
            );
            assert_canonical_and_matches_rbig(
                &a.ceil_to(g).unwrap(),
                &(RBig::from((ra.clone() / rg.clone()).ceil()) * rg.clone()),
                "ceil_to",
            );
            assert_canonical_and_matches_rbig(
                &a.round_to(g).unwrap(),
                &(RBig::from((ra.clone() / rg.clone() + half.clone()).floor()) * rg),
                "round_to",
            );
        }
        for b in &samples {
            let rb = b.to_rbig();
            assert_eq!(a.cmp(b), ra.cmp(&rb), "cmp({a}, {b})");
            assert_eq!(a == b, ra == rb, "eq({a}, {b})");
            assert_canonical_and_matches_rbig(&a.add(b), &(ra.clone() + rb.clone()), "add");
            assert_canonical_and_matches_rbig(&a.sub(b), &(ra.clone() - rb.clone()), "sub");
            assert_canonical_and_matches_rbig(&a.mul(b), &(ra.clone() * rb.clone()), "mul");
            if !b.is_zero() {
                let q_rb = ra.clone() / rb.clone();
                assert_canonical_and_matches_rbig(&a.div(b).unwrap(), &q_rb, "div");
                let fl = q_rb.floor();
                assert_canonical_and_matches_rbig(&a.floor_div(b).unwrap(), &RBig::from(fl.clone()), "floor_div");
                let rem_rb = ra.clone() - RBig::from(fl) * rb.clone();
                assert_canonical_and_matches_rbig(&a.rem(b).unwrap(), &rem_rb, "rem");
            }
        }
    }
}
