//! Connectivity is global even when the set of subjects is local.
use super::*;
use selection::{Key, sort_unique};

fn candidate<T>(c: &mut GeomContext, items: &mut Vec<T>, value: T) -> Result<()> {
    c.work(1)?;
    push(items, value)
}

impl Context<'_> {
    pub(super) fn hidden_electrical(&self, c: &mut GeomContext, isolation: bool) -> Result<bool> {
        if self.trace.level == CheckLevel::Full {
            return Ok(false);
        }
        for (i, e) in self.trace.entries.iter().enumerate() {
            c.work(1)?;
            if !e.hidden {
                continue;
            }
            let cell = self.cell(i);
            c.work(cell.decls.len() as u64)?;
            if cell.decls.iter().any(|d| !isolation || d.kind == DeclarationKind::Net) {
                return Ok(true);
            }
            if e.boundary {
                for (l, b) in &cell.env {
                    c.work(self.rules.nodes.len() as u64)?;
                    if !matches!(b, Bounds::Empty)
                        && self
                            .rules
                            .nodes
                            .iter()
                            .any(|n| matches!(n,rules::Node::Raw(raw) if raw==l))
                    {
                        if isolation && matches!(b, Bounds::Known(_)) {
                            let raw = self.raw(c, l, "final")?;
                            if !raw.hi.infinite() && raw.lo.contains(c, raw.hi.finite()?)? {
                                continue;
                            }
                        }
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}
fn project(c: &mut GeomContext, g: &Graph, k: usize) -> Result<Region> {
    let mut area = Region::default();
    for &i in &g.components[k].blocks {
        area = area.union(c, &g.blocks[i].area)?
    }
    Ok(area)
}
pub(super) fn check(
    c: &mut GeomContext,
    ctx: &Context<'_>,
    cls: &str,
    p: &Value,
) -> Result<Outcome> {
    let scene = ctx.scene;
    let mut chosen = Vec::new();
    let pins =
        present(p.get("pins")).or_else(|| p.get("target").filter(|v| v.get("selection").is_some()));
    if let Some(v) = pins {
        let o = ctx.select(c, v)?.objects()?;
        let mut name = None;
        for &(ref key, must, _) in &o.items {
            c.work(1)?;
            let Key::Pin(i) = key else { return Err(Invalid("pin selection")) };
            if must {
                let net = &scene.declarations[*i].name;
                if name.replace(net).is_some_and(|n| n != net) {
                    return Err(Error::Diagnostic(Box::new(Diagnostic::error(
                        laylark_diag::codes::E16_2,
                        "connected requires a single effective net",
                    ))));
                }
                candidate(c, &mut chosen, (*i, true))?
            }
        }
        if o.hidden || chosen.len() != o.items.len() {
            let mut out = Outcome::unknown("selected pins are uncertain");
            out.selected = o.count();
            return Ok(out);
        }
    } else {
        let mut names = Vec::new();
        let mut add_name = |c: &mut GeomContext, value: &Value| {
            let name = ctx.rename(c, ctx.at, string(value)?)?;
            candidate(c, &mut names, (name, true))
        };
        let mut all = false;
        if cls == "connected" {
            add_name(c, field(p, "target")?)?
        } else if let Some(n) = present(p.get("nets")) {
            if n.as_str().is_some() {
                add_name(c, n)?
            } else if let Some(list) = n.as_array() {
                for v in list {
                    add_name(c, v)?
                }
            } else {
                let o = ctx.select(c, n)?.objects()?;
                if o.hidden {
                    return Ok(Outcome::hidden("hidden net selection"));
                }
                for (k, must, _) in o.items {
                    c.work(1)?;
                    let Key::Net(name) = k else { return Err(Invalid("net selection")) };
                    candidate(c, &mut names, (name, must))?
                }
            }
        } else {
            all = true
        }
        for (i, d) in scene.declarations.iter().enumerate() {
            c.work(1)?;
            c.work(names.len() as u64)?;
            if !ctx.inside(index(d.occurrence)?) {
                continue;
            }
            if all {
                candidate(c, &mut chosen, (i, true))?
            } else if let Some((_, must)) = names.iter().find(|n| n.0 == d.name) {
                candidate(c, &mut chosen, (i, *must))?
            }
        }
    }
    let lo = &ctx.net.known;
    let hi = &ctx.net.optimistic;
    let mut out =
        Outcome::new(if pins.is_some() { count(chosen.len()) } else { Selected::Unknown });
    if ctx.net.missing_rules || ctx.hidden_electrical(c, cls == "isolated")? {
        out.details.hidden_dependency = !ctx.net.missing_rules;
        out.unchecked = Some("missing or truncated connectivity inputs");
        return Ok(out);
    }
    let mut ids = Vec::new();
    let mut dangling = Vec::new();
    let mut changed = false;
    for &(i, must) in &chosen {
        c.work(1)?;
        let a = &lo.attachments[i];
        changed |= !must || !a.certain;
        if must {
            for &k in &a.components {
                candidate(c, &mut ids, k)?
            }
            if a.components.is_empty() {
                candidate(c, &mut dangling, i)?
            }
        }
    }
    sort_unique(c, &mut ids)?;
    if pins.is_none() && !changed {
        out.selected = count(ids.len())
    }
    if cls == "connected" {
        if chosen.is_empty() {
            out.details.empty = Some(if pins.is_some() { "empty" } else { "no_declarations" });
        }
        if changed {
            out.unchecked = Some("uncertain declaration or island");
            return Ok(out);
        }
        out.dangling = dangling.len() as u64;
        if !dangling.is_empty() || ids.len() > 1 {
            for k in ids {
                c.work(1)?;
                push(&mut out.units, Mark::Component { index: k, region: project(c, lo, k)? })?
            }
            for i in dangling {
                c.work(1)?;
                push(
                    &mut out.units,
                    Mark::Dangling { declaration: i, site: scene.declarations[i].site.clone() },
                )?
            }
        }
    } else {
        let mut shorts = Region::default();
        let mut additional = false;
        let mut unknown = changed && present(p.get("expect")).is_some();
        for k in ids {
            c.work(1)?;
            let island = &lo.components[k];
            unknown |= island.counterpart.is_none() || island.incomplete;
            if island.labels.len() > 1 {
                candidate(c, &mut out.details.shorts, k)?;
                let projection = project(c, lo, k)?;
                shorts = shorts.union(c, &projection)?;
            }
        }
        for part in shorts.components(c)? {
            push(&mut out.units, Mark::Area(part))?
        }
        for (i, must) in chosen {
            c.work(1)?;
            let known = &lo.attachments[i];
            if !known.certain && (!hi.skipped_conductors.is_empty() || !hi.skipped_rules.is_empty())
            {
                additional = true;
                unknown = true
            }
            for &k in &hi.attachments[i].components {
                c.work(1)?;
                if hi.components[k].labels.len() < 2 {
                    continue;
                }
                for (j, b) in hi.attachments.iter().enumerate() {
                    c.work(1)?;
                    if scene.declarations[i].name == scene.declarations[j].name
                        || b.components.binary_search(&k).is_err()
                    {
                        continue;
                    }
                    c.work(known.components.len() as u64)?;
                    if !must
                        || !known
                            .components
                            .iter()
                            .any(|id| lo.attachments[j].components.binary_search(id).is_ok())
                    {
                        additional = true;
                        unknown = true;
                        break;
                    }
                }
            }
        }
        out.details.stable_short = !additional;
        if unknown {
            out.unchecked = Some("possible additional short or unstable component")
        }
    }
    Ok(out)
}

#[test]
fn charge_before_candidate_allocation_and_component_sort() {
    let mut c = GeomContext::new(GeomLimits { work: 0, ..Default::default() });
    let mut pins = Vec::new();
    assert!(matches!(candidate(&mut c, &mut pins, (1, true)), Err(Error::Limit(_))));
    assert_eq!(pins.capacity(), 0);
    let mut ids = vec![2, 1, 2];
    let mut c = GeomContext::new(GeomLimits { work: 8, ..Default::default() });
    assert!(matches!(sort_unique(&mut c, &mut ids), Err(Error::Limit(_))));
    assert_eq!(ids, [2, 1, 2]);
    let mut c = GeomContext::new(GeomLimits { work: 9, ..Default::default() });
    sort_unique(&mut c, &mut ids).unwrap();
    assert_eq!(ids, [1, 2]);
}
