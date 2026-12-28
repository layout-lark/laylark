//! Numbers as text:
//!
//! - the canonical form of spec 2.3.2 (`Display`);
//! - numeric literals read exactly (1.2.2, 2.2.4);
//! - `int(s, base)` of 2.2.9;
//! - the E.1 form `{num, den, text}`.

use std::fmt;

use dashu_int::ops::UnsignedAbs;
use dashu_int::{IBig, UBig};
use dashu_ratio::RBig;
use laylark_diag::{Exact, Value};

use crate::{FIXED_DECIMAL_MAX_DIGITS, Num, NumError, Repr};

/// The canonical text of spec 2.3.2:
///
/// - an integer in decimal (`-42`);
/// - a denominator `2^a 5^b` as the shortest fixed-point decimal (`0.25`, `-0.15`);
/// - any other as `p/q` (`-1/3`).
impl fmt::Display for Num {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.repr() {
            Repr::Small(v) => write!(f, "{v}"),
            Repr::SmallRatio(n, d) => small_ratio_text(*n, d.get(), f),
            Repr::Big(b) => write!(f, "{b}"),
            Repr::Ratio(r) => ratio_text(r.numerator(), r.denominator(), f),
        }
    }
}

fn small_ratio_text(p: i32, q: u32, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut rest = q;
    let twos = rest.trailing_zeros();
    rest >>= twos;
    let mut fives = 0u32;
    while rest.is_multiple_of(5) {
        rest /= 5;
        fives += 1;
    }
    if rest != 1 {
        return write!(f, "{p}/{q}");
    }
    // q = 2^twos * 5^fives <= u32::MAX, so k <= 31 and |p| * 10^k / q <= 2^31 * 5^31 < 10^31 < u128::MAX.
    let k = twos.max(fives);
    let scale = (1u128 << (k - twos)) * 5u128.pow(k - fives);
    let mut scaled = u128::from(p.unsigned_abs()) * scale;
    let k_usize = k as usize;
    let mut buf = [b'0'; 40];
    let mut pos = buf.len();
    while scaled > 0 {
        pos -= 1;
        buf[pos] = b'0' + u8::try_from(scaled % 10).expect("digit");
        scaled /= 10;
    }
    let start = pos.min(buf.len() - k_usize - 1);
    let split = buf.len() - k_usize;
    let whole = std::str::from_utf8(&buf[start..split]).expect("ascii");
    let mut end = buf.len();
    while end > split && buf[end - 1] == b'0' {
        end -= 1;
    }
    let frac = std::str::from_utf8(&buf[split..end]).expect("ascii");
    let sign = if p < 0 { "-" } else { "" };
    write!(f, "{sign}{whole}.{frac}")
}

fn ratio_text(p: &IBig, q: &UBig, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut rest = q.clone();
    let twos = rest.trailing_zeros().unwrap_or(0);
    rest >>= twos;
    let fives = rest.remove(&UBig::from(5u8)).unwrap_or(0);
    if !rest.is_one() {
        return write!(f, "{p}/{q}");
    }
    // q divides 10^k; p * (10^k / q) is exact and has k decimals.
    let k = twos.max(fives);
    let scale = UBig::from(2u8).pow(k - twos) * UBig::from(5u8).pow(k - fives);
    let digits = (p.unsigned_abs() * scale).to_string();
    let digits = format!("{digits:0>width$}", width = k + 1);
    let (whole, frac) = digits.split_at(digits.len() - k);
    let sign = if p.sign() == dashu_int::Sign::Negative { "-" } else { "" };
    write!(f, "{sign}{whole}.{}", frac.trim_end_matches('0'))
}

impl Num {
    /// Format with exactly `digits` fractional places, rounding ties toward positive infinity.
    /// Precision above [`FIXED_DECIMAL_MAX_DIGITS`] returns [`NumError::TooManyDecimalDigits`].
    pub fn fixed_decimal_string(&self, digits: u32) -> Result<String, NumError> {
        if digits > FIXED_DECIMAL_MAX_DIGITS {
            return Err(NumError::TooManyDecimalDigits);
        }
        if digits == 0 {
            return Ok(self.round_half_up().to_string());
        }
        let digits = usize::try_from(digits).map_err(|_| NumError::TooManyDecimalDigits)?;
        if self.is_integer() {
            return Ok(format!("{self}.{}", "0".repeat(digits)));
        }

        // The scale is a formatting temporary, independent of the evaluator's bit limit.
        let scale = Num::from_ibig(IBig::from(10u8).pow(digits));
        let rounded = self.mul(&scale).round_half_up();
        let sign = if rounded.is_negative() { "-" } else { "" };
        let magnitude = rounded.abs().to_string();
        if magnitude.len() <= digits {
            return Ok(format!("{sign}0.{magnitude:0>digits$}"));
        }
        let (whole, fraction) = magnitude.split_at(magnitude.len() - digits);
        Ok(format!("{sign}{whole}.{fraction}"))
    }

