//! Element-local GDS records (spec 10.3 and 10.6.2).

mod read;

pub(crate) use read::GdsElement;

use crate::{Bounds, LayerBounds, RecordError, Result};

const NO_DATA: u8 = 0;
const BIT_ARRAY: u8 = 1;
const INT2: u8 = 2;
const INT4: u8 = 3;
const REAL8: u8 = 5;
const ASCII: u8 = 6;

const BOUNDARY: u8 = 0x08;
const PATH: u8 = 0x09;
const SREF: u8 = 0x0a;
const AREF: u8 = 0x0b;
const TEXT: u8 = 0x0c;
const LAYER: u8 = 0x0d;
const DATATYPE: u8 = 0x0e;
const WIDTH: u8 = 0x0f;
const XY: u8 = 0x10;
const ENDEL: u8 = 0x11;
const SNAME: u8 = 0x12;
const COLROW: u8 = 0x13;
const NODE: u8 = 0x15;
const TEXTTYPE: u8 = 0x16;
const STRING: u8 = 0x19;
const STRANS: u8 = 0x1a;
const MAG: u8 = 0x1b;
const ANGLE: u8 = 0x1c;
const PATHTYPE: u8 = 0x21;
const NODETYPE: u8 = 0x2a;
const BOX: u8 = 0x2d;
const BOXTYPE: u8 = 0x2e;
const BGNEXTN: u8 = 0x30;
const ENDEXTN: u8 = 0x31;

const ONE: [u8; 8] = [0x41, 0x10, 0, 0, 0, 0, 0, 0];
const ZERO: [u8; 8] = [0; 8];

pub(crate) fn is_opener(code: u8) -> bool {
    matches!(code, BOUNDARY | PATH | SREF | AREF | TEXT | NODE | BOX)
}

pub(crate) fn is_element_field(code: u8) -> bool {
    code > TEXT && !matches!(code, ENDEL | NODE | BOX)
}

pub(crate) fn record_length(header: &[u8]) -> Result<usize> {
    let length = usize::from(u16::from_be_bytes([header[0], header[1]]));
    if length < 4 || !length.is_multiple_of(2) {
        return Err(RecordError::Gds("invalid record length"));
    }
    Ok(length)
}

pub(crate) fn is_geometry_field(code: u8) -> bool {
    matches!(
        code,
        LAYER
            | DATATYPE
            | TEXTTYPE
            | NODETYPE
            | BOXTYPE
            | XY
            | WIDTH
            | PATHTYPE
            | BGNEXTN
            | ENDEXTN
    )
}

/// Only XY can have a geometry payload wider than a scalar. Keep invalid scalar
/// fields present with an invalid size so bounds use the same fallback as the slice reader.
pub(crate) fn copy_geometry_record(record: &[u8], output: &mut Vec<u8>) {
    if record[2] == XY || record.len() <= 8 {
        output.extend_from_slice(record);
    } else {
        output.extend([0, 4, record[2], record[3]]);
    }
}

pub(crate) const ELEMENT_END: u8 = ENDEL;

/// An integer point in GDS dbu.
pub type Point = [i32; 2];

/// The unsigned GDS layer number and element-specific type number.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Layer(pub u16, pub u16);

/// Native path endpoint fields (spec 10.3.4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathEnds {
    Flush,
    Round,
    Square,
    Extended { start: i32, end: i32 },
}

impl PathEnds {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Flush => 0,
            Self::Round => 1,
            Self::Square => 2,
            Self::Extended { .. } => 4,
        }
    }

    pub(crate) fn parse(code: u16, start: i32, end: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Flush),
            1 => Some(Self::Round),
            2 => Some(Self::Square),
            4 => Some(Self::Extended { start, end }),
            _ => None,
        }
    }
}

/// Reference flags and the original GDS REAL8 bytes for non-default transform values.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Transform {
    pub flags: u16,
    pub mag: Option<[u8; 8]>,
    pub angle: Option<[u8; 8]>,
}

impl Transform {
    pub(crate) fn canonical(self) -> Self {
        Self {
            flags: self.flags,
            mag: self.mag.filter(|mag| *mag != ONE),
            angle: self.angle.filter(|angle| *angle != ZERO),
        }
    }

    fn write(self, out: &mut Vec<u8>) -> Result<()> {
        let Self { flags, mag, angle } = self.canonical();
        if flags & 0x7ff9 != 0
            || mag.is_some_and(|value| value[0] & 0x80 != 0 || value[1] < 0x10)
            || angle.is_some_and(|value| value[1] < 0x10)
        {
            return Err(RecordError::Gds("invalid reference transform"));
        }
        if flags != 0 || mag.is_some() || angle.is_some() {
            record(out, STRANS, BIT_ARRAY, &flags.to_be_bytes())?;
        }
        if let Some(value) = mag {
            record(out, MAG, REAL8, &value)?;
        }
        if let Some(value) = angle {
            record(out, ANGLE, REAL8, &value)?;
        }
        Ok(())
    }
}

