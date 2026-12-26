use laylark_diag::codes;

use super::Payload;
use crate::{
    GdsError, Result,
    record::{DataType, RecordKind as Kind},
};
use Kind::*;

const MAX_PAYLOAD: usize = 65_530;

pub(super) fn record(kind: Kind, payload: Payload<'_>, out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    out.extend([0, 0, kind as u8, kind.data_type() as u8]);
    match (kind, payload) {
        (kind, Payload::NoData) if kind.data_type() == DataType::NoData => {}
        (ElementFlags | Presentation | Transform | StructureClass, Payload::Bits(value)) => {
            out.extend(value.to_be_bytes());
        }
        (Header | LibraryDirectorySize | Generations | PathType | Format, Payload::I16(value)) => {
            out.extend(value.to_be_bytes());
        }
        (
            Layer | DataType | TextType | BoxType | NodeType | PropertyAttribute,
            Payload::U16(value),
        ) => {
            out.extend(value.to_be_bytes());
        }
        (BeginLibrary | BeginStructure | LibrarySecurity, Payload::I16s(values)) => {
            let max = if kind == LibrarySecurity { 96 } else { 12 };
            if values.len() > max {
                return Err(GdsError::invalid(codes::E10_4, None, "oversized INT2 payload"));
            }
            out.extend(values.iter().flat_map(|value| value.to_be_bytes()));
        }
        (ColumnsRows, Payload::ColumnsRows { columns, rows }) => {
            out.extend(columns.to_be_bytes());
            out.extend(rows.to_be_bytes());
        }
        (Width | Plex | BeginExtension | EndExtension, Payload::I32(value)) => {
            out.extend(value.to_be_bytes());
        }
        (Xy, Payload::Points(points)) => {
            if points.len() > MAX_PAYLOAD / 8 {
                return Err(GdsError::invalid(codes::E10_2, None, "XY exceeds 8191 points"));
            }
            out.reserve_exact(points.len() * 8);
            for [x, y] in points {
                out.extend(x.to_be_bytes());
                out.extend(y.to_be_bytes());
            }
        }
        (Magnification | Angle, Payload::Real8(value)) => out.extend(value.bytes()),
        (Units, Payload::Units(value)) => out.extend(value.bytes()),
        (ReferenceLibraries | Fonts, Payload::Slots(values)) => slots(out, kind, values)?,
        (kind, Payload::Bytes(bytes))
            if kind.data_type() == DataType::Ascii
                && !matches!(kind, ReferenceLibraries | Fonts) =>
        {
            let limit = if kind == AttributeTable { 44 } else { MAX_PAYLOAD };
            string(out, bytes, limit)?;
        }
        _ => {
            return Err(GdsError::invalid(
                codes::E10_4,
                None,
                format!("wrong payload for {kind:?}"),
            ));
        }
    }
    let length = u16::try_from(out.len()).map_err(|_| {
        GdsError::invalid(codes::E10_4, None, "record length exceeds the GDS wire field")
    })?;
    out[..2].copy_from_slice(&length.to_be_bytes());
    Ok(())
}

fn string(out: &mut Vec<u8>, bytes: &[u8], limit: usize) -> Result<()> {
    let pad = bytes.len() % 2;
    if bytes.len() > limit - pad {
        return Err(GdsError::invalid(codes::E10_6, None, "string exceeds the padded field limit"));
    }
    if pad == 0 && bytes.last() == Some(&0) {
        return Err(GdsError::invalid(
            codes::E10_6,
            None,
            "even-length logical string ends in NUL",
        ));
    }
    out.reserve_exact(bytes.len() + pad);
    out.extend_from_slice(bytes);
    if pad != 0 {
        out.push(0);
    }
    Ok(())
}

fn slots(out: &mut Vec<u8>, kind: Kind, values: &[&[u8]]) -> Result<()> {
    let count = if kind == ReferenceLibraries { 2 } else { 4 };
    if values.len() != count {
        return Err(GdsError::invalid(
            codes::E10_4,
            None,
            format!("expected {count} slots for {kind:?}"),
        ));
    }
    for slot in values {
        if slot.len() > 44 || slot.contains(&0) {
            return Err(GdsError::invalid(
                codes::E10_6,
                None,
                "name does not fit a 44-byte string slot",
            ));
        }
        let end = out.len() + 44;
        out.extend_from_slice(slot);
        out.resize(end, 0);
    }
    Ok(())
}
