use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use laylark_diag::codes;

use super::{
    Event, Input, LibraryIndex, ReadLimits, Reader, ReferenceTarget, Scope, SkimEvent,
    StructureInfo,
};
use crate::{
    ByteRange, CompatWarnings, GdsError, LimitKind, ReadPolicy, Result,
    error::{invalid, limit},
    record::RecordKind,
    validate::payload,
};

/// Check the entire library, including duplicate structure names, and retain its index.
pub fn index_library(input: Input<'_>, limits: ReadLimits) -> Result<LibraryIndex> {
    index_library_with_policy(input, limits, ReadPolicy::Strict).map(|(index, _)| index)
}

/// Check the entire library under `policy`, returning the index and any compatibility warnings.
pub fn index_library_with_policy(
    input: Input<'_>,
    limits: ReadLimits,
    policy: ReadPolicy,
) -> Result<(LibraryIndex, CompatWarnings)> {
    index_library_with_window(input, limits, policy, super::DEFAULT_WINDOW_BYTES)
}

/// Check the entire library under `policy` using a custom sequential read window (e.g. 4 MiB for
/// large files), returning the index and any compatibility warnings.
pub fn index_library_with_window(
    input: Input<'_>,
    limits: ReadLimits,
    policy: ReadPolicy,
    window_bytes: usize,
) -> Result<(LibraryIndex, CompatWarnings)> {
    index_library_with_options(
        input,
        limits,
        policy,
        window_bytes,
        super::DEFAULT_SPLIT_THRESHOLD_BYTES,
        super::DEFAULT_SPLIT_STRIDE_BYTES,
    )
}

/// Check the entire library under `policy` with explicit read window and intra-structure
/// split thresholds (`split_threshold == 0` or `split_stride == 0` disables split recording).
pub fn index_library_with_options(
    input: Input<'_>,
    limits: ReadLimits,
    policy: ReadPolicy,
    window_bytes: usize,
    split_threshold: u64,
    split_stride: u64,
) -> Result<(LibraryIndex, CompatWarnings)> {
    let mut reader = Reader::new_with_window(input, Scope::Library, limits, policy, window_bytes);
    let mut units = None;
    let mut structures = Vec::new();
    let mut names = BTreeSet::new();
    let mut seen_targets = BTreeSet::<Arc<[u8]>>::new();
    let mut last_target: Option<Arc<[u8]>> = None;
    let mut current = None::<StructureInfo>;
    let mut tracker = SplitTracker::new(split_threshold, split_stride);
    let mut cur_layer: Option<u16> = None;
    let mut cur_type: Option<u16> = None;
    let mut cur_plain_text = false;
    let mut cur_text: Option<Vec<u8>> = None;
    loop {
        if current.is_some() {
            reader.skim_structure_elements(|ev| match ev {
                SkimEvent::SRef { at, end_offset, name } => {
                    if last_target.as_deref() != Some(name) {
                        if let Some(existing) = seen_targets.get(name) {
                            last_target = Some(Arc::clone(existing));
                        } else {
                            let target = intern_name(&mut names, name);
                            seen_targets.insert(Arc::clone(&target));
                            last_target = Some(Arc::clone(&target));
                            let structure = current
                                .as_mut()
                                .ok_or_else(|| invalid(at, "SNAME outside a structure"))?;
                            structure
                                .references
                                .push(ReferenceTarget { name: target, first_offset: at });
                        }
                    }
                    tracker.on_element(end_offset, None, None);
                    Ok(())
                }
                SkimEvent::Element { end_offset, layer, text } => {
                    tracker.on_element(end_offset, Some(layer), text);
                    Ok(())
                }
            })?;
        }
        let Some(event) = reader.next_event()? else { break };
        let Event::Record { record, structure_offset, .. } = event else { continue };
        let at = record.offset();
        match record.kind() {
            Some(RecordKind::Units) => units = Some(payload::units(record)?),
            Some(RecordKind::StructureName) => {
                let start =
                    structure_offset.ok_or_else(|| invalid(at, "STRNAME outside a structure"))?;
                tracker.begin_structure(start);
                cur_layer = None;
                cur_type = None;
                cur_plain_text = false;
                cur_text = None;
                current = Some(StructureInfo {
                    name: intern_name(&mut names, payload::name(record)?),
                    range: ByteRange { start, end: start },
                    references: Vec::new(),
                    split_offsets: Vec::new(),
                    split_layers: Vec::new(),
                    split_names: Vec::new(),
                    split_strings: Vec::new(),
                });
            }
            Some(
                RecordKind::Boundary
                | RecordKind::Path
                | RecordKind::Text
                | RecordKind::Box
                | RecordKind::Node,
            ) => {
                cur_layer = None;
                cur_type = None;
                cur_plain_text = record.kind() == Some(RecordKind::Text);
                cur_text = None;
            }
            Some(RecordKind::SRef | RecordKind::ARef) => {
                cur_layer = None;
                cur_type = None;
                cur_plain_text = false;
                cur_text = None;
            }
            Some(RecordKind::Layer) if record.payload().len() == 2 => {
                cur_layer = Some(u16::from_be_bytes([record.payload()[0], record.payload()[1]]));
            }
            Some(
                RecordKind::DataType
                | RecordKind::TextType
                | RecordKind::BoxType
                | RecordKind::NodeType,
            ) if record.payload().len() == 2 => {
                cur_type = Some(u16::from_be_bytes([record.payload()[0], record.payload()[1]]));
            }
            Some(RecordKind::Xy) => {}
            Some(RecordKind::String) if cur_plain_text => {
                let raw = record.payload();
                let logical = raw.strip_suffix(&[0]).unwrap_or(raw);
                cur_text = Some(logical.to_vec());
            }
            Some(RecordKind::EndElement) => {
                let text = cur_plain_text.then_some(cur_text.as_deref()).flatten();
                tracker.on_element(at + 4, cur_layer.zip(cur_type), text);
                cur_layer = None;
                cur_type = None;
                cur_plain_text = false;
                cur_text = None;
            }
            Some(RecordKind::ReferenceName) => {
                let name = payload::name(record)?;
                if last_target.as_deref() != Some(name) {
                    if let Some(existing) = seen_targets.get(name) {
                        last_target = Some(Arc::clone(existing));
                    } else {
                        let target = intern_name(&mut names, name);
                        seen_targets.insert(Arc::clone(&target));
                        last_target = Some(Arc::clone(&target));
                        let structure = current
                            .as_mut()
                            .ok_or_else(|| invalid(at, "SNAME outside a structure"))?;
                        structure
                            .references
                            .push(ReferenceTarget { name: target, first_offset: at });
                    }
                }
            }
            Some(RecordKind::EndStructure) => {
                let mut structure =
                    current.take().ok_or_else(|| invalid(at, "ENDSTR without a structure"))?;
                structure.range.end = at + 4;
                tracker.finish_into(&mut structure, at);
                structures.push(structure);
                seen_targets.clear();
                last_target = None;
            }
            _ => {
                // Any additional record inside a TEXT element (STRANS, MAG, ANGLE, PRESENTATION,
                // WIDTH, PATHTYPE, ELFLAGS, PROPATTR, etc.) forces `Row::raw` in `SegmentBuilder`
                // and therefore does not intern its STRING into `tables.strings`.
                cur_plain_text = false;
            }
        }
    }
    let units = units.ok_or_else(|| invalid(0, "library has no UNITS record"))?;
    let warnings = reader.warnings();
    Ok((LibraryIndex { units, structures }, warnings))
}

