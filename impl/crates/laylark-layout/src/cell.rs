use crate::{
    Anchor, Budget, Charge, Instance, InstanceRef, PlacementId, Pose, ReadContext, Reference,
    VirtualFlattenInstance, VirtualFlattenSpan, VirtualFlattenSpecial,
    instance::{expected_orient_angle, plain_ref_to_instance, union_box},
    reserve,
    virtual_flatten::{
        DonorFlatInstance, DonorFlatSpecial, DonorMeta, map_dbu_box_i64, offset_to_dbu,
        transform_box, transform_dbu_bounds, transform_extent, union_extent,
    },
};
use laylark_geom::{Orient, PathClass, Polygon, RecordFields, XyKind};
use laylark_num::Num;
pub(crate) mod external;
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::{Arc, OnceLock};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use laylark_diag::{Diagnostic, Loc, OtherCode, Value, codes};
use laylark_geom::{Box2, GeomContext, Point, Region, cross};
use laylark_record::{CompactElement, ElementData, Hash, RecordError, Segment};

use crate::{
    Grid, Layer, LayerKind, LayoutError, Pin, Result, Shape, grid::CheckedBox, output::Elements,
    pending::PendingStore,
};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct DefinitionRoot(pub String);

impl DefinitionRoot {
    pub fn workspace() -> Self {
        Self("workspace".into())
    }
}

/// Lexical identity, independent of the call site, receiver and output name (11.5.1).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct CellSource {
    pub root: DefinitionRoot,
    /// Canonical path relative to the definition root, without a host root index.
    pub module: String,
    /// Top-level function or DefClass.Method.
    pub definition: String,
}

#[derive(Clone, Debug)]
pub struct CellInfo {
    pub name: String,
    pub cell_source: Option<Arc<CellSource>>,
    pub check_flatten: bool,
}

impl CellInfo {
    /// Run at output-name checking time for *all* calls, including trials (11.2).
    pub fn validate_name(&self) -> Result<()> {
        if self.cell_source.is_none() {
            return Ok(());
        }
        if !(1..=32).contains(&self.name.len())
            || !self.name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(Diagnostic::error(codes::E11_3, "invalid generated structure name")
                .with_extra("name", self.name.clone())
                .into());
        }
        Ok(())
    }
}

/// Inclusive per-cell limits. W15 budgets geometry independently via GeomContext.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub placements: u64,
    pub elements: u64,
    pub points: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self { placements: u64::MAX, elements: u64::MAX, points: u64::MAX }
    }
}

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub struct Usage {
    pub placements: u64,
    pub elements: u64,
    /// Physical XY pairs, including boundary closure.
    pub points: u64,
}

/// Keep the original kind for flattening. A rectangular BOUNDARY alone
/// cannot distinguish an uncut box from a polygon or a region (9.4.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum EventKind {
    Box,
    Polygon,
    Region,
    Text,
    Pin,
    Path,
    Record,
    Reference,
    Flatten,
}

/// Donor-local identity. W15 binds the flatten call to a logical occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyOrigin {
    pub source: PlacementId,
    pub physical_ordinal: Option<u64>,
}

/// All intersecting negatives in dynamic order. W15 joins IDs to its source stacks.
#[derive(Clone, Debug)]
pub struct Cut {
    pub negatives: Vec<PlacementId>,
    pub detail: CutDetail,
}

#[derive(Clone, Debug)]
pub enum CutDetail {
    LabelDeleted { text: Arc<[u8]>, position: Point },
    Area { before: Box2, surviving_area: Num, fully_cut: bool },
}

/// One dynamic place call, even if it emits no physical elements.
#[derive(Clone, Debug)]
pub struct Event {
    pub place_seq: u64,
    pub kind: EventKind,
    /// Only geometry placements carry a layer.
    pub layer: Option<Layer>,
    pub net: Option<String>,
    /// Sequence of the enclosing pin registration, including on that registration.
    pub pin_seq: Option<u64>,
    /// Pin name and zero-based index in the same-name tuple, on registration only.
    pub access: Option<(String, u64)>,
    pub physical: Range<u64>,
    pub special: Option<Box<Shape>>,
    pub cut: bool,
    pub(crate) is_pin_label: bool,
    pub cut_info: Option<Box<Cut>>,
    /// Absolute opener offset in the imported snapshot.
    pub source_offset: Option<u64>,
    /// Original unsigned layer pair retained by a logical special-layer import.
    pub source_layer: Option<(u16, u16)>,
    pub instance: Option<Box<Instance>>,
    pub donor: Option<CopyOrigin>,
    pub flatten_copy: Option<u64>,
    pub copies: Vec<Event>,
    /// Index into `FrozenCell::virtual_flattens()` when this flatten event uses virtual expansion.
    pub virtual_span: Option<usize>,
    pub fields: RecordFields,
}

impl Event {
    pub fn warning_code(&self) -> Option<&'static str> {
        match &self.cut_info.as_ref()?.detail {
            CutDetail::LabelDeleted { .. } => Some("warning:label-deleted"),
            CutDetail::Area { .. } if self.pin_seq.is_some() => Some("warning:pin-render-cut"),
            _ => None,
        }
    }
    pub fn id(&self) -> PlacementId {
        PlacementId { place_seq: self.place_seq, flatten_copy: self.flatten_copy, member: None }
    }
    pub(crate) fn new(place_seq: u64, kind: EventKind, pin_seq: Option<u64>) -> Self {
        Self {
            place_seq,
            kind,
            pin_seq,
            layer: None,
            net: None,
            access: None,
            physical: 0..0,
            special: None,
            cut: false,
            is_pin_label: false,
            cut_info: None,
            source_offset: None,
            source_layer: None,
            instance: None,
            donor: None,
            flatten_copy: None,
            copies: Vec::new(),
            virtual_span: None,
            fields: RecordFields::default(),
        }
    }
}

/// Compact event representation inside a sealed `FrozenCell`.
/// Plain boxes, ordinary pin registrations/renders, and ordinary orthogonal SREFs
/// stay inline in compact runs instead of retaining ~304 B `Box<Event>` / ~240 B `Box<Instance>`
/// allocations in RAM.
pub enum EventRun {
    /// Contiguous run of plain uncut ordinary-layer boxes on a single layer (`plain_layers[layer_idx]`).
    PlainBoxes { first_seq: u64, first_phys: u64, count: u64, layer_idx: u32 },
    /// Contiguous run of plain uncut ordinary-layer boxes across alternating layers (2 B/box).
    PlainBoxMixed { first_seq: u64, first_phys: u64, layers: Box<[u16]> },
    /// Contiguous run of ordinary physical elements inside an external GDS structure.
    ExternalSpan { first_seq: u64, first_phys: u64, count: u64 },
    /// Compact pin registration event (0 physical elements); name lives in `FrozenPins`.
    PinReg { place_seq: u64, phys: u64, group_idx: u32, pin_idx: u32 },
    /// Compact pin-rendered uncut box or plain text on an ordinary layer (`pin_seq = place_seq - pin_delta`).
    PinRender { place_seq: u64, phys: u64, pin_delta: u32, layer_idx: u32, is_text: bool },
    /// Compact ordinary orthogonal unit-scale SREF with default fields and no correspondence.
    PlainRef {
        place_seq: u32,
        phys: u32,
        target: Arc<FrozenCell>,
        occurrence_plus_one: Option<NonZeroU64>,
        origin_dbu: [i32; 2],
        orient: Orient,
        angle_from_orient: bool,
    },
    /// Full event record for non-compact references, flattens, cuts, nets, non-box shapes,
    /// special/negative layers, or fielded shapes.
    Full(Box<Event>),
}

impl std::fmt::Debug for EventRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PlainBoxes { first_seq, first_phys, count, layer_idx } => f
                .debug_struct("PlainBoxes")
                .field("first_seq", first_seq)
                .field("first_phys", first_phys)
                .field("count", count)
                .field("layer_idx", layer_idx)
                .finish(),
            Self::PlainBoxMixed { first_seq, first_phys, layers } => f
                .debug_struct("PlainBoxMixed")
                .field("first_seq", first_seq)
                .field("first_phys", first_phys)
                .field("layers", layers)
                .finish(),
            Self::ExternalSpan { first_seq, first_phys, count } => f
                .debug_struct("ExternalSpan")
                .field("first_seq", first_seq)
                .field("first_phys", first_phys)
                .field("count", count)
                .finish(),
            Self::PinReg { place_seq, phys, group_idx, pin_idx } => f
                .debug_struct("PinReg")
                .field("place_seq", place_seq)
                .field("phys", phys)
                .field("group_idx", group_idx)
                .field("pin_idx", pin_idx)
                .finish(),
            Self::PinRender { place_seq, phys, pin_delta, layer_idx, is_text } => f
                .debug_struct("PinRender")
                .field("place_seq", place_seq)
                .field("phys", phys)
                .field("pin_delta", pin_delta)
                .field("layer_idx", layer_idx)
                .field("is_text", is_text)
                .finish(),
            Self::PlainRef {
                place_seq,
                phys,
                target,
                occurrence_plus_one,
                origin_dbu,
                orient,
                angle_from_orient,
            } => f
                .debug_struct("PlainRef")
                .field("place_seq", place_seq)
                .field("phys", phys)
                .field("target", &target.info().name)
                .field("occurrence", &occurrence_plus_one.map(|v| v.get() - 1))
                .field("origin_dbu", origin_dbu)
                .field("orient", orient)
                .field("angle_from_orient", angle_from_orient)
                .finish(),
            Self::Full(e) => f.debug_tuple("Full").field(e).finish(),
        }
    }
}

impl EventRun {
    pub fn plain_span(&self) -> Option<(u64, u64, u64)> {
        match self {
            Self::PlainBoxes { first_seq, first_phys, count, .. }
            | Self::ExternalSpan { first_seq, first_phys, count } => {
                Some((*first_seq, *first_phys, *count))
            }
            Self::PlainBoxMixed { first_seq, first_phys, layers } => {
                Some((*first_seq, *first_phys, layers.len() as u64))
            }
            Self::PinReg { .. }
            | Self::PinRender { .. }
            | Self::PlainRef { .. }
            | Self::Full(_) => None,
        }
    }

    pub fn as_full(&self) -> Option<&Event> {
        match self {
            Self::Full(e) => Some(e),
            _ => None,
        }
    }

    pub fn seq_end(&self) -> u64 {
        match self {
            Self::PlainBoxes { first_seq, count, .. }
            | Self::ExternalSpan { first_seq, count, .. } => first_seq + count,
            Self::PlainBoxMixed { first_seq, layers, .. } => first_seq + layers.len() as u64,
            Self::PinReg { place_seq, .. } | Self::PinRender { place_seq, .. } => place_seq + 1,
            Self::PlainRef { place_seq, .. } => u64::from(*place_seq) + 1,
            Self::Full(e) => e.place_seq + 1,
        }
    }

    pub fn phys_end(&self) -> u64 {
        match self {
            Self::PlainBoxes { first_phys, count, .. }
            | Self::ExternalSpan { first_phys, count, .. } => first_phys + count,
            Self::PlainBoxMixed { first_phys, layers, .. } => first_phys + layers.len() as u64,
            Self::PinReg { phys, .. } => *phys,
            Self::PinRender { phys, .. } => phys + 1,
            Self::PlainRef { phys, .. } => u64::from(*phys) + 1,
            Self::Full(e) => e.physical.end,
        }
    }

    pub(crate) fn plain_layer_idx(&self, offset: usize) -> Option<u32> {
        match self {
            Self::PlainBoxes { layer_idx, .. } => Some(*layer_idx),
            Self::PlainBoxMixed { layers, .. } => layers.get(offset).map(|&i| u32::from(i)),
            Self::ExternalSpan { .. }
            | Self::PinReg { .. }
            | Self::PinRender { .. }
            | Self::PlainRef { .. }
            | Self::Full(_) => None,
        }
    }
}

enum BuildRun {
    PlainBoxMixed { first_seq: u64, first_phys: u64, layers: Vec<u16> },
    Run(EventRun),
}

struct EventLogBuilder {
    plain_layers: Vec<Layer>,
    runs: Vec<BuildRun>,
    total_events: u64,
}

impl EventLogBuilder {
    fn new(plain_layers: Vec<Layer>) -> Self {
        Self { plain_layers, runs: Vec::new(), total_events: 0 }
    }

    fn intern_plain_layer(&mut self, layer: &Layer) -> Result<u32> {
        if let Some(last) = self.plain_layers.last()
            && last == layer
        {
            return u32::try_from(self.plain_layers.len() - 1)
                .map_err(|_| crate::budget::capacity());
        }
        if let Some(pos) = self.plain_layers.iter().position(|l| l == layer) {
            return u32::try_from(pos).map_err(|_| crate::budget::capacity());
        }
        let idx = u32::try_from(self.plain_layers.len()).map_err(|_| crate::budget::capacity())?;
        reserve(&mut self.plain_layers, 1)?;
        self.plain_layers.push(layer.clone());
        Ok(idx)
    }

    fn push_full(&mut self, event: Event) -> Result<()> {
        reserve(&mut self.runs, 1)?;
        self.runs.push(BuildRun::Run(EventRun::Full(Box::new(event))));
        self.total_events += 1;
        Ok(())
    }

    fn push_sealed_event(
        &mut self,
        grid: &Grid,
        pins: Option<&FrozenPins>,
        mut event: Event,
    ) -> Result<()> {
        if event.kind == EventKind::Pin
            && event.layer.is_none()
            && event.net.is_none()
            && event.pin_seq == Some(event.place_seq)
            && event.physical.start == event.physical.end
            && event.special.is_none()
            && !event.cut
            && !event.is_pin_label
            && event.cut_info.is_none()
            && event.source_offset.is_none()
            && event.source_layer.is_none()
            && event.instance.is_none()
            && event.donor.is_none()
            && event.flatten_copy.is_none()
            && event.copies.is_empty()
            && event.virtual_span.is_none()
            && event.fields == RecordFields::default()
            && let Some((ref name, pin_idx)) = event.access
            && let Ok(pin_idx) = u32::try_from(pin_idx)
            && let Some(group_idx) = pins.and_then(|p| p.group_index(name))
        {
            reserve(&mut self.runs, 1)?;
            self.runs.push(BuildRun::Run(EventRun::PinReg {
                place_seq: event.place_seq,
                phys: event.physical.start,
                group_idx,
                pin_idx,
            }));
            self.total_events += 1;
            return Ok(());
        }
        if matches!(event.kind, EventKind::Box | EventKind::Text)
            && let Some(layer) = &event.layer
            && layer.kind() == LayerKind::Ordinary
            && let Some(pseq) = event.pin_seq
            && event.place_seq >= pseq
            && let Ok(pin_delta) = u32::try_from(event.place_seq - pseq)
            && event.physical.end == event.physical.start + 1
            && event.net.is_none()
            && event.access.is_none()
            && event.special.is_none()
            && !event.cut
            && event.is_pin_label == (event.kind == EventKind::Text)
            && event.cut_info.is_none()
            && event.source_offset.is_none()
            && event.source_layer.is_none()
            && event.instance.is_none()
            && event.donor.is_none()
            && event.flatten_copy.is_none()
            && event.copies.is_empty()
            && event.virtual_span.is_none()
            && event.fields == RecordFields::default()
        {
            let layer_idx = self.intern_plain_layer(layer)?;
            reserve(&mut self.runs, 1)?;
            self.runs.push(BuildRun::Run(EventRun::PinRender {
                place_seq: event.place_seq,
                phys: event.physical.start,
                pin_delta,
                layer_idx,
                is_text: event.kind == EventKind::Text,
            }));
            self.total_events += 1;
            return Ok(());
        }
        if event.kind == EventKind::Reference
            && event.layer.is_none()
            && event.net.is_none()
            && event.pin_seq.is_none()
            && event.access.is_none()
            && event.physical.end == event.physical.start + 1
            && let (Ok(place_seq), Ok(phys)) =
                (u32::try_from(event.place_seq), u32::try_from(event.physical.start))
            && event.special.is_none()
            && !event.cut
            && !event.is_pin_label
            && event.cut_info.is_none()
            && event.source_offset.is_none()
            && event.source_layer.is_none()
            && event.donor.is_none()
            && event.flatten_copy.is_none()
            && event.copies.is_empty()
            && event.virtual_span.is_none()
            && event.fields == RecordFields::default()
            && let Some(inst) = event.instance.as_deref()
            && inst.id
                == (PlacementId { place_seq: event.place_seq, flatten_copy: None, member: None })
            && inst.spec.array.is_none()
            && inst.spec.fields == RecordFields::default()
            && inst.spec.correspondence.is_none()
            && let Some(occurrence_plus_one) = match inst.spec.occurrence {
                None => Some(None),
                Some(v) => v.checked_add(1).and_then(NonZeroU64::new).map(Some),
            }
            && !inst.spec.pose.abs_mag
            && !inst.spec.pose.abs_angle
            && inst.spec.pose.mag.is_none()
            && let Some(orient) = inst.spec.pose.orient()
            && inst.spec.pose.reflect == orient.mirrored()
            && {
                let exp = expected_orient_angle(orient);
                inst.spec.pose.angle.is_some() == exp.is_some()
                    && inst.spec.pose.angle.as_ref().and_then(Num::to_i64) == exp
            }
            && let Ok(origin_dbu) = grid.xy(&inst.spec.pose.origin)
        {
            let angle_from_orient = inst.spec.pose.angle_from_orient;
            let inst = event.instance.take().expect("checked instance");
            reserve(&mut self.runs, 1)?;
            self.runs.push(BuildRun::Run(EventRun::PlainRef {
                place_seq,
                phys,
                target: inst.target,
                occurrence_plus_one,
                origin_dbu,
                orient,
                angle_from_orient,
            }));
            self.total_events += 1;
            return Ok(());
        }
        self.push_full(event)
    }

