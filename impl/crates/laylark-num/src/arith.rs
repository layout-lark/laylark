//! Arithmetic of spec 2.2.5: `-x`, `+ - * /`, `//`, `%` and `**`.
//!
//! Each operation tries the `i64` fast path first (checked, so overflow falls through), then
//! big integers when both operands are integers, then big rationals; the result is folded back
//! to its smallest form.

use std::num::NonZeroU32;
use std::ops::{Add, Mul, Neg, Sub};

use dashu_int::IBig;
use dashu_int::ops::DivRem;

use crate::{Num, NumError, Repr, gcd_u32, gcd_u64};

#[inline]
fn add_same_den(sum: i64, den: NonZeroU32) -> Num {
    if sum == 0 {
        return Num::ZERO;
    }
    let d = u64::from(den.get());
    let abs = sum.unsigned_abs();
    let g = gcd_u64(abs, d);
    if g == 1
        && let Ok(n) = i32::try_from(sum)
    {
        return Num(Repr::SmallRatio(n, den));
    }
    Num::from_reduced_u64(sum < 0, abs / g, d / g)
}

#[inline]
fn mul_small_and_ratio(a: i64, bn: i32, bd: NonZeroU32) -> Num {
    if a == 0 {
        return Num::ZERO;
    }
    let ua = a.unsigned_abs();
    let d = u64::from(bd.get());
    let g = gcd_u64(ua, d);
    let den = d / g;
    let num = u128::from(ua / g) * u128::from(bn.unsigned_abs());
    Num::from_reduced_u128((a < 0) ^ (bn < 0), num, u128::from(den))
}

impl Num {
    /// `-x`.
    pub fn neg(&self) -> Num {
        match self.repr() {
            Repr::Small(v) => {
                v.checked_neg().map_or_else(|| Num::from_i128(-i128::from(*v)), Num::from)
            }
            Repr::SmallRatio(n, d) => match n.checked_neg() {
                Some(neg_n) => Num(Repr::SmallRatio(neg_n, *d)),
                None => Num::from_reduced_u64(false, u64::from(n.unsigned_abs()), u64::from(d.get())),
            },
            Repr::Big(b) => Num::from_ibig(-IBig::clone(b)),
            Repr::Ratio(_) => Num::from_rbig(-self.to_rbig()),
        }
    }

    /// `abs(x)` (2.2.6).
    pub fn abs(&self) -> Num {
        if self.is_negative() { self.neg() } else { self.clone() }
    }

    /// `x + y`.
    pub fn add(&self, other: &Num) -> Num {
        match (self.repr(), other.repr()) {
            (Repr::Small(a), Repr::Small(b)) => a
                .checked_add(*b)
                .map_or_else(|| Num::from_i128(i128::from(*a) + i128::from(*b)), Num::from),
            (Repr::SmallRatio(an, ad), Repr::SmallRatio(bn, bd)) => {
                if ad == bd {
                    add_same_den(i64::from(*an) + i64::from(*bn), *ad)
                } else {
                    let num =
                        i128::from(*an) * i128::from(bd.get()) + i128::from(*bn) * i128::from(ad.get());
                    let den = u64::from(ad.get()) * u64::from(bd.get());
                    Num::from_ratio_i128(num, u128::from(den))
                }
            }
            (Repr::Small(a), Repr::SmallRatio(bn, bd))
            | (Repr::SmallRatio(bn, bd), Repr::Small(a)) => {
                if *a == 0 {
                    return Num(Repr::SmallRatio(*bn, *bd));
                }
                let num = i128::from(*a) * i128::from(bd.get()) + i128::from(*bn);
                Num::from_reduced_i128_den(num, *bd)
            }
            _ => match (self.to_ibig(), other.to_ibig()) {
                (Some(a), Some(b)) => Num::from_ibig(a + b),
                _ => Num::from_rbig(self.to_rbig() + other.to_rbig()),
            },
        }
    }

    /// `x - y`.
    pub fn sub(&self, other: &Num) -> Num {
        match (self.repr(), other.repr()) {
            (Repr::Small(a), Repr::Small(b)) => a
                .checked_sub(*b)
                .map_or_else(|| Num::from_i128(i128::from(*a) - i128::from(*b)), Num::from),
            (Repr::SmallRatio(an, ad), Repr::SmallRatio(bn, bd)) => {
                if ad == bd {
                    add_same_den(i64::from(*an) - i64::from(*bn), *ad)
                } else {
                    let num =
                        i128::from(*an) * i128::from(bd.get()) - i128::from(*bn) * i128::from(ad.get());
                    let den = u64::from(ad.get()) * u64::from(bd.get());
                    Num::from_ratio_i128(num, u128::from(den))
                }
            }
            (Repr::Small(a), Repr::SmallRatio(bn, bd)) => {
                let num = i128::from(*a) * i128::from(bd.get()) - i128::from(*bn);
                Num::from_reduced_i128_den(num, *bd)
            }
            (Repr::SmallRatio(an, ad), Repr::Small(b)) => {
                if *b == 0 {
                    return Num(Repr::SmallRatio(*an, *ad));
                }
                let num = i128::from(*an) - i128::from(*b) * i128::from(ad.get());
                Num::from_reduced_i128_den(num, *ad)
            }
            _ => match (self.to_ibig(), other.to_ibig()) {
                (Some(a), Some(b)) => Num::from_ibig(a - b),
                _ => Num::from_rbig(self.to_rbig() - other.to_rbig()),
            },
        }
    }

