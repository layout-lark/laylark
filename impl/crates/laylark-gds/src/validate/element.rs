use laylark_diag::codes;

use super::payload;
use crate::{
    CompatWarnings, GdsError, ReadPolicy, Result,
    error::invalid,
    record::{Record, RecordKind as Kind},
};
use Kind::*;

#[derive(Clone, Copy)]
pub(super) struct Field {
    kind: Kind,
    required: bool,
}

pub(super) const fn req(kind: Kind) -> Field {
    Field { kind, required: true }
}
pub(super) const fn opt(kind: Kind) -> Field {
    Field { kind, required: false }
}

pub(super) fn accept(fields: &[Field], next: &mut usize, kind: Kind, offset: u64) -> Result<bool> {
    while let Some(field) = fields.get(*next) {
        *next += 1;
        if field.kind == kind {
            return Ok(true);
        }
        if field.required {
            return Err(invalid(offset, format!("expected {:?}, found {kind:?}", field.kind)));
        }
    }
    Ok(false)
}

pub(super) fn fields(kind: Kind) -> Option<&'static [Field]> {
    const FLAGS: Field = opt(ElementFlags);
    const GROUP: Field = opt(Plex);
    const LAYER_FIELD: Field = req(Layer);
    const XY: Field = req(Xy);
    const TARGET: Field = req(ReferenceName);
    const STRANS: Field = opt(Transform);
    const MAG: Field = opt(Magnification);
    const ANGLE: Field = opt(Angle);
    const PATH_TYPE: Field = opt(PathType);
    const WIDTH: Field = opt(Width);
    Some(match kind {
        Boundary => const { &[FLAGS, GROUP, LAYER_FIELD, req(DataType), XY] },
        Box => const { &[FLAGS, GROUP, LAYER_FIELD, req(BoxType), XY] },
        Node => const { &[FLAGS, GROUP, LAYER_FIELD, req(NodeType), XY] },
        Path => {
            const {
                &[
                    FLAGS,
                    GROUP,
                    LAYER_FIELD,
                    req(DataType),
                    PATH_TYPE,
                    WIDTH,
                    opt(BeginExtension),
                    opt(EndExtension),
                    XY,
                ]
            }
        }
        Text => {
            const {
                &[
                    FLAGS,
                    GROUP,
                    LAYER_FIELD,
                    req(TextType),
                    opt(Presentation),
                    PATH_TYPE,
                    WIDTH,
                    STRANS,
                    MAG,
                    ANGLE,
                    XY,
                    req(String),
                ]
            }
        }
        SRef => &[FLAGS, GROUP, TARGET, STRANS, MAG, ANGLE, XY],
        ARef => const { &[FLAGS, GROUP, TARGET, STRANS, MAG, ANGLE, req(ColumnsRows), XY] },
        _ => return None,
    })
}

pub(super) struct Element {
    kind: Kind,
    fields: &'static [Field],
    next: usize,
    custom_path: bool,
    transform: bool,
    property_needs_value: bool,
}

impl Element {
    pub(super) fn new(kind: Kind, fields: &'static [Field]) -> Self {
        Self {
            kind,
            fields,
            next: 0,
            custom_path: false,
            transform: false,
            property_needs_value: false,
        }
    }

    /// True if this field closes the element.
    pub(super) fn read(
        &mut self,
        record: Record<'_>,
        kind: Kind,
        seen: &mut Attributes,
        policy: ReadPolicy,
        warnings: &mut CompatWarnings,
    ) -> Result<bool> {
        let at = record.offset();
        if accept(self.fields, &mut self.next, kind, at)? {
            if matches!(kind, BeginExtension | EndExtension) && !self.custom_path {
                return Err(invalid(at, "path extension requires PATHTYPE 4"));
            }
            if matches!(kind, Magnification | Angle) && !self.transform {
                return Err(invalid(at, "MAG and ANGLE require STRANS"));
            }
            payload::validate_with_policy(record, kind, Some(self.kind), policy, warnings)?;
            match kind {
                Xy => check_points(record, self.kind)?,
                PathType => self.custom_path = payload::short(record)? == 4,
                Transform => self.transform = true,
                _ => {}
            }
            return Ok(false);
        }

        match (kind, self.property_needs_value) {
            (PropertyAttribute, false) => {
                let id = u16::from_be_bytes(payload::fixed(record)?);
                if !seen.insert(id) {
                    return Err(GdsError::invalid(
                        codes::E10_6,
                        at,
                        format!("repeated PROPATTR {id}"),
                    ));
                }
                self.property_needs_value = true;
            }
            (PropertyValue, true) => self.property_needs_value = false,
            (EndElement, false) => {
                payload::validate(record, kind)?;
                seen.clear();
                return Ok(true);
            }
            _ => return Err(invalid(at, format!("unexpected {kind:?} in element properties"))),
        }
        Ok(false)
    }
}

fn check_points(record: Record<'_>, element: Kind) -> Result<()> {
    let (min, max) = match element {
        Boundary => (4, 8191),
        Path => (2, 8191),
        Box => (5, 5),
        Node => (1, 50),
        ARef => (3, 3),
        _ => (1, 1),
    };
    let (points, _) = record.payload().as_chunks::<8>();
    if !(min..=max).contains(&points.len()) {
        return Err(GdsError::invalid(
            codes::E10_2,
            record.offset(),
            format!("{element:?} has {} points, expected {min}..={max}", points.len()),
        ));
    }
    if element == Boundary && points.first() != points.last() {
        return Err(invalid(record.offset(), "BOUNDARY is not closed"));
    }
    if element == Box && !is_rectangle(points) {
        return Err(invalid(record.offset(), "BOX is not a closed axis-aligned rectangle"));
    }
    Ok(())
}

fn is_rectangle(points: &[[u8; 8]]) -> bool {
    let [a, b, c, d, end] = points else { return false };
    if a != end || a == c || b == d {
        return false;
    }
    let horizontal = |p: &[u8; 8], q: &[u8; 8]| p[4..] == q[4..] && p[..4] != q[..4];
    let vertical = |p: &[u8; 8], q: &[u8; 8]| p[..4] == q[..4] && p[4..] != q[4..];
    (horizontal(a, b) && vertical(b, c) && horizontal(c, d) && vertical(d, a))
        || (vertical(a, b) && horizontal(b, c) && vertical(c, d) && horizontal(d, a))
}

/// One bit per possible attribute. Clear only words touched by the current element.
#[derive(Default)]
pub(super) struct Attributes {
    words: Vec<u64>,
    used: Vec<usize>,
}

impl Attributes {
    fn insert(&mut self, id: u16) -> bool {
        if self.words.is_empty() {
            self.words.resize(1024, 0);
        }
        let i = usize::from(id) / 64;
        let bit = 1u64 << (id % 64);
        let word = &mut self.words[i];
        if *word & bit != 0 {
            return false;
        }
        if *word == 0 {
            self.used.push(i);
        }
        *word |= bit;
        true
    }

    fn clear(&mut self) {
        for i in self.used.drain(..) {
            self.words[i] = 0;
        }
    }
}