/// Values accepted directly by the compact writer. Boundary points include the closing point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompactElement<'a> {
    Boundary { layer: Layer, points: &'a [Point] },
    Path { layer: Layer, points: &'a [Point], width: i32, ends: PathEnds },
    SRef { name: &'a [u8], origin: Point, transform: Transform },
    ARef { name: &'a [u8], points: [Point; 3], columns: u16, rows: u16, transform: Transform },
    Text { layer: Layer, origin: Point, text: &'a [u8] },
}

impl CompactElement<'_> {
    pub(crate) fn bounds(self) -> Option<LayerBounds> {
        let (layer, bounds, has_absolute_width) = match self {
            Self::Boundary { layer, points } => {
                (layer, Bounds::from_points(points.iter().copied())?, false)
            }
            Self::Path { layer, points, width, ends } => (
                layer,
                Bounds::from_points(points.iter().copied())?.expanded_path(width, ends),
                width < 0,
            ),
            Self::Text { layer, origin, .. } => {
                (layer, Bounds::from_points(std::iter::once(origin))?, false)
            }
            Self::SRef { .. } | Self::ARef { .. } => return None,
        };
        Some(LayerBounds { layer, bounds, has_absolute_width })
    }

    pub(crate) fn write_records(self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Boundary { layer, points } => {
                if points.first() != points.last() {
                    return Err(RecordError::Gds("open boundary"));
                }
                record(out, BOUNDARY, NO_DATA, &[])?;
                write_layer(out, layer, DATATYPE)?;
                xy(out, points, 4, 8191)?;
            }
            Self::Path { layer, points, width, ends } => {
                record(out, PATH, NO_DATA, &[])?;
                write_layer(out, layer, DATATYPE)?;
                if ends != PathEnds::Flush {
                    record(out, PATHTYPE, INT2, &u16::from(ends.code()).to_be_bytes())?;
                }
                if width != 0 {
                    record(out, WIDTH, INT4, &width.to_be_bytes())?;
                }
                if let PathEnds::Extended { start, end } = ends {
                    if start != 0 {
                        record(out, BGNEXTN, INT4, &start.to_be_bytes())?;
                    }
                    if end != 0 {
                        record(out, ENDEXTN, INT4, &end.to_be_bytes())?;
                    }
                }
                xy(out, points, 2, 8191)?;
            }
            Self::SRef { name, origin, transform } => {
                reference(out, SREF, name, transform)?;
                xy(out, &[origin], 1, 1)?;
            }
            Self::ARef { name, points, columns, rows, transform } => {
                if !(1..=32767).contains(&columns) || !(1..=32767).contains(&rows) {
                    return Err(RecordError::Gds("invalid array dimensions"));
                }
                reference(out, AREF, name, transform)?;
                let [a, b] = columns.to_be_bytes();
                let [c, d] = rows.to_be_bytes();
                record(out, COLROW, INT2, &[a, b, c, d])?;
                xy(out, &points, 3, 3)?;
            }
            Self::Text { layer, origin, text } => {
                record(out, TEXT, NO_DATA, &[])?;
                write_layer(out, layer, TEXTTYPE)?;
                xy(out, &[origin], 1, 1)?;
                string(out, STRING, text)?;
            }
        }
        record(out, ENDEL, NO_DATA, &[])
    }
}

fn record(out: &mut Vec<u8>, code: u8, ty: u8, payload: &[u8]) -> Result<()> {
    let pad = payload.len() % 2;
    let len = payload
        .len()
        .checked_add(4 + pad)
        .and_then(|len| u16::try_from(len).ok())
        .ok_or(RecordError::Gds("record exceeds the GDS length field"))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend([code, ty]);
    out.extend_from_slice(payload);
    if pad != 0 {
        out.push(0);
    }
    Ok(())
}

fn write_layer(out: &mut Vec<u8>, Layer(layer, ty): Layer, code: u8) -> Result<()> {
    record(out, LAYER, INT2, &layer.to_be_bytes())?;
    record(out, code, INT2, &ty.to_be_bytes())
}

fn string(out: &mut Vec<u8>, code: u8, bytes: &[u8]) -> Result<()> {
    if bytes.len().is_multiple_of(2) && bytes.last() == Some(&0) {
        return Err(RecordError::Gds("unrepresentable GDS string padding"));
    }
    record(out, code, ASCII, bytes)
}

fn reference(out: &mut Vec<u8>, code: u8, name: &[u8], transform: Transform) -> Result<()> {
    record(out, code, NO_DATA, &[])?;
    string(out, SNAME, name)?;
    transform.write(out)
}

fn xy(out: &mut Vec<u8>, points: &[Point], min: usize, max: usize) -> Result<()> {
    if !(min..=max).contains(&points.len()) {
        return Err(RecordError::Gds("invalid XY point count"));
    }
    let len = u16::try_from(4 + 8 * points.len()).map_err(|_| RecordError::Limit)?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend([XY, INT4]);
    for [x, y] in points {
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
    }
    Ok(())
}
