//! Stream sealed rows from I-06. Source events and special layers live outside the pages.
use laylark_gds::{
    ByteRange,
    reader::{Input, RawReader, ReadLimits},
    real8::Real8,
    record::RecordKind as K,
};
use laylark_geom::{Box2, GeomContext, Path, PathEnd, Point, Polygon, Text, TextAlign};
use laylark_num::Num;
use laylark_record::{CompactElement, ElementData, ElementView, Hash, PathEnds, RecordError};
use std::sync::Arc;

use crate::{
    CopyOrigin, Event, EventKind, EventRun, FrozenCell, Grid, PlacementId, Result, Shape,
    instance::plain_ref_to_instance, reserve,
};

type Load<'a> = dyn FnMut(Hash) -> laylark_record::Result<Arc<[u8]>> + 'a;
pub(crate) type VisitFn<'a> = dyn FnMut(&mut GeomContext, &Event, Option<Shape>) -> Result<()> + 'a;

/// Borrow the job's geometry meter and immutable page/blob snapshots by content address.
pub struct ReadContext<'a> {
    pub geom: &'a mut GeomContext,
    pub(crate) load: &'a mut Load<'a>,
}
impl<'a> ReadContext<'a> {
    pub fn new(geom: &'a mut GeomContext, load: &'a mut Load<'a>) -> Self {
        Self { geom, load }
    }
}

impl FrozenCell {
    /// Special regions have no physical row. Give them the same split and
    /// copy order as physical regions, without changing their readback value.
    pub(crate) fn visit_flat(
        &self,
        read: &mut ReadContext<'_>,
        mut visit: impl FnMut(&mut GeomContext, &Event, Option<Shape>) -> Result<()>,
    ) -> Result<()> {
        self.visit_flat_dyn(read, &mut visit)
    }

    fn visit_flat_dyn(&self, read: &mut ReadContext<'_>, visit: &mut VisitFn<'_>) -> Result<()> {
        self.visit_dyn(read, &mut |ctx, e, shape| {
            if e.special.is_none() {
                return visit(ctx, e, shape);
            }
            let area = match &shape {
                Some(Shape::Region(r)) => r.clone(),
                Some(s @ Shape::Polygon(p))
                    if p.points().len() >= usize::from(laylark_geom::MAX_BOUNDARY_POINTS) =>
                {
                    let invalid = || {
                        crate::LayoutError::invalid(
                            laylark_diag::codes::E10_2,
                            "cannot split non-area polygon",
                        )
                    };
                    let r = s.area(ctx)?.ok_or_else(invalid)?;
                    if r.is_empty(ctx)? {
                        return Err(invalid());
                    }
                    r
                }
                _ => return visit(ctx, e, shape),
            };
            // The kernel lends each boundary while borrowing the geometry meter.
            // Stage this logical event before charging transformed copies on it.
            let mut rings = Vec::new();
            area.visit_boundaries(ctx, |xy| {
                reserve(&mut rings, 1)?;
                let mut ring = Vec::new();
                reserve(&mut ring, xy.len())?;
                ring.extend_from_slice(xy);
                rings.push(ring);
                Ok::<_, crate::LayoutError>(())
            })?;
            for xy in rings {
                let p = Polygon::new(ctx, &xy)?;
                visit(ctx, e, Some(Shape::Polygon(p)))?;
            }
            Ok(())
        })
    }

    /// Merge physical rows with non-output items at the same insertion point.
    /// A reference yields None for the shape. Erased shapes yield no item.
    pub(crate) fn visit(
        &self,
        read: &mut ReadContext<'_>,
        mut visit: impl FnMut(&mut GeomContext, &Event, Option<Shape>) -> Result<()>,
    ) -> Result<()> {
        self.visit_dyn(read, &mut visit)
    }

