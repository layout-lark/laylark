use std::io::Write;

use super::{Payload, Writer};
use crate::{Result, real8::Real8, record::RecordKind as Kind, units::Units};

mod elements;

/// Library fields written in spec order. Legacy library headers are copied as records.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LibraryHeader<'a> {
    pub version: i16,
    pub timestamps: [i16; 12],
    pub name: &'a [u8],
    pub reference_libraries: Option<[&'a [u8]; 2]>,
    pub fonts: Option<[&'a [u8]; 4]>,
    pub attribute_table: Option<&'a [u8]>,
    pub generations: Option<i16>,
    pub units: Units,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StructureHeader<'a> {
    pub timestamps: [i16; 12],
    pub name: &'a [u8],
    pub class: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PathFields {
    pub path_type: Option<i16>,
    pub width: Option<i32>,
}

/// An explicit `STRANS` and its optional normalized REAL8 fields.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Transform {
    pub flags: u16,
    pub magnification: Option<Real8>,
    pub angle: Option<Real8>,
}

/// Element-specific fields. `layer` is a (layer, element type number) pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ElementBody<'a> {
    Boundary {
        layer: (u16, u16),
        points: &'a [[i32; 2]],
    },
    Box {
        layer: (u16, u16),
        points: &'a [[i32; 2]],
    },
    Node {
        layer: (u16, u16),
        points: &'a [[i32; 2]],
    },
    Path {
        layer: (u16, u16),
        points: &'a [[i32; 2]],
        fields: PathFields,
        begin_extension: Option<i32>,
        end_extension: Option<i32>,
    },
    Text {
        layer: (u16, u16),
        origin: [i32; 2],
        text: &'a [u8],
        presentation: Option<u16>,
        fields: PathFields,
        transform: Option<Transform>,
    },
    SRef {
        target: &'a [u8],
        origin: [i32; 2],
        transform: Option<Transform>,
    },
    ARef {
        target: &'a [u8],
        points: [[i32; 2]; 3],
        columns: u16,
        rows: u16,
        transform: Option<Transform>,
    },
}

/// An element's optional flags and ordered property pairs accompany its body.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Element<'a> {
    pub body: ElementBody<'a>,
    pub flags: Option<u16>,
    pub plex: Option<i32>,
    pub properties: &'a [(u16, &'a [u8])],
}

impl<W: Write> Writer<W> {
    pub fn write_library_header(&mut self, header: LibraryHeader<'_>) -> Result<()> {
        self.write_record(Kind::Header, Payload::I16(header.version))?;
        self.write_record(Kind::BeginLibrary, Payload::I16s(&header.timestamps))?;
        self.write_record(Kind::LibraryName, Payload::Bytes(header.name))?;
        self.optional(Kind::ReferenceLibraries, header.reference_libraries.as_ref(), |slots| {
            Payload::Slots(slots)
        })?;
        self.optional(Kind::Fonts, header.fonts.as_ref(), |slots| Payload::Slots(slots))?;
        self.optional(Kind::AttributeTable, header.attribute_table, Payload::Bytes)?;
        self.optional(Kind::Generations, header.generations, Payload::I16)?;
        self.write_record(Kind::Units, Payload::Units(header.units))?;
        Ok(())
    }

    /// Start a structure and return its absolute `BGNSTR` offset.
    pub fn begin_structure(&mut self, header: StructureHeader<'_>) -> Result<u64> {
        let offset = self.write_record(Kind::BeginStructure, Payload::I16s(&header.timestamps))?;
        self.write_record(Kind::StructureName, Payload::Bytes(header.name))?;
        self.optional(Kind::StructureClass, header.class, Payload::Bits)?;
        Ok(offset)
    }

    pub fn end_structure(&mut self) -> Result<()> {
        self.write_record(Kind::EndStructure, Payload::NoData).map(|_| ())
    }

    pub fn end_library(&mut self) -> Result<()> {
        self.write_record(Kind::EndLibrary, Payload::NoData).map(|_| ())
    }

    fn optional<'a, T>(
        &mut self,
        kind: Kind,
        value: Option<T>,
        payload: impl FnOnce(T) -> Payload<'a>,
    ) -> Result<()> {
        if let Some(value) = value {
            self.write_record(kind, payload(value))?;
        }
        Ok(())
    }
}
