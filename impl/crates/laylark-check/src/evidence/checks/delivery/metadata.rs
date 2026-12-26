use super::*;
pub(super) struct Record<'a> {
    pub at: usize,
    pub raw: &'a Value,
    pub owner: &'a Value,
    pub seq: u64,
    pub id: String,
    pub path: Value,
    pub tuple: Value,
    pub params: Value,
}
pub(super) type Location<'a> = (&'a str, &'a str, u64, u64);
pub(super) fn loc(v: &Value) -> Result<Location<'_>> {
    Ok((
        string(field(v, "root")?)?,
        string(field(v, "file")?)?,
        unsigned(field(v, "line")?)?,
        unsigned(field(v, "col")?)?,
    ))
}
pub(super) fn location(v: &Value) -> Result<Value> {
    let (root, f, l, k) = loc(v)?;
    list([vstr(root)?, vstr(f)?, exact(l), exact(k)])
}
pub(super) fn path(c: &mut GeomContext, ctx: Context<'_>, mut at: usize) -> Result<(Value, Value)> {
    let mut rows = Vec::new();
    let mut tuples = Vec::new();
    while let Some(parent) = ctx.scene.occurrences[at].parent {
        c.work(1)?;
        let occ = &ctx.scene.occurrences[at];
        let p = index(parent)?;
        let placement = ctx.cell(p).children[ctx.trace.entries[at].ordinal].placement;
        let site = field(placement, "loc")?;
        let (root, f, l, k) =
            if matches!(site, Value::Null) { ("", "<external>", 0, 0) } else { loc(site)? };
        let (x, y) = occ.element.unwrap_or_default();
        let mut row = object([
            ("loc", copy_value(c, site)?),
            ("place_seq", int(occ.placement)),
            ("element", list([int(x), int(y)])?),
        ])?;
        c.work(checked(root.len() as u64, f.len() as u64)?)?;
        let mut tuple = vec_for(8)?;
        tuple.extend([vstr(root)?, vstr(f)?, int(l), int(k), int(occ.placement), int(x), int(y)]);
        if let Some(n) = occ.flatten_copy {
            set(&mut row, "flatten_copy", int(n))?;
            tuple.push(int(n))
        }
        push(&mut rows, row)?;
        push(&mut tuples, Value::Array(tuple))?;
        at = p;
    }
    rows.reverse();
    tuples.reverse();
    Ok((Value::Array(rows), Value::Array(tuples)))
}
pub(super) fn structural_path(c: &mut GeomContext, tuple: &Value) -> Result<Value> {
    let mut out = copy_value(c, tuple)?;
    if let Value::Array(ref mut steps) = out {
        for step in steps {
            if let Value::Array(items) = step {
                for item in items.iter_mut().skip(2) {
                    *item = exact(unsigned(item)?)
                }
            }
        }
    }
    Ok(out)
}
fn rename(c: &mut GeomContext, ctx: Context<'_>, x: &mut Value) -> Result<()> {
    if let Value::String(s) = x {
        *s = ctx.rename(c, ctx.at, s)?
    }
    Ok(())
}
fn transform(c: &mut GeomContext, ctx: Context<'_>, v: &mut Value) -> Result<()> {
    let mut todo = Vec::new();
    push(&mut todo, v)?;
    while let Some(v) = todo.pop() {
        c.work(1)?;
        let Value::Object(o) = v else { continue };
        if let Some(r) = o.get_mut("region") {
            let a = ctx.local(c, ctx.at, r)?;
            *r = units::contours(c, &a, false)?;
        }
        let Some(tree) = o.get_mut("selection") else { continue };
        let start = match optional(tree, "op") {
            Some("net" | "self_nets" | "self_pins") => Some(0),
            Some("self_devices") => Some(1),
            _ => None,
        };
        let Some(Value::Array(args)) = map(tree)?.get_mut("args") else {
            return Err(Invalid("selection"));
        };
        for (i, x) in args.iter_mut().enumerate() {
            if start.is_some_and(|j| i == j || j == 1 && i > 1) {
                rename(c, ctx, x)?
            }
            push(&mut todo, x)?;
        }
    }
    Ok(())
}
fn canonical_dicts(c: &mut GeomContext, v: &mut Value) -> Result<()> {
    let mut stack = Vec::new();
    push(&mut stack, v)?;
    while let Some(v) = stack.pop() {
        c.work(1)?;
        match v {
            Value::Array(a) => {
                for item in a {
                    push(&mut stack, item)?
                }
            }
            Value::Object(o) => {
                if let Some(Value::Array(a)) = o.get_mut("entries") {
                    sort_work(c, a.len())?;
                    let mut entries = vec_for(a.len())?;
                    for item in a.drain(..) {
                        let [k, _] = arr(&item)? else { return Err(Invalid("dictionary")) };
                        entries.push((json(c, k)?, item))
                    }
                    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                    for (_, item) in entries {
                        a.push(item)
                    }
                }
                for item in o.values_mut() {
                    push(&mut stack, item)?
                }
            }
            _ => {}
        }
    }
    Ok(())
}
fn effective(c: &mut GeomContext, ctx: Context<'_>, raw: &Value, waiver: bool) -> Result<Value> {
    let mut p = match present(raw.get("params")) {
        Some(v) => copy_value(c, v)?,
        None => Value::Object(Object::new()),
    };
    let opaque = ctx.entry().passthrough;
    if opaque && waiver {
        return Ok(p);
    }
    if opaque {
        map(&mut p)?.retain(|k, v| {
            !matches!(k.as_str(), "region" | "window" | "axis") && v.get("selection").is_none()
        })
    }
    for (k, v) in map(&mut p)? {
        match k.as_str() {
            "actual" | "expected" => canonical_dicts(c, v)?,
            "window" | "region" if !matches!(v, Value::Null) => {
                let r = ctx.local(c, ctx.at, v)?;
                *v = units::contours(c, &r, false)?;
            }
            "axis" => {
                let [axis, t] = arr(v)? else { return Err(Invalid("axis")) };
                let t = number(t)?;
                let pt = |z| {
                    ctx.entry().effect.point(&if axis.as_str() == Some("x") {
                        Point::new(t.clone(), z)
                    } else {
                        Point::new(z, t.clone())
                    })
                };
                let (a, b) = (pt(0)?, pt(1)?);
                *v = if a.x == b.x {
                    list([vstr("x")?, Value::from(&a.x)])?
                } else {
                    list([vstr("y")?, Value::from(&a.y)])?
                }
            }
            "nets" if v.as_array().is_some() => {
                if let Value::Array(a) = v {
                    for n in a {
                        rename(c, ctx, n)?
                    }
                }
            }
            _ if v.get("selection").is_some() => transform(c, ctx, v)?,
            "target" | "net" | "pin" | "nets" => rename(c, ctx, v)?,
            _ => {}
        }
    }
    Ok(p)
}
impl<'a> Record<'a> {
    pub(super) fn new(
        c: &mut GeomContext,
        ctx: Context<'a>,
        raw: &'a Value,
        waiver: bool,
    ) -> Result<Self> {
        let row = ctx.cells[ctx.entry().cell].row;
        let seq = unsigned(field(raw, if waiver { "waiver_seq" } else { "exec_seq" })?)?;
        let (path, tuple) = path(c, ctx, ctx.at)?;
        let inputs = list([
            copy_value(c, field(row, "gen_id")?)?,
            copy_value(c, field(raw, "loc")?)?,
            int(seq),
            copy_value(c, &tuple)?,
        ])?;
        let id = identity(c, if waiver { "waiver" } else { "assertion" }, &inputs)?;
        Ok(Self {
            at: ctx.at,
            raw,
            owner: field(row, "cell_source")?,
            id,
            seq,
            path,
            tuple,
            params: effective(c, ctx, raw, waiver)?,
        })
    }
}
