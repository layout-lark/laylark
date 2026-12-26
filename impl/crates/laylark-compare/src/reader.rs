mod field;

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use laylark_gds::{
    ByteRange,
    reader::{Event, Input, ReadLimits, Reader, Scope},
    record::RecordKind as Kind,
};

use crate::{
    CompareError, RenameMap, Side,
    model::{Element, Field, Structure},
};

type Result<T> = std::result::Result<T, CompareError>;

/// Logical storage units, fixed across targets. A copy can be spent on a single
/// structure pair and discarded when that pair's element tables are released.
#[derive(Clone, Copy)]
pub(crate) struct Budget {
    remaining: u64,
    limit: u64,
}

impl Budget {
    pub(crate) fn new(limit: u64) -> Self {
        Self { remaining: limit, limit }
    }

    pub(crate) fn charge(&mut self, bytes: u64, side: Side, offset: u64) -> Result<()> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or(CompareError::ModelLimit {
            side,
            offset,
            limit: self.limit,
        })?;
        Ok(())
    }

    pub(crate) fn used(self) -> u64 {
        self.limit - self.remaining
    }

    pub(crate) fn release(&mut self, bytes: u64) {
        debug_assert!(bytes <= self.used());
        self.remaining += bytes;
    }
}

pub(crate) struct EntryPoint {
    pub range: ByteRange,
    pub name_offset: u64,
}

#[derive(Default)]
pub(crate) struct Index {
    pub structures: BTreeMap<Box<[u8]>, EntryPoint>,
    pub header: Vec<Field>,
    pub applied_count: u64,
    pub referenced: BTreeSet<Box<[u8]>>,
}

#[derive(Clone, Copy)]
pub(crate) enum IndexScope {
    Record(Scope),
    Geometry,
    Flat { infer_root: bool },
}

/// Strictly scan the selected scope before comparing its contents. Keep no element
/// payloads from the scan. The structure pass can reread the same immutable snapshot.
pub(crate) fn index(
    input: Input<'_>,
    scope: IndexScope,
    limits: ReadLimits,
    side: Side,
    rename: Option<&RenameMap>,
    budget: &mut Budget,
) -> Result<Index> {
    let read_scope = match scope {
        IndexScope::Record(scope) => scope,
        IndexScope::Geometry | IndexScope::Flat { .. } => Scope::Library,
    };
    let mut reader = Reader::new(input, read_scope, limits);
    let mut index = Index::default();
    let mut name = None;
    let mut used = BTreeSet::new();
    while let Some(event) =
        reader.next_event().map_err(|source| CompareError::Input { side, source })?
    {
        let Event::Record { record, structure_offset, .. } = event else { continue };
        let offset = record.offset();
        let kind = record.kind().expect("strict reader supplies supported records");
        match kind {
            Kind::StructureName | Kind::ReferenceName => {
                let original = record.logical_bytes().expect("strict name record");
                let effective =
                    if let Some((source, target)) = rename.and_then(|m| m.entry(original)) {
                        if !used.contains(source) {
                            budget.charge(32, side, offset)?;
                            used.insert(source);
                        }
                        target
                    } else {
                        original
                    };
                if kind == Kind::StructureName {
                    budget.charge(128 + effective.len() as u64, side, offset)?;
                    name = Some((Box::from(effective), offset));
                } else if matches!(scope, IndexScope::Flat { infer_root: true })
                    && !index.referenced.contains(effective)
                {
                    budget.charge(64 + effective.len() as u64, side, offset)?;
                    index.referenced.insert(effective.into());
                }
            }
            Kind::EndStructure => {
                let (name, name_offset) = name.take().expect("validated structure has STRNAME");
                let range = ByteRange {
                    start: structure_offset.expect("strict ENDSTR has BGNSTR offset"),
                    end: offset + 4,
                };
                match index.structures.entry(name) {
                    Entry::Vacant(entry) => entry.insert(EntryPoint { range, name_offset }),
                    Entry::Occupied(entry) => {
                        return Err(CompareError::RenameCollision {
                            name: entry.key().clone(),
                            first_offset: entry.get().name_offset,
                            offset: name_offset,
                        });
                    }
                };
            }
            Kind::BeginLibrary | Kind::EndLibrary => {}
            _ if structure_offset.is_none()
                && (matches!(scope, IndexScope::Record(_)) || kind == Kind::Units) =>
            {
                if let Some(field) = field::decode(record, kind, side, None, budget)? {
                    index.header.push(field);
                }
            }
            _ => {}
        }
    }
    // Order distinct record types independently of the writer. Repeated MASK values
    // retain their order within that type.
    index.header.sort_unstable_by_key(|field| (field.kind as u8, field.offset));
    index.applied_count = used.len() as u64;
    Ok(index)
}

pub(crate) fn structure(
    input: Input<'_>,
    range: ByteRange,
    limits: ReadLimits,
    side: Side,
    rename: Option<&RenameMap>,
    budget: &mut Budget,
) -> Result<Structure> {
    read_structure(input, range, limits, side, rename, budget, true)
}

pub(crate) fn flat_structure(
    input: Input<'_>,
    range: ByteRange,
    limits: ReadLimits,
    side: Side,
    budget: &mut Budget,
) -> Result<Structure> {
    read_structure(input, range, limits, side, None, budget, false)
}

fn read_structure(
    input: Input<'_>,
    range: ByteRange,
    limits: ReadLimits,
    side: Side,
    rename: Option<&RenameMap>,
    budget: &mut Budget,
    include_properties: bool,
) -> Result<Structure> {
    let mut reader = Reader::new(input, Scope::Structure(range), limits);
    let mut output = Structure::default();
    let mut current = None::<Element>;
    let mut attribute = None;
    while let Some(event) =
        reader.next_event().map_err(|source| CompareError::Input { side, source })?
    {
        let Event::Record { record, element, .. } = event else { continue };
        let kind = record.kind().expect("strict reader supplies supported records");
        if let Some(position) = element {
            if record.offset() == position.offset {
                budget.charge(96, side, position.offset)?;
                current =
                    Some(Element { kind, position, fields: Vec::new(), properties: Vec::new() });
            } else if kind == Kind::EndElement {
                let mut element = current.take().expect("validated ENDEL closes an element");
                element.fields.sort_unstable_by_key(|field| field.kind as u8);
                output.elements.push(element);
            } else if (include_properties
                || !matches!(kind, Kind::PropertyAttribute | Kind::PropertyValue))
                && let Some(field) = field::decode(record, kind, side, rename, budget)?
            {
                let element = current.as_mut().expect("validated field is inside an element");
                match kind {
                    Kind::PropertyAttribute => attribute = Some(field),
                    Kind::PropertyValue => {
                        let attr = attribute.take().expect("validated property has an attribute");
                        element.properties.push([attr, field]);
                    }
                    _ => element.fields.push(field),
                }
            }
        } else if include_properties && kind == Kind::StructureClass {
            output.class = field::decode(record, kind, side, None, budget)?;
        }
    }
    Ok(output)
}
