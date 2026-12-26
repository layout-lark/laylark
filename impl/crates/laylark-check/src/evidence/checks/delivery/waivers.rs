//! Independent per-waiver quotas over the full placement subtree.
use super::*;
mod identifiers;
type Hit = (usize, usize);
pub(super) struct Audit {
    doc: Value,
    hits: Vec<Hit>,
    selected: Vec<Hit>,
}
pub(super) type Owner<'a> = [&'a str; 3];
pub(super) fn owner(o: &Value) -> Result<Owner<'_>> {
    Ok([string(field(o, "root")?)?, string(field(o, "file")?)?, string(field(o, "cell")?)?])
}
fn owner_value(c: &mut GeomContext, [root, file, cell]: Owner<'_>) -> Result<Value> {
    for s in [root, file, cell] {
        c.work(checked(1, s.len() as u64)?)?;
    }
    object([("root", vstr(root)?), ("file", vstr(file)?), ("cell", vstr(cell)?)])
}
fn matches(c: &mut GeomContext, w: &Record<'_>, a: &Record<'_>) -> Result<bool> {
    if let Some(t) = optional(w.raw, "target") {
        let Some(name) = optional(a.raw, "name") else { return Ok(false) };
        let source = owner(a.owner)?;
        // Registration has already applied the lexical mount and any
        // load override, including a possibly different defining class.
        if let Some(resolved) = present(w.raw.get("resolved_target")) {
            return Ok(
                source == owner(resolved)? && optional(resolved, "assert_name") == Some(name)
            );
        }
        let Some((qualifier, target)) = t.rsplit_once(':') else {
            return Ok(w.at == a.at && t == name);
        };
        if target != name {
            return Ok(false);
        }
        let [root, file, cell] = source;
        let Some((prefix, definition)) = qualifier.split_once(':') else {
            return Ok(qualifier == cell);
        };
        return Ok(definition == cell
            && match prefix.split_once('/') {
                None => prefix == root,
                Some((r, f)) => r == root && f == file,
            });
    }
    if w.raw.get("cls") != a.raw.get("cls") {
        return Ok(false);
    }
    for (k, v) in w.params.as_object().ok_or(Invalid("filters"))? {
        c.work(1)?;
        let Some(other) = a.params.get(k) else {
            if field(a.raw, "params")?.get(k).is_some() {
                continue;
            }
            return Ok(false);
        };
        if other.get("selection").is_some() || !parameters::equal(c, v, other)? {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(super) type Target = (u64, Option<(u64, u64)>);
pub(super) fn validate(
    c: &mut GeomContext,
    ctx: Context<'_>,
    w: &Value,
    root: &str,
) -> Result<Option<Target>> {
    match validate_scope(c, ctx, w) {
        Err(Invalid(_)) => Err(ctx.located(
            c,
            root,
            w,
            Box::new(Diagnostic::error(
                laylark_diag::codes::E16_4,
                "invalid waiver scope, filter, reason or quota",
            )),
        )?),
        other => other,
    }
}
fn identifier(s: &str) -> bool {
    // The table begins at U+0000. Python permits combining marks
    // in continuations but excludes some alphanumeric characters.
    let class = |c: char| {
        let runs = identifiers::RUNS;
        let end = runs.partition_point(|entry| entry >> 2 <= u32::from(c));
        runs[..end].last().map_or(0, |entry| entry & 3)
    };
    let mut chars = s.chars();
    chars.next().is_some_and(|c| class(c) == 2) && chars.all(|c| class(c) != 0)
}
fn definition(cell: &str) -> bool {
    cell.split_once('.').map_or_else(|| identifier(cell), |(a, b)| identifier(a) && identifier(b))
}

// Registration may redirect a slot's module and defining symbol. The
// assertion name and any method suffix always survive that resolution.
pub(in crate::evidence::checks) fn verify_resolutions(evidence: &CheckEvidence) -> Result<()> {
    let bad = Invalid("inconsistent resolved waiver target");
    for generation in arr(evidence.fields().get("generations").ok_or(Invalid("generations"))?)? {
        for w in arr(field(generation, "waivers")?)? {
            let Some(resolved) = present(w.get("resolved_target")) else { continue };
            let target = string(field(w, "target")?)?;
            let Some((qualifier, name)) = target.rsplit_once(':') else { return Err(bad) };
            let Some((prefix, cell)) = qualifier.rsplit_once(':') else { return Err(bad) };
            let [root, file, dest] = owner(resolved)?;
            if optional(resolved, "assert_name") != Some(name) || !definition(dest) {
                return Err(bad);
            }
            if let Some(path) = prefix.strip_prefix("./") {
                if root != string(field(field(w, "loc")?, "root")?)?
                    || dest != cell
                    || !canonical_file(path, file)
                {
                    return Err(bad);
                }
            } else if !prefix.starts_with('@')
                || cell.split_once('.').map(|x| x.1) != dest.split_once('.').map(|x| x.1)
            {
                return Err(bad);
            }
        }
    }
    Ok(())
}
fn canonical_file(raw: &str, file: &str) -> bool {
    // Form 3 is relative to the mount root. The caller's root identity
    // is checked separately. Resolve only the lexical file component.
    use laylark_diag::{RootId, VPath};
    VPath::root_dir(RootId(0)).resolve(raw).is_ok_and(|path| path.rel() == file)
}

fn valid_target(target: &str) -> bool {
    let (owner, name) = match target.rsplit_once(':') {
        None => (None, target),
        Some((owner, n)) => (Some(owner), n),
    };
    if name.is_empty() || name.chars().any(|c| c.is_whitespace() || matches!(c, ':' | '/' | '@')) {
        return false;
    }
    let Some(owner) = owner else { return true };
    let (prefix, cell) = match owner.rsplit_once(':') {
        Some((prefix, cell)) => (Some(prefix), cell),
        None => (None, owner),
    };
    if !definition(cell) {
        return false;
    }
    let Some(prefix) = prefix else { return true };
    let id = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    };
    let Some((root, file)) = prefix.split_once('/') else { return id(prefix) };
    (root == "." || id(root.strip_prefix('@').unwrap_or(root)))
        && file.ends_with(".lyk")
        && !file.contains([':', '\\', '\0'])
        && file.split('/').all(|p| match p {
            "" | ".git" => false,
            "." => root == "." || root.starts_with('@'),
            ".." => root == ".",
            _ => true,
        })
}
fn validate_scope(c: &mut GeomContext, ctx: Context<'_>, w: &Value) -> Result<Option<Target>> {
    let bad = || Invalid("invalid waiver");
    if let Some(t) = optional(w, "target") {
        c.work(t.len() as u64)?;
        if !valid_target(t) {
            return Err(bad());
        }
    }
    if optional(w, "reason").is_none_or(str::is_empty)
        || ["target", "path", "region"].iter().all(|k| present(w.get(k)).is_none())
    {
        return Err(bad());
    }
    if let Some(filters) = w.get("params").and_then(Value::as_object) {
        for (key, value) in filters {
            c.work(1)?;
            match key.as_str() {
                "device_name" | "param_name" if value.as_str().is_none_or(str::is_empty) => {
                    return Err(bad());
                }
                "target" if value.as_str() == Some("") => return Err(bad()),
                "scope"
                    if !matches!(value.as_str(), Some("own" | "self" | "global" | "outside")) =>
                {
                    return Err(bad());
                }
                "actual" | "expected" => {
                    let mut todo = Vec::new();
                    push(&mut todo, value)?;
                    while let Some(v) = todo.pop() {
                        c.work(1)?;
                        match v {
                            Value::Array(a) => {
                                c.work(a.len() as u64)?;
                                for x in a {
                                    push(&mut todo, x)?
                                }
                            }
                            Value::Object(o) if !o.contains_key("num") => {
                                let x =
                                    o.get("entries").or_else(|| o.get("list")).ok_or_else(bad)?;
                                push(&mut todo, x)?
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(v) = present(w.get("region"))
        && region(c, v)?.is_empty(c)?
    {
        return Err(bad());
    }
    if let Some(v) = present(w.get("max_hits"))
        && !matches!(v,Value::Integer(n) if !n.starts_with('-'))
    {
        return Err(bad());
    }
    let Some(path) = present(w.get("path")) else { return Ok(None) };
    let [seq, element] = arr(path)? else { return Err(bad()) };
    let seq = unsigned(seq)?;
    let el = if matches!(element, Value::Null) {
        None
    } else {
        let [x, y] = arr(element)? else { return Err(bad()) };
        Some((unsigned(x)?, unsigned(y)?))
    };
    for ch in &ctx.cell(ctx.at).children {
        c.work(1)?;
        if unsigned(field(ch.placement, "place_seq")?)? == seq
            && el.is_none_or(|(x, y)| {
                ch.record.array.is_some_and(|(cols, rows)| x < cols && y < rows)
            })
        {
            return Ok(Some((seq, el)));
        }
    }
    Err(bad())
}
fn in_path(
    c: &mut GeomContext,
    w: &Record<'_>,
    a: &Record<'_>,
    target: Option<Target>,
) -> Result<bool> {
    let Some((seq, element)) = target else { return Ok(true) };
    let Some(step) = arr(&a.path)?.get(arr(&w.path)?.len()) else { return Ok(false) };
    c.work(1)?;
    if unsigned(field(step, "place_seq")?)? != seq {
        return Ok(false);
    }
    let Some((x, y)) = element else { return Ok(true) };
    let [col, row] = arr(field(step, "element")?)? else { return Err(Invalid("element")) };
    Ok(unsigned(col)? == x && unsigned(row)? == y)
}
fn possible(c: &mut GeomContext, a: &Item<'_>, window: Option<&Region>) -> Result<bool> {
    if matches!(a.scope, Value::Null) || a.result.as_ref().is_some_and(|i| i.details.stable_short) {
        return Ok(false);
    }
    let cls = optional(a.r.raw, "cls");
    // A positionless competitor may precede a positional expectation even
    // when its uncertain point sites have an empty area projection.
    if matches!(cls, Some("count" | "param_match")) {
        return Ok(window.is_none());
    }
    if matches!(cls, Some("connected" | "isolated")) {
        return Ok(true);
    }
    if let Some(i) = &a.result {
        if i.details.extent_unknown {
            return Ok(true);
        }
        if let Some(w) = window {
            for mark in &i.details.marks {
                c.work(1)?;
                let hit = match mark {
                    Mark::Point(p) => units::Shape::Dot(p.clone()).hit(c, w)?,
                    Mark::Segment(p, q) => units::Shape::Line(p.clone(), q.clone()).hit(c, w)?,
                    _ => return Err(Invalid("uncertain witness")),
                };
                if hit {
                    return Ok(true);
                }
            }
        }
    }
    if let Some(area) = &a.extent {
        if cls == Some("keepout") && area.is_empty(c)? {
            return Ok(false);
        }
        if let Some(w) = window {
            return units::contact(c, area, w);
        }
    }
    Ok(true)
}
fn capacity(c: &mut GeomContext, a: &Item<'_>, hit: &Item<'_>, unit: &Unit, k: u64) -> Result<u64> {
    let cls = optional(a.r.raw, "cls");
    if cls == Some("keepout")
        && let (Some(r), Some(b)) = (&a.extent, &unit.bounds)
        && r.bbox(c)?.is_some_and(|a| a.lower_left() > b.lower_left())
    {
        return Ok(0);
    }
    if matches!(cls, Some("count" | "param_match")) {
        if unit.bounds.is_some() {
            return Ok(0);
        }
        let mut site = |r: &Record<'_>| -> Result<Vec<Token>> {
            let tuple = metadata::structural_path(c, &r.tuple)?;
            order(c, &list([tuple, metadata::location(field(r.raw, "loc")?)?, exact(r.seq)])?)
        };
        if site(&a.r)? > site(&hit.r)? {
            return Ok(0);
        }
        if cls == Some("count") {
            return Ok(1);
        }
        if a.r.params.get("actual").is_some() || optional(&a.r.params, "param_name").is_some() {
            return Ok(1 + u64::from(present(a.r.params.get("expect")).is_some()));
        }
    }
    Ok(k)
}
pub(super) fn audit(
    c: &mut GeomContext,
    ctx: Context<'_>,
    w: Record<'_>,
    items: &mut [Item<'_>],
    target: Option<Target>,
) -> Result<Audit> {
    let window = present(w.raw.get("region")).map(|r| ctx.local(c, w.at, r)).transpose()?;
    let max = present(w.raw.get("max_hits"));
    let k = max.and_then(Value::as_u64).unwrap_or(u64::MAX);
    let name = optional(w.raw, "target");
    let named = name.is_some();
    // Only forms 2 and 5 omit a module while naming a definition.
    let shorthand = name.is_some_and(|s| s.contains(':') && !s.contains('/'));
    let mut owners = Vec::new();
    let mut matched = false;
    let mut scoped = false;
    let mut any = false;
    let mut hits = Vec::new();
    let mut rivals = Vec::new();
    if !ctx.entry().passthrough {
        for (i, a) in items.iter().enumerate() {
            c.work(1)?;
            if !ctx.inside(a.r.at) || !matches(c, &w, &a.r)? {
                continue;
            }
            matched = true;
            if shorthand {
                push(&mut owners, owner(a.r.owner)?)?
            }
            if !in_path(c, &w, &a.r, target)? {
                continue;
            }
            scoped = true;
            any |= !a.units.is_empty();
            for (j, u) in a.units.iter().enumerate() {
                c.work(1)?;
                if let Some(r) = &window
                    && !u.shape.hit(c, r)?
                {
                    continue;
                }
                push(&mut hits, (i, j))?;
            }
            if k > 0 && possible(c, a, window.as_ref())? {
                push(&mut rivals, i)?
            }
        }
    }
    sort_work(c, owners.len())?;
    owners.sort_unstable();
    owners.dedup();
    let mut conflicts = Vec::new();
    if owners.len() > 1 {
        hits.clear();
        rivals.clear();
        for o in owners {
            push(&mut conflicts, owner_value(c, o)?)?
        }
    }
    sort_work(c, hits.len())?;
    hits.sort_unstable_by(|&(i, j), &(s, t)| items[i].units[j].key.cmp(&items[s].units[t].key));
    let mut selected = Vec::new();
    for (rank, &(i, j)) in hits.iter().enumerate() {
        c.work(1)?;
        if rank as u64 >= k {
            break;
        }
        let mut remaining = k - checked(rank as u64, 1)?;
        let mut contested = false;
        if max.is_some() {
            for &other in &rivals {
                c.work(1)?;
                let cost = capacity(c, &items[other], &items[i], &items[i].units[j], k)?;
                if cost > remaining {
                    contested = true;
                    break;
                }
                remaining -= cost;
            }
        }
        let u = &mut items[i].units[j];
        if contested {
            c.work(rivals.len() as u64)?;
            for &r in &rivals {
                push(&mut u.pending, r)?
            }
        } else {
            c.work(w.id.len() as u64)?;
            push(&mut u.by, text(&w.id)?)?;
            push(&mut selected, (i, j))?;
        }
    }
    let unused = selected.is_empty() && rivals.is_empty();
    let why = if !unused {
        Value::Null
    } else {
        vstr(if ctx.entry().passthrough {
            "waiver path contains a pass-through placement"
        } else if !conflicts.is_empty() {
            "ambiguous target; use a fully qualified name"
        } else if k == 0 {
            "max_hits is zero"
        } else if !matched {
            "no assertion matches the target in this subtree"
        } else if !scoped {
            "the placement scope contains no matching assertion"
        } else if any {
            "no confirmed violation meets the waiver region"
        } else {
            "matching assertions have no confirmed violations"
        })?
    };
    let path = if let Some((s, e)) = target {
        list([
            exact(s),
            match e {
                Some((x, y)) => list([exact(x), exact(y)])?,
                None => Value::Null,
            },
        ])?
    } else {
        Value::Null
    };
    let scope = object([
        (
            "region",
            match &window {
                Some(r) => units::contours(c, r, false)?,
                None => Value::Null,
            },
        ),
        ("path", path),
        ("unrestricted_scope", Value::Bool(named && window.is_none() && target.is_none())),
    ])?;
    let source = copy_value(c, w.owner)?;
    let mut doc = object([
        ("waiver_id", Value::String(w.id)),
        ("path", w.path),
        ("cell_source", source),
        ("params", w.params),
        ("scope", scope),
        ("hit_count", int(hits.len() as u64)),
        ("suppressed_count", int(selected.len() as u64)),
        ("overflow_count", int((hits.len() as u64).saturating_sub(k))),
        ("unused", Value::Bool(unused)),
        ("unused_reason", why),
        ("conflicting_sources", Value::Array(conflicts)),
    ])?;
    for key in ["loc", "target", "resolved_target", "cls", "reason", "max_hits"] {
        set(&mut doc, key, copy_value(c, field(w.raw, key)?)?)?
    }
    Ok(Audit { doc, hits, selected })
}
impl Audit {
    pub(super) fn finish(mut self, c: &mut GeomContext, items: &[Item<'_>]) -> Result<Value> {
        let mut refs = Vec::new();
        let mut suppressed = Vec::new();
        for (i, j) in self.hits {
            let item = &items[i];
            c.work(item.r.id.len() as u64)?;
            push(
                &mut refs,
                object([
                    ("instance_id", vstr(&item.r.id)?),
                    ("unit_id", copy_value(c, field(&item.units[j].doc, "unit_id")?)?),
                ])?,
            )?;
        }
        for (i, j) in self.selected {
            let item = &items[i];
            let mut doc = copy_value(c, &item.units[j].doc)?;
            set(&mut doc, "instance_id", vstr(&item.r.id)?)?;
            push(&mut suppressed, doc)?;
        }
        set(&mut self.doc, "hit_units", Value::Array(refs))?;
        set(&mut self.doc, "suppressed_geometry", Value::Array(suppressed))?;
        Ok(self.doc)
    }
}

#[test]
fn target_forms_are_disjoint_and_reject_obsolete_qualifiers() {
    for name in [
        "w",
        "CORE:w",
        "./core.lyk:CORE:w",
        "@pdk/t.lyk:Def.Method:w",
        "a-b:CORE:w",
        "a_b/stages/core.lyk:CORE:w",
    ] {
        assert!(valid_target(name), "{name}");
    }
    for name in [
        "@pdk:w",
        "lib@1::CORE:w",
        "lib::CORE:w",
        "lib/a.lyk::CORE:w",
        "-lib:CORE:w",
        "lib/:CORE:w",
        "@/a.lyk:CORE:w",
        "@pdk/../a.lyk:CORE:w",
        "./.git/a.lyk:CORE:w",
        "lib//file.lyk:CORE:w",
        "lib/file:CORE:w",
        "a:b:c:d",
        "@pdk/a.lyk:D.M.X:w",
    ] {
        assert!(!valid_target(name), "{name}");
    }
}
