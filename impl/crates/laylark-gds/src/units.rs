//! GDS library units and exact external-dbu conversion (spec 10.2.6 and 12.5.1).

use laylark_diag::codes;
use laylark_num::Num;

use crate::{GdsError, Result, real8::Real8};

/// Two positive normalized REAL8 values, in GDS wire order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Units {
    user_units_per_dbu: Real8,
    metres_per_dbu: Real8,
}

impl Units {
    pub fn from_bytes(bytes: [u8; 16]) -> Result<Self> {
        Self::read(bytes)
            .map_err(|_| illegal_units("UNITS must hold two positive normalized REAL8 values"))
    }

    pub fn from_values(user_units_per_dbu: Real8, metres_per_dbu: Real8) -> Result<Self> {
        Ok(Self {
            user_units_per_dbu: positive(user_units_per_dbu)?,
            metres_per_dbu: positive(metres_per_dbu)?,
        })
    }

    /// Use the conventional one-micrometre user unit of a new library.
    pub fn from_dbu_um(dbu: &Num) -> Result<Self> {
        let metres = divide(dbu, &Num::from(1_000_000))?;
        Self::from_values(Real8::round_units(dbu)?, Real8::round_units(&metres)?)
    }

    pub fn bytes(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.user_units_per_dbu.bytes());
        bytes[8..].copy_from_slice(&self.metres_per_dbu.bytes());
        bytes
    }

    /// Return the exact user units per dbu and metres per dbu, in that order.
    pub fn values(self) -> Result<(Num, Num)> {
        Ok((self.user_units_per_dbu.to_num()?, self.metres_per_dbu.to_num()?))
    }

    /// Identify user units per dbu and micrometres per dbu independently.
    /// Each uses the simplest rational in the closed §10.2.6 mode 3 interval.
    pub fn identified_values(self) -> Result<(Num, Num)> {
        let (user, metres) = self.values()?;
        Ok((identify(&user)?, identify(&(&metres * &Num::from(1_000_000)))?))
    }

    /// Identify the source dbu in micrometres under spec 10.2.6 mode 3.
    pub fn identify_source_dbu_um(
        self,
        declared_dbu_um: Option<&Num>,
        output_dbu_um: &Num,
    ) -> Result<Num> {
        let source = &self.metres_per_dbu.to_num()? * &Num::from(1_000_000);
        let delta = divide(&source, &Num::from(1_i64 << 50))?;
        if let Some(declared) = declared_dbu_um {
            if !declared.is_positive() {
                return Err(GdsError::invalid(codes::E12_9, None, "declared dbu must be positive"));
            }
            return if (declared - &source).abs() <= delta {
                Ok(declared.clone())
            } else {
                Err(GdsError::invalid(codes::E12_6, None, "declared dbu differs from source UNITS"))
            };
        }
        if (output_dbu_um - &source).abs() <= delta {
            return Ok(output_dbu_um.clone());
        }
        simplest_between(&source - &delta, &source + &delta)
    }

    // Input grammar distinguishes a malformed REAL8 from a nonpositive normalized value.
    pub(crate) fn read(bytes: [u8; 16]) -> Result<Self> {
        let ([user, metres], []) = bytes.as_chunks::<8>() else {
            return Err(illegal_units("UNITS requires two REAL8 fields"));
        };
        Ok(Self {
            user_units_per_dbu: positive(Real8::from_bytes(*user)?)?,
            metres_per_dbu: positive(Real8::from_bytes(*metres)?)?,
        })
    }
}

fn positive(value: Real8) -> Result<Real8> {
    if value.is_positive() {
        Ok(value)
    } else {
        Err(illegal_units("UNITS values must be positive"))
    }
}

fn identify(value: &Num) -> Result<Num> {
    let delta = divide(value, &Num::from(1_i64 << 50))?;
    simplest_between(value - &delta, value + &delta)
}

/// Multiply a native GDS value by the exact source-to-output dbu ratio.
pub fn convert_dbu(value: i32, ratio: &Num) -> Result<i32> {
    let converted = &Num::from(value) * ratio;
    if !converted.is_integer() {
        return Err(illegal_units("dbu conversion does not produce an integer"));
    }
    converted.to_i64().and_then(|n| i32::try_from(n).ok()).ok_or_else(|| {
        GdsError::invalid(codes::E10_1, None, "dbu conversion exceeds signed 32-bit coordinates")
    })
}

fn simplest_between(mut lo: Num, mut hi: Num) -> Result<Num> {
    let original_lo = lo.clone();
    let mut terms = Vec::new();
    let mut value = loop {
        let ceil = lo.ceil();
        if ceil <= hi {
            break ceil;
        }
        let floor = lo.floor();
        let next_lo = divide(&Num::ONE, &(&hi - &floor))?;
        hi = divide(&Num::ONE, &(&lo - &floor))?;
        lo = next_lo;
        terms.push(floor);
    };
    while let Some(floor) = terms.pop() {
        value = &floor + &divide(&Num::ONE, &value)?;
    }
    let den = value.denominator();
    divide(&(&original_lo * &den).ceil(), &den)
}

fn divide(lhs: &Num, rhs: &Num) -> Result<Num> {
    lhs.div(rhs).map_err(|_| illegal_units("invalid division in unit conversion"))
}

fn illegal_units(message: &str) -> GdsError {
    GdsError::invalid(codes::E10_7, None, message)
}
