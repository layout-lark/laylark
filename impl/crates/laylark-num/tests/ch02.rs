//! The number part of the prototype's `prototype/tests/test_ch02_values.py` (W02 acceptance),
//! case by case: `ArithmeticTest`, `RoundingTest`, the number cases of `IntBuiltinTest` and
//! `NumberTextTest`. Each expression is written as in the prototype's test and evaluated by
//! `common::run`, which prints what `print(expr)` prints.
//!
//! Left out, because they test the language rather than numbers: `bool` in arithmetic (2.1.6),
//! `**=` rebinding, `pm` being undefined, `floor("1")`, `int()` arity and keyword checks, numbers
//! inside containers other than lists, and string concatenation.

mod common;

use common::run;

/// `(expr, printed)` pairs, like the prototype's `outs`.
fn outs(pairs: &[(&str, &str)]) {
    let mut wrong = Vec::new();
    for (e, want) in pairs {
        let got = run(e);
        if got != *want {
            wrong.push(format!("{e}: got {got}, want {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Every expression fails with `code`, like the prototype's `assertCode`.
fn codes(code: &str, exprs: &[&str]) {
    let pairs: Vec<(&str, String)> = exprs.iter().map(|e| (*e, format!("error {code}"))).collect();
    let pairs: Vec<(&str, &str)> = pairs.iter().map(|(e, w)| (*e, w.as_str())).collect();
    outs(&pairs);
}

// ---- ArithmeticTest ----------------------------------------------------------------

/// spec 2.2.1, 2.2.5: exact rational arithmetic.
#[test]
fn exact_operations() {
    outs(&[
        ("1 / 3 + 1 / 6", "0.5"),
        ("1 / 3 * 3 == 1", "True"),
        ("4 / 2", "2"),
        ("0.1 + 0.2", "0.3"),
        ("0.1 + 0.2 == 0.3", "True"),
        ("2 ** 100", "1267650600228229401496703205376"),
        ("(2 / 3) ** 2", "4/9"),
        ("+(1 / 3)", "1/3"),
        ("-(1 / 3)", "-1/3"),
    ]);
}

/// spec 2.2.5: `x // y = floor(x / y)`; `x % y` has the sign of `y`.
#[test]
fn floor_division_and_modulo() {
    outs(&[
        ("7 // 2", "3"),
        ("7.5 // 2", "3"),
        ("7.5 % 2", "1.5"),
        ("-7.5 // 2", "-4"),
        ("-7.5 % 2", "0.5"),
        ("7 % -2", "-1"),
        ("7 // -2", "-4"),
        ("(1 / 3) // (1 / 7)", "2"),
        ("(1 / 3) % (1 / 7)", "1/21"),
    ]);
}

/// spec 2.2.5, 2.8: `/`, `//`, `%` by zero are E2-1.
#[test]
fn division_by_zero() {
    codes("E2-1", &["1 / 0", "1 // 0", "1 % 0", "0.5 / 0.0", "(1 / 3) % 0"]);
}

/// spec 2.2.5: integer exponents, `0 ** 0 == 1`.
#[test]
fn power() {
    outs(&[
        ("0 ** 0", "1"),
        ("(1 / 2) ** -2", "4"),
        ("(-1 / 2) ** 3", "-0.125"),
        ("2 ** 3 ** 2", "512"),
        ("-2 ** 2", "-4"),
        ("3 ** 4.0", "81"),
    ]);
}

/// spec 2.2.5: `0 ** n` with `n < 0` is E2-1; a non-integer exponent is E2-3.
#[test]
fn power_errors() {
    codes("E2-1", &["0 ** -1"]);
    codes("E2-3", &["4 ** (1 / 2)"]);
}

/// spec 2.2.5: bit operations on integers, two's complement.
#[test]
fn bitwise() {
    outs(&[
        ("5 & 3", "1"),
        ("5 | 3", "7"),
        ("5 ^ 3", "6"),
        ("~5", "-6"),
        ("1 << 70", "1180591620717411303424"),
        ("-8 >> 1", "-4"),
        ("-1 & 255", "255"),
        ("4 / 2 & 3", "2"),
    ]);
}

/// spec 2.2.5: non-integer operands of bit operations are E2-2; negative shifts are E2-3.
#[test]
fn bitwise_errors() {
    codes("E2-2", &["0.5 & 1", "1 | (1 / 3)", "~(1 / 2)", "(1 / 2) << 1"]);
    codes("E2-3", &["1 << -1", "1 >> -1"]);
}

/// spec 2.2.6: exact comparisons.
#[test]
fn total_order() {
    outs(&[
        ("1 / 3 < 0.334", "True"),
        ("1 / 3 > 0.333", "True"),
        ("2 / 6 == 1 / 3", "True"),
        ("0.1 != 0.10000000000000001", "True"),
        ("abs(-1 / 3)", "1/3"),
        ("min(1 / 3, 0.3, 1)", "0.3"),
        ("max([1 / 3, 0.3])", "1/3"),
    ]);
}

/// spec 2.2.3, 2.2.7: the unit constants are plain numbers; no implicit grid rounding.
#[test]
fn unit_constants() {
    outs(&[
        ("um", "1"),
        ("nm", "0.001"),
        ("mm", "1000"),
        ("180 * nm", "0.18"),
        ("nm == 1e-3", "True"),
        ("(1 / 3) * nm", "1/3000"),
    ]);
}

// ---- RoundingTest ------------------------------------------------------------------

/// spec 2.2.8: floor and ceil without a grid.
#[test]
fn floor_ceil_basic() {
    outs(&[
        ("floor(1.5)", "1"),
        ("floor(-1.5)", "-2"),
        ("ceil(1.5)", "2"),
        ("ceil(-1.5)", "-1"),
        ("floor(3)", "3"),
        ("ceil(-3)", "-3"),
        ("floor(-1e-1)", "-1"),
    ]);
}

/// spec 2.2.8: `round(x) = floor(x + 1/2)`.
#[test]
fn round_half_up() {
    outs(&[
        ("round(0.5)", "1"),
        ("round(-0.5)", "0"),
        ("round(-1.5)", "-1"),
        ("round(2.5)", "3"),
        ("round(1 / 3)", "0"),
        ("round(-0.51)", "-1"),
    ]);
}

/// spec 2.2.8: grid multiples and the examples of 2.2.8 (`w = 1 / 3`).
#[test]
fn grid_argument() {
    outs(&[
        ("ceil(1 / 3, 5 * nm)", "0.335"),
        ("round(1 / 3, 5 * nm)", "0.335"),
        ("floor(1 / 3, 5 * nm)", "0.33"),
        ("floor(1 / 3 * 1000)", "333"),
        ("floor(7, 2)", "6"),
        ("ceil(7, grid=2)", "8"),
        ("round(7, 2)", "8"),
        ("round(-7, 2)", "-6"),
        ("floor(1, 1 / 3)", "1"),
    ]);
}

/// spec 2.2.8: `round(x, g) == floor(x / g + 1/2) * g` for an odd grid.
#[test]
fn round_grid_definition() {
    for x in ["-1", "-2 / 3", "0", "5 / 14", "1.5", "3 / 14"] {
        let e = format!("round({x}, 3 / 7) == floor(({x}) / (3 / 7) + 1 / 2) * (3 / 7)");
        assert_eq!(run(&e), "True", "{e}");
    }
}

/// spec 2.2.8: `grid <= 0` is E2-3.
#[test]
fn grid_not_positive() {
    codes("E2-3", &["floor(1, 0)", "ceil(1, -1)", "round(1, 0)", "floor(1, grid=-1 / 2)"]);
}

/// A.3, 6.4.6: grid points around the square root.
#[test]
fn sqrt_floor_ceil() {
    outs(&[
        ("sqrt_floor(2)", "1"),
        ("sqrt_ceil(2)", "2"),
        ("sqrt_floor(4)", "2"),
        ("sqrt_ceil(4)", "2"),
        ("sqrt_floor(2, 0.1)", "1.4"),
        ("sqrt_ceil(2, 0.1)", "1.5"),
        ("sqrt_floor(1 / 4)", "0"),
        ("sqrt_ceil(1 / 4)", "1"),
        ("sqrt_floor(1 / 4, 1 / 2)", "0.5"),
        ("sqrt_ceil(0)", "0"),
        ("sqrt_floor(10 ** 40 + 1)", "100000000000000000000"),
    ]);
}

/// A.3: `x < 0` or `grid <= 0` is E2-3.
#[test]
fn sqrt_errors() {
    codes("E2-3", &["sqrt_floor(-1)", "sqrt_ceil(-1 / 4)", "sqrt_floor(4, 0)", "sqrt_ceil(4, -1)"]);
}

// ---- IntBuiltinTest ----------------------------------------------------------------

/// spec 2.2.9: integers unchanged, including integral rationals; `int(3/2)` is E2-3.
#[test]
fn int_of_numbers() {
    outs(&[("int(4 / 2)", "2"), ("int(-7)", "-7"), ("int(2.0)", "2")]);
    outs(&[("[int(True), int(False)]", "[1, 0]")]);
    codes("E2-3", &["int(3 / 2)", "int(-3 / 2)"]);
}

/// spec 2.2.9, A.2.1: integer strings with a base; `int("bad")` is E2-10.
#[test]
fn int_of_strings() {
    outs(&[
        ("int(\"12\")", "12"),
        ("int(\"-12\")", "-12"),
        ("int(\"1010\", 2)", "10"),
        ("int(\"0b1010\", 0)", "10"),
        ("int(\"0x1f\", 0)", "31"),
        ("int(\"0o17\", 0)", "15"),
        ("int(\"ff\", 16)", "255"),
    ]);
    codes("E2-10", &["int(\"bad\")"]);
}

// ---- NumberTextTest ----------------------------------------------------------------

/// spec 2.3.2: integers without a decimal point.
#[test]
fn integers() {
    outs(&[
        ("0", "0"),
        ("-42", "-42"),
        ("-0.0", "0"),
        ("1.000", "1"),
        ("2.5e6", "2500000"),
        ("1e20", "100000000000000000000"),
    ]);
}

/// spec 2.3.2: the shortest fixed-point text for `q = 2^a 5^b`.
#[test]
fn finite_decimals() {
    outs(&[
        ("1 / 2", "0.5"),
        ("1 / 4", "0.25"),
        ("-3 / 20", "-0.15"),
        ("5 / 2", "2.5"),
        ("1 / 1000000", "0.000001"),
        ("1.50", "1.5"),
        ("100 / 8", "12.5"),
        ("1e-20", "0.00000000000000000001"),
        ("-1 / 1024", "-0.0009765625"),
    ]);
}

/// spec 2.3.2: `p/q` for decimals that do not end, the sign on the numerator.
#[test]
fn fractions() {
    outs(&[
        ("1 / 3", "1/3"),
        ("-1 / 3", "-1/3"),
        ("2 / 6", "1/3"),
        ("1 / 7", "1/7"),
        ("1 / 12", "1/12"),
        ("-7 / 6", "-7/6"),
        ("1 / -3", "-1/3"),
        ("10 / 3", "10/3"),
    ]);
}

/// spec 2.3.2: the same rule inside a list.
#[test]
fn in_lists() {
    outs(&[("[1 / 3, -1 / 3]", "[1/3, -1/3]"), ("[floor(2 * um * 1000)]", "[2000]")]);
}
