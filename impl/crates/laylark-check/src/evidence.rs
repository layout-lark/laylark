//! Bind E.3 to physical masters before selecting a checking top.
use super::*;
use effect::{Effect, from_rings};
use physical::{Geometry, Master, PathData, Reference, Shape, Slot, angle, bytes, copy};
use std::collections::{BTreeMap, VecDeque};
pub(crate) mod checks;
#[cfg(test)]
mod tests;
mod walk;

pub struct Extraction {
    pub scene: Scene,
    pub rules: Option<Rules>,
    pub connectivity: Connectivity,
    /// Child coverage or a projected DBU coordinate remained ambiguous after refinement.
    pub envelope_uncertain: bool,
}

pub fn extract(req: Request<'_>) -> Result<Extraction> {
    checks::offline::open(req.evidence)
        .map_err(|e| e.with_stage("extraction").with_root(req.root))?;
    prepare(&req, |c, cells, id, dbu, rules, mut envelope_uncertain| {
        let scene = walk::flatten(
            c,
            cells,
            (id, req.root),
            dbu,
            req.limits.occurrences,
            &mut envelope_uncertain,
            None,
        )
        .map_err(|e| e.with_stage("extraction").with_root(req.root))?;
        let connectivity = extract_scene(c, rules.as_ref().unwrap_or(&Rules::default()), &scene)
            .map_err(|e| e.with_stage("extraction").with_root(req.root))?;
        Ok(Extraction { scene, rules, connectivity, envelope_uncertain })
    })
}
fn prepare<T>(
    req: &Request<'_>,
    run: impl FnOnce(&mut GeomContext, &[Cell<'_>], usize, &Num, Option<Rules>, bool) -> Result<T>,
) -> Result<T> {
    let tag = |e: Error| e.with_stage("extraction").with_root(req.root);
    let mut c = GeomContext::new(req.limits.geometry);
    let doc = req.evidence.fields();
    let get = |k| doc.get(k).ok_or(Invalid(k));
    let dbu = number(get("effective_dbu_um")?)?;
    let grid = number(get("effective_grid_um")?)?;
    let masters = physical::read(&mut c, req, &dbu, &grid).map_err(tag)?;
    let rows = arr(get("generations")?)?;
    let mut ids = vec_for(rows.len()).map_err(tag)?;
    for (i, g) in rows.iter().enumerate() {
        ids.push((string(field(g, "gen_id")?)?, i))
    }
    ids.sort_unstable();
    let lookup = |v: &Value| -> Result<usize> {
        let key = string(v)?;
        ids.binary_search_by_key(&key, |p| p.0).map(|i| ids[i].1).map_err(|_| Invalid("generation"))
    };
    let mut cells = vec_for(rows.len()).map_err(tag)?;
    for g in rows {
        let name = bytes(field(g, "final_strname")?)?;
        let i = masters
            .binary_search_by(|m| m.name.as_slice().cmp(&name))
            .map_err(|_| Invalid("missing physical master"))?;
        let mut cell = Cell::decode(&mut c, g, &masters[i], &grid).map_err(tag)?;
        let mut used = flags(masters[i].refs.len()).map_err(tag)?;
        let mut ref_index = if masters[i].refs.len() > 16 {
            let mut map = BTreeMap::<&Reference, VecDeque<usize>>::new();
            for (idx, item) in masters[i].refs.iter().enumerate() {
                c.work(1).map_err(|e| tag(e.into()))?;
                map.entry(item).or_default().push_back(idx);
            }
            Some(map)
        } else {
            None
        };
        for p in arr(field(g, "placements")?)? {
            let child = lookup(field(p, "target_gen_id")?)?;
            let r = reference(p, field(&rows[child], "final_strname")?).map_err(tag)?;
            let id = if let Some(index) = &mut ref_index {
                c.work(1).map_err(|e| tag(e.into()))?;
                let id = index
                    .get_mut(&r)
                    .and_then(VecDeque::pop_front)
                    .ok_or(Invalid("master record mismatch"))
                    .map_err(tag)?;
                debug_assert_eq!(&masters[i].refs[id], &r);
                used[id] = true;
                id
            } else {
                consume(&mut c, &masters[i].refs, &mut used, |a| a == &r).map_err(tag)?
            };
            push(
                &mut cell.children,
                Child { target: child, record: &masters[i].refs[id], placement: p },
            )
            .map_err(tag)?;
        }
        if used.contains(&false) {
            return Err(Invalid("missing placement"));
        }
        cells.push(cell)
    }
    // Checking every edge against the child's declared envelope also covers
    // producer padding. This inductive check does not depend on serialization order.
    let mut envelope_uncertain = false;
    for cell in &cells {
        envelope_uncertain |= !cell.validate(&mut c, &cells, &dbu).map_err(tag)?
    }
    let root = arr(get("logical_roots")?)?
        .iter()
        .find(|r| r.get("logical_root_id").and_then(Value::as_str) == Some(req.root))
        .ok_or(Invalid("unknown logical root"))?;
    let id = lookup(field(root, "gen_id")?)?;
    let rules = Rules::from_evidence(&mut c, req.evidence).map_err(tag)?;
    run(&mut c, &cells, id, &dbu, rules, envelope_uncertain)
}
fn flags(n: usize) -> Result<Vec<bool>> {
    let mut v = vec_for(n)?;
    v.resize(n, false);
    Ok(v)
}
fn consume<T>(
    c: &mut GeomContext,
    items: &[T],
    used: &mut [bool],
    matches: impl Fn(&T) -> bool,
) -> Result<usize> {
    for (i, a) in items.iter().enumerate() {
        c.work(1)?;
        if !used[i] && matches(a) {
            used[i] = true;
            return Ok(i);
        }
    }
    Err(Invalid("master record mismatch"))
}
fn present(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !matches!(v, Value::Null))
}
fn point(v: &Value) -> Result<Point> {
    let [x, y] = arr(v)? else { return Err(Invalid("point")) };
    Ok(Point::new(number(x)?, number(y)?))
}
fn points(v: &Value) -> Result<Vec<Point>> {
    let a = arr(v)?;
    let mut out = vec_for(a.len())?;
    for p in a {
        out.push(point(p)?)
    }
    Ok(out)
}
fn bounds(c: &mut GeomContext, v: &Value) -> Result<Bounds> {
    if matches!(v, Value::Null) {
        return Ok(Bounds::Empty);
    }
    if v.as_str() == Some("unknown") || v.as_object().is_some() {
        return Ok(Bounds::Unknown);
    }
    let (a, b) = match arr(v)? {
        [a, b] => (point(a)?, point(b)?),
        [x, y, u, w] => (Point::new(number(x)?, number(y)?), Point::new(number(u)?, number(w)?)),
        _ => return Err(Invalid("bounds")),
    };
    Ok(Bounds::Known(Box2::new(c, a, b)?))
}
fn region(c: &mut GeomContext, v: &Value) -> Result<Region> {
    let mut out = Region::default();
    for k in arr(v)? {
        let mut holes = Vec::new();
        for h in arr(field(k, "holes")?)? {
            push(&mut holes, points(h)?)?
        }
        let area = from_rings(c, &points(field(k, "outer")?)?, &holes)?;
        let contours = area.contours(c)?;
        let mut parts = contours.components();
        if parts.len() != 1 || parts.next().is_none_or(|k| k.holes().len() != holes.len()) {
            return Err(Invalid("invalid outer and hole topology"));
        }
        if area.intersects(c, &out)? {
            return Err(Invalid("overlapping components"));
        }
        out = out.union(c, &area)?;
    }
    if out.is_empty(c)? {
        return Err(Invalid("empty declaration geometry"));
    }
    if out.contours(c)?.components().len() != arr(v)?.len() {
        return Err(Invalid("noncanonical components"));
    }
    Ok(out)
}
fn reference(v: &Value, target: &Value) -> Result<Reference> {
    let t = field(v, "transform")?;
    let a = present(v.get("aref"));
    let array = if let Some(a) = a {
        Some((unsigned(field(a, "cols")?)?, unsigned(field(a, "rows")?)?))
    } else {
        None
    };
    let mut r = Reference {
        target: copy(&bytes(target)?)?,
        points: Vec::new(),
        array,
        flags: 0,
        mag: 1.into(),
        angle: 0.into(),
    };
    if let Some(p) = t.get("points") {
        r.points = points(p)?;
        r.mag = number(field(t, "mag")?)?;
        r.angle = angle(&number(field(t, "angle")?)?)?;
        for (k, mask) in [("reflect", 0x8000), ("abs_mag", 4), ("abs_angle", 2)] {
            if matches!(field(t, k)?, Value::Bool(true)) {
                r.flags |= mask
            }
        }
    } else {
        let o = string(field(t, "orient")?)?;
        if o.starts_with('M') {
            r.flags = 0x8000
        }
        r.angle = match o {
            "R0" | "MX" => 0,
            "R90" | "MXR90" => 90,
            "R180" | "MY" => 180,
            "R270" | "MYR90" => 270,
            _ => return Err(Invalid("orientation")),
        }
        .into();
        if let Some(a) = a {
            for k in ["p0", "p1", "p2"] {
                push(&mut r.points, point(field(a, k)?)?)?
            }
        } else {
            push(&mut r.points, Point::new(number(field(t, "x")?)?, number(field(t, "y")?)?))?
        }
    }
    Ok(r)
}
fn shape(v: &Value) -> Result<Shape> {
    let path = if string(field(v, "kind")?)? == "path" {
        let opt = |k| present(v.get(k)).map(number).transpose();
        Some(PathData {
            width: opt("width")?,
            end: present(v.get("pathtype"))
                .map(unsigned)
                .transpose()?
                .map(u16::try_from)
                .transpose()
                .map_err(|_| Invalid("path type"))?,
            begin: opt("bgnext")?,
            finish: opt("endext")?,
        })
    } else {
        None
    };
    Ok(Shape { layer: Layer::decode(field(v, "layer")?)?, points: points(field(v, "pts")?)?, path })
}
struct Child<'a> {
    target: usize,
    record: &'a Reference,
    placement: &'a Value,
}
struct Cell<'a> {
    row: &'a Value,
    master: &'a Master,
    children: Vec<Child<'a>>,
    special: Vec<Area>,
    unknown: Vec<Layer>,
    decls: Vec<Declaration>,
    sites: Vec<&'a Value>,
    opaque_sites: Vec<(Slot, &'a Value)>,
    env: Vec<(Layer, Bounds)>,
    overall: Bounds,
}
impl<'a> Cell<'a> {
    fn decode(c: &mut GeomContext, row: &'a Value, master: &'a Master, grid: &Num) -> Result<Self> {
        if matches!(row.get("bounds"), Some(Value::Null))
            && present(row.get("declared_bbox")).is_some()
        {
            return Err(Invalid("empty bounds with declared bbox"));
        }
        c.work(master.opaque.len() as u64)?;
        let mut opaque_sites = vec_for(master.opaque.len())?;
        let mut used = flags(master.opaque.len())?;
        let mut opaque_index = if master.opaque.len() > 16 {
            let mut map = BTreeMap::<(&Layer, &[Point]), Vec<usize>>::new();
            for (idx, (shape, _)) in master.opaque.iter().enumerate() {
                c.work(1)?;
                map.entry((&shape.layer, shape.points.as_slice())).or_default().push(idx);
            }
            Some(map)
        } else {
            None
        };
        for a in arr(field(row, "opaque_shapes")?)? {
            let evidence = shape(a)?;
            let i = if let Some(index) = &mut opaque_index {
                let mut found = None;
                if let Some(bucket) = index.get(&(&evidence.layer, evidence.points.as_slice())) {
                    for &idx in bucket {
                        c.work(1)?;
                        if !used[idx] && master.opaque[idx].0.matches_record(&evidence) {
                            used[idx] = true;
                            found = Some(idx);
                            break;
                        }
                    }
                }
                found.ok_or(Invalid("master record mismatch"))?
            } else {
                consume(c, &master.opaque, &mut used, |(shape, _)| {
                    shape.matches_record(&evidence)
                })?
            };
            let (_, slot) = master.opaque.get(i).ok_or(Invalid("opaque record"))?;
            opaque_sites.push((*slot, a));
        }
        if used.contains(&false) {
            return Err(Invalid("missing opaque shape"));
        }
        let mut pairs = Vec::new();
        for (key, kind, name) in [
            ("pins", DeclarationKind::Pin, "pin_name"),
            ("net_declarations", DeclarationKind::Net, "net"),
        ] {
            for d in arr(field(row, key)?)? {
                let layer = Layer::decode(field(d, "layer")?)?;
                let local = string(field(d, name)?)?;
                if kind == DeclarationKind::Pin && (layer.0.is_negative() || local.is_empty()) {
                    return Err(Invalid("invalid pin layer or name"));
                }
                let site = if kind == DeclarationKind::Net {
                    Site::Area(region(c, field(d, "region")?)?)
                } else if let Some(r) = present(d.get("shape")) {
                    let area = region(c, r)?;
                    if let Some(pos) = present(d.get("label_pos"))
                        && !area.contains_point(c, &point(pos)?)?
                    {
                        return Err(Invalid("pin label outside shape"));
                    }
                    Site::Area(area)
                } else {
                    Site::Point(point(field(d, "label_pos")?)?)
                };
                let seq = d
                    .get("exec_seq")
                    .or_else(|| d.get("place_seq"))
                    .or_else(|| d.get("place_index"))
                    .ok_or(Invalid("declaration sequence"))?;
                push(
                    &mut pairs,
                    (
                        d,
                        Declaration {
                            layer,
                            name: text(local)?,
                            kind,
                            site,
                            occurrence: 0,
                            sequence: unsigned(seq)?,
                        },
                    ),
                )?;
            }
        }
        pairs.sort_unstable_by_key(|(_, d)| d.sequence);
        let mut decls = vec_for(pairs.len())?;
        let mut sites = vec_for(pairs.len())?;
        for (site, d) in pairs {
            sites.push(site);
            decls.push(d)
        }

        let mut outlines = Vec::new();
        let mut special = Vec::new();
        let mut unknown = Vec::new();
        for entry in arr(row
            .get("special_layer_shapes")
            .or_else(|| row.get("non_output_layers"))
            .ok_or(Invalid("non-output layers"))?)?
        {
            for a in arr(field(entry, "shapes")?)? {
                let layer = Layer::decode(field(a, "layer")?)?;
                let Value::Integer(k) = field(entry, "layer")? else {
                    return Err(Invalid("special layer"));
                };
                if !layer.0.is_negative()
                    || Num::parse_int(k, 10).ok().as_ref() != Some(&layer.0)
                    || u64::from(layer.1) != unsigned(field(entry, "datatype")?)?
                {
                    return Err(Invalid("special layer mismatch"));
                }
                let geo = match string(field(a, "kind")?)? {
                    "area" => Geometry::Exact(region(c, field(a, "region")?)?),
                    "text" | "node" | "node_rec" => continue,
                    "box_rec" => {
                        let b = physical::envelope(c, &points(field(a, "pts")?)?)?;
                        if !b.is_degenerate() {
                            push(&mut outlines, (layer, b))?
                        }
                        continue;
                    }
                    _ => {
                        let rec = shape(a)?;
                        if rec.path.as_ref().is_some_and(PathData::zero_round) {
                            let b = physical::envelope(c, &rec.points)?;
                            if b.lower_left() != b.upper_right() {
                                push(&mut outlines, (layer, b))?
                            }
                            continue;
                        }
                        rec.geometry(c, grid)?
                    }
                };
                let (geometry, source) = match geo {
                    Geometry::Exact(r) => (r, None),
                    Geometry::Empty => continue,
                    Geometry::Opaque(b) => {
                        c.work(1)?;
                        let slot = master
                            .areas
                            .len()
                            .checked_add(special.len())
                            .ok_or(Error::limit("limit:sources"))?;
                        push(&mut opaque_sites, (Slot::Area(slot), a))?;
                        (Region::from_box(c, b)?, Some(unsigned(field(a, "place_seq")?)?))
                    }
                    Geometry::Unknown => {
                        c.work(2)?;
                        let slot = master
                            .unknown
                            .len()
                            .checked_add(unknown.len())
                            .ok_or(Error::limit("limit:sources"))?;
                        push(&mut opaque_sites, (Slot::Unknown(slot), a))?;
                        push(&mut unknown, layer)?;
                        continue;
                    }
                };
                push(&mut special, Area { layer, geometry, source })?;
            }
        }
        let e = field(row, "content_envelope")?;
        let mut env = Vec::new();
        for k in arr(field(e, "by_layer")?)? {
            push(&mut env, (Layer::decode(field(k, "layer")?)?, bounds(c, field(k, "bounds")?)?))?;
        }
        env.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let n = opaque_sites.len() as u64;
        c.work(
            n.checked_mul(u64::from(u64::BITS - n.leading_zeros()))
                .ok_or(Error::limit("limit:sources"))?,
        )?;
        opaque_sites.sort_unstable_by_key(|p| p.0);
        let cell = Self {
            opaque_sites,
            row,
            master,
            children: Vec::new(),
            special,
            unknown,
            decls,
            sites,
            env,
            overall: bounds(c, field(e, "overall")?)?,
        };
        for (l, b) in master.outlines.iter().chain(&outlines) {
            cell.covers(Some(l), &Bounds::Known(b.clone()))?
        }
        Ok(cell)
    }
    fn opaque_site(&self, c: &mut GeomContext, slot: Slot) -> Result<&'a Value> {
        let n = self.opaque_sites.len() as u64;
        c.work(1 + u64::from(u64::BITS - n.leading_zeros()))?;
        let i = self
            .opaque_sites
            .binary_search_by_key(&slot, |p| p.0)
            .map_err(|_| Invalid("opaque source"))?;
        self.opaque_sites.get(i).map(|p| p.1).ok_or(Invalid("opaque source"))
    }
    fn areas(&self) -> impl Iterator<Item = &Area> {
        self.master.areas.iter().chain(&self.special)
    }
    fn unknown(&self) -> impl Iterator<Item = &Layer> {
        self.master.unknown.iter().chain(&self.unknown)
    }
    fn claim(&self, layer: Option<&Layer>) -> Result<&Bounds> {
        Ok(match layer {
            Some(l) => {
                &self.env[self
                    .env
                    .binary_search_by(|p| p.0.cmp(l))
                    .map_err(|_| Invalid("missing envelope layer"))?]
                .1
            }
            None => &self.overall,
        })
    }
    fn covers(&self, layer: Option<&Layer>, b: &Bounds) -> Result<()> {
        let claim = self.claim(layer)?;
        match (claim, b) {
            (Bounds::Unknown, _) | (_, Bounds::Empty) => Ok(()),
            (Bounds::Known(a), Bounds::Known(b))
                if a.x0() <= b.x0() && a.y0() <= b.y0() && a.x1() >= b.x1() && a.y1() >= b.y1() =>
            {
                Ok(())
            }
            _ => Err(Invalid("content envelope does not cover geometry")),
        }
    }
    fn validate(&self, c: &mut GeomContext, cells: &[Self], dbu: &Num) -> Result<bool> {
        let mut proven = true;
        for a in self.areas() {
            if let Some(b) = a.geometry.bbox(c)? {
                self.covers(Some(&a.layer), &Bounds::Known(b))?
            }
        }
        for layer in self.unknown() {
            self.covers(Some(layer), &Bounds::Unknown)?
        }
        for child in &self.children {
            let r = child.record;
            let target = &cells[child.target];
            let (cols, rows) = r.array.unwrap_or((1, 1));
            let (Some(last_col), Some(last_row)) = (cols.checked_sub(1), rows.checked_sub(1))
            else {
                return Err(Invalid("array dimensions"));
            };
            for (x, y) in [(0, 0), (last_col, 0), (0, last_row), (last_col, last_row)] {
                let effect = Effect::identity().child(c, r, x, y)?;
                for (l, b) in target
                    .env
                    .iter()
                    .map(|(l, b)| (Some(l), b))
                    .chain(std::iter::once((None, &target.overall)))
                {
                    c.work(1)?;
                    if matches!(b, Bounds::Empty) {
                        continue;
                    }
                    match (b, self.claim(l)?) {
                        (_, Bounds::Unknown) => {}
                        (Bounds::Known(b), Bounds::Known(claim)) if r.flags & 6 == 0 => {
                            proven &= effect.covered(c, b, dbu, claim)?;
                        }
                        _ => return Err(Invalid("content envelope does not cover child")),
                    }
                }
                if r.array.is_none() {
                    break;
                }
            }
        }
        Ok(proven)
    }
}
