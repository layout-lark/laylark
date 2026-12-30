use crate::{
    Assembly, Budget, Charge, Event, EventKind, EventRun, Instance, ReadContext, Root, reserve,
    virtual_flatten::{apply_orient_i32, compose_dbu, dbu_to_transform},
};
use laylark_gds::{
    real8::Real8,
    writer::{Element, ElementBody, PathFields, Transform},
};
use laylark_geom::{Orient, RecordFields};
use std::{cell::RefCell, io::Write, sync::Arc};

use laylark_diag::codes;
use laylark_gds::writer::{LibraryHeader, PageOffset, StructureHeader, Writer};
use laylark_geom::{GeomContext, MAX_BOUNDARY_POINTS, Point, Region};
use laylark_record::{
    CompactElement, ElementData, Hash, Layer as PhysicalLayer, PathEnds, RecordError,
    SegmentBuilder,
    blob::{BlobInfo, BlobStage, BlobStore, ReadAt},
};

use crate::{FrozenCell, Grid, Layer, LayoutError, Limits, Result, Shape, Usage, grid::CheckedBox};

pub(crate) struct Elements<'a, S> {
    pub(crate) grid: &'a Grid,
    pub(crate) budget: &'a mut Budget,
    limits: Limits,
    pub(crate) usage: Usage,
    pub(crate) builder: SegmentBuilder<S>,
    last_flushed_pages: usize,
    unflushed_bytes: u64,
    pending_elem_bytes: u64,
}

impl<'a, S: FnMut(Hash, &[u8]) -> laylark_record::Result<()>> Elements<'a, S> {
    pub(crate) fn new(grid: &'a Grid, limits: Limits, save: S, budget: &'a mut Budget) -> Self {
        Self {
            budget,
            grid,
            limits,
            usage: Usage::default(),
            builder: SegmentBuilder::new(save),
            last_flushed_pages: 0,
            unflushed_bytes: 0,
            pending_elem_bytes: 0,
        }
    }

    fn release_if_flushed(&mut self) {
        let pages = self.builder.pages_flushed();
        let cur = std::mem::take(&mut self.pending_elem_bytes);
        if pages != self.last_flushed_pages {
            self.last_flushed_pages = pages;
            let flushed = std::mem::take(&mut self.unflushed_bytes);
            self.budget.release(flushed);
        }
        self.unflushed_bytes = self.unflushed_bytes.saturating_add(cur);
    }

    fn push_compact(&mut self, element: CompactElement<'_>) -> Result<()> {
        self.builder.push_compact(element)?;
        self.release_if_flushed();
        Ok(())
    }

    fn charge(&mut self, points: u64) -> Result<()> {
        if self.usage.elements >= self.limits.elements {
            return Err(LayoutError::limit("elements", self.limits.elements));
        }
        if points > self.limits.points - self.usage.points {
            return Err(LayoutError::limit("points", self.limits.points));
        }
        self.budget.accept(Charge::Element { points })?;
        let amount = points.saturating_mul(8).saturating_add(16);
        let prev = std::mem::replace(&mut self.pending_elem_bytes, amount);
        self.unflushed_bytes = self.unflushed_bytes.saturating_add(prev);
        self.usage.elements += 1;
        self.usage.points += points;
        Ok(())
    }

    fn boundary(
        &mut self,
        layer: PhysicalLayer,
        points: &[Point],
        close: bool,
        fields: &RecordFields,
    ) -> Result<()> {
        self.charge(points.len() as u64 + u64::from(close))?;
        let mut xy = Vec::new();
        reserve(&mut xy, points.len() + usize::from(close))?;
        for point in points {
            xy.push(self.grid.xy(point)?);
        }
        if close {
            xy.push(xy[0]);
        }
        if *fields != RecordFields::default() {
            return self
                .raw(ElementBody::Boundary { layer: (layer.0, layer.1), points: &xy }, fields);
        }
        self.push_compact(CompactElement::Boundary { layer, points: &xy })?;
        Ok(())
    }

    pub(crate) fn boundary_dbu(
        &mut self,
        layer: PhysicalLayer,
        points: &[[i32; 2]],
        fields: &RecordFields,
    ) -> Result<()> {
        self.charge(points.len() as u64)?;
        if *fields != RecordFields::default() {
            return self.raw(ElementBody::Boundary { layer: (layer.0, layer.1), points }, fields);
        }
        self.push_compact(CompactElement::Boundary { layer, points })?;
        Ok(())
    }