    /// `x * y`.
    pub fn mul(&self, other: &Num) -> Num {
        match (self.repr(), other.repr()) {
            (Repr::Small(a), Repr::Small(b)) => a
                .checked_mul(*b)
                .map_or_else(|| Num::from_i128(i128::from(*a) * i128::from(*b)), Num::from),
            (Repr::Small(a), Repr::SmallRatio(bn, bd))
            | (Repr::SmallRatio(bn, bd), Repr::Small(a)) => mul_small_and_ratio(*a, *bn, *bd),
            (Repr::SmallRatio(an, ad), Repr::SmallRatio(bn, bd)) => {
                let ua = an.unsigned_abs();
                let ub = bn.unsigned_abs();
                let g1 = gcd_u32(ua, bd.get());
                let g2 = gcd_u32(ub, ad.get());
                let num = u64::from(ua / g1) * u64::from(ub / g2);
                let den = u64::from(ad.get() / g2) * u64::from(bd.get() / g1);
                Num::from_reduced_u64((an < &0) ^ (bn < &0), num, den)
            }
            _ => match (self.to_ibig(), other.to_ibig()) {
                (Some(a), Some(b)) => Num::from_ibig(a * b),
                _ => Num::from_rbig(self.to_rbig() * other.to_rbig()),
            },
        }
    }

    /// `x / y`, exact. Fails with [`NumError::DivisionByZero`].
    pub fn div(&self, other: &Num) -> Result<Num, NumError> {
        if other.is_zero() {
            return Err(NumError::DivisionByZero);
        }
        match (self.repr(), other.repr()) {
            (Repr::Small(a), Repr::Small(b)) => {
                if *a == 0 {
                    return Ok(Num::ZERO);
                }
                if let Some(0) = a.checked_rem(*b)
                    && let Some(q) = a.checked_div(*b)
                {
                    return Ok(Num::from(q));
                }
                Ok(Num::from_ratio_u64((*a < 0) ^ (*b < 0), a.unsigned_abs(), b.unsigned_abs()))
            }
            (Repr::Small(a), Repr::SmallRatio(bn, bd)) => {
                if *a == 0 {
                    return Ok(Num::ZERO);
                }
                let ua = a.unsigned_abs();
                let ub = u64::from(bn.unsigned_abs());
                let g = gcd_u64(ua, ub);
                let num = u128::from(ua / g) * u128::from(bd.get());
                let den = ub / g;
                Ok(Num::from_reduced_u128((*a < 0) ^ (*bn < 0), num, u128::from(den)))
            }
            (Repr::SmallRatio(an, ad), Repr::Small(b)) => {
                let ua = u64::from(an.unsigned_abs());
                let ub = b.unsigned_abs();
                let g = gcd_u64(ua, ub);
                let num = ua / g;
                let den = u128::from(ad.get()) * u128::from(ub / g);
                Ok(Num::from_reduced_u128((*an < 0) ^ (*b < 0), u128::from(num), den))
            }
            (Repr::SmallRatio(an, ad), Repr::SmallRatio(bn, bd)) => {
                let ua = an.unsigned_abs();
                let ub = bn.unsigned_abs();
                let g1 = gcd_u32(ua, ub);
                let g2 = gcd_u32(bd.get(), ad.get());
                let num = u64::from(ua / g1) * u64::from(bd.get() / g2);
                let den = u64::from(ad.get() / g2) * u64::from(ub / g1);
                Ok(Num::from_reduced_u64((*an < 0) ^ (*bn < 0), num, den))
            }
            _ => Ok(Num::from_rbig(self.to_rbig() / other.to_rbig())),
        }
    }

    /// `x // y`: `floor(x / y)`, always an integer (2.2.5). Fails with
    /// [`NumError::DivisionByZero`].
    pub fn floor_div(&self, other: &Num) -> Result<Num, NumError> {
        if other.is_zero() {
            return Err(NumError::DivisionByZero);
        }
        if let (Repr::Small(a), Repr::Small(b)) = (self.repr(), other.repr()) {
            return match (a.checked_div(*b), a.checked_rem(*b)) {
                (Some(q), Some(r)) => {
                    // Truncated toward zero; step down when the signs differ and it was inexact.
                    let down = r != 0 && ((r < 0) != (*b < 0));
                    Ok(Num::from(if down { q - 1 } else { q }))
                }
                // i64::MIN // -1
                _ => Ok(Num::from_i128(-i128::from(*a))),
            };
        }
        if let (Some((an, ad)), Some((bn, bd))) = (self.small_parts(), other.small_parts()) {
            let mut num = i128::from(an) * i128::from(bd);
            let mut den = i128::from(bn) * i128::from(ad);
            if den < 0 {
                num = -num;
                den = -den;
            }
            return Ok(Num::from_i128(num.div_euclid(den)));
        }
        match (self.to_ibig(), other.to_ibig()) {
            (Some(a), Some(b)) => {
                let negative_divisor = b < IBig::ZERO;
                let (q, r) = a.div_rem(b);
                let down = r != IBig::ZERO && ((r < IBig::ZERO) != negative_divisor);
                Ok(Num::from_ibig(if down { q - IBig::ONE } else { q }))
            }
            _ => Ok(Num::from_ibig((self.to_rbig() / other.to_rbig()).floor())),
        }
    }

