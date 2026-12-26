//! Project one irreversible assembly snapshot in logical DFS order.
use super::*;

fn coverage(v: &l::Coverage) -> V {
    match v {
        l::Coverage::Empty => V::Null,
        l::Coverage::Known(b) => bounds_value(b),
        l::Coverage::Unknown => text("unknown"),
    }
}
pub(super) fn source(s: Option<&l::CellSource>) -> V {
    let Some(s) = s else { return V::Null };
    obj([("root", text(&s.root.0)), ("file", text(&s.module)), ("cell", text(&s.definition))])
}
pub(super) fn with(value: &V, key: &str, v: V) -> V {
    let mut fields = value.as_object().cloned().unwrap_or_default();
    fields.insert(key.into(), v);
    V::Object(fields)
}
pub(super) fn site(m: &Marks, seq: u64) -> V {
    usize::try_from(seq).ok().and_then(|i| m.sites.get(i)).map_or(V::Null, loc)
}
fn placement(p: &l::Instance, target: &str, m: &Marks, binding: Option<&Binding>) -> V {
    let rec = p.reference();
    let pose = &rec.pose;
    let points = rec
        .array
        .as_ref()
        .map_or_else(|| arr([point(p.pos())]), |a| arr(a.native_points(p.pos()).iter().map(point)));
    let transform = obj([
        ("points", points),
        ("reflect", V::Bool(pose.reflect)),
        ("abs_mag", V::Bool(pose.abs_mag)),
        ("abs_angle", V::Bool(pose.abs_angle)),
        ("angle", V::from(pose.angle.as_ref().unwrap_or(&Num::ZERO))),
        ("mag", V::from(pose.mag.as_ref().unwrap_or(&Num::ONE))),
    ]);
    obj([
        ("target_gen_id", text(target)),
        ("kind", text(if rec.array.is_some() { "AREF" } else { "SREF" })),
        ("loc", site(m, p.id().place_seq)),
        ("place_seq", int(p.id().place_seq)),
        ("flatten_copy", p.id().flatten_copy.map_or(V::Null, int)),
        (
            "aref",
            rec.array
                .as_ref()
                .map_or(V::Null, |a| obj([("cols", int(a.cols)), ("rows", int(a.rows))])),
        ),
        ("transform", transform),
        ("correspondence", binding.map_or(V::Null, |b| b.row.clone())),
    ])
}
fn shape(
    ctx: &mut g::GeomContext,
    s: &l::Shape,
    mut row: Object,
    special: bool,
) -> Result<Option<V>> {
    let mut add = |k: &str, v: V| {
        row.insert(k.into(), v);
    };
    let mut path = None;
    let kind = match s {
        l::Shape::Text(t) => {
            add("pos", point(t.position()));
            add("string", V::logical_bytes(t.text().as_bytes()));
            "text"
        }
        l::Shape::Record(r) if r.text().is_some() => {
            add("pos", point(&r.points()[0]));
            add("string", V::logical_bytes(r.text().ok_or_else(invalid)?.0.as_bytes()));
            "text"
        }
        l::Shape::Record(r) if matches!(r.xy_kind(), Some(g::XyKind::Node | g::XyKind::Box)) => {
            add("pts", arr(r.points().iter().map(point)));
            if matches!(r.xy_kind(), Some(g::XyKind::Box)) { "box_rec" } else { "node_rec" }
        }
        _ => match geometry::region(ctx, s) {
            Ok(r) => {
                if !special {
                    return Ok(None);
                }
                add("region", region(ctx, &r)?);
                "area"
            }
            Err(EvalError::Diagnostic(d)) if d.kind == laylark_diag::Kind::Error => match s {
                l::Shape::Path(p) => {
                    path = Some((p.points(), p.fields()));
                    "path"
                }
                l::Shape::Polygon(p) => {
                    let mut pts = p.points().to_vec();
                    if let Some(first) = pts.first() {
                        pts.push(first.clone())
                    }
                    add("pts", arr(pts.iter().map(point)));
                    "selfint"
                }
                l::Shape::Record(r) => {
                    if let Some(g::XyKind::Path(f)) = r.xy_kind() {
                        path = Some((r.points(), f));
                        "path"
                    } else {
                        add("pts", arr(r.points().iter().map(point)));
                        "selfint"
                    }
                }
                _ => return Err(EvalError::Diagnostic(d)),
            },
            Err(e) => return Err(e),
        },
    };
    if !special && !matches!(kind, "path" | "selfint") {
        return Ok(None);
    }
    if let Some((pts, fields)) = path {
        add("pts", arr(pts.iter().map(point)));
        add("pathtype", fields.pathtype.map_or(V::Null, |p| int(p as i32)));
        for (k, n) in
            [("width", &fields.width), ("bgnext", &fields.bgnext), ("endext", &fields.endext)]
        {
            if let Some(n) = n {
                add(k, V::from(n));
            }
        }
    }
    add("kind", text(kind));
    Ok(Some(V::Object(row)))
}
fn pins(ctx: &mut g::GeomContext, cell: &l::FrozenCell, m: &Marks) -> Result<V> {
    let mut rendered = BTreeMap::<u64, BTreeSet<l::Layer>>::new();
    for item in cell.items() {
        if let (Some(seq), Some(l)) = (item.pin_seq, &item.layer)
            && l.datatype() >= 0
        {
            rendered.entry(seq).or_default().insert(l.clone());
        }
    }
    let mut pins = Vec::new();
    for e in cell.items() {
        let Some((name, index)) = &e.access else { continue };
        let p = cell
            .pins(name)
            .and_then(|pins| pins.get(usize::try_from(*index).ok()?))
            .ok_or_else(invalid)?;
        let shape = if let Some(s) = p.shape() {
            let r = geometry::region(ctx, s)?;
            region(ctx, &r)?
        } else {
            V::Null
        };
        let mut row = object([
            ("pin_name", text(name)),
            ("place_index", int(index)),
            ("layer", layer(p.layer())),
            ("shape", shape),
            ("label_pos", p.label_pos().map_or(V::Null, point)),
            ("direction", p.direction().map_or(V::Null, |d| text(format!("{d:?}").to_lowercase()))),
            ("use", p.pin_use().map_or(V::Null, |u| text(format!("{u:?}").to_lowercase()))),
            ("rendered_layers", arr(rendered.get(&e.place_seq).into_iter().flatten().map(layer))),
            ("loc", site(m, e.place_seq)),
            ("exec_seq", int(e.place_seq)),
        ]);
        if m.unrendered_pins.contains(&e.place_seq) {
            row.insert("rendered".into(), V::Bool(false));
        }
        pins.push(V::Object(row));
    }
    Ok(arr(pins))
}
pub(super) fn geometry_rows(
    ctx: &mut g::GeomContext,
    c: &l::FrozenCell,
    m: &Marks,
) -> Result<Object> {
    let mut special = BTreeMap::<l::Layer, Vec<V>>::new();
    let mut opaque = vec![];
    let mut nets = vec![];
    let mut count = 0u64;
    let mut masks = BTreeMap::new();
    for e in c.items() {
        if let Some(l) = &e.layer
            && l.datatype() < 0
            && let Some(s) = m.shapes.get(&e.id())
        {
            let k = l::Layer::new(l.number().clone(), -1 - l.datatype())?;
            let r = geometry::region(ctx, s)?;
            let mask = masks.entry(k).or_insert_with(g::Region::default);
            *mask = mask.union(ctx, &r)?;
        }
    }
    for evt in c.events() {
        if let Some(span_idx) = evt.virtual_span {
            let span = &c.virtual_flattens()[span_idx];
            count = count.saturating_add(span.shape_count);
            for sp in &span.specials {
                let row = object([
                    ("layer", layer(&sp.layer)),
                    ("loc", site(m, span.place_seq)),
                    ("place_seq", int(span.place_seq)),
                ]);
                if let Some(value) = shape(ctx, &sp.shape, row, true)? {
                    special.entry(sp.layer.clone()).or_default().push(value);
                }
            }
            continue;
        }
        let items = if evt.kind == l::EventKind::Flatten {
            evt.copies.as_slice()
        } else {
            std::slice::from_ref(evt)
        };
        for e in items {
            let Some(l) = &e.layer else { continue };
            if l.datatype() < 0 || e.physical.is_empty() && e.special.is_none() {
                continue;
            }
            count += 1;
            let Some(s) = e.special.as_deref().or_else(|| m.shapes.get(&e.id())) else { continue };
            let mut row = object([
                ("layer", layer(l)),
                ("loc", site(m, e.place_seq)),
                ("place_seq", int(e.place_seq)),
            ]);
            if let Some(net) = &e.net {
                let mut r = geometry::region(ctx, s)?;
                if let Some(mask) = masks.get(l) {
                    r = r.difference(ctx, mask)?
                }
                if !r.is_empty(ctx)? {
                    let mut n = row.clone();
                    n.insert("net".into(), text(net));
                    n.insert("region".into(), region(ctx, &r)?);
                    n.insert("exec_seq".into(), int(e.place_seq));
                    nets.push(V::Object(n));
                }
            }
            let is_special = l.kind() == l::LayerKind::Special;
            if let Some(value) = shape(ctx, s, std::mem::take(&mut row), is_special)? {
                if is_special {
                    special.entry(l.clone()).or_default().push(value)
                } else {
                    opaque.push(value)
                }
            }
        }
    }
    let env = c.content_envelope();
    let envelope = obj([
        ("overall", coverage(&env.overall)),
        (
            "by_layer",
            arr(env
                .by_layer
                .iter()
                .map(|(l, b)| obj([("layer", layer(l)), ("bounds", coverage(b))]))),
        ),
    ]);
    let mut obstructions = vec![];
    for (k, r) in c.obstructions() {
        obstructions.push(obj([("layer", layer(k)), ("region", region(ctx, r)?)]))
    }
    let special = arr(special.into_iter().map(|(l, shapes)| {
        obj([
            ("layer", int(l.number())),
            ("datatype", int(l.datatype())),
            ("role", text("special")),
            ("shapes", arr(shapes)),
        ])
    }));
    let bounds = match c.bbox() {
        Ok(v) => v.map_or(V::Null, bounds_value),
        Err(l::LayoutError::Diagnostic(d)) => {
            obj([("unavailable", text(d.code.as_str())), ("message", text(&d.message))])
        }
        Err(e) => return Err(e.into()),
    };
    Ok(object([
        ("bounds", bounds),
        ("declared_bbox", c.declared_bbox().map_or(V::Null, bounds_value)),
        ("content_envelope", envelope),
        ("source_shape_count", int(count)),
        ("special_layer_shapes", special),
        ("opaque_shapes", arr(opaque)),
        ("net_declarations", arr(nets)),
        ("obstructions", arr(obstructions)),
        ("pins", pins(ctx, c, m)?),
    ]))
}
#[derive(Default)]
pub(super) struct Rows {
    pub master: Vec<V>,
    pub roots: Vec<V>,
    pub generations: Vec<V>,
    pub checks: Vec<V>,
    pub hcell: Vec<V>,
    pub provenance: Vec<V>,
    pub unexecuted: Vec<V>,
    pub trials: Vec<V>,
    pub ids: BTreeMap<u64, String>,
}
fn external(trace: &Trace, id: u64, cell: &l::FrozenCell) -> Result<V> {
    let Some(e) = cell.external() else { return Ok(V::Null) };
    let context = trace
        .mounts
        .get(&id)
        .and_then(|(index, _)| trace.contexts.get(*index))
        .ok_or_else(invalid)?;
    let field = |k| context.get(k).cloned().ok_or_else(invalid);
    let hash =
        trace.gds_files.get(&e.source).and_then(|v| v.get("md5")).cloned().ok_or_else(invalid)?;
    Ok(obj([
        ("path", field("path")?),
        ("md5", hash),
        ("source_root", field("root")?),
        ("structure", V::logical_bytes(&e.original_name)),
        ("rename", field("rename")?),
        ("prefix", field("prefix")?),
    ]))
}
type Key<'a> = (u64, &'a [u8]);
fn target<'a>(trace: &Trace, parent: u64, p: &'a l::Instance) -> Key<'a> {
    (trace.target(parent, p), p.target().name_bytes())
}
impl Rows {
    pub(super) fn build(run: &mut Run<'_>, trace: &Trace, args: &BTreeMap<u64, V>) -> Result<Self> {
        let job = &mut run.job;
        let mut rows = Self::default();
        let mut order = Vec::new();
        let mut ids = BTreeMap::new();
        let mut pending =
            job.roots.iter().rev().map(|(id, c, _)| (*id, c.as_ref())).collect::<Vec<_>>();
        while let Some((id, c)) = pending.pop() {
            let key = (id, c.name_bytes());
            if ids.contains_key(&key) {
                continue;
            }
            run.budget.reserve(2048)?;
            let label = format!("gen:{}", order.len());
            ids.insert(key, label.clone());
            rows.ids.entry(id).or_insert(label);
            order.push((id, c));
            for p in c.instances().rev() {
                pending.push((target(trace, id, p).0, p.target()))
            }
        }
        let mut groups = BTreeMap::<&[u8], Vec<V>>::new();
        let mut refs = BTreeMap::<&[u8], Vec<V>>::new();
        let mut hcells = BTreeMap::new();
        for (i, (id, c, b)) in job.roots.iter().enumerate() {
            if let Some((sub, _)) = b.as_ref().and_then(|b| b.hcell.as_ref()) {
                hcells.insert(c.name_bytes(), sub);
            }
            rows.roots.push(obj([
                ("logical_root_id", text(format!("root:{i}"))),
                ("gen_id", text(&ids[&(*id, c.name_bytes())])),
                ("final_strname", V::logical_bytes(c.name_bytes())),
                ("top_netlist_binding", b.as_ref().map_or(V::Null, |b| b.row.clone())),
            ]));
        }
        let empty = Marks::default();
        for &(id, c) in &order {
            let call = trace.calls.get(&id);
            let m = call.map_or(&empty, |v| v.marks.as_ref());
            let name = c.name_bytes();
            let label = &ids[&(id, name)];
            let location = call.map_or(V::Null, |g| loc(&g.site));
            let src = source(c.info().cell_source.as_ref());
            let ext = external(trace, id, c)?;
            if ext != V::Null {
                rows.provenance.push(with(&ext, "gen_id", text(label)))
            }
            let mut placements = Vec::new();
            for p in c.instances() {
                let child = target(trace, id, p);
                let binding = m.bindings.get(&p.id());
                let row = placement(p, &ids[&child], m, binding);
                if let Some((sub, _)) = binding.and_then(|b| b.hcell.as_ref()) {
                    hcells.insert(child.1, sub);
                }
                charge(&mut run.budget, &row)?;
                refs.entry(child.1).or_default().push(with(&row, "parent_gen_id", text(label)));
                placements.push(row);
            }
            let rename = c
                .info()
                .cell_source
                .as_ref()
                .filter(|s| !s.definition.contains('.'))
                .map_or_else(|| arr([]), |s| gds_names(&run.config.roots[&s.root.0]));
            if let Some(value) = args.get(&id) {
                charge(&mut run.budget, value)?;
            }
            let generation = obj([
                ("gen_id", text(label)),
                ("cell_source", src.clone()),
                ("final_strname", V::logical_bytes(name)),
                ("loc", location.clone()),
                ("args", args.get(&id).cloned().unwrap_or_else(|| V::Object(Object::new()))),
                ("effective_gds_names", rename),
                ("external_source", ext.clone()),
            ]);
            charge(&mut run.budget, &generation)?;
            groups.entry(name).or_default().push(generation.clone());
            rows.generations.push(generation);
            let mut missed = Vec::new();
            for (key, row) in &m.candidates {
                if m.executed.contains_key(key) {
                    continue;
                }
                charge(&mut run.budget, row)?;
                charge(&mut run.budget, row)?;
                rows.unexecuted.try_reserve(1).map_err(|_| limit("memory"))?;
                missed.try_reserve(1).map_err(|_| limit("memory"))?;
                rows.unexecuted.push(with(
                    &with(row, "gen_id", text(label)),
                    "cell_source",
                    src.clone(),
                ));
                missed.push(row.clone());
            }
            let missed = V::Array(missed);
            let mut fields = geometry_rows(&mut job.geom, c, m)?;
            fields.extend(object([
                ("gen_id", text(label)),
                ("final_strname", V::logical_bytes(name)),
                ("logical_name", V::logical_bytes(name)),
                ("external", V::Bool(c.external().is_some())),
                ("source_loc", location),
                ("cell_source", src),
                ("external_source", ext),
                ("check_flatten", V::Bool(c.info().check_flatten)),
                ("placements", arr(placements)),
                ("assertions", copy_rows(&mut run.budget, &m.assertions)?),
                ("unexecuted_assertions", missed),
                ("waivers", copy_rows(&mut run.budget, &m.waivers)?),
                ("devices", copy_rows(&mut run.budget, &m.devices)?),
            ]));
            rows.checks.push(V::Object(fields));
        }
        for (_, c) in order {
            let name = c.name_bytes();
            let Some(group) = groups.remove(name) else { continue };
            let sub = hcells.get(name).map_or(V::Null, |n| text(*n));
            if sub != V::Null {
                rows.hcell.push(obj([
                    ("final_strname", V::logical_bytes(name)),
                    ("subckt", sub.clone()),
                ]));
            }
            rows.master.push(obj([
                ("final_strname", V::logical_bytes(name)),
                (
                    "source_kind",
                    text(if c.external().is_some() { "external" } else { "generated" }),
                ),
                ("merge_count", int(group.len())),
                ("logical_generations", arr(group)),
                ("referencing_placements", arr(refs.remove(name).unwrap_or_default())),
                ("hcell_subckt", sub),
            ]));
        }
        Ok(rows)
    }
    pub(super) fn classify_trials(&mut self, trace: &Trace) {
        // Serial numbers count all completed language calls, never external imports.
        let rows = self;
        for (ordinal, (&id, call)) in trace.calls.iter().enumerate() {
            if rows.ids.contains_key(&id) {
                continue;
            }
            let c = &call.cell;
            let m = &call.marks;
            let label = format!("trial:{}", ordinal as u64 + 1);
            rows.ids.insert(id, label.clone());
            let counts = obj([
                ("pins", int(c.items().filter(|e| e.access.is_some()).count())),
                ("anchors", int(c.anchors().len())),
                ("obstructions", int(c.obstructions().len())),
                ("nets", int(c.items().filter(|e| e.net.is_some()).count())),
                ("devices", int(m.devices.len())),
                (
                    "correspondences",
                    int(c.instances().filter(|p| p.reference().correspondence.is_some()).count()),
                ),
                ("assertions", int(m.assertions.len())),
                ("waivers", int(m.waivers.len())),
            ]);
            rows.trials.push(obj([
                ("gen_id", text(label)),
                ("loc", loc(&call.site)),
                ("candidate_strname", text(display_name(&c.info().name))),
                ("cell_source", source(c.info().cell_source.as_ref())),
                ("skipped_decl_counts", counts),
            ]));
        }
    }
}