    fn push_plain_box(&mut self, seq: u64, phys: u64, layer_idx: u32) -> Result<()> {
        match self.runs.last_mut() {
            Some(BuildRun::Run(EventRun::PlainBoxes {
                first_seq,
                first_phys,
                count,
                layer_idx: prev,
            })) if *first_seq + *count == seq && *first_phys + *count == phys => {
                if *prev == layer_idx {
                    *count += 1;
                    self.total_events += 1;
                    return Ok(());
                }
                if *count == 1
                    && let (Ok(a), Ok(b)) = (u16::try_from(*prev), u16::try_from(layer_idx))
                {
                    let fs = *first_seq;
                    let fp = *first_phys;
                    let mut layers = Vec::new();
                    reserve(&mut layers, 2)?;
                    layers.push(a);
                    layers.push(b);
                    *self.runs.last_mut().expect("last run") =
                        BuildRun::PlainBoxMixed { first_seq: fs, first_phys: fp, layers };
                    self.total_events += 1;
                    return Ok(());
                }
            }
            Some(BuildRun::PlainBoxMixed { first_seq, first_phys, layers })
                if *first_seq + layers.len() as u64 == seq
                    && *first_phys + layers.len() as u64 == phys =>
            {
                if let Ok(idx16) = u16::try_from(layer_idx) {
                    reserve(layers, 1)?;
                    layers.push(idx16);
                    self.total_events += 1;
                    return Ok(());
                }
            }
            _ => {}
        }
        reserve(&mut self.runs, 1)?;
        self.runs.push(BuildRun::Run(EventRun::PlainBoxes {
            first_seq: seq,
            first_phys: phys,
            count: 1,
            layer_idx,
        }));
        self.total_events += 1;
        Ok(())
    }

    fn len(&self) -> u64 {
        self.total_events
    }

    fn finish(self) -> EventLog {
        let mut runs = Vec::with_capacity(self.runs.len());
        for r in self.runs {
            runs.push(match r {
                BuildRun::PlainBoxMixed { first_seq, first_phys, layers } => {
                    EventRun::PlainBoxMixed {
                        first_seq,
                        first_phys,
                        layers: layers.into_boxed_slice(),
                    }
                }
                BuildRun::Run(run) => run,
            });
        }
        EventLog {
            plain_layers: self.plain_layers.into_boxed_slice(),
            runs: runs.into_boxed_slice(),
            total_events: self.total_events,
            materialized: OnceLock::new(),
        }
    }
}

pub(crate) struct EventLog {
    plain_layers: Box<[Layer]>,
    runs: Box<[EventRun]>,
    total_events: u64,
    materialized: OnceLock<Box<Vec<Event>>>,
}

impl EventLog {
    pub(crate) fn from_runs(runs: Vec<EventRun>, total_events: u64) -> Self {
        Self {
            plain_layers: Box::new([]),
            runs: runs.into_boxed_slice(),
            total_events,
            materialized: OnceLock::new(),
        }
    }

    fn expand(&self, grid: &Grid, pins: Option<&FrozenPins>) -> Vec<Event> {
        let mut out = Vec::with_capacity(usize::try_from(self.total_events).unwrap_or(0));
        for run in &self.runs {
            match run {
                EventRun::PlainBoxes { first_seq, first_phys, count, layer_idx } => {
                    let layer = self.plain_layers[*layer_idx as usize].clone();
                    for k in 0..*count {
                        let mut e = Event::new(*first_seq + k, EventKind::Box, None);
                        e.layer = Some(layer.clone());
                        e.physical = (*first_phys + k)..(*first_phys + k + 1);
                        out.push(e);
                    }
                }
                EventRun::PlainBoxMixed { first_seq, first_phys, layers } => {
                    for (k, &li) in layers.iter().enumerate() {
                        let k = k as u64;
                        let mut e = Event::new(*first_seq + k, EventKind::Box, None);
                        e.layer = Some(self.plain_layers[usize::from(li)].clone());
                        e.physical = (*first_phys + k)..(*first_phys + k + 1);
                        out.push(e);
                    }
                }
                EventRun::ExternalSpan { first_seq, first_phys, count } => {
                    for k in 0..*count {
                        let mut e = Event::new(*first_seq + k, EventKind::Record, None);
                        e.physical = (*first_phys + k)..(*first_phys + k + 1);
                        out.push(e);
                    }
                }
                EventRun::PinReg { place_seq, phys, group_idx, pin_idx } => {
                    let mut e = Event::new(*place_seq, EventKind::Pin, Some(*place_seq));
                    let name = pins.expect("pin reg requires FrozenPins").group_name(*group_idx);
                    e.access = Some((name.to_owned(), u64::from(*pin_idx)));
                    e.physical = *phys..*phys;
                    out.push(e);
                }
                EventRun::PinRender { place_seq, phys, pin_delta, layer_idx, is_text } => {
                    let kind = if *is_text { EventKind::Text } else { EventKind::Box };
                    let pin_seq = *place_seq - u64::from(*pin_delta);
                    let mut e = Event::new(*place_seq, kind, Some(pin_seq));
                    e.layer = Some(self.plain_layers[*layer_idx as usize].clone());
                    e.physical = *phys..(*phys + 1);
                    e.is_pin_label = *is_text;
                    out.push(e);
                }
                EventRun::PlainRef {
                    place_seq,
                    phys,
                    target,
                    occurrence_plus_one,
                    origin_dbu,
                    orient,
                    angle_from_orient,
                } => {
                    let seq = u64::from(*place_seq);
                    let p = u64::from(*phys);
                    let mut e = Event::new(seq, EventKind::Reference, None);
                    e.physical = p..(p + 1);
                    e.instance = Some(Box::new(plain_ref_to_instance(
                        grid,
                        *place_seq,
                        target,
                        *occurrence_plus_one,
                        *origin_dbu,
                        *orient,
                        *angle_from_orient,
                    )));
                    out.push(e);
                }
                EventRun::Full(e) => out.push((**e).clone()),
            }
        }
        out
    }

    fn events_slice(&self, grid: &Grid, pins: Option<&FrozenPins>) -> &[Event] {
        self.materialized.get_or_init(|| Box::new(self.expand(grid, pins)))
    }

    fn event_at_seq(&self, place_seq: u64) -> Option<&Event> {
        let idx = self.runs.partition_point(|r| r.seq_end() <= place_seq);
        match self.runs.get(idx)? {
            EventRun::Full(e) if e.place_seq == place_seq => Some(e),
            _ => None,
        }
    }
}

pub(crate) enum PendingEntry {
    /// Compact 24-byte entry for plain ordinary-layer boxes (no net, no pin_seq, default fields).
    PlainBox { layer_idx: u32, coords: [i32; 4] },
    /// Full entry for references, flattens, pins, polygons, paths, texts, nets, special/negative layers, or fielded shapes.
    Full(Box<Pending>),
}

pub(crate) struct PendingVirtualFlatten {
    pub(crate) donor: Arc<FrozenCell>,
    pub(crate) pose: Pose,
    pub(crate) orient: Orient,
    pub(crate) offset_dbu: [i64; 2],
    pub(crate) instances: Vec<VirtualFlattenInstance>,
    pub(crate) specials: Vec<VirtualFlattenSpecial>,
}

pub(crate) struct Pending {
    pub(crate) copies: Vec<Pending>,
    pub(crate) virtual_flatten: Option<PendingVirtualFlatten>,
    pub(crate) event: Event,
    pub(crate) shape: Option<Shape>,
    pub(crate) area: Option<Region>,
    pub(crate) checked_box: Option<CheckedBox>,
}

#[derive(Default)]
struct Pins {
    names: Vec<String>,
    by_name: BTreeMap<String, Vec<Pin>>,
}

struct FrozenPins {
    /// Non-empty pin groups in first-registration order; all pins in a group share `group[0].name()`.
    groups: Box<[Box<[Pin]>]>,
    /// Indices into `groups` sorted lexicographically by name, populated only when `groups.len() > 8`.
    by_name_sorted: Option<Box<[u32]>>,
    /// Lazily computed sorted GDS ordinals of pin-rendered labels.
    pin_label_ordinals: OnceLock<Box<Vec<u64>>>,
}

impl FrozenPins {
    fn from_builder(mut pins: Pins) -> Option<Box<Self>> {
        if pins.names.is_empty() {
            return None;
        }
        let mut groups = Vec::with_capacity(pins.names.len());
        for name in pins.names {
            let entries = pins.by_name.remove(&name).expect("registered pin group");
            debug_assert!(!entries.is_empty());
            groups.push(entries.into_boxed_slice());
        }
        let groups = groups.into_boxed_slice();
        let by_name_sorted = if groups.len() > 8 {
            let mut order: Vec<u32> = (0..groups.len()).map(|i| i as u32).collect();
            order.sort_unstable_by(|&a, &b| {
                groups[a as usize][0].name().cmp(groups[b as usize][0].name())
            });
            Some(order.into_boxed_slice())
        } else {
            None
        };
        Some(Box::new(Self { groups, by_name_sorted, pin_label_ordinals: OnceLock::new() }))
    }

    fn group_index(&self, name: &str) -> Option<u32> {
        if let Some(sorted) = &self.by_name_sorted {
            sorted
                .binary_search_by(|&idx| self.groups[idx as usize][0].name().cmp(name))
                .ok()
                .map(|pos| sorted[pos])
        } else {
            self.groups.iter().position(|g| g[0].name() == name).and_then(|i| u32::try_from(i).ok())
        }
    }

    fn group_name(&self, group_idx: u32) -> &str {
        self.groups[group_idx as usize][0].name()
    }

    fn get(&self, name: &str) -> Option<&[Pin]> {
        let idx = self.group_index(name)?;
        Some(&self.groups[idx as usize])
    }

    fn total_pins(&self) -> usize {
        self.groups.iter().map(|g| g.len()).sum()
    }
}

/// Declaration values are normalized by W15. Repetitions are significant.
#[derive(Default)]
pub(crate) struct Interface {
    pub(crate) anchors: Vec<(String, Anchor)>,
    pub(crate) obstructions: Vec<(Layer, Region)>,
    pub(crate) marks: Vec<Arc<[u8]>>,
    pub(crate) scoped: Vec<(PlacementId, Arc<[u8]>)>,
    pub(crate) site: Option<Loc>,
    pub(crate) strclass: Option<u16>,
    pub(crate) external: Option<external::ExternalIdentity>,
}

impl Interface {
    pub(crate) fn is_empty(&self) -> bool {
        self.anchors.is_empty()
            && self.obstructions.is_empty()
            && self.marks.is_empty()
            && self.scoped.is_empty()
            && self.site.is_none()
            && self.strclass.is_none()
            && self.external.is_none()
    }
}

/// Preserved unrounded implicit bbox when `set_bbox` or grid rounding differs from `FrozenCell`'s
/// final bbox (only allocated on the rare cells that declare `set_bbox` or off-grid implicit bounds).
pub(crate) struct ImplicitOverride {
    pub(crate) bbox: Option<Box2>,
    pub(crate) dbu_bbox: Option<[i64; 4]>,
    pub(crate) unavailable: bool,
}

#[derive(Default)]
pub(crate) struct ColdCell {
    pub(crate) interface: Interface,
    pub(crate) declarations: Vec<(Box2, Loc)>,
    pub(crate) virtual_flattens: Vec<VirtualFlattenSpan>,
    pub(crate) implicit_override: Option<ImplicitOverride>,
}

const FLAG_HAS_DBU_BBOX: u8 = 1 << 0;
const FLAG_UNAVAILABLE: u8 = 1 << 1;
const FLAG_HAS_DECLARED_BBOX: u8 = 1 << 2;

pub struct CellBuilder {
    budget: Budget,
    interface: Interface,
    assembly_token_plus_one: Option<NonZeroU32>,
    info: CellInfo,
    pub(crate) grid: Arc<Grid>,
    limits: Limits,
    pins: Pins,
    rendering: Option<u64>,
    declarations: Vec<(Box2, Loc)>,
    pub(crate) plain_layers: Vec<Layer>,
    pub(crate) pending: PendingStore,
}

impl CellBuilder {
    pub fn new(mut info: CellInfo, grid: impl Into<Arc<Grid>>, limits: Limits) -> Self {
        if info.cell_source.is_none() {
            info.check_flatten = false;
        }
        Self {
            budget: Budget::default(),
            interface: Interface::default(),
            assembly_token_plus_one: None,
            info,
            grid: grid.into(),
            limits,
            pins: Pins::default(),
            rendering: None,
            declarations: Vec::new(),
            plain_layers: Vec::new(),
            pending: PendingStore::new(),
        }
    }
    pub fn with_budget(
        info: CellInfo,
        grid: impl Into<Arc<Grid>>,
        limits: Limits,
        accept: impl FnMut(Charge) -> bool + Send + 'static,
    ) -> Result<Self> {
        Ok(Self { budget: Budget::new(accept)?, ..Self::new(info, grid, limits) })
    }
    /// Enable chunked disk spilling for plain-box pending blocks once resident
    /// plain-box RAM reaches `ram_threshold_bytes`.
    pub fn with_pending_spill(
        mut self,
        spill: laylark_record::spill::SpillConfig,
        ram_threshold_bytes: u64,
    ) -> Self {
        self.pending.configure_spill(spill, ram_threshold_bytes);
        self
    }
    pub fn at(mut self, site: Loc) -> Self {
        self.interface.site = Some(site);
        self.assembly_token_plus_one = None;
        self
    }
    /// Compact assembly site token (`assembly:{token}`) synthesized only on conflict diagnostics,
    /// avoiding per-cell `String` + `ColdCell` allocation on the normal path.
    pub fn at_assembly_token(mut self, token: u32) -> Self {
        if let Some(nz) = token.checked_add(1).and_then(NonZeroU32::new) {
            self.assembly_token_plus_one = Some(nz);
            self.interface.site = None;
        } else {
            self.assembly_token_plus_one = None;
            self.interface.site = Some(Loc::config(format!("assembly:{token}")));
        }
        self
    }
    pub fn external_class(mut self, class: u16) -> Result<Self> {
        if self.info.cell_source.is_some() {
            return Err(LayoutError::invalid(codes::E10_4, "STRCLASS requires external origin"));
        }
        self.interface.strclass = Some(class);
        Ok(self)
    }
    /// Bind a normalized waiver to this direct occurrence, including a member
    /// index when present. A stale handle cannot alias a reused sequence.
    pub fn annotate_placement(&mut self, handle: &Instance, value: Arc<[u8]>) -> Result<()> {
        let live = self
            .pending
            .get_full(handle.id().place_seq)
            .and_then(|item| item.event.instance.as_ref());
        if !live.is_some_and(|r| Arc::ptr_eq(&r.token, &handle.token)) {
            return Err(LayoutError::invalid(
                codes::E16_4,
                "expected a direct placement of the current generation",
            ));
        }
        self.budget.accept(Charge::Declaration)?;
        reserve(&mut self.interface.scoped, 1)?;
        self.interface.scoped.push((handle.id(), value));
        Ok(())
    }
    pub fn annotate(&mut self, canonical: Arc<[u8]>) -> Result<()> {
        self.budget.accept(Charge::Declaration)?;
        reserve(&mut self.interface.marks, 1)?;
        self.interface.marks.push(canonical);
        Ok(())
    }
    pub fn anchor(&mut self, ctx: &mut GeomContext, name: String, target: Anchor) -> Result<()> {
        if matches!(target, Anchor::Shape(Shape::Record(_)))
            || name.is_empty()
            || self.interface.anchors.iter().any(|(n, _)| *n == name)
            || matches!(&target,Anchor::Shape(Shape::Region(r)) if r.is_empty(ctx)?)
        {
            return Err(LayoutError::invalid(codes::E13_2, "invalid or duplicate anchor"));
        }
        self.budget.accept(Charge::Declaration)?;
        reserve(&mut self.interface.anchors, 1)?;
        self.interface.anchors.push((name, target));
        Ok(())
    }
    pub fn obstruction(
        &mut self,
        ctx: &mut GeomContext,
        layer: Layer,
        shape: &Shape,
    ) -> Result<()> {
        let invalid = || LayoutError::invalid(codes::E13_2, "invalid obstruction");
        if layer.kind() == LayerKind::Negative {
            return Err(invalid());
        }
        let area = shape.area(ctx)?.ok_or_else(invalid)?;
        if area.is_empty(ctx)? {
            return Err(invalid());
        }
        self.budget.accept(Charge::Declaration)?;
        reserve(&mut self.interface.obstructions, 1)?;
        self.interface.obstructions.push((layer, area));
        Ok(())
    }
    /// Restore all append-only state on failure. The caller discards any returned
    /// handles and provisional source events from an aborted operation.
    pub fn transaction<T, E>(
        &mut self,
        op: impl FnOnce(&mut Self) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let (cp, b, a, o, m, scoped, pl) = (
            self.pending.checkpoint(),
            self.declarations.len(),
            self.interface.anchors.len(),
            self.interface.obstructions.len(),
            self.interface.marks.len(),
            self.interface.scoped.len(),
            self.plain_layers.len(),
        );
        let result = op(self);
        if result.is_err() {
            let pins = &mut self.pins;
            self.pending.rollback(cp, &mut self.budget, |item| {
                if let Some((name, _)) = item.event.access {
                    let entries = pins.by_name.get_mut(&name).expect("registered access");
                    entries.pop();
                    if entries.is_empty() {
                        pins.by_name.remove(&name);
                        pins.names.pop();
                    }
                }
            });
            self.declarations.truncate(b);
            self.interface.anchors.truncate(a);
            self.interface.obstructions.truncate(o);
            self.interface.marks.truncate(m);
            self.interface.scoped.truncate(scoped);
            self.plain_layers.truncate(pl);
        }
        result
    }
    pub fn next_sequence(&self) -> u64 {
        self.pending.len() as u64
    }
    fn sequence(&mut self) -> Result<u64> {
        let seq = self.next_sequence();
        if seq >= self.limits.placements {
            return Err(LayoutError::limit("placements", self.limits.placements));
        }
        self.budget.accept(Charge::Placement)?;
        Ok(seq)
    }

