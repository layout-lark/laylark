use std::{cmp::Ordering, collections::BTreeMap};

use laylark_gds::record::{ElementPosition, RecordKind as Kind};

use crate::{
    Difference, Observation,
    model::{Element, Field, FieldValue, Structure},
    reader::EntryPoint,
};

#[derive(Clone, Copy, Default)]
pub(super) struct Location<'a> {
    structure: Option<&'a [u8]>,
    left: Option<ElementPosition>,
    right: Option<ElementPosition>,
}

impl Location<'_> {
    fn difference(self, left: Option<Field>, right: Option<Field>) -> Difference {
        let field = left.as_ref().or(right.as_ref()).expect("one unmatched field").kind;
        Difference {
            structure: self.structure.map(Box::from),
            field,
            left: left.map(|f| observation(f, self.left)),
            right: right.map(|f| observation(f, self.right)),
        }
    }
}

fn observation(field: Field, element: Option<ElementPosition>) -> Observation {
    Observation {
        record: field.kind,
        offset: field.offset,
        element,
        value: field.value,
        text_orientation: field.text_orientation,
    }
}

pub(super) fn fields(
    left: impl IntoIterator<Item = Field>,
    right: impl IntoIterator<Item = Field>,
    location: Location<'_>,
) -> Option<Difference> {
    let mut a = left.into_iter();
    let mut b = right.into_iter();
    loop {
        match (a.next(), b.next()) {
            (None, None) => return None,
            (Some(x), Some(y)) => match (x.kind as u8).cmp(&(y.kind as u8)) {
                Ordering::Less => return Some(location.difference(Some(x), None)),
                Ordering::Greater => return Some(location.difference(None, Some(y))),
                Ordering::Equal if x.value != y.value => {
                    return Some(location.difference(Some(x), Some(y)));
                }
                Ordering::Equal => {}
            },
            (x, y) => return Some(location.difference(x, y)),
        }
    }
}

pub(crate) fn names(
    left: &BTreeMap<Box<[u8]>, EntryPoint>,
    right: &BTreeMap<Box<[u8]>, EntryPoint>,
) -> Option<Difference> {
    if left.keys().eq(right.keys()) {
        return None;
    }
    let a = left.iter().find(|(name, _)| !right.contains_key(*name));
    let b = right.iter().find(|(name, _)| !left.contains_key(*name));
    let field = |name: &[u8], entry: &EntryPoint| {
        Field::new(Kind::StructureName, FieldValue::Bytes(name.into()), entry.name_offset)
    };
    let location =
        Location { structure: a.or(b).map(|(name, _)| name.as_ref()), ..Location::default() };
    Some(location.difference(a.map(|(n, e)| field(n, e)), b.map(|(n, e)| field(n, e))))
}

pub(crate) fn structure(name: &[u8], left: Structure, right: Structure) -> Option<Difference> {
    let location = Location { structure: Some(name), ..Location::default() };
    fields(left.class, right.class, location)
        .or_else(|| elements(left.elements, right.elements, location))
}

fn elements(
    mut left: Vec<Element>,
    mut right: Vec<Element>,
    location: Location<'_>,
) -> Option<Difference> {
    // Use the offset only to choose a repeatable representative among duplicate
    // elements. Equality and multiset cancellation depend solely on the semantic key.
    for elements in [&mut left, &mut right] {
        elements.sort_unstable_by(|a, b| {
            a.compare(b).then_with(|| a.position.offset.cmp(&b.position.offset))
        });
    }
    let mut a = left.into_iter().peekable();
    let mut b = right.into_iter().peekable();
    let mut first_left = None;
    let mut first_right = None;
    while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
        match x.compare(y) {
            Ordering::Less => {
                let extra = a.next();
                first_left = first_left.or(extra);
            }
            Ordering::Greater => {
                let extra = b.next();
                first_right = first_right.or(extra);
            }
            Ordering::Equal => {
                a.next();
                b.next();
            }
        }
        if first_left.is_some() && first_right.is_some() {
            break;
        }
    }
    let left = first_left.or_else(|| a.next());
    let right = first_right.or_else(|| b.next());
    let location = Location {
        left: left.as_ref().map(|element| element.position),
        right: right.as_ref().map(|element| element.position),
        ..location
    };
    let opener =
        |element: Element| Field::new(element.kind, FieldValue::Marker, element.position.offset);
    match (left, right) {
        (None, None) => None,
        (Some(x), Some(y)) if x.kind == y.kind => {
            fields(x.fields, y.fields, location).or_else(|| {
                fields(
                    x.properties.into_iter().flatten(),
                    y.properties.into_iter().flatten(),
                    location,
                )
            })
        }
        (x, y) => Some(location.difference(x.map(opener), y.map(opener))),
    }
}
