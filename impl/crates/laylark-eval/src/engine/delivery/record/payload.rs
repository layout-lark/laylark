//! W15-owned versioned payloads. Keep call-dependent bindings and ordered
//! effects separate from invariant node data.
use super::*;
use crate::Budget;
use std::fmt::{self, Write};

struct Count(u64);
impl Write for Count {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0 = self.0.checked_add(s.len() as u64).ok_or(fmt::Error)?;
        Ok(())
    }
}
// The I-05 value formatter streams canonical E.1 JSON, including exact scalars.
// Count first so encoding and the retained Arc are covered before allocation.
fn encode(budget: &mut Budget<'_>, args: fmt::Arguments<'_>) -> Result<String> {
    let mut count = Count(0);
    count.write_fmt(args).map_err(|_| limit("memory"))?;
    budget.reserve(count.0.checked_mul(2).ok_or_else(|| limit("memory"))?)?;
    let mut out = String::new();
    out.try_reserve_exact(usize::try_from(count.0).map_err(|_| limit("memory"))?)
        .map_err(|_| limit("memory"))?;
    out.write_fmt(args).map_err(|_| corrupt())?;
    Ok(out)
}
fn store(pack: &mut Pack, budget: &mut Budget<'_>, v: V) -> Result<Hash> {
    let bytes = encode(budget, format_args!("{v:?}\n"))?.into_bytes();
    let h = Hash::of(&bytes);
    pack.put(h, bytes.into())?;
    Ok(h)
}

