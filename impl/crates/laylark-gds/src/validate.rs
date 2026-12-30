use std::collections::BTreeMap;

use laylark_diag::codes;

use crate::{
    CompatWarnings, GdsError, LimitKind, ReadPolicy, Result,
    error::{invalid, limit},
    record::{ElementPosition, Record, RecordKind as Kind, Scope},
};
use Kind::*;

mod element;
pub(crate) mod payload;

use element::{Attributes, Element, Field, accept, fields, opt, req};

const HEADER: &[Field] = &[
    req(Header),
    req(BeginLibrary),
    opt(LibraryDirectorySize),
    opt(SrfName),
    opt(LibrarySecurity),
    req(LibraryName),
    opt(ReferenceLibraries),
    opt(Fonts),
    opt(AttributeTable),
    opt(Generations),
    opt(Format),
    req(Units),
];
const STRUCTURE_HEADER: &[Field] = &[req(StructureName), opt(StructureClass)];

enum State {
    LibraryHeader(usize),
    Masks { seen: bool, next: usize },
    LibraryBody,
    StructureHeader(usize),
    StructureBody,
    Element(Element),
    Padding,
    Done,
}

pub(crate) struct RecordPosition {
    pub(crate) structure_offset: Option<u64>,
    pub(crate) element: Option<ElementPosition>,
}

pub(crate) struct Grammar {
    scope: Scope,
    max_structures: u64,
    policy: ReadPolicy,
    warnings: CompatWarnings,
    state: State,
    structures: u64,
    names: BTreeMap<std::boxed::Box<[u8]>, u64>,
    structure: Option<u64>,
    element: Option<ElementPosition>,
    next_element: u64,
    attributes: Attributes,
}

impl Grammar {
    pub(crate) fn new(scope: Scope, max_structures: u64) -> Self {
        Self::new_with_policy(scope, max_structures, ReadPolicy::Strict)
    }

    pub(crate) fn new_with_policy(scope: Scope, max_structures: u64, policy: ReadPolicy) -> Self {
        let state = match scope {
            Scope::Library => State::LibraryHeader(0),
            Scope::Structure(_) => State::LibraryBody,
        };
        Self {
            scope,
            max_structures,
            policy,
            warnings: CompatWarnings::default(),
            state,
            structures: 0,
            names: BTreeMap::new(),
            structure: None,
            element: None,
            next_element: 0,
            attributes: Attributes::default(),
        }
    }

    pub(crate) fn warnings(&self) -> CompatWarnings {
        self.warnings
    }

    pub(crate) fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }
    pub(crate) fn is_padding(&self) -> bool {
        matches!(self.state, State::Padding)
    }

    pub(crate) fn in_structure_body(&self) -> bool {
        matches!(self.state, State::StructureBody)
    }

    pub(crate) fn bump_skimmed_elements(&mut self, elements: u64) {
        self.next_element = self.next_element.wrapping_add(elements);
    }

    pub(crate) fn enter_structure_body_bulk(&mut self, elements: u64) -> u64 {
        self.state = State::StructureBody;
        let first = self.next_element;
        self.next_element = self.next_element.wrapping_add(elements);
        first
    }

    pub(crate) fn element_boundary(&self) -> Option<u64> {
        if matches!(self.state, State::StructureHeader(1..) | State::StructureBody) {
            self.structure
        } else {
            None
        }
    }

    pub(crate) fn read(&mut self, record: Record<'_>) -> Result<RecordPosition> {
        let at = record.offset();
        let kind = payload::kind(record)?;
        match &mut self.state {
            State::LibraryHeader(next) => {
                if !accept(HEADER, next, kind, at)? {
                    return Err(invalid(at, "unexpected record in library header"));
                }
                payload::validate(record, kind)?;
                if kind == Format && payload::short(record)? == 1 {
                    self.state = State::Masks { seen: false, next: *next };
                } else if kind == Units {
                    self.state = State::LibraryBody;
                }
            }
            State::Masks { seen, next } => match kind {
                Mask => *seen = true,
                EndMasks if *seen => {
                    payload::validate(record, kind)?;
                    self.state = State::LibraryHeader(*next);
                }
                _ => {
                    return Err(invalid(at, "FORMAT 1 requires MASK records followed by ENDMASKS"));
                }
            },
            State::LibraryBody => self.library_body(record, kind)?,
            State::StructureHeader(next) => {
                if accept(STRUCTURE_HEADER, next, kind, at)? {
                    payload::validate(record, kind)?;
                    if kind == StructureName && self.scope == Scope::Library {
                        self.remember_name(record)?;
                    }
                } else {
                    self.structure_body(record, kind)?;
                }
            }
            State::StructureBody => self.structure_body(record, kind)?,
            State::Element(element) => {
                if element.read(
                    record,
                    kind,
                    &mut self.attributes,
                    self.policy,
                    &mut self.warnings,
                )? {
                    self.state = State::StructureBody;
                }
            }
            _ => return Err(invalid(at, "record outside the requested scope")),
        }

        let position = RecordPosition { structure_offset: self.structure, element: self.element };
        if kind == EndStructure {
            self.structure = None;
        }
        if kind == EndElement {
            self.element = None;
        }
        Ok(position)
    }

    fn library_body(&mut self, record: Record<'_>, kind: Kind) -> Result<()> {
        let at = record.offset();
        match kind {
            BeginStructure => {
                payload::validate(record, kind)?;
                if self.structures == self.max_structures {
                    return Err(limit(LimitKind::Structures, self.max_structures, at));
                }
                self.structures += 1;
                self.structure = Some(at);
                self.next_element = 0;
                self.state = State::StructureHeader(0);
            }
            EndLibrary if self.scope == Scope::Library => {
                payload::validate(record, kind)?;
                self.state = State::Padding;
            }
            _ => return Err(invalid(at, format!("unexpected {kind:?} between structures"))),
        }
        Ok(())
    }

    fn structure_body(&mut self, record: Record<'_>, kind: Kind) -> Result<()> {
        let at = record.offset();
        if kind == EndStructure {
            payload::validate(record, kind)?;
            self.state = match self.scope {
                Scope::Library => State::LibraryBody,
                Scope::Structure(range) if range.end == at + 4 => State::Done,
                Scope::Structure(_) => {
                    return Err(invalid(at + 4, "bytes after ENDSTR in structure range"));
                }
            };
        } else if let Some(fields) = fields(kind) {
            payload::validate(record, kind)?;
            self.element = Some(ElementPosition { offset: at, ordinal: self.next_element });
            self.next_element += 1;
            self.state = State::Element(Element::new(kind, fields));
        } else {
            return Err(invalid(at, format!("expected an element or ENDSTR, found {kind:?}")));
        }
        Ok(())
    }

    fn remember_name(&mut self, record: Record<'_>) -> Result<()> {
        let name = payload::name(record)?;
        if let Some(&first) = self.names.get(name) {
            return Err(GdsError::Invalid {
                code: codes::E10_4,
                offset: Some(record.offset()),
                related_offset: Some(first),
                message: "duplicate STRNAME".into(),
            });
        }
        self.names.insert(name.into(), record.offset());
        Ok(())
    }
}