    /// Register immediately and return the warning for W15's ordered stream (8.5.1).
    pub fn set_bbox(&mut self, b: Box2, loc: Loc) -> Result<Option<Diagnostic>> {
        if b.is_degenerate() {
            return Err(Diagnostic::error(codes::E13_2, "set_bbox requires a positive area")
                .at(loc)
                .into());
        }
        let value = |b: &Box2| {
            Value::List(
                [b.lower_left(), b.upper_right()]
                    .map(|p| Value::List(vec![(&p.x).into(), (&p.y).into()]))
                    .into(),
            )
        };
        let warning = self.declarations.last().map(|(prev, site)| {
            Diagnostic::warning(OtherCode::BBOX_REDEFINED, "structure bbox redefined")
                .at(loc.clone())
                .with_related(site.clone(), "previous declaration")
                .with_extra("previous_bbox", value(prev))
                .with_extra("new_bbox", value(&b))
        });
        self.budget.accept(Charge::Declaration)?;
        reserve(&mut self.declarations, 1)?;
        self.declarations.push((b, loc));
        Ok(warning)
    }

    /// Place an already transformed shape in local micrometres. Return its dynamic sequence.
    pub fn place(
        &mut self,
        ctx: &mut GeomContext,
        layer: Layer,
        shape: Shape,
        net: Option<String>,
    ) -> Result<u64> {
        self.place_with_fields(ctx, layer, shape, net, RecordFields::default())
    }

    fn intern_plain_layer(&mut self, layer: Layer) -> Result<u32> {
        if let Some(last) = self.plain_layers.last()
            && *last == layer
        {
            return u32::try_from(self.plain_layers.len() - 1)
                .map_err(|_| crate::budget::capacity());
        }
        if let Some(pos) = self.plain_layers.iter().position(|l| *l == layer) {
            return u32::try_from(pos).map_err(|_| crate::budget::capacity());
        }
        let idx = u32::try_from(self.plain_layers.len()).map_err(|_| crate::budget::capacity())?;
        reserve(&mut self.plain_layers, 1)?;
        self.plain_layers.push(layer);
        Ok(idx)
    }

    pub fn place_with_fields(
        &mut self,
        ctx: &mut GeomContext,
        layer: Layer,
        shape: Shape,
        net: Option<String>,
        fields: RecordFields,
    ) -> Result<u64> {
        let seq = self.sequence()?;
        if layer.kind() == LayerKind::Ordinary
            && net.is_none()
            && self.rendering.is_none()
            && fields == RecordFields::default()
            && let Shape::Box(b) = &shape
        {
            ctx.work(1)?;
            ctx.point(b.lower_left())?;
            ctx.point(b.upper_right())?;
            if !b.is_degenerate() {
                ctx.vertices(2)?;
            }
            let CheckedBox(coords) = self.grid.validate_box(b)?;
            let layer_idx = self.intern_plain_layer(layer)?;
            self.pending.push_plain_box(layer_idx, coords, &mut self.budget)?;
            return Ok(seq);
        }
        let fields = if let Shape::Record(r) = &shape {
            let original = r.fields();
            if fields.elflags().is_some()
                || fields.plex().is_some()
                || (fields.props().is_some() && original.props().is_some())
            {
                return Err(LayoutError::invalid(
                    codes::E8_10,
                    "record already supplies its own fields",
                ));
            }
            RecordFields::new(
                original.elflags(),
                original.plex(),
                original.props().or(fields.props()).cloned(),
            )?
        } else {
            fields
        };
        let mut item = Self::shape_item(ctx, seq, self.rendering, layer, shape, net)?;
        item.event.fields = fields;
        if let Some(Shape::Box(b)) = item.shape.as_ref() {
            item.checked_box = Some(self.grid.validate_box(b)?);
        } else {
            self.grid.validate(ctx, item.shape.as_ref().expect("shape"))?;
        }
        self.pending.push_full(Box::new(item))?;
        Ok(seq)
    }

    fn shape_item(
        ctx: &mut GeomContext,
        seq: u64,
        rendering: Option<u64>,
        layer: Layer,
        shape: Shape,
        net: Option<String>,
    ) -> Result<Pending> {
        let negative = layer.kind() == LayerKind::Negative;
        // Defer Region construction for non-negative, non-net shapes until seal/clip needs it,
        // while preserving zero-allocation geometry metering & number-bits checks for boxes.
        let area = if negative || net.is_some() {
            shape.area(ctx)?
        } else {
            if let Shape::Box(b) = &shape {
                ctx.work(1)?;
                ctx.point(b.lower_left())?;
                ctx.point(b.upper_right())?;
                if !b.is_degenerate() {
                    ctx.vertices(2)?;
                }
            }
            None
        };
        if let Some(name) = &net
            && (name.is_empty()
                || negative
                || match &area {
                    Some(r) => r.is_empty(ctx)?,
                    None => true,
                })
        {
            return Err(LayoutError::invalid(
                codes::E13_1,
                "net requires a nonempty name and positive area",
            ));
        }
        if negative && area.is_none() {
            return Err(LayoutError::invalid(
                codes::E8_7,
                "negative placement requires exact area geometry",
            ));
        }
        let kind = match &shape {
            Shape::Box(_) => EventKind::Box,
            Shape::Polygon(_) => EventKind::Polygon,
            Shape::Region(_) => EventKind::Region,
            Shape::Text(_) => EventKind::Text,
            Shape::Path(_) => EventKind::Path,
            Shape::Record(_) => EventKind::Record,
        };
        let event = Event { layer: Some(layer), net, ..Event::new(seq, kind, rendering) };
        Ok(Pending {
            event,
            shape: Some(shape),
            area,
            copies: Vec::new(),
            virtual_flatten: None,
            checked_box: None,
        })
    }

    pub fn place_ref(
        &mut self,
        ctx: &mut GeomContext,
        target: Arc<FrozenCell>,
        spec: Reference,
    ) -> Result<Instance> {
        self.check_grid(&target)?;
        spec.validate(&self.grid)?;
        ctx.work(1)?;
        let seq = self.sequence()?;
        let mut event = Event::new(seq, EventKind::Reference, self.rendering);
        let instance = Instance { token: Arc::new(()), id: event.id(), target, spec };
        event.instance = Some(Box::new(instance.clone()));
        self.pending.push_full(Box::new(Pending {
            event,
            shape: None,
            area: None,
            copies: Vec::new(),
            virtual_flatten: None,
            checked_box: None,
        }))?;
        Ok(instance)
    }

    fn check_grid(&self, target: &FrozenCell) -> Result<()> {
        if target.grid() != self.grid.as_ref() {
            return Err(LayoutError::invalid(
                codes::E5_4,
                "reference to a different evaluation grid",
            ));
        }
        Ok(())
    }

    /// Virtual-flatten fast path accepting a shared donor. Falls back automatically
    /// to physical copy staging when any semantic guard (off-grid origin, DBU overflow,
    /// `render_pin` context, props/opaque shapes, or empty donor) is not met.
    pub fn flatten_arc(
        &mut self,
        read: &mut ReadContext<'_>,
        donor: Arc<FrozenCell>,
        pose: &Pose,
    ) -> Result<u64> {
        self.check_grid(&donor)?;
        if pose.abs_mag
            || pose.abs_angle
            || pose.scale() != laylark_num::Num::ONE
            || pose.orient().is_none()
        {
            return Err(LayoutError::invalid(
                codes::E8_10,
                "flatten requires orthogonal unit scale",
            ));
        }
        pose.validate()?;
        if donor.info.cell_source.is_none() || donor.instances().any(|r| r.is_absolute()) {
            return Err(LayoutError::invalid(
                codes::E9_5,
                "external or absolute reference cannot be flattened",
            ));
        }
        if self.rendering.is_some()
            || !self.grid.on_grid(&pose.origin.x)
            || !self.grid.on_grid(&pose.origin.y)
        {
            return self.flatten(read, &donor, pose);
        }
        let Some(offset_dbu) = offset_to_dbu(&self.grid, &pose.origin) else {
            return self.flatten(read, &donor, pose);
        };
        let orient = pose.orient().expect("validated orthogonal pose");
        let dmeta = donor.ensure_donor_meta(read)?;
        let eligible = !dmeta.has_props
            && !dmeta.has_opaque
            && !dmeta.has_text_rec
            && !dmeta.has_special_error
            && dmeta.flat_shape_count > 0
            && dmeta
                .dbu_bounds
                .is_none_or(|b| transform_dbu_bounds(orient, offset_dbu, b).is_some());
        if !eligible {
            return self.flatten(read, &donor, pose);
        }
        let seq = self.next_sequence();
        // Pre-validate and copy any sub-references and special shapes before committing.
        // Any E10-3/E8-1/E8-2 on sub-references or specials falls back to exact physical ordering.
        let mut instances = Vec::new();
        let mut specials = Vec::new();
        let mut staged_vf_bytes = 0u64;
        let mut ok = true;
        if !dmeta.flat_instances.is_empty() {
            reserve(&mut instances, dmeta.flat_instances.len())?;
            for item in &dmeta.flat_instances {
                self.budget.accept(Charge::RawBytes(256))?;
                staged_vf_bytes = staged_vf_bytes.saturating_add(256);
                let id = PlacementId {
                    place_seq: seq,
                    flatten_copy: Some(item.flat_copy),
                    member: None,
                };
                let Ok(copied) = item.instance.copied(read.geom, pose, id) else {
                    ok = false;
                    break;
                };
                if self.grid.reference(copied.pos(), copied.spec.array.as_ref()).is_err() {
                    ok = false;
                    break;
                }
                instances.push(VirtualFlattenInstance {
                    flatten_copy: item.flat_copy,
                    donor_origin: item.donor_origin,
                    parent_ordinal: item.flat_ordinal,
                    instance: copied,
                });
            }
        }
        if ok && !dmeta.flat_specials.is_empty() {
            let transform = pose.orthogonal()?;
            reserve(&mut specials, dmeta.flat_specials.len())?;
            for item in &dmeta.flat_specials {
                self.budget.accept(Charge::RawBytes(256))?;
                staged_vf_bytes = staged_vf_bytes.saturating_add(256);
                let mut shape = match item.shape.transformed(read.geom, &transform) {
                    Ok(s) => s,
                    Err(_) => {
                        ok = false;
                        break;
                    }
                };
                let fields = match shape.flatten_fields(read.geom) {
                    Ok(f) => f,
                    Err(_) => {
                        ok = false;
                        break;
                    }
                };
                if self.grid.validate(read.geom, &shape).is_err() {
                    ok = false;
                    break;
                }
                specials.push(VirtualFlattenSpecial {
                    flatten_copy: item.flat_copy,
                    donor_origin: item.donor_origin,
                    parent_offset: item.flat_ordinal,
                    kind: item.kind,
                    layer: item.layer.clone(),
                    shape,
                    fields,
                });
            }
        }
        if !ok {
            self.budget.release(staged_vf_bytes);
            return self.flatten(read, &donor, pose);
        }
        let seq = self.sequence()?;
        self.pending.push_full(Box::new(Pending {
            event: Event::new(seq, EventKind::Flatten, self.rendering),
            shape: None,
            area: None,
            copies: Vec::new(),
            checked_box: None,
            virtual_flatten: Some(PendingVirtualFlatten {
                donor,
                pose: pose.clone(),
                orient,
                offset_dbu,
                instances,
                specials,
            }),
        }))?;
        Ok(seq)
    }

    /// Stage every copy before committing a single parent call (9.4.5).
    pub fn flatten(
        &mut self,
        read: &mut ReadContext<'_>,
        donor: &FrozenCell,
        pose: &Pose,
    ) -> Result<u64> {
        self.check_grid(donor)?;
        if pose.abs_mag
            || pose.abs_angle
            || pose.scale() != laylark_num::Num::ONE
            || pose.orient().is_none()
        {
            return Err(LayoutError::invalid(
                codes::E8_10,
                "flatten requires orthogonal unit scale",
            ));
        }
        pose.validate()?;
        if donor.info.cell_source.is_none() || donor.instances().any(|r| r.is_absolute()) {
            return Err(LayoutError::invalid(
                codes::E9_5,
                "external or absolute reference cannot be flattened",
            ));
        }
        let seq = self.sequence()?;
        let copies = self.stage_physical_flatten(read, donor, pose, seq)?;
        self.pending.push_full(Box::new(Pending {
            event: Event::new(seq, EventKind::Flatten, self.rendering),
            shape: None,
            area: None,
            copies,
            virtual_flatten: None,
            checked_box: None,
        }))?;
        Ok(seq)
    }

    fn stage_physical_flatten(
        &mut self,
        read: &mut ReadContext<'_>,
        donor: &FrozenCell,
        pose: &Pose,
        seq: u64,
    ) -> Result<Vec<Pending>> {
        let mut copies = Vec::new();
        let transform = pose.orthogonal()?;
        let mut ordinal = 0_u64;
        donor.visit_flat(read, |ctx, source, value| {
            let physical_ordinal = if source.special.is_some() {
                None
            } else {
                let n = ordinal;
                ordinal += 1;
                Some(n)
            };
            if source.pin_seq.is_some() && value.as_ref().is_some_and(|v| v.label().is_some()) {
                return Ok(());
            }
            self.budget.accept(Charge::Copy)?;
            reserve(&mut copies, 1)?;
            let index = copies.len() as u64;
            let mut item = if let Some(r) = &source.instance {
                let mut e = Event::new(seq, EventKind::Reference, self.rendering);
                e.flatten_copy = Some(index);
                let copied = r
                    .copied(ctx, pose, e.id())
                    .map_err(|err| err.at_copy(Some(index)).at_sequence(seq))?;
                e.instance = Some(Box::new(copied));
                Pending {
                    event: e,
                    shape: None,
                    area: None,
                    copies: Vec::new(),
                    virtual_flatten: None,
                    checked_box: None,
                }
            } else {
                let mut shape = value.expect("shape").transformed(ctx, &transform)?;
                let fields = shape.flatten_fields(ctx)?;
                let mut item = Self::shape_item(
                    ctx,
                    seq,
                    self.rendering,
                    source.layer.clone().expect("layer"),
                    shape,
                    None,
                )?;
                item.event.fields = fields;
                item
            };
            item.event.flatten_copy = Some(index);
            item.event.donor = Some(CopyOrigin { source: source.id(), physical_ordinal });
            copies.push(item);
            Ok(())
        })?;
        // A later composition can fail REAL8 encoding before the first grid
        // check. Only after staging every copy do we rank E8-1 ahead of E8-2.
        let mut overflow = None;
        for item in &mut copies {
            let check = if let Some(r) = &item.event.instance {
                self.grid.reference(r.pos(), r.spec.array.as_ref())
            } else if let Some(Shape::Box(b)) = item.shape.as_ref() {
                self.grid.validate_box(b).map(|cb| {
                    item.checked_box = Some(cb);
                })
            } else {
                self.grid.validate(read.geom, item.shape.as_ref().expect("copy"))
            };
            if let Err(e) = check {
                let e = e.at_copy(item.event.flatten_copy).at_sequence(seq);
                if !e.is(codes::E8_2) {
                    return Err(e);
                }
                overflow.get_or_insert(e);
            }
        }
        if let Some(e) = overflow {
            return Err(e);
        }
        Ok(copies)
    }

