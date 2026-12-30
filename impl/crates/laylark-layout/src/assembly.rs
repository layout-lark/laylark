//! Separate physical master selection (11.3–4) and logical root selection (11.5).
use laylark_diag::{Diagnostic, ErrorCode, codes};
use laylark_geom::{GeomContext, GeometryRef, Point, RecordFields, Region};
use laylark_num::Num;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{
    Anchor, Array, CellSource, Event, FrozenCell, Instance, InstanceRef, Layer, LayerKind,
    LayoutError, ReadContext, Result, Shape, reserve,
};

/// Logical root ID and normalized top-level netlist binding are supplied by W15.
/// Different calls may share the very same immutable cell.
#[derive(Clone, Copy)]
pub struct Root<'a> {
    pub id: u64,
    pub cell: &'a FrozenCell,
    pub binding: Option<&'a [u8]>,
}

pub struct Assembly<'a> {
    roots: Vec<Root<'a>>,
    structures: Vec<&'a FrozenCell>,
}

// Address equality only eliminates repeated work on the same immutable object.
// Addresses never enter a comparison key, diagnostic, output order or logical ID.
fn memo(cell: &FrozenCell) -> *const FrozenCell {
    std::ptr::from_ref(cell)
}

impl<'a> Assembly<'a> {
    pub fn new(read: &mut ReadContext<'_>, roots: &[Root<'a>]) -> Result<Self> {
        let Some(first) = roots.first() else {
            return Err(LayoutError::invalid(codes::E5_5, "entry submitted no output roots"));
        };
        let mut ids = BTreeSet::new();
        let mut stack = Vec::new();
        reserve(&mut stack, roots.len())?;
        for r in roots {
            if !ids.insert(r.id) {
                return Err(LayoutError::invalid(codes::E5_6, "duplicate logical output root"));
            }
        }
        stack.extend(roots.iter().rev().map(|r| r.cell));
        let mut seen = BTreeSet::new();
        let mut names = BTreeMap::<&[u8], &FrozenCell>::new();
        let mut structures = Vec::new();
        let mut pairs = Vec::new();
        while let Some(cell) = stack.pop() {
            read.geom.work(1)?;
            if !seen.insert(memo(cell)) {
                continue;
            }
            cell.info().validate_name()?;
            if cell.grid() != first.cell.grid() {
                return Err(LayoutError::invalid(codes::E5_4, "roots use different grids"));
            }
            if let Some(&other) = names.get(cell.name_bytes()) {
                if other.info().cell_source.is_some() != cell.info().cell_source.is_some() {
                    return Err(conflict(
                        codes::E11_2,
                        other,
                        cell,
                        "mixed external and generated origins",
                    ));
                }
                reserve(&mut pairs, 1)?;
                pairs.push((other, cell));
            } else {
                names.insert(cell.name_bytes(), cell);
                reserve(&mut structures, 1)?;
                structures.push(cell);
            }
            // Even a merged parent may point at a conflicting logical child.
            for instance in cell.instances().rev() {
                reserve(&mut stack, 1)?;
                stack.push(instance.target());
            }
        }
        for (a, b) in pairs {
            if let Some(reason) = difference(read, a, b)? {
                return Err(conflict(codes::E11_1, a, b, reason));
            }
        }
        let mut calls = Vec::new();
        reserve(&mut calls, roots.len())?;
        calls.extend_from_slice(roots);
        Ok(Self { roots: calls, structures })
    }
    pub fn structures(&self) -> &[&'a FrozenCell] {
        &self.structures
    }
    pub fn roots(&self) -> &[Root<'a>] {
        &self.roots
    }
    pub fn root(&self, id: u64) -> Option<Root<'a>> {
        self.roots.iter().copied().find(|r| r.id == id)
    }

    /// Check only roots with this name. A failure leaves the output plan intact.
    pub fn select(&self, read: &mut ReadContext<'_>, name: &str) -> Result<Option<Root<'a>>> {
        self.select_bytes(read, name.as_bytes())
    }

    pub fn select_bytes(
        &self,
        read: &mut ReadContext<'_>,
        name: &[u8],
    ) -> Result<Option<Root<'a>>> {
        let mut roots = self.roots.iter().copied().filter(|r| r.cell.name_bytes() == name);
        let Some(first) = roots.next() else { return Ok(None) };
        let mut semantics = Semantics::default();
        for other in roots {
            if first.binding != other.binding
                || semantics.id(read, first.cell)? != semantics.id(read, other.cell)?
            {
                return Err(Diagnostic::error(
                    codes::E11_6,
                    format!(
                        "ambiguous check top {}, select a logical root",
                        first.cell.info().name
                    ),
                )
                .with_extra("first_root", &Num::from(first.id))
                .with_extra("other_root", &Num::from(other.id))
                .into());
            }
        }
        Ok(Some(first))
    }
}

