//! Why an operation on numbers failed, and which spec error that is.

use std::fmt;

use laylark_diag::{Code, OtherCode, codes};

/// A failed operation on numbers. [`NumError::code`] gives the spec error; the evaluator adds
/// the message, the location and the context.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum NumError {
    /// `/`, `//` or `%` by zero, or `0 ** n` with `n < 0`: `E2-1` (2.2.5).
    DivisionByZero,
    /// A bit operation on a non-integer: `E2-2` (2.2.5).
    NotIntegerOperand,
    /// A non-integer exponent of `**`, or `int(x)` of a non-integer: `E2-3` (2.2.5, 2.2.9).
    NotIntegerArgument,
    /// A negative shift count: `E2-3` (2.2.5).
    NegativeShift,
    /// A rounding grid that is not positive: `E2-3` (2.2.8, 6.4.6).
    GridNotPositive,
    /// More than [`crate::FIXED_DECIMAL_MAX_DIGITS`] fractional digits: `E2-3`.
    TooManyDecimalDigits,
    /// The square root of a negative number: `E2-3` (6.4.6, A.3).
    NegativeSqrt,
    /// A string `int(s, base)` cannot read: `E2-10` (2.2.9).
    BadIntString,
    /// A base of `int(s, base)` that is neither 0 nor 2 to 36: `E2-10` (2.2.9).
    BadBase,
    /// Text that is not a numeric literal: `E1-2` (1.2.2).
    BadLiteral,
    /// The result would exceed the bit limit given to the operation: a resource abort
    /// (`limit:number-size`, spec 3.6.2), not a language error.
    TooLarge,
}

impl NumError {
    /// The diagnostic code: a language error code, or `limit:number-size` for [`TooLarge`].
    ///
    /// [`TooLarge`]: NumError::TooLarge
    pub fn code(self) -> Code {
        Code::Error(match self {
            NumError::DivisionByZero => codes::E2_1,
            NumError::NotIntegerOperand => codes::E2_2,
            NumError::NotIntegerArgument
            | NumError::NegativeShift
            | NumError::GridNotPositive
            | NumError::TooManyDecimalDigits
            | NumError::NegativeSqrt => codes::E2_3,
            NumError::BadIntString | NumError::BadBase => codes::E2_10,
            NumError::BadLiteral => codes::E1_2,
            NumError::TooLarge => return Code::Other(number_size_limit()),
        })
    }
}

/// The resource limit on the size of numbers, `limit:number-size`.
pub(crate) fn number_size_limit() -> OtherCode {
    OtherCode::from_parts("limit", "number-size").unwrap_or_else(|_| unreachable!())
}

impl fmt::Display for NumError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NumError::DivisionByZero => "division by zero",
            NumError::NotIntegerOperand => "bit operations need integers",
            NumError::NotIntegerArgument => "an integer is needed",
            NumError::NegativeShift => "negative shift count",
            NumError::GridNotPositive => "the grid must be positive",
            NumError::TooManyDecimalDigits => {
                return write!(
                    f,
                    "fixed decimal precision exceeds {}",
                    crate::FIXED_DECIMAL_MAX_DIGITS
                );
            }
            NumError::NegativeSqrt => "square root of a negative number",
            NumError::BadIntString => "not an integer in this base",
            NumError::BadBase => "the base must be 0 or 2 to 36",
            NumError::BadLiteral => "not a numeric literal",
            NumError::TooLarge => "the number would exceed the size limit",
        })
    }
}

impl std::error::Error for NumError {}
