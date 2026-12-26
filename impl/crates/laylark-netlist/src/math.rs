//! Conservative exact functions (14.4.2, G.5.5, H.5.3).
use super::*;
use crate::expr::BITS;
use laylark_num::NumError;

pub(super) enum Failure {
    Value(&'static str),
    Size,
}
use Failure::{Size, Value};
type Exact = std::result::Result<Num, Failure>;
impl Failure {
    pub(super) fn diagnostic(
        self,
        loc: &TextLoc,
        fail: impl FnOnce(&str) -> Box<Diagnostic>,
    ) -> Box<Diagnostic> {
        match self {
            Value(reason) => fail(reason),
            Size => limit(loc, "limit:number-size"),
        }
    }
}
const IRRATIONAL: Failure = Value("result cannot be represented exactly");

/// For a reduced fraction and exponent p/q, both components must be
/// perfect q-th powers. Reject huge q before converting it to an index.
fn root(n: &Num, q: &Num) -> Exact {
    if *n <= Num::ONE {
        return Ok(n.clone());
    }
    let bits = n.bit_size();
    if q >= &Num::from(bits) {
        return Err(IRRATIONAL);
    }
    let k = q.to_i64().ok_or(Size)?;
    if k == 2 {
        let r = n.sqrt_floor_to(&Num::ONE).map_err(|_| Size)?;
        return if &r * &r == *n { Ok(r) } else { Err(IRRATIONAL) };
    }
    let shift = bits.div_ceil(u64::try_from(k).map_err(|_| Size)?);
    let mut hi = Num::ONE.shl(&Num::from(shift), BITS).map_err(|_| Size)?;
    let mut lo = Num::ONE;
    // Newton iteration for small degrees. Bisection avoids slow convergence
    // for large degrees, where the initial interval has few bits.
    let prev = q - &Num::ONE;
    while lo < hi {
        let mid = if k <= 64 {
            let power = hi.pow(&prev, 2 * BITS).map_err(|_| Size)?;
            let quotient = n.floor_div(&power).map_err(|_| Size)?;
            let next = (&(&hi * &prev) + &quotient).floor_div(q).map_err(|_| Size)?;
            // A rounded Newton step can undershoot lo on a non-perfect
            // power. Always probe [lo, hi) so the interval strictly shrinks.
            if next >= lo && next < hi {
                next
            } else {
                (&lo + &hi).floor_div(&2.into()).map_err(|_| Size)?
            }
        } else {
            (&lo + &hi).floor_div(&2.into()).map_err(|_| Size)?
        };
        match mid.pow(q, 2 * BITS).map_err(|_| Size)?.cmp(n) {
            std::cmp::Ordering::Equal => return Ok(mid),
            std::cmp::Ordering::Less => lo = &mid + &Num::ONE,
            std::cmp::Ordering::Greater => hi = mid,
        }
    }
    Err(IRRATIONAL)
}

pub(super) fn power(x: &Num, y: &Num) -> Exact {
    if !y.is_integer() {
        if !x.is_positive() {
            return Err(Value("non-integral power requires a positive base"));
        }
        let q = y.denominator();
        let r = root(&x.numerator(), &q)?.div(&root(&x.denominator(), &q)?).map_err(|_| Size)?;
        return power(&r, &y.numerator());
    }
    x.pow(y, BITS).map_err(|e| match e {
        NumError::TooLarge => Size,
        _ => Value("zero to a negative power"),
    })
}

fn decimal_power(x: Num) -> Exact {
    let s = x.to_string();
    let zeros = s.strip_prefix('1').ok_or(IRRATIONAL)?;
    if !zeros.bytes().all(|b| b == b'0') {
        return Err(IRRATIONAL);
    }
    Ok(Num::from(zeros.len() as u64))
}

/// Return the operation result and whether it required lenient rounding.
pub(super) fn call(
    name: &str,
    args: &[Num],
    d: Dialect,
    rounding: Option<&Num>,
) -> std::result::Result<(Num, bool), Failure> {
    match (name, args, exact_call(name, args, d), rounding) {
        ("sqrt", [x], Err(Value(_)), Some(grid)) if x.is_positive() => {
            Ok((x.sqrt_floor_to(grid).map_err(|_| Size)?, true))
        }
        (_, _, result, _) => result.map(|n| (n, false)),
    }
}

fn exact_call(name: &str, args: &[Num], d: Dialect) -> Exact {
    let arity = Value("wrong argument count");
    match name {
        "agauss" | "gauss" | "aunif" | "unif" => {
            return Err(Value("statistical function has no sample"));
        }
        "min" => return args.iter().min().cloned().ok_or(arity),
        "max" => return args.iter().max().cloned().ok_or(arity),
        "pwr" | "ln" if d == Dialect::Spectre => return Err(Value("unknown Spectre function")),
        "pow" | "pwr" => {
            let [x, y] = args else { return Err(arity) };
            if name == "pow" && !y.is_integer() {
                return Err(Value("pow requires an integer exponent"));
            }
            if name == "pwr" && x.is_negative() {
                return Err(Value("pwr requires a nonnegative base"));
            }
            return power(x, y);
        }
        _ => (),
    }
    let [x] = args else { return Err(arity) };
    Ok(match name {
        "abs" => x.abs(),
        "int" => x.trunc(),
        "ceil" => x.ceil(),
        "floor" => x.floor(),
        "sgn" => i32::from(x.signum()).into(),
        "sqrt" if x.is_negative() => return Err(Value("negative square root")),
        "sqrt" => root(&x.numerator(), &2.into())?
            .div(&root(&x.denominator(), &2.into())?)
            .map_err(|_| Size)?,
        "log" | "ln" | "log10" if !x.is_positive() => {
            return Err(Value("logarithm requires a positive argument"));
        }
        "log10" => &decimal_power(x.numerator())? - &decimal_power(x.denominator())?,
        "log" | "ln" if x == &Num::ONE => Num::ZERO,
        "cos" | "exp" if x.is_zero() => Num::ONE,
        "sin" | "tan" | "atan" if x.is_zero() => Num::ZERO,
        "sin" | "tan" | "atan" | "cos" | "exp" | "log" | "ln" => return Err(IRRATIONAL),
        _ => return Err(Value("unknown function")),
    })
}
