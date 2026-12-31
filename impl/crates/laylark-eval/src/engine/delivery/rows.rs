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
pub(super) fn site_ref(m: &Marks, seq: u64) -> Option<&Loc> {
    usize::try_from(seq).ok().and_then(|i| m.sites.get(i))
}
#[derive(Clone, Copy)]
pub(super) enum InstanceSlot {
    Direct(usize),
    Copy(usize, usize),
    Virtual(usize, usize),
}
impl InstanceSlot {
    pub(super) fn get(self, cell: &l::FrozenCell) -> l::InstanceRef<'_> {
        match self {
            Self::Direct(ri) => cell.instance_ref_at_run(ri).expect("direct instance"),
            Self::Copy(ri, ci) => l::InstanceRef::Borrowed(
                cell.event_runs()[ri].as_full().expect("flatten event").copies[ci]
                    .instance
                    .as_deref()
                    .expect("copy instance"),
            ),
            Self::Virtual(vi, ii) => {
                l::InstanceRef::Borrowed(&cell.virtual_flattens()[vi].instances[ii].instance)
            }
        }
    }
}
pub(super) struct PlacementRef {
    pub parent_gen: usize,
    pub target_gen: usize,
    pub slot: InstanceSlot,
}
pub(super) struct CheckRow {
    pub fields: Object,
    pub placements: std::ops::Range<usize>,
}
pub(super) struct MasterRow {
    pub final_strname: Vec<u8>,
    pub source_kind: &'static str,
    pub gen_indices: Vec<usize>,
    pub ref_placements: Vec<usize>,
    pub hcell_subckt: Option<String>,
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
    for run in cell.event_runs() {
        match run {
            l::EventRun::PinRender { place_seq, pin_delta, layer_idx, .. } => {
                let seq = *place_seq - u64::from(*pin_delta);
                let l = cell.plain_layer(*layer_idx);
                if l.datatype() >= 0 {
                    rendered.entry(seq).or_default().insert(l.clone());
                }
            }
            l::EventRun::Full(evt) => {
                let items = if evt.kind == l::EventKind::Flatten {
                    evt.copies.as_slice()
                } else {
                    std::slice::from_ref(evt.as_ref())
                };
                for item in items {
                    if let (Some(seq), Some(l)) = (item.pin_seq, &item.layer)
                        && l.datatype() >= 0
                    {
                        rendered.entry(seq).or_default().insert(l.clone());
                    }
                }
            }
            _ => {}
        }
    }
    let mut pins = Vec::new();
    let mut push_pin = |name: &str, index: u64, place_seq: u64| -> Result<()> {
        let p = cell
            .pins(name)
            .and_then(|pins| pins.get(usize::try_from(index).ok()?))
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
            ("rendered_layers", arr(rendered.get(&place_seq).into_iter().flatten().map(layer))),
            ("loc", site(m, place_seq)),
            ("exec_seq", int(place_seq)),
        ]);
        if m.unrendered_pins.contains(&place_seq) {
            row.insert("rendered".into(), V::Bool(false));
        }
        pins.push(V::Object(row));
        Ok(())
    };
    for run in cell.event_runs() {
        match run {
            l::EventRun::PinReg { place_seq, group_idx, pin_idx, .. } => {
                let name = cell.pin_group_name(*group_idx).ok_or_else(invalid)?;
                push_pin(name, u64::from(*pin_idx), *place_seq)?;
            }
            l::EventRun::Full(evt) => {
                let items = if evt.kind == l::EventKind::Flatten {
                    evt.copies.as_slice()
                } else {
                    std::slice::from_ref(evt.as_ref())
                };
                for e in items {
                    if let Some((name, index)) = &e.access {
                        push_pin(name, *index, e.place_seq)?;
                    }
                }
            }
            _ => {}
        }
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
    for e in c.full_items() {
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
    for run in c.event_runs() {
        if let Some((_, _, n)) = run.plain_span() {
            count = count.saturating_add(n);
            continue;
        }
        match run {
            l::EventRun::PinRender { .. } => {
                count = count.saturating_add(1);
                continue;
            }
            l::EventRun::PinReg { .. } | l::EventRun::PlainRef { .. } => continue,
            _ => {}
        }
        let evt = run.as_full().expect("full event");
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
    pub cells: Vec<(Arc<l::FrozenCell>, Option<Arc<Marks>>)>,
    pub placements: Vec<PlacementRef>,
    pub masters: Vec<MasterRow>,
    pub master_count: usize,
    pub gen_count: usize,
    pub roots: Vec<V>,
    pub generations: Vec<V>,
    pub checks: Vec<CheckRow>,
    pub evidence_extra_checks: Vec<CheckRow>,
    pub evidence_clone_of: BTreeMap<usize, usize>,
    pub evidence_pure_missing: Vec<bool>,
    pub evidence_roots: Option<Vec<V>>,
    pub hcell: Vec<V>,
    pub provenance: Vec<V>,
    pub unexecuted: Vec<V>,
    pub trials: Vec<V>,
    pub ids: BTreeMap<u64, String>,
}

fn strip_relative_netlist_refs(devices: &mut V, assertions: &mut V) {
    if let V::Array(list) = devices {
        for dev in list {
            if let V::Object(o) = dev
                && let Some(V::Array(refs)) = o.get_mut("netlist_dev")
            {
                refs.retain(|r| r.as_str().is_none());
            }
        }
    }
    if let V::Array(list) = assertions {
        for a in list {
            if let V::Object(o) = a
                && let Some(V::Object(p)) = o.get_mut("params")
                && let Some(target) = p.get_mut("target_netlist_dev")
                && target.as_str().is_some()
            {
                *target = V::Null;
            }
        }
    }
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
type Key = (u64, Vec<u8>);
impl Rows {
    pub(super) fn build(
        run: &mut Run<'_>,
        trace: &Trace,
        args: &BTreeMap<u64, V>,
        need_manifest: bool,
        need_evidence: bool,
        need_report: bool,
        need_record: bool,
    ) -> Result<Self> {
        let job = &mut run.job;
        let mut rows = Self::default();
        let mut order: Vec<(u64, Arc<l::FrozenCell>)> = Vec::new();
        let mut ids = BTreeMap::<Key, usize>::new();
        let mut labels = Vec::<String>::new();
        let mut pending: Vec<(u64, Arc<l::FrozenCell>)> =
            job.roots.iter().rev().map(|(id, c, _)| (*id, c.clone())).collect();
        while let Some((id, c)) = pending.pop() {
            let key = (id, c.name_bytes().to_vec());
            if ids.contains_key(&key) {
                continue;
            }
            run.budget.reserve(2048)?;
            let gen_idx = order.len();
            let label = format!("gen:{gen_idx}");
            ids.insert(key, gen_idx);
            rows.ids.entry(id).or_insert_with(|| label.clone());
            labels.push(label);
            for p in c.instances().rev() {
                pending.push((trace.target(id, p), p.target_arc().clone()))
            }
            order.push((id, c));
        }
        rows.gen_count = order.len();
        let mut missing_reachable = vec![false; order.len()];
        let mut bound_reachable = vec![false; order.len()];
        let mut pure_missing = vec![false; order.len()];
        let mut shared_missing = vec![false; order.len()];
        if !job.missing_binding_roots.is_empty() {
            let mark_reachable = |roots_iter: Vec<usize>, flags: &mut [bool]| {
                let mut stack = Vec::new();
                for root_idx in roots_iter {
                    if let Some((id, c, _)) = job.roots.get(root_idx)
                        && let Some(&gi) = ids.get(&(*id, c.name_bytes().to_vec()))
                        && !flags[gi]
                    {
                        flags[gi] = true;
                        stack.push(gi);
                    }
                }
                while let Some(gi) = stack.pop() {
                    let (id, c) = &order[gi];
                    for p in c.instances() {
                        let target_id = trace.target(*id, p);
                        if let Some(&child_gi) =
                            ids.get(&(target_id, p.target().name_bytes().to_vec()))
                            && !flags[child_gi]
                        {
                            flags[child_gi] = true;
                            stack.push(child_gi);
                        }
                    }
                }
            };
            mark_reachable(
                job.missing_binding_roots.iter().copied().collect(),
                &mut missing_reachable,
            );
            let intact_roots: Vec<usize> = job
                .roots
                .iter()
                .enumerate()
                .filter_map(|(idx, (_, _, b))| b.is_some().then_some(idx))
                .collect();
            if !intact_roots.is_empty() {
                mark_reachable(intact_roots, &mut bound_reachable);
            }
            for gi in 0..order.len() {
                if missing_reachable[gi] {
                    if bound_reachable[gi] {
                        shared_missing[gi] = true;
                    } else {
                        pure_missing[gi] = true;
                    }
                }
            }
        }
        let need_any_doc = need_manifest || need_evidence || need_report;
        let need_placements = need_manifest || need_evidence;
        let mut groups = BTreeMap::<Vec<u8>, Vec<usize>>::new();
        let mut refs = BTreeMap::<Vec<u8>, Vec<usize>>::new();
        let mut hcells = BTreeMap::<Vec<u8>, String>::new();
        let mut distinct_names = BTreeSet::<Vec<u8>>::new();
        if need_any_doc {
            for (i, (id, c, b)) in job.roots.iter().enumerate() {
                if let Some((sub, _)) = b.as_ref().and_then(|b| b.hcell.as_ref()) {
                    hcells.insert(c.name_bytes().to_vec(), sub.clone());
                }
                let gi = ids[&(*id, c.name_bytes().to_vec())];
                rows.roots.push(obj([
                    ("logical_root_id", text(format!("root:{i}"))),
                    ("gen_id", text(&labels[gi])),
                    ("final_strname", V::logical_bytes(c.name_bytes())),
                    ("top_netlist_binding", b.as_ref().map_or(V::Null, |b| b.row.clone())),
                ]));
            }
        }
        let empty = Marks::default();
        if need_placements {
            rows.cells.try_reserve_exact(order.len()).map_err(|_| limit("memory"))?;
        }
        for (gen_idx, (id, c)) in order.iter().enumerate() {
            let id = *id;
            let call = trace.calls.get(&id);
            let m = call.map_or(&empty, |v| v.marks.as_ref());
            if need_placements {
                rows.cells.push((c.clone(), call.map(|v| v.marks.clone())));
            }
            let name = c.name_bytes();
            distinct_names.insert(name.to_vec());
            let label = &labels[gen_idx];
            let location =
                if need_any_doc { call.map_or(V::Null, |g| loc(&g.site)) } else { V::Null };
            let src = source(c.info().cell_source.as_deref());
            let ext = if need_any_doc { external(trace, id, c)? } else { V::Null };
            if need_evidence && ext != V::Null {
                rows.provenance.push(with(&ext, "gen_id", text(label)))
            }
            let placement_start = rows.placements.len();
            if need_placements {
                let mut record_instance = |slot: InstanceSlot,
                                           p: l::InstanceRef<'_>|
                 -> Result<()> {
                    let target_id = trace.target(id, p);
                    let child_name = p.target().name_bytes();
                    let target_gen = ids[&(target_id, child_name.to_vec())];
                    let binding = m.bindings.get(&p.id());
                    if let Some((sub, _)) = binding.and_then(|b| b.hcell.as_ref()) {
                        hcells.insert(child_name.to_vec(), sub.clone());
                    }
                    run.budget.reserve(64)?;
                    if let Some(b) = binding {
                        charge(&mut run.budget, &b.row)?;
                    }
                    rows.placements.try_reserve(1).map_err(|_| limit("memory"))?;
                    let placement_idx = rows.placements.len();
                    rows.placements.push(PlacementRef { parent_gen: gen_idx, target_gen, slot });
                    if need_manifest {
                        let list = refs.entry(child_name.to_vec()).or_default();
                        list.try_reserve(1).map_err(|_| limit("memory"))?;
                        list.push(placement_idx);
                    }
                    Ok(())
                };
                for (ri, run) in c.event_runs().iter().enumerate() {
                    match run {
                        l::EventRun::PlainRef { .. } => {
                            let p = c.instance_ref_at_run(ri).expect("plain ref");
                            record_instance(InstanceSlot::Direct(ri), p)?;
                        }
                        l::EventRun::Full(evt) => {
                            if let Some(vi) = evt.virtual_span {
                                for (ii, vinst) in
                                    c.virtual_flattens()[vi].instances.iter().enumerate()
                                {
                                    record_instance(
                                        InstanceSlot::Virtual(vi, ii),
                                        l::InstanceRef::Borrowed(&vinst.instance),
                                    )?;
                                }
                            } else if evt.kind == l::EventKind::Flatten {
                                for (ci, copy) in evt.copies.iter().enumerate() {
                                    if let Some(p) = copy.instance.as_deref() {
                                        record_instance(
                                            InstanceSlot::Copy(ri, ci),
                                            l::InstanceRef::Borrowed(p),
                                        )?;
                                    }
                                }
                            } else if let Some(p) = evt.instance.as_deref() {
                                record_instance(
                                    InstanceSlot::Direct(ri),
                                    l::InstanceRef::Borrowed(p),
                                )?;
                            }
                        }
                        _ => {}
                    }
                }
            }
            let placement_end = rows.placements.len();
            if need_manifest {
                let rename = c
                    .info()
                    .cell_source
                    .as_deref()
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
                groups.entry(name.to_vec()).or_default().push(gen_idx);
                rows.generations.push(generation);
            }
            if need_evidence || need_report || need_record {
                let mut missed = Vec::new();
                for (key, row) in &m.candidates {
                    if m.executed.contains_key(key) {
                        continue;
                    }
                    charge(&mut run.budget, row)?;
                    if need_evidence {
                        charge(&mut run.budget, row)?;
                        rows.unexecuted.try_reserve(1).map_err(|_| limit("memory"))?;
                        rows.unexecuted.push(with(
                            &with(row, "gen_id", text(label)),
                            "cell_source",
                            src.clone(),
                        ));
                    }
                    missed.try_reserve(1).map_err(|_| limit("memory"))?;
                    missed.push(row.clone());
                }
                let missed = V::Array(missed);
                let mut assertions = copy_rows(&mut run.budget, &m.assertions)?;
                let mut devices = copy_rows(&mut run.budget, &m.devices)?;
                if pure_missing[gen_idx] {
                    strip_relative_netlist_refs(&mut devices, &mut assertions);
                }
                let mut fields = geometry_rows(&mut job.geom, c, m)?;
                fields.extend(object([
                    ("final_strname", V::logical_bytes(name)),
                    ("logical_name", V::logical_bytes(name)),
                    ("external", V::Bool(c.external().is_some())),
                    ("cell_source", src),
                    ("check_flatten", V::Bool(c.info().check_flatten)),
                    ("assertions", assertions),
                    ("unexecuted_assertions", missed),
                    ("waivers", copy_rows(&mut run.budget, &m.waivers)?),
                    ("devices", devices),
                ]));
                if need_evidence || need_report {
                    fields.insert("gen_id".into(), text(label));
                    fields.insert("source_loc".into(), location);
                    fields.insert("external_source".into(), ext);
                }
                rows.checks.push(CheckRow { fields, placements: placement_start..placement_end });
            }
        }
        if need_evidence && shared_missing.iter().any(|&b| b) {
            for (gi, &is_shared) in shared_missing.iter().enumerate() {
                if !is_shared {
                    continue;
                }
                let clone_gi = rows.checks.len() + rows.evidence_extra_checks.len();
                let clone_label = format!("gen:{clone_gi}");
                rows.evidence_clone_of.insert(gi, clone_gi);

                let orig = &rows.checks[gi];
                let mut cloned_fields = orig.fields.clone();
                cloned_fields.insert("gen_id".into(), text(&clone_label));
                let mut devs = cloned_fields.remove("devices").unwrap_or_else(|| arr([]));
                let mut asserts = cloned_fields.remove("assertions").unwrap_or_else(|| arr([]));
                strip_relative_netlist_refs(&mut devs, &mut asserts);
                cloned_fields.insert("devices".into(), devs);
                cloned_fields.insert("assertions".into(), asserts);

                if let Some(ext) = cloned_fields.get("external_source")
                    && *ext != V::Null
                {
                    rows.provenance.push(with(ext, "gen_id", text(&clone_label)));
                }
                if let Some(V::Array(unexec)) = cloned_fields.get("unexecuted_assertions")
                    && !unexec.is_empty()
                {
                    let cell_src = cloned_fields.get("cell_source").cloned().unwrap_or(V::Null);
                    for row in unexec {
                        rows.unexecuted.try_reserve(1).map_err(|_| limit("memory"))?;
                        rows.unexecuted.push(with(
                            &with(row, "gen_id", text(&clone_label)),
                            "cell_source",
                            cell_src.clone(),
                        ));
                    }
                }
                rows.evidence_extra_checks.push(CheckRow {
                    fields: cloned_fields,
                    placements: orig.placements.clone(),
                });
            }
            rows.evidence_pure_missing = pure_missing;
            let mut root_overrides = None;
            for &root_idx in &job.missing_binding_roots {
                if let Some((id, c, _)) = job.roots.get(root_idx)
                    && let Some(&gi) = ids.get(&(*id, c.name_bytes().to_vec()))
                    && let Some(&clone_gi) = rows.evidence_clone_of.get(&gi)
                {
                    let list = root_overrides.get_or_insert_with(|| rows.roots.clone());
                    if let Some(root_val) = list.get_mut(root_idx) {
                        *root_val = with(root_val, "gen_id", text(format!("gen:{clone_gi}")));
                    }
                }
            }
            rows.evidence_roots = root_overrides;
        }
        rows.master_count = distinct_names.len();
        if need_manifest {
            for (_, c) in order {
                let name = c.name_bytes();
                let Some(gen_indices) = groups.remove(name) else { continue };
                let sub = hcells.get(name).cloned();
                if let Some(subckt) = &sub {
                    rows.hcell.push(obj([
                        ("final_strname", V::logical_bytes(name)),
                        ("subckt", text(subckt)),
                    ]));
                }
                rows.masters.push(MasterRow {
                    final_strname: name.to_vec(),
                    source_kind: if c.external().is_some() { "external" } else { "generated" },
                    gen_indices,
                    ref_placements: refs.remove(name).unwrap_or_default(),
                    hcell_subckt: sub,
                });
            }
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
                ("pins", int(c.pin_count())),
                ("anchors", int(c.anchors().len())),
                ("obstructions", int(c.obstructions().len())),
                ("nets", int(c.full_items().filter(|e| e.net.is_some()).count())),
                ("devices", int(m.devices.len())),
                (
                    "correspondences",
                    int(c.instances().filter(|p| p.correspondence().is_some()).count()),
                ),
                ("assertions", int(m.assertions.len())),
                ("waivers", int(m.waivers.len())),
            ]);
            rows.trials.push(obj([
                ("gen_id", text(label)),
                ("loc", loc(&call.site)),
                ("candidate_strname", text(display_name(&c.info().name))),
                ("cell_source", source(c.info().cell_source.as_deref())),
                ("skipped_decl_counts", counts),
            ]));
        }
    }
}
