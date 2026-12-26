use std::cmp::Ordering;

use laylark_gds::record::{ElementPosition, RecordKind};
use laylark_geom::Point;
use laylark_num::Num;

use crate::TextOrientationSource;

/// Values in the record comparison, decoded independently of the GDS writer.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[non_exhaustive]
pub enum FieldValue {
    Marker,
    Integer(i32),
    Words(Box<[i16]>),
    Real(Num),
    Points(Box<[[i32; 2]]>),
    ExactPoints(Box<[Point]>),
    Bytes(Box<[u8]>),
}

#[derive(Clone)]
pub(crate) struct Field {
    pub kind: RecordKind,
    pub value: FieldValue,
    pub offset: u64,
    pub text_orientation: Option<Box<TextOrientationSource>>,
}

impl Field {
    pub(crate) fn new(kind: RecordKind, value: FieldValue, offset: u64) -> Self {
        Self { kind, value, offset, text_orientation: None }
    }

    fn key(&self) -> (u8, &FieldValue) {
        (self.kind as u8, &self.value)
    }
}

pub(crate) fn compare_fields(left: &[Field], right: &[Field]) -> Ordering {
    left.iter().map(Field::key).cmp(right.iter().map(Field::key))
}

pub(crate) fn compare_properties(left: &[[Field; 2]], right: &[[Field; 2]]) -> Ordering {
    left.iter().flatten().map(Field::key).cmp(right.iter().flatten().map(Field::key))
}

pub(crate) struct Element {
    pub kind: RecordKind,
    pub position: ElementPosition,
    pub fields: Vec<Field>,
    /// Attribute/value pairs. The reader preserves their original order.
    pub properties: Vec<[Field; 2]>,
}

impl Element {
    pub(crate) fn field(&self, kind: RecordKind) -> Option<&Field> {
        let slot =
            self.fields.binary_search_by_key(&(kind as u8), |field| field.kind as u8).ok()?;
        Some(&self.fields[slot])
    }

    pub(crate) fn integer(&self, kind: RecordKind) -> i32 {
        self.field(kind).map_or(0, |field| {
            let FieldValue::Integer(value) = field.value else { unreachable!("integer GDS field") };
            value
        })
    }

    pub(crate) fn points(&self) -> &[[i32; 2]] {
        let FieldValue::Points(points) = &self.field(RecordKind::Xy).expect("validated XY").value
        else {
            unreachable!("wire XY")
        };
        points
    }

    pub(crate) fn compare(&self, other: &Self) -> Ordering {
        (self.kind as u8)
            .cmp(&(other.kind as u8))
            .then_with(|| compare_fields(&self.fields, &other.fields))
            .then_with(|| compare_properties(&self.properties, &other.properties))
    }
}

#[derive(Default)]
pub(crate) struct Structure {
    pub class: Option<Field>,
    pub elements: Vec<Element>,
}