pub(super) fn annotation(
    run: &mut Run<'_>,
    pack: &mut Pack,
    c: &l::FrozenCell,
    m: &Marks,
    check: Option<&Object>,
    sources: &Sources,
    import: Option<&Loc>,
) -> Result<Hash> {
    let mut fields = if let Some(row) = check {
        let mut fields = Object::new();
        for (k, v) in row {
            if matches!(k.as_str(), "gen_id" | "source_loc" | "placements" | "external_source") {
                continue;
            }
            charge(&mut run.budget, v)?;
            fields.insert(k.clone(), v.clone());
        }
        fields
    } else {
        let mut fields = rows::geometry_rows(&mut run.job.geom, c, m)?;
        fields.insert("assertions".into(), copy_rows(&mut run.budget, &m.assertions)?);
        fields.insert("waivers".into(), copy_rows(&mut run.budget, &m.waivers)?);
        fields.insert("devices".into(), copy_rows(&mut run.budget, &m.devices)?);
        fields
    };
    fields.insert("version".into(), int(1));
    let mut anchors = Object::new();
    for (name, a) in c.anchors() {
        charge_n(&mut run.budget, name.len(), 1)?;
        let v = match a {
            l::Anchor::Point(p) => point(p),
            l::Anchor::Shape(s) => text(encode(&mut run.budget, format_args!("{s:?}"))?),
        };
        anchors.insert(name.clone(), v);
    }
    fields.insert("anchors".into(), V::Object(anchors));
    // Empty placements have no default physical run. The stack and position
    // refer to the same source tables as a nonempty placement.
    let mut empty = Vec::new();
    for ev_run in c.event_runs() {
        if let l::EventRun::PinReg { place_seq, phys, .. } = ev_run {
            run.budget.step()?;
            run.budget.reserve(1536)?;
            empty.try_reserve(1).map_err(|_| limit("memory"))?;
            let seq = *place_seq;
            let origin = sources.origin(m, import, seq)?;
            empty.push(obj([
                ("seq", int(seq)),
                ("copy", V::Null),
                ("offset", int(*phys)),
                ("kind", text("Pin")),
                ("position", origin.position.map_or(V::Null, int)),
                ("stack", int(origin.stack)),
                ("layer", V::Null),
                ("transform", V::Null),
                ("negatives", arr([])),
                ("pin_seq", int(seq)),
            ]));
            continue;
        }
        let Some(parent_evt) = ev_run.as_full() else { continue };
        if let Some(span_idx) = parent_evt.virtual_span {
            let span = &c.virtual_flattens()[span_idx];
            if parent_evt.physical.is_empty() {
                run.budget.step()?;
                run.budget.reserve(1536)?;
                empty.try_reserve(1).map_err(|_| limit("memory"))?;
                let seq = parent_evt.place_seq;
                let origin = sources.origin(m, import, seq)?;
                let transform =
                    m.donors.get(&seq).map_or(V::Null, |(_, pose)| flatten_transform(pose));
                empty.push(obj([
                    ("seq", int(seq)),
                    ("copy", V::Null),
                    ("offset", int(parent_evt.physical.start)),
                    ("kind", text(format!("{:?}", parent_evt.kind))),
                    ("position", origin.position.map_or(V::Null, int)),
                    ("stack", int(origin.stack)),
                    ("layer", V::Null),
                    ("transform", transform),
                    ("negatives", arr([])),
                    ("pin_seq", V::Null),
                ]));
            }
            for sp in &span.specials {
                run.budget.step()?;
                run.budget.reserve(1536)?;
                empty.try_reserve(1).map_err(|_| limit("memory"))?;
                let seq = span.place_seq;
                let origin = sources.origin(m, import, seq)?;
                let transform =
                    m.donors.get(&seq).map_or(V::Null, |(_, pose)| flatten_transform(pose));
                empty.push(obj([
                    ("seq", int(seq)),
                    ("copy", int(sp.flatten_copy)),
                    ("offset", int(sp.parent_offset)),
                    ("kind", text(format!("{:?}", sp.kind))),
                    ("position", origin.position.map_or(V::Null, int)),
                    ("stack", int(origin.stack)),
                    ("layer", layer(&sp.layer)),
                    ("transform", transform),
                    ("negatives", arr([])),
                    ("pin_seq", V::Null),
                ]));
            }
            continue;
        }
        for event in
            std::iter::once(parent_evt).chain(&parent_evt.copies).filter(|e| e.physical.is_empty())
        {
            run.budget.step()?;
            run.budget.reserve(1536)?;
            empty.try_reserve(1).map_err(|_| limit("memory"))?;
            let seq = event.place_seq;
            let origin = sources.origin(m, import, seq)?;
            let transform = m.donors.get(&seq).map_or(V::Null, |(_, pose)| flatten_transform(pose));
            let negatives = event.cut_info.as_ref().map_or(&[][..], |cut| cut.negatives.as_slice());
            charge_n(&mut run.budget, negatives.len(), 256)?;
            let mut cuts = Vec::new();
            cuts.try_reserve_exact(negatives.len()).map_err(|_| limit("memory"))?;
            for n in negatives {
                cuts.push(arr([int(n.place_seq), n.flatten_copy.map_or(V::Null, int)]));
            }
            empty.push(obj([
                ("seq", int(seq)),
                ("copy", event.flatten_copy.map_or(V::Null, int)),
                ("offset", int(event.physical.start)),
                ("kind", text(format!("{:?}", event.kind))),
                ("position", origin.position.map_or(V::Null, int)),
                ("stack", int(origin.stack)),
                ("layer", event.layer.as_ref().map_or(V::Null, layer)),
                ("transform", transform),
                ("negatives", arr(cuts)),
                ("pin_seq", event.pin_seq.map_or(V::Null, int)),
            ]));
        }
    }
    fields.insert("empty_events".into(), arr(empty));
    // Nonphysical copies have no donor element ordinal, so retain their
    // logical source identities here without synthesizing kind-11 rows.
    let mut copies = vec![];
    for parent_evt in c.event_runs().iter().filter_map(l::EventRun::as_full) {
        if let Some(span_idx) = parent_evt.virtual_span {
            let span = &c.virtual_flattens()[span_idx];
            for sp in &span.specials {
                run.budget.reserve(512)?;
                copies.try_reserve(1).map_err(|_| limit("memory"))?;
                copies.push(obj([
                    ("seq", int(span.place_seq)),
                    ("copy", int(sp.flatten_copy)),
                    (
                        "donor",
                        arr([
                            int(sp.donor_origin.source.place_seq),
                            sp.donor_origin.source.flatten_copy.map_or(V::Null, int),
                        ]),
                    ),
                    ("offset", int(sp.parent_offset)),
                ]));
            }
            continue;
        }
        for event in parent_evt
            .copies
            .iter()
            .filter(|event| event.flatten_copy.is_some() && event.physical.is_empty())
        {
            run.budget.reserve(512)?;
            copies.try_reserve(1).map_err(|_| limit("memory"))?;
            copies.push(obj([
                ("seq", int(event.place_seq)),
                ("copy", event.flatten_copy.map_or(V::Null, int)),
                (
                    "donor",
                    event.donor.map_or(V::Null, |d| {
                        arr([int(d.source.place_seq), d.source.flatten_copy.map_or(V::Null, int)])
                    }),
                ),
                ("offset", int(event.physical.start)),
            ]));
        }
    }
    fields.insert("empty_copies".into(), arr(copies));
    store(pack, &mut run.budget, V::Object(fields))
}