    /// Register one access point, then run the bound renderer in this cell (13.4.2).
    /// A failed renderer rolls back the whole call. Work already done stays charged.
    pub fn place_pin<E: From<LayoutError>>(
        &mut self,
        ctx: &mut GeomContext,
        pin: Pin,
        render: impl FnOnce(&Pin, &mut Self, &mut GeomContext) -> std::result::Result<(), E>,
    ) -> std::result::Result<u64, E> {
        let seq = self.sequence()?;
        let name = pin.name();
        if self.rendering.is_some()
            || self.pins.by_name.get(name).is_some_and(|points| {
                points[0].direction() != pin.direction() || points[0].pin_use() != pin.pin_use()
            })
        {
            return Err(LayoutError::invalid(
                codes::E13_2,
                "recursive pin or inconsistent direction/use",
            )
            .into());
        }
        self.transaction(|cell| {
            reserve(&mut cell.pins.names, 1).map_err(E::from)?;
            let points = cell.pins.by_name.entry(name.into()).or_default();
            if let Err(e) = reserve(points, 1) {
                if points.is_empty() {
                    cell.pins.by_name.remove(name);
                }
                return Err(E::from(e));
            }
            if points.is_empty() {
                cell.pins.names.push(name.into());
            }
            let mut event = Event::new(seq, EventKind::Pin, Some(seq));
            event.access = Some((name.into(), points.len() as u64));
            points.push(pin.clone());
            cell.pending.push_full(Box::new(Pending {
                event,
                shape: None,
                area: None,
                copies: Vec::new(),
                virtual_flatten: None,
                checked_box: None,
            }))?;
            cell.rendering = Some(seq);
            let result = render(&pin, cell, ctx);
            cell.rendering = None;
            result.map(|()| seq)
        })
    }

    /// Consume one generation. Stored pages are provisional until the result is Ok.
    pub fn freeze(
        self,
        ctx: &mut GeomContext,
        save: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
    ) -> Result<FrozenCell> {
        let mut missing = |_: Hash| {
            Err::<Arc<[u8]>, _>(laylark_record::RecordError::Format(
                "missing page loader for virtual flatten fallback",
            ))
        };
        let mut read = ReadContext::new(ctx, &mut missing);
        self.freeze_with_loader(&mut read, save)
    }

    /// Consume one generation with access to donor pages so negative-mask fallback
    /// can materialize affected virtual flatten spans cleanly.
    pub fn freeze_with_loader(
        mut self,
        read: &mut ReadContext<'_>,
        save: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
    ) -> Result<FrozenCell> {
        self.budget.accept(Charge::Seal { events: self.next_sequence() })?;
        let mut masks = BTreeMap::<Layer, Mask>::new();
        for item in self.pending.iter_full() {
            if let Some(layer) = &item.event.layer
                && layer.kind() == LayerKind::Negative
            {
                let mask = masks.entry(layer.positive()).or_default();
                let area = item.area.as_ref().expect("validated negative");
                mask.union = mask.union.union(read.geom, area)?;
                reserve(&mut mask.sources, 1)?;
                mask.sources.push((item.event.id(), area.clone()));
            }
        }
        // Check if any virtual flatten span overlaps a parent negative mask; if so,
        // materialize that span physically so cuts/warnings match 100%.
        let mut pending = std::mem::take(&mut self.pending);
        for item in pending.iter_full_mut() {
            if let Some(vf) = item.virtual_flatten.as_ref()
                && masks_overlap_donor(read.geom, &masks, vf)?
            {
                let vf = item.virtual_flatten.take().expect("virtual flatten");
                item.copies =
                    self.stage_physical_flatten(read, &vf.donor, &vf.pose, item.event.place_seq)?;
            }
        }
        let ctx = &mut *read.geom;
        let plain_layers = std::mem::take(&mut self.plain_layers);
        let frozen_pins = FrozenPins::from_builder(std::mem::take(&mut self.pins));
        let mut out = Elements::new(&self.grid, self.limits, save, &mut self.budget);
        let mut event_log = EventLogBuilder::new(plain_layers);
        let mut virtual_flattens = Vec::new();
        let mut preceding_virtual = 0_u64;
        let mut bounds = Bounds::default();
        let default_fields = RecordFields::default();
        let mut stream = pending.into_stream();
        while let Some((seq_idx, entry)) = stream.next_entry(out.budget)? {
            let start = out.usage.elements;
            let mut item = match entry {
                PendingEntry::PlainBox { layer_idx, coords: [x0, y0, x1, y1] } => {
                    let seq = seq_idx;
                    let layer = &event_log.plain_layers[layer_idx as usize];
                    if masks.contains_key(layer) {
                        let b = self
                            .grid
                            .dbu_to_box2(
                                ctx,
                                [i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1)],
                            )
                            .map_err(|err| err.at_sequence(seq))?;
                        let mut event = Event::new(seq, EventKind::Box, None);
                        event.layer = Some(layer.clone());
                        Box::new(Pending {
                            event,
                            shape: Some(Shape::Box(b)),
                            area: None,
                            copies: Vec::new(),
                            virtual_flatten: None,
                            checked_box: Some(CheckedBox([x0, y0, x1, y1])),
                        })
                    } else {
                        let (phys_l, phys_d) = layer.physical().expect("ordinary output layer");
                        let phys_layer = laylark_record::Layer(phys_l, phys_d);
                        let res = (|| -> Result<()> {
                            if x0 < x1 && y0 < y1 {
                                let db =
                                    [i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1)];
                                bounds.add_dbu(ctx, &self.grid, db)?;
                                bounds.include_dbu(ctx, &self.grid, layer, db)?;
                            }
                            out.boundary_dbu(
                                phys_layer,
                                &[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]],
                                &default_fields,
                            )?;
                            Ok(())
                        })();
                        res.map_err(|err| err.at_sequence(seq))?;
                        event_log.push_plain_box(seq, start, layer_idx)?;
                        continue;
                    }
                }
                PendingEntry::Full(item) => item,
            };
            if let Some(mut vf) = item.virtual_flatten.take() {
                let dmeta =
                    vf.donor.donor_meta().expect("virtual flatten donor meta must be initialized");
                let add_elements = dmeta.flat_elements;
                let add_points = dmeta.flat_points;
                if add_elements > self.limits.elements.saturating_sub(out.usage.elements) {
                    return Err(LayoutError::limit("elements", self.limits.elements));
                }
                if add_points > self.limits.points.saturating_sub(out.usage.points) {
                    return Err(LayoutError::limit("points", self.limits.points));
                }
                out.usage.elements += add_elements;
                out.usage.points += add_points;
                let end = out.usage.elements;
                let mut special_copy_positions = Vec::new();
                if !vf.specials.is_empty() {
                    reserve(&mut special_copy_positions, vf.specials.len())?;
                }
                for inst in &mut vf.instances {
                    out.budget.accept(Charge::Retained(192))?;
                    let local_ord = inst.parent_ordinal;
                    inst.parent_ordinal = start + local_ord;
                }
                for spec in &mut vf.specials {
                    out.budget.accept(Charge::Retained(192))?;
                    let local_off = spec.parent_offset;
                    spec.parent_offset = start + local_off;
                    special_copy_positions.push(spec.flatten_copy);
                }
                // Update parent bounds in O(layers).
                for l in &dmeta.non_pin_text_layers {
                    if !bounds.text_layers.contains(l) {
                        bounds.text_layers.insert(l.clone());
                    }
                }
                bounds.include_donor_envelope(
                    ctx,
                    &self.grid,
                    &vf.donor,
                    vf.orient,
                    vf.offset_dbu,
                    &vf.pose,
                )?;
                if dmeta.implicit_unavailable {
                    bounds.unavailable = true;
                }
                if self.grid.dbu_fast_fits(ctx)
                    && let Some(db) = dmeta.implicit_dbu_bbox
                    && let Some(mapped) = map_dbu_box_i64(vf.orient, vf.offset_dbu, None, db)
                {
                    bounds.add_dbu(ctx, &self.grid, mapped)?;
                } else if let Some(b) = &dmeta.implicit_bbox {
                    let tb = transform_box(ctx, &vf.pose, b)?;
                    bounds.add(ctx, &self.grid, tb)?;
                }
                let span_idx = virtual_flattens.len();
                out.budget.accept(Charge::Retained(128))?;
                reserve(&mut virtual_flattens, 1)?;
                let copy_count = dmeta.flat_copy_count;
                let shape_count = dmeta.flat_shape_count;
                virtual_flattens.push(VirtualFlattenSpan {
                    place_seq: item.event.place_seq,
                    donor: vf.donor,
                    pose: vf.pose,
                    orient: vf.orient,
                    offset_dbu: vf.offset_dbu,
                    virtual_ordinal_range: start..end,
                    preceding_virtual_elements: preceding_virtual,
                    copy_count,
                    shape_count,
                    instances: vf.instances,
                    specials: vf.specials,
                    special_copy_positions,
                });
                preceding_virtual += add_elements;
                item.event.virtual_span = Some(span_idx);
                item.event.physical = start..end;
                out.budget.retain_transient(24);
                event_log.push_full(item.event)?;
            } else if item.event.kind == EventKind::Flatten {
                reserve(&mut item.event.copies, item.copies.len())?;
                for copy in item.copies {
                    item.event.copies.push(copy.seal(ctx, &masks, &mut bounds, &mut out)?);
                }
                item.event.physical = start..out.usage.elements;
                out.budget.retain_transient(24);
                event_log.push_full(item.event)?;
            } else {
                let sealed = item.seal(ctx, &masks, &mut bounds, &mut out)?;
                out.budget.retain_transient(24);
                event_log.push_sealed_event(&self.grid, frozen_pins.as_deref(), sealed)?;
            }
        }
        let finished = bounds.finish(ctx, &self.grid)?;
        let mut flags = 0u8;
        let mut dbu_bbox = [0i64; 4];
        let bbox_cache = OnceLock::new();
        let mut implicit_override = None;
        if self.declarations.is_empty() {
            if finished.unavailable {
                flags |= FLAG_UNAVAILABLE;
            }
            match (finished.implicit_exact, finished.implicit_dbu) {
                (None, Some(db)) => {
                    if self.grid.dbu_fast_fits(ctx)
                        && let Some(out_db) = self.grid.outward_dbu(db)
                    {
                        ctx.work(2)?;
                        dbu_bbox = out_db;
                        flags |= FLAG_HAS_DBU_BBOX;
                        if out_db != db {
                            implicit_override = Some(ImplicitOverride {
                                bbox: None,
                                dbu_bbox: Some(db),
                                unavailable: finished.unavailable,
                            });
                        }
                    } else {
                        let imp = self.grid.dbu_to_box2(ctx, db)?;
                        let b = self.grid.outward(ctx, &imp)?;
                        if let Some(out_db) = self.grid.box2_to_dbu(&b) {
                            dbu_bbox = out_db;
                            flags |= FLAG_HAS_DBU_BBOX;
                        }
                        if b != imp {
                            implicit_override = Some(ImplicitOverride {
                                bbox: Some(imp),
                                dbu_bbox: Some(db),
                                unavailable: finished.unavailable,
                            });
                        }
                        let _ = bbox_cache.set(Box::new(b));
                    }
                }
                (Some(imp), _) => {
                    let b = self.grid.outward(ctx, &imp)?;
                    if let Some(out_db) = self.grid.box2_to_dbu(&b) {
                        dbu_bbox = out_db;
                        flags |= FLAG_HAS_DBU_BBOX;
                    }
                    if b != imp {
                        implicit_override = Some(ImplicitOverride {
                            bbox: Some(imp),
                            dbu_bbox: None,
                            unavailable: finished.unavailable,
                        });
                    }
                    let _ = bbox_cache.set(Box::new(b));
                }
                (None, None) => {}
            }
        } else {
            flags |= FLAG_HAS_DECLARED_BBOX;
            let imp_exact = match (finished.implicit_exact, finished.implicit_dbu) {
                (None, Some(db)) => Some(self.grid.dbu_to_box2(ctx, db)?),
                (exact, _) => exact,
            };
            let (decl, _) = self.declarations.last().expect("nonempty declarations");
            let b = self.grid.outward(ctx, decl)?;
            if let Some(out_db) = self.grid.box2_to_dbu(&b) {
                dbu_bbox = out_db;
                flags |= FLAG_HAS_DBU_BBOX;
            }
            let _ = bbox_cache.set(Box::new(b));
            implicit_override = Some(ImplicitOverride {
                bbox: imp_exact,
                dbu_bbox: finished.implicit_dbu,
                unavailable: finished.unavailable,
            });
        }
        let envelope_cache = OnceLock::new();
        if let Some(env) = finished.eager_envelope {
            let _ = envelope_cache.set(env);
        }
        let cold = if !self.interface.is_empty()
            || !self.declarations.is_empty()
            || !virtual_flattens.is_empty()
            || implicit_override.is_some()
        {
            Some(Box::new(ColdCell {
                interface: self.interface,
                declarations: self.declarations,
                virtual_flattens,
                implicit_override,
            }))
        } else {
            None
        };
        self.info.name.shrink_to_fit();
        let usage = Usage { placements: event_log.len(), ..out.usage };
        let segment = out.builder.finish()?;
        self.budget.finish_freeze();
        Ok(FrozenCell {
            body: CellBody::Generated(Box::new(segment)),
            grid: self.grid,
            info: self.info,
            usage,
            dbu_bbox,
            dbu_envelope: finished.dbu_envelope,
            text_layers: finished.text_layers,
            pins: frozen_pins,
            events: event_log.finish(),
            bbox_cache,
            envelope_cache,
            donor_meta: OnceLock::new(),
            cold,
            assembly_token_plus_one: self.assembly_token_plus_one,
            flags,
        })
    }
}

