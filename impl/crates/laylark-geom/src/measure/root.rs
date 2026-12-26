use crate::{GeomContext, GeomError, GeomResult};
use laylark_diag::codes;
use laylark_num::Num;

/// Sign of a + b * sqrt(s), with rational coefficients and strictly positive s (9.3.4).
pub fn quadratic_sign(ctx: &mut GeomContext, a: &Num, b: &Num, s: &Num) -> GeomResult<i8> {
    ctx.work(1)?;
    for value in [a, b, s] {
        ctx.bits(value.bit_size())?;
    }
    if !s.is_positive() {
        return Err(GeomError::invalid(codes::E2_3, "quadratic radicand must be positive"));
    }
    if a.is_zero() {
        return Ok(b.signum());
    }
    if b.is_zero() || a.signum() == b.signum() {
        return Ok(a.signum());
    }
    let aa = ctx.temporary(a * a)?;
    let bb = ctx.temporary(b * b)?;
    let rhs = ctx.temporary(&bb * s)?;
    Ok(match aa.cmp(&rhs) {
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => a.signum(),
        std::cmp::Ordering::Less => b.signum(),
    })
}

/// A reduced rational is a square exactly when both integer terms are squares.
pub(crate) fn rational_root(ctx: &mut GeomContext, value: &Num) -> GeomResult<Option<Num>> {
    let mut root = |term: Num| -> GeomResult<Option<Num>> {
        ctx.work(term.bit_size().max(1))?;
        let r = term.sqrt_floor_to(&Num::ONE).expect("nonnegative term");
        Ok((ctx.temporary(&r * &r)? == term).then_some(r))
    };
    let Some(p) = root(value.numerator())? else { return Ok(None) };
    let Some(q) = root(value.denominator())? else { return Ok(None) };
    Ok(Some(p.div(&q).expect("positive root denominator")))
}

/// Exact measurement or explicit grid rounding (6.5.7). A half step rounds upward.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Measure<'a> {
    #[default]
    Exact,
    Floor(&'a Num),
    Ceil(&'a Num),
    Round(&'a Num),
}

impl<'a> Measure<'a> {
    /// Decode the conservative-mode arguments after binding and operand conversion.
    pub fn from_args(grid: Option<&'a Num>, rounding: Option<&str>) -> GeomResult<Self> {
        match (grid, rounding) {
            (None, None) => Ok(Self::Exact),
            (Some(g), Some(mode)) if g.is_positive() => match mode {
                "floor" => Ok(Self::Floor(g)),
                "ceil" => Ok(Self::Ceil(g)),
                "round" => Ok(Self::Round(g)),
                _ => Err(GeomError::invalid(codes::E6_5, "expected floor, ceil or round")),
            },
            (Some(_), Some(_)) => Err(invalid_grid()),
            _ => Err(GeomError::invalid(codes::E3_8, "supply grid and rounding together")),
        }
    }

    pub(super) fn check(self, ctx: &mut GeomContext) -> GeomResult<()> {
        ctx.work(1)?;
        if let Self::Floor(g) | Self::Ceil(g) | Self::Round(g) = self {
            ctx.bits(g.bit_size())?;
            if !g.is_positive() {
                return Err(invalid_grid());
            }
        }
        Ok(())
    }

    pub(super) fn settle(self, ctx: &mut GeomContext, d2: Num) -> GeomResult<Num> {
        if d2.is_zero() {
            return Ok(Num::ZERO);
        }
        match self {
            Self::Exact => ctx.work(d2.bit_size())?,
            Self::Floor(g) | Self::Ceil(g) | Self::Round(g) => charge_grid_root(ctx, &d2, g)?,
        }
        let result = match self {
            Self::Exact => rational_root(ctx, &d2)?.ok_or_else(|| {
                GeomError::invalid(codes::E6_7, "irrational measurement; give grid and rounding")
            })?,
            Self::Floor(g) => d2.sqrt_floor_to(g).expect("validated grid"),
            Self::Ceil(g) => d2.sqrt_ceil_to(g).expect("validated grid"),
            Self::Round(g) => {
                let lo = ctx.temporary(d2.sqrt_floor_to(g).expect("validated grid"))?;
                let half = ctx.temporary(g.div(&Num::from(2)).expect("positive divisor"))?;
                let mid = ctx.temporary(&lo + &half)?;
                if d2 >= ctx.temporary(&mid * &mid)? { &lo + g } else { lo }
            }
        };
        ctx.number(result)
    }
}

/// I-02 takes the integer root of floor(d² / g²). Include both operands in work.
pub(crate) fn charge_grid_root(ctx: &mut GeomContext, d2: &Num, g: &Num) -> GeomResult<()> {
    ctx.work(d2.bit_size())?;
    ctx.work(g.bit_size().saturating_mul(2))?;
    let gg = ctx.temporary(g * g)?;
    // Bound the reduced numerator and denominator of I-02's internal d²/g²
    // without computing that quotient twice.
    ctx.temporary_bits(d2.bit_size().saturating_add(gg.bit_size()))
}

fn invalid_grid() -> GeomError {
    GeomError::invalid(codes::E6_5, "measurement grid must be positive")
}
