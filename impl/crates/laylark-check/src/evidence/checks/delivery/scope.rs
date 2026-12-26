//! Diagnostic source and uncertainty extent in the checking top.
use super::*;
use selection::Key;
use sources::Origin;
pub(super) fn netlist_abort(
    c: &mut GeomContext,
    r: &Record<'_>,
    top: &Value,
    d: &Diagnostic,
) -> Result<Value> {
    use laylark_diag::{Loc, render};
    let get = |key| {
        d.extra.iter().find_map(|(k, v)| match v {
            laylark_diag::Value::Str(s) if k == key => Some(s.as_str()),
            _ => None,
        })
    };
    let loc = field(r.raw, "loc")?;
    let mut doc = object([
        ("code", vstr(d.code.as_str())?),
        ("kind", vstr(d.kind.as_str())?),
        ("loc", copy_value(c, loc)?),
        ("laylark_loc", copy_value(c, loc)?),
        ("message", Value::String(render::to_text(d, &render::PlainSources))),
        (
            "execution_context",
            object([
                ("kind", vstr("placement")?),
                ("logical_root_id", copy_value(c, field(top, "logical_root_id")?)?),
                ("placement_path", copy_value(c, &r.path)?),
            ])?,
        ),
    ])?;
    if let Some(Loc::Text(site)) = &d.loc {
        set(
            &mut doc,
            "extra",
            object([
                ("root_index", int(u64::from(site.root().0))),
                ("file", vstr(site.path.rel())?),
                ("line", int(u64::from(site.start.line))),
                ("col", int(u64::from(site.start.col))),
            ])?,
        )?;
    }
    if let Some(path) = get("check_instance").or_else(|| get("instance")) {
        set(&mut doc, "instance", vstr(path)?)?;
    }
    if let Some(param) = get("check_parameter").or_else(|| get("parameter")) {
        set(&mut doc, "param", vstr(param)?)?;
    }
    Ok(doc)
}
pub(super) fn abort(
    c: &mut GeomContext,
    ctx: Context<'_>,
    r: &Record<'_>,
    top: &Value,
) -> Result<Value> {
    let p = field(r.raw, "params")?;
    let v = present(p.get("pins")).or_else(|| p.get("target")).ok_or(Invalid("pin selection"))?;
    let mut names = Vec::new();
    for (key, must, _) in ctx.select(c, v)?.objects()?.items {
        c.work(1)?;
        if let Key::Pin(i) = key
            && must
        {
            let s = &ctx.scene.declarations[i].name;
            c.work(s.len() as u64)?;
            push(&mut names, s)?
        }
    }
    sort_work(c, names.len())?;
    names.sort_unstable();
    names.dedup();
    let mut msg = text("assert_connected requires one effective net, got ")?;
    for (i, n) in names.iter().enumerate() {
        append(&mut msg, format_args!("{}{n}", if i == 0 { "" } else { ", " }))?
    }
    let mut label = String::new();
    walk::segment_name(c, &mut label, &bytes(field(top, "final_strname")?)?)?;
    append(&mut msg, format_args!(" (check top {label}, path ["))?;
    for (i, step) in arr(&r.path)?.iter().enumerate() {
        let (root, f, l, k) = metadata::loc(field(step, "loc")?)?;
        let seq = unsigned(field(step, "place_seq")?)?;
        let [x, y] = arr(field(step, "element")?)? else { return Err(Invalid("element")) };
        append(
            &mut msg,
            format_args!(
                "{}{{'loc': {{'root': '{root}', 'file': '{f}', 'line': {l}, 'col': {k}}}, 'place_seq': {seq}, 'element': [{}, {}]",
                if i == 0 { "" } else { ", " },
                unsigned(x)?,
                unsigned(y)?
            ),
        )?;
        if let Some(n) = step.get("flatten_copy") {
            append(&mut msg, format_args!(", 'flatten_copy': {}", unsigned(n)?))?
        }
        append(&mut msg, format_args!("}}"))?;
    }
    append(&mut msg, format_args!("])"))?;
    object([
        ("code", vstr("E16-2")?),
        ("message", Value::String(msg)),
        ("loc", copy_value(c, field(r.raw, "loc")?)?),
    ])
}
fn upper_origin(
    c: &mut GeomContext,
    ctx: Context<'_>,
    mut at: usize,
    hidden: bool,
) -> Result<usize> {
    while let Some(parent) = ctx.scene.occurrences[at].parent {
        c.work(1)?;
        let p = index(parent)?;
        if !(if hidden { ctx.trace.entries[p].hidden } else { ctx.trace.entries[p].opaque }) {
            break;
        }
        at = p;
    }
    Ok(at)
}
fn layer_id(l: &Layer) -> Result<Value> {
    list([Value::Integer(l.0.to_string()), int(u64::from(l.1))])
}
fn source(
    c: &mut GeomContext,
    ctx: Context<'_>,
    at: usize,
    l: Option<&Layer>,
    b: Option<&Box2>,
    slot: Option<Slot>,
) -> Result<Value> {
    let e = &ctx.trace.entries[at];
    let path = metadata::path(c, ctx, at)?.0;
    let null = Value::Null;
    let mut loc = arr(&path)?.last().and_then(|s| s.get("loc")).unwrap_or(&null);
    let layer = l.map(layer_id).transpose()?.unwrap_or(Value::Null);
    let bbox = b.map(units::bbox).transpose()?.unwrap_or(Value::Null);
    let mut kind = "rot";
    if !e.opaque
        && !e.hidden
        && let Some(slot) = slot
    {
        let record = ctx.cell(at).opaque_site(c, slot)?;
        if let Some(x) = present(record.get("loc")) {
            loc = x
        }
        kind = if b.is_none() {
            "undef"
        } else if optional(record, "kind") != Some("path") {
            "selfint"
        } else if record.get("pathtype").and_then(Value::as_u64) == Some(1) {
            "p2"
        } else {
            "p6"
        };
    }
    object([
        ("kind", vstr(kind)?),
        ("loc", copy_value(c, loc)?),
        ("path", path),
        ("layer", layer),
        ("bbox", bbox),
        ("unbounded", Value::Bool(b.is_none())),
        ("minimum_box_proven", Value::Bool(true)),
    ])
}
fn ring_source(c: &mut GeomContext, sources: &[Origin], id: Origin) -> Result<bool> {
    c.work(1 + u64::from(u64::BITS - (sources.len() as u64).leading_zeros()))?;
    Ok(sources.binary_search(&id).is_ok())
}

