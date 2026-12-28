use std::fmt::{self, Write};

use laylark_num::{Num, NumError};

use crate::{EvidenceError, LimitKind, Result, error::check_size};

/// The three string-valued fields of an E.1 exact number, after JSON parsing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExactFields<'a> {
    pub num: &'a str,
    pub den: &'a str,
    pub text: &'a str,
}

/// Inclusive limits on the terms and the UTF-8 length of each input field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExactLimits {
    pub max_bits: u64,
    pub max_field_bytes: u64,
}

/// Write one compact E.1 number object in `num`, `den`, `text` order.
pub fn write_exact(out: &mut (impl fmt::Write + ?Sized), value: &Num) -> Result<()> {
    let fields = value.to_exact();
    write!(
        out,
        "{{\"num\":\"{}\",\"den\":\"{}\",\"text\":\"{}\"}}",
        fields.num, fields.den, fields.text
    )?;
    Ok(())
}

/// Write one compact E.1 number object in canonical sorted key order (`den`, `num`, `text`).
pub fn write_exact_canonical(out: &mut (impl fmt::Write + ?Sized), value: &Num) -> fmt::Result {
    if let Some((num, den)) = value.small_parts() {
        if den == 1 {
            write!(out, "{{\"den\":\"1\",\"num\":\"{num}\",\"text\":\"{num}\"}}")
        } else {
            write!(out, "{{\"den\":\"{den}\",\"num\":\"{num}\",\"text\":\"{value}\"}}")
        }
    } else {
        let fields = value.to_exact();
        write!(
            out,
            "{{\"den\":\"{}\",\"num\":\"{}\",\"text\":\"{}\"}}",
            fields.den, fields.num, fields.text
        )
    }
}

/// Decode reduced decimal terms with a positive denominator and canonical `text`.
pub fn decode_exact(fields: ExactFields<'_>, limits: ExactLimits) -> Result<Num> {
    decode_fields(fields, limits).map_err(|(_, error)| error)
}

pub(crate) fn decode_fields(
    fields: ExactFields<'_>,
    limits: ExactLimits,
) -> std::result::Result<Num, (&'static str, EvidenceError)> {
    for (key, field) in [("num", fields.num), ("den", fields.den), ("text", fields.text)] {
        check_size(field.len(), LimitKind::ExactFieldBytes, limits.max_field_bytes)
            .map_err(|e| (key, e))?;
    }
    let negative = fields.num.starts_with('-');
    let digits = fields.num.strip_prefix('-').unwrap_or(fields.num);
    if negative && digits == "0" {
        return Err(("num", EvidenceError::InvalidExact));
    }
    if fields.den == "0" {
        return Err(("den", EvidenceError::InvalidExact));
    }
    let numerator = unsigned_decimal(digits, limits.max_bits).map_err(|e| ("num", e))?;
    let numerator = if negative { -&numerator } else { numerator };
    let denominator = unsigned_decimal(fields.den, limits.max_bits).map_err(|e| ("den", e))?;
    let value = numerator.div(&denominator).map_err(|_| ("den", EvidenceError::InvalidExact))?;
    if value.denominator() != denominator {
        return Err(("den", EvidenceError::InvalidExact));
    }

    let mut expected = MatchText(fields.text);
    if write!(expected, "{value}").is_err() || !expected.0.is_empty() {
        return Err(("text", EvidenceError::InvalidExact));
    }
    Ok(value)
}

fn unsigned_decimal(digits: &str, max_bits: u64) -> Result<Num> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(EvidenceError::InvalidExact);
    }
    // I-02 checks leading zeroes and bounds the integer before parsing its big digits.
    Num::from_literal(digits, max_bits).map_err(|err| match err {
        NumError::TooLarge => EvidenceError::Limit { kind: LimitKind::ExactBits, limit: max_bits },
        _ => EvidenceError::InvalidExact,
    })
}

struct MatchText<'a>(&'a str);

impl fmt::Write for MatchText<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0 = self.0.strip_prefix(text).ok_or(fmt::Error)?;
        Ok(())
    }
}