    pub(crate) fn reference(&mut self, r: &Instance) -> Result<()> {
        let spec = r.reference();
        let p = &spec.pose;
        let target = r.target().name_bytes();
        let mag = p.mag.as_ref().map(Real8::encode_exact).transpose()?;
        let angle = p.angle.as_ref().map(Real8::encode_exact).transpose()?;
        let flags = p.flags();
        let compact = spec.fields == RecordFields::default()
            && !p.mag.as_ref().is_some_and(|n| *n == laylark_num::Num::ONE)
            && !p.angle.as_ref().is_some_and(|n| n.is_zero());
        let native = (flags != 0 || mag.is_some() || angle.is_some()).then_some(Transform {
            flags,
            magnification: mag,
            angle,
        });
        let transform = laylark_record::Transform {
            flags,
            mag: mag.map(Real8::bytes),
            angle: angle.map(Real8::bytes),
        };
        if let Some(a) = &spec.array {
            self.charge(3)?;
            let [s, c, b] = a.native_points(&p.origin);
            let points = [self.grid.xy(&s)?, self.grid.xy(&c)?, self.grid.xy(&b)?];
            if !compact {
                self.raw(
                    ElementBody::ARef {
                        target,
                        points,
                        columns: a.cols,
                        rows: a.rows,
                        transform: native,
                    },
                    &spec.fields,
                )?;
                return Ok(());
            }
            self.push_compact(CompactElement::ARef {
                name: target,
                points,
                columns: a.cols,
                rows: a.rows,
                transform,
            })?;
            Ok(())
        } else {
            self.charge(1)?;
            let origin = self.grid.xy(&p.origin)?;
            if !compact {
                self.raw(ElementBody::SRef { target, origin, transform: native }, &spec.fields)?;
                return Ok(());
            }
            self.push_compact(CompactElement::SRef { name: target, origin, transform })?;
            Ok(())
        }
    }

    // I-03 validates elements inside library scope. Stage only one exceptional
    // row at a time and pass exactly the opener through ENDEL to I-06.
    fn raw(&mut self, body: ElementBody<'_>, fields: &RecordFields) -> Result<()> {
        let mut properties = Vec::new();
        if let Some(props) = fields.props() {
            reserve(&mut properties, props.as_slice().len())?;
            for (attr, v) in props.as_slice() {
                properties.push((*attr, v.as_bytes()));
            }
        }
        // All variable fields except properties fit one XY or string record.
        // Budget the row before I-03 appends to the caller-owned staging buffer.
        let payload = match &body {
            ElementBody::Boundary { points, .. }
            | ElementBody::Node { points, .. }
            | ElementBody::Box { points, .. }
            | ElementBody::Path { points, .. } => points.len() * 8,
            ElementBody::Text { text, .. } => text.len(),
            ElementBody::SRef { target, .. } | ElementBody::ARef { target, .. } => target.len(),
            _ => 0,
        };
        let capacity = properties.iter().try_fold(payload.saturating_add(512), |n, (_, p)| {
            n.checked_add(p.len() + 11).ok_or_else(crate::budget::capacity)
        })?;
        self.budget.accept(Charge::RawBytes(capacity as u64))?;
        let mut bytes = Vec::new();
        reserve(&mut bytes, capacity)?;
        let mut writer = Writer::new(&mut bytes);
        writer.write_library_header(LibraryHeader {
            version: 600,
            timestamps: TIMESTAMPS,
            name: b"L",
            units: self.grid.units(),
            reference_libraries: None,
            fonts: None,
            attribute_table: None,
            generations: None,
        })?;
        writer.begin_structure(StructureHeader {
            timestamps: TIMESTAMPS,
            name: b"S",
            class: None,
        })?;
        let start = writer.write_element(Element {
            body,
            flags: fields.elflags(),
            plex: fields.plex(),
            properties: &properties,
        })?;
        drop(writer);
        let push_res = self.builder.push_gds_element(
            &bytes[usize::try_from(start).map_err(|_| crate::budget::capacity())?..],
        );
        drop(bytes);
        self.budget.release(capacity as u64);
        push_res?;
        self.release_if_flushed();
        Ok(())
    }

