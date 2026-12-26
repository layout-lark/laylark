use laylark_gds::{
    real8::Real8,
    record::{DataType, Record, RecordKind as Kind},
};
use laylark_num::Num;

use super::{Budget, Result};
use crate::{
    CompareError, RenameMap, Side,
    model::{Field, FieldValue},
};

pub(super) fn decode(
    record: Record<'_>,
    kind: Kind,
    side: Side,
    rename: Option<&RenameMap>,
    budget: &mut Budget,
) -> Result<Option<Field>> {
    let payload = record.payload();
    let at = record.offset();
    let value = match kind {
        Kind::Units | Kind::Fonts | Kind::ReferenceLibraries => {
            budget.charge(128 + payload.len() as u64, side, at)?;
            return Ok(Some(Field::new(kind, FieldValue::Bytes(payload.into()), at)));
        }
        Kind::Xy => {
            budget.charge(128 + payload.len() as u64, side, at)?;
            return Ok(Some(Field::new(
                kind,
                FieldValue::Points(
                    payload
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|p| {
                            let [a, b, c, d, e, f, g, h] = *p;
                            [i32::from_be_bytes([a, b, c, d]), i32::from_be_bytes([e, f, g, h])]
                        })
                        .collect(),
                ),
                at,
            )));
        }
        Kind::ColumnsRows | Kind::LibrarySecurity => {
            budget.charge(128 + payload.len() as u64, side, at)?;
            return Ok(Some(Field::new(
                kind,
                FieldValue::Words(
                    payload.as_chunks::<2>().0.iter().copied().map(i16::from_be_bytes).collect(),
                ),
                at,
            )));
        }
        _ => match kind.data_type() {
            DataType::Ascii => {
                let bytes = record.logical_bytes().expect("strict variable-width string record");
                let bytes = if kind == Kind::ReferenceName {
                    rename.and_then(|map| map.entry(bytes)).map_or(bytes, |(_, target)| target)
                } else {
                    bytes
                };
                budget.charge(128 + bytes.len() as u64, side, at)?;
                return Ok(Some(Field::new(kind, FieldValue::Bytes(bytes.into()), at)));
            }
            DataType::NoData => FieldValue::Marker,
            DataType::BitArray | DataType::Int2 => {
                let bytes = payload.try_into().expect("strict two-byte field");
                let value = match kind {
                    Kind::Header
                    | Kind::Generations
                    | Kind::Format
                    | Kind::PathType
                    | Kind::LibraryDirectorySize => i32::from(i16::from_be_bytes(bytes)),
                    _ => i32::from(u16::from_be_bytes(bytes)),
                };
                FieldValue::Integer(value)
            }
            DataType::Int4 => {
                FieldValue::Integer(i32::from_be_bytes(payload.try_into().expect("strict INT4")))
            }
            DataType::Real8 => {
                let value = Real8::from_bytes(payload.try_into().expect("strict REAL8"))
                    .and_then(Real8::to_num)
                    .map_err(|source| CompareError::Input { side, source })?;
                FieldValue::Real(value)
            }
            DataType::Real4 => unreachable!("strict reader rejects REAL4"),
        },
    };
    if is_default(kind, &value) {
        return Ok(None);
    }
    budget.charge(128, side, at)?;
    Ok(Some(Field::new(kind, value, at)))
}

fn is_default(kind: Kind, value: &FieldValue) -> bool {
    use FieldValue::{Integer, Real};
    use Kind::*;
    match (kind, value) {
        (
            PathType | Transform | Presentation | ElementFlags | Width | BeginExtension
            | EndExtension | Format,
            Integer(0),
        )
        | (Generations, Integer(3)) => true,
        (Magnification, Real(num)) => num == &Num::ONE,
        (Angle, Real(num)) => num.is_zero(),
        _ => false,
    }
}
