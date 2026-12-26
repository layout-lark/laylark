//! Wire types and borrowed records common to the reader and writer.

use crate::{ByteRange, Result, error::invalid};

pub(crate) fn framed_length(header: &[u8; 4], offset: u64) -> Result<u16> {
    let length = u16::from_be_bytes([header[0], header[1]]);
    if length < 4 || !length.is_multiple_of(2) {
        return Err(invalid(offset, format!("invalid record length {length}")));
    }
    Ok(length)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Library,
    /// A complete structure from `BGNSTR` through `ENDSTR`.
    Structure(ByteRange),
}

/// The same zero-based element ordinal used in GDS output and segment pages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ElementPosition {
    pub offset: u64,
    pub ordinal: u64,
}

/// GDSII payload encodings (spec 10.6.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum DataType {
    NoData = 0x00,
    BitArray = 0x01,
    Int2 = 0x02,
    Int4 = 0x03,
    Real4 = 0x04,
    Real8 = 0x05,
    Ascii = 0x06,
}

macro_rules! record_kinds {
    ($( $name:ident = $code:literal, $data_type:ident; )+) => {
        /// Supported record codes, including the legacy preservation tier (spec 10.6.2).
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u8)]
        pub enum RecordKind {
            $( $name = $code, )+
        }

        impl RecordKind {
            /// Classify a numeric code without checking the record's payload or context.
            pub fn from_code(code: u8) -> Option<Self> {
                match code {
                    $( $code => Some(Self::$name), )+
                    _ => None,
                }
            }

            pub fn data_type(self) -> DataType {
                match self {
                    $( Self::$name => DataType::$data_type, )+
                }
            }
        }
    };
}

record_kinds! {
    Header = 0x00, Int2;
    BeginLibrary = 0x01, Int2;
    LibraryName = 0x02, Ascii;
    Units = 0x03, Real8;
    EndLibrary = 0x04, NoData;
    BeginStructure = 0x05, Int2;
    StructureName = 0x06, Ascii;
    EndStructure = 0x07, NoData;
    Boundary = 0x08, NoData;
    Path = 0x09, NoData;
    SRef = 0x0a, NoData;
    ARef = 0x0b, NoData;
    Text = 0x0c, NoData;
    Layer = 0x0d, Int2;
    DataType = 0x0e, Int2;
    Width = 0x0f, Int4;
    Xy = 0x10, Int4;
    EndElement = 0x11, NoData;
    ReferenceName = 0x12, Ascii;
    ColumnsRows = 0x13, Int2;
    Node = 0x15, NoData;
    TextType = 0x16, Int2;
    Presentation = 0x17, BitArray;
    String = 0x19, Ascii;
    Transform = 0x1a, BitArray;
    Magnification = 0x1b, Real8;
    Angle = 0x1c, Real8;
    ReferenceLibraries = 0x1f, Ascii;
    Fonts = 0x20, Ascii;
    PathType = 0x21, Int2;
    Generations = 0x22, Int2;
    AttributeTable = 0x23, Ascii;
    ElementFlags = 0x26, BitArray;
    NodeType = 0x2a, Int2;
    PropertyAttribute = 0x2b, Int2;
    PropertyValue = 0x2c, Ascii;
    Box = 0x2d, NoData;
    BoxType = 0x2e, Int2;
    Plex = 0x2f, Int4;
    BeginExtension = 0x30, Int4;
    EndExtension = 0x31, Int4;
    StructureClass = 0x34, BitArray;
    Format = 0x36, Int2;
    Mask = 0x37, Ascii;
    EndMasks = 0x38, NoData;
    LibraryDirectorySize = 0x39, Int2;
    SrfName = 0x3a, Ascii;
    LibrarySecurity = 0x3b, Int2;
}

/// A record in the input, including its four-byte header and any payload padding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record<'a> {
    pub(crate) offset: u64,
    pub(crate) bytes: &'a [u8],
}

impl<'a> Record<'a> {
    pub fn offset(self) -> u64 {
        self.offset
    }

    pub fn bytes(self) -> &'a [u8] {
        self.bytes
    }

    pub fn payload(self) -> &'a [u8] {
        &self.bytes[4..]
    }

    pub fn code(self) -> u8 {
        self.bytes[2]
    }

    pub fn data_type_code(self) -> u8 {
        self.bytes[3]
    }

    pub fn kind(self) -> Option<RecordKind> {
        RecordKind::from_code(self.code())
    }

    /// Borrow a single logical GDS string (spec 10.4.3). The fixed-width slot
    /// records `REFLIBS` and `FONTS` are accessed through [`Self::payload`].
    pub fn logical_bytes(self) -> Option<&'a [u8]> {
        let kind = self.kind()?;
        if kind.data_type() != DataType::Ascii
            || self.data_type_code() != DataType::Ascii as u8
            || matches!(kind, RecordKind::ReferenceLibraries | RecordKind::Fonts)
        {
            return None;
        }
        let payload = self.payload();
        Some(payload.strip_suffix(&[0]).unwrap_or(payload))
    }
}
