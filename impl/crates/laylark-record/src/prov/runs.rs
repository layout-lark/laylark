//! Online synthesis and queries for default provenance.

mod decode;

use std::{collections::VecDeque, ops::Range};

use crate::{
    Hash, RecordError, Result,
    graph::NodeId,
    wire::{put_var, size},
};

use super::{FileId, PositionId, StackId};

const MAX_ROUND_ITEMS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Origin {
    pub position: Option<PositionId>,
    pub stack: StackId,
    pub place_seq: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OriginKind {
    Place,
    RenderPin { placement: Option<PositionId> },
    Flatten { child: NodeId, first: u64 },
    External { file: FileId, structure: Vec<u8> },
    Unknown,
}

impl OriginKind {
    fn tag(&self) -> u8 {
        match self {
            Self::Place => 0,
            Self::RenderPin { .. } => 1,
            Self::Flatten { .. } => 2,
            Self::External { .. } => 3,
            Self::Unknown => 4,
        }
    }

    fn encode_fields(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::RenderPin { placement } => put_position(*placement, out),
            Self::Flatten { child, first } => {
                put_var(u64::from(*child), out);
                put_var(*first, out);
            }
            Self::External { file, structure } => {
                put_var(u64::from(*file), out);
                put_var(size(structure.len())?, out);
                out.extend_from_slice(structure);
            }
            Self::Place | Self::Unknown => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaceEvent {
    pub origin: Origin,
    pub kind: OriginKind,
    pub elements: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NegativeCut {
    pub elements: Range<u64>,
    pub source: Origin,
}

#[derive(Debug)]
struct Item {
    event: PlaceEvent,
    offset: u64,
}

/// One literal or repeated round. All items share the run kind, but carry their own stack.
#[derive(Debug)]
pub struct OriginRun {
    pub first_element: u64,
    pub rounds: u64,
    pub place_seq_stride: u64,
    round_elements: u64,
    items: Vec<Item>,
}

impl OriginRun {
    pub fn items(&self) -> impl ExactSizeIterator<Item = &PlaceEvent> {
        self.items.iter().map(|item| &item.event)
    }

    fn end(&self) -> u64 {
        self.first_element + self.rounds * self.round_elements
    }

    fn add(&mut self, event: PlaceEvent) {
        self.items.push(Item { offset: self.round_elements, event });
        self.round_elements += self.items.last().map_or(0, |item| item.event.elements);
    }

    fn lookup(&self, element: u64) -> Option<ElementOrigins<'_>> {
        let relative = element.checked_sub(self.first_element)?;
        let round = relative / self.round_elements;
        let within_round = relative % self.round_elements;
        let item = self
            .items
            .get(self.items.partition_point(|item| item.offset <= within_round).checked_sub(1)?)?;
        let first = self.first_element + round * self.round_elements + item.offset;
        let mut origin = item.event.origin;
        origin.place_seq = origin.place_seq.map(|seq| seq + round * self.place_seq_stride);
        Some(ElementOrigins {
            elements: first..first + item.event.elements,
            origin,
            kind: &item.event.kind,
        })
    }

    fn matches_round(&self, pending: &VecDeque<PlaceEvent>) -> bool {
        self.items.iter().zip(pending).all(|(item, event)| {
            same_item(&item.event, event)
                && shifted(item.event.origin.place_seq, self.rounds, self.place_seq_stride)
                    == Some(event.origin.place_seq)
        })
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let first = &self.items[0].event;
        let first_seq = first.origin.place_seq;
        let gaps = first_seq.is_some_and(|start| {
            self.items.iter().enumerate().any(|(i, item)| {
                item.event.origin.place_seq != size(i).ok().and_then(|i| start.checked_add(i))
            })
        });
        out.push(first.kind.tag() | (u8::from(first_seq.is_some()) << 3) | (u8::from(gaps) << 4));
        if let Some(seq) = first_seq {
            put_var(seq, out);
        }
        put_var(self.rounds, out);
        if self.rounds > 1 && first_seq.is_some() {
            put_var(self.place_seq_stride, out);
        }
        put_var(size(self.items.len())?, out);
        for item in &self.items {
            let event = &item.event;
            put_position(event.origin.position, out);
            put_var(u64::from(event.origin.stack), out);
            put_var(event.elements, out);
            if gaps {
                put_var(
                    event.origin.place_seq.unwrap_or_default() - first_seq.unwrap_or_default(),
                    out,
                );
            }
            event.kind.encode_fields(out)?;
        }
        Ok(())
    }
}

fn put_position(position: Option<PositionId>, out: &mut Vec<u8>) {
    put_var(position.map_or(0, |id| u64::from(id) + 1), out);
}

/// Default provenance builder with lookahead bounded by two candidate rounds.
#[derive(Default)]
pub struct DefaultBuilder {
    pending: VecDeque<PlaceEvent>,
    runs: Vec<OriginRun>,
    elements: u64,
    assigned: u64,
    repeating: bool,
}

impl DefaultBuilder {
    pub fn push(&mut self, event: PlaceEvent) -> Result<()> {
        if event.elements == 0 {
            return Ok(());
        }
        if let OriginKind::Flatten { first, .. } = event.kind {
            first.checked_add(event.elements).ok_or(RecordError::Limit)?;
        }
        self.elements = self.elements.checked_add(event.elements).ok_or(RecordError::Limit)?;
        self.pending.push_back(event);
        if self.pending.len() >= MAX_ROUND_ITEMS * 2 {
            self.assign();
        }
        Ok(())
    }

    fn assign(&mut self) {
        if self.repeating
            && let Some(last) = self.runs.last_mut()
            && self.pending.len() >= last.items.len()
            && last.matches_round(&self.pending)
        {
            self.pending.drain(..last.items.len());
            last.rounds += 1;
            self.assigned = last.end();
            return;
        }
        self.repeating = false;
        for width in 1..=MAX_ROUND_ITEMS.min(self.pending.len() / 2) {
            if let Some(stride) = repeat_start(&self.pending, width) {
                let mut run = self.new_run(stride);
                for event in self.pending.drain(..width) {
                    run.add(event);
                }
                self.pending.drain(..width);
                run.rounds = 2;
                self.assigned = run.end();
                self.repeating = true;
                self.runs.push(run);
                return;
            }
        }
        if let Some(event) = self.pending.pop_front() {
            let extend = self.runs.last().is_some_and(|last| {
                let first = &last.items[0].event;
                last.rounds == 1
                    && same_kind(first, &event)
                    && sequence_delta(first, &event).is_some()
            });
            let mut run = if extend {
                self.runs.pop().unwrap_or_else(|| self.new_run(0))
            } else {
                self.new_run(0)
            };
            run.add(event);
            self.assigned = run.end();
            self.runs.push(run);
        }
    }

    fn new_run(&self, stride: u64) -> OriginRun {
        OriginRun {
            first_element: self.assigned,
            rounds: 1,
            place_seq_stride: stride,
            round_elements: 0,
            items: Vec::new(),
        }
    }

    pub fn finish(mut self, mut negatives: Vec<NegativeCut>) -> Result<DefaultProvenance> {
        while !self.pending.is_empty() {
            self.assign();
        }
        if negatives.iter().any(|cut| cut.elements.is_empty() || cut.elements.end > self.elements) {
            return Err(RecordError::Format("negative cut outside the element range"));
        }
        negatives.sort_unstable_by_key(|cut| (cut.elements.start, cut.elements.end, cut.source));
        negatives.dedup();
        let mut bound = 0;
        let mut max_end = crate::wire::vector(negatives.len())?;
        for cut in &negatives {
            bound = bound.max(cut.elements.end);
            max_end.push(bound);
        }
        Ok(DefaultProvenance { runs: self.runs, elements: self.elements, negatives, max_end })
    }
}

fn sequence_delta(first: &PlaceEvent, second: &PlaceEvent) -> Option<u64> {
    match (first.origin.place_seq, second.origin.place_seq) {
        (Some(a), Some(b)) => b.checked_sub(a),
        (None, None) => Some(0),
        _ => None,
    }
}

fn same_kind(a: &PlaceEvent, b: &PlaceEvent) -> bool {
    a.kind.tag() == b.kind.tag()
}

fn same_item(a: &PlaceEvent, b: &PlaceEvent) -> bool {
    a.kind == b.kind
        && a.origin.position == b.origin.position
        && a.origin.stack == b.origin.stack
        && a.elements == b.elements
}

fn shifted(seq: Option<u64>, rounds: u64, stride: u64) -> Option<Option<u64>> {
    match seq {
        Some(seq) => seq.checked_add(rounds.checked_mul(stride)?).map(Some),
        None => Some(None),
    }
}

fn repeat_start(events: &VecDeque<PlaceEvent>, width: usize) -> Option<u64> {
    let first = &events[0];
    let stride = sequence_delta(first, &events[width])?;
    for i in 0..width {
        let a = &events[i];
        let b = &events[i + width];
        sequence_delta(first, a)?;
        if !same_kind(first, a)
            || !same_item(a, b)
            || shifted(a.origin.place_seq, 1, stride)? != b.origin.place_seq
        {
            return None;
        }
    }
    Some(stride)
}

/// The source for one contributed element interval.
pub struct ElementOrigins<'a> {
    pub elements: Range<u64>,
    pub origin: Origin,
    pub kind: &'a OriginKind,
}

/// Matching element intervals. The first interval repeats `rounds` times at `element_stride`.
pub struct SourceHit {
    pub first: Range<u64>,
    pub rounds: u64,
    pub element_stride: u64,
}

pub struct DefaultProvenance {
    runs: Vec<OriginRun>,
    elements: u64,
    negatives: Vec<NegativeCut>,
    max_end: Vec<u64>,
}

impl DefaultProvenance {
    pub fn runs(&self) -> &[OriginRun] {
        &self.runs
    }

    pub fn negatives(&self) -> &[NegativeCut] {
        &self.negatives
    }

    pub fn origins(&self, element: u64) -> Option<ElementOrigins<'_>> {
        if element >= self.elements {
            return None;
        }
        let i = self.runs.partition_point(|run| run.first_element <= element);
        self.runs.get(i.checked_sub(1)?)?.lookup(element)
    }

    /// Visit each contributing interval intersecting the requested element range once.
    pub fn origins_in(&self, elements: Range<u64>) -> impl Iterator<Item = ElementOrigins<'_>> {
        let mut next = elements.start;
        let end = self.elements.min(elements.end);
        std::iter::from_fn(move || {
            if next >= end {
                return None;
            }
            let origin = self.origins(next)?;
            next = origin.elements.end;
            Some(origin)
        })
    }

    pub fn negative_for(&self, element: u64) -> impl Iterator<Item = &NegativeCut> {
        let end = self.negatives.partition_point(|cut| cut.elements.start <= element);
        let first = self.max_end.partition_point(|&end| end <= element);
        self.negatives[first..end.max(first)]
            .iter()
            .filter(move |cut| cut.elements.contains(&element))
    }

    pub fn matching<'a>(
        &'a self,
        positions: &'a std::collections::BTreeSet<PositionId>,
    ) -> impl Iterator<Item = SourceHit> + 'a {
        let positive = self.runs.iter().flat_map(move |run| {
            run.items.iter().filter_map(move |item| {
                let matches = item.event.origin.position.is_some_and(|id| positions.contains(&id))
                    || matches!(&item.event.kind, OriginKind::RenderPin { placement: Some(id) } if positions.contains(id));
                matches.then(|| {
                    let first = run.first_element + item.offset;
                    SourceHit { first: first..first + item.event.elements, rounds: run.rounds, element_stride: run.round_elements }
                })
            })
        });
        let cuts = self.negatives.iter().filter_map(move |cut| {
            cut.source.position.filter(|id| positions.contains(id)).map(|_| SourceHit {
                first: cut.elements.clone(),
                rounds: 1,
                element_stride: 0,
            })
        });
        positive.chain(cuts)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        put_var(size(self.runs.len())?, &mut out);
        for run in &self.runs {
            run.encode(&mut out)?;
        }
        if !self.negatives.is_empty() {
            put_var(size(self.negatives.len())?, &mut out);
            for cut in &self.negatives {
                put_var(cut.elements.start, &mut out);
                put_var(cut.elements.end - cut.elements.start, &mut out);
                put_position(cut.source.position, &mut out);
                put_var(u64::from(cut.source.stack), &mut out);
                if let Some(seq) = cut.source.place_seq {
                    out.push(1);
                    put_var(seq, &mut out);
                } else {
                    out.push(0);
                }
            }
        }
        Ok(out)
    }

    pub fn hash(&self) -> Result<Hash> {
        Ok(Hash::of(&self.encode()?))
    }
}