struct SplitTracker {
    threshold: u64,
    stride: u64,
    enabled: bool,
    next_split: u64,
    strings_overflow: bool,
    offsets: Vec<u64>,
    last_layer: Option<(u16, u16)>,
    layers: Vec<(u16, u16)>,
    seen_layers: BTreeSet<(u16, u16)>,
    strings: Vec<Arc<[u8]>>,
    seen_strings: BTreeSet<Arc<[u8]>>,
}

impl SplitTracker {
    fn new(threshold: u64, stride: u64) -> Self {
        let enabled = threshold > 0 && stride > 0;
        Self {
            threshold,
            stride,
            enabled,
            next_split: u64::MAX,
            strings_overflow: false,
            offsets: Vec::new(),
            last_layer: None,
            layers: Vec::new(),
            seen_layers: BTreeSet::new(),
            strings: Vec::new(),
            seen_strings: BTreeSet::new(),
        }
    }

    fn begin_structure(&mut self, start: u64) {
        self.strings_overflow = false;
        self.offsets.clear();
        self.last_layer = None;
        self.layers.clear();
        self.seen_layers.clear();
        self.strings.clear();
        self.seen_strings.clear();
        self.next_split = if self.enabled { start.saturating_add(self.stride) } else { u64::MAX };
    }

    #[inline(always)]
    fn on_element(&mut self, end_offset: u64, layer: Option<(u16, u16)>, text: Option<&[u8]>) {
        if !self.enabled {
            return;
        }
        if let Some(lt) = layer
            && self.last_layer != Some(lt)
        {
            self.record_layer(lt);
        }
        if let Some(bytes) = text
            && !self.strings_overflow
        {
            self.record_string(bytes);
        }
        if end_offset >= self.next_split {
            self.offsets.push(end_offset);
            self.next_split = end_offset.saturating_add(self.stride);
        }
    }

    #[cold]
    fn record_layer(&mut self, lt: (u16, u16)) {
        self.last_layer = Some(lt);
        if self.seen_layers.insert(lt) {
            self.layers.push(lt);
        }
    }

    #[cold]
    fn record_string(&mut self, bytes: &[u8]) {
        if self.seen_strings.contains(bytes) {
            return;
        }
        if self.strings.len() >= super::MAX_PRECOLLECTED_STRINGS {
            self.strings_overflow = true;
            return;
        }
        let arc: Arc<[u8]> = Arc::from(bytes);
        self.seen_strings.insert(Arc::clone(&arc));
        self.strings.push(arc);
    }

    fn finish_into(&mut self, structure: &mut StructureInfo, endstr_offset: u64) {
        if !self.enabled
            || self.strings_overflow
            || structure.references.len() > super::MAX_PRECOLLECTED_NAMES
            || structure.range.end.saturating_sub(structure.range.start) < self.threshold
        {
            return;
        }
        while self.offsets.last().is_some_and(|&off| off >= endstr_offset) {
            self.offsets.pop();
        }
        if self.offsets.is_empty() {
            return;
        }
        structure.split_offsets = std::mem::take(&mut self.offsets);
        structure.split_layers = std::mem::take(&mut self.layers);
        structure.split_names = structure.references.iter().map(|r| Arc::clone(&r.name)).collect();
        structure.split_strings = std::mem::take(&mut self.strings);
    }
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