    fn visit_dyn(&self, read: &mut ReadContext<'_>, visit: &mut VisitFn<'_>) -> Result<()> {
        if let Some(ext) = self.external_body() {
            return ext.visit(self, read, visit);
        }
        if self.virtual_flattens().is_empty() {
            let runs = self.event_runs();
            let mut run_idx = 0usize;
            let mut sub_idx = 0usize;
            let mut next = 0u64;
            let mut tmp_plain = Event::new(0, EventKind::Box, None);
            for (i, entry) in self.segment().directory().iter().enumerate() {
                let bytes = (read.load)(entry.hash)?;
                let page = self.segment().open_page(i, &bytes)?;
                for row in page.elements() {
                    let row = row?;
                    read.geom.work(1)?;
                    loop {
                        let Some(run) = runs.get(run_idx) else {
                            return Err(RecordError::Format("missing layout event").into());
                        };
                        match run {
                            EventRun::PlainBoxes { first_seq, first_phys, count, layer_idx } => {
                                if *first_phys + *count <= next {
                                    run_idx += 1;
                                    sub_idx = 0;
                                    continue;
                                }
                                let off = usize::try_from(next.saturating_sub(*first_phys))
                                    .map_err(|_| RecordError::Format("layout interval mismatch"))?;
                                if row.ordinal != next || (off as u64) >= *count {
                                    return Err(
                                        RecordError::Format("layout interval mismatch").into()
                                    );
                                }
                                tmp_plain.place_seq = *first_seq + off as u64;
                                tmp_plain.kind = EventKind::Box;
                                tmp_plain.pin_seq = None;
                                tmp_plain.is_pin_label = false;
                                tmp_plain.layer = Some(self.plain_layer(*layer_idx).clone());
                                tmp_plain.physical = next..next + 1;
                                let shape = Some(decode(read, self.grid(), &tmp_plain, row)?);
                                visit(read.geom, &tmp_plain, shape)?;
                                next += 1;
                                break;
                            }
                            EventRun::PlainBoxMixed { first_seq, first_phys, layers } => {
                                if *first_phys + layers.len() as u64 <= next {
                                    run_idx += 1;
                                    sub_idx = 0;
                                    continue;
                                }
                                let off = usize::try_from(next.saturating_sub(*first_phys))
                                    .map_err(|_| RecordError::Format("layout interval mismatch"))?;
                                let Some(&li) = layers.get(off) else {
                                    return Err(
                                        RecordError::Format("layout interval mismatch").into()
                                    );
                                };
                                if row.ordinal != next {
                                    return Err(
                                        RecordError::Format("layout interval mismatch").into()
                                    );
                                }
                                tmp_plain.place_seq = *first_seq + off as u64;
                                tmp_plain.kind = EventKind::Box;
                                tmp_plain.pin_seq = None;
                                tmp_plain.is_pin_label = false;
                                tmp_plain.layer = Some(self.plain_layer(u32::from(li)).clone());
                                tmp_plain.physical = next..next + 1;
                                let shape = Some(decode(read, self.grid(), &tmp_plain, row)?);
                                visit(read.geom, &tmp_plain, shape)?;
                                next += 1;
                                break;
                            }
                            EventRun::PinReg { .. } => {
                                run_idx += 1;
                                sub_idx = 0;
                                continue;
                            }
                            EventRun::PinRender {
                                place_seq,
                                phys,
                                pin_delta,
                                layer_idx,
                                is_text,
                            } => {
                                if *phys + 1 <= next {
                                    run_idx += 1;
                                    sub_idx = 0;
                                    continue;
                                }
                                if row.ordinal != next || *phys != next {
                                    return Err(
                                        RecordError::Format("layout interval mismatch").into()
                                    );
                                }
                                tmp_plain.place_seq = *place_seq;
                                tmp_plain.kind =
                                    if *is_text { EventKind::Text } else { EventKind::Box };
                                tmp_plain.pin_seq = Some(*place_seq - u64::from(*pin_delta));
                                tmp_plain.is_pin_label = *is_text;
                                tmp_plain.layer = Some(self.plain_layer(*layer_idx).clone());
                                tmp_plain.physical = next..next + 1;
                                let shape = Some(decode(read, self.grid(), &tmp_plain, row)?);
                                visit(read.geom, &tmp_plain, shape)?;
                                next += 1;
                                break;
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
                                let phys_u64 = u64::from(*phys);
                                if phys_u64 + 1 <= next {
                                    run_idx += 1;
                                    sub_idx = 0;
                                    continue;
                                }
                                if row.ordinal != next || phys_u64 != next {
                                    return Err(
                                        RecordError::Format("layout interval mismatch").into()
                                    );
                                }
                                let mut tmp_ref =
                                    Event::new(u64::from(*place_seq), EventKind::Reference, None);
                                tmp_ref.physical = next..next + 1;
                                tmp_ref.instance = Some(Box::new(plain_ref_to_instance(
                                    self.grid(),
                                    *place_seq,
                                    target,
                                    *occurrence_plus_one,
                                    *origin_dbu,
                                    *orient,
                                    *angle_from_orient,
                                )));
                                visit(read.geom, &tmp_ref, None)?;
                                next += 1;
                                break;
                            }
                            EventRun::ExternalSpan { .. } => {
                                return Err(RecordError::Format(
                                    "unexpected external span in generated cell",
                                )
                                .into());
                            }
                            EventRun::Full(evt) => {
                                let items = if evt.kind == EventKind::Flatten {
                                    evt.copies.as_slice()
                                } else {
                                    std::slice::from_ref(evt.as_ref())
                                };
                                while sub_idx < items.len() && items[sub_idx].physical.end <= next {
                                    let e = &items[sub_idx];
                                    if let Some(s) = &e.special {
                                        read.geom.work(1)?;
                                        visit(read.geom, e, Some((**s).clone()))?;
                                    }
                                    sub_idx += 1;
                                }
                                if sub_idx >= items.len() {
                                    run_idx += 1;
                                    sub_idx = 0;
                                    continue;
                                }
                                let event = &items[sub_idx];
                                if row.ordinal != next || !event.physical.contains(&next) {
                                    return Err(
                                        RecordError::Format("layout interval mismatch").into()
                                    );
                                }
                                let shape = if event.instance.is_some() {
                                    None
                                } else {
                                    Some(decode(read, self.grid(), event, row)?)
                                };
                                visit(read.geom, event, shape)?;
                                next += 1;
                                break;
                            }
                        }
                    }
                }
            }
            while let Some(run) = runs.get(run_idx) {
                if let EventRun::Full(evt) = run {
                    let items = if evt.kind == EventKind::Flatten {
                        evt.copies.as_slice()
                    } else {
                        std::slice::from_ref(evt.as_ref())
                    };
                    for e in &items[sub_idx..] {
                        if let Some(s) = &e.special {
                            read.geom.work(1)?;
                            visit(read.geom, e, Some((**s).clone()))?;
                        }
                    }
                }
                run_idx += 1;
                sub_idx = 0;
            }
            return Ok(());
        }
        // Iteratively interleave own segment elements with virtual flatten spans using an
        // explicit work stack (O(depth) heap, no Rust stack overflow on deep flatten chains)
        // and sequential page iteration (O(N) own-element readback, 1 open_page per page).
        struct VisitFrame<'a> {
            cell: &'a FrozenCell,
            span: Option<(&'a crate::VirtualFlattenSpan, laylark_geom::Transform)>,
            copy_idx: u64,
            donor_ordinal: u64,
            parent_ordinal: u64,
            event_idx: usize,
            copy_sub_idx: usize,
            phys_remaining: u64,
            own_ordinal: u64,
            page_idx: Option<usize>,
            page_bytes: Option<Arc<[u8]>>,
            page_cursor: usize,
        }

        let mut stack: Vec<VisitFrame<'_>> = Vec::new();
        reserve(&mut stack, 8)?;
        stack.push(VisitFrame {
            cell: self,
            span: None,
            copy_idx: 0,
            donor_ordinal: 0,
            parent_ordinal: 0,
            event_idx: 0,
            copy_sub_idx: 0,
            phys_remaining: 0,
            own_ordinal: 0,
            page_idx: None,
            page_bytes: None,
            page_cursor: 0,
        });

        let mut emit_leaf = |stack: &mut [VisitFrame<'_>],
                             ctx: &mut GeomContext,
                             leaf_ev: &Event,
                             leaf_shape: Option<Shape>|
         -> Result<()> {
            if stack.len() == 1 {
                return visit(ctx, leaf_ev, leaf_shape);
            }
            // Split special regions/oversized polygons once before propagating up virtual spans.
            let mut staged: Vec<Option<Shape>> = Vec::new();
            if leaf_ev.special.is_some() {
                let area = match &leaf_shape {
                    Some(Shape::Region(r)) => Some(r.clone()),
                    Some(s @ Shape::Polygon(p))
                        if p.points().len() >= usize::from(laylark_geom::MAX_BOUNDARY_POINTS) =>
                    {
                        let invalid = || {
                            crate::LayoutError::invalid(
                                laylark_diag::codes::E10_2,
                                "cannot split non-area polygon",
                            )
                        };
                        let r = s.area(ctx)?.ok_or_else(invalid)?;
                        if r.is_empty(ctx)? {
                            return Err(invalid());
                        }
                        Some(r)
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
                        Ok::<_, crate::LayoutError>(())
                    })?;
                    reserve(&mut staged, rings.len())?;
                    for xy in rings {
                        staged.push(Some(Shape::Polygon(Polygon::new(ctx, &xy)?)));
                    }
                } else {
                    staged.push(leaf_shape);
                }
            } else {
                staged.push(leaf_shape);
            }

            for mut cur_shape in staged {
                let mut cur_ev_owned: Option<Event> = None;
                let mut discarded = false;
                for frame in stack[1..].iter_mut().rev() {
                    let (span, transform) = frame.span.as_ref().expect("virtual span frame");
                    let src: &Event = cur_ev_owned.as_ref().unwrap_or(leaf_ev);
                    let physical_ordinal = if src.special.is_some() {
                        None
                    } else {
                        let n = frame.donor_ordinal;
                        frame.donor_ordinal += 1;
                        Some(n)
                    };
                    if src.pin_seq.is_some()
                        && cur_shape.as_ref().is_some_and(|v| v.label().is_some())
                    {
                        discarded = true;
                        break;
                    }
                    let idx = frame.copy_idx;
                    frame.copy_idx += 1;
                    let id = PlacementId {
                        place_seq: span.place_seq,
                        flatten_copy: Some(idx),
                        member: None,
                    };
                    let donor_origin = Some(CopyOrigin { source: src.id(), physical_ordinal });
                    if let Some(r) = &src.instance {
                        let copied = r.copied(ctx, &span.pose, id)?;
                        let p_ord = frame.parent_ordinal;
                        frame.parent_ordinal += 1;
                        cur_ev_owned = Some(Event {
                            place_seq: span.place_seq,
                            kind: EventKind::Reference,
                            layer: None,
                            net: None,
                            pin_seq: None,
                            access: None,
                            physical: p_ord..p_ord + 1,
                            special: None,
                            cut: false,
                            is_pin_label: false,
                            cut_info: None,
                            source_offset: None,
                            source_layer: None,
                            instance: Some(Box::new(copied)),
                            donor: donor_origin,
                            flatten_copy: Some(idx),
                            copies: Vec::new(),
                            virtual_span: None,
                            fields: laylark_geom::RecordFields::default(),
                        });
                        cur_shape = None;
                    } else {
                        let mut shape =
                            cur_shape.take().expect("shape").transformed(ctx, transform)?;
                        let fields = shape.flatten_fields(ctx)?;
                        let kind = match &shape {
                            Shape::Box(_) => EventKind::Box,
                            Shape::Polygon(_) => EventKind::Polygon,
                            Shape::Region(_) => EventKind::Region,
                            Shape::Text(_) => EventKind::Text,
                            Shape::Path(_) => EventKind::Path,
                            Shape::Record(_) => EventKind::Record,
                        };
                        let is_special = src.special.is_some();
                        let physical = if is_special {
                            frame.parent_ordinal..frame.parent_ordinal
                        } else {
                            let p = frame.parent_ordinal;
                            frame.parent_ordinal += 1;
                            p..p + 1
                        };
                        cur_ev_owned = Some(Event {
                            place_seq: span.place_seq,
                            kind,
                            layer: src.layer.clone(),
                            net: None,
                            pin_seq: None,
                            access: None,
                            physical,
                            special: if is_special { Some(Box::new(shape.clone())) } else { None },
                            cut: false,
                            is_pin_label: false,
                            cut_info: None,
                            source_offset: None,
                            source_layer: None,
                            instance: None,
                            donor: donor_origin,
                            flatten_copy: Some(idx),
                            copies: Vec::new(),
                            virtual_span: None,
                            fields,
                        });
                        cur_shape = Some(shape);
                    }
                }
                if !discarded {
                    let ev_ref = cur_ev_owned.as_ref().unwrap_or(leaf_ev);
                    visit(ctx, ev_ref, cur_shape)?;
                }
            }
            Ok(())
        };

        let mut tmp_plain = Event::new(0, EventKind::Box, None);
        while let Some(top_idx) = stack.len().checked_sub(1) {
            let cell = stack[top_idx].cell;
            let runs = cell.event_runs();
            if stack[top_idx].event_idx >= runs.len() {
                stack.pop();
                continue;
            }
            let run = &runs[stack[top_idx].event_idx];
            if let Some(evt) = run.as_full()
                && let Some(span_idx) = evt.virtual_span
            {
                let span = &cell.virtual_flattens()[span_idx];
                let transform = span.pose.orthogonal()?;
                stack[top_idx].event_idx += 1;
                stack[top_idx].copy_sub_idx = 0;
                stack[top_idx].phys_remaining = 0;
                reserve(&mut stack, 1)?;
                stack.push(VisitFrame {
                    cell: &span.donor,
                    span: Some((span, transform)),
                    copy_idx: 0,
                    donor_ordinal: 0,
                    parent_ordinal: span.virtual_ordinal_range.start,
                    event_idx: 0,
                    copy_sub_idx: 0,
                    phys_remaining: 0,
                    own_ordinal: 0,
                    page_idx: None,
                    page_bytes: None,
                    page_cursor: 0,
                });
                continue;
            }

            // Stream consecutive non-virtual own events in O(N), opening each page only once.
            if matches!(run, EventRun::PinReg { .. }) {
                stack[top_idx].event_idx += 1;
                stack[top_idx].copy_sub_idx = 0;
                stack[top_idx].phys_remaining = 0;
                continue;
            } else if matches!(run, EventRun::PinRender { .. } | EventRun::PlainRef { .. }) {
                if stack[top_idx].copy_sub_idx >= 1 {
                    stack[top_idx].event_idx += 1;
                    stack[top_idx].copy_sub_idx = 0;
                    stack[top_idx].phys_remaining = 0;
                    continue;
                }
            } else if let Some((_, _, count)) = run.plain_span() {
                if stack[top_idx].copy_sub_idx as u64 >= count {
                    stack[top_idx].event_idx += 1;
                    stack[top_idx].copy_sub_idx = 0;
                    stack[top_idx].phys_remaining = 0;
                    continue;
                }
            } else {
                let evt = run.as_full().expect("full run");
                let items = if evt.kind == EventKind::Flatten {
                    evt.copies.as_slice()
                } else {
                    std::slice::from_ref(evt)
                };
                if stack[top_idx].copy_sub_idx >= items.len() {
                    stack[top_idx].event_idx += 1;
                    stack[top_idx].copy_sub_idx = 0;
                    stack[top_idx].phys_remaining = 0;
                    continue;
                }
                let e = &items[stack[top_idx].copy_sub_idx];
                if let Some(s) = &e.special {
                    read.geom.work(1)?;
                    stack[top_idx].copy_sub_idx += 1;
                    emit_leaf(&mut stack, read.geom, e, Some((**s).clone()))?;
                    continue;
                }
                let total = e.physical.end.saturating_sub(e.physical.start);
                if total == 0 {
                    stack[top_idx].copy_sub_idx += 1;
                    continue;
                }
            }
            let own_ord = stack[top_idx].own_ordinal;
            let page_idx = cell
                .segment()
                .page_for_element(own_ord)
                .ok_or(RecordError::Format("missing own layout element"))?;
            if stack[top_idx].page_idx != Some(page_idx) {
                let entry = &cell.segment().directory()[page_idx];
                stack[top_idx].page_bytes = Some((read.load)(entry.hash)?);
                stack[top_idx].page_idx = Some(page_idx);
                stack[top_idx].page_cursor = 0;
            }
            let page_bytes = stack[top_idx].page_bytes.clone().expect("loaded page");
            let page = cell.segment().open_page(page_idx, &page_bytes)?;
            let mut iter = page.elements().skip(stack[top_idx].page_cursor);

            // Consume as many consecutive elements on this already-opened page as possible.
            'page_loop: loop {
                let run_now = &runs[stack[top_idx].event_idx];
                if matches!(run_now, EventRun::PinReg { .. }) {
                    stack[top_idx].event_idx += 1;
                    stack[top_idx].copy_sub_idx = 0;
                    stack[top_idx].phys_remaining = 0;
                    if stack[top_idx].event_idx >= runs.len() {
                        break 'page_loop;
                    }
                    continue 'page_loop;
                }
                if let EventRun::PinRender { place_seq, phys, pin_delta, layer_idx, is_text } =
                    run_now
                {
                    if stack[top_idx].copy_sub_idx >= 1 {
                        stack[top_idx].event_idx += 1;
                        stack[top_idx].copy_sub_idx = 0;
                        stack[top_idx].phys_remaining = 0;
                        if stack[top_idx].event_idx >= runs.len() {
                            break 'page_loop;
                        }
                        continue 'page_loop;
                    }
                    let next_ord = stack[top_idx].own_ordinal;
                    let entry = &cell.segment().directory()[page_idx];
                    if next_ord < entry.first_element
                        || next_ord >= entry.first_element + entry.element_count
                    {
                        break 'page_loop;
                    }
                    let row = iter
                        .next()
                        .transpose()?
                        .filter(|r| r.ordinal == next_ord)
                        .ok_or(RecordError::Format("missing own element row"))?;
                    tmp_plain.place_seq = *place_seq;
                    tmp_plain.kind = if *is_text { EventKind::Text } else { EventKind::Box };
                    tmp_plain.pin_seq = Some(*place_seq - u64::from(*pin_delta));
                    tmp_plain.is_pin_label = *is_text;
                    tmp_plain.layer = Some(cell.plain_layer(*layer_idx).clone());
                    tmp_plain.physical = *phys..(*phys + 1);
                    stack[top_idx].page_cursor += 1;
                    stack[top_idx].own_ordinal += 1;
                    stack[top_idx].copy_sub_idx += 1;
                    read.geom.work(1)?;
                    let shape = Some(decode(read, cell.grid(), &tmp_plain, row)?);
                    emit_leaf(&mut stack, read.geom, &tmp_plain, shape)?;
                    continue 'page_loop;
                }
                if let EventRun::PlainRef {
                    place_seq,
                    phys,
                    target,
                    occurrence_plus_one,
                    origin_dbu,
                    orient,
                    angle_from_orient,
                } = run_now
                {
                    if stack[top_idx].copy_sub_idx >= 1 {
                        stack[top_idx].event_idx += 1;
                        stack[top_idx].copy_sub_idx = 0;
                        stack[top_idx].phys_remaining = 0;
                        if stack[top_idx].event_idx >= runs.len() {
                            break 'page_loop;
                        }
                        continue 'page_loop;
                    }
                    let next_ord = stack[top_idx].own_ordinal;
                    let entry = &cell.segment().directory()[page_idx];
                    if next_ord < entry.first_element
                        || next_ord >= entry.first_element + entry.element_count
                    {
                        break 'page_loop;
                    }
                    let _row = iter
                        .next()
                        .transpose()?
                        .filter(|r| r.ordinal == next_ord)
                        .ok_or(RecordError::Format("missing own element row"))?;
                    let mut tmp_ref = Event::new(u64::from(*place_seq), EventKind::Reference, None);
                    tmp_ref.physical = u64::from(*phys)..(u64::from(*phys) + 1);
                    tmp_ref.instance = Some(Box::new(plain_ref_to_instance(
                        cell.grid(),
                        *place_seq,
                        target,
                        *occurrence_plus_one,
                        *origin_dbu,
                        *orient,
                        *angle_from_orient,
                    )));
                    stack[top_idx].page_cursor += 1;
                    stack[top_idx].own_ordinal += 1;
                    stack[top_idx].copy_sub_idx += 1;
                    read.geom.work(1)?;
                    emit_leaf(&mut stack, read.geom, &tmp_ref, None)?;
                    continue 'page_loop;
                }
                if let Some((first_seq, first_phys, count)) = run_now.plain_span() {
                    let sub = stack[top_idx].copy_sub_idx;
                    if sub as u64 >= count {
                        stack[top_idx].event_idx += 1;
                        stack[top_idx].copy_sub_idx = 0;
                        stack[top_idx].phys_remaining = 0;
                        if stack[top_idx].event_idx >= runs.len() {
                            break 'page_loop;
                        }
                        continue 'page_loop;
                    }
                    let next_ord = stack[top_idx].own_ordinal;
                    let entry = &cell.segment().directory()[page_idx];
                    if next_ord < entry.first_element
                        || next_ord >= entry.first_element + entry.element_count
                    {
                        break 'page_loop;
                    }
                    let row = iter
                        .next()
                        .transpose()?
                        .filter(|r| r.ordinal == next_ord)
                        .ok_or(RecordError::Format("missing own element row"))?;
                    let li = run_now
                        .plain_layer_idx(sub)
                        .ok_or(RecordError::Format("missing plain box layer"))?;
                    tmp_plain.place_seq = first_seq + sub as u64;
                    tmp_plain.kind = EventKind::Box;
                    tmp_plain.pin_seq = None;
                    tmp_plain.is_pin_label = false;
                    tmp_plain.layer = Some(cell.plain_layer(li).clone());
                    tmp_plain.physical = (first_phys + sub as u64)..(first_phys + sub as u64 + 1);
                    stack[top_idx].page_cursor += 1;
                    stack[top_idx].own_ordinal += 1;
                    stack[top_idx].copy_sub_idx += 1;
                    read.geom.work(1)?;
                    let shape = Some(decode(read, cell.grid(), &tmp_plain, row)?);
                    emit_leaf(&mut stack, read.geom, &tmp_plain, shape)?;
                    continue 'page_loop;
                }
                let evt_now = run_now.as_full().expect("full run");
                if evt_now.virtual_span.is_some() {
                    break 'page_loop;
                }
                let items_now = if evt_now.kind == EventKind::Flatten {
                    evt_now.copies.as_slice()
                } else {
                    std::slice::from_ref(evt_now)
                };
                if stack[top_idx].copy_sub_idx >= items_now.len() {
                    stack[top_idx].event_idx += 1;
                    stack[top_idx].copy_sub_idx = 0;
                    stack[top_idx].phys_remaining = 0;
                    if stack[top_idx].event_idx >= runs.len() {
                        break 'page_loop;
                    }
                    continue 'page_loop;
                }
                let item_now = &items_now[stack[top_idx].copy_sub_idx];
                if let Some(s) = &item_now.special {
                    read.geom.work(1)?;
                    stack[top_idx].copy_sub_idx += 1;
                    emit_leaf(&mut stack, read.geom, item_now, Some((**s).clone()))?;
                    continue 'page_loop;
                }
                if stack[top_idx].phys_remaining == 0 {
                    let count = item_now.physical.end.saturating_sub(item_now.physical.start);
                    if count == 0 {
                        stack[top_idx].copy_sub_idx += 1;
                        continue 'page_loop;
                    }
                    stack[top_idx].phys_remaining = count;
                }
                let next_ord = stack[top_idx].own_ordinal;
                let entry = &cell.segment().directory()[page_idx];
                if next_ord < entry.first_element
                    || next_ord >= entry.first_element + entry.element_count
                {
                    break 'page_loop;
                }
                let row = iter
                    .next()
                    .transpose()?
                    .filter(|r| r.ordinal == next_ord)
                    .ok_or(RecordError::Format("missing own element row"))?;
                stack[top_idx].page_cursor += 1;
                stack[top_idx].own_ordinal += 1;
                stack[top_idx].phys_remaining -= 1;
                if stack[top_idx].phys_remaining == 0 {
                    stack[top_idx].copy_sub_idx += 1;
                }
                read.geom.work(1)?;
                let shape = if item_now.instance.is_some() {
                    None
                } else {
                    Some(decode(read, cell.grid(), item_now, row)?)
                };
                emit_leaf(&mut stack, read.geom, item_now, shape)?;
            }
        }
        Ok(())
    }
}

