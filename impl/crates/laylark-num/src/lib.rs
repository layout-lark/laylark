//! Exact numbers of the language (spec 2.2; toolchain.md 2.2; F.1.3). This is interface I-02
//! (`impl/interfaces/I-02-numbers.md`).
//!
//! A [`Num`] is an exact rational `p/q`, reduced, `q > 0`; an integer is `q = 1`. There is no
//! float anywhere. The representation is a tagged union with an `i64` fast path, as F.1.3
//! recommends:
//!
//! - an integer that fits in `i64` is stored inline;
//! - a larger integer is a shared big integer;
//! - a non-integer is a shared reduced big rational.
//!
//! Every result is folded back to the smallest form, so each value has exactly one form and
//! equality, ordering and hashing compare forms directly. The big-number library (`dashu`) stays
//! behind this type: no `dashu` type appears in the interface.
//!
//! - Arithmetic of spec 2.2.5: `+ - *` (also as operators), [`Num::div`], [`Num::floor_div`],
//!   [`Num::rem`], [`Num::pow`]; the integer bit operations of 2.2.5.
//! - Total order and equality (2.2.6).
//! - Explicit rounding of 2.2.8, with a grid, and the square-root roundings of 6.4.6.
//! - Text: the canonical form of 2.3.2 (`Display`), numeric literals read exactly (1.2.2,
//!   2.2.4), `int(string, base)` (2.2.9), explicit [fixed decimals](Num::fixed_decimal_string),
//!   and the E.1 form for reports and diagnostics.
//! - [`NumError`] says which spec error a failure is ([`NumError::code`]).
//!
//! Memory and parallelism: a `Num` is 16 bytes (a tag and an `i64` or a pointer). Big values
//! sit behind an `Arc`, so cloning never copies digits and values move freely between threads.
//! Numbers are immutable and there is no global state; every type is `Send + Sync`.
//! Powers, left shifts and literals take a bit limit and reject provable growth up front
//! (spec 3.6.2). Literal parsing also checks the exact result. Basic rational arithmetic
//! on inputs of at most `k` bits can produce up to `2k + 1` bits, and the evaluator checks
//! [`Num::bit_size`] afterwards.

#![forbid(unsafe_code)]

mod arith;
mod bits;
mod error;
mod round;
mod text;

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use dashu_int::ops::BitTest;
use dashu_int::{IBig, Sign};
use dashu_ratio::RBig;

pub use error::NumError;

/// Inclusive default for evaluated numbers and geometry results (design 9.24).
pub const DEFAULT_NUMBER_BITS: u64 = 333;

/// Inclusive precision limit for [`Num::fixed_decimal_string`].
pub const FIXED_DECIMAL_MAX_DIGITS: u32 = 1000;

/// An exact rational number of the language.
#[derive(Clone)]
pub struct Num(Repr);

/// The one form of each value.
#[derive(Clone)]
enum Repr {
    /// An integer that fits in `i64`.
    Small(i64),
    /// An integer that does not fit in `i64`.
    Big(Arc<IBig>),
    /// A non-integer: reduced, denominator greater than 1.
    Ratio(Arc<RBig>),
}

impl Num {
    pub const ZERO: Num = Num(Repr::Small(0));
    pub const ONE: Num = Num(Repr::Small(1));

    /// `num / den`, reduced, from two `i64` inputs. Use [`Num::div`] for arbitrary-precision
    /// operands. Both methods fail when the divisor is zero.
    pub fn ratio(num: i64, den: i64) -> Result<Num, NumError> {
        Num::from(num).div(&Num::from(den))
    }

    /// Whether the value is an integer (`q = 1`).
    pub fn is_integer(&self) -> bool {
        !matches!(self.0, Repr::Ratio(_))
    }

    pub fn is_zero(&self) -> bool {
        matches!(self.0, Repr::Small(0))
    }

    pub fn is_negative(&self) -> bool {
        self.signum() < 0
    }

    pub fn is_positive(&self) -> bool {
        self.signum() > 0
    }

    /// -1, 0 or 1.
    pub fn signum(&self) -> i8 {
        match &self.0 {
            Repr::Small(v) => sign_of_i64(*v),
            Repr::Big(b) => sign_of(b),
            Repr::Ratio(r) => sign_of(r.numerator()),
        }
    }

    /// The value as `i64`, if it is an integer that fits.
    pub fn to_i64(&self) -> Option<i64> {
        match self.0 {
            Repr::Small(v) => Some(v),
            _ => None,
        }
    }

    /// The numerator `p` of `p/q`.
    pub fn numerator(&self) -> Num {
        match &self.0 {
            Repr::Ratio(r) => Num::from_ibig(r.numerator().clone()),
            _ => self.clone(),
        }
    }

    /// The denominator `q` of `p/q`, 1 for an integer.
    pub fn denominator(&self) -> Num {
        match &self.0 {
            Repr::Ratio(r) => Num::from_ibig(IBig::from(r.denominator().clone())),
            _ => Num::ONE,
        }
    }

