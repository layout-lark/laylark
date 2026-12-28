use laylark_diag::codes;

use crate::{
    CompatWarnings, GdsError, ReadPolicy, Result,
    error::invalid,
    real8::Real8,
    record::{Record, RecordKind},
    units::Units,
};

pub(super) fn kind(record: Record<'_>) -> Result<RecordKind> {
    let kind = record.kind().ok_or_else(|| {
        invalid(record.offset(), format!("unsupported record code 0x{:02x}", record.code()))
    })?;
    if kind.data_type() as u8 != record.data_type_code() {
        return Err(invalid(record.offset(), format!("invalid data type for {kind:?}")));
    }
    Ok(kind)
}

pub(super) fn fixed<const N: usize>(record: Record<'_>) -> Result<[u8; N]> {
    size(record, N)?;
    record.payload().try_into().map_err(|_| invalid(record.offset(), "invalid payload size"))
}

fn size(record: Record<'_>, size: usize) -> Result<()> {
    if record.payload().len() != size {
        return Err(invalid(record.offset(), format!("record requires {size} payload bytes")));
    }
    Ok(())
}

pub(super) fn short(record: Record<'_>) -> Result<i16> {
    Ok(i16::from_be_bytes(fixed(record)?))
}

fn bits(record: Record<'_>, mask: u16) -> Result<()> {
    let value = u16::from_be_bytes(fixed(record)?);
    if value & !mask != 0 {
        return Err(invalid(record.offset(), "record sets reserved bits"));
    }
    Ok(())
}

pub(super) fn validate(record: Record<'_>, kind: RecordKind) -> Result<()> {
    let mut warnings = CompatWarnings::default();
    validate_with_policy(record, kind, None, ReadPolicy::Strict, &mut warnings)
}

pub(super) fn validate_with_policy(
    record: Record<'_>,
    kind: RecordKind,
    element_kind: Option<RecordKind>,
    policy: ReadPolicy,
    warnings: &mut CompatWarnings,
) -> Result<()> {
    use RecordKind::*;
    match kind {
        Header if !matches!(short(record)?, 3..=5 | 600) => {
            Err(invalid(record.offset(), "unsupported HEADER version"))
        }
        Generations if !(2..=99).contains(&short(record)?) => {
            Err(invalid(record.offset(), "GENERATIONS is outside 2..99"))
        }
        Format if !matches!(short(record)?, 0 | 1) => {
            Err(invalid(record.offset(), "FORMAT must be 0 or 1"))
        }
        PathType if !matches!(short(record)?, 0..=2 | 4) => {
            Err(invalid(record.offset(), "PATHTYPE must be 0, 1, 2, or 4"))
        }
        Header | Generations | Format | PathType => Ok(()),
        BeginLibrary | BeginStructure => size(record, 24),
        EndLibrary | EndStructure | Boundary | Path | SRef | ARef | Text | Node | Box
        | EndElement | EndMasks => size(record, 0),
        Layer | DataType | TextType | NodeType | BoxType | LibraryDirectorySize
        | StructureClass | PropertyAttribute => size(record, 2),
        Width | Plex | BeginExtension | EndExtension => size(record, 4),
        LibraryName | StructureName | ReferenceName | String | PropertyValue | SrfName | Mask => {
            Ok(())
        }
        Xy if !record.payload().len().is_multiple_of(8) => {
            Err(invalid(record.offset(), "XY payload is not a whole number of points"))
        }
        Xy => Ok(()),
        ReferenceLibraries => size(record, 88),
        Fonts => size(record, 176),
        AttributeTable if record.payload().len() > 44 => {
            Err(GdsError::invalid(codes::E10_6, record.offset(), "ATTRTABLE exceeds 44 bytes"))
        }
        AttributeTable => Ok(()),
        LibrarySecurity => {
            let len = record.payload().len();
            if len == 0 || len > 32 * 6 || !len.is_multiple_of(6) {
                return Err(invalid(record.offset(), "LIBSECUR requires 1 to 32 triples of INT2"));
            }
            Ok(())
        }
        ColumnsRows => {
            let [a, b, c, d] = fixed(record)?;
            if [i16::from_be_bytes([a, b]), i16::from_be_bytes([c, d])]
                .into_iter()
                .any(|count| count <= 0)
            {
                return Err(GdsError::invalid(
                    codes::E10_5,
                    record.offset(),
                    "COLROW values must be in 1..32767",
                ));
            }
            Ok(())
        }
        ElementFlags => bits(record, 0x0003),
        Presentation => bits(record, 0x003f),
        Transform => bits(record, 0x8006),
        Angle | Magnification => {
            let value = Real8::from_bytes_with_warnings(fixed(record)?, policy, warnings)
                .map_err(|err| err.at(record.offset()))?;
            if kind == Magnification && !value.is_positive() {
                if value == Real8::ZERO
                    && policy == ReadPolicy::TapeoutCompat
                    && element_kind == Some(Text)
                {
                    warnings.zero_text_mag = warnings.zero_text_mag.saturating_add(1);
                } else {
                    return Err(GdsError::invalid(
                        codes::E10_3,
                        record.offset(),
                        "MAG must be positive",
                    ));
                }
            }
            Ok(())
        }
        Units => crate::units::Units::read(fixed(record)?)
            .map(|_| ())
            .map_err(|err| err.at(record.offset())),
    }
}

pub(crate) fn units(record: Record<'_>) -> Result<Units> {
    Units::read(fixed(record)?).map_err(|err| err.at(record.offset()))
}

pub(crate) fn name(record: Record<'_>) -> Result<&[u8]> {
    record.logical_bytes().ok_or_else(|| invalid(record.offset(), "expected a logical GDS name"))
}