    /// The value of a numeric literal token, read exactly (spec 1.2.2, 2.2.4). Accepted
    /// spellings:
    ///
    /// - decimal integers `0` or `[1-9][0-9]*`;
    /// - hexadecimal `0x...` and octal `0o...` integers, either case;
    /// - decimals `DecDigits '.' [DecDigits] [Exponent] | '.' DecDigits [Exponent] |
    ///   DecDigits Exponent`.
    ///
    /// Anything else is [`NumError::BadLiteral`], for example `0b1`, `1_000`, `07`, `1e`.
    /// Bounds on the digits and scale reject certainly oversized literals before allocating
    /// their big integer or rational. The exact result must also fit `max_bits`.
    pub fn from_literal(text: &str, max_bits: u64) -> Result<Num, NumError> {
        let radix = |prefix: [&str; 2], radix: u32| {
            prefix.iter().find_map(|p| text.strip_prefix(p)).map(|digits| (digits, radix))
        };
        let value = if let Some((digits, radix)) =
            radix(["0x", "0X"], 16).or_else(|| radix(["0o", "0O"], 8))
        {
            literal_integer(digits, radix, max_bits)?
        } else if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            if text.len() > 1 && text.starts_with('0') {
                return Err(NumError::BadLiteral);
            }
            literal_integer(text, 10, max_bits)?
        } else {
            decimal(text, max_bits)?
        };
        if value.bit_size() > max_bits {
            return Err(NumError::TooLarge);
        }
        Ok(value)
    }

    /// `int(s, base)` of spec 2.2.9, with the Starlark rules the prototype follows:
    ///
    /// - an optional sign;
    /// - with base 0, a prefix `0b`/`0o`/`0x` picks the base, otherwise the base is 10 and a
    ///   leading zero is refused;
    /// - with another base, a prefix is allowed when it names that base;
    /// - digits of the base only, no spaces or underscores.
    ///
    /// A base other than 0 or 2 to 36 is [`NumError::BadBase`]; other refusals are
    /// [`NumError::BadIntString`].
    pub fn parse_int(s: &str, base: i64) -> Result<Num, NumError> {
        let (negative, mut t) = match s.as_bytes().first() {
            Some(b'-') => (true, &s[1..]),
            Some(b'+') => (false, &s[1..]),
            _ => (false, s),
        };
        let prefix = match t.get(..2).map(str::to_ascii_lowercase).as_deref() {
            Some("0x") => Some(16),
            Some("0o") => Some(8),
            Some("0b") => Some(2),
            _ => None,
        };
        let mut base = base;
        if base == 0 {
            if let Some(p) = prefix {
                base = p;
                t = &t[2..];
            } else {
                if t.len() > 1 && t.starts_with('0') {
                    return Err(NumError::BadIntString);
                }
                base = 10;
            }
        } else if prefix == Some(base) {
            t = &t[2..];
        }
        let radix =
            u32::try_from(base).ok().filter(|b| (2..=36).contains(b)).ok_or(NumError::BadBase)?;
        if !valid_digits(t, radix) {
            return Err(NumError::BadIntString);
        }
        let value = integer(t, radix).ok_or(NumError::BadIntString)?;
        Ok(if negative { value.neg() } else { value })
    }

    /// The E.1 form: decimal numerator and denominator, and the canonical text.
    pub fn to_exact(&self) -> Exact {
        let (num, den) = match self.repr() {
            Repr::SmallRatio(n, d) => (n.to_string(), d.get().to_string()),
            Repr::Ratio(r) => (r.numerator().to_string(), r.denominator().to_string()),
            _ => (self.to_string(), "1".to_string()),
        };
        // Both parts are decimal digits and the denominator is positive.
        Exact::new(num, den, self.to_string()).unwrap_or_else(|| unreachable!())
    }
}

/// A number in diagnostics is its E.1 form.
impl From<&Num> for Value {
    fn from(n: &Num) -> Value {
        Value::Exact(n.to_exact())
    }
}

fn valid_digits(digits: &str, radix: u32) -> bool {
    !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix))
}

/// Construct a non-negative integer from already validated digits.
fn integer(digits: &str, radix: u32) -> Option<Num> {
    if let Ok(v) = i64::from_str_radix(digits, radix) {
        return Some(Num::from(v));
    }
    UBig::from_str_radix(digits, radix).ok().map(|v| Num::from_ibig(IBig::from(v)))
}

fn literal_integer(digits: &str, radix: u32, max_bits: u64) -> Result<Num, NumError> {
    if !valid_digits(digits, radix) {
        return Err(NumError::BadLiteral);
    }
    let digits = digits.trim_start_matches('0');
    let Some(first) = digits.chars().next() else {
        return Ok(Num::ZERO);
    };
    let rest = (digits.len() - 1) as u128;
    let lower_bound = if radix == 10 {
        decimal_bits(rest)
    } else {
        let leading = first.to_digit(radix).ok_or(NumError::BadLiteral)?;
        let leading_bits = u128::from(u32::BITS - leading.leading_zeros());
        rest * u128::from(radix.trailing_zeros()) + leading_bits
    };
    check_bits(lower_bound, max_bits)?;
    integer(digits, radix).ok_or(NumError::BadLiteral)
}