struct Logical;
impl laylark_diag::render::Sources for Logical {
    fn display(&self, path: &VPath) -> String {
        path.rel().to_owned()
    }
}

// The I-00 renderer includes host-local root numbers even when display
// paths are logical. Normalize only path objects, never message contents.
fn logical_roots(value: &mut sidecar::Json, roots: &mut BTreeMap<u32, u32>) -> Result<()> {
    use sidecar::Json;
    let mut todo = vec![value];
    while let Some(item) = todo.pop() {
        match item {
            Json::Object(m) => {
                if m.contains_key("rel")
                    && m.contains_key("file")
                    && let Some(Json::Number(raw)) = m.get_mut("root")
                {
                    let root = raw.parse::<u32>().map_err(|_| corrupt())?;
                    let next = u32::try_from(roots.len()).map_err(|_| limit("memory"))?;
                    *raw = roots.entry(root).or_insert(next).to_string();
                }
                todo.try_reserve(m.len()).map_err(|_| limit("memory"))?;
                todo.extend(m.values_mut());
            }
            Json::Array(a) => {
                todo.try_reserve(a.len()).map_err(|_| limit("memory"))?;
                todo.extend(a);
            }
            _ => {}
        }
    }
    Ok(())
}
// I-00 includes the decimal host root once per path in both Debug and JSON.
// Budget its full u32 width before rendering, independently of the current ID.
// W15 warning extras are exact values. Locations occur on the warning, its
// stack or placement path, and related declarations.
fn root_padding(d: &laylark_diag::Diagnostic) -> Result<u64> {
    use laylark_diag::Context;
    let mut padding = 0u64;
    let mut add = |loc: &Loc| -> Result<()> {
        if let Some(path) = loc.path() {
            let extra = path.root().0.checked_ilog10().map_or(9, |n| 9 - n);
            padding = padding.checked_add(u64::from(extra)).ok_or_else(|| limit("memory"))?;
        }
        Ok(())
    };
    if let Some(loc) = &d.loc {
        add(loc)?;
    }
    for related in &d.related {
        add(&related.loc)?;
    }
    match &d.context {
        Some(
            Context::ModuleLoad(frames) | Context::EntryCall(frames) | Context::Generation(frames),
        ) => {
            for loc in frames.iter().filter_map(|f| f.loc.as_ref()) {
                add(loc)?;
            }
        }
        Some(Context::Placement { path, .. }) => {
            for step in path {
                add(&step.loc)?;
            }
        }
        _ => {}
    }
    Ok(padding)
}