struct Dependencies {
    layers: Vec<Layer>,
    own: Vec<Layer>,
    declarations: [bool; 3],
}
impl Dependencies {
    fn relevant(&self, l: &Layer, local: bool) -> bool {
        (self.layers.is_empty() && self.own.is_empty())
            || self.layers.binary_search(l).is_ok()
            || (local && self.own.binary_search(l).is_ok())
    }
}
fn dependencies(
    c: &mut GeomContext,
    ctx: Context<'_>,
    r: &Record<'_>,
    cls: &str,
) -> Result<Dependencies> {
    let mut deps = [false; 3];
    let mut layers = Vec::new();
    let mut own = Vec::new();
    let electrical = matches!(cls, "connected" | "isolated");
    let mut graph = electrical;
    if graph {
        deps[1..].fill(true)
    }
    let mut todo = Vec::new();
    for (k, v) in r.params.as_object().ok_or(Invalid("params"))? {
        c.work(1)?;
        if k == "layer" || v.get("layer").is_some() {
            push(&mut layers, layer(v)?)?
        }
        if v.get("selection").is_some() {
            push(&mut todo, v)?
        }
    }
    while let Some(tree) = todo.pop() {
        c.work(1)?;
        let s = field(tree, "selection")?;
        let args = arr(field(s, "args")?)?;
        match optional(s, "op") {
            Some("self_devices" | "devices_in") => deps[0] = true,
            Some("self_pins" | "pins_in") => deps[2] = true,
            Some("net" | "self_nets") => {
                graph = true;
                deps[1..].fill(true)
            }
            Some(op @ ("own" | "self" | "final")) => {
                let l = layer(args.first().ok_or(Invalid("layer"))?)?;
                push(if op == "own" { &mut own } else { &mut layers }, l)?
            }
            _ => {}
        }
        for arg in args {
            if arg.get("selection").is_some() {
                c.work(1)?;
                push(&mut todo, arg)?
            }
        }
    }
    if graph {
        for n in &ctx.rules.nodes {
            c.work(1)?;
            if let rules::Node::Raw(l) = n {
                push(&mut layers, l.clone())?
            }
        }
    }
    selection::sort_unique(c, &mut layers)?;
    selection::sort_unique(c, &mut own)?;
    Ok(Dependencies { layers, own, declarations: deps })
}
// A truncated array is one interface. Project its extremal copies rather
// than reporting whichever element happened to touch the checking window.
fn interfaces(
    c: &mut GeomContext,
    ctx: Context<'_>,
    layers: &[Layer],
    deps: [bool; 3],
) -> Result<Vec<Value>> {
    let mut sources = Vec::new();
    for (id, e) in ctx.trace.entries.iter().enumerate() {
        c.work(1)?;
        let occ = &ctx.scene.occurrences[id];
        if !e.boundary || occ.element.is_some_and(|xy| xy != (0, 0)) {
            continue;
        }
        let parent = index(occ.parent.ok_or(Invalid("placement"))?)?;
        let ch = &ctx.cell(parent).children[e.ordinal];
        let mut decls = Vec::new();
        for (k, key, name) in
            [(0, "devices", "devices"), (1, "net_declarations", "nets"), (2, "pins", "pins")]
        {
            if !deps[k] {
                continue;
            }
            for n in id..e.end {
                c.work(1)?;
                if !arr(field(ctx.cell(n).row, key)?)?.is_empty() {
                    push(&mut decls, vstr(name)?)?;
                    break;
                }
            }
        }
        let decls = Value::Array(decls);
        let mut found = false;
        for l in layers.iter().map(Some).chain(std::iter::once(None)) {
            c.work(1)?;
            let mut bbox = None;
            if let Some(l) = l {
                let env = &ctx.cell(id).env;
                c.work(env.len() as u64)?;
                let Some((_, b)) = env.iter().find(|(k, b)| k == l && !matches!(b, Bounds::Empty))
                else {
                    continue;
                };
                found = true;
                if let Bounds::Known(b) = b
                    && ch.record.flags & 6 == 0
                {
                    let (w, h) = ch.record.array.unwrap_or((1, 1));
                    let a = Region::from_box(c, b.clone())?;
                    for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                        let xf = ctx.trace.entries[parent].effect.child(c, ch.record, x, y)?;
                        if let Some(b) = xf.region(c, &a, ctx.dbu, &mut false)?.bbox(c)? {
                            bbox = Some(if let Some(old) = bbox {
                                graph::hull(c, &old, &b)?
                            } else {
                                b
                            })
                        }
                    }
                }
            } else if found || arr(&decls)?.is_empty() {
                continue;
            }
            let path = metadata::path(c, ctx, id)?.0;
            let loc = field(arr(&path)?.last().ok_or(Invalid("path"))?, "loc")?;
            let mut src = object([
                ("kind", vstr("child_interface")?),
                ("loc", copy_value(c, loc)?),
                ("path", path),
                ("gen_id", vstr(&occ.generation)?),
                ("layer", l.map(layer_id).transpose()?.unwrap_or(Value::Null)),
                ("bbox", bbox.as_ref().map(units::bbox).transpose()?.unwrap_or(Value::Null)),
                ("declarations", copy_value(c, &decls)?),
            ])?;
            if let Some((w, h)) = ch.record.array {
                set(&mut src, "array", object([("cols", int(w)), ("rows", int(h))])?)?
            }
            push(&mut sources, src)?
        }
    }
    Ok(sources)
}
fn region_of(c: &mut GeomContext, r: Option<&Region>) -> Result<Value> {
    match r {
        Some(a) => units::contours(c, a, false),
        None => Ok(Value::Null),
    }
}
pub(super) fn unchecked(
    c: &mut GeomContext,
    ctx: Context<'_>,
    r: &Record<'_>,
    result: Option<&Instance>,
) -> Result<(Value, Option<Region>)> {
    let mut extent = None;
    let cls = string(field(r.raw, "cls")?)?;
    if result.is_some_and(|i| i.unchecked.is_none()) {
        return Ok((Value::Null, None));
    }
    if cls == "keepout" {
        extent = Some(ctx.local(c, r.at, field(field(r.raw, "params")?, "region")?)?);
    }
    let Some(i) = result else {
        let src = object([
            ("kind", vstr("skipped_assertion")?),
            ("loc", copy_value(c, field(r.raw, "loc")?)?),
            ("path", copy_value(c, &r.path)?),
            ("cls", vstr(cls)?),
            ("name", copy_value(c, field(r.raw, "name")?)?),
        ])?;
        return Ok((
            object([
                ("reason", vstr("skipped child assertion")?),
                ("sources", list([src])?),
                ("region", Value::Null),
            ])?,
            extent,
        ));
    };
    let mut sources = Vec::new();
    let mut notes = Vec::new();
    let mut unbounded = false;
    let mut excluded = Region::default();
    let mut geometric = None;
    let mut reason = i.unchecked.ok_or(Invalid("unchecked"))?;
    if ctx.entry().passthrough {
        let mut at = ctx.at;
        while let Some(p) = ctx.scene.occurrences[at].parent {
            c.work(1)?;
            if !ctx.trace.entries[index(p)?].passthrough {
                break;
            }
            at = index(p)?;
        }
        let path = metadata::path(c, ctx, at)?.0;
        let loc = field(arr(&path)?.last().ok_or(Invalid("path"))?, "loc")?;
        push(
            &mut sources,
            object([("kind", vstr("passthrough")?), ("loc", copy_value(c, loc)?), ("path", path)])?,
        )?;
        reason = "path contains a pass-through placement";
    } else if cls == "param_match" {
        if reason == "missing device parameter" {
            let key = string(field(&r.params, "param_name")?)?;
            let dev = string(field(&r.params, "device_name")?)?;
            let mut s = String::new();
            append(
                &mut s,
                format_args!("{key}: device '{dev}' has no captured parameter '{key}'"),
            )?;
            push(&mut notes, Value::String(s))?;
            reason = "some parameters could not be checked";
        }
    } else if ctx.net.missing_rules
        && matches!(cls, "connected" | "isolated")
        && reason != "selected pins are uncertain"
    {
        reason = "no connectivity rules are available";
        extent = Some(Region::default());
    } else {
        let electrical = matches!(cls, "connected" | "isolated");
        let mut area = Region::default();
        // Hidden device projections need not have any raw layer source.
        // Keep their extent unknown so a waiver cannot dismiss them as empty.
        let mut hidden = i.details.hidden_dependency;
        if i.details.missing_ring_rules {
            c.work(1)?;
            push(&mut notes, vstr("no connectivity rules are available")?)?;
        }
        let mut device = false;
        let params = field(r.raw, "params")?;
        let tree = match cls {
            "count" => Some(field(params, "selection")?),
            "inside_ring" => Some(field(params, "devices")?),
            "symmetric" if i.details.affected.as_ref().is_some_and(upper::Upper::infinite) => {
                // A projected device without a representative area supplies
                // the same missing-geometry detail as a direct selection.
                params
                    .get("target")
                    .and_then(|v| v.get("selection"))
                    .filter(|s| optional(s, "op") == Some("region_of"))
                    .and_then(|s| s.get("args")?.as_array()?.first())
                    .filter(|v| {
                        v.get("selection").and_then(|s| optional(s, "kind")) == Some("device")
                    })
            }
            _ => None,
        };
        if let Some(tree) = tree {
            let selection = ctx.select(c, tree)?;
            if let selection::Selection::Geometry(g) = selection {
                hidden |= g.hidden;
                geometric = Some(g.hi.difference(c, upper::Upper::Finite(g.lo))?);
            } else if let selection::Selection::Objects(o) = selection {
                hidden |= o.hidden;
                for (k, must, _) in o.items {
                    c.work(1)?;
                    if let Key::Pin(j) = k
                        && !must
                    {
                        let d = &ctx.scene.declarations[j];
                        let at = index(d.occurrence)?;
                        if ctx.trace.entries[at].hidden {
                            hidden = true;
                            continue;
                        }
                        if let Site::PossiblePoint(b) = &d.site {
                            let id = upper_origin(c, ctx, at, false)?;
                            push(&mut sources, source(c, ctx, id, Some(&d.layer), Some(b), None)?)?;
                            if !b.is_degenerate() {
                                let r = Region::from_box(c, b.clone())?;
                                area = area.union(c, &r)?
                            }
                            let pin = ctx.cell(at).sites[j - ctx.trace.entries[at].decl];
                            let mut note = String::new();
                            append(
                                &mut note,
                                format_args!(
                                    "pin '{}' has no exact geometry",
                                    optional(pin, "pin_name").unwrap_or(&d.name)
                                ),
                            )?;
                            push(&mut notes, Value::String(note))?;
                        }
                    }
                    if let Key::Device(at, j) = k {
                        device = true;
                        let h = ctx.trace.entries[at].hidden;
                        let id = upper_origin(c, ctx, at, h)?;
                        if h {
                            hidden = true;
                            continue;
                        }
                        let site = ctx.device_site(c, at, j)?;
                        if let Site::Area(a) = &site {
                            // Uncertain selection does not imply uncertain geometry.
                            if !must && cls == "count" {
                                area = area.union(c, a)?;
                            }
                            continue;
                        }
                        if let Site::PossibleArea(a) = site {
                            area = area.union(c, &a)?;
                            let b = a.bbox(c)?;
                            push(&mut sources, source(c, ctx, id, None, b.as_ref(), None)?)?;
                        }
                        let dev = arr(field(ctx.cell(at).row, "devices")?)?
                            .get(j)
                            .ok_or(Invalid("device"))?;
                        let name = string(field(dev, "name")?)?;
                        c.work(name.len() as u64 + 1)?;
                        let mut s = String::new();
                        append(
                            &mut s,
                            format_args!(
                                "device '{}' has no {}",
                                name,
                                if cls != "inside_ring" {
                                    "exact geometry"
                                } else {
                                    "usable representative region"
                                }
                            ),
                        )?;
                        push(&mut notes, Value::String(s))?;
                    }
                }
            }
        }
        // Reuse the same layer set for geometry and child-interface
        // attribution. An absent layer summary cannot prove independence.
        let deps = dependencies(c, ctx, r, cls)?;
        let window = i.details.source_window.as_ref();
        // Geometry computes an affected set only after every operand has
        // passed its hidden-input guard. That result already accounts for
        // each leaf's scope and window and the composed selection. A layer
        // match alone cannot reintroduce a clipped finite envelope. Unknown
        // bounds still take the conservative path below.
        let screened = i.details.affected.is_some() && !deps.layers.is_empty();
        for (j, e) in ctx.trace.entries.iter().enumerate() {
            c.work(1)?;
            if device && deps.layers.is_empty() && deps.own.is_empty() {
                break;
            }
            let next = ctx.trace.entries.get(j + 1);
            if e.hidden && hidden {
                continue;
            }
            for (slot, a) in ctx.scene.areas
                [e.start..next.map_or(ctx.scene.areas.len(), |s| s.start)]
                .iter()
                .enumerate()
            {
                c.work(1)?;
                let Some(src) = a.source else { continue };
                if cls == "keepout"
                    && match optional(&r.params, "scope") {
                        Some("self") => !ctx.inside(j),
                        Some("own") => j != ctx.at,
                        Some("outside") => ctx.inside(j),
                        _ => false,
                    }
                {
                    continue;
                }
                if (e.hidden && screened) || !deps.relevant(&a.layer, j == ctx.at) {
                    continue;
                }
                let id = if src % 2 == 0 { index(src / 2)? } else { j };
                if cls == "inside_ring" {
                    let record = e.start.checked_add(slot).ok_or(Invalid("source area"))?;
                    if !ring_source(c, &i.details.ring_sources, Origin::Area(record))? {
                        continue;
                    }
                }
                if let Some(w) = window
                    && !measures::closed(c, &a.geometry, w)?
                {
                    let mut contributes = false;
                    if !i.details.marks.is_empty() {
                        let zone = a.geometry.grow(c, &number(field(&r.params, "d")?)?, None)?;
                        for mark in &i.details.marks {
                            c.work(1)?;
                            if measures::meets(c, mark, &zone)? {
                                contributes = true;
                                break;
                            }
                        }
                    }
                    if !contributes {
                        continue;
                    }
                }
                let mut affected = a.geometry.clone();
                if let Some(w) = &extent {
                    affected = affected.intersection(c, w)?
                }
                if cls != "inside_ring" {
                    let raw = ctx.raw(
                        c,
                        &a.layer,
                        if cls == "keepout" {
                            string(field(&r.params, "scope")?)?
                        } else if j == ctx.at && deps.own.binary_search(&a.layer).is_ok() {
                            "own"
                        } else {
                            "final"
                        },
                    )?;
                    affected = affected.difference(c, &raw.lo)?;
                }
                if affected.is_empty(c)? {
                    continue;
                }
                if i.details.affected.is_none()
                    && (cls != "count" || !matches!(i.selected, Selected::Interval(..)))
                {
                    area = area.union(c, &affected)?;
                }
                hidden |= ctx.trace.entries[id].hidden;
                let b = a.geometry.bbox(c)?;
                push(
                    &mut sources,
                    source(c, ctx, id, Some(&a.layer), b.as_ref(), Some(Slot::Area(slot)))?,
                )?;
            }
            for (slot, u) in ctx.scene.unknown
                [e.unknown..next.map_or(ctx.scene.unknown.len(), |s| s.unknown)]
                .iter()
                .enumerate()
            {
                c.work(1)?;
                if !deps.relevant(&u.layer, j == ctx.at) {
                    continue;
                }
                if cls == "inside_ring" {
                    let record = e.unknown.checked_add(slot).ok_or(Invalid("source record"))?;
                    if !ring_source(c, &i.details.ring_sources, Origin::Unknown(record))? {
                        continue;
                    }
                }
                unbounded = true;
                hidden |= e.hidden;
                push(
                    &mut sources,
                    source(c, ctx, j, Some(&u.layer), None, Some(Slot::Unknown(slot)))?,
                )?;
            }
            if electrical {
                for d in &ctx.scene.declarations
                    [e.decl..next.map_or(ctx.scene.declarations.len(), |s| s.decl)]
                {
                    c.work(1)?;
                    if let Site::PossiblePoint(b) = &d.site {
                        let id = upper_origin(c, ctx, j, false)?;
                        push(&mut sources, source(c, ctx, id, Some(&d.layer), Some(b), None)?)?;
                    }
                }
            }
        }
        if hidden {
            reason = "child interface does not prove the required dependency";
            sources = interfaces(c, ctx, &deps.layers, deps.declarations)?;
            notes.clear();
            unbounded = false;
        } else if let Some(affected) = &i.details.affected {
            if cls == "keepout" {
                reason = "opaque content may affect the violation geometry"
            }
            if cls == "inside_ring" {
                reason = "device selection or ring coverage is uncertain"
            }
            match affected {
                upper::Upper::Finite(r) => {
                    unbounded = false;
                    extent = if i.details.extent_unknown && r.is_empty(c)? {
                        None
                    } else {
                        Some(r.clone())
                    };
                }
                upper::Upper::AllExcept(r) => {
                    extent = None;
                    unbounded = true;
                    excluded = r.clone();
                }
            }
        } else if reason != "selected pins are uncertain" {
            reason = match cls {
                "connected" => "a target declaration or component touches uncertainty",
                "isolated" => "target connectivity may change in the optimistic graph",
                "count" if matches!(i.selected, Selected::Interval(..)) => {
                    "the object selection depends on uncertain geometry"
                }
                "count" => "the geometry component count is undetermined",
                "inside_ring" => "device selection or ring coverage is uncertain",
                _ => reason,
            };
            if cls == "count" && !device && matches!(i.selected, Selected::Interval(..)) {
                unbounded = false
            }
            if let Some(delta) = geometric {
                match delta {
                    upper::Upper::Finite(r) => {
                        unbounded = false;
                        area = r
                    }
                    upper::Upper::AllExcept(r) => {
                        unbounded = true;
                        excluded = r
                    }
                }
            }
            if !unbounded {
                extent = Some(area)
            }
        }
    }
    let mut scope = object([
        ("reason", vstr(reason)?),
        (
            "region",
            if reason == "child interface does not prove the required dependency" {
                Value::Null
            } else {
                region_of(c, extent.as_ref())?
            },
        ),
        ("sources", Value::Array(sources)),
    ])?;
    if unbounded && extent.is_none() && reason != "selected pins are uncertain" {
        set(&mut scope, "unbounded", Value::Bool(true))?;
        set(&mut scope, "excluded", units::contours(c, &excluded, false)?)?
    }
    if i.details.extent_unknown {
        set(&mut scope, "extent_unknown", Value::Bool(true))?;
    }
    if !i.details.marks.is_empty() {
        let mut lines = Vec::new();
        let mut points = Vec::new();
        for m in &i.details.marks {
            c.work(1)?;
            match m {
                Mark::Point(p) => push(&mut points, units::point(p)?)?,
                Mark::Segment(p, q) => {
                    push(&mut lines, list([units::point(p)?, units::point(q)?])?)?
                }
                _ => return Err(Invalid("uncertain witness")),
            }
        }
        set(
            &mut scope,
            "marks",
            object([("segments", Value::Array(lines)), ("points", Value::Array(points))])?,
        )?;
    }
    if !notes.is_empty() {
        let mut seen = std::collections::BTreeSet::new();
        let mut distinct = Vec::new();
        sort_work(c, notes.len())?;
        for v in notes {
            let name = string(&v)?;
            c.work(name.len() as u64)?;
            if seen.insert(text(name)?) {
                push(&mut distinct, v)?
            }
        }
        set(
            &mut scope,
            if matches!(cls, "inside_ring" | "symmetric") { "details" } else { "notes" },
            Value::Array(distinct),
        )?
    }
    Ok((scope, extent))
}
