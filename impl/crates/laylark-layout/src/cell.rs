use crate::{
    Anchor, Budget, Charge, Instance, PlacementId, Pose, ReadContext, Reference,
    VirtualFlattenInstance, VirtualFlattenSpan, VirtualFlattenSpecial,
    instance::union_box,
    reserve,
    virtual_flatten::{
        DonorFlatInstance, DonorFlatSpecial, DonorMeta, map_dbu_box_i64, offset_to_dbu,
        transform_box, transform_dbu_bounds, transform_extent, union_extent,
    },
};
use laylark_geom::{Orient, PathClass, Polygon, RecordFields, XyKind};
use laylark_num::Num;
pub(crate) mod external;
use std::sync::{Arc, OnceLock};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use laylark_diag::{Diagnostic, Loc, OtherCode, Value, codes};
use laylark_geom::{Box2, GeomContext, Point, Region, cross};
use laylark_record::{Hash, Segment};

use crate::{
    Grid, Layer, LayerKind, LayoutError, Pin, Result, Shape,
    grid::CheckedBox,
    output::{Elements, RefDbu},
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
    pub cell_source: Option<CellSource>,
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
/// Contiguous plain, uncut, unfielded ordinary-layer boxes coalesce into compact runs
/// instead of retaining ~296 B `Event` structs per placement in RAM.
#[derive(Debug)]
pub enum EventRun {
    /// Contiguous run of plain uncut ordinary-layer boxes on a single layer (`plain_layers[layer_idx]`).
    PlainBoxes {
        first_seq: u64,
        first_phys: u64,
        count: u64,
        layer_idx: u32,
    },
    /// Contiguous run of plain uncut ordinary-layer boxes across alternating layers (2 B/box).
    PlainBoxMixed {
        first_seq: u64,
        first_phys: u64,
        layers: Vec<u16>,
    },
    /// Full event record for references, flattens, pins, cuts, nets, non-box shapes,
    /// special/negative layers, external imports, or fielded shapes.
    Full(Box<Event>),
}

impl EventRun {
    pub fn plain_span(&self) -> Option<(u64, u64, u64)> {
        match self {
            Self::PlainBoxes { first_seq, first_phys, count, .. } => {
                Some((*first_seq, *first_phys, *count))
            }
            Self::PlainBoxMixed { first_seq, first_phys, layers } => {
                Some((*first_seq, *first_phys, layers.len() as u64))
            }
            Self::Full(_) => None,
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
            Self::PlainBoxes { first_seq, count, .. } => first_seq + count,
            Self::PlainBoxMixed { first_seq, layers, .. } => first_seq + layers.len() as u64,
            Self::Full(e) => e.place_seq + 1,
        }
    }

    pub fn phys_end(&self) -> u64 {
        match self {
            Self::PlainBoxes { first_phys, count, .. } => first_phys + count,
            Self::PlainBoxMixed { first_phys, layers, .. } => first_phys + layers.len() as u64,
            Self::Full(e) => e.physical.end,
        }
    }

    pub(crate) fn plain_layer_idx(&self, offset: usize) -> Option<u32> {
        match self {
            Self::PlainBoxes { layer_idx, .. } => Some(*layer_idx),
            Self::PlainBoxMixed { layers, .. } => layers.get(offset).map(|&i| u32::from(i)),
            Self::Full(_) => None,
        }
    }
}

pub(crate) struct EventLog {
    plain_layers: Vec<Layer>,
    runs: Vec<EventRun>,
    total_events: u64,
    materialized: OnceLock<Vec<Event>>,
}

impl EventLog {
    fn new(plain_layers: Vec<Layer>) -> Self {
        Self { plain_layers, runs: Vec::new(), total_events: 0, materialized: OnceLock::new() }
    }

    pub(crate) fn from_events(events: Vec<Event>) -> Result<Self> {
        let total_events = events.len() as u64;
        let mut runs = Vec::new();
        reserve(&mut runs, events.len())?;
        for e in events {
            runs.push(EventRun::Full(Box::new(e)));
        }
        Ok(Self { plain_layers: Vec::new(), runs, total_events, materialized: OnceLock::new() })
    }

    fn push_full(&mut self, event: Event) -> Result<()> {
        reserve(&mut self.runs, 1)?;
        self.runs.push(EventRun::Full(Box::new(event)));
        self.total_events += 1;
        Ok(())
    }

    fn push_plain_box(&mut self, seq: u64, phys: u64, layer_idx: u32) -> Result<()> {
        match self.runs.last_mut() {
            Some(EventRun::PlainBoxes { first_seq, first_phys, count, layer_idx: prev })
                if *first_seq + *count == seq && *first_phys + *count == phys =>
            {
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
                        EventRun::PlainBoxMixed { first_seq: fs, first_phys: fp, layers };
                    self.total_events += 1;
                    return Ok(());
                }
            }
            Some(EventRun::PlainBoxMixed { first_seq, first_phys, layers })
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
        self.runs.push(EventRun::PlainBoxes {
            first_seq: seq,
            first_phys: phys,
            count: 1,
            layer_idx,
        });
        self.total_events += 1;
        Ok(())
    }

    fn len(&self) -> u64 {
        self.total_events
    }

    fn expand(&self) -> Vec<Event> {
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
                EventRun::Full(e) => out.push((**e).clone()),
            }
        }
        out
    }

    fn events_slice(&self) -> &[Event] {
        self.materialized.get_or_init(|| self.expand())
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

pub struct CellBuilder {
    budget: Budget,
    interface: Interface,
    info: CellInfo,
    pub(crate) grid: Grid,
    limits: Limits,
    pins: Pins,
    rendering: Option<u64>,
    declarations: Vec<(Box2, Loc)>,
    pub(crate) plain_layers: Vec<Layer>,
    pub(crate) pending: Vec<PendingEntry>,
}

impl CellBuilder {
    pub fn new(mut info: CellInfo, grid: Grid, limits: Limits) -> Self {
        if info.cell_source.is_none() {
            info.check_flatten = false;
        }
        Self {
            budget: Budget::default(),
            interface: Interface::default(),
            info,
            grid,
            limits,
            pins: Pins::default(),
            rendering: None,
            declarations: Vec::new(),
            plain_layers: Vec::new(),
            pending: Vec::new(),
        }
    }
    pub fn with_budget(
        info: CellInfo,
        grid: Grid,
        limits: Limits,
        accept: impl FnMut(Charge) -> bool + Send + 'static,
    ) -> Result<Self> {
        Ok(Self { budget: Budget::new(accept)?, ..Self::new(info, grid, limits) })
    }
    pub fn at(mut self, site: Loc) -> Self {
        self.interface.site = Some(site);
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
        let live = usize::try_from(handle.id().place_seq)
            .ok()
            .and_then(|i| self.pending.get(i))
            .and_then(|entry| match entry {
                PendingEntry::Full(item) => item.event.instance.as_ref(),
                PendingEntry::PlainBox { .. } => None,
            });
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
        let (n, b, a, o, m, scoped, pl) = (
            self.pending.len(),
            self.declarations.len(),
            self.interface.anchors.len(),
            self.interface.obstructions.len(),
            self.interface.marks.len(),
            self.interface.scoped.len(),
            self.plain_layers.len(),
        );
        let result = op(self);
        if result.is_err() {
            for entry in self.pending.drain(n..).rev() {
                if let PendingEntry::Full(item) = entry
                    && let Some((name, _)) = item.event.access
                {
                    let pins = self.pins.by_name.get_mut(&name).expect("registered access");
                    pins.pop();
                    if pins.is_empty() {
                        self.pins.by_name.remove(&name);
                        self.pins.names.pop();
                    }
                }
            }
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
        reserve(&mut self.pending, 1)?;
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
            self.pending.push(PendingEntry::PlainBox { layer_idx, coords });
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
        self.pending.push(PendingEntry::Full(Box::new(item)));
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
        self.pending.push(PendingEntry::Full(Box::new(Pending {
            event,
            shape: None,
            area: None,
            copies: Vec::new(),
            virtual_flatten: None,
            checked_box: None,
        })));
        Ok(instance)
    }

    fn check_grid(&self, target: &FrozenCell) -> Result<()> {
        if target.grid() != &self.grid {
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
        if donor.info.cell_source.is_none()
            || donor.instances().any(|r| r.spec.pose.abs_mag || r.spec.pose.abs_angle)
        {
            return Err(LayoutError::invalid(
                codes::E9_5,
                "external or absolute reference cannot be flattened",
            ));
        }
        let orient = pose.orient().expect("validated orthogonal pose");
        let eligible = self.rendering.is_none()
            && !donor.meta.has_props
            && !donor.meta.has_opaque
            && !donor.meta.has_text_rec
            && !donor.meta.has_special_error
            && donor.meta.flat_shape_count > 0
            && self.grid.on_grid(&pose.origin.x)
            && self.grid.on_grid(&pose.origin.y)
            && offset_to_dbu(&self.grid, &pose.origin).is_some_and(|offset_dbu| {
                donor
                    .meta
                    .dbu_bounds
                    .is_none_or(|b| transform_dbu_bounds(orient, offset_dbu, b).is_some())
            });
        if !eligible {
            return self.flatten(read, &donor, pose);
        }
        let offset_dbu = offset_to_dbu(&self.grid, &pose.origin).expect("checked offset_dbu");
        let seq = self.next_sequence();
        // Pre-validate and copy any sub-references and special shapes before committing.
        // Any E10-3/E8-1/E8-2 on sub-references or specials falls back to exact physical ordering.
        let mut instances = Vec::new();
        let mut specials = Vec::new();
        let mut ok = true;
        if !donor.meta.flat_instances.is_empty() {
            reserve(&mut instances, donor.meta.flat_instances.len())?;
            for item in &donor.meta.flat_instances {
                self.budget.accept(Charge::RawBytes(256))?;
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
        if ok && !donor.meta.flat_specials.is_empty() {
            let transform = pose.orthogonal()?;
            reserve(&mut specials, donor.meta.flat_specials.len())?;
            for item in &donor.meta.flat_specials {
                self.budget.accept(Charge::RawBytes(256))?;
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
            return self.flatten(read, &donor, pose);
        }
        let seq = self.sequence()?;
        self.pending.push(PendingEntry::Full(Box::new(Pending {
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
        })));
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
        if donor.info.cell_source.is_none()
            || donor.instances().any(|r| r.spec.pose.abs_mag || r.spec.pose.abs_angle)
        {
            return Err(LayoutError::invalid(
                codes::E9_5,
                "external or absolute reference cannot be flattened",
            ));
        }
        let seq = self.sequence()?;
        let copies = self.stage_physical_flatten(read, donor, pose, seq)?;
        self.pending.push(PendingEntry::Full(Box::new(Pending {
            event: Event::new(seq, EventKind::Flatten, self.rendering),
            shape: None,
            area: None,
            copies,
            virtual_flatten: None,
            checked_box: None,
        })));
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
            cell.pending.push(PendingEntry::Full(Box::new(Pending {
                event,
                shape: None,
                area: None,
                copies: Vec::new(),
                virtual_flatten: None,
                checked_box: None,
            })));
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
        for entry in &self.pending {
            let PendingEntry::Full(item) = entry else { continue };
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
        for entry in &mut pending {
            let PendingEntry::Full(item) = entry else { continue };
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
        let mut out = Elements::new(&self.grid, self.limits, save, &mut self.budget);
        let mut event_log = EventLog::new(plain_layers);
        let mut virtual_flattens = Vec::new();
        let mut preceding_virtual = 0_u64;
        let mut bounds = Bounds::default();
        let mut meta = DonorMeta::default();
        let default_fields = RecordFields::default();
        for (seq_idx, entry) in pending.into_iter().enumerate() {
            let start = out.usage.elements;
            let mut item = match entry {
                PendingEntry::PlainBox { layer_idx, coords: [x0, y0, x1, y1] } => {
                    let seq = seq_idx as u64;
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
                                let db = [
                                    i64::from(x0),
                                    i64::from(y0),
                                    i64::from(x1),
                                    i64::from(y1),
                                ];
                                bounds.add_dbu(ctx, &self.grid, db)?;
                                bounds.include_dbu(ctx, &self.grid, layer, db)?;
                            }
                            out.boundary_dbu(
                                phys_layer,
                                &[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]],
                                &default_fields,
                            )?;
                            let end = out.usage.elements;
                            if !meta.ordinary_layers.contains(layer) {
                                meta.ordinary_layers.insert(layer.clone());
                            }
                            meta.physical_layers.insert(phys_layer);
                            meta.push_box_range(start..end);
                            meta.flat_counts[0] += 1;
                            meta.flat_elements += 1;
                            meta.flat_points += 5;
                            meta.flat_shape_count += 1;
                            meta.flat_copy_count += 1;
                            meta.extend_dbu_bounds([[x0, y0], [x1, y1]]);
                            meta.flat_local_extent = union_extent(
                                meta.flat_local_extent,
                                laylark_record::graph::Extent::Known(laylark_record::Bounds {
                                    min: [i64::from(x0), i64::from(y0)],
                                    max: [i64::from(x1), i64::from(y1)],
                                }),
                            );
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
                let add_elements = vf.donor.meta.flat_elements;
                let add_points = vf.donor.meta.flat_points;
                if add_elements > self.limits.elements.saturating_sub(out.usage.elements) {
                    return Err(LayoutError::limit("elements", self.limits.elements));
                }
                if add_points > self.limits.points.saturating_sub(out.usage.points) {
                    return Err(LayoutError::limit("points", self.limits.points));
                }
                out.usage.elements += add_elements;
                out.usage.points += add_points;
                let end = out.usage.elements;
                let base_flat_ordinal = meta.flat_elements;
                let base_flat_copy = meta.flat_copy_count;
                let mut special_copy_positions = Vec::new();
                if !vf.specials.is_empty() {
                    reserve(&mut special_copy_positions, vf.specials.len())?;
                }
                for inst in &mut vf.instances {
                    out.budget.accept(Charge::RawBytes(192))?;
                    let local_ord = inst.parent_ordinal;
                    inst.parent_ordinal = start + local_ord;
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
                for spec in &mut vf.specials {
                    out.budget.accept(Charge::RawBytes(192))?;
                    let local_off = spec.parent_offset;
                    spec.parent_offset = start + local_off;
                    special_copy_positions.push(spec.flatten_copy);
                    reserve(&mut meta.flat_specials, 1)?;
                    meta.flat_specials.push(DonorFlatSpecial {
                        flat_ordinal: base_flat_ordinal + local_off,
                        flat_copy: base_flat_copy + spec.flatten_copy,
                        donor_origin: CopyOrigin {
                            source: PlacementId {
                                place_seq: item.event.place_seq,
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
                // Update parent bounds and donor metadata in O(layers).
                for l in &vf.donor.meta.non_pin_text_layers {
                    if !bounds.text_layers.contains(l) {
                        bounds.text_layers.insert(l.clone());
                    }
                    if !meta.non_pin_text_layers.contains(l) {
                        meta.non_pin_text_layers.insert(l.clone());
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
                if vf.donor.meta.implicit_unavailable {
                    bounds.unavailable = true;
                }
                if self.grid.dbu_fast_fits(ctx)
                    && let Some(db) = vf.donor.meta.implicit_dbu_bbox
                    && let Some(mapped) = map_dbu_box_i64(vf.orient, vf.offset_dbu, None, db)
                {
                    bounds.add_dbu(ctx, &self.grid, mapped)?;
                } else if let Some(b) = &vf.donor.meta.implicit_bbox {
                    let tb = transform_box(ctx, &vf.pose, b)?;
                    bounds.add(ctx, &self.grid, tb)?;
                }
                for l in &vf.donor.meta.ordinary_layers {
                    if !meta.ordinary_layers.contains(l) {
                        meta.ordinary_layers.insert(l.clone());
                    }
                }
                meta.physical_layers.extend(vf.donor.meta.physical_layers.iter().copied());
                if let Some(db) = vf.donor.meta.dbu_bounds
                    && let Some(tdb) = transform_dbu_bounds(vf.orient, vf.offset_dbu, db)
                {
                    meta.extend_dbu_bounds(tdb);
                }
                meta.flat_local_extent = union_extent(
                    meta.flat_local_extent,
                    transform_extent(vf.orient, vf.offset_dbu, vf.donor.meta.flat_local_extent),
                );
                meta.flat_elements += add_elements;
                meta.flat_points += add_points;
                meta.flat_shape_count += vf.donor.meta.flat_shape_count;
                meta.flat_copy_count += vf.donor.meta.flat_copy_count;
                for (dst, &src) in meta.flat_counts.iter_mut().zip(&vf.donor.meta.flat_counts) {
                    *dst += src;
                }
                let span_idx = virtual_flattens.len();
                out.budget.accept(Charge::RawBytes(128))?;
                reserve(&mut virtual_flattens, 1)?;
                let copy_count = vf.donor.meta.flat_copy_count;
                let shape_count = vf.donor.meta.flat_shape_count;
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
                event_log.push_full(item.event)?;
            } else if item.event.kind == EventKind::Flatten {
                reserve(&mut item.event.copies, item.copies.len())?;
                for copy in item.copies {
                    item.event.copies.push(copy.seal(
                        ctx,
                        &masks,
                        &mut bounds,
                        &mut out,
                        &mut meta,
                    )?);
                }
                item.event.physical = start..out.usage.elements;
                event_log.push_full(item.event)?;
            } else {
                event_log.push_full(item.seal(ctx, &masks, &mut bounds, &mut out, &mut meta)?)?;
            }
        }
        let FinishedBounds { text_layers, envelope, dbu_envelope, implicit, implicit_dbu, unavailable: implicit_unavailable } =
            bounds.finish(ctx, &self.grid)?;
        let bbox = match self.declarations.last() {
            Some((b, _)) => Some(self.grid.outward(ctx, b)?),
            None => implicit.as_ref().map(|b| self.grid.outward(ctx, b)).transpose()?,
        };
        let dbu_bbox = bbox.as_ref().and_then(|b| self.grid.box2_to_dbu(b));
        let unavailable = self.declarations.is_empty() && implicit_unavailable;
        meta.implicit_bbox = implicit;
        meta.implicit_dbu_bbox = implicit_dbu;
        meta.implicit_unavailable = implicit_unavailable;
        let usage = Usage { placements: event_log.len(), ..out.usage };
        let segment = out.builder.finish()?;
        Ok(FrozenCell {
            text_layers,
            envelope,
            dbu_envelope,
            dbu_bbox,
            interface: self.interface,
            info: self.info,
            grid: self.grid,
            pins: self.pins,
            declarations: self.declarations,
            events: event_log,
            bbox,
            unavailable,
            segment,
            usage,
            virtual_flattens,
            meta,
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
    for (layer, mask) in masks {
        if !vf.donor.meta.ordinary_layers.contains(layer) {
            continue;
        }
        if vf.donor.meta.non_pin_text_layers.contains(layer) {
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

/// Immutable structure. Physical geometry lives in the segment and its caller-owned pages.
pub struct FrozenCell {
    text_layers: BTreeSet<Layer>,
    envelope: ContentEnvelope,
    dbu_envelope: Vec<(Layer, DbuCoverage)>,
    dbu_bbox: Option<[i64; 4]>,
    pub(crate) interface: Interface,
    info: CellInfo,
    grid: Grid,
    pins: Pins,
    declarations: Vec<(Box2, Loc)>,
    events: EventLog,
    bbox: Option<Box2>,
    unavailable: bool,
    segment: Segment,
    usage: Usage,
    virtual_flattens: Vec<VirtualFlattenSpan>,
    pub(crate) meta: DonorMeta,
}

// Release the placement DAG iteratively, including references in flatten copies
// and virtual flatten donor graphs.
impl Drop for FrozenCell {
    fn drop(&mut self) {
        let mut cells: Vec<FrozenCell> = Vec::new();
        let drain_cell = |cell: &mut FrozenCell, cells: &mut Vec<FrozenCell>| {
            for span in std::mem::take(&mut cell.virtual_flattens) {
                for inst in span.instances {
                    if let Some(target) = Arc::into_inner(inst.instance.target) {
                        cells.push(target);
                    }
                }
                if let Some(donor) = Arc::into_inner(span.donor) {
                    cells.push(donor);
                }
            }
            for inst in std::mem::take(&mut cell.meta.flat_instances) {
                if let Some(target) = Arc::into_inner(inst.instance.target) {
                    cells.push(target);
                }
            }
            let mut events = Vec::new();
            for run in std::mem::take(&mut cell.events.runs) {
                if let EventRun::Full(ev) = run {
                    events.push(*ev);
                }
            }
            if let Some(mat) = cell.events.materialized.take() {
                events.extend(mat);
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
    pub fn anchor(&self, name: &str) -> Option<&Anchor> {
        self.interface.anchors.iter().find(|(n, _)| n == name).map(|(_, a)| a)
    }
    pub fn annotations(&self) -> &[Arc<[u8]>] {
        &self.interface.marks
    }
    pub fn placement_annotations(&self) -> &[(PlacementId, Arc<[u8]>)] {
        &self.interface.scoped
    }
    pub(crate) fn has_content(&self, layer: &Layer, text: bool) -> bool {
        if text {
            self.text_layers.contains(layer)
        } else {
            self.envelope.by_layer.contains_key(layer)
        }
    }
    pub fn content_envelope(&self) -> &ContentEnvelope {
        &self.envelope
    }
    pub fn declared_bbox(&self) -> Option<&Box2> {
        if self.declarations.is_empty() { None } else { self.bbox.as_ref() }
    }
    pub fn anchors(&self) -> &[(String, Anchor)] {
        &self.interface.anchors
    }
    pub fn obstructions(&self) -> &[(Layer, Region)] {
        &self.interface.obstructions
    }
    pub fn virtual_flattens(&self) -> &[VirtualFlattenSpan] {
        &self.virtual_flattens
    }
    pub fn pin_label_ordinals(&self) -> &[u64] {
        &self.meta.pin_label_ordinals
    }
    pub fn box_ordinals(&self) -> &[Range<u64>] {
        &self.meta.box_ordinals
    }
    pub fn flat_counts(&self) -> [u64; 7] {
        self.meta.flat_counts
    }
    pub fn physical_layers(&self) -> impl Iterator<Item = laylark_record::Layer> + '_ {
        self.meta.physical_layers.iter().copied()
    }
    pub fn flat_local_extent(&self) -> laylark_record::graph::Extent {
        self.meta.flat_local_extent
    }
    pub fn flatten_copy_origin(&self, place_seq: u64, copy_index: u64) -> Option<CopyOrigin> {
        let e = self.events.event_at_seq(place_seq)?;
        if let Some(span_idx) = e.virtual_span {
            let span = &self.virtual_flattens[span_idx];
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
        let idx =
            self.virtual_flattens.partition_point(|s| s.virtual_ordinal_range.end <= gds_ordinal);
        if let Some(span) = self.virtual_flattens.get(idx) {
            if span.virtual_ordinal_range.contains(&gds_ordinal) {
                return None;
            }
            Some(gds_ordinal - span.preceding_virtual_elements)
        } else {
            let skipped = self.virtual_flattens.last().map_or(0, |s| {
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
    /// Look up an uncompressed `EventRun::Full` event by its `place_seq`.
    ///
    /// Returns `None` for sequence numbers stored inside compressed plain-box runs
    /// (`EventRun::PlainBoxes` / `EventRun::PlainBoxMixed`), which retain no per-event
    /// `Event` record beyond what `event_runs()` and `plain_layer()` expose.
    pub fn event_at_seq(&self, place_seq: u64) -> Option<&Event> {
        self.events.event_at_seq(place_seq)
    }
    /// Iterate all non-plain `Event` items (skipping compact plain-box runs in O(1)).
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
    pub fn instances(&self) -> impl DoubleEndedIterator<Item = &Instance> {
        enum Iter<'a> {
            One(Option<&'a Instance>),
            Copies(std::slice::Iter<'a, Event>),
            Virtual(std::slice::Iter<'a, VirtualFlattenInstance>),
        }
        impl<'a> Iterator for Iter<'a> {
            type Item = &'a Instance;
            fn next(&mut self) -> Option<Self::Item> {
                match self {
                    Self::One(opt) => opt.take(),
                    Self::Copies(it) => it.find_map(|c| c.instance.as_deref()),
                    Self::Virtual(it) => it.next().map(|v| &v.instance),
                }
            }
        }
        impl DoubleEndedIterator for Iter<'_> {
            fn next_back(&mut self) -> Option<Self::Item> {
                match self {
                    Self::One(opt) => opt.take(),
                    Self::Copies(it) => {
                        it.rfind(|c| c.instance.is_some()).and_then(|c| c.instance.as_deref())
                    }
                    Self::Virtual(it) => it.next_back().map(|v| &v.instance),
                }
            }
        }
        self.events.runs.iter().filter_map(EventRun::as_full).flat_map(|e| {
            if let Some(idx) = e.virtual_span {
                Iter::Virtual(self.virtual_flattens[idx].instances.iter())
            } else if e.kind == EventKind::Flatten {
                Iter::Copies(e.copies.iter())
            } else {
                Iter::One(e.instance.as_deref())
            }
        })
    }
    /// Canonical STRNAME identity for output, merging and selection.
    pub fn name_bytes(&self) -> &[u8] {
        self.external().map_or(self.info.name.as_bytes(), |x| &x.final_name)
    }
    pub fn external(&self) -> Option<&external::ExternalIdentity> {
        self.interface.external.as_ref()
    }
    pub fn strclass(&self) -> Option<u16> {
        self.interface.strclass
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
        self.events.events_slice()
    }
    pub fn segment(&self) -> &Segment {
        &self.segment
    }
    pub fn usage(&self) -> Usage {
        self.usage
    }
    pub fn declarations(&self) -> &[(Box2, Loc)] {
        &self.declarations
    }
    pub fn pins(&self, name: &str) -> Option<&[Pin]> {
        self.pins.by_name.get(name).map(Vec::as_slice)
    }
    pub fn pin_names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.pins.names.iter().map(String::as_str)
    }
    /// Alignment box only. Spatial queries must use page bounds and logical shapes.
    pub fn bbox(&self) -> Result<Option<&Box2>> {
        if self.unavailable {
            return Err(LayoutError::invalid(codes::E8_9, "uncomputable implicit bbox"));
        }
        Ok(self.bbox.as_ref())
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

    fn into_coverage(self, ctx: &mut GeomContext, grid: &Grid) -> Result<(Coverage, Option<DbuCoverage>)> {
        match self {
            Self::Empty => Ok((Coverage::Empty, None)),
            Self::Dbu(db) => Ok((Coverage::Known(grid.dbu_to_box2(ctx, db)?), Some(DbuCoverage::Known(db)))),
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
    pub(crate) text_layers: BTreeSet<Layer>,
    pub(crate) envelope: ContentEnvelope,
    pub(crate) dbu_envelope: Vec<(Layer, DbuCoverage)>,
    pub(crate) implicit: Option<Box2>,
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
        meta: &mut DonorMeta,
    ) -> Result<Event> {
        let start = out.usage.elements;
        let points_before = out.usage.points;
        let e = &mut self.event;
        let process = || -> Result<()> {
            if let Some(r) = &e.instance {
                bounds.reference(ctx, out.grid, r)?;
                match out.reference(r)? {
                    RefDbu::ARef(pts) => {
                        for p in pts {
                            meta.extend_dbu_point(p);
                        }
                        meta.flat_counts[6] += 1;
                    }
                    RefDbu::SRef(origin) => {
                        meta.extend_dbu_point(origin);
                        meta.flat_counts[5] += 1;
                    }
                }
                for l in &r.target().text_layers {
                    if !meta.non_pin_text_layers.contains(l) {
                        meta.non_pin_text_layers.insert(l.clone());
                    }
                }
                reserve(&mut meta.flat_instances, 1)?;
                meta.flat_instances.push(DonorFlatInstance {
                    flat_ordinal: meta.flat_elements,
                    flat_copy: meta.flat_copy_count,
                    donor_origin: CopyOrigin { source: e.id(), physical_ordinal: Some(start) },
                    instance: (**r).clone(),
                });
                meta.flat_elements += 1;
                meta.flat_copy_count += 1;
                meta.flat_points += out.usage.points - points_before;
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
                        bounds.include(
                            ctx,
                            out.grid,
                            layer,
                            &shape,
                            area_ref,
                            self.checked_box,
                        )?;
                        record_special_donor(ctx, e, layer, &shape, meta)?;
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
                            bounds.include(
                                ctx,
                                out.grid,
                                layer,
                                &shape,
                                area_ref,
                                checked_box,
                            )?;
                            out.emit(
                                ctx,
                                layer,
                                &shape,
                                area_ref,
                                checked_box,
                                &e.fields,
                            )?;
                            let emitted = out.usage.elements - start;
                            if emitted > 0 {
                                record_ordinary_donor(
                                    ctx,
                                    out.grid,
                                    e,
                                    layer,
                                    &shape,
                                    area_ref,
                                    checked_box,
                                    start..out.usage.elements,
                                    out.usage.points - points_before,
                                    meta,
                                )?;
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
        for ord in range {
            reserve(&mut meta.pin_label_ordinals, 1)?;
            meta.pin_label_ordinals.push(ord);
        }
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
        let (implicit, implicit_dbu) = match self.implicit {
            None => (None, None),
            Some(AccImplicit::Dbu(db)) => (Some(grid.dbu_to_box2(ctx, db)?), Some(db)),
            Some(AccImplicit::Exact(b)) => (Some(b), None),
        };
        Ok(FinishedBounds {
            text_layers: self.text_layers,
            envelope: ContentEnvelope { overall, by_layer },
            dbu_envelope,
            implicit,
            implicit_dbu,
            unavailable: self.unavailable,
        })
    }

    fn include_dbu(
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

    fn include_exact(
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

    fn include_unknown(&mut self, layer: &Layer) {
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
                    } else if let Some(Coverage::Known(b)) = donor.envelope.by_layer.get(layer) {
                        let exact = transform_box(ctx, pose, b)?;
                        self.include_exact(ctx, grid, layer, exact)?;
                    }
                }
                DbuCoverage::Known(_) | DbuCoverage::Fallback => {
                    match donor.envelope.by_layer.get(layer) {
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
        let fast_dbu =
            if known && unit_scale && target.grid().dbu() == grid.dbu() && grid.dbu_fast_fits(ctx) {
            grid.xy_i64(&pose.origin).and_then(|origin| {
                let array = match &instance.spec.array {
                    None => None,
                    Some(a) => Some((
                        a.cols,
                        a.rows,
                        grid.xy_i64(&a.col_step)?,
                        grid.xy_i64(&a.row_step)?,
                    )),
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
                        } else if let Some(Coverage::Known(b)) = target.envelope.by_layer.get(layer)
                        {
                            let exact = instance.map_bounds(ctx, b)?;
                            self.include_exact(ctx, grid, layer, exact)?;
                        }
                    }
                    DbuCoverage::Fallback => match target.envelope.by_layer.get(layer) {
                        Some(Coverage::Known(b)) => {
                            let exact = instance.map_bounds(ctx, b)?;
                            self.include_exact(ctx, grid, layer, exact)?;
                        }
                        Some(Coverage::Unknown) => self.include_unknown(layer),
                        _ => {}
                    },
                }
            }
            if target.unavailable {
                self.unavailable = true;
            } else if let Some(db) = target.dbu_bbox {
                if let Some(mapped) = map_dbu_box_i64(orient, origin, array, db) {
                    self.add_dbu(ctx, grid, mapped)?;
                } else if let Some(b) = &target.bbox {
                    let exact = instance.map_bounds(ctx, b)?;
                    self.add(ctx, grid, exact)?;
                }
            } else if let Some(b) = &target.bbox {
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

    fn add_dbu(&mut self, ctx: &mut GeomContext, grid: &Grid, b: [i64; 4]) -> Result<()> {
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

    fn add(&mut self, ctx: &mut GeomContext, grid: &Grid, b: Box2) -> Result<()> {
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