fn point(g: &Grid, [x, y]: [i32; 2]) -> Point {
    Point::new(g.dbu() * &Num::from(x), g.dbu() * &Num::from(y))
}

fn boundary(ctx: &mut GeomContext, event: &Event, mut points: Vec<Point>) -> Result<Shape> {
    if event.kind == EventKind::Box && !event.cut {
        return Ok(Shape::Box(Box2::new(ctx, points[0].clone(), points[2].clone())?));
    }
    // Polygon::new removes exactly one closure sentinel. Preserve all open repeats.
    reserve(&mut points, 1)?;
    points.push(points[0].clone());
    Ok(Shape::Polygon(Polygon::new(ctx, &points)?))
}

pub(crate) fn decode(
    read: &mut ReadContext<'_>,
    g: &Grid,
    e: &Event,
    row: ElementView<'_>,
) -> Result<Shape> {
    let ctx = &mut *read.geom;
    if e.kind == EventKind::Record {
        let mut compact = Vec::new();
        let blob;
        let bytes = match row.data {
            ElementData::Raw(bytes) => bytes,
            ElementData::External { hash, length } => {
                blob = (read.load)(hash)?;
                if blob.len() as u64 != length || Hash::of(&blob) != hash {
                    return Err(RecordError::Format("wrong layout blob").into());
                }
                &blob
            }
            _ => {
                // A compact shape has one variable XY or STRING payload.
                // Allow for closure, padding and all fixed GDS records.
                let payload = match row.data {
                    ElementData::Rectangle { .. } => 5 * 8,
                    ElementData::Polygon(v) => (v.len() + 1) * 8,
                    ElementData::Compact(
                        CompactElement::Boundary { points, .. }
                        | CompactElement::Path { points, .. },
                    ) => points.len() * 8,
                    ElementData::Compact(CompactElement::Text { text, .. }) => text.len(),
                    _ => return Err(RecordError::Format("unexpected compact shape").into()),
                };
                reserve(&mut compact, payload + 96)?;
                row.write_gds(&mut compact, |_| Ok(None))?;
                &compact
            }
        };
        return crate::wire::decode_record(ctx, g, bytes, &e.fields);
    }
    match row.data {
        ElementData::Rectangle { min, max, orientation } => {
            if e.kind == EventKind::Box && !e.cut {
                return Ok(Shape::Box(Box2::new(ctx, point(g, min), point(g, max))?));
            }
            let corners = [min, [max[0], min[1]], max, [min[0], max[1]]];
            let step = if orientation & 4 == 0 { 1 } else { 3 };
            let mut points = Vec::new();
            reserve(&mut points, 5)?;
            for i in 0..4 {
                points.push(point(g, corners[(usize::from(orientation) + i * step) % 4]));
            }
            boundary(ctx, e, points)
        }
        ElementData::Polygon(vertices) => {
            let mut points = Vec::new();
            reserve(&mut points, vertices.len() + 1)?;
            points.extend(vertices.iter().map(|&v| point(g, v)));
            boundary(ctx, e, points)
        }
        ElementData::Compact(CompactElement::Text { origin, text, .. }) => {
            label(ctx, point(g, origin), text)
        }
        ElementData::Compact(CompactElement::Path { points, width, ends, .. }) => {
            let mut pts = Vec::new();
            reserve(&mut pts, points.len())?;
            pts.extend(points.iter().map(|&v| point(g, v)));
            let (kind, a, b) = match ends {
                PathEnds::Flush => (PathEnd::Flush, 0, 0),
                PathEnds::Round => (PathEnd::Round, 0, 0),
                PathEnds::Square => (PathEnd::HalfWidth, 0, 0),
                PathEnds::Extended { start, end } => (PathEnd::Custom, start, end),
            };
            let n = |x: i32| g.dbu() * &Num::from(x);
            Ok(Shape::Path(Path::new(ctx, &pts, n(width), kind, n(a), n(b))?))
        }
        ElementData::Raw(raw) => raw_shape(ctx, g, e, raw),
        ElementData::External { hash, length } => {
            let bytes = (read.load)(hash)?;
            if bytes.len() as u64 != length || Hash::of(&bytes) != hash {
                return Err(RecordError::Format("wrong layout blob").into());
            }
            raw_shape(ctx, g, e, &bytes)
        }
        _ => Err(RecordError::Format("unexpected generated row").into()),
    }
}

