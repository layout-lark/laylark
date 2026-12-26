//! Iterative row-major expansion. No path cloning on descent and no recursive drop.
use super::*;
use std::fmt::Write;

pub(super) struct Frame<'a> {
    pub(super) cell: usize,
    pub(super) effect: Effect,
    pub(super) id: u64,
    pub(super) incoming: Option<&'a Child<'a>>,
    pub(super) ordinal: usize,
    pub(super) element: Option<(u64, u64)>,
    next: usize,
    copy: u64,
    pub(super) opaque: Option<u64>,
}
pub(super) fn lookup<'a>(
    c: &mut GeomContext,
    p: &'a Value,
    element: Option<(u64, u64)>,
    name: &str,
) -> Result<Option<&'a str>> {
    let corr = present(p.get("correspondence")).unwrap_or(p);
    if let Some((x, y)) = element {
        if let Some(maps) = corr.get("element_netmaps") {
            for m in arr(maps)? {
                c.work(1)?;
                let [i, j] = arr(field(m, "index")?)? else { return Err(Invalid("array netmap")) };
                if (unsigned(i)?, unsigned(j)?) == (x, y)
                    && let Some(n) = field(m, "netmap")?.get(name)
                {
                    return string(n).map(Some);
                }
            }
        }
        if let Some(bindings) = p.get("aref").and_then(|a| a.get("element_bindings")) {
            for b in arr(bindings)? {
                c.work(1)?;
                if (unsigned(field(b, "col")?)?, unsigned(field(b, "row")?)?) == (x, y)
                    && let Some(n) = b.get("netmap").and_then(|m| m.get(name))
                {
                    return string(n).map(Some);
                }
            }
        }
    }
    if let Some(n) = corr.get("netmap").and_then(|m| m.get(name)) {
        return string(n).map(Some);
    }
    if let Some(m) = corr.get("implied_netmap").and_then(Value::as_object) {
        let fold = corr.get("inst").and_then(|i| i.get("dialect")).and_then(Value::as_str)
            == Some("spice");
        // I-11 uses whole-string Unicode lowercasing, including final sigma.
        // Explicit maps above always use exact spelling.
        c.work(name.len() as u64)?;
        let lowered = fold.then(|| name.to_lowercase());
        for (key, v) in m {
            c.work(1)?;
            c.work(key.len() as u64)?;
            if key == name || lowered.as_ref().is_some_and(|n| *n == key.to_lowercase()) {
                return string(v).map(Some);
            }
        }
    }
    Ok(None)
}
// Reserve the numeric suffix as well. Escaping the escape byte in valid
// names keeps a literal "\xE9" distinct from the byte 0xe9.
pub(super) fn append_escaped_name(out: &mut String, bytes: &[u8]) -> Result<()> {
    let size = bytes
        .len()
        .checked_mul(4)
        .and_then(|n| n.checked_add(72))
        .ok_or(Error::limit("limit:path"))?;
    out.try_reserve(size).map_err(|_| Error::limit("limit:path"))?;
    if let Ok(s) = std::str::from_utf8(bytes) {
        for ch in s.chars() {
            if matches!(ch, '\\' | '#' | '/') {
                out.push('\\')
            }
            out.push(ch)
        }
    } else {
        for b in bytes {
            write!(out, "\\x{b:02X}").map_err(|_| Error::limit("limit:path"))?
        }
    }
    Ok(())
}