    pub(crate) fn emit(
        &mut self,
        ctx: &mut GeomContext,
        layer: &Layer,
        shape: &Shape,
        area: Option<&Region>,
        checked_box: Option<CheckedBox>,
        fields: &RecordFields,
    ) -> Result<()> {
        let (l, d) = layer.physical().expect("ordinary output layer");
        let layer = PhysicalLayer(l, d);
        match shape {
            Shape::Record(r) => {
                use laylark_geom::XyKind;
                self.charge(r.points().len() as u64)?;
                let mut xy = Vec::new();
                reserve(&mut xy, r.points().len())?;
                for p in r.points() {
                    xy.push(self.grid.xy(p)?);
                }
                let layer = (l, d);
                let points = &xy;
                let encode = |v: &Option<laylark_num::Num>| {
                    v.as_ref().map(|n| self.grid.encode(n)).transpose()
                };
                let body = match r.xy_kind() {
                    Some(XyKind::Boundary) => ElementBody::Boundary { layer, points },
                    Some(XyKind::Box) => ElementBody::Box { layer, points },
                    Some(XyKind::Node) => ElementBody::Node { layer, points },
                    Some(XyKind::Path(f)) => ElementBody::Path {
                        layer,
                        points,
                        fields: PathFields {
                            width: encode(&f.width)?,
                            path_type: f.pathtype.map(|t| i16::from(t as u8)),
                        },
                        begin_extension: encode(&f.bgnext)?,
                        end_extension: encode(&f.endext)?,
                    },
                    None => {
                        let (text, f) = r.text().expect("record text");
                        let flags = (u16::from(f.reflect) << 15)
                            | (u16::from(f.abs_mag) << 2)
                            | (u16::from(f.abs_angle) << 1);
                        let transform = (flags != 0 || f.mag.is_some() || f.angle.is_some())
                            .then_some(Transform {
                                flags,
                                magnification: f
                                    .mag
                                    .as_ref()
                                    .map(Real8::encode_exact)
                                    .transpose()?,
                                angle: f.angle.as_ref().map(Real8::encode_exact).transpose()?,
                            });
                        ElementBody::Text {
                            layer,
                            origin: points[0],
                            text: text.as_bytes(),
                            presentation: f.presentation,
                            fields: PathFields {
                                width: encode(&f.width)?,
                                path_type: f.pathtype.map(|t| i16::from(t as u8)),
                            },
                            transform,
                        }
                    }
                };
                self.raw(body, fields)
            }
            Shape::Text(t) => {
                self.charge(1)?;
                let origin = self.grid.xy(t.position())?;
                if !t.is_plain() || *fields != RecordFields::default() {
                    let flags = u16::from(t.reflect()) << 15;
                    let transform = (flags != 0 || t.height().is_some() || t.angle().is_some())
                        .then_some(Transform {
                            flags,
                            magnification: t.height().map(Real8::encode_exact).transpose()?,
                            angle: t.angle().map(Real8::encode_exact).transpose()?,
                        });
                    return self.raw(
                        ElementBody::Text {
                            layer: (l, d),
                            origin,
                            text: t.text().as_bytes(),
                            presentation: t.align().map(laylark_geom::TextAlign::presentation_bits),
                            fields: PathFields::default(),
                            transform,
                        },
                        fields,
                    );
                }
                self.push_compact(CompactElement::Text {
                    layer,
                    origin,
                    text: t.text().as_bytes(),
                })?;
                Ok(())
            }
            Shape::Path(p) => {
                if p.points().len() > 8191 {
                    return Err(LayoutError::invalid(codes::E10_2, "PATH exceeds 8191 points"));
                }
                self.charge(p.points().len() as u64)?;
                let mut points = Vec::new();
                reserve(&mut points, p.points().len())?;
                for v in p.points() {
                    points.push(self.grid.xy(v)?);
                }
                let f = p.fields();
                let encode = |n: &Option<laylark_num::Num>| {
                    n.as_ref().map(|v| self.grid.encode(v)).transpose()
                };
                self.raw(
                    ElementBody::Path {
                        layer: (l, d),
                        points: &points,
                        fields: PathFields {
                            width: encode(&f.width)?,
                            path_type: f.pathtype.map(|t| i16::from(t as u8)),
                        },
                        begin_extension: if f.pathtype == Some(laylark_geom::PathEnd::Custom) {
                            encode(&f.bgnext)?
                        } else {
                            None
                        },
                        end_extension: if f.pathtype == Some(laylark_geom::PathEnd::Custom) {
                            encode(&f.endext)?
                        } else {
                            None
                        },
                    },
                    fields,
                )
            }
            Shape::Box(b) => {
                if let Some(CheckedBox([x0, y0, x1, y1])) = checked_box {
                    self.boundary_dbu(
                        layer,
                        &[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]],
                        fields,
                    )
                } else {
                    self.boundary(
                        layer,
                        &[
                            b.lower_left().clone(),
                            Point::new(b.x1().clone(), b.y0().clone()),
                            b.upper_right().clone(),
                            Point::new(b.x0().clone(), b.y1().clone()),
                        ],
                        true,
                        fields,
                    )
                }
            }
            Shape::Polygon(p) if p.points().len() < usize::from(MAX_BOUNDARY_POINTS) => {
                self.boundary(layer, p.points(), true, fields)
            }
            Shape::Polygon(_) | Shape::Region(_) => {
                let invalid = || {
                    LayoutError::invalid(codes::E10_2, "cannot split an overlong non-area polygon")
                };
                let r = area.ok_or_else(invalid)?;
                if matches!(shape, Shape::Polygon(_)) && r.is_empty(ctx)? {
                    return Err(invalid());
                }
                r.visit_boundaries(ctx, |xy| self.boundary(layer, xy, false, fields))
            }
        }
    }
}