    /// `x % y`: `x - (x // y) * y`; a nonzero remainder has the sign of `y` (2.2.5). Fails
    /// with [`NumError::DivisionByZero`].
    pub fn rem(&self, other: &Num) -> Result<Num, NumError> {
        if other.is_zero() {
            return Err(NumError::DivisionByZero);
        }
        if let (Repr::Small(a), Repr::Small(b)) = (self.repr(), other.repr()) {
            // i64::MIN % -1 has no checked result and is 0.
            let r = a.checked_rem(*b).unwrap_or(0);
            let up = r != 0 && ((r < 0) != (*b < 0));
            return Ok(Num::from(if up { r + b } else { r }));
        }
        let q = self.floor_div(other)?;
        Ok(self.sub(&q.mul(other)))
    }

    /// `x ** n` (2.2.5): `n` must be an integer ([`NumError::NotIntegerArgument`]); `0 ** n`
    /// with `n < 0` is [`NumError::DivisionByZero`]; `0 ** 0` is 1.
    ///
    /// Refuses with [`NumError::TooLarge`], before computing, a result that certainly has more
    /// than `max_bits` bits ([`Num::bit_size`]). Check the exact width if the lower bound fits.
    pub fn pow(&self, exp: &Num, max_bits: u64) -> Result<Num, NumError> {
        if !exp.is_integer() {
            return Err(NumError::NotIntegerArgument);
        }
        if self.is_zero() {
            return match exp.signum() {
                -1 => Err(NumError::DivisionByZero),
                0 => Ok(Num::ONE),
                _ => Ok(Num::ZERO),
            };
        }
        // 1 and -1 never grow, whatever the exponent.
        if let Some(unit @ (1 | -1)) = self.to_i64() {
            let odd = exp.rem(&Num::from(2)).is_ok_and(|r| !r.is_zero());
            return Ok(Num::from(if unit == -1 && odd { -1 } else { 1 }));
        }
        // The larger reduced component has at least (bits - 1) * |n| + 1 bits after powering.
        let n = exp.abs().to_i64().and_then(|n| u64::try_from(n).ok()).ok_or(NumError::TooLarge)?;
        if self.bit_size().saturating_sub(1).saturating_mul(n) >= max_bits {
            return Err(NumError::TooLarge);
        }
        let n_usize = usize::try_from(n).map_err(|_| NumError::TooLarge)?;
        let magnitude = match (self.repr(), u32::try_from(n)) {
            (Repr::Small(v), Ok(n32)) => match v.checked_pow(n32) {
                Some(p) => Num::from(p),
                None => Num::from_ibig(IBig::from(*v).pow(n_usize)),
            },
            (Repr::SmallRatio(num, den), Ok(0)) => {
                let _ = (num, den);
                Num::ONE
            }
            (Repr::SmallRatio(num, den), Ok(n32)) => match (num.checked_pow(n32), den.get().checked_pow(n32)) {
                (Some(pn), Some(pd)) => Num(Repr::SmallRatio(pn, NonZeroU32::new(pd).expect("den >= 2"))),
                _ => Num::from_rbig(self.to_rbig().pow(n_usize)),
            },
            (Repr::Small(_) | Repr::Big(_), _) => {
                Num::from_ibig(self.to_ibig().unwrap_or_default().pow(n_usize))
            }
            (Repr::SmallRatio(..), _) => Num::from_rbig(self.to_rbig().pow(n_usize)),
            (Repr::Ratio(r), _) => Num::from_rbig(r.pow(n_usize)),
        };
        if magnitude.bit_size() > max_bits {
            return Err(NumError::TooLarge);
        }
        if exp.is_negative() { Num::ONE.div(&magnitude) } else { Ok(magnitude) }
    }
}

// Operators on references only (`&a + &b`, `-&a`). With by-value impls, `a.mul(&b)` on an owned
// `a` would pick the trait method over the inherent one.
macro_rules! operator {
    ($trait:ident, $method:ident) => {
        impl $trait<&Num> for &Num {
            type Output = Num;
            fn $method(self, other: &Num) -> Num {
                Num::$method(self, other)
            }
        }
    };
}

operator!(Add, add);
operator!(Sub, sub);
operator!(Mul, mul);

impl Neg for &Num {
    type Output = Num;
    fn neg(self) -> Num {
        Num::neg(self)
    }
}