pub(super) fn segment_name(c: &mut GeomContext, out: &mut String, bytes: &[u8]) -> Result<()> {
    let size = bytes
        .len()
        .checked_mul(4)
        .and_then(|n| n.checked_add(72))
        .ok_or(Error::limit("limit:path"))?;
    c.work(size as u64)?;
    append_escaped_name(out, bytes)
}
fn generation(c: &mut GeomContext, cell: &Cell<'_>) -> Result<String> {
    let id = string(field(cell.row, "gen_id")?)?;
    c.work(id.len() as u64)?;
    text(id)
}
// Escape separators only in user-provided components. A literal name
// cannot impersonate the scoped name of an unrelated child.
pub(super) fn literal(c: &mut GeomContext, out: &mut String, name: &str) -> Result<()> {
    let size = name.len().checked_mul(2).ok_or(Error::limit("limit:path"))?;
    c.work(size as u64)?;
    out.try_reserve(size).map_err(|_| Error::limit("limit:path"))?;
    for ch in name.chars() {
        if matches!(ch, '#' | '\\') {
            out.push('\\')
        }
        out.push(ch)
    }
    Ok(())
}
pub(super) fn resolve(
    c: &mut GeomContext,
    cells: &[Cell<'_>],
    depth: usize,
    step: impl Fn(usize) -> (usize, usize, Option<(u64, u64)>),
    name: &str,
) -> Result<String> {
    let mut name = name;
    let mut out = String::new();
    for i in (1..depth).rev() {
        c.work(1)?;
        let (_, ordinal, element) = step(i);
        let child = &cells[step(i - 1).0].children[ordinal];
        if let Some(n) = lookup(c, child.placement, element, name)? {
            name = n;
            continue;
        }
        for k in 1..=i {
            let (cell, ordinal, element) = step(k);
            let row = cells[cell].row;
            let b = bytes(row.get("logical_name").unwrap_or(field(row, "final_strname")?))?;
            segment_name(c, &mut out, &b)?;
            write!(&mut out, "#{ordinal}").map_err(|_| Error::limit("limit:path"))?;
            if let Some((x, y)) = element {
                write!(&mut out, "[{x},{y}]").map_err(|_| Error::limit("limit:path"))?
            }
            out.push('/');
        }
        break;
    }
    literal(c, &mut out, name)?;
    Ok(out)
}
// A hidden descendant contributes its projected envelope to the same
// opaque ancestor as a visible descendant. Otherwise the gap between
// their two boxes would spuriously become known empty at a depth cut.
pub(super) fn add_area(
    c: &mut GeomContext,
    s: &mut Scene,
    layer: Layer,
    mut geometry: Region,
    opaque: Option<u64>,
    possible: bool,
) -> Result<()> {
    let source = if let Some(id) = opaque {
        // One outward envelope per layer at the first opaque ancestor.
        let key = id.checked_mul(2).ok_or(Error::limit("limit:sources"))?;
        let Some(mut b) = geometry.bbox(c)? else { return Ok(()) };
        for prior in s.areas.iter_mut().rev() {
            c.work(1)?;
            if prior.source != Some(key) {
                break;
            }
            if prior.layer == layer {
                if let Some(old) = prior.geometry.bbox(c)? {
                    b = graph::hull(c, &old, &b)?
                }
                prior.geometry = Region::from_box(c, b)?;
                return Ok(());
            }
        }
        geometry = Region::from_box(c, b)?;
        Some(key)
    } else if possible {
        Some(
            (s.areas.len() as u64)
                .checked_mul(2)
                .and_then(|v| v.checked_add(1))
                .ok_or(Error::limit("limit:sources"))?,
        )
    } else {
        None
    };
    push(&mut s.areas, Area { layer, geometry, source })
}
fn emit(
    c: &mut GeomContext,
    cells: &[Cell<'_>],
    stack: &[Frame<'_>],
    s: &mut Scene,
    dbu: &Num,
    uncertain: &mut bool,
    trace: Option<&mut checks::Trace>,
) -> Result<()> {
    let f = stack.last().ok_or(Invalid("empty stack"))?;
    let cell = &cells[f.cell];
    let xf = &f.effect;
    let visible =
        if let Some(trace) = trace { trace.enter(c, s, cells, f, dbu, uncertain)? } else { true };
    if visible {
        for a in cell.areas() {
            c.work(1)?;
            let geometry = xf.region(c, &a.geometry, dbu, uncertain)?;
            add_area(c, s, a.layer.clone(), geometry, f.opaque, a.source.is_some())?;
        }
        for layer in cell.unknown() {
            c.work(1)?;
            let source = u64::MAX
                .checked_sub(s.unknown.len() as u64)
                .ok_or(Error::limit("limit:sources"))?;
            push(&mut s.unknown, Unknown { layer: layer.clone(), source })?;
        }
    }
    for d in &cell.decls {
        let site = match &d.site {
            Site::Point(p) if f.opaque.is_none() => Site::Point(xf.point(p)?),
            Site::Point(p) => Site::PossiblePoint(xf.rounded(c, p, dbu, uncertain)?),
            Site::Area(a) if f.opaque.is_none() => Site::Area(xf.region(c, a, dbu, uncertain)?),
            Site::Area(a) => {
                let r = xf.region(c, a, dbu, uncertain)?;
                let b = r.bbox(c)?.ok_or(Invalid("empty area"))?;
                Site::PossibleArea(Region::from_box(c, b)?)
            }
            _ => return Err(Invalid("declaration site")),
        };
        let name = resolve(
            c,
            cells,
            stack.len(),
            |i| {
                let a = &stack[i];
                (a.cell, a.ordinal, a.element)
            },
            &d.name,
        )?;
        push(
            &mut s.declarations,
            Declaration {
                layer: d.layer.clone(),
                name,
                kind: d.kind,
                site,
                occurrence: f.id,
                sequence: d.sequence,
            },
        )?;
    }
    Ok(())
}
pub(super) fn flatten(
    c: &mut GeomContext,
    cells: &[Cell<'_>],
    (root, logical_root_id): (usize, &str),
    dbu: &Num,
    limit: u64,
    uncertain: &mut bool,
    mut trace: Option<&mut checks::Trace>,
) -> Result<Scene> {
    let cell = &cells[root];
    let b = if let Some(v) = cell.row.get("bounds") {
        bounds(c, v)?
    } else if let Some(v) = present(cell.row.get("declared_bbox")) {
        bounds(c, v)?
    } else {
        Bounds::Unknown
    };
    let mut s = Scene::new(b);
    let mut stack = Vec::new();
    if limit == 0 {
        return Err(Error::limit_exceeded("limit:occurrences", 1, 0));
    }
    c.work(logical_root_id.len() as u64)?;
    push(
        &mut s.occurrences,
        Occurrence {
            logical_root_id: Some(text(logical_root_id)?),
            generation: generation(c, cell)?,
            parent: None,
            placement: 0,
            flatten_copy: None,
            element: None,
        },
    )?;
    push(
        &mut stack,
        Frame {
            cell: root,
            effect: Effect::identity(),
            id: 0,
            opaque: None,
            incoming: None,
            ordinal: 0,
            element: None,
            next: 0,
            copy: 0,
        },
    )?;
    emit(c, cells, &stack, &mut s, dbu, uncertain, trace.as_deref_mut())?;
    while let Some(parent) = stack.last_mut() {
        c.work(1)?;
        let Some(child) = cells[parent.cell].children.get(parent.next) else {
            stack.pop();
            continue;
        };
        if let Some(t) = trace.as_deref_mut() {
            t.current_cell = Some(child.target);
        }
        let (cols, rows) = child.record.array.unwrap_or((1, 1));
        let count = cols.checked_mul(rows).ok_or(Error::limit("limit:occurrences"))?;
        let id = s.occurrences.len() as u64;
        if id >= limit || count - parent.copy > limit - id {
            let requested = u128::from(id) + u128::from(count - parent.copy);
            return Err(Error::limit_exceeded("limit:occurrences", requested, limit));
        }
        let (x, y) = (parent.copy % cols, parent.copy / cols);
        let element = child.record.array.map(|_| (x, y));
        let effect = parent.effect.child(c, child.record, x, y)?;
        let opaque = parent.opaque.or_else(|| (!effect.exact()).then_some(id));
        let ordinal = parent.next;
        parent.copy += 1;
        if parent.copy == count {
            parent.next += 1;
            parent.copy = 0
        }
        let generation = generation(c, &cells[child.target])?;
        push(
            &mut s.occurrences,
            Occurrence {
                logical_root_id: None,
                generation,
                parent: Some(parent.id),
                placement: unsigned(field(child.placement, "place_seq")?)?,
                flatten_copy: present(child.placement.get("flatten_copy"))
                    .map(unsigned)
                    .transpose()?,
                element,
            },
        )?;
        push(
            &mut stack,
            Frame {
                cell: child.target,
                effect,
                opaque,
                id,
                incoming: Some(child),
                ordinal,
                element,
                next: 0,
                copy: 0,
            },
        )?;
        emit(c, cells, &stack, &mut s, dbu, uncertain, trace.as_deref_mut())?;
    }
    Ok(s)
}