// Generated structures always have the same modification/access time (10.2.4).
const TIMESTAMPS: [i16; 12] = [100, 1, 1, 0, 0, 0, 100, 1, 1, 0, 0, 0];

/// Convenience entry for generated roots. Use Assembly with an explicit shared
/// geometry context in the evaluator.
pub fn write_leaves<W: Write, B: AsRef<[u8]>>(
    sink: W,
    header: LibraryHeader<'_>,
    roots: &[&FrozenCell],
    blobs: &dyn BlobStore,
    mut load: impl FnMut(Hash) -> laylark_record::Result<B>,
) -> Result<(W, Vec<Vec<PageOffset>>)> {
    let mut calls = Vec::new();
    reserve(&mut calls, roots.len())?;
    for (id, cell) in roots.iter().enumerate() {
        calls.push(Root { cell, id: id as u64, binding: None });
    }
    let mut ctx = GeomContext::default();
    let mut pages = |h| load(h).map(|b| Arc::from(b.as_ref()));
    let assembly = Assembly::new(&mut ReadContext::new(&mut ctx, &mut pages), &calls)?;
    assembly.write(sink, header, blobs, load)
}

// Imported raw rows live in the staged blob store. Generated rows exceeding
// the page size were saved by freeze using the same callback as page data.
// I-03 asks for a page and then its blobs serially, so each callback borrow
// ends before the next lookup. A returned snapshot owns its bytes.
struct OutputSources<'a, F> {
    blobs: &'a dyn BlobStore,
    load: RefCell<F>,
}

struct Snapshot<B>(B);
impl<B: AsRef<[u8]>> ReadAt for Snapshot<B> {
    fn length(&self) -> u64 {
        self.0.as_ref().len() as u64
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> laylark_record::Result<usize> {
        self.0.as_ref().read_at(offset, buffer)
    }
}

impl<B, F: FnMut(Hash) -> laylark_record::Result<B>> OutputSources<'_, F> {
    fn lookup(&self, hash: Hash) -> laylark_record::Result<B> {
        let mut load =
            self.load.try_borrow_mut().map_err(|_| RecordError::Format("recursive layout load"))?;
        load(hash)
    }
}

impl<'a, B: AsRef<[u8]> + 'a, F: FnMut(Hash) -> laylark_record::Result<B>> BlobStore
    for OutputSources<'a, F>
{
    fn get(&self, hash: Hash) -> laylark_record::Result<Option<Box<dyn ReadAt + '_>>> {
        if let Some(blob) = self.blobs.get(hash)? {
            return Ok(Some(blob));
        }
        Ok(Some(Box::new(Snapshot(self.lookup(hash)?))))
    }
    fn stage(&self) -> laylark_record::Result<Box<dyn BlobStage + '_>> {
        Err(RecordError::Format("read-only layout output source"))
    }
    fn delete(&self, _: Hash) -> laylark_record::Result<()> {
        Err(RecordError::Format("read-only layout output source"))
    }
    fn list(&self) -> laylark_record::Result<Vec<BlobInfo>> {
        Err(RecordError::Format("layout loader has no directory"))
    }
}

impl Assembly<'_> {
    pub fn write<W: Write, B: AsRef<[u8]>>(
        &self,
        sink: W,
        mut header: LibraryHeader<'_>,
        blobs: &dyn BlobStore,
        load: impl FnMut(Hash) -> laylark_record::Result<B>,
    ) -> Result<(W, Vec<Vec<PageOffset>>)> {
        let roots = self.structures();
        if header.units != roots[0].grid().units() {
            return Err(LayoutError::invalid(codes::E5_4, "inconsistent output units"));
        }
        header.timestamps = TIMESTAMPS;
        let mut writer = Writer::new(sink);
        writer.write_library_header(header)?;
        let mut offsets = Vec::new();
        reserve(&mut offsets, roots.len())?;
        let sources = OutputSources { blobs, load: RefCell::new(load) };
        let mut scratch_pts = Vec::new();
        let mut passthrough_buf = Vec::new();
        let mut reencode_buf = Vec::new();
        let mut ctx = GeomContext::default();
        for cell in roots {
            writer.begin_structure(StructureHeader {
                timestamps: TIMESTAMPS,
                name: cell.name_bytes(),
                class: cell.strclass(),
            })?;
            if let Some(ext) = cell.external_body() {
                if let Some(seg) = ext.materialized_segment() {
                    offsets.push(writer.write_segment(seg, &sources, |h| sources.lookup(h))?);
                } else if ext.physical_elements == 0 {
                    offsets.push(Vec::new());
                } else {
                    writer.begin_page()?;
                    ext.write_elements(&mut writer, &mut passthrough_buf, &mut reencode_buf)?;
                    offsets.push(vec![writer.end_page()?]);
                }
            } else if cell.virtual_flattens().is_empty() {
                offsets
                    .push(writer.write_segment(cell.segment(), &sources, |h| sources.lookup(h))?);
            } else if cell.usage().elements == 0 {
                offsets.push(Vec::new());
            } else {
                writer.begin_page()?;
                write_virtual_elements(&mut writer, cell, &sources, &mut scratch_pts, &mut ctx)?;
                offsets.push(vec![writer.end_page()?]);
            }
            writer.end_structure()?;
        }
        writer.end_library()?;
        Ok((writer.finish()?, offsets))
    }
}