    /// The size measure of the resource limit on numbers (spec 3.6.2): the larger of the bit
    /// lengths of `|p|` and `q`. Zero for 0. The same as the prototype's `bit_size`.
    pub fn bit_size(&self) -> u64 {
        let len = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        match &self.0 {
            Repr::Small(v) => u64::from(u64::BITS - v.unsigned_abs().leading_zeros()),
            Repr::Big(b) => len(b.bit_len()),
            Repr::Ratio(r) => len(r.numerator().bit_len().max(r.denominator().bit_len())),
        }
    }

    // ---- the forms ----------------------------------------------------------------------

    /// An integer in its form.
    pub(crate) fn from_ibig(v: IBig) -> Num {
        match i64::try_from(&v) {
            Ok(s) => Num(Repr::Small(s)),
            Err(_) => Num(Repr::Big(Arc::new(v))),
        }
    }

    /// A rational in its form; `RBig` is always reduced.
    pub(crate) fn from_rbig(v: RBig) -> Num {
        if v.is_int() {
            let (n, _) = v.into_parts();
            Num::from_ibig(n)
        } else {
            Num(Repr::Ratio(Arc::new(v)))
        }
    }

    pub(crate) fn from_i128(v: i128) -> Num {
        match i64::try_from(v) {
            Ok(s) => Num(Repr::Small(s)),
            Err(_) => Num(Repr::Big(Arc::new(IBig::from(v)))),
        }
    }

    /// The value as a big integer, if it is an integer.
    pub(crate) fn to_ibig(&self) -> Option<IBig> {
        match &self.0 {
            Repr::Small(v) => Some(IBig::from(*v)),
            Repr::Big(b) => Some(IBig::clone(b)),
            Repr::Ratio(_) => None,
        }
    }

    /// The value as a big rational.
    pub(crate) fn to_rbig(&self) -> RBig {
        match &self.0 {
            Repr::Small(v) => RBig::from(*v),
            Repr::Big(b) => RBig::from(IBig::clone(b)),
            Repr::Ratio(r) => RBig::clone(r),
        }
    }

    pub(crate) fn repr(&self) -> &Repr {
        &self.0
    }
}

/// -1, 0 or 1 for a big integer.
pub(crate) fn sign_of(v: &IBig) -> i8 {
    match (v.is_zero(), v.sign()) {
        (true, _) => 0,
        (false, Sign::Negative) => -1,
        (false, Sign::Positive) => 1,
    }
}

fn sign_of_i64(v: i64) -> i8 {
    match v.cmp(&0) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

impl From<i64> for Num {
    fn from(v: i64) -> Num {
        Num(Repr::Small(v))
    }
}

impl From<i32> for Num {
    fn from(v: i32) -> Num {
        Num(Repr::Small(i64::from(v)))
    }
}

impl From<u32> for Num {
    fn from(v: u32) -> Num {
        Num(Repr::Small(i64::from(v)))
    }
}

impl From<u64> for Num {
    fn from(v: u64) -> Num {
        Num::from_i128(i128::from(v))
    }
}

impl From<i128> for Num {
    fn from(v: i128) -> Num {
        Num::from_i128(v)
    }
}

impl PartialEq for Num {
    fn eq(&self, other: &Num) -> bool {
        // One form per value: different forms are different values.
        match (&self.0, &other.0) {
            (Repr::Small(a), Repr::Small(b)) => a == b,
            (Repr::Big(a), Repr::Big(b)) => a == b,
            (Repr::Ratio(a), Repr::Ratio(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Num {}

impl Ord for Num {
    fn cmp(&self, other: &Num) -> Ordering {
        match (&self.0, &other.0) {
            (Repr::Small(a), Repr::Small(b)) => a.cmp(b),
            // A big integer lies outside the range of i64, on the side of its sign.
            (Repr::Small(_), Repr::Big(b)) => 0.cmp(&sign_of(b)),
            (Repr::Big(a), Repr::Small(_)) => sign_of(a).cmp(&0),
            (Repr::Big(a), Repr::Big(b)) => a.cmp(b),
            _ => self.to_rbig().cmp(&other.to_rbig()),
        }
    }
}

impl PartialOrd for Num {
    fn partial_cmp(&self, other: &Num) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Equal values hash equally. Use this implementation for in-process tables. The hash of a
/// big value depends on the platform word size. Use canonical text or the E.1 form for storage.
impl Hash for Num {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0 {
            Repr::Small(v) => {
                state.write_u8(0);
                v.hash(state);
            }
            Repr::Big(b) => {
                state.write_u8(1);
                b.hash(state);
            }
            Repr::Ratio(r) => {
                state.write_u8(2);
                r.numerator().hash(state);
                r.denominator().hash(state);
            }
        }
    }
}

impl fmt::Debug for Num {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Num({self})")
    }
}

#[cfg(test)]
mod tests;
