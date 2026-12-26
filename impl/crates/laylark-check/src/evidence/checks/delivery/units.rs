use super::*;
use laylark_geom::{SegmentIntersection, SegmentLocation, intersect_segments};
pub(super) fn point(p: &Point) -> Result<Value> {
    list([Value::from(&p.x), Value::from(&p.y)])
}
pub(super) fn bbox(b: &Box2) -> Result<Value> {
    list([Value::from(b.x0()), Value::from(b.y0()), Value::from(b.x1()), Value::from(b.y1())])
}
fn ring(c: &mut GeomContext, ps: &[Point]) -> Result<Value> {
    c.work(ps.len() as u64)?;
    let mut a = vec_for(ps.len())?;
    for p in ps {
        a.push(point(p)?)
    }
    Ok(Value::Array(a))
}
pub(super) fn contours(c: &mut GeomContext, r: &Region, tuple: bool) -> Result<Value> {
    let mut a = Vec::new();
    for part in r.contours(c)?.components() {
        c.work(1)?;
        let outer = ring(c, part.outer)?;
        let mut holes = Vec::new();
        for h in part.holes() {
            push(&mut holes, ring(c, h)?)?
        }
        let holes = Value::Array(holes);
        push(
            &mut a,
            if tuple {
                list([outer, holes])?
            } else {
                object([("outer", outer), ("holes", holes)])?
            },
        )?
    }
    Ok(Value::Array(a))
}
fn signature(c: &mut GeomContext, ctx: Context<'_>, i: usize) -> Result<Value> {
    let g = &ctx.net.known;
    let mut blocks = Vec::new();
    for &k in &g.components[i].blocks {
        c.work(1)?;
        let b = &g.blocks[k];
        let src = match ctx.rules.conductor(b.conductor).ok_or(Invalid("conductor"))? {
            Conductor::Raw(l) => list([exact(0), Value::from(&l.0), exact(u64::from(l.1))])?,
            Conductor::Derived(n) => list([exact(1), vstr(n)?])?,
        };
        let key = list([src, bbox(&b.bbox)?, contours(c, &b.area, true)?])?;
        push(&mut blocks, (order(c, &key)?, key))?;
    }
    sort_work(c, blocks.len())?;
    blocks.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut out = vec_for(blocks.len())?;
    for (_, v) in blocks {
        out.push(v)
    }
    Ok(Value::Array(out))
}
fn project(c: &mut GeomContext, ctx: Context<'_>, i: usize) -> Result<Region> {
    let mut area = Region::default();
    for &k in &ctx.net.known.components[i].blocks {
        c.work(1)?;
        area = area.union(c, &ctx.net.known.blocks[k].area)?;
    }
    Ok(area)
}
pub(super) enum Shape {
    Area(Region),
    Line(Point, Point),
    Dot(Point),
    None,
}
pub(super) fn contact(c: &mut GeomContext, r: &Region, w: &Region) -> Result<bool> {
    if r.intersects(c, w)? {
        return Ok(true);
    }
    let window = w.contours(c)?;
    for (a, b) in r.contours(c)?.edges() {
        for (p, q) in window.edges() {
            if matches!(intersect_segments(c, a, b, p, q)?, SegmentIntersection::Overlap(..)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
impl Shape {
    pub(super) fn hit(&self, c: &mut GeomContext, w: &Region) -> Result<bool> {
        Ok(match self {
            Shape::Area(r) => contact(c, r, w)?,
            Shape::Line(p, q) => w
                .segment_pieces(c, (p, q))?
                .iter()
                .any(|s| s.location != SegmentLocation::Exterior && s.start != s.end),
            Shape::Dot(p) => w.segment_coverage(c, (p, p))?.meets_interior,
            Shape::None => false,
        })
    }
}
pub(super) struct Unit {
    pub doc: Value,
    pub key: Vec<Token>,
    pub shape: Shape,
    pub bounds: Option<Box2>,
    pub by: Vec<String>,
    pub pending: Vec<usize>,
}
fn describe(c: &mut GeomContext, v: &Value) -> Result<String> {
    if let Some(s) = optional(v, "text") {
        return text(s);
    }
    json(c, v)
}
pub(super) fn build(
    c: &mut GeomContext,
    ctx: Context<'_>,
    rec: &Record<'_>,
    i: &Instance,
    idx: usize,
) -> Result<Unit> {
    let mark = &i.units[idx];
    let mut reason = Value::Null;
    let mut key = list([])?;
    let shape = match mark {
        Mark::Area(r) => {
            if i.class == "isolated" {
                let mut sigs = Vec::new();
                for &k in &i.details.shorts {
                    if project(c, ctx, k)?.intersects(c, r)? {
                        push(&mut sigs, signature(c, ctx, k)?)?
                    }
                }
                key = list([exact(0), Value::Array(sigs)])?;
            }
            Shape::Area(r.clone())
        }
        Mark::Point(p) => Shape::Dot(p.clone()),
        Mark::Segment(p, q) => Shape::Line(p.min(q).clone(), p.max(q).clone()),
        Mark::Component { index, region } => {
            key = list([exact(0), signature(c, ctx, *index)?])?;
            Shape::Area(region.clone())
        }
        Mark::Dangling { declaration, site } => {
            let d = &ctx.scene.declarations[*declaration];
            let at = index(d.occurrence)?;
            let raw = ctx.cell(at).sites[declaration - ctx.trace.entries[at].decl];
            let pos = match present(raw.get("loc")) {
                Some(v) => metadata::location(v)?,
                None => list([vstr("")?, vstr("")?, exact(0), exact(0)])?,
            };
            let (_, tuple) = metadata::path(c, ctx, at)?;
            let (shape, geometry) = match site {
                Site::Point(p) => (Shape::Dot(p.clone()), point(p)?),
                Site::Area(r) => (Shape::Area(r.clone()), contours(c, r, true)?),
                _ => return Err(Invalid("uncertain dangling site")),
            };
            reason = vstr("dangling declaration: no effective conductor block")?;
            key = list([
                exact(1),
                list([Value::from(&d.layer.0), exact(u64::from(d.layer.1))])?,
                pos,
                exact(d.sequence),
                metadata::structural_path(c, &tuple)?,
                geometry,
            ])?;
            shape
        }
        Mark::Expectation => {
            let mut s = String::new();
            let Value::Integer(n) = field(&rec.params, "expect")? else {
                return Err(Invalid("expect"));
            };
            append(&mut s, format_args!("expected {n} selections, found "))?;
            match i.selected {
                Selected::Exact(n) => append(&mut s, format_args!("{n}"))?,
                Selected::Interval(a, b) => append(&mut s, format_args!("[{a}, {b}]"))?,
                Selected::Unknown => return Err(Invalid("unknown expectation")),
            }
            reason = Value::String(s);
            key = list([vstr("expect")?])?;
            Shape::None
        }
        Mark::Parameter(k) => {
            let (path, a, b) = if let Some((path, a, b)) = i.details.parameters.get(idx) {
                (path.as_str(), describe(c, a)?, describe(c, &Value::from(b))?)
            } else {
                (
                    "",
                    describe(c, field(&rec.params, "actual")?)?,
                    describe(c, field(&rec.params, "expected")?)?,
                )
            };
            let mut s = String::new();
            append(&mut s, format_args!("{k}: actual {a}, expected {b}"))?;
            reason = Value::String(s);
            key = list([vstr(path)?, vstr(k)?])?;
            Shape::None
        }
    };
    let mut area = Num::ZERO;
    let (bounds, geometry, geo_key) = match &shape {
        Shape::Area(r) => {
            area = r.area(c)?;
            (
                r.bbox(c)?,
                object([("kind", vstr("region")?), ("contours", contours(c, r, false)?)])?,
                list([contours(c, r, true)?, list([])?, list([])?])?,
            )
        }
        Shape::Line(p, q) => (
            Some(Box2::new(c, p.clone(), q.clone())?),
            object([("kind", vstr("segment")?), ("p", point(p)?), ("q", point(q)?)])?,
            list([list([])?, list([list([point(p)?, point(q)?])?])?, list([])?])?,
        ),
        Shape::Dot(p) => (
            Some(Box2::new(c, p.clone(), p.clone())?),
            object([("kind", vstr("point")?), ("p", point(p)?)])?,
            list([list([])?, list([])?, list([point(p)?])?])?,
        ),
        Shape::None => (None, Value::Null, list([])?),
    };
    let bb = bounds.as_ref().map(bbox).transpose()?.unwrap_or(Value::Null);
    let source = list([
        metadata::structural_path(c, &rec.tuple)?,
        metadata::location(field(rec.raw, "loc")?)?,
        exact(rec.seq),
        exact(u64::from(matches!(mark, Mark::Expectation))),
    ])?;
    let sort = list([
        exact(u64::from(bounds.is_none())),
        if bounds.is_some() { list([copy_value(c, &bb)?, geo_key])? } else { list([])? },
        source,
        copy_value(c, &key)?,
    ])?;
    let inputs = list([vstr(&rec.id)?, copy_value(c, &sort)?])?;
    let id = identity(c, "unit", &inputs)?;
    let tokens = order(c, &sort)?;
    let doc = object([
        ("unit_id", Value::String(id)),
        ("unit_key", key),
        ("sort_key", sort),
        ("bbox", bb),
        ("area", Value::from(&area)),
        ("geometry", geometry),
        ("reason", reason),
        ("waived_by", list([])?),
    ])?;
    Ok(Unit { doc, key: tokens, shape, bounds, by: Vec::new(), pending: Vec::new() })
}
