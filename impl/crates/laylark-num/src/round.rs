//! Explicit rounding (spec 2.2.8) and the square-root roundings (6.4.6, A.3). The language never
//! rounds implicitly (2.2.7); these are the only ways a number loses its fraction.

use dashu_int::ops::SquareRoot;
use dashu_int::{IBig, UBig};
use dashu_ratio::RBig;

use crate::{Num, NumError, Repr};

impl Num {
    /// The largest integer not above `x`: `floor(x)`.
    pub fn floor(&self) -> Num {
        match self.repr() {
            Repr::SmallRatio(n, d) => Num::from(i64::from(*n).div_euclid(i64::from(d.get()))),
            Repr::Ratio(r) => Num::from_ibig(r.floor()),
            _ => self.clone(),
        }
    }

    /// The smallest integer not below `x`: `ceil(x)`.
    pub fn ceil(&self) -> Num {
        match self.repr() {
            // Reduced with d >= 2, so never an integer: ceil(x) == floor(x) + 1.
            Repr::SmallRatio(n, d) => Num::from(i64::from(*n).div_euclid(i64::from(d.get())) + 1),
            Repr::Ratio(r) => Num::from_ibig(r.ceil()),
            _ => self.clone(),
        }
    }

    /// The integer nearest to `x` in the direction of zero.
    pub fn trunc(&self) -> Num {
        if self.is_negative() { self.ceil() } else { self.floor() }
    }

    /// `round(x)`: `floor(x + 1/2)`, so a half rounds up (`round(-0.5) == 0`).
    pub fn round_half_up(&self) -> Num {
        match self.repr() {
            Repr::SmallRatio(n, d) => {
                let d64 = i64::from(d.get());
                Num::from((2 * i64::from(*n) + d64).div_euclid(2 * d64))
            }
            Repr::Ratio(r) => Num::from_ibig((RBig::clone(r) + half()).floor()),
            _ => self.clone(),
        }
    }

    /// `floor(x, grid)`: the largest multiple of `grid` not above `x`.
    pub fn floor_to(&self, grid: &Num) -> Result<Num, NumError> {
        check_grid(grid)?;
        Ok(self.floor_div(grid)?.mul(grid))
    }

    /// `ceil(x, grid)`: the smallest multiple of `grid` not below `x`.
    pub fn ceil_to(&self, grid: &Num) -> Result<Num, NumError> {
        check_grid(grid)?;
        if let (Some((an, ad)), Some((gn, gd))) = (self.small_parts(), grid.small_parts()) {
            // ceil(x / grid) = -floor(-x / grid). Here gn > 0, ad > 0, gd > 0.
            let num = -(i128::from(an) * i128::from(gd));
            let den = i128::from(gn) * i128::from(ad);
            let k = -num.div_euclid(den);
            return Ok(Num::from_i128(k).mul(grid));
        }
        Ok(self.neg().floor_div(grid)?.neg().mul(grid))
    }

    /// Truncate toward zero to a multiple of a positive grid.
    pub fn trunc_to(&self, grid: &Num) -> Result<Num, NumError> {
        if self.is_negative() { self.ceil_to(grid) } else { self.floor_to(grid) }
    }

    /// `round(x, grid)`: `floor(x / grid + 1/2) * grid`.
    pub fn round_to(&self, grid: &Num) -> Result<Num, NumError> {
        check_grid(grid)?;
        if let (Some((an, ad)), Some((gn, gd))) = (self.small_parts(), grid.small_parts()) {
            // floor((an * gd) / (ad * gn) + 1/2) = floor((2 * an * gd + ad * gn) / (2 * ad * gn))
            let ad_gn = i128::from(ad) * i128::from(gn);
            let num = 2 * i128::from(an) * i128::from(gd) + ad_gn;
            let den = 2 * ad_gn;
            let k = num.div_euclid(den);
            return Ok(Num::from_i128(k).mul(grid));
        }
        Ok(self.div(grid)?.round_half_up().mul(grid))
    }

    /// `sqrt_floor(x, grid)`: the largest `k * grid` with `(k * grid) ** 2 <= x`, for `x >= 0`.
    pub fn sqrt_floor_to(&self, grid: &Num) -> Result<Num, NumError> {
        let (k, _) = self.sqrt_steps(grid)?;
        Ok(k.mul(grid))
    }

    /// `sqrt_ceil(x, grid)`: the smallest `k * grid` with `(k * grid) ** 2 >= x`, for `x >= 0`.
    pub fn sqrt_ceil_to(&self, grid: &Num) -> Result<Num, NumError> {
        let (k, exact) = self.sqrt_steps(grid)?;
        Ok(if exact { k } else { k.add(&Num::ONE) }.mul(grid))
    }

    /// `k = isqrt(floor(x / grid**2))` and whether `k * k == x / grid**2`.
    ///
    /// With `t = x / grid**2`: `k * k <= floor(t) <= t`, and `(k + 1)**2` is an integer above
    /// `floor(t)`, so above `t`. Hence `k` is the floor step, and the ceiling step is `k` when
    /// `k * k == t`, otherwise `k + 1`.
    fn sqrt_steps(&self, grid: &Num) -> Result<(Num, bool), NumError> {
        if self.is_negative() {
            return Err(NumError::NegativeSqrt);
        }
        check_grid(grid)?;
        let t = self.div(&grid.mul(grid))?;
        let floor_t = t.floor();
        let k = match floor_t.to_i64() {
            Some(v) => Num::from(isqrt_u64(u64::try_from(v).unwrap_or(0))),
            None => {
                let big = UBig::try_from(floor_t.to_ibig().unwrap_or_default()).unwrap_or_default();
                Num::from_ibig(IBig::from(big.sqrt()))
            }
        };
        let exact = k.mul(&k) == t;
        Ok((k, exact))
    }
}

fn check_grid(grid: &Num) -> Result<(), NumError> {
    if grid.is_positive() { Ok(()) } else { Err(NumError::GridNotPositive) }
}

fn half() -> RBig {
    RBig::from_parts(IBig::ONE, 2u8.into())
}

/// The integer square root of `v`, without floats: Newton's method from above.
fn isqrt_u64(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    // Start at a power of two not below the root.
    let bits = u64::BITS - v.leading_zeros();
    let mut x = 1u64 << bits.div_ceil(2);
    loop {
        let y = (x + v / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

#[cfg(test)]
mod tests {
    use super::isqrt_u64;

    #[test]
    fn integer_square_roots() {
        for v in [0u64, 1, 2, 3, 4, 8, 9, 15, 16, 17, 99, 100, 101, 1 << 62, u64::MAX] {
            let r = isqrt_u64(v);
            assert!(u128::from(r) * u128::from(r) <= u128::from(v), "{v}");
            assert!(u128::from(r + 1) * u128::from(r + 1) > u128::from(v), "{v}");
        }
    }
}