fn masks_overlap_donor(
    ctx: &mut GeomContext,
    masks: &BTreeMap<Layer, Mask>,
    vf: &PendingVirtualFlatten,
) -> Result<bool> {
    if masks.is_empty() {
        return Ok(false);
    }
    let dmeta = vf.donor.donor_meta().expect("virtual flatten donor meta must be initialized");
    for (layer, mask) in masks {
        if !dmeta.ordinary_layers.contains(layer) {
            continue;
        }
        if dmeta.non_pin_text_layers.contains(layer) {
            return Ok(true);
        }
        match vf.donor.content_envelope().by_layer.get(layer) {
            None | Some(Coverage::Empty) => {}
            Some(Coverage::Unknown) => return Ok(true),
            Some(Coverage::Known(b)) => {
                let mapped = transform_box(ctx, &vf.pose, b)?;
                if let Some(mask_box) = mask.union.bbox(ctx)?
                    && mapped.x0() <= mask_box.x1()
                    && mask_box.x0() <= mapped.x1()
                    && mapped.y0() <= mask_box.y1()
                    && mask_box.y0() <= mapped.y1()
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub(crate) enum CellBody {
    Generated(Box<Segment>),
    External(Arc<external::ExternalBody>),
}

/// Immutable structure. Generated geometry lives in caller-owned segment pages;
/// external GDS structures stream directly from their immutable [`ExternalSnapshot`].
pub struct FrozenCell {
    pub(crate) body: CellBody,
    grid: Arc<Grid>,
    info: CellInfo,
    usage: Usage,
    dbu_bbox: [i64; 4],
    dbu_envelope: Box<[(Layer, DbuCoverage)]>,
    text_layers: Box<[Layer]>,
    pins: Option<Box<FrozenPins>>,
    events: EventLog,
    bbox_cache: OnceLock<Box<Box2>>,
    envelope_cache: OnceLock<Box<ContentEnvelope>>,
    donor_meta: OnceLock<Box<DonorMeta>>,
    pub(crate) cold: Option<Box<ColdCell>>,
    assembly_token_plus_one: Option<NonZeroU32>,
    flags: u8,
}

// Release the placement DAG iteratively, including compact `PlainRef` runs,
// references in flatten copies, and virtual flatten donor graphs.
impl Drop for FrozenCell {
    fn drop(&mut self) {
        let mut cells: Vec<FrozenCell> = Vec::new();
        let drain_cell = |cell: &mut FrozenCell, cells: &mut Vec<FrozenCell>| {
            if let Some(cold) = cell.cold.as_mut() {
                for span in std::mem::take(&mut cold.virtual_flattens) {
                    for inst in span.instances {
                        if let Some(target) = Arc::into_inner(inst.instance.target) {
                            cells.push(target);
                        }
                    }
                    if let Some(donor) = Arc::into_inner(span.donor) {
                        cells.push(donor);
                    }
                }
            }
            if let Some(mut meta) = cell.donor_meta.take() {
                for inst in std::mem::take(&mut meta.flat_instances) {
                    if let Some(target) = Arc::into_inner(inst.instance.target) {
                        cells.push(target);
                    }
                }
            }
            let mut events = Vec::new();
            for run in std::mem::take(&mut cell.events.runs).into_vec() {
                match run {
                    EventRun::PlainRef { target, .. } => {
                        if let Some(child) = Arc::into_inner(target) {
                            cells.push(child);
                        }
                    }
                    EventRun::Full(ev) => events.push(*ev),
                    _ => {}
                }
            }
            if let Some(mat) = cell.events.materialized.take() {
                events.extend(*mat);
            }
            while let Some(mut event) = events.pop() {
                if let Some(instance) = event.instance.take() {
                    if let Some(target) = Arc::into_inner(instance.target) {
                        cells.push(target);
                    }
                } else if !event.copies.is_empty() {
                    events.append(&mut event.copies);
                }
            }
        };
        drain_cell(self, &mut cells);
        while let Some(mut cell) = cells.pop() {
            drain_cell(&mut cell, &mut cells);
        }
    }
}

impl FrozenCell {
    #[inline]
    pub(crate) fn has_dbu_bbox(&self) -> bool {
        self.flags & FLAG_HAS_DBU_BBOX != 0
    }
    #[inline]
    pub(crate) fn is_unavailable(&self) -> bool {
        self.flags & FLAG_UNAVAILABLE != 0
    }
    #[inline]
    pub(crate) fn dbu_bbox_opt(&self) -> Option<[i64; 4]> {
        self.has_dbu_bbox().then_some(self.dbu_bbox)
    }
    pub fn assembly_token(&self) -> Option<u32> {
        self.assembly_token_plus_one.map(|t| t.get() - 1)
    }
    pub(crate) fn site(&self) -> Option<Loc> {
        if let Some(loc) = self.cold.as_deref().and_then(|c| c.interface.site.as_ref()) {
            return Some(loc.clone());
        }
        self.assembly_token_plus_one.map(|t| Loc::config(format!("assembly:{}", t.get() - 1)))
    }
    pub(crate) fn donor_meta(&self) -> Option<&DonorMeta> {
        self.donor_meta.get().map(Box::as_ref)
    }
    pub(crate) fn ensure_donor_meta(&self, read: &mut ReadContext<'_>) -> Result<&DonorMeta> {
        if let Some(meta) = self.donor_meta.get() {
            return Ok(meta);
        }
        let built = self.build_donor_meta(read)?;
        let _ = self.donor_meta.set(Box::new(built));
        Ok(self.donor_meta.get().expect("donor_meta initialized"))
    }
    fn build_donor_meta(&self, read: &mut ReadContext<'_>) -> Result<DonorMeta> {
        use laylark_record::{Bounds as DbuBounds, graph::Extent};
        let mut meta = DonorMeta::default();
        let mut local_ctx = GeomContext::new(read.geom.limits());
        let seg = self.segment();
        let runs = &self.events.runs;
        let mut run_idx = 0usize;
        let mut copy_idx = 0usize;
        let mut elem_offset = 0u64;
        let mut own_ord = 0u64;

        let extend_rect_row = |meta: &mut DonorMeta, data: ElementData<'_>| -> Result<()> {
            let (lo, hi) = match data {
                ElementData::Rectangle { min, max, .. } => (min, max),
                ElementData::Polygon(pts)
                | ElementData::Compact(CompactElement::Boundary { points: pts, .. }) => {
                    let first = *pts.first().ok_or(RecordError::Format("empty box points"))?;
                    let mut lo = first;
                    let mut hi = first;
                    for &p in &pts[1..] {
                        lo[0] = lo[0].min(p[0]);
                        lo[1] = lo[1].min(p[1]);
                        hi[0] = hi[0].max(p[0]);
                        hi[1] = hi[1].max(p[1]);
                    }
                    (lo, hi)
                }
                _ => return Err(RecordError::Format("expected rectangle/boundary row").into()),
            };
            meta.extend_dbu_bounds([lo, hi]);
            meta.flat_local_extent = union_extent(
                meta.flat_local_extent,
                Extent::Known(DbuBounds {
                    min: [i64::from(lo[0]), i64::from(lo[1])],
                    max: [i64::from(hi[0]), i64::from(hi[1])],
                }),
            );
            Ok(())
        };

        // Advance past all events/items that do not need to read a segment page row.
        // Returns `true` when positioned at a run/item that requires reading `own_ord`.
        let drain_non_reading = |local_ctx: &mut GeomContext,
                                 meta: &mut DonorMeta,
                                 run_idx: &mut usize,
                                 copy_idx: &mut usize,
                                 own_ord: &mut u64|
         -> Result<bool> {
            while *run_idx < runs.len() {
                match &runs[*run_idx] {
                    EventRun::PinReg { .. } => {
                        *run_idx += 1;
                    }
                    EventRun::ExternalSpan { .. } => {
                        return Err(RecordError::Format(
                            "unexpected external span in generated donor",
                        )
                        .into());
                    }
                    EventRun::PlainBoxes { count, .. } => {
                        if *count == 0 {
                            *run_idx += 1;
                        } else {
                            return Ok(true);
                        }
                    }
                    EventRun::PlainBoxMixed { layers, .. } => {
                        if layers.is_empty() {
                            *run_idx += 1;
                        } else {
                            return Ok(true);
                        }
                    }
                    EventRun::PinRender { is_text: true, .. } => {
                        *own_ord += 1;
                        *run_idx += 1;
                    }
                    EventRun::PinRender { is_text: false, .. } => {
                        return Ok(true);
                    }
                    EventRun::PlainRef {
                        place_seq,
                        phys,
                        target,
                        occurrence_plus_one,
                        origin_dbu,
                        orient,
                        angle_from_orient,
                    } => {
                        *own_ord += 1;
                        meta.extend_dbu_point(*origin_dbu);
                        meta.flat_counts[5] += 1;
                        for l in &target.text_layers {
                            if !meta.non_pin_text_layers.contains(l) {
                                meta.non_pin_text_layers.insert(l.clone());
                            }
                        }
                        let inst = plain_ref_to_instance(
                            &self.grid,
                            *place_seq,
                            target,
                            *occurrence_plus_one,
                            *origin_dbu,
                            *orient,
                            *angle_from_orient,
                        );
                        reserve(&mut meta.flat_instances, 1)?;
                        meta.flat_instances.push(DonorFlatInstance {
                            flat_ordinal: meta.flat_elements,
                            flat_copy: meta.flat_copy_count,
                            donor_origin: CopyOrigin {
                                source: inst.id(),
                                physical_ordinal: Some(u64::from(*phys)),
                            },
                            instance: inst,
                        });
                        meta.flat_elements += 1;
                        meta.flat_copy_count += 1;
                        meta.flat_points += 1;
                        *run_idx += 1;
                    }
                    EventRun::Full(e) => {
                        if let Some(span_idx) = e.virtual_span {
                            let span = &self.virtual_flattens()[span_idx];
                            let dmeta =
                                span.donor.donor_meta().expect("nested virtual flatten donor meta");
                            let base_flat_ordinal = meta.flat_elements;
                            let base_flat_copy = meta.flat_copy_count;
                            for inst in &span.instances {
                                let local_ord =
                                    inst.parent_ordinal - span.virtual_ordinal_range.start;
                                reserve(&mut meta.flat_instances, 1)?;
                                meta.flat_instances.push(DonorFlatInstance {
                                    flat_ordinal: base_flat_ordinal + local_ord,
                                    flat_copy: base_flat_copy + inst.flatten_copy,
                                    donor_origin: CopyOrigin {
                                        source: inst.instance.id(),
                                        physical_ordinal: Some(inst.parent_ordinal),
                                    },
                                    instance: inst.instance.clone(),
                                });
                            }
                            for spec in &span.specials {
                                let local_off =
                                    spec.parent_offset - span.virtual_ordinal_range.start;
                                reserve(&mut meta.flat_specials, 1)?;
                                meta.flat_specials.push(DonorFlatSpecial {
                                    flat_ordinal: base_flat_ordinal + local_off,
                                    flat_copy: base_flat_copy + spec.flatten_copy,
                                    donor_origin: CopyOrigin {
                                        source: PlacementId {
                                            place_seq: e.place_seq,
                                            flatten_copy: Some(spec.flatten_copy),
                                            member: None,
                                        },
                                        physical_ordinal: None,
                                    },
                                    kind: spec.kind,
                                    layer: spec.layer.clone(),
                                    shape: spec.shape.clone(),
                                });
                            }
                            for l in &dmeta.non_pin_text_layers {
                                if !meta.non_pin_text_layers.contains(l) {
                                    meta.non_pin_text_layers.insert(l.clone());
                                }
                            }
                            for l in &dmeta.ordinary_layers {
                                if !meta.ordinary_layers.contains(l) {
                                    meta.ordinary_layers.insert(l.clone());
                                }
                            }
                            meta.physical_layers.extend(dmeta.physical_layers.iter().copied());
                            if let Some(db) = dmeta.dbu_bounds
                                && let Some(tdb) =
                                    transform_dbu_bounds(span.orient, span.offset_dbu, db)
                            {
                                meta.extend_dbu_bounds(tdb);
                            }
                            meta.flat_local_extent = union_extent(
                                meta.flat_local_extent,
                                transform_extent(
                                    span.orient,
                                    span.offset_dbu,
                                    dmeta.flat_local_extent,
                                ),
                            );
                            meta.flat_elements += dmeta.flat_elements;
                            meta.flat_points += dmeta.flat_points;
                            meta.flat_shape_count += dmeta.flat_shape_count;
                            meta.flat_copy_count += dmeta.flat_copy_count;
                            for (dst, &src) in meta.flat_counts.iter_mut().zip(&dmeta.flat_counts) {
                                *dst += src;
                            }
                            *run_idx += 1;
                            continue;
                        }
                        let items = if e.kind == EventKind::Flatten {
                            e.copies.as_slice()
                        } else {
                            std::slice::from_ref(e.as_ref())
                        };
                        if *copy_idx >= items.len() {
                            *run_idx += 1;
                            *copy_idx = 0;
                            continue;
                        }
                        let item = &items[*copy_idx];
                        if let Some(r) = &item.instance {
                            *own_ord += 1;
                            let pts = if let Some(a) = &r.spec.array {
                                let [s, c, b] = a.native_points(&r.spec.pose.origin);
                                for p in [s, c, b] {
                                    meta.extend_dbu_point(self.grid.xy(&p)?);
                                }
                                meta.flat_counts[6] += 1;
                                3
                            } else {
                                meta.extend_dbu_point(self.grid.xy(&r.spec.pose.origin)?);
                                meta.flat_counts[5] += 1;
                                1
                            };
                            for l in &r.target().text_layers {
                                if !meta.non_pin_text_layers.contains(l) {
                                    meta.non_pin_text_layers.insert(l.clone());
                                }
                            }
                            reserve(&mut meta.flat_instances, 1)?;
                            meta.flat_instances.push(DonorFlatInstance {
                                flat_ordinal: meta.flat_elements,
                                flat_copy: meta.flat_copy_count,
                                donor_origin: CopyOrigin {
                                    source: item.id(),
                                    physical_ordinal: Some(item.physical.start),
                                },
                                instance: (**r).clone(),
                            });
                            meta.flat_elements += 1;
                            meta.flat_copy_count += 1;
                            meta.flat_points += pts;
                            *copy_idx += 1;
                        } else if let Some(shape) = &item.special {
                            let layer = item.layer.as_ref().expect("special layer");
                            record_special_donor(local_ctx, item, layer, shape, meta)?;
                            *copy_idx += 1;
                        } else if item.physical.is_empty() {
                            *copy_idx += 1;
                        } else if item.is_pin_label {
                            *own_ord += item.physical.end - item.physical.start;
                            *copy_idx += 1;
                        } else {
                            return Ok(true);
                        }
                    }
                }
            }
            Ok(false)
        };

        while drain_non_reading(
            &mut local_ctx,
            &mut meta,
            &mut run_idx,
            &mut copy_idx,
            &mut own_ord,
        )? {
            // Open each needed segment page at most once and scan strictly forward in O(N).
            let pidx = seg
                .page_for_element(own_ord)
                .ok_or(RecordError::Format("missing donor element"))?;
            let entry = &seg.directory()[pidx];
            let page_bytes = (read.load)(entry.hash)?;
            let page = seg.open_page(pidx, &page_bytes)?;
            let mut page_elems = page.elements();
            let mut page_ord = entry.first_element;
            let page_end = entry.first_element + entry.element_count;

            loop {
                if own_ord >= page_end {
                    break;
                }
                while page_ord < own_ord {
                    page_elems
                        .next()
                        .transpose()?
                        .ok_or(RecordError::Format("missing donor element"))?;
                    page_ord += 1;
                }
                match &runs[run_idx] {
                    EventRun::PlainBoxes { first_phys, count, layer_idx, .. } => {
                        if elem_offset == 0 {
                            let layer = self.plain_layer(*layer_idx);
                            if !meta.ordinary_layers.contains(layer) {
                                meta.ordinary_layers.insert(layer.clone());
                            }
                            if let Some((l, d)) = layer.physical() {
                                meta.physical_layers.insert(laylark_record::Layer(l, d));
                            }
                            meta.push_box_range(*first_phys..(*first_phys + *count));
                            meta.flat_counts[0] += *count;
                            meta.flat_elements += *count;
                            meta.flat_points += *count * 5;
                            meta.flat_shape_count += *count;
                            meta.flat_copy_count += *count;
                        }
                        let rem = *count - elem_offset;
                        let take = rem.min(page_end - own_ord);
                        for _ in 0..take {
                            let row = page_elems
                                .next()
                                .transpose()?
                                .ok_or(RecordError::Format("missing donor element"))?;
                            page_ord += 1;
                            extend_rect_row(&mut meta, row.data)?;
                        }
                        own_ord += take;
                        elem_offset += take;
                        if elem_offset == *count {
                            elem_offset = 0;
                            run_idx += 1;
                        } else {
                            break;
                        }
                    }
                    EventRun::PlainBoxMixed { first_phys, layers, .. } => {
                        let count = layers.len() as u64;
                        if elem_offset == 0 {
                            for &li in layers {
                                let layer = self.plain_layer(u32::from(li));
                                if !meta.ordinary_layers.contains(layer) {
                                    meta.ordinary_layers.insert(layer.clone());
                                }
                                if let Some((l, d)) = layer.physical() {
                                    meta.physical_layers.insert(laylark_record::Layer(l, d));
                                }
                            }
                            meta.push_box_range(*first_phys..(*first_phys + count));
                            meta.flat_counts[0] += count;
                            meta.flat_elements += count;
                            meta.flat_points += count * 5;
                            meta.flat_shape_count += count;
                            meta.flat_copy_count += count;
                        }
                        let rem = count - elem_offset;
                        let take = rem.min(page_end - own_ord);
                        for _ in 0..take {
                            let row = page_elems
                                .next()
                                .transpose()?
                                .ok_or(RecordError::Format("missing donor element"))?;
                            page_ord += 1;
                            extend_rect_row(&mut meta, row.data)?;
                        }
                        own_ord += take;
                        elem_offset += take;
                        if elem_offset == count {
                            elem_offset = 0;
                            run_idx += 1;
                        } else {
                            break;
                        }
                    }
                    EventRun::PinRender { phys, layer_idx, is_text: false, .. } => {
                        let layer = self.plain_layer(*layer_idx);
                        if !meta.ordinary_layers.contains(layer) {
                            meta.ordinary_layers.insert(layer.clone());
                        }
                        if let Some((l, d)) = layer.physical() {
                            meta.physical_layers.insert(laylark_record::Layer(l, d));
                        }
                        meta.push_box_range(*phys..(*phys + 1));
                        meta.flat_counts[0] += 1;
                        meta.flat_elements += 1;
                        meta.flat_points += 5;
                        meta.flat_shape_count += 1;
                        meta.flat_copy_count += 1;
                        let row = page_elems
                            .next()
                            .transpose()?
                            .ok_or(RecordError::Format("missing donor pin box"))?;
                        page_ord += 1;
                        extend_rect_row(&mut meta, row.data)?;
                        own_ord += 1;
                        run_idx += 1;
                    }
                    EventRun::Full(e) => {
                        let items = if e.kind == EventKind::Flatten {
                            e.copies.as_slice()
                        } else {
                            std::slice::from_ref(e.as_ref())
                        };
                        let item = &items[copy_idx];
                        let layer = item.layer.as_ref().expect("ordinary layer");
                        let total = item.physical.end - item.physical.start;
                        let rem = total - elem_offset;
                        let take = rem.min(page_end - own_ord);
                        let mut cur_gds = item.physical.start + elem_offset;
                        for _ in 0..take {
                            let row = page_elems
                                .next()
                                .transpose()?
                                .ok_or(RecordError::Format("missing donor element"))?;
                            page_ord += 1;
                            let mut local_read = ReadContext::new(&mut local_ctx, read.load);
                            let shape =
                                crate::store::decode(&mut local_read, &self.grid, item, row)?;
                            let pts = shape_gds_points(&shape);
                            let area = match &shape {
                                Shape::Path(_) | Shape::Polygon(_) | Shape::Record(_) => {
                                    shape.area(&mut local_ctx)?
                                }
                                _ => None,
                            };
                            record_ordinary_donor(
                                &mut local_ctx,
                                &self.grid,
                                item,
                                layer,
                                &shape,
                                area.as_ref(),
                                None,
                                cur_gds..cur_gds + 1,
                                pts,
                                &mut meta,
                            )?;
                            cur_gds += 1;
                        }
                        own_ord += take;
                        elem_offset += take;
                        if elem_offset == total {
                            elem_offset = 0;
                            copy_idx += 1;
                        } else {
                            break;
                        }
                    }
                    _ => unreachable!("drain_non_reading stops only on reading events"),
                }
                if !drain_non_reading(
                    &mut local_ctx,
                    &mut meta,
                    &mut run_idx,
                    &mut copy_idx,
                    &mut own_ord,
                )? {
                    break;
                }
            }
        }
        if let Some(ov) = self.cold.as_deref().and_then(|c| c.implicit_override.as_ref()) {
            meta.implicit_unavailable = ov.unavailable;
            meta.implicit_dbu_bbox = ov.dbu_bbox;
            meta.implicit_bbox = match (&ov.bbox, ov.dbu_bbox) {
                (Some(b), _) => Some(b.clone()),
                (None, Some(db)) => Some(self.grid.dbu_to_box2(&mut local_ctx, db)?),
                (None, None) => None,
            };
        } else {
            meta.implicit_unavailable = self.is_unavailable();
            meta.implicit_dbu_bbox = self.dbu_bbox_opt();
            meta.implicit_bbox = self.bbox_opt().cloned();
        }
        Ok(meta)
    }
    fn compute_pin_label_ordinals(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for run in &self.events.runs {
            match run {
                EventRun::PinRender { phys, is_text: true, .. } => out.push(*phys),
                EventRun::Full(e) => {
                    if e.virtual_span.is_some() {
                        continue;
                    }
                    let items = if e.kind == EventKind::Flatten {
                        e.copies.as_slice()
                    } else {
                        std::slice::from_ref(e.as_ref())
                    };
                    for item in items {
                        if item.is_pin_label {
                            out.extend(item.physical.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }
    pub fn anchor(&self, name: &str) -> Option<&Anchor> {
        self.cold.as_deref()?.interface.anchors.iter().find(|(n, _)| n == name).map(|(_, a)| a)
    }
    pub fn annotations(&self) -> &[Arc<[u8]>] {
        self.cold.as_deref().map_or(&[], |c| &c.interface.marks)
    }
    pub fn placement_annotations(&self) -> &[(PlacementId, Arc<[u8]>)] {
        self.cold.as_deref().map_or(&[], |c| &c.interface.scoped)
    }
    pub(crate) fn has_content(&self, layer: &Layer, text: bool) -> bool {
        if text {
            self.text_layers.binary_search(layer).is_ok()
        } else {
            self.dbu_envelope.binary_search_by(|(l, _)| l.cmp(layer)).is_ok()
        }
    }
    pub fn content_envelope(&self) -> &ContentEnvelope {
        self.envelope_cache.get_or_init(|| {
            let mut ctx = self.grid.dbu_fast_context();
            let mut by_layer = BTreeMap::new();
            let mut overall_dbu: Option<[i64; 4]> = None;
            for (layer, cov) in &self.dbu_envelope {
                match cov {
                    DbuCoverage::Known(db) => {
                        overall_dbu = Some(match overall_dbu {
                            None => *db,
                            Some(cur) => [
                                cur[0].min(db[0]),
                                cur[1].min(db[1]),
                                cur[2].max(db[2]),
                                cur[3].max(db[3]),
                            ],
                        });
                        let b = self.grid.dbu_to_box2(&mut ctx, *db).expect("valid dbu_envelope");
                        by_layer.insert(layer.clone(), Coverage::Known(b));
                    }
                    DbuCoverage::Fallback => {
                        unreachable!("fallback envelopes are eagerly initialized")
                    }
                }
            }
            let overall = match overall_dbu {
                None => Coverage::Empty,
                Some(db) => Coverage::Known(
                    self.grid.dbu_to_box2(&mut ctx, db).expect("valid dbu_envelope"),
                ),
            };
            Box::new(ContentEnvelope { overall, by_layer })
        })
    }
    pub fn declared_bbox(&self) -> Option<&Box2> {
        if self.flags & FLAG_HAS_DECLARED_BBOX == 0 { None } else { self.bbox_opt() }
    }
    pub fn anchors(&self) -> &[(String, Anchor)] {
        self.cold.as_deref().map_or(&[], |c| &c.interface.anchors)
    }
    pub fn obstructions(&self) -> &[(Layer, Region)] {
        self.cold.as_deref().map_or(&[], |c| &c.interface.obstructions)
    }
    pub fn virtual_flattens(&self) -> &[VirtualFlattenSpan] {
        self.cold.as_deref().map_or(&[], |c| &c.virtual_flattens)
    }
    pub fn pin_label_ordinals(&self) -> &[u64] {
        let Some(pins) = self.pins.as_deref() else {
            return &[];
        };
        pins.pin_label_ordinals
            .get_or_init(|| Box::new(self.compute_pin_label_ordinals()))
            .as_slice()
    }
    pub(crate) fn is_pin_label(&self, gds_ordinal: u64) -> bool {
        self.pin_label_ordinals().binary_search(&gds_ordinal).is_ok()
    }
    /// Physical GDS ordinal ranges of uncut rectangular boxes in this cell.
    /// Valid only after `ensure_donor_meta` (i.e. on virtual-flatten donors); empty otherwise.
    pub fn box_ordinals(&self) -> &[Range<u64>] {
        self.donor_meta.get().map_or(&[], |m| &m.box_ordinals)
    }
    /// Flattened GDS element counts by kind for virtual-flatten emission.
    /// Valid only after `ensure_donor_meta` (i.e. on virtual-flatten donors); zeros otherwise.
    pub fn flat_counts(&self) -> [u64; 7] {
        self.donor_meta.get().map_or([0; 7], |m| m.flat_counts)
    }
    /// Physical `(layer, datatype)` pairs emitted when this cell is virtually flattened.
    /// Valid only after `ensure_donor_meta` (i.e. on virtual-flatten donors); empty otherwise.
    pub fn physical_layers(&self) -> impl Iterator<Item = laylark_record::Layer> + '_ {
        self.donor_meta.get().into_iter().flat_map(|m| m.physical_layers.iter().copied())
    }
    /// Local DBU extent of flattened geometry for virtual-flatten emission.
    /// Valid only after `ensure_donor_meta` (i.e. on virtual-flatten donors); `Extent::Empty` otherwise.
    pub fn flat_local_extent(&self) -> laylark_record::graph::Extent {
        self.donor_meta.get().map_or(laylark_record::graph::Extent::Empty, |m| m.flat_local_extent)
    }
    pub fn flatten_copy_origin(&self, place_seq: u64, copy_index: u64) -> Option<CopyOrigin> {
        let e = self.events.event_at_seq(place_seq)?;
        if let Some(span_idx) = e.virtual_span {
            let span = &self.virtual_flattens()[span_idx];
            if let Ok(i) = span.instances.binary_search_by_key(&copy_index, |v| v.flatten_copy) {
                return Some(span.instances[i].donor_origin);
            }
            if let Ok(i) = span.specials.binary_search_by_key(&copy_index, |v| v.flatten_copy) {
                return Some(span.specials[i].donor_origin);
            }
            return None;
        }
        e.copies.get(usize::try_from(copy_index).ok()?)?.donor
    }
    /// Map a GDS physical ordinal of an own (non-virtual) element to its segment ordinal.
    pub fn gds_to_own_ordinal(&self, gds_ordinal: u64) -> Option<u64> {
        let vfs = self.virtual_flattens();
        let idx = vfs.partition_point(|s| s.virtual_ordinal_range.end <= gds_ordinal);
        if let Some(span) = vfs.get(idx) {
            if span.virtual_ordinal_range.contains(&gds_ordinal) {
                return None;
            }
            Some(gds_ordinal - span.preceding_virtual_elements)
        } else {
            let skipped = vfs.last().map_or(0, |s| {
                s.preceding_virtual_elements
                    + (s.virtual_ordinal_range.end - s.virtual_ordinal_range.start)
            });
            Some(gds_ordinal - skipped)
        }
    }
    pub fn event_runs(&self) -> &[EventRun] {
        &self.events.runs
    }
    pub fn plain_layer(&self, idx: u32) -> &Layer {
        &self.events.plain_layers[idx as usize]
    }
    pub fn pin_group_name(&self, group_idx: u32) -> Option<&str> {
        self.pins.as_deref().map(|p| p.group_name(group_idx))
    }
    /// Look up the `(name, index)` pin registration metadata at `place_seq`, handling both
    /// compact `EventRun::PinReg` and `EventRun::Full` records.
    pub fn pin_access_at_seq(&self, place_seq: u64) -> Option<(&str, u64)> {
        let idx = self.events.runs.partition_point(|r| r.seq_end() <= place_seq);
        match self.events.runs.get(idx)? {
            EventRun::PinReg { place_seq: seq, group_idx, pin_idx, .. } if *seq == place_seq => {
                Some((self.pin_group_name(*group_idx)?, u64::from(*pin_idx)))
            }
            EventRun::Full(e) if e.place_seq == place_seq => {
                e.access.as_ref().map(|(n, i)| (n.as_str(), *i))
            }
            _ => None,
        }
    }
    pub fn pin_count(&self) -> usize {
        self.pins.as_deref().map_or(0, FrozenPins::total_pins)
    }
    /// Look up an uncompressed `EventRun::Full` event by its `place_seq`.
    ///
    /// Returns `None` for sequence numbers stored inside compressed runs.
    pub fn event_at_seq(&self, place_seq: u64) -> Option<&Event> {
        self.events.event_at_seq(place_seq)
    }
    /// Borrow the direct instance at `run_idx` (supporting both `EventRun::PlainRef` and `EventRun::Full`).
    pub fn instance_ref_at_run(&self, run_idx: usize) -> Option<InstanceRef<'_>> {
        match self.events.runs.get(run_idx)? {
            EventRun::PlainRef {
                place_seq,
                target,
                occurrence_plus_one,
                origin_dbu,
                orient,
                angle_from_orient,
                ..
            } => Some(InstanceRef::PlainRef {
                grid: &self.grid,
                place_seq: *place_seq,
                target,
                occurrence_plus_one: *occurrence_plus_one,
                origin_dbu: *origin_dbu,
                orient: *orient,
                angle_from_orient: *angle_from_orient,
            }),
            EventRun::Full(e) => e.instance.as_deref().map(InstanceRef::Borrowed),
            _ => None,
        }
    }
    /// Iterate all non-compact `Event` items (skipping compact runs in O(1)).
    pub fn full_items(&self) -> impl DoubleEndedIterator<Item = &Event> {
        self.events.runs.iter().filter_map(EventRun::as_full).flat_map(|e| {
            if e.kind == EventKind::Flatten { e.copies.as_slice() } else { std::slice::from_ref(e) }
        })
    }
    pub fn items(&self) -> impl DoubleEndedIterator<Item = &Event> {
        self.events().iter().flat_map(|e| {
            if e.kind == EventKind::Flatten { e.copies.as_slice() } else { std::slice::from_ref(e) }
        })
    }
    pub fn instances(&self) -> impl DoubleEndedIterator<Item = InstanceRef<'_>> {
        enum Iter<'a> {
            One(Option<InstanceRef<'a>>),
            Copies(std::slice::Iter<'a, Event>),
            Virtual(std::slice::Iter<'a, VirtualFlattenInstance>),
        }
        impl<'a> Iterator for Iter<'a> {
            type Item = InstanceRef<'a>;
            fn next(&mut self) -> Option<Self::Item> {
                match self {
                    Self::One(opt) => opt.take(),
                    Self::Copies(it) => {
                        it.find_map(|c| c.instance.as_deref().map(InstanceRef::Borrowed))
                    }
                    Self::Virtual(it) => it.next().map(|v| InstanceRef::Borrowed(&v.instance)),
                }
            }
        }
        impl DoubleEndedIterator for Iter<'_> {
            fn next_back(&mut self) -> Option<Self::Item> {
                match self {
                    Self::One(opt) => opt.take(),
                    Self::Copies(it) => it
                        .rfind(|c| c.instance.is_some())
                        .and_then(|c| c.instance.as_deref().map(InstanceRef::Borrowed)),
                    Self::Virtual(it) => it.next_back().map(|v| InstanceRef::Borrowed(&v.instance)),
                }
            }
        }
        let vfs = self.virtual_flattens();
        let grid = &self.grid;
        self.events.runs.iter().flat_map(move |run| match run {
            EventRun::PlainRef {
                place_seq,
                target,
                occurrence_plus_one,
                origin_dbu,
                orient,
                angle_from_orient,
                ..
            } => Iter::One(Some(InstanceRef::PlainRef {
                grid,
                place_seq: *place_seq,
                target,
                occurrence_plus_one: *occurrence_plus_one,
                origin_dbu: *origin_dbu,
                orient: *orient,
                angle_from_orient: *angle_from_orient,
            })),
            EventRun::Full(e) => {
                if let Some(idx) = e.virtual_span {
                    Iter::Virtual(vfs[idx].instances.iter())
                } else if e.kind == EventKind::Flatten {
                    Iter::Copies(e.copies.iter())
                } else {
                    Iter::One(e.instance.as_deref().map(InstanceRef::Borrowed))
                }
            }
            _ => Iter::One(None),
        })
    }
    /// Canonical STRNAME identity for output, merging and selection.
    pub fn name_bytes(&self) -> &[u8] {
        self.external().map_or(self.info.name.as_bytes(), |x| &x.final_name)
    }
    pub fn external(&self) -> Option<&external::ExternalIdentity> {
        self.cold.as_deref()?.interface.external.as_ref()
    }
    pub fn strclass(&self) -> Option<u16> {
        self.cold.as_deref()?.interface.strclass
    }
    pub fn cut_warnings(&self) -> impl Iterator<Item = &Event> {
        self.full_items().filter(|e| e.warning_code().is_some())
    }
    pub fn info(&self) -> &CellInfo {
        &self.info
    }
    pub fn grid(&self) -> &Grid {
        &self.grid
    }
    pub fn events(&self) -> &[Event] {
        match &self.body {
            CellBody::Generated(_) => self.events.events_slice(&self.grid, self.pins.as_deref()),
            CellBody::External(ext) => self
                .events
                .materialized
                .get_or_init(|| Box::new(ext.expand_events(&self.events.runs))),
        }
    }
    pub fn segment(&self) -> &Segment {
        match &self.body {
            CellBody::Generated(seg) => seg,
            CellBody::External(ext) => ext.materialized_segment().expect(
                "external cell segment not materialized; call materialize_segment when recording",
            ),
        }
    }
    /// Lazily materialize I-06 `Segment` pages for an external structure (used by `--record`).
    /// Generated cells return their existing segment directly without extra work.
    pub fn materialize_segment(
        &self,
        blobs: &dyn laylark_record::blob::BlobStore,
        save: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
    ) -> Result<&Segment> {
        match &self.body {
            CellBody::Generated(seg) => Ok(seg),
            CellBody::External(ext) => ext.materialize_segment(blobs, save),
        }
    }
    pub fn external_layer_stats(
        &self,
    ) -> Option<&BTreeMap<(u16, u16), laylark_gds::reader::ExternalLayerStats>> {
        match &self.body {
            CellBody::Generated(_) => None,
            CellBody::External(ext) => Some(ext.layer_stats()),
        }
    }
    pub(crate) fn external_body(&self) -> Option<&external::ExternalBody> {
        match &self.body {
            CellBody::Generated(_) => None,
            CellBody::External(ext) => Some(ext),
        }
    }
    pub(crate) fn external_fast_equal(&self, other: &FrozenCell) -> bool {
        match (&self.body, &other.body) {
            (CellBody::External(a), CellBody::External(b)) => {
                a.fast_equal(b, &self.grid, &other.grid)
            }
            _ => false,
        }
    }
    pub fn usage(&self) -> Usage {
        self.usage
    }
    pub fn declarations(&self) -> &[(Box2, Loc)] {
        self.cold.as_deref().map_or(&[], |c| &c.declarations)
    }
    pub fn pins(&self, name: &str) -> Option<&[Pin]> {
        self.pins.as_deref()?.get(name)
    }
    pub fn pin_names(&self) -> impl ExactSizeIterator<Item = &str> {
        let groups: &[Box<[Pin]>] = self.pins.as_deref().map_or(&[], |p| &p.groups);
        groups.iter().map(|g| g[0].name())
    }
    pub(crate) fn bbox_opt(&self) -> Option<&Box2> {
        if let Some(b) = self.bbox_cache.get() {
            return Some(b);
        }
        if self.has_dbu_bbox() {
            return Some(self.bbox_cache.get_or_init(|| {
                let mut ctx = self.grid.dbu_fast_context();
                Box::new(self.grid.dbu_to_box2(&mut ctx, self.dbu_bbox).expect("valid dbu_bbox"))
            }));
        }
        None
    }
    /// Alignment box only. Spatial queries must use page bounds and logical shapes.
    pub fn bbox(&self) -> Result<Option<&Box2>> {
        if self.is_unavailable() {
            return Err(LayoutError::invalid(codes::E8_9, "uncomputable implicit bbox"));
        }
        Ok(self.bbox_opt())
    }
}

/// Conservative subtree coverage for checking. Unknown must never be culled.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Coverage {
    #[default]
    Empty,
    Known(Box2),
    Unknown,
}

#[derive(Default, Debug)]
pub struct ContentEnvelope {
    pub overall: Coverage,
    pub by_layer: BTreeMap<Layer, Coverage>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DbuCoverage {
    Known([i64; 4]),
    Fallback,
}

#[derive(Default)]
enum AccCoverage {
    #[default]
    Empty,
    Dbu([i64; 4]),
    Exact(Box2),
    Unknown,
}

impl AccCoverage {
    fn include_dbu(&mut self, ctx: &mut GeomContext, grid: &Grid, b: [i64; 4]) -> Result<()> {
        match self {
            Self::Empty => *self = Self::Dbu(b),
            Self::Dbu(cur) => {
                cur[0] = cur[0].min(b[0]);
                cur[1] = cur[1].min(b[1]);
                cur[2] = cur[2].max(b[2]);
                cur[3] = cur[3].max(b[3]);
            }
            Self::Exact(cur) => {
                let exact = grid.dbu_to_box2(ctx, b)?;
                *cur = union_box(ctx, cur, &exact)?;
            }
            Self::Unknown => {}
        }
        Ok(())
    }

    fn include_exact(&mut self, ctx: &mut GeomContext, grid: &Grid, b: Box2) -> Result<()> {
        match self {
            Self::Empty => {
                if let Some(db) = grid.box2_to_dbu(&b) {
                    *self = Self::Dbu(db);
                } else {
                    *self = Self::Exact(b);
                }
            }
            Self::Dbu(cur) => {
                if let Some(db) = grid.box2_to_dbu(&b) {
                    cur[0] = cur[0].min(db[0]);
                    cur[1] = cur[1].min(db[1]);
                    cur[2] = cur[2].max(db[2]);
                    cur[3] = cur[3].max(db[3]);
                } else {
                    let prev = grid.dbu_to_box2(ctx, *cur)?;
                    *self = Self::Exact(union_box(ctx, &prev, &b)?);
                }
            }
            Self::Exact(cur) => *cur = union_box(ctx, cur, &b)?,
            Self::Unknown => {}
        }
        Ok(())
    }

    fn include_unknown(&mut self) {
        *self = Self::Unknown;
    }

    fn into_coverage(
        self,
        ctx: &mut GeomContext,
        grid: &Grid,
    ) -> Result<(Coverage, Option<DbuCoverage>)> {
        match self {
            Self::Empty => Ok((Coverage::Empty, None)),
            Self::Dbu(db) => {
                Ok((Coverage::Known(grid.dbu_to_box2(ctx, db)?), Some(DbuCoverage::Known(db))))
            }
            Self::Exact(b) => Ok((Coverage::Known(b), Some(DbuCoverage::Fallback))),
            Self::Unknown => Ok((Coverage::Unknown, Some(DbuCoverage::Fallback))),
        }
    }
}

enum AccImplicit {
    Dbu([i64; 4]),
    Exact(Box2),
}

pub(crate) struct FinishedBounds {
    pub(crate) text_layers: Box<[Layer]>,
    pub(crate) eager_envelope: Option<Box<ContentEnvelope>>,
    pub(crate) dbu_envelope: Box<[(Layer, DbuCoverage)]>,
    pub(crate) implicit_exact: Option<Box2>,
    pub(crate) implicit_dbu: Option<[i64; 4]>,
    pub(crate) unavailable: bool,
}

#[derive(Default)]
pub(crate) struct Bounds {
    pub(crate) text_layers: BTreeSet<Layer>,
    overall: AccCoverage,
    by_layer: BTreeMap<Layer, AccCoverage>,
    implicit: Option<AccImplicit>,
    pub(crate) unavailable: bool,
}

impl Pending {
    fn seal<S: FnMut(Hash, &[u8]) -> laylark_record::Result<()>>(
        mut self,
        ctx: &mut GeomContext,
        masks: &BTreeMap<Layer, Mask>,
        bounds: &mut Bounds,
        out: &mut Elements<'_, S>,
    ) -> Result<Event> {
        let start = out.usage.elements;
        let e = &mut self.event;
        let process = || -> Result<()> {
            if let Some(r) = &e.instance {
                bounds.reference(ctx, out.grid, r)?;
                let _ = out.reference(r)?;
            } else if let (Some(layer), Some(shape)) = (&e.layer, self.shape) {
                match layer.kind() {
                    LayerKind::Negative => {}
                    LayerKind::Special => {
                        let lazy_area: Option<Region>;
                        let area_ref = match (&self.area, &shape) {
                            (Some(r), _) => Some(r),
                            (None, Shape::Region(r)) => Some(r),
                            (None, Shape::Box(_) | Shape::Text(_)) => None,
                            (None, _) => {
                                lazy_area = shape.area(ctx)?;
                                lazy_area.as_ref()
                            }
                        };
                        bounds.include(ctx, out.grid, layer, &shape, area_ref, self.checked_box)?;
                        e.special = Some(Box::new(shape));
                    }
                    LayerKind::Ordinary => {
                        let mask = masks.get(layer);
                        let result = clip(ctx, out.grid, shape, self.area, mask, e)?;
                        e.cut = result.cut.is_some();
                        e.cut_info = result.cut;
                        let checked_box = if e.cut { None } else { self.checked_box };
                        if let Some(shape) = result.shape {
                            let lazy_area: Option<Region>;
                            let area_ref = match (&result.area, &shape) {
                                (Some(r), _) => Some(r),
                                (None, Shape::Region(r)) => Some(r),
                                (None, Shape::Box(_) | Shape::Text(_)) => None,
                                (None, _) if mask.is_none() => {
                                    lazy_area = shape.area(ctx)?;
                                    lazy_area.as_ref()
                                }
                                (None, _) => None,
                            };
                            bounds.include(ctx, out.grid, layer, &shape, area_ref, checked_box)?;
                            out.emit(ctx, layer, &shape, area_ref, checked_box, &e.fields)?;
                            if out.usage.elements > start
                                && e.pin_seq.is_some()
                                && shape.label().is_some()
                            {
                                e.is_pin_label = true;
                            }
                        }
                    }
                }
            }
            Ok(())
        };
        process().map_err(|err| err.at_copy(e.flatten_copy).at_sequence(e.place_seq))?;
        e.physical = start..out.usage.elements;
        Ok(self.event)
    }
}

fn shape_gds_points(shape: &Shape) -> u64 {
    match shape {
        Shape::Box(_) => 5,
        Shape::Polygon(p) => p.points().len() as u64 + 1,
        Shape::Path(p) => p.points().len() as u64,
        Shape::Text(_) => 1,
        Shape::Record(r) => r.points().len() as u64,
        Shape::Region(_) => 0,
    }
}

fn record_special_donor(
    ctx: &mut GeomContext,
    e: &Event,
    layer: &Layer,
    shape: &Shape,
    meta: &mut DonorMeta,
) -> Result<()> {
    if e.pin_seq.is_some() && shape.label().is_some() {
        return Ok(());
    }
    let area = match shape {
        Shape::Region(r) => Some(r.clone()),
        Shape::Polygon(p) if p.points().len() >= usize::from(laylark_geom::MAX_BOUNDARY_POINTS) => {
            match shape.area(ctx)? {
                Some(r) if !r.is_empty(ctx)? => Some(r),
                _ => {
                    meta.has_special_error = true;
                    return Ok(());
                }
            }
        }
        _ => None,
    };
    if let Some(area) = area {
        let mut rings = Vec::new();
        area.visit_boundaries(ctx, |xy| {
            reserve(&mut rings, 1)?;
            let mut ring = Vec::new();
            reserve(&mut ring, xy.len())?;
            ring.extend_from_slice(xy);
            rings.push(ring);
            Ok::<_, LayoutError>(())
        })?;
        for xy in rings {
            let p = Polygon::new(ctx, &xy)?;
            reserve(&mut meta.flat_specials, 1)?;
            meta.flat_specials.push(DonorFlatSpecial {
                flat_ordinal: meta.flat_elements,
                flat_copy: meta.flat_copy_count,
                donor_origin: CopyOrigin { source: e.id(), physical_ordinal: None },
                kind: EventKind::Polygon,
                layer: layer.clone(),
                shape: Shape::Polygon(p),
            });
            meta.flat_copy_count += 1;
            meta.flat_shape_count += 1;
        }
    } else {
        reserve(&mut meta.flat_specials, 1)?;
        meta.flat_specials.push(DonorFlatSpecial {
            flat_ordinal: meta.flat_elements,
            flat_copy: meta.flat_copy_count,
            donor_origin: CopyOrigin { source: e.id(), physical_ordinal: None },
            kind: e.kind,
            layer: layer.clone(),
            shape: shape.clone(),
        });
        meta.flat_copy_count += 1;
        meta.flat_shape_count += 1;
    }
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "per-event donor metadata accounting")]
fn record_ordinary_donor(
    ctx: &mut GeomContext,
    grid: &Grid,
    e: &Event,
    layer: &Layer,
    shape: &Shape,
    area: Option<&Region>,
    checked_box: Option<CheckedBox>,
    range: Range<u64>,
    points: u64,
    meta: &mut DonorMeta,
) -> Result<()> {
    if e.pin_seq.is_some() && shape.label().is_some() {
        return Ok(());
    }
    let count = range.end - range.start;
    if e.fields.props().is_some() {
        meta.has_props = true;
    }
    if (e.kind == EventKind::Record && matches!(shape, Shape::Record(r) if r.text().is_some()))
        || matches!(shape, Shape::Text(t) if !t.is_plain())
    {
        meta.has_text_rec = true;
    }
    if !meta.ordinary_layers.contains(layer) {
        meta.ordinary_layers.insert(layer.clone());
    }
    if let Some((l, d)) = layer.physical() {
        meta.physical_layers.insert(laylark_record::Layer(l, d));
    }
    if shape.label().is_some() && !meta.non_pin_text_layers.contains(layer) {
        meta.non_pin_text_layers.insert(layer.clone());
    }
    if e.kind == EventKind::Box && !e.cut {
        meta.push_box_range(range);
    }
    let is_opaque = match shape {
        Shape::Path(_) => area.is_none(),
        Shape::Polygon(_) => area.is_none(),
        Shape::Record(r) => {
            r.text().is_none()
                && !matches!(r.xy_kind(), Some(XyKind::Box | XyKind::Node))
                && area.is_none()
        }
        _ => false,
    };
    if is_opaque {
        meta.has_opaque = true;
    }
    let kind_idx = match shape {
        Shape::Box(_) | Shape::Polygon(_) | Shape::Region(_) => 0,
        Shape::Path(_) => 1,
        Shape::Text(_) => 2,
        Shape::Record(r) => match r.xy_kind() {
            Some(XyKind::Boundary) => 0,
            Some(XyKind::Path(_)) => 1,
            None => 2,
            Some(XyKind::Box) => 3,
            Some(XyKind::Node) => 4,
        },
    };
    meta.flat_counts[kind_idx] += count;
    meta.flat_elements += count;
    meta.flat_points += points;
    meta.flat_shape_count += count;
    meta.flat_copy_count += count;
    // Update exact DBU bounds and local extent for surviving geometry.
    use laylark_record::{Bounds as DbuBounds, PathEnds, graph::Extent};
    let mut extend_pts = |pts: &[Point]| -> Result<Option<DbuBounds>> {
        let mut b: Option<DbuBounds> = None;
        for p in pts {
            let xy = grid.xy(p)?;
            meta.extend_dbu_point(xy);
            let pb = DbuBounds {
                min: [i64::from(xy[0]), i64::from(xy[1])],
                max: [i64::from(xy[0]), i64::from(xy[1])],
            };
            b = Some(match b {
                None => pb,
                Some(prev) => prev.union(pb),
            });
        }
        Ok(b)
    };
    let elem_extent = match shape {
        Shape::Box(b) => {
            let (lo, hi) = if let Some(CheckedBox([x0, y0, x1, y1])) = checked_box {
                ([x0, y0], [x1, y1])
            } else {
                (grid.xy(b.lower_left())?, grid.xy(b.upper_right())?)
            };
            meta.extend_dbu_bounds([lo, hi]);
            Extent::Known(DbuBounds {
                min: [i64::from(lo[0]), i64::from(lo[1])],
                max: [i64::from(hi[0]), i64::from(hi[1])],
            })
        }
        Shape::Text(t) => {
            let xy = grid.xy(t.position())?;
            meta.extend_dbu_point(xy);
            Extent::Known(DbuBounds {
                min: [i64::from(xy[0]), i64::from(xy[1])],
                max: [i64::from(xy[0]), i64::from(xy[1])],
            })
        }
        Shape::Polygon(p) => extend_pts(p.points())?.map_or(Extent::Empty, Extent::Known),
        Shape::Region(r) => {
            if let Some(b) = r.bbox(ctx)? {
                let lo = grid.xy(b.lower_left())?;
                let hi = grid.xy(b.upper_right())?;
                meta.extend_dbu_bounds([lo, hi]);
                Extent::Known(DbuBounds {
                    min: [i64::from(lo[0]), i64::from(lo[1])],
                    max: [i64::from(hi[0]), i64::from(hi[1])],
                })
            } else {
                Extent::Empty
            }
        }
        Shape::Path(p) => {
            let b = extend_pts(p.points())?;
            let f = p.fields();
            let width = f.width.as_ref().map(|w| grid.encode(w)).transpose()?.unwrap_or(0);
            if width < 0 {
                Extent::Unknown
            } else if let Some(b) = b {
                let ends = match f.pathtype {
                    None | Some(laylark_geom::PathEnd::Flush) => PathEnds::Flush,
                    Some(laylark_geom::PathEnd::Round) => PathEnds::Round,
                    Some(laylark_geom::PathEnd::HalfWidth) => PathEnds::Square,
                    Some(laylark_geom::PathEnd::Custom) => PathEnds::Extended {
                        start: f.bgnext.as_ref().map(|v| grid.encode(v)).transpose()?.unwrap_or(0),
                        end: f.endext.as_ref().map(|v| grid.encode(v)).transpose()?.unwrap_or(0),
                    },
                };
                Extent::Known(b.expanded_path(width, ends))
            } else {
                Extent::Unknown
            }
        }
        Shape::Record(r) => {
            let b = extend_pts(r.points())?;
            match r.xy_kind() {
                Some(XyKind::Path(f)) => {
                    let width = f.width.as_ref().map(|w| grid.encode(w)).transpose()?.unwrap_or(0);
                    if width < 0 {
                        Extent::Unknown
                    } else if let Some(b) = b {
                        let ends = match f.pathtype {
                            None | Some(laylark_geom::PathEnd::Flush) => PathEnds::Flush,
                            Some(laylark_geom::PathEnd::Round) => PathEnds::Round,
                            Some(laylark_geom::PathEnd::HalfWidth) => PathEnds::Square,
                            Some(laylark_geom::PathEnd::Custom) => PathEnds::Extended {
                                start: f
                                    .bgnext
                                    .as_ref()
                                    .map(|v| grid.encode(v))
                                    .transpose()?
                                    .unwrap_or(0),
                                end: f
                                    .endext
                                    .as_ref()
                                    .map(|v| grid.encode(v))
                                    .transpose()?
                                    .unwrap_or(0),
                            },
                        };
                        Extent::Known(b.expanded_path(width, ends))
                    } else {
                        Extent::Unknown
                    }
                }
                _ => b.map_or(Extent::Unknown, Extent::Known),
            }
        }
    };
    meta.flat_local_extent = union_extent(meta.flat_local_extent, elem_extent);
    Ok(())
}

impl Bounds {
    pub(crate) fn finish(self, ctx: &mut GeomContext, grid: &Grid) -> Result<FinishedBounds> {
        let fast_envelope = grid.dbu_fast_fits(ctx)
            && matches!(self.overall, AccCoverage::Empty | AccCoverage::Dbu(_))
            && self
                .by_layer
                .values()
                .all(|v| matches!(v, AccCoverage::Empty | AccCoverage::Dbu(_)));
        let (eager_envelope, dbu_envelope) = if fast_envelope {
            if matches!(self.overall, AccCoverage::Dbu(_)) {
                ctx.work(1)?;
            }
            let mut dbu_envelope = Vec::new();
            reserve(&mut dbu_envelope, self.by_layer.len())?;
            for (layer, acc) in self.by_layer {
                if let AccCoverage::Dbu(db) = acc {
                    ctx.work(1)?;
                    dbu_envelope.push((layer, DbuCoverage::Known(db)));
                }
            }
            (None, dbu_envelope.into_boxed_slice())
        } else {
            let (overall, _) = self.overall.into_coverage(ctx, grid)?;
            let mut by_layer = BTreeMap::new();
            let mut dbu_envelope = Vec::new();
            reserve(&mut dbu_envelope, self.by_layer.len())?;
            for (layer, acc) in self.by_layer {
                let (cov, dbu_cov) = acc.into_coverage(ctx, grid)?;
                if let Some(dbu_cov) = dbu_cov {
                    dbu_envelope.push((layer.clone(), dbu_cov));
                }
                by_layer.insert(layer, cov);
            }
            (Some(Box::new(ContentEnvelope { overall, by_layer })), dbu_envelope.into_boxed_slice())
        };
        let (implicit_exact, implicit_dbu) = match self.implicit {
            None => (None, None),
            Some(AccImplicit::Dbu(db)) => (None, Some(db)),
            Some(AccImplicit::Exact(b)) => (Some(b), None),
        };
        let text_layers: Box<[Layer]> = self.text_layers.into_iter().collect();
        Ok(FinishedBounds {
            text_layers,
            eager_envelope,
            dbu_envelope,
            implicit_exact,
            implicit_dbu,
            unavailable: self.unavailable,
        })
    }

    pub(crate) fn include_dbu(
        &mut self,
        ctx: &mut GeomContext,
        grid: &Grid,
        layer: &Layer,
        b: [i64; 4],
    ) -> Result<()> {
        self.overall.include_dbu(ctx, grid, b)?;
        if let Some(slot) = self.by_layer.get_mut(layer) {
            slot.include_dbu(ctx, grid, b)
        } else {
            self.by_layer.insert(layer.clone(), AccCoverage::Dbu(b));
            Ok(())
        }
    }

    pub(crate) fn include_exact(
        &mut self,
        ctx: &mut GeomContext,
        grid: &Grid,
        layer: &Layer,
        b: Box2,
    ) -> Result<()> {
        if let Some(db) = grid.box2_to_dbu(&b) {
            return self.include_dbu(ctx, grid, layer, db);
        }
        self.overall.include_exact(ctx, grid, b.clone())?;
        if let Some(slot) = self.by_layer.get_mut(layer) {
            slot.include_exact(ctx, grid, b)
        } else {
            self.by_layer.insert(layer.clone(), AccCoverage::Exact(b));
            Ok(())
        }
    }

    pub(crate) fn include_unknown(&mut self, layer: &Layer) {
        self.overall.include_unknown();
        if let Some(slot) = self.by_layer.get_mut(layer) {
            slot.include_unknown();
        } else {
            self.by_layer.insert(layer.clone(), AccCoverage::Unknown);
        }
    }

    fn include_coverage(
        &mut self,
        ctx: &mut GeomContext,
        grid: &Grid,
        layer: &Layer,
        extent: Coverage,
    ) -> Result<()> {
        match extent {
            Coverage::Empty => Ok(()),
            Coverage::Known(b) => self.include_exact(ctx, grid, layer, b),
            Coverage::Unknown => {
                self.include_unknown(layer);
                Ok(())
            }
        }
    }

    fn include_donor_envelope(
        &mut self,
        ctx: &mut GeomContext,
        grid: &Grid,
        donor: &FrozenCell,
        orient: Orient,
        offset_dbu: [i64; 2],
        pose: &Pose,
    ) -> Result<()> {
        let fast = grid.dbu_fast_fits(ctx);
        ctx.work(donor.dbu_envelope.len() as u64 + 1)?;
        for (layer, cov) in &donor.dbu_envelope {
            match cov {
                DbuCoverage::Known(db) if fast => {
                    if let Some(mapped) = map_dbu_box_i64(orient, offset_dbu, None, *db) {
                        self.include_dbu(ctx, grid, layer, mapped)?;
                    } else if let Some(Coverage::Known(b)) =
                        donor.content_envelope().by_layer.get(layer)
                    {
                        let exact = transform_box(ctx, pose, b)?;
                        self.include_exact(ctx, grid, layer, exact)?;
                    }
                }
                DbuCoverage::Known(_) | DbuCoverage::Fallback => {
                    match donor.content_envelope().by_layer.get(layer) {
                        Some(Coverage::Known(b)) => {
                            let exact = transform_box(ctx, pose, b)?;
                            self.include_exact(ctx, grid, layer, exact)?;
                        }
                        Some(Coverage::Unknown) => self.include_unknown(layer),
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn reference(
        &mut self,
        ctx: &mut GeomContext,
        grid: &Grid,
        instance: &Instance,
    ) -> Result<()> {
        let target = instance.target();
        for l in &target.text_layers {
            if !self.text_layers.contains(l) {
                self.text_layers.insert(l.clone());
            }
        }
        let pose = &instance.spec.pose;
        let orient = pose.orient();
        let known = orient.is_some() && !pose.abs_mag && !pose.abs_angle;
        let unit_scale = pose.mag.as_ref().is_none_or(|m| *m == Num::ONE);
        let fast_dbu = if known
            && unit_scale
            && target.grid().dbu() == grid.dbu()
            && grid.dbu_fast_fits(ctx)
        {
            grid.xy_i64(&pose.origin).and_then(|origin| {
                let array = match &instance.spec.array {
                    None => None,
                    Some(a) => {
                        Some((a.cols, a.rows, grid.xy_i64(&a.col_step)?, grid.xy_i64(&a.row_step)?))
                    }
                };
                Some((orient.expect("known orient"), origin, array))
            })
        } else {
            None
        };
        if let Some((orient, origin, array)) = fast_dbu {
            ctx.work(target.dbu_envelope.len() as u64 + 1)?;
            for (layer, cov) in &target.dbu_envelope {
                match cov {
                    DbuCoverage::Known(db) => {
                        if let Some(mapped) = map_dbu_box_i64(orient, origin, array, *db) {
                            self.include_dbu(ctx, grid, layer, mapped)?;
                        } else if let Some(Coverage::Known(b)) =
                            target.content_envelope().by_layer.get(layer)
                        {
                            let exact = instance.map_bounds(ctx, b)?;
                            self.include_exact(ctx, grid, layer, exact)?;
                        }
                    }
                    DbuCoverage::Fallback => match target.content_envelope().by_layer.get(layer) {
                        Some(Coverage::Known(b)) => {
                            let exact = instance.map_bounds(ctx, b)?;
                            self.include_exact(ctx, grid, layer, exact)?;
                        }
                        Some(Coverage::Unknown) => self.include_unknown(layer),
                        _ => {}
                    },
                }
            }
            if target.is_unavailable() {
                self.unavailable = true;
            } else if let Some(db) = target.dbu_bbox_opt() {
                if let Some(mapped) = map_dbu_box_i64(orient, origin, array, db) {
                    self.add_dbu(ctx, grid, mapped)?;
                } else if let Some(b) = target.bbox_opt() {
                    let exact = instance.map_bounds(ctx, b)?;
                    self.add(ctx, grid, exact)?;
                }
            } else if let Some(b) = target.bbox_opt() {
                let exact = instance.map_bounds(ctx, b)?;
                self.add(ctx, grid, exact)?;
            }
            return Ok(());
        }
        for (layer, extent) in &target.content_envelope().by_layer {
            let mapped = match extent {
                Coverage::Empty => continue,
                Coverage::Known(b) if known => Coverage::Known(instance.map_bounds(ctx, b)?),
                _ => Coverage::Unknown,
            };
            self.include_coverage(ctx, grid, layer, mapped)?;
        }
        if pose.abs_mag || pose.abs_angle {
            self.unavailable = true;
            return Ok(());
        }
        match instance.extent(ctx) {
            Ok(Some(b)) => self.add(ctx, grid, b)?,
            Ok(None) => {}
            Err(e) if e.is(codes::E8_9) => self.unavailable = true,
            Err(e) => return Err(e),
        }
        Ok(())
    }

    pub(crate) fn add_dbu(
        &mut self,
        ctx: &mut GeomContext,
        grid: &Grid,
        b: [i64; 4],
    ) -> Result<()> {
        match &mut self.implicit {
            None => self.implicit = Some(AccImplicit::Dbu(b)),
            Some(AccImplicit::Dbu(cur)) => {
                cur[0] = cur[0].min(b[0]);
                cur[1] = cur[1].min(b[1]);
                cur[2] = cur[2].max(b[2]);
                cur[3] = cur[3].max(b[3]);
            }
            Some(AccImplicit::Exact(cur)) => {
                let exact = grid.dbu_to_box2(ctx, b)?;
                *cur = union_box(ctx, cur, &exact)?;
            }
        }
        Ok(())
    }

    pub(crate) fn add(&mut self, ctx: &mut GeomContext, grid: &Grid, b: Box2) -> Result<()> {
        if let Some(db) = grid.box2_to_dbu(&b) {
            return self.add_dbu(ctx, grid, db);
        }
        match &mut self.implicit {
            None => self.implicit = Some(AccImplicit::Exact(b)),
            Some(AccImplicit::Dbu(cur)) => {
                let prev = grid.dbu_to_box2(ctx, *cur)?;
                self.implicit = Some(AccImplicit::Exact(union_box(ctx, &prev, &b)?));
            }
            Some(AccImplicit::Exact(cur)) => *cur = union_box(ctx, cur, &b)?,
        }
        Ok(())
    }

    pub(crate) fn include(
        &mut self,
        ctx: &mut GeomContext,
        grid: &Grid,
        layer: &Layer,
        shape: &Shape,
        area: Option<&Region>,
        checked_box: Option<CheckedBox>,
    ) -> Result<()> {
        let physical = layer.kind() == LayerKind::Ordinary;
        if shape.label().is_some() {
            if !self.text_layers.contains(layer) {
                self.text_layers.insert(layer.clone());
            }
            return Ok(());
        }
        if let Shape::Record(r) = shape
            && shape.pass_through()
        {
            if physical && matches!(r.xy_kind(), Some(XyKind::Box)) {
                let b = r.xy_bounds(ctx)?;
                self.add(ctx, grid, b)?;
            }
            return Ok(());
        }
        if matches!(shape, Shape::Box(_))
            && let Some(CheckedBox([x0, y0, x1, y1])) = checked_box
        {
            if x0 < x1 && y0 < y1 {
                let db = [i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1)];
                if physical {
                    self.add_dbu(ctx, grid, db)?;
                }
                self.include_dbu(ctx, grid, layer, db)?;
            }
            return Ok(());
        }
        let extent = if let Shape::Box(b) = shape {
            if !b.is_degenerate() { Coverage::Known(b.clone()) } else { Coverage::Empty }
        } else if let Some(r) = area {
            r.bbox(ctx)?.map_or(Coverage::Empty, Coverage::Known)
        } else if let Some(view) = shape.outline(ctx)? {
            match view.class() {
                PathClass::P1 | PathClass::P7 => {
                    self.unavailable |= physical;
                    Coverage::Unknown
                }
                PathClass::P2 | PathClass::P6 => {
                    let Some(b) = view.bbox(ctx, Some(grid.step()))? else { return Ok(()) };
                    if shape.path_width_zero() {
                        if physical {
                            self.add(ctx, grid, b)?;
                        }
                        return Ok(());
                    }
                    Coverage::Known(b)
                }
                _ => unreachable!("convertible paths have a region"),
            }
        } else {
            self.unavailable |= physical;
            match shape {
                Shape::Polygon(p) => Coverage::Known(p.bbox(ctx)?),
                Shape::Record(r) => Coverage::Known(r.xy_bounds(ctx)?),
                _ => Coverage::Unknown,
            }
        };
        if physical && let Coverage::Known(b) = &extent {
            self.add(ctx, grid, b.clone())?;
        }
        self.include_coverage(ctx, grid, layer, extent)
    }
}

#[derive(Default)]
struct Mask {
    union: Region,
    sources: Vec<(PlacementId, Region)>,
}

impl Mask {
    fn cut(
        &self,
        ctx: &mut GeomContext,
        detail: CutDetail,
        mut hits: impl FnMut(&mut GeomContext, &Region) -> laylark_geom::GeomResult<bool>,
    ) -> Result<Box<Cut>> {
        let mut negatives = Vec::new();
        for (id, region) in &self.sources {
            if hits(ctx, region)? {
                reserve(&mut negatives, 1)?;
                negatives.push(*id);
            }
        }
        Ok(Box::new(Cut { negatives, detail }))
    }
}

struct Retained {
    shape: Option<Shape>,
    area: Option<Region>,
    cut: Option<Box<Cut>>,
}

fn clip(
    ctx: &mut GeomContext,
    grid: &Grid,
    shape: Shape,
    area: Option<Region>,
    mask: Option<&Mask>,
    event: &Event,
) -> Result<Retained> {
    let mut kept = Retained { shape: Some(shape), area, cut: None };
    let Some(mask) = mask else { return Ok(kept) };
    let shape = kept.shape.as_ref().expect("placed shape");
    if shape.pass_through() {
        return Ok(kept);
    }
    if let Some((position, text)) = shape.label() {
        if interior(ctx, &mask.union, position)? {
            kept.cut = Some(mask.cut(
                ctx,
                CutDetail::LabelDeleted { position: position.clone(), text: Arc::from(text) },
                |ctx, n| n.contains_point(ctx, position),
            )?);
            kept.shape = None;
        }
        return Ok(kept);
    }
    if let Some(view) = shape.outline(ctx)?
        && view.class() == PathClass::P6
    {
        if view.intersects_interior(ctx, &mask.union)? {
            return Err(LayoutError::invalid(
                codes::E8_5,
                "negative intersects an irrational diagonal path",
            ));
        }
        return Ok(kept);
    }
    if kept.area.is_none() {
        kept.area = shape.area(ctx)?;
    }
    let Some(r) = &kept.area else {
        return Err(LayoutError::invalid(codes::E8_4, "opaque geometry on a masked layer"));
    };
    if r.intersects(ctx, &mask.union)? {
        if matches!(shape, Shape::Record(_)) {
            return Err(LayoutError::invalid(
                codes::E8_4,
                "negative would alter a single-record shape",
            ));
        }
        let remaining = r.difference(ctx, &mask.union)?;
        let fully_cut = remaining.is_empty(ctx)?;
        if fully_cut && event.net.is_some() && event.pin_seq.is_none() {
            return Err(LayoutError::invalid(codes::E8_6, "negative erased a net placement"));
        }
        grid.vertices(ctx, &remaining, true)?;
        let detail = CutDetail::Area {
            before: r.bbox(ctx)?.expect("interior hit"),
            surviving_area: remaining.area(ctx)?,
            fully_cut,
        };
        kept.cut = Some(mask.cut(ctx, detail, |ctx, n| r.intersects(ctx, n))?);
        kept.shape = Some(Shape::Region(remaining.clone()));
        kept.area = Some(remaining);
    }
    Ok(kept)
}

// I-04 contains_point includes the boundary. Test the union contour, not each mask.
pub(crate) fn interior(ctx: &mut GeomContext, mask: &Region, p: &Point) -> Result<bool> {
    if !mask.contains_point(ctx, p)? {
        return Ok(false);
    }
    for (a, b) in mask.contours(ctx)?.edges() {
        ctx.work(1)?;
        if a.min(b) <= p && p <= a.max(b) && cross(ctx, a, b, p)?.is_zero() {
            return Ok(false);
        }
    }
    Ok(true)
}
