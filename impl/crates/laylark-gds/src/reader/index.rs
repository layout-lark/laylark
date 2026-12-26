use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use laylark_diag::codes;

use super::{
    Event, Input, LibraryIndex, ReadLimits, Reader, ReferenceTarget, Scope, StructureInfo,
};
use crate::{
    ByteRange, GdsError, LimitKind, Result,
    error::{invalid, limit},
    record::RecordKind,
    validate::payload,
};

/// Check the entire library, including duplicate structure names, and retain its index.
pub fn index_library(input: Input<'_>, limits: ReadLimits) -> Result<LibraryIndex> {
    let mut reader = Reader::new(input, Scope::Library, limits);
    let mut units = None;
    let mut structures = Vec::new();
    let mut names = BTreeSet::new();
    let mut seen_targets = BTreeSet::<Arc<[u8]>>::new();
    let mut current = None::<StructureInfo>;
    while let Some(event) = reader.next_event()? {
        let Event::Record { record, structure_offset, .. } = event else { continue };
        let at = record.offset();
        match record.kind() {
            Some(RecordKind::Units) => units = Some(payload::units(record)?),
            Some(RecordKind::StructureName) => {
                let start =
                    structure_offset.ok_or_else(|| invalid(at, "STRNAME outside a structure"))?;
                current = Some(StructureInfo {
                    name: intern_name(&mut names, payload::name(record)?),
                    range: ByteRange { start, end: start },
                    references: Vec::new(),
                });
            }
            Some(RecordKind::ReferenceName) => {
                let name = payload::name(record)?;
                if !seen_targets.contains(name) {
                    let target = intern_name(&mut names, name);
                    seen_targets.insert(Arc::clone(&target));
                    let structure =
                        current.as_mut().ok_or_else(|| invalid(at, "SNAME outside a structure"))?;
                    structure.references.push(ReferenceTarget { name: target, first_offset: at });
                }
            }
            Some(RecordKind::EndStructure) => {
                let mut structure =
                    current.take().ok_or_else(|| invalid(at, "ENDSTR without a structure"))?;
                structure.range.end = at + 4;
                structures.push(structure);
                seen_targets.clear();
            }
            _ => {}
        }
    }
    let units = units.ok_or_else(|| invalid(0, "library has no UNITS record"))?;
    Ok(LibraryIndex { units, structures })
}

fn intern_name(names: &mut BTreeSet<Arc<[u8]>>, name: &[u8]) -> Arc<[u8]> {
    if let Some(name) = names.get(name) {
        return Arc::clone(name);
    }
    let interned: Arc<[u8]> = Arc::from(name);
    names.insert(Arc::clone(&interned));
    interned
}

#[derive(Clone, Copy)]
enum Visit {
    New,
    Active,
    Done(u64),
}

struct Frame {
    node: usize,
    next: usize,
    height: u64,
}

impl Frame {
    fn new(node: usize) -> Self {
        Self { node, next: 0, height: 0 }
    }
}

/// Validate missing targets, cycles, and depth in the subgraph reachable from `root`.
pub fn validate_references(index: &LibraryIndex, root: &[u8], limits: ReadLimits) -> Result<()> {
    let lookup: BTreeMap<_, _> = index
        .structures
        .iter()
        .enumerate()
        .map(|(i, structure)| (structure.name.as_ref(), i))
        .collect();
    let &root = lookup
        .get(root)
        .ok_or_else(|| GdsError::invalid(codes::E12_3, None, "root structure is absent"))?;
    let mut visits = vec![Visit::New; index.structures.len()];
    visits[root] = Visit::Active;
    let mut stack = vec![Frame::new(root)];
    while !stack.is_empty() {
        let depth = u64::try_from(stack.len()).unwrap_or(u64::MAX);
        let Some(frame) = stack.last_mut() else { break };
        let Some(reference) = index.structures[frame.node].references.get(frame.next) else {
            visits[frame.node] = Visit::Done(frame.height);
            stack.pop();
            continue;
        };
        let at = reference.first_offset;
        let &target = lookup.get(reference.name.as_ref()).ok_or_else(|| {
            GdsError::invalid(codes::E12_8, at, "reference target is absent from the library")
        })?;
        match visits[target] {
            Visit::Active => return Err(GdsError::invalid(codes::E12_8, at, "reference cycle")),
            Visit::Done(height) => {
                // A shared descendant can be reached later through a deeper path.
                if depth.checked_add(height).is_none_or(|value| value > limits.max_reference_depth)
                {
                    return Err(limit(LimitKind::ReferenceDepth, limits.max_reference_depth, at));
                }
                frame.height = frame.height.max(1 + height);
                frame.next += 1;
            }
            Visit::New => {
                if depth > limits.max_reference_depth {
                    return Err(limit(LimitKind::ReferenceDepth, limits.max_reference_depth, at));
                }
                visits[target] = Visit::Active;
                stack.push(Frame::new(target));
            }
        }
    }
    Ok(())
}