enum OwnEvent<'a> {
    Instance,
    Event(&'a Event),
}

fn find_own_event(cell: &FrozenCell, gds_ordinal: u64) -> Result<OwnEvent<'_>> {
    let runs = cell.event_runs();
    let idx = runs.partition_point(|r| r.phys_end() <= gds_ordinal);
    let run = runs.get(idx).ok_or(RecordError::Format("missing layout event"))?;
    if let EventRun::PlainRef { phys, .. } = run {
        if u64::from(*phys) == gds_ordinal {
            return Ok(OwnEvent::Instance);
        }
        return Err(RecordError::Format("layout ordinal mismatch").into());
    }
    let evt =
        run.as_full().ok_or(RecordError::Format("unexpected compact box event for raw element"))?;
    if evt.kind == EventKind::Flatten {
        let cidx = evt.copies.partition_point(|e| e.physical.end <= gds_ordinal);
        evt.copies
            .get(cidx)
            .filter(|e| e.physical.contains(&gds_ordinal))
            .map(OwnEvent::Event)
            .ok_or_else(|| RecordError::Format("missing flatten copy event").into())
    } else if evt.physical.contains(&gds_ordinal) {
        Ok(OwnEvent::Event(evt))
    } else {
        Err(RecordError::Format("layout ordinal mismatch").into())
    }
}

fn rect_points(min: [i32; 2], max: [i32; 2], orientation: u8) -> [[i32; 2]; 5] {
    let corners = [min, [max[0], min[1]], max, [min[0], max[1]]];
    let start = usize::from(orientation & 3);
    let step = if orientation & 4 == 0 { 1 } else { 3 };
    std::array::from_fn(|i| corners[(start + step * i) % 4])
}

fn write_instance_direct<W: Write>(
    writer: &mut Writer<W>,
    grid: &Grid,
    r: &Instance,
) -> Result<()> {
    let spec = r.reference();
    let p = &spec.pose;
    let target = r.target().name_bytes();
    let mag = p.mag.as_ref().map(Real8::encode_exact).transpose()?;
    let angle = p.angle.as_ref().map(Real8::encode_exact).transpose()?;
    let flags = p.flags();
    let transform = (flags != 0 || mag.is_some() || angle.is_some()).then_some(Transform {
        flags,
        magnification: mag,
        angle,
    });
    let mut properties = Vec::new();
    if let Some(props) = spec.fields.props() {
        reserve(&mut properties, props.as_slice().len())?;
        for (attr, v) in props.as_slice() {
            properties.push((*attr, v.as_bytes()));
        }
    }
    let body = if let Some(a) = &spec.array {
        let [s, c, b] = a.native_points(&p.origin);
        let points = [grid.xy(&s)?, grid.xy(&c)?, grid.xy(&b)?];
        ElementBody::ARef { target, points, columns: a.cols, rows: a.rows, transform }
    } else {
        ElementBody::SRef { target, origin: grid.xy(&p.origin)?, transform }
    };
    writer.write_element(Element {
        body,
        flags: spec.fields.elflags(),
        plex: spec.fields.plex(),
        properties: &properties,
    })?;
    Ok(())
}