pub(super) fn effects(
    run: &mut Run<'_>,
    build: &mut Build<'_>,
    tech: &V,
    roots: &mut BTreeMap<u32, u32>,
) -> Result<Hash> {
    let mut events = vec![];
    // §19.4 excludes print diagnostics. Only normative warnings have
    // generation owners and a stable dynamic order across cache policies.
    charge_n(&mut run.budget, run.warnings.len(), 512)?;
    events.try_reserve(run.warnings.len()).map_err(|_| limit("memory"))?;
    let trace = build.trace;
    for (i, d) in run.warnings.iter().enumerate() {
        run.budget.step()?;
        let owner = trace.warning_owners.get(&i).and_then(|id| build.calls.cold.get(id));
        // Account for the diagnostic payload and its escaping before rendering.
        let padding = root_padding(d)?;
        let mut size = Count(padding);
        size.write_fmt(format_args!("{d:?}")).map_err(|_| limit("memory"))?;
        run.budget.reserve(size.0.checked_mul(3).ok_or_else(|| limit("memory"))?)?;
        let encoded = laylark_diag::render::to_json(d, &Logical);
        run.budget.reserve(
            (encoded.len() as u64)
                .checked_add(padding)
                .and_then(|n| n.checked_mul(8))
                .ok_or_else(|| limit("memory"))?,
        )?;
        let mut diagnostic = sidecar::Json::parse(&encoded)?;
        logical_roots(&mut diagnostic, roots)?;
        let diagnostic = diagnostic.encode()?;
        events.push(obj([("cold", owner.map_or(V::Null, int)), ("diagnostic", text(diagnostic))]));
    }
    charge(&mut run.budget, tech)?;
    let mut bindings = vec![];
    for (&id, g) in &trace.calls {
        if g.marks.slots.is_empty() {
            continue;
        }
        let mut slots = vec![];
        charge_n(&mut run.budget, g.marks.slots.len(), 512)?;
        slots.try_reserve_exact(g.marks.slots.len()).map_err(|_| limit("memory"))?;
        slots.resize(g.marks.slots.len(), V::Null);
        for (&raw, &slot) in &g.marks.slots {
            let child = trace.occurrence(id, raw);
            let cell = trace.recorded_cell(child)?;
            let (node, cold) = build.producer(child, cell)?;
            *slots.get_mut(slot as usize).ok_or_else(corrupt)? =
                obj([("node", int(node)), ("cold", cold.map_or(V::Null, int))]);
        }
        bindings.try_reserve(1).map_err(|_| limit("memory"))?;
        bindings.push(obj([
            ("cold", int(build.calls.cold.get(&id).ok_or_else(corrupt)?)),
            ("slots", arr(slots)),
        ]));
    }
    let snapshots = copy_rows(&mut run.budget, &trace.snapshots)?;
    let payload = obj([
        ("version", int(1)),
        ("events", arr(events)),
        ("bindings", arr(bindings)),
        ("technology", tech.clone()),
        ("netlists", snapshots),
    ]);
    store(&mut build.pack, &mut run.budget, payload)
}

