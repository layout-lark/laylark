//! LLSK v3 language metadata. Never use these boxes for spatial culling.
use super::PositionId;
use crate::{
    RecordError, Result,
    wire::{Reader, put_var, size, vector},
};
use laylark_evidence::{ExactFields, ExactLimits, decode_exact};
use laylark_num::Num;

/// Lower left and upper right in exact language coordinates.
pub type ExactBox = [[Num; 2]; 2];

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum LanguageBounds {
    /// Incomplete generation or no evaluator-supplied frame.
    #[default]
    Unavailable,
    Empty,
    /// The §8.5 implicit frame is undefined (E8-9).
    Uncomputable,
    Known(ExactBox),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Declaration {
    pub position: PositionId,
    /// Exact input before outward GRID rounding.
    pub bounds: ExactBox,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NodeSemantics {
    pub language_bounds: LanguageBounds,
    /// Dynamic order, including repeated calls from the same source location.
    pub declarations: Vec<Declaration>,
    pub check_flatten: bool,
    pub own_assertions: u64,
}

const INVALID: RecordError = RecordError::Format("invalid language metadata");

impl NodeSemantics {
    /// The evidence field is the rounded explicit frame, absent for implicit bounds.
    pub fn declared_bbox(&self) -> Option<&ExactBox> {
        match &self.language_bounds {
            LanguageBounds::Known(bounds) if !self.declarations.is_empty() => Some(bounds),
            _ => None,
        }
    }

    pub(super) fn validate(&self, external: bool) -> Result<()> {
        if external
            && (self.check_flatten || !self.declarations.is_empty() || self.own_assertions != 0)
        {
            return Err(INVALID);
        }
        if let LanguageBounds::Known(bounds) = &self.language_bounds
            && (bounds[0][0] > bounds[1][0] || bounds[0][1] > bounds[1][1])
        {
            return Err(INVALID);
        }
        for declaration in &self.declarations {
            let [min, max] = &declaration.bounds;
            if min[0] >= max[0] || min[1] >= max[1] {
                return Err(INVALID);
            }
        }
        if let Some(last) = self.declarations.last() {
            // The producer rounds to GRID. The skeleton alone can only verify containment.
            let rounded = self.declared_bbox().ok_or(INVALID)?;
            for (axis, minimum) in rounded[0].iter().enumerate() {
                if minimum > &last.bounds[0][axis] || rounded[1][axis] < last.bounds[1][axis] {
                    return Err(INVALID);
                }
            }
        }
        Ok(())
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match &self.language_bounds {
            LanguageBounds::Unavailable => out.push(0),
            LanguageBounds::Empty => out.push(1),
            LanguageBounds::Uncomputable => out.push(2),
            LanguageBounds::Known(bounds) => {
                out.push(3);
                write_box(out, bounds)?;
            }
        }
        put_var(size(self.declarations.len())?, out);
        for declaration in &self.declarations {
            put_var(u64::from(declaration.position), out);
            write_box(out, &declaration.bounds)?;
        }
        out.push(u8::from(self.check_flatten));
        put_var(self.own_assertions, out);
        Ok(())
    }

    pub(super) fn decode(input: &mut Reader<'_>, external: bool) -> Result<Self> {
        let language_bounds = match input.byte()? {
            0 => LanguageBounds::Unavailable,
            1 => LanguageBounds::Empty,
            2 => LanguageBounds::Uncomputable,
            3 => LanguageBounds::Known(read_box(input)?),
            _ => return Err(INVALID),
        };
        let count = input.count(25)?;
        let mut declarations = vector(count)?;
        for _ in 0..count {
            declarations.push(Declaration { position: input.id()?, bounds: read_box(input)? });
        }
        let value = Self {
            language_bounds,
            declarations,
            check_flatten: input.flag()?,
            own_assertions: input.var()?,
        };
        value.validate(external)?;
        Ok(value)
    }
}

fn write_box(out: &mut Vec<u8>, bounds: &ExactBox) -> Result<()> {
    for number in bounds.iter().flatten() {
        let exact = number.to_exact();
        for field in [exact.num, exact.den, exact.text] {
            put_var(size(field.len())?, out);
            out.extend(field.as_bytes());
        }
    }
    Ok(())
}

fn read_number(input: &mut Reader<'_>) -> Result<Num> {
    let field_bytes = size(input.len())?;
    let fields = ExactFields {
        num: std::str::from_utf8(input.bytes()?).map_err(|_| INVALID)?,
        den: std::str::from_utf8(input.bytes()?).map_err(|_| INVALID)?,
        text: std::str::from_utf8(input.bytes()?).map_err(|_| INVALID)?,
    };
    let limits =
        ExactLimits { max_field_bytes: field_bytes, max_bits: field_bytes.saturating_mul(4) };
    decode_exact(fields, limits).map_err(|_| INVALID)
}

fn read_box(input: &mut Reader<'_>) -> Result<ExactBox> {
    Ok([[read_number(input)?, read_number(input)?], [read_number(input)?, read_number(input)?]])
}