/// Lower bound on the bit length of 10^power. log2(10) is greater than 3.321.
fn decimal_bits(power: u128) -> u128 {
    power * 3321 / 1000 + 1
}

fn check_bits(lower_bound: u128, max_bits: u64) -> Result<(), NumError> {
    if lower_bound > u128::from(max_bits) { Err(NumError::TooLarge) } else { Ok(()) }
}

/// A decimal literal `d × 10^k`, exactly.
fn decimal(text: &str, max_bits: u64) -> Result<Num, NumError> {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(i) => (&text[..i], Some(&text[i + 1..])),
        None => (text, None),
    };
    let (whole, frac) = match mantissa.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (mantissa, None),
    };
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let frac_digits = frac.unwrap_or("");
    let form_ok = all_digits(whole)
        && all_digits(frac_digits)
        && (!whole.is_empty() || !frac_digits.is_empty())
        && (frac.is_some() || exponent.is_some());
    if !form_ok {
        return Err(NumError::BadLiteral);
    }
    // The exponent: an optional sign and at least one digit.
    let (exp_negative, exp_digits) = match exponent {
        None => (false, "0"),
        Some(e) => match e.as_bytes().first() {
            Some(b'-') => (true, &e[1..]),
            Some(b'+') => (false, &e[1..]),
            _ => (false, e),
        },
    };
    if exp_digits.is_empty() || !all_digits(exp_digits) {
        return Err(NumError::BadLiteral);
    }
    let mut digits = whole.bytes().chain(frac_digits.bytes());
    let Some(first) = digits.position(|b| b != b'0') else {
        return Ok(Num::ZERO);
    };
    // Move trailing decimal zeroes into the scale before bounding or parsing the mantissa.
    let (trailing, last) = frac_digits
        .bytes()
        .rev()
        .chain(whole.bytes().rev())
        .enumerate()
        .find(|&(_, b)| b != b'0')
        .ok_or(NumError::BadLiteral)?;
    let end = whole.len() + frac_digits.len() - trailing;
    let exp = i128::from(exp_digits.parse::<u64>().map_err(|_| NumError::TooLarge)?);
    let frac_len = i128::try_from(frac_digits.len()).map_err(|_| NumError::TooLarge)?;
    let trailing = i128::try_from(trailing).map_err(|_| NumError::TooLarge)?;
    let scale = if exp_negative { -exp } else { exp } - frac_len + trailing;
    let power = scale.unsigned_abs();
    let places = (end - first - 1) as u128;
    if scale >= 0 {
        check_bits(decimal_bits(places + power), max_bits)?;
    } else {
        // A mantissa without trailing zeroes cannot cancel both factors of 10.
        // Bound the denominator below and the cancellation from the numerator above.
        let (denominator, cancelled) = if last == b'5' {
            (power + 1, (power * 2322).div_ceil(1000))
        } else if last.is_multiple_of(2) {
            (power * 2321 / 1000 + 1, power)
        } else {
            (decimal_bits(power), 0)
        };
        check_bits(denominator.max(decimal_bits(places).saturating_sub(cancelled)), max_bits)?;
    }
    let whole_end = whole.len();
    let whole = &whole[first.min(whole_end)..end.min(whole_end)];
    let frac = &frac_digits[first.saturating_sub(whole_end)..end.saturating_sub(whole_end)];
    let joined;
    let digits = if whole.is_empty() {
        frac
    } else if frac.is_empty() {
        whole
    } else {
        joined = format!("{whole}{frac}");
        &joined
    };
    if scale == 0 {
        return integer(digits, 10).ok_or(NumError::BadLiteral);
    }
    if power <= 38
        && let Ok(m) = digits.parse::<u128>()
        && let Some(pow10) = 10u128.checked_pow(u32::try_from(power).expect("<= 38"))
    {
        if scale > 0 {
            if let Some(prod) = m.checked_mul(pow10)
                && let Ok(v) = i128::try_from(prod)
            {
                return Ok(Num::from_i128(v));
            }
        } else {
            return Ok(Num::from_ratio_u128(false, m, pow10));
        }
    }
    let m = UBig::from_str_radix(digits, 10).map_err(|_| NumError::BadLiteral)?;
    let power = UBig::from(10u8).pow(usize::try_from(power).map_err(|_| NumError::TooLarge)?);
    Ok(if scale >= 0 {
        Num::from_ibig(IBig::from(m * power))
    } else {
        Num::from_rbig(RBig::from_parts(IBig::from(m), power))
    })
}