/// Parent placements followed back to the original element. An unavailable block can be loaded
/// separately and the query retried.
pub struct FlattenTrace<'a> {
    pub steps: Vec<(NodeId, ElementOrigins<'a>)>,
    pub unavailable: Option<NodeId>,
}

pub fn follow_flatten<'a>(
    mut node: NodeId,
    mut element: u64,
    mut source: impl FnMut(NodeId) -> Option<&'a DefaultProvenance>,
) -> Result<FlattenTrace<'a>> {
    let mut steps = Vec::new();
    let mut visited = std::collections::BTreeSet::new();
    loop {
        if !visited.insert(node) {
            return Err(RecordError::Format("cycle in flattened provenance"));
        }
        let Some(block) = source(node) else {
            return Ok(FlattenTrace { steps, unavailable: Some(node) });
        };
        let Some(hit) = block.origins(element) else {
            return Ok(FlattenTrace { steps, unavailable: None });
        };
        let next = match hit.kind {
            OriginKind::Flatten { child, first } => {
                Some((*child, first + (element - hit.elements.start)))
            }
            _ => None,
        };
        steps.push((node, hit));
        match next {
            Some((child, ordinal)) => (node, element) = (child, ordinal),
            None => return Ok(FlattenTrace { steps, unavailable: None }),
        }
    }
}
