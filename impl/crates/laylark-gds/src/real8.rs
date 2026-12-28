//! Exact GDS REAL8 (spec 10.2.5).

use laylark_diag::{ErrorCode, codes};
use laylark_num::Num;

use crate::{CompatWarnings, GdsError, ReadPolicy, Result};

/// The original eight bytes of a normalized GDS REAL8 value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Real8([u8; 8]);

const MIN_MANTISSA: i64 = 1 << 52;
const MANTISSA_END: i64 = 1 << 56;

impl Real8 {
    pub const ZERO: Real8 = Real8([0; 8]);

    pub fn from_bytes(bytes: [u8; 8]) -> Result<Self> {
        Self::from_bytes_with_policy(bytes, ReadPolicy::Strict)
    }

    pub fn from_bytes_with_policy(bytes: [u8; 8], policy: ReadPolicy) -> Result<Self> {
        let mut warnings = CompatWarnings::default();
        Self::from_bytes_with_warnings(bytes, policy, &mut warnings)
    }

    pub fn from_bytes_with_warnings(
        bytes: [u8; 8],
        policy: ReadPolicy,
        warnings: &mut CompatWarnings,
    ) -> Result<Self> {
        if bytes == Self::ZERO.0 {
            return Ok(Self::ZERO);
        }
        if bytes[1..] == [0; 7] {
            if policy == ReadPolicy::TapeoutCompat {
                warnings.non_normalized_zero_real8 =
                    warnings.non_normalized_zero_real8.saturating_add(1);
                return Ok(Self::ZERO);
            }
            return Err(GdsError::invalid(codes::E10_4, None, "non-normalized REAL8"));
        }
        if bytes[1] < 0x10 {
            return Err(GdsError::invalid(codes::E10_4, None, "non-normalized REAL8"));
        }
        Ok(Self(bytes))
    }

    pub fn bytes(self) -> [u8; 8] {
        self.0
    }

    pub fn to_num(self) -> Result<Num> {
        let [head, a, b, c, d, e, f, g] = self.0;
        let mantissa = i64::from_be_bytes([0, a, b, c, d, e, f, g]);
        if mantissa == 0 {
            return Ok(Num::ZERO);
        }
        let signed = if head & 0x80 == 0 { mantissa } else { -mantissa };
        let exponent = 4 * (i32::from(head & 0x7f) - 64) - 56;
        Ok(&Num::from(signed) * &power_of_two(exponent, codes::E10_4)?)
    }

    /// Encode exactly, as required for a constructed `MAG` or `ANGLE`.
    pub fn encode_exact(value: &Num) -> Result<Self> {
        if value.is_zero() {
            return Ok(Self::ZERO);
        }
        let code = codes::E10_3;
        let magnitude = value.abs();
        if magnitude < power_of_two(-260, code)? || magnitude >= power_of_two(252, code)? {
            return Err(range_error(code));
        }
        let (exponent, mantissa) = scaled_mantissa(&magnitude, code)?;
        let mantissa = mantissa.to_i64().ok_or_else(|| {
            GdsError::invalid(code, None, "value is not exactly representable as REAL8")
        })?;
        pack(value.is_negative(), exponent, mantissa, code)
    }

    /// Round a positive units value to the nearest normal value, with ties to even.
    pub fn round_units(value: &Num) -> Result<Self> {
        let code = codes::E10_7;
        if !value.is_positive() {
            return Err(GdsError::invalid(code, None, "UNITS value must be positive"));
        }
        if *value <= power_of_two(-261, code)? || *value >= power_of_two(252, code)? {
            return Err(range_error(code));
        }
        if *value < power_of_two(-260, code)? {
            return pack(false, 0, MIN_MANTISSA, code);
        }

        let (mut exponent, scaled) = scaled_mantissa(value, code)?;
        let lower = scaled.floor();
        let mut mantissa = lower.to_i64().ok_or_else(|| range_error(code))?;
        let half = &(&scaled - &lower) * &Num::from(2);
        if half > Num::ONE || (half == Num::ONE && mantissa % 2 != 0) {
            mantissa += 1;
        }
        if mantissa == MANTISSA_END {
            mantissa = MIN_MANTISSA;
            exponent += 1;
        }
        pack(false, exponent, mantissa, code)
    }

    pub fn is_positive(self) -> bool {
        self != Self::ZERO && self.0[0] & 0x80 == 0
    }
}

fn scaled_mantissa(value: &Num, code: ErrorCode) -> Result<(i32, Num)> {
    let numerator_bits = value.numerator().bit_size();
    let denominator_bits = value.denominator().bit_size();
    // Range checks have already bounded the difference, even for large input terms.
    let gap =
        i32::try_from(numerator_bits.abs_diff(denominator_bits)).map_err(|_| range_error(code))?;
    let gap = if numerator_bits < denominator_bits { -gap } else { gap };
    let mut exponent = gap.div_euclid(4);
    if *value >= power_of_two(4 * exponent, code)? {
        exponent += 1;
    }
    let mantissa = value * &power_of_two(56 - 4 * exponent, code)?;
    Ok((exponent + 64, mantissa))
}

fn power_of_two(exponent: i32, code: ErrorCode) -> Result<Num> {
    Num::from(2).pow(&Num::from(exponent), 313).map_err(|_| range_error(code))
}

fn pack(negative: bool, exponent: i32, mantissa: i64, code: ErrorCode) -> Result<Real8> {
    if !(0..=127).contains(&exponent) || !(MIN_MANTISSA..MANTISSA_END).contains(&mantissa) {
        return Err(range_error(code));
    }
    let mut bytes = mantissa.to_be_bytes();
    bytes[0] = u8::try_from(exponent).map_err(|_| range_error(code))?;
    if negative {
        bytes[0] |= 0x80;
    }
    Ok(Real8(bytes))
}

fn range_error(code: ErrorCode) -> GdsError {
    GdsError::invalid(code, None, "value is outside the normalized REAL8 range")
}
