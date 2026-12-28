//! Layer queries on a live prefix, a frozen cell, or an instance in its parent frame.
use crate::{
    CellBuilder, FrozenCell, Instance, Layer, LayerKind, LayoutError, PlacementId, Pose,
    ReadContext, Result, Shape, cell::interior, reserve,
};
use laylark_diag::codes;
use laylark_geom::{Box2, GeomContext, PathClass, Point, Region};
use laylark_num::Num;

#[derive(Clone, Copy, Default)]
pub enum Window<'a> {
    #[default]
    All,
    Box(&'a Box2),
    Region(&'a Region),
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Label {
    pub position: Point,
    /// Logical bytes. W15 exposes a string iff utf8() succeeds, including embedded NUL.
    pub text: Vec<u8>,
    pub path: Vec<PlacementId>,
    pub source: PlacementId,
}

impl Label {
    pub fn utf8(&self) -> Option<&str> {
        std::str::from_utf8(&self.text).ok()
    }
}

pub trait Readback {
    fn region(
        &self,
        read: &mut ReadContext<'_>,
        layer: &Layer,
        window: Window<'_>,
    ) -> Result<Region>;
    fn texts(
        &self,
        read: &mut ReadContext<'_>,
        layer: &Layer,
        window: Window<'_>,
    ) -> Result<Vec<Label>>;
}

enum Start<'a> {
    Active(&'a CellBuilder),
    Cell(&'a FrozenCell),
    Placed(&'a Instance),
}

macro_rules! readback {
    ($ty:ty,$start:ident) => {
        impl Readback for $ty {
            fn region(
                &self,
                read: &mut ReadContext<'_>,
                layer: &Layer,
                window: Window<'_>,
            ) -> Result<Region> {
                Ok(query(read, Start::$start(self), layer, window, false)?.area)
            }
            fn texts(
                &self,
                read: &mut ReadContext<'_>,
                layer: &Layer,
                window: Window<'_>,
            ) -> Result<Vec<Label>> {
                Ok(query(read, Start::$start(self), layer, window, true)?.labels)
            }
        }
    };
}
readback!(CellBuilder, Active);
readback!(FrozenCell, Cell);
readback!(Instance, Placed);

// Only report irrational coordinates once the union and the window are known.
// An unresolved origin may cancel at a deeper level, even for a full-layer read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingArea {
    None,
    Rotated,
    UnknownOrigin,
}

struct Query<'a> {
    window: Window<'a>,
    clip: Option<Region>,
    text: bool,
    area: Region,
    labels: Vec<Label>,
    path: Vec<PlacementId>,
    pending: PendingArea,
    opaque_window: Option<&'static str>,
    unresolved_text: bool,
    rotated_placements: u8,
    counted_placement: bool,
    odd_45: bool,
}

// A path and its window must use one frame. Transform the rational window
// instead of approximating or reclassifying the path's outline.
fn local_window(ctx: &mut GeomContext, pose: &Pose, w: &Region) -> Result<Region> {
    let inv = pose.orthogonal()?.inverse(ctx)?;
    let scale = Num::ONE.div(&pose.scale()).expect("positive MAG");
    let mut inverse =
        Pose::new(inv.orient, Point::new(&inv.offset.x * &scale, &inv.offset.y * &scale));
    inverse.mag = Some(scale);
    let Shape::Region(local) = Shape::Region(w.clone()).placed(ctx, &inverse)? else {
        unreachable!()
    };
    Ok(local)
}

impl Query<'_> {
    fn shape(
        &mut self,
        ctx: &mut GeomContext,
        pose: Option<&Pose>,
        source: PlacementId,
        shape: Shape,
        mask: Option<&Region>,
    ) -> Result<()> {
        if let Some((point, text)) = shape.label() {
            if !self.text {
                return Ok(());
            }
            if let Some(mask) = mask
                && interior(ctx, mask, point)?
            {
                return Ok(());
            }
            let Some(pose) = pose else {
                self.unresolved_text = true;
                return Ok(());
            };
            let position = match pose.point(ctx, point) {
                Err(e) if e.is(codes::E9_1) && !matches!(self.window, Window::All) => {
                    return Err(LayoutError::NotImplemented("nonorthogonal text selection"));
                }
                result => result?,
            };
            let hit = match self.window {
                Window::All => true,
                Window::Box(b) => {
                    b.x0() <= &position.x
                        && &position.x <= b.x1()
                        && b.y0() <= &position.y
                        && &position.y <= b.y1()
                }
                Window::Region(r) => r.contains_point(ctx, &position)?,
            };
            if hit {
                let mut path = Vec::new();
                reserve(&mut path, self.path.len())?;
                path.extend_from_slice(&self.path);
                reserve(&mut self.labels, 1)?;
                let mut bytes = Vec::new();
                reserve(&mut bytes, text.len())?;
                bytes.extend_from_slice(text);
                self.labels.push(Label { position, text: bytes, path, source });
            }
            return Ok(());
        }
        if self.text || shape.pass_through() {
            return Ok(());
        }
        let Some(mut region) = shape.area(ctx)? else {
            // Opaque contact is independent of union coverage. Defer unknown
            // contact so a later definite E9-2 still takes priority.
            let exact = pose.filter(|p| p.orient().is_some());
            let hits = if let Some(view) = shape.outline(ctx)? {
                match (view.class(), &self.clip) {
                    (PathClass::P2, _) if shape.path_width_zero() => false,
                    (PathClass::P2 | PathClass::P6, Some(w)) => {
                        let Some(pose) = exact else {
                            self.opaque_window = Some("nonorthogonal path window contact");
                            return Ok(());
                        };
                        let local = local_window(ctx, pose, w)?;
                        view.intersects_interior(ctx, &local)?
                    }
                    _ => true,
                }
            } else if let Some(w) = &self.clip {
                let Some(pose) = exact else {
                    self.opaque_window = Some("nonorthogonal polygon window contact");
                    return Ok(());
                };
                let b = match &shape {
                    Shape::Polygon(p) => p.bbox(ctx)?,
                    Shape::Record(r) => r.xy_bounds(ctx)?,
                    _ => unreachable!("non-area shape"),
                };
                let b = Shape::Box(b).placed(ctx, pose)?.area(ctx)?.expect("box area");
                w.intersects(ctx, &b)?
            } else {
                true
            };
            if hits {
                return Err(LayoutError::invalid(
                    codes::E9_2,
                    "read window meets an opaque outline",
                ));
            }
            return Ok(());
        };
        if let Some(mask) = mask {
            region = region.difference(ctx, mask)?;
        }
        if region.is_empty(ctx)? {
            return Ok(());
        }
        let Some(pose) = pose else {
            self.pending = PendingArea::UnknownOrigin;
            return Ok(());
        };
        if pose.orient().is_none() {
            if !self.counted_placement {
                self.rotated_placements = self.rotated_placements.saturating_add(1);
                self.counted_placement = true;
                self.odd_45 |=
                    pose.degrees().rem(&Num::from(90)).expect("positive modulus") == Num::from(45);
            }
            if self.pending == PendingArea::None {
                self.pending = PendingArea::Rotated;
            }
            return Ok(());
        }
        let Shape::Region(mapped) = Shape::Region(region).placed(ctx, pose)? else {
            unreachable!()
        };
        self.area = self.area.union(ctx, &mapped)?;
        Ok(())
    }
}

// One pending cursor per reference, regardless of array multiplicity. Depth is
// represented by a fallible work stack instead of the host call stack. None
// denotes a subtree whose origin cannot be represented as a rational point.
enum Frame {
    Cell(std::sync::Arc<FrozenCell>, Option<Pose>),
    Members(Instance, Option<Pose>, u32, usize),
}

fn query<'a>(
    read: &mut ReadContext<'_>,
    start: Start<'_>,
    layer: &Layer,
    window: Window<'a>,
    text: bool,
) -> Result<Query<'a>> {
    if layer.kind() == LayerKind::Negative {
        return Err(LayoutError::invalid(codes::E9_4, "negative layer readback"));
    }
    let clip = match window {
        Window::All => None,
        Window::Region(r) => Some(r.clone()),
        Window::Box(b) if !text => Some(Region::from_box(read.geom, b.clone())?),
        Window::Box(_) => None,
    };
    let mut q = Query {
        window,
        clip,
        text,
        area: Region::default(),
        labels: Vec::new(),
        path: Vec::new(),
        pending: PendingArea::None,
        opaque_window: None,
        unresolved_text: false,
        rotated_placements: 0,
        counted_placement: false,
        odd_45: false,
    };
    if let Some(w) = &q.clip
        && w.is_empty(read.geom)?
    {
        return Ok(q);
    }
    let mut stack = Vec::new();
    reserve(&mut stack, 1)?;
    let identity = Some(Pose::default());
    match start {
        Start::Cell(c) => {
            if c.has_content(layer, text) {
                q.counted_placement = false;
                c.visit(read, |ctx, e, shape| {
                    if let Some(r) = e.instance.as_ref() {
                        reserve(&mut stack, 1)?;
                        stack.push(Frame::Members((**r).clone(), identity.clone(), 0, q.path.len()));
                    } else if e.layer.as_ref() == Some(layer)
                        && let Some(s) = shape
                    {
                        q.shape(ctx, identity.as_ref(), e.id(), s, None)?;
                    }
                    Ok(())
                })?;
            }
        }
        Start::Placed(p) => stack.push(Frame::Members(p.clone(), identity, 0, 0)),
        Start::Active(c) => {
            use crate::cell::PendingEntry;
            let mut mask = Region::default();
            let negative =
                if layer.kind() == LayerKind::Ordinary { Some(layer.negative()?) } else { None };
            for entry in &c.pending {
                let PendingEntry::Full(item) = entry else { continue };
                if negative.is_some() && item.event.layer == negative {
                    mask = mask.union(read.geom, item.area.as_ref().expect("negative area"))?;
                }
            }
            for (seq, entry) in c.pending.iter().enumerate() {
                let item = match entry {
                    PendingEntry::PlainBox { layer_idx, coords: [x0, y0, x1, y1] } => {
                        read.geom.work(1)?;
                        if &c.plain_layers[*layer_idx as usize] == layer {
                            let b = c.grid.dbu_to_box2(
                                read.geom,
                                [i64::from(*x0), i64::from(*y0), i64::from(*x1), i64::from(*y1)],
                            )?;
                            q.shape(
                                read.geom,
                                identity.as_ref(),
                                PlacementId {
                                    place_seq: seq as u64,
                                    flatten_copy: None,
                                    member: None,
                                },
                                Shape::Box(b),
                                Some(&mask),
                            )?;
                        }
                        continue;
                    }
                    PendingEntry::Full(item) => item,
                };
                if let Some(vf) = &item.virtual_flatten {
                    for inst in &vf.instances {
                        reserve(&mut stack, 1)?;
                        stack.push(Frame::Members(inst.instance.clone(), identity.clone(), 0, 0));
                    }
                    if vf.donor.has_content(layer, text) {
                        let transform = vf.pose.orthogonal()?;
                        let mut copy_idx = 0_u64;
                        vf.donor.visit_flat(read, |ctx, src, value| {
                            if src.pin_seq.is_some()
                                && value.as_ref().is_some_and(|v| v.label().is_some())
                            {
                                return Ok(());
                            }
                            let idx = copy_idx;
                            copy_idx += 1;
                            if src.instance.is_some() {
                                return Ok(());
                            }
                            if src.layer.as_ref() == Some(layer)
                                && let Some(s) = value
                            {
                                let tshape = s.transformed(ctx, &transform)?;
                                let id = PlacementId {
                                    place_seq: item.event.place_seq,
                                    flatten_copy: Some(idx),
                                    member: None,
                                };
                                q.shape(ctx, identity.as_ref(), id, tshape, Some(&mask))?;
                            }
                            Ok(())
                        })?;
                    }
                    continue;
                }
                let slice = if item.copies.is_empty() {
                    std::slice::from_ref(item.as_ref())
                } else {
                    &item.copies
                };
                for sub in slice {
                    read.geom.work(1)?;
                    if let Some(r) = &sub.event.instance {
                        reserve(&mut stack, 1)?;
                        stack.push(Frame::Members((**r).clone(), identity.clone(), 0, 0));
                    } else if sub.event.layer.as_ref() == Some(layer)
                        && let Some(s) = &sub.shape
                    {
                        q.shape(
                            read.geom,
                            identity.as_ref(),
                            sub.event.id(),
                            s.clone(),
                            Some(&mask),
                        )?;
                    }
                }
            }
        }
    }
    while let Some(frame) = stack.pop() {
        read.geom.work(1)?;
        match frame {
            Frame::Members(r, parent, n, depth) => {
                // No array member can contribute on a missing layer. In particular,
                // do not try to transform an irrelevant irrational origin (§9.3).
                if !r.target().has_content(layer, text) {
                    continue;
                }
                let (cols, rows) = r
                    .spec
                    .array
                    .as_ref()
                    .map_or((1, 1), |a| (u32::from(a.cols), u32::from(a.rows)));
                let member = if r.spec.array.is_some() {
                    r.member(
                        u16::try_from(n / rows).expect("column"),
                        u16::try_from(n % rows).expect("row"),
                    )?
                } else {
                    r.clone()
                };
                let pose = match &parent {
                    None => None,
                    Some(p) => match member.spec.pose.then(read.geom, p) {
                        Err(e) if e.is(codes::E9_1) => None,
                        result => Some(result?),
                    },
                };
                q.path.truncate(depth);
                reserve(&mut q.path, 1)?;
                q.path.push(member.id());
                reserve(&mut stack, 2)?;
                let target = r.target.clone();
                if n + 1 < cols * rows {
                    stack.push(Frame::Members(r, parent, n + 1, depth));
                }
                stack.push(Frame::Cell(target, pose));
            }
            Frame::Cell(c, pose) => {
                if !c.has_content(layer, text) {
                    continue;
                }
                q.counted_placement = false;
                c.visit(read, |ctx, e, shape| {
                    if let Some(r) = e.instance.as_ref() {
                        reserve(&mut stack, 1)?;
                        stack.push(Frame::Members((**r).clone(), pose.clone(), 0, q.path.len()));
                    } else if e.layer.as_ref() == Some(layer)
                        && let Some(s) = shape
                    {
                        q.shape(ctx, pose.as_ref(), e.id(), s, None)?;
                    }
                    Ok(())
                })?;
            }
        }
    }
    if q.unresolved_text {
        return Err(LayoutError::NotImplemented("nested text origin"));
    }
    if let Some(reason) = q.opaque_window {
        return Err(LayoutError::NotImplemented(reason));
    }
    if q.pending != PendingArea::None {
        if let Some(w) = &q.clip {
            if q.area.contains(read.geom, w)? {
                q.area = w.clone();
                return Ok(q);
            }
            return Err(LayoutError::NotImplemented("nonorthogonal window contribution"));
        }
        if q.pending == PendingArea::UnknownOrigin
            || (q.odd_45 && q.rotated_placements >= 2)
            || !q.area.is_empty(read.geom)?
        {
            return Err(LayoutError::NotImplemented("nonorthogonal union contribution"));
        }
        return Err(LayoutError::invalid(codes::E9_1, "irrational area coordinates"));
    }
    if let Some(w) = &q.clip
        && !text
    {
        q.area = q.area.intersection(read.geom, w)?;
    }
    q.labels.sort_unstable_by(|a, b| {
        (&a.position, &a.text, &a.path, a.source).cmp(&(&b.position, &b.text, &b.path, b.source))
    });
    Ok(q)
}