fn write_shape_direct<W: Write>(
    writer: &mut Writer<W>,
    grid: &Grid,
    layer: (u16, u16),
    shape: &Shape,
    fields: &RecordFields,
) -> Result<()> {
    let mut properties = Vec::new();
    if let Some(props) = fields.props() {
        reserve(&mut properties, props.as_slice().len())?;
        for (attr, v) in props.as_slice() {
            properties.push((*attr, v.as_bytes()));
        }
    }
    let encode = |v: &Option<laylark_num::Num>| v.as_ref().map(|n| grid.encode(n)).transpose();
    let mut xy = Vec::new();
    let body = match shape {
        Shape::Record(r) => {
            use laylark_geom::XyKind;
            reserve(&mut xy, r.points().len())?;
            for p in r.points() {
                xy.push(grid.xy(p)?);
            }
            match r.xy_kind() {
                Some(XyKind::Boundary) => ElementBody::Boundary { layer, points: &xy },
                Some(XyKind::Box) => ElementBody::Box { layer, points: &xy },
                Some(XyKind::Node) => ElementBody::Node { layer, points: &xy },
                Some(XyKind::Path(f)) => ElementBody::Path {
                    layer,
                    points: &xy,
                    fields: PathFields {
                        width: encode(&f.width)?,
                        path_type: f.pathtype.map(|t| i16::from(t as u8)),
                    },
                    begin_extension: encode(&f.bgnext)?,
                    end_extension: encode(&f.endext)?,
                },
                None => {
                    let (text, f) = r.text().expect("record text");
                    let tflags = (u16::from(f.reflect) << 15)
                        | (u16::from(f.abs_mag) << 2)
                        | (u16::from(f.abs_angle) << 1);
                    let transform = (tflags != 0 || f.mag.is_some() || f.angle.is_some())
                        .then_some(Transform {
                            flags: tflags,
                            magnification: f.mag.as_ref().map(Real8::encode_exact).transpose()?,
                            angle: f.angle.as_ref().map(Real8::encode_exact).transpose()?,
                        });
                    ElementBody::Text {
                        layer,
                        origin: xy[0],
                        text: text.as_bytes(),
                        presentation: f.presentation,
                        fields: PathFields {
                            width: encode(&f.width)?,
                            path_type: f.pathtype.map(|t| i16::from(t as u8)),
                        },
                        transform,
                    }
                }
            }
        }
        Shape::Text(t) => {
            let tflags = u16::from(t.reflect()) << 15;
            let transform =
                (tflags != 0 || t.height().is_some() || t.angle().is_some()).then_some(Transform {
                    flags: tflags,
                    magnification: t.height().map(Real8::encode_exact).transpose()?,
                    angle: t.angle().map(Real8::encode_exact).transpose()?,
                });
            ElementBody::Text {
                layer,
                origin: grid.xy(t.position())?,
                text: t.text().as_bytes(),
                presentation: t.align().map(laylark_geom::TextAlign::presentation_bits),
                fields: PathFields::default(),
                transform,
            }
        }
        Shape::Path(p) => {
            reserve(&mut xy, p.points().len())?;
            for v in p.points() {
                xy.push(grid.xy(v)?);
            }
            let f = p.fields();
            ElementBody::Path {
                layer,
                points: &xy,
                fields: PathFields {
                    width: encode(&f.width)?,
                    path_type: f.pathtype.map(|t| i16::from(t as u8)),
                },
                begin_extension: if f.pathtype == Some(laylark_geom::PathEnd::Custom) {
                    encode(&f.bgnext)?
                } else {
                    None
                },
                end_extension: if f.pathtype == Some(laylark_geom::PathEnd::Custom) {
                    encode(&f.endext)?
                } else {
                    None
                },
            }
        }
        Shape::Box(b) => {
            let pts = [
                grid.xy(b.lower_left())?,
                grid.xy(&Point::new(b.x1().clone(), b.y0().clone()))?,
                grid.xy(b.upper_right())?,
                grid.xy(&Point::new(b.x0().clone(), b.y1().clone()))?,
                grid.xy(b.lower_left())?,
            ];
            xy.extend_from_slice(&pts);
            ElementBody::Boundary { layer, points: &xy }
        }
        Shape::Polygon(p) => {
            reserve(&mut xy, p.points().len() + 1)?;
            for v in p.points() {
                xy.push(grid.xy(v)?);
            }
            xy.push(xy[0]);
            ElementBody::Boundary { layer, points: &xy }
        }
        Shape::Region(_) => {
            return Err(RecordError::Format("unexpected unsplit region in virtual flatten").into());
        }
    };
    writer.write_element(Element {
        body,
        flags: fields.elflags(),
        plex: fields.plex(),
        properties: &properties,
    })?;
    Ok(())
}

struct WriteFrame<'a, B> {
    cell: &'a FrozenCell,
    orient: Orient,
    offset_dbu: [i64; 2],
    skip_pin_labels: bool,
    is_root: bool,
    span_idx: usize,
    gds_ordinal: u64,
    page_idx: usize,
    next_elem_in_page: usize,
    page_bytes: Option<B>,
}