fn conflict(code: ErrorCode, a: &FrozenCell, b: &FrozenCell, reason: &str) -> LayoutError {
    let mut d =
        Diagnostic::error(code, format!("structure {} conflicts in {reason}", a.info().name))
            .with_extra("structure", a.info().name.clone())
            .with_extra("difference", reason)
            .with_extra("first_source", format!("{:?}", a.info().cell_source))
            .with_extra("other_source", format!("{:?}", b.info().cell_source));
    for (key, cell) in [("first_original", a), ("other_original", b)] {
        if let Some(import) = cell.external() {
            d = d.with_extra(key, import.original_name.escape_ascii().to_string());
        }
    }
    if let Some(loc) = b.site() {
        d = d.at(loc);
    }
    if let Some(loc) = a.site() {
        d = d.with_related(loc, "first definition");
    }
    d.into()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct RefKey {
    name: Vec<u8>,
    origin: Point,
    array: Option<Array>,
    flags: u16,
    mag: Num,
    angle: Num,
}
fn reference(r: &Instance) -> RefKey {
    let p = &r.reference().pose;
    RefKey {
        name: r.target().name_bytes().to_vec(),
        origin: p.origin.clone(),
        array: r.spec.array.clone(),
        flags: p.flags(),
        mag: p.scale(),
        angle: p.degrees(),
    }
}

fn reference_ref(r: InstanceRef<'_>) -> RefKey {
    let spec = r.reference();
    let p = &spec.pose;
    RefKey {
        name: r.target().name_bytes().to_vec(),
        origin: p.origin.clone(),
        array: spec.array.clone(),
        flags: p.flags(),
        mag: p.scale(),
        angle: p.degrees(),
    }
}

type Props = Vec<(u16, Vec<u8>)>;
fn properties(f: &RecordFields, ordered: bool) -> Result<Props> {
    let mut out = Vec::new();
    if let Some(p) = f.props() {
        reserve(&mut out, p.as_slice().len())?;
        out.extend(p.as_slice().iter().map(|(n, s)| (*n, s.as_bytes().to_vec())));
        if !ordered {
            out.sort_unstable();
        }
    }
    Ok(out)
}

fn shape_key(ctx: &mut GeomContext, s: &Shape) -> Result<String> {
    Ok(match s {
        Shape::Box(b) => GeometryRef::Box(b),
        Shape::Text(t) => GeometryRef::Text(t),
        Shape::Region(r) => GeometryRef::Region(r),
        Shape::Polygon(p) => GeometryRef::Polygon(p),
        Shape::Path(p) => GeometryRef::Path(p),
        Shape::Record(r) => GeometryRef::Record(r),
    }
    .to_json(ctx)?)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Body {
    Boundary(Layer, Vec<Point>),
    Box(Layer, Vec<Point>),
    Node(Layer, Vec<Point>),
    Path(Layer, Vec<Point>, Num, u8, Num, Num),
    Text(Layer, Point, Vec<u8>, u16, u8, Num, u16, Num, Num),
    Ref(RefKey),
}

fn copied<T: Clone>(slice: &[T]) -> Result<Vec<T>> {
    let mut v = Vec::new();
    reserve(&mut v, slice.len())?;
    v.extend_from_slice(slice);
    Ok(v)
}

// Compare effective GDS fields (10.4.5) independently of encoding presence,
// record flags and property order, which are handled by the outer row key.
fn row_body(layer: Layer, s: &Shape) -> Result<Body> {
    use laylark_geom::{PathFields, TextFields, XyKind};
    let zero = |n: &Option<Num>| n.clone().unwrap_or(Num::ZERO);
    let path = |xy: &[Point], f: &PathFields| -> Result<_> {
        Ok(Body::Path(
            layer.clone(),
            copied(xy)?,
            zero(&f.width),
            f.pathtype.map_or(0, |v| v as u8),
            zero(&f.bgnext),
            zero(&f.endext),
        ))
    };
    let text = |p: &Point, v: &[u8], f: &TextFields| -> Result<_> {
        let flags = (u16::from(f.reflect) << 15)
            | (u16::from(f.abs_mag) << 2)
            | (u16::from(f.abs_angle) << 1);
        Ok(Body::Text(
            layer.clone(),
            p.clone(),
            copied(v)?,
            f.presentation.unwrap_or(0),
            f.pathtype.map_or(0, |t| t as u8),
            zero(&f.width),
            flags,
            f.mag.clone().unwrap_or(Num::ONE),
            zero(&f.angle),
        ))
    };
    Ok(match s {
        Shape::Box(b) => Body::Boundary(
            layer,
            vec![
                b.lower_left().clone(),
                Point::new(b.x1().clone(), b.y0().clone()),
                b.upper_right().clone(),
                Point::new(b.x0().clone(), b.y1().clone()),
            ],
        ),
        Shape::Polygon(p) => Body::Boundary(layer, copied(p.points())?),
        Shape::Path(p) => path(p.points(), p.fields())?,
        Shape::Text(t) => text(t.position(), t.text().as_bytes(), &t.to_text_fields())?,
        Shape::Record(r) => match r.xy_kind() {
            Some(XyKind::Box) => Body::Box(layer, copied(r.points())?),
            Some(XyKind::Node) => Body::Node(layer, copied(r.points())?),
            Some(XyKind::Boundary) => {
                Body::Boundary(layer, copied(&r.points()[..r.points().len() - 1])?)
            }
            Some(XyKind::Path(f)) => path(r.points(), f)?,
            None => {
                let (v, f) = r.text().expect("record text");
                text(&r.points()[0], v.as_bytes(), f)?
            }
        },
        Shape::Region(_) => unreachable!("regions are split before comparison"),
    })
}
type Areas = BTreeMap<(Layer, Props), Region>;
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    body: Body,
    source_layer: Option<(u16, u16)>,
    flags: u16,
    plex: Option<i32>,
    props: Props,
}

#[derive(Default)]
struct Contents {
    areas: Areas,
    rows: BTreeMap<Row, u64>,
    obstructions: BTreeMap<Layer, Region>,
}

fn gather(read: &mut ReadContext<'_>, cell: &FrozenCell, external: bool) -> Result<Contents> {
    let mut result = Contents::default();
    for (layer, r) in cell.obstructions() {
        let entry = result.obstructions.entry(layer.clone()).or_default();
        *entry = entry.union(read.geom, r)?;
    }
    cell.visit(read, |ctx, e, value| {
        let (body, fields) = if let Some(r) = &e.instance {
            (Body::Ref(reference(r)), &r.spec.fields)
        } else {
            let layer = e.layer.as_ref().expect("shape layer");
            let shape = value.expect("geometry");
            // Only generated area participates in point-set comparison. A
            // special destination still identifies an external or opaque row.
            if !external
                && layer.kind() == LayerKind::Special
                && let Some(area) = shape.area(ctx)?
            {
                if !area.is_empty(ctx)? {
                    let entry = result.obstructions.entry(layer.clone()).or_default();
                    *entry = entry.union(ctx, &area)?;
                }
                return Ok(());
            }
            let boundary = match &shape {
                Shape::Box(_) | Shape::Polygon(_) | Shape::Region(_) => true,
                Shape::Record(r) => matches!(r.xy_kind(), Some(laylark_geom::XyKind::Boundary)),
                _ => false,
            };
            if !external
                && boundary
                && layer.kind() == LayerKind::Ordinary
                && let Some(area) = shape.area(ctx)?
                && !area.is_empty(ctx)?
            {
                let key = (layer.clone(), properties(&e.fields, false)?);
                let entry = result.areas.entry(key).or_default();
                *entry = entry.union(ctx, &area)?;
                return Ok(());
            }
            (row_body(layer.clone(), &shape)?, &e.fields)
        };
        let key = Row {
            body,
            source_layer: e.source_layer,
            flags: fields.elflags().unwrap_or(0),
            plex: fields.plex(),
            props: properties(fields, external)?,
        };
        *result.rows.entry(key).or_default() += 1;
        Ok(())
    })?;
    Ok(result)
}

fn same_regions<K: Ord>(
    ctx: &mut GeomContext,
    a: &BTreeMap<K, Region>,
    b: &BTreeMap<K, Region>,
) -> Result<bool> {
    if a.len() != b.len() {
        return Ok(false);
    }
    for (k, r) in a {
        let Some(s) = b.get(k) else { return Ok(false) };
        if !r.xor(ctx, s)?.is_empty(ctx)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn difference(
    read: &mut ReadContext<'_>,
    a: &FrozenCell,
    b: &FrozenCell,
) -> Result<Option<&'static str>> {
    let external = a.info().cell_source.is_none();
    if a.strclass() != b.strclass() {
        return Ok(Some("STRCLASS"));
    }
    if external && a.external_fast_equal(b) {
        return Ok(None);
    }
    let x = gather(read, a, external)?;
    let y = gather(read, b, external)?;
    let ctx = &mut *read.geom;
    if x.rows != y.rows || !same_regions(ctx, &x.areas, &y.areas)? {
        return Ok(Some(if external { "records" } else { "geometry" }));
    }
    if external {
        return Ok(None);
    }
    fn bounds(cell: &FrozenCell) -> Result<Option<Option<&laylark_geom::Box2>>> {
        match cell.bbox() {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.is(codes::E8_9) => Ok(None),
            Err(e) => Err(e),
        }
    }
    if bounds(a)? != bounds(b)? {
        return Ok(Some("bbox"));
    }
    if a.pin_names().len() != b.pin_names().len() {
        return Ok(Some("pins"));
    }
    for name in a.pin_names() {
        let left = a.pins(name).expect("pin name");
        let Some(right) = b.pins(name) else { return Ok(Some("pins")) };
        if left.len() != right.len() {
            return Ok(Some("pins"));
        }
        for (x, y) in left.iter().zip(right) {
            if x.direction() != y.direction()
                || x.pin_use() != y.pin_use()
                || x.layer() != y.layer()
                || x.label_pos() != y.label_pos()
                || x.shape().map(|s| shape_key(ctx, s)).transpose()?
                    != y.shape().map(|s| shape_key(ctx, s)).transpose()?
            {
                return Ok(Some("pins"));
            }
        }
    }
    if !same_regions(ctx, &x.obstructions, &y.obstructions)? {
        return Ok(Some("obstructions"));
    }
    if a.anchors().len() != b.anchors().len() {
        return Ok(Some("anchors"));
    }
    for (name, x) in a.anchors() {
        let same = match (x, b.anchor(name)) {
            (Anchor::Point(p), Some(Anchor::Point(q))) => p == q,
            (Anchor::Shape(s), Some(Anchor::Shape(t))) => shape_key(ctx, s)? == shape_key(ctx, t)?,
            _ => false,
        };
        if !same {
            return Ok(Some("anchors"));
        }
    }
    Ok(None)
}

type Scoped<'a> = Vec<(Option<(u16, u16)>, &'a [u8])>;
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Child<'a> {
    reference: RefKey,
    binding: Option<&'a [u8]>,
    scoped: Scoped<'a>,
    semantic: u64,
}