// Use the same BFS order as the snapshotter. A ref indexes a previously
// visited object, not a flattened position. Containers carry their own tag.
pub(super) fn frozen(
    run: &mut Run<'_>,
    args: &[(String, Id)],
    slots: Option<&BTreeMap<u64, u32>>,
    display: Option<&V>,
) -> Result<Vec<u8>> {
    let mut queue = std::collections::VecDeque::new();
    let budget = &mut run.budget;
    charge_n(budget, args.len(), 128)?;
    for (name, _) in args {
        charge_n(budget, name.len(), 1)?;
    }
    queue.try_reserve(args.len()).map_err(|_| limit("memory"))?;
    queue.extend(args.iter().map(|(_, id)| *id));
    let mut seen = BTreeMap::new();
    let mut graph = vec![];
    let objects = &run.objects;
    while let Some(i) = queue.pop_front() {
        budget.step()?;
        budget.reserve(512)?;
        graph.try_reserve(1).map_err(|_| limit("memory"))?;
        if let Some(&ordinal) = seen.get(&i) {
            graph.push(obj([("ref", int(ordinal))]));
            continue;
        }
        seen.insert(i, seen.len() as u64);
        let o = objects.get(i).ok_or_else(corrupt)?;
        let value = match &o.data {
            Data::Pair(v) => {
                charge_n(budget, 2, 8)?;
                queue.try_reserve(2).map_err(|_| limit("memory"))?;
                queue.extend(v);
                int(2)
            }
            Data::List(v) | Data::Set(v) | Data::Tuple(v) => {
                charge_n(budget, v.len(), 8)?;
                queue.try_reserve(v.len()).map_err(|_| limit("memory"))?;
                queue.extend(v);
                int(v.len())
            }
            Data::Dict(v) => {
                charge_n(budget, v.len(), 16)?;
                queue
                    .try_reserve(v.len().checked_mul(2).ok_or_else(|| limit("memory"))?)
                    .map_err(|_| limit("memory"))?;
                for &(k, x) in v {
                    queue.extend([k, x])
                }
                int(v.len())
            }
            Data::Int(n) | Data::Num(n) => {
                budget.reserve(n.bit_size().checked_mul(4).ok_or_else(|| limit("memory"))?)?;
                V::from(n)
            }
            Data::Str(s) => {
                charge_n(budget, s.len(), 1)?;
                text(s)
            }
            Data::Bytes(v) => {
                charge_n(budget, v.len(), 2)?;
                V::logical_bytes(v)
            }
            Data::Bool(v) => V::Bool(*v),
            Data::Class(c) => {
                charge_n(budget, c.name.len(), 1)?;
                if let Some(path) = c.loc.path() {
                    charge_n(budget, path.rel().len(), 1)?;
                }
                obj([("class", text(&c.name)), ("site", loc(&c.loc))])
            }
            Data::Range(r) => {
                for n in [&r.start, &r.stop, &r.step] {
                    budget.reserve(n.bit_size().checked_mul(4).ok_or_else(|| limit("memory"))?)?;
                }
                arr([&r.start, &r.stop, &r.step].map(V::from))
            }
            Data::Domain(d) => match d.as_ref() {
                Domain::Structure(cell, producer) => {
                    if let Some(slots) = slots {
                        obj([("slot", int(slots.get(producer).ok_or_else(corrupt)?))])
                    } else {
                        obj([
                            ("name", V::logical_bytes(cell.name_bytes())),
                            ("segment", text(hex(&cell.segment().hash().0)?)),
                        ])
                    }
                }
                Domain::Layer(l) => layer(l),
                Domain::Net(view) => view.recipe(budget)?,
                Domain::Map(map) => {
                    charge_n(budget, map.len(), 256)?;
                    arr(map.iter().map(|(&(n, d), target)| {
                        arr([int(n), int(d), target.as_ref().map_or(V::Null, layer)])
                    }))
                }
                Domain::Shape(shape) => text(encode(budget, format_args!("{shape:?}"))?),
                Domain::Pin(pin) => text(encode(budget, format_args!("{pin:?}"))?),
                _ if slots.is_none() => text(d.kind()),
                _ => return Err(corrupt()),
            },
            _ => V::Null,
        };
        let tag = o.tag.as_ref().map_or(V::Null, |ty| {
            text(Engine::type_spelling(ty, &|id| match objects.get(id).map(|o| &o.data) {
                Some(Data::Class(c)) => {
                    format!("{}@{}", c.name, c.program.path().rel())
                }
                _ => String::new(),
            }))
        });
        graph.push(obj([("type", text(o.data.kind())), ("tag", tag), ("value", value)]));
    }
    if let Some(v) = display {
        charge(budget, v)?;
    }
    let value = obj([
        ("version", int(1)),
        ("formals", arr(args.iter().map(|(name, _)| text(name)))),
        ("slots", arr(graph)),
        ("display", display.cloned().unwrap_or(V::Null)),
    ]);
    Ok(encode(budget, format_args!("{value:?}\n"))?.into_bytes())
}