fn label(ctx: &mut GeomContext, p: Point, b: &[u8]) -> Result<Shape> {
    Ok(Shape::Text(Text::new(
        ctx,
        p,
        std::str::from_utf8(b).map_err(|_| RecordError::Format("invalid generated text"))?,
    )?))
}

// Only fields generated by this crate. Common metadata is already on the event.
fn raw_shape(ctx: &mut GeomContext, g: &Grid, e: &Event, bytes: &[u8]) -> Result<Shape> {
    let end = bytes.len() as u64;
    let limits = ReadLimits {
        max_bytes: end,
        max_records: end / 4,
        max_structures: 0,
        max_record_bytes: 65534,
        max_reference_depth: 0,
    };
    let mut reader = RawReader::new(Input::Slice(bytes), ByteRange { start: 0, end }, limits);
    let mut points = Vec::new();
    let (mut width, mut ty, mut begin, mut finish) =
        (Num::ZERO, PathEnd::Flush, Num::ZERO, Num::ZERO);
    let (mut height, mut angle, mut align, mut reflect) = (None, None, None, false);
    let bad = || RecordError::Format("malformed generated row");
    while let Some(r) = reader.next_record()? {
        let bytes = r.payload();
        let size = || {
            Ok::<_, RecordError>(
                g.dbu() * &Num::from(i32::from_be_bytes(bytes.try_into().map_err(|_| bad())?)),
            )
        };
        match r.kind() {
            Some(K::Xy) => {
                reserve(&mut points, bytes.len() / 8)?;
                for xy in bytes.as_chunks::<8>().0 {
                    let [x, y] = xy.as_chunks::<4>().0 else { return Err(bad().into()) };
                    points.push(point(g, [i32::from_be_bytes(*x), i32::from_be_bytes(*y)]));
                }
            }
            Some(K::Width) => width = size()?,
            Some(K::PathType) => {
                ty = PathEnd::from_record(i64::from(i16::from_be_bytes(
                    bytes.try_into().map_err(|_| bad())?,
                )))?
            }
            Some(K::BeginExtension) => begin = size()?,
            Some(K::EndExtension) => finish = size()?,
            Some(K::Presentation) => {
                let bits = u16::from_be_bytes(bytes.try_into().map_err(|_| bad())?);
                align = Some(TextAlign::from_presentation(bits).ok_or_else(bad)?);
            }
            Some(K::Transform) => {
                let flags = u16::from_be_bytes(bytes.try_into().map_err(|_| bad())?);
                reflect = flags & 0x8000 != 0;
            }
            Some(K::Magnification) => {
                let val = Real8::from_bytes(bytes.try_into().map_err(|_| bad())?)?.to_num()?;
                height = Some(val);
            }
            Some(K::Angle) => {
                let val = Real8::from_bytes(bytes.try_into().map_err(|_| bad())?)?.to_num()?;
                angle = Some(val);
            }
            Some(K::String) => {
                let pos = points.pop().ok_or_else(bad)?;
                let raw = r.logical_bytes().ok_or_else(bad)?;
                let s = std::str::from_utf8(raw)
                    .map_err(|_| RecordError::Format("invalid generated text"))?;
                return Ok(Shape::Text(Text::with_options(
                    ctx, pos, s, height, angle, align, reflect,
                )?));
            }
            _ => {}
        }
    }
    if e.kind == EventKind::Path && !e.cut {
        return Ok(Shape::Path(Path::new(ctx, &points, width, ty, begin, finish)?));
    }
    if points.len() < 4 || points.first() != points.last() {
        return Err(bad().into());
    }
    points.pop();
    boundary(ctx, e, points)
}