fn write_virtual_elements<W: Write, B: AsRef<[u8]>, F: FnMut(Hash) -> laylark_record::Result<B>>(
    writer: &mut Writer<W>,
    root_cell: &FrozenCell,
    sources: &OutputSources<'_, F>,
    scratch_pts: &mut Vec<[i32; 2]>,
    ctx: &mut GeomContext,
) -> Result<()> {
    let mut stack: Vec<WriteFrame<'_, B>> = Vec::new();
    reserve(&mut stack, 8)?;
    stack.push(WriteFrame {
        cell: root_cell,
        orient: Orient::R0,
        offset_dbu: [0, 0],
        skip_pin_labels: false,
        is_root: true,
        span_idx: 0,
        gds_ordinal: 0,
        page_idx: 0,
        next_elem_in_page: 0,
        page_bytes: None,
    });
    let mut root_gds_ordinal = 0_u64;
    let mut active_root_span: Option<(&crate::VirtualFlattenSpan, usize)> = None;

    'outer: while let Some(frame) = stack.last_mut() {
        let cell = frame.cell;
        let spans = cell.virtual_flattens();
        let dir = cell.segment().directory();

        // Check if a virtual span starts at the current gds_ordinal before any page element.
        if let Some(span) = spans.get(frame.span_idx)
            && span.virtual_ordinal_range.start == frame.gds_ordinal
        {
            let (child_orient, child_offset) =
                compose_dbu((frame.orient, frame.offset_dbu), (span.orient, span.offset_dbu))
                    .ok_or_else(|| LayoutError::invalid(codes::E8_2, "DBU coordinate overflow"))?;
            frame.gds_ordinal = span.virtual_ordinal_range.end;
            frame.span_idx += 1;
            if frame.is_root {
                active_root_span = Some((span, 0));
            }
            reserve(&mut stack, 1)?;
            stack.push(WriteFrame {
                cell: &span.donor,
                orient: child_orient,
                offset_dbu: child_offset,
                skip_pin_labels: true,
                is_root: false,
                span_idx: 0,
                gds_ordinal: 0,
                page_idx: 0,
                next_elem_in_page: 0,
                page_bytes: None,
            });
            continue 'outer;
        }

        if frame.page_idx >= dir.len() {
            let popped = stack.pop().expect("nonempty stack");
            if stack.len() == 1 && !popped.is_root {
                active_root_span = None;
            }
            continue 'outer;
        }

        if frame.page_bytes.is_none() {
            frame.page_bytes = Some(sources.lookup(dir[frame.page_idx].hash)?);
            frame.next_elem_in_page = 0;
        }

        let orient = frame.orient;
        let offset_dbu = frame.offset_dbu;
        let skip_pin_labels = frame.skip_pin_labels;
        let is_root = frame.is_root;
        let page_idx = frame.page_idx;
        let skip_n = frame.next_elem_in_page;
        let page = cell
            .segment()
            .open_page(page_idx, frame.page_bytes.as_ref().expect("loaded page").as_ref())?;
        let mut paused_for_span = false;

        for row in page.elements().skip(skip_n) {
            if let Some(span) = spans.get(frame.span_idx)
                && span.virtual_ordinal_range.start == frame.gds_ordinal
            {
                paused_for_span = true;
                break;
            }
            let row = row?;
            frame.next_elem_in_page += 1;
            let ord = frame.gds_ordinal;
            frame.gds_ordinal += 1;
            if skip_pin_labels && cell.is_pin_label(ord) {
                continue;
            }
            if is_root {
                writer.write_element_view(row, sources)?;
                root_gds_ordinal += 1;
                continue;
            }
            let cur_root_ord = root_gds_ordinal;
            root_gds_ordinal += 1;
            match row.data {
                ElementData::Rectangle { min, max, orientation } => {
                    let layer = row.layer.ok_or(RecordError::Format("missing layer"))?;
                    let pts = if cell.donor_meta().is_some_and(|m| m.is_uncut_box(ord)) {
                        let a = apply_orient_i32(orient, offset_dbu, min)?;
                        let b = apply_orient_i32(orient, offset_dbu, max)?;
                        let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
                        let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
                        [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
                    } else {
                        let raw = rect_points(min, max, orientation);
                        let p0 = apply_orient_i32(orient, offset_dbu, raw[0])?;
                        let p1 = apply_orient_i32(orient, offset_dbu, raw[1])?;
                        let p2 = apply_orient_i32(orient, offset_dbu, raw[2])?;
                        let p3 = apply_orient_i32(orient, offset_dbu, raw[3])?;
                        [p0, p1, p2, p3, p0]
                    };
                    writer.write_element(Element {
                        body: ElementBody::Boundary { layer: (layer.0, layer.1), points: &pts },
                        flags: None,
                        plex: None,
                        properties: &[],
                    })?;
                }
                ElementData::Polygon(pts) => {
                    let layer = row.layer.ok_or(RecordError::Format("missing layer"))?;
                    scratch_pts.clear();
                    reserve(scratch_pts, pts.len() + 1)?;
                    for &p in pts {
                        scratch_pts.push(apply_orient_i32(orient, offset_dbu, p)?);
                    }
                    if let Some(&first) = scratch_pts.first() {
                        scratch_pts.push(first);
                    }
                    writer.write_element(Element {
                        body: ElementBody::Boundary {
                            layer: (layer.0, layer.1),
                            points: scratch_pts,
                        },
                        flags: None,
                        plex: None,
                        properties: &[],
                    })?;
                }
                ElementData::Compact(CompactElement::Boundary { layer, points }) => {
                    scratch_pts.clear();
                    reserve(scratch_pts, points.len())?;
                    for &p in points {
                        scratch_pts.push(apply_orient_i32(orient, offset_dbu, p)?);
                    }
                    writer.write_element(Element {
                        body: ElementBody::Boundary {
                            layer: (layer.0, layer.1),
                            points: scratch_pts,
                        },
                        flags: None,
                        plex: None,
                        properties: &[],
                    })?;
                }
                ElementData::Compact(CompactElement::Text { layer, origin, text }) => {
                    let origin = apply_orient_i32(orient, offset_dbu, origin)?;
                    writer.write_element(Element {
                        body: ElementBody::Text {
                            layer: (layer.0, layer.1),
                            origin,
                            text,
                            presentation: None,
                            fields: PathFields::default(),
                            transform: None,
                        },
                        flags: None,
                        plex: None,
                        properties: &[],
                    })?;
                }
                ElementData::Compact(CompactElement::Path { layer, points, width, ends }) => {
                    scratch_pts.clear();
                    reserve(scratch_pts, points.len())?;
                    for &p in points {
                        scratch_pts.push(apply_orient_i32(orient, offset_dbu, p)?);
                    }
                    let (path_type, begin_extension, end_extension) = match ends {
                        PathEnds::Flush => (None, None, None),
                        PathEnds::Round => (Some(1), None, None),
                        PathEnds::Square => (Some(2), None, None),
                        PathEnds::Extended { start, end } => (Some(4), Some(start), Some(end)),
                    };
                    writer.write_element(Element {
                        body: ElementBody::Path {
                            layer: (layer.0, layer.1),
                            points: scratch_pts,
                            fields: PathFields { width: (width != 0).then_some(width), path_type },
                            begin_extension,
                            end_extension,
                        },
                        flags: None,
                        plex: None,
                        properties: &[],
                    })?;
                }
                ElementData::Compact(CompactElement::SRef { .. } | CompactElement::ARef { .. }) => {
                    // Reuse the root host's step-by-step pre-copied VirtualFlattenInstance so
                    // intermediate ANGLE presence (e.g. reflect=True + R90 + R270 -> Some(0))
                    // matches physical flatten byte-for-byte.
                    let (rspan, cursor) = active_root_span
                        .as_mut()
                        .ok_or(RecordError::Format("missing root span"))?;
                    while *cursor < rspan.instances.len()
                        && rspan.instances[*cursor].parent_ordinal < cur_root_ord
                    {
                        *cursor += 1;
                    }
                    let vinst = rspan
                        .instances
                        .get(*cursor)
                        .filter(|v| v.parent_ordinal == cur_root_ord)
                        .ok_or(RecordError::Format("missing virtual flatten instance"))?;
                    *cursor += 1;
                    write_instance_direct(writer, root_cell.grid(), &vinst.instance)?;
                }
                ElementData::Raw(_) | ElementData::External { .. } => {
                    let own = find_own_event(cell, ord)?;
                    let is_inst = match own {
                        OwnEvent::Instance => true,
                        OwnEvent::Event(evt) => evt.instance.is_some(),
                    };
                    if is_inst {
                        let (rspan, cursor) = active_root_span
                            .as_mut()
                            .ok_or(RecordError::Format("missing root span"))?;
                        while *cursor < rspan.instances.len()
                            && rspan.instances[*cursor].parent_ordinal < cur_root_ord
                        {
                            *cursor += 1;
                        }
                        let vinst = rspan
                            .instances
                            .get(*cursor)
                            .filter(|v| v.parent_ordinal == cur_root_ord)
                            .ok_or(RecordError::Format("missing virtual flatten instance"))?;
                        *cursor += 1;
                        write_instance_direct(writer, root_cell.grid(), &vinst.instance)?;
                    } else {
                        let OwnEvent::Event(evt) = own else { unreachable!() };
                        let layer = row.layer.ok_or(RecordError::Format("missing layer"))?;
                        let mut load = |h: Hash| -> laylark_record::Result<Arc<[u8]>> {
                            Ok(Arc::from(sources.lookup(h)?.as_ref()))
                        };
                        let mut read = ReadContext::new(ctx, &mut load);
                        let decoded = crate::store::decode(&mut read, cell.grid(), evt, row)?;
                        let transform = dbu_to_transform(cell.grid(), orient, offset_dbu);
                        let mut transformed = decoded.transformed(ctx, &transform)?;
                        let fields = transformed.flatten_fields(ctx)?;
                        write_shape_direct(
                            writer,
                            cell.grid(),
                            (layer.0, layer.1),
                            &transformed,
                            &fields,
                        )?;
                    }
                }
            }
        }
        if !paused_for_span {
            frame.page_idx += 1;
            frame.next_elem_in_page = 0;
            frame.page_bytes = None;
        }
    }
    Ok(())
}