/// Intern full structural keys bottom-up. Pins already agree by the stronger
/// ordered interface test at every reachable name. Net geometry is per placement.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Semantic<'a> {
    source: Option<&'a CellSource>,
    flatten: bool,
    marks: Vec<&'a [u8]>,
    nets: Vec<(&'a Layer, &'a str, String)>,
    children: Vec<Child<'a>>,
}

#[derive(Default)]
struct Semantics<'a> {
    memo: BTreeMap<*const FrozenCell, u64>,
    intern: BTreeMap<Semantic<'a>, u64>,
}

impl<'a> Semantics<'a> {
    fn id(&mut self, read: &mut ReadContext<'_>, cell: &'a FrozenCell) -> Result<u64> {
        let mut stack = Vec::new();
        reserve(&mut stack, 1)?;
        stack.push((cell, false));
        while let Some((c, done)) = stack.pop() {
            if self.memo.contains_key(&memo(c)) {
                continue;
            }
            read.geom.work(1)?;
            if !done {
                stack.push((c, true));
                for r in c.instances() {
                    reserve(&mut stack, 1)?;
                    stack.push((r.target(), false));
                }
                continue;
            }
            let mut marks = Vec::new();
            reserve(&mut marks, c.annotations().len())?;
            marks.extend(c.annotations().iter().map(Arc::as_ref));
            marks.sort_unstable();
            let mut marks_by_copy = BTreeMap::<_, Scoped<'_>>::new();
            for (id, value) in c.placement_annotations() {
                let group = marks_by_copy.entry((id.place_seq, id.flatten_copy)).or_default();
                reserve(group, 1)?;
                group.push((id.member, value));
            }
            let mut children = Vec::new();
            for r in c.instances() {
                reserve(&mut children, 1)?;
                let id = r.id();
                let mut scoped =
                    marks_by_copy.remove(&(id.place_seq, id.flatten_copy)).unwrap_or_default();
                scoped.sort_unstable();
                children.push(Child {
                    reference: reference_ref(r),
                    binding: r.correspondence(),
                    scoped,
                    semantic: self.memo[&memo(r.target())],
                });
            }
            children.sort_unstable();
            let mut nets = Vec::new();
            if c.full_items().any(|e| e.net.is_some()) {
                let mut groups = BTreeMap::<u64, (&Event, Region)>::new();
                c.visit(read, |ctx, e, value| {
                    if e.net.is_some()
                        && let Some(shape) = value
                        && let Some(r) = shape.area(ctx)?
                    {
                        let event = c.event_at_seq(e.place_seq).expect("net event");
                        let (_, area) =
                            groups.entry(e.place_seq).or_insert_with(|| (event, Region::default()));
                        *area = area.union(ctx, &r)?;
                    }
                    Ok(())
                })?;
                reserve(&mut nets, groups.len())?;
                for (e, r) in groups.into_values() {
                    nets.push((
                        e.layer.as_ref().expect("net layer"),
                        e.net.as_deref().expect("net"),
                        GeometryRef::Region(&r).to_json(read.geom)?,
                    ));
                }
                nets.sort_unstable();
            }
            let key = Semantic {
                source: c.info().cell_source.as_deref(),
                flatten: c.info().check_flatten,
                marks,
                nets,
                children,
            };
            let next = self.intern.len() as u64;
            let id = *self.intern.entry(key).or_insert(next);
            self.memo.insert(memo(c), id);
        }
        Ok(self.memo[&memo(cell)])
    }
}
