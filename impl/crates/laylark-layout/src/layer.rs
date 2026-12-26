use crate::{LayoutError, Result};
use laylark_diag::{Diagnostic, codes};
use laylark_num::Num;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    Ordinary,
    Special,
    Negative,
}

/// Identity is the exact pair (L,D). The special-layer domain has no lower bound.
/// Ordering is for internal tables only, never a language comparison.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Layer {
    number: Num,
    datatype: i32,
}

impl Layer {
    /// Spec 7.1.4. W15 first checks the language int tag on both arguments.
    pub fn new(number: impl Into<Num>, datatype: impl Into<Num>) -> Result<Self> {
        let (number, datatype) = (number.into(), datatype.into());
        let d = datatype.to_i64().and_then(|n| u16::try_from(n).ok());
        if number.is_integer()
            && number <= Num::from(65535)
            && let Some(d) = d
        {
            return Ok(Self { number, datatype: i32::from(d) });
        }
        Err(Diagnostic::error(codes::E7_1, "invalid direct layer number or datatype")
            .with_extra("layer", &number)
            .with_extra("datatype", &datatype)
            .into())
    }
    pub fn number(&self) -> &Num {
        &self.number
    }
    pub fn datatype(&self) -> i32 {
        self.datatype
    }
    pub fn kind(&self) -> LayerKind {
        if self.datatype < 0 {
            LayerKind::Negative
        } else if self.number < Num::ZERO {
            LayerKind::Special
        } else {
            LayerKind::Ordinary
        }
    }
    pub fn negative(&self) -> Result<Self> {
        if self.kind() != LayerKind::Ordinary {
            return Err(LayoutError::invalid(codes::E7_2, format!("cannot negate {self}")));
        }
        Ok(Self { number: self.number.clone(), datatype: !self.datatype })
    }
    pub fn physical(&self) -> Option<(u16, u16)> {
        Some((u16::try_from(self.number.to_i64()?).ok()?, u16::try_from(self.datatype).ok()?))
    }
    pub(crate) fn positive(&self) -> Self {
        debug_assert!(self.datatype < 0);
        Self { number: self.number.clone(), datatype: !self.datatype }
    }
    /// Spec 11.1.2, distinct from the expression spelling of 7.5.1.
    pub fn name_layer(&self) -> String {
        let d = self.datatype;
        match self.kind() {
            LayerKind::Ordinary => format!("L{}_{d}", self.number),
            LayerKind::Special => format!("Lm{}_{d}", -&self.number),
            LayerKind::Negative => format!("L{}_{}_neg", self.number, !d),
        }
    }
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.datatype < 0 {
            write!(f, "layer({}, {}).neg", self.number, !self.datatype)
        } else {
            write!(f, "layer({}, {})", self.number, self.datatype)
        }
    }
}
