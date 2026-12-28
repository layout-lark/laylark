//! The bit operations of spec 2.2.5 on integers, with the two's complement semantics of
//! arbitrary-precision integers: `~x`, `x & y`, `x | y`, `x ^ y`, `x << n`, `x >> n`.
//! A non-integer operand is [`NumError::NotIntegerOperand`] (`E2-2`); a negative shift count is
//! [`NumError::NegativeShift`] (`E2-3`), checked after the operands' types, as the prototype
//! does.

use dashu_int::IBig;
use dashu_int::ops::BitTest;

use crate::{Num, NumError, Repr};

impl Num {
    /// `~x`, that is `-x - 1`.
    pub fn bit_not(&self) -> Result<Num, NumError> {
        match self.repr() {
            Repr::Small(v) => Ok(Num::from(!v)),
            Repr::Big(b) => Ok(Num::from_ibig(!IBig::clone(b))),
            Repr::SmallRatio(..) | Repr::Ratio(_) => Err(NumError::NotIntegerOperand),
        }
    }

    /// `x & y`.
    pub fn bit_and(&self, other: &Num) -> Result<Num, NumError> {
        self.bitwise(other, |a, b| a & b, |a, b| a & b)
    }

    /// `x | y`.
    pub fn bit_or(&self, other: &Num) -> Result<Num, NumError> {
        self.bitwise(other, |a, b| a | b, |a, b| a | b)
    }

    /// `x ^ y`.
    pub fn bit_xor(&self, other: &Num) -> Result<Num, NumError> {
        self.bitwise(other, |a, b| a ^ b, |a, b| a ^ b)
    }

    fn bitwise(
        &self,
        other: &Num,
        small: fn(i64, i64) -> i64,
        big: fn(IBig, IBig) -> IBig,
    ) -> Result<Num, NumError> {
        match (self.repr(), other.repr()) {
            (Repr::Small(a), Repr::Small(b)) => Ok(Num::from(small(*a, *b))),
            _ => match (self.to_ibig(), other.to_ibig()) {
                (Some(a), Some(b)) => Ok(Num::from_ibig(big(a, b))),
                _ => Err(NumError::NotIntegerOperand),
            },
        }
    }

    /// `x << n`. Refuses with [`NumError::TooLarge`], before computing, a result of more than
    /// `max_bits` bits.
    pub fn shl(&self, n: &Num, max_bits: u64) -> Result<Num, NumError> {
        let n = shift_count(self, n)?;
        if self.is_zero() {
            return Ok(Num::ZERO);
        }
        let n = n.ok_or(NumError::TooLarge)?;
        if self.bit_size().saturating_add(n) > max_bits {
            return Err(NumError::TooLarge);
        }
        if let (Repr::Small(v), Ok(s)) = (self.repr(), u32::try_from(n))
            && s < 63
            && (v << s) >> s == *v
        {
            return Ok(Num::from(v << s));
        }
        let s = usize::try_from(n).map_err(|_| NumError::TooLarge)?;
        Ok(Num::from_ibig(self.to_ibig().unwrap_or_default() << s))
    }

    /// `x >> n`, rounding toward negative infinity (`-8 >> 1 == -4`, `-1 >> 5 == -1`).
    pub fn shr(&self, n: &Num) -> Result<Num, NumError> {
        let n = shift_count(self, n)?;
        let sign_only = Num::from(if self.is_negative() { -1 } else { 0 });
        match (self.repr(), n) {
            (Repr::Small(v), Some(n)) => Ok(Num::from(v >> n.min(63))),
            // Shifting by the bit length or more leaves only the sign.
            (Repr::Big(b), Some(n)) => match usize::try_from(n) {
                Ok(s) if s < b.bit_len() => Ok(Num::from_ibig(IBig::clone(b) >> s)),
                _ => Ok(sign_only),
            },
            _ => Ok(sign_only),
        }
    }
}

/// Checks the operands of a shift; the count as `u64`, `None` when it does not fit.
fn shift_count(x: &Num, n: &Num) -> Result<Option<u64>, NumError> {
    if !x.is_integer() || !n.is_integer() {
        return Err(NumError::NotIntegerOperand);
    }
    if n.is_negative() {
        return Err(NumError::NegativeShift);
    }
    Ok(n.to_i64().and_then(|n| u64::try_from(n).ok()))
}
