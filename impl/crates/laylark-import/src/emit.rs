use super::*;
use laylark_syntax::{
    BuildArgument::{self as Arg, Named as Kw, Positional as Pos},
    BuildExpr as Expr, BuildStmt, Decorator, DecoratorKind, FragmentBuilder as Ast, LoadItem,
};

pub(super) fn call(a: &mut Ast, name: &str, args: &[Arg<'_>]) -> Result<Expr> {
    let callee = a.name(name)?;
    Ok(a.call(callee, args)?)
}
fn assign(a: &mut Ast, name: &str, value: Expr) -> Result<BuildStmt> {
    let name = a.name(name)?;
    Ok(a.assign(a.target(name)?, value)?)
}
fn load(m: &mut ModuleBuilder, path: &str, symbol: &str) -> Result {
    m.load(path, &[LoadItem { symbol, alias: None }])?;
    Ok(())
}
pub(super) fn tech(mut m: ModuleBuilder, p: &Plan<'_>) -> Result<ModuleBuilder> {
    let a = m.syntax();
    let dbu = a.num(&p.dbu)?;
    let body = [assign(a, "dbu", dbu)?, assign(a, "grid", dbu)?];
    let base = a.name("BaseTech")?;
    let class = a.class("RawTech", &[base], &body)?;
    m.push(class)?;
    Ok(m)
}
pub(super) fn layers(mut m: ModuleBuilder, p: &Plan<'_>, o: &Options<'_>) -> Result<ModuleBuilder> {
    let mut map = Vec::new();
    for (&(l, d), name) in &p.layers {
        if o.bound((l, d)) {
            continue;
        }
        let a = m.syntax();
        let pair = [a.int(&Num::from(i64::from(l)))?, a.int(&Num::from(i64::from(d)))?];
        let value = call(a, "layer", &[Pos(pair[0]), Pos(pair[1])])?;
        let stmt = assign(a, name, value)?;
        if p.summary.referenced > 0 && o.technology.is_none() {
            push(&mut map, (a.tuple(&pair)?, a.name(name)?))?;
        }
        m.push(stmt)?;
    }
    if p.summary.referenced > 0 && o.technology.is_none() {
        let a = m.syntax();
        let dict = a.dict(&map)?;
        let value = call(a, "layer_map", &[Pos(dict)])?;
        let stmt = assign(a, "RAW", value)?;
        m.push(stmt)?;
    }
    Ok(m)
}

fn children(
    m: &mut ModuleBuilder,
    p: &Plan<'_>,
    ids: impl Iterator<Item = usize>,
    o: &Options<'_>,
    root: bool,
) -> Result<Vec<BuildStmt>> {
    let mut raw = false;
    let mut body = Vec::new();
    for i in ids {
        let child = &p.cells[i];
        let value = if child.reason.is_some() {
            if !raw && o.technology.is_none() && !p.layers.is_empty() {
                load(m, "./layers.lyk", "RAW")?;
                raw = true;
            }
            let a = m.syntax();
            let mut args = vec![Pos(a.string(o.source_path)?), Kw("md5", a.string(&p.md5)?)];
            if !p.layers.is_empty() {
                let layers = if o.technology.is_some() {
                    let tech = call(a, "tech", &[])?;
                    a.attribute(tech, "layer_map")?
                } else {
                    a.name("RAW")?
                };
                push(&mut args, Kw("layers", layers))?;
            }
            if let Ok(name) = std::str::from_utf8(child.name) {
                push(&mut args, Kw("root", a.string(name)?))?;
            }
            call(a, "gds_file", &args)?
        } else {
            let symbol = format!("Cell_{i}");
            load(m, &format!("./cell_{i}.lyk"), &symbol)?;
            call(m.syntax(), &symbol, &[])?
        };
        let a = m.syntax();
        let stmt = if root {
            let placed = call(a, "place", &[Pos(value)])?;
            a.expression_statement(placed)?
        } else {
            assign(a, &format!("child_{i}"), value)?
        };
        push(&mut body, stmt)?;
    }
    Ok(body)
}

pub(super) fn entry(mut m: ModuleBuilder, p: &Plan<'_>, o: &Options<'_>) -> Result<ModuleBuilder> {
    if let (Some(t), Some(path)) = (o.technology, &p.technology_path) {
        m.load(path, &[LoadItem { symbol: t.implementation, alias: Some("ImportImpl") }])?;
    } else {
        load(&mut m, "./tech.lyk", "RawTech")?;
    }
    let roots = p.cells.iter().enumerate().filter_map(|(i, c)| c.root.then_some(i));
    let body = children(&mut m, p, roots, o, true)?;
    let a = m.syntax();
    let mut entries = Vec::new();
    for &(k, b) in &p.headers {
        let (key, value) = match k {
            K::Header | K::Generations => (
                if k == K::Header { "version" } else { "generations" },
                a.int(&Num::from(i64::from(short(b)?)))?,
            ),
            K::AttributeTable => ("attrtable", a.bytes(logical(b))?),
            K::ReferenceLibraries | K::Fonts => {
                let mut items = Vec::new();
                for slot in b.chunks_exact(44) {
                    let n = slot.iter().rposition(|&c| c != 0).map_or(0, |i| i.saturating_add(1));
                    push(&mut items, a.bytes(&slot[..n])?)?;
                }
                (if k == K::Fonts { "fonts" } else { "reflibs" }, a.tuple(&items)?)
            }
            _ => continue,
        };
        push(&mut entries, (a.string(key)?, value))?;
    }
    let tech = a.name(if o.technology.is_some() { "ImportImpl" } else { "RawTech" })?;
    let args = [
        Kw("libname", a.bytes(p.lib)?),
        Kw("tech", tech),
        Kw("dbu", a.attribute(tech, "dbu")?),
        Kw("grid", a.attribute(tech, "grid")?),
        Kw("units", a.bytes(&p.units)?),
        Kw("gds_header", a.dict(&entries)?),
    ];
    let stmt = a.define(
        "main",
        &[],
        Some(Decorator { kind: DecoratorKind::Entry, arguments: &args }),
        &body,
    )?;
    m.push(stmt)?;
    Ok(m)
}

pub(super) fn cell(
    mut m: ModuleBuilder,
    p: &Plan<'_>,
    c: &Cell<'_>,
    i: usize,
    input: &[u8],
    o: &Options<'_>,
) -> Result<ModuleBuilder> {
    if let (Some(t), Some(path)) = (o.technology, &p.technology_path) {
        m.load(path, &[LoadItem { symbol: t.interface, alias: Some("ImportInterface") }])?;
    }
    let mut used = BTreeSet::new();
    let mut body = children(&mut m, p, c.children.iter().map(|n| p.ids[n]), o, false)?;
    let a = m.syntax();
    let mut reader = laylark_gds::reader::RawReader::new(Input::Slice(input), c.range, o.read);
    let mut element = element::Element::default();
    let mut run = readable::Run::default();
    while let Some(r) = reader.next_record()? {
        let k = r.kind().ok_or(Error::InvalidRecord)?;
        if k == K::EndElement {
            if let Some(ld) = element.layer()?
                && !o.bound(ld)
            {
                used.insert(ld);
            }
            run.add(std::mem::take(&mut element), a, p, o, &mut body)?;
        } else {
            element.field(k, payload(input, r)?)?;
        }
    }
    run.finish(a, p, o, &mut body)?;
    if body.is_empty() {
        push(&mut body, a.pass()?)?;
    }
    let args = [
        Kw("name", a.string(std::str::from_utf8(c.name).map_err(|_| Error::InvalidRecord)?)?),
        Kw("tech", a.name(if o.technology.is_some() { "ImportInterface" } else { "BaseTech" })?),
    ];
    let stmt = a.define(
        &format!("Cell_{i}"),
        &[],
        Some(Decorator { kind: DecoratorKind::Cell, arguments: &args }),
        &body,
    )?;
    let mut items = Vec::new();
    for ld in &used {
        push(&mut items, LoadItem { alias: None, symbol: &p.layers[ld] })?;
    }
    if !items.is_empty() {
        m.load("./layers.lyk", &items)?;
    }
    m.push(stmt)?;
    Ok(m)
}
