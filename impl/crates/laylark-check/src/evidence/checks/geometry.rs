//! Region intervals and local witness stability, chapter 16.4.
use super::*;
use measures::closed;
use selection::Key;
use upper::Upper;

fn areas(c: &mut GeomContext, out: &mut Outcome, failed: &Region) -> Result<()> {
    for part in failed.components(c)? {
        push(&mut out.units, Mark::Area(part))?
    }
    Ok(())
}
fn delta(c: &mut GeomContext, g: &Geo) -> Result<Upper> {
    g.hi.clone().difference(c, Upper::Finite(g.lo.clone()))
}
fn keepout(c: &mut GeomContext, ctx: &Context<'_>, p: &Value) -> Result<Outcome> {
    let v = field(p, "region")?;
    let window = ctx.local(c, ctx.at, v)?;
    let mut out = Outcome::new(count(arr(v)?.len()));
    if window.is_empty(c)? {
        return Ok(out);
    }
    let g =
        ctx.raw(c, &layer(field(p, "layer")?)?, string(field(p, "scope")?)?)?.clip(c, &window)?;
    if g.hidden {
        out.details.hidden_dependency = true;
        out.unchecked = Some("hidden child in keepout window");
        return Ok(out);
    }
    let delta = g.delta(c)?;
    if !delta.is_empty(c)? {
        out.unchecked = Some("opaque keepout coverage")
    }
    let mut affected = delta.clone();
    for part in g.lo.components(c)? {
        if closed(c, &part, &delta)? {
            affected = affected.union(c, &part)?;
        } else {
            push(&mut out.units, Mark::Area(part))?
        }
    }
    out.details.affected = Some(Upper::Finite(affected));
    Ok(out)
}
fn enclosure(c: &mut GeomContext, ctx: &Context<'_>, p: &Value) -> Result<Outcome> {
    let inner = ctx.geometry(c, field(p, "inner")?, "self")?;
    if inner.hidden {
        return Ok(Outcome::hidden("unavailable inner"));
    }
    let mut out = Outcome::new(inner.count(c)?);
    if inner.hi.is_empty(c)? {
        return Ok(out);
    }
    let outer = ctx.geometry(c, field(p, "outer")?, "final")?;
    if outer.hidden {
        return Ok(Outcome::hidden("unavailable outer"));
    }
    let d = number(field(p, "d")?)?;
    let delta = delta(c, &inner)?;
    let mut affected = delta.clone();
    for part in inner.lo.components(c)? {
        if delta.closed(c, &part)? {
            affected = affected.union(c, Upper::Finite(part))?;
        } else if !outer.hi.encloses(c, &part, &d)? {
            push(&mut out.units, Mark::Area(part))?;
        } else if !outer.lo.encloses(c, &part, &d)? {
            affected = affected.union(c, Upper::Finite(part))?;
        }
    }
    if !affected.is_empty(c)? {
        out.unchecked = Some("uncertain inner extent or outer coverage may affect enclosure");
        out.details.affected = Some(affected);
    }
    Ok(out)
}
fn symmetric(c: &mut GeomContext, ctx: &Context<'_>, p: &Value) -> Result<Outcome> {
    let g = ctx.geometry(c, field(p, "target")?, "self")?;
    if g.hidden {
        return Ok(Outcome::hidden("unavailable reflection"));
    }
    let [axis, t] = arr(field(p, "axis")?)? else { return Err(Invalid("axis")) };
    let t = number(t)?;
    let point = |n| {
        ctx.entry().effect.point(&if string(axis)? == "x" {
            Point::new(t.clone(), n)
        } else {
            Point::new(n, t.clone())
        })
    };
    let (a, b) = (point(0)?, point(1)?);
    let reflection = if a.x == b.x {
        Transform::new(Orient::MY, &a.x + &a.x, 0)
    } else {
        Transform::new(Orient::MX, 0, &a.y + &a.y)
    };
    let delta = delta(c, &g)?;
    let other = delta.transformed(c, &reflection)?;
    let zone = delta.union(c, other)?;
    let reflected = g.lo.transformed(c, &reflection)?;
    let failed = Upper::Finite(g.lo.xor(c, &reflected)?).difference(c, zone.clone())?;
    let mut out = Outcome::new(g.count(c)?);
    if !zone.is_empty(c)? {
        out.unchecked = Some("uncertain geometry may affect reflection symmetry");
        out.details.affected = Some(zone);
    }
    areas(c, &mut out, failed.finite()?)?;
    Ok(out)
}
fn ring(c: &mut GeomContext, ctx: &Context<'_>, p: &Value) -> Result<Outcome> {
    let devices = ctx.ring_devices(c, field(p, "devices")?)?;
    // Interface summaries may establish a device count, but cannot
    // establish its representative area across an expansion cut.
    c.work(devices.items.len() as u64)?;
    if devices.hidden
        || devices
            .items
            .iter()
            .any(|(k, _, _)| matches!(k, Key::Device(id, _) if ctx.trace.entries.get(*id).is_none_or(|e| e.hidden)))
    {
        return Ok(Outcome::hidden("hidden devices"));
    }
    let mut out = Outcome::new(devices.count());
    if devices.items.is_empty() {
        return Ok(out);
    }
    let held = devices.sources.resident()?;
    let g = sources::scoped(c, held, |c| ctx.ring_geometry(c, field(p, "ring")?))?;
    if g.hidden {
        return Ok(Outcome::hidden("hidden ring"));
    }
    // The device and ring operands contribute independently. Keep record
    // identities through the final reduction, even for coincident layers.
    let live = devices.sources.combined(&g.sources)?;
    let (covered, window) =
        sources::scoped(c, live, |c| ring_coverage(c, ctx, p, devices.items, &g, &mut out))?;
    let sources = &mut out.details.ring_sources;
    if covered {
        sources::scoped(c, held, |c| {
            g.sources.collect(c, sources, window.as_ref().map(|w| (ctx.scene, w)))
        })?;
    } else {
        drop(g.sources);
    }
    devices.sources.collect(c, sources, None)?;
    selection::sort_unique(c, sources)?;
    Ok(out)
}

fn ring_coverage(
    c: &mut GeomContext,
    ctx: &Context<'_>,
    p: &Value,
    items: Vec<(Key, bool, bool)>,
    g: &Geo,
    out: &mut Outcome,
) -> Result<(bool, Option<Region>)> {
    // A missing table leaves membership unknown. The clipped upper
    // bound still limits the possible coverage (16.3.3 and 16.4.4).
    out.details.missing_ring_rules = g.issue && ctx.net.missing_rules;
    let lower = g.lo.fill_holes(c)?;
    let upper = g.hi.clone().fill_holes(c)?;
    let delta = upper.clone().difference(c, Upper::Finite(lower))?;
    let mut failed = Region::default();
    let mut coverage = Region::default();
    let mut affected = Region::default();
    for (key, must, _) in items {
        let Key::Device(id, i) = key else { return Err(Invalid("device selector")) };
        let device = match ctx.device_site(c, id, i)? {
            Site::Area(a) => a,
            Site::PossibleArea(a) => {
                affected = affected.union(c, &a)?;
                out.unchecked = Some("missing representative area");
                continue;
            }
            _ => {
                out.details.extent_unknown = true;
                out.unchecked = Some("missing representative area");
                continue;
            }
        };
        if !must || delta.intersects(c, &device)? {
            let overlap = delta.clone().intersection(c, Upper::Finite(device.clone()))?;
            coverage = coverage.union(c, overlap.finite()?)?;
            affected = affected.union(c, if must { overlap.finite()? } else { &device })?;
            out.unchecked = Some("uncertain device or ring")
        }
        if must && let Upper::Finite(r) = &upper {
            let outside = device.difference(c, r)?;
            failed = failed.union(c, &outside)?;
        }
    }
    out.details.affected = Some(Upper::Finite(affected));
    areas(c, out, &failed)?;
    if !coverage.is_empty(c)? {
        let ring = field(p, "ring")?;
        let op = ring.get("selection").and_then(|s| optional(s, "op"));
        let window = if (ring.get("layer").is_some() || matches!(op, Some("self" | "final")))
            && let Upper::Finite(r) = &g.hi
        {
            let mut contributors = Region::default();
            for component in r.components(c)? {
                if component.fill_holes(c)?.intersects(c, &coverage)? {
                    contributors = contributors.union(c, &component)?;
                }
            }
            Some(contributors)
        } else {
            None
        };
        Ok((true, window))
    } else {
        Ok((false, None))
    }
}
fn complete_count(
    c: &mut GeomContext,
    g: &Geo,
    delta: &Upper,
    w: Option<&Region>,
    affected: &mut Region,
) -> Result<Selected> {
    let Some(w) = w else { return g.count(c) };
    let mut uncertain = delta.intersects(c, w)?;
    let mut n = 0u64;
    for part in g.lo.components(c)? {
        if part.intersects(c, w)? {
            if delta.closed(c, &part)? {
                uncertain = true;
                *affected = affected.union(c, &part)?;
            }
            n = n.checked_add(1).ok_or(Error::limit("limit:components"))?;
        }
    }
    Ok(if uncertain { Selected::Unknown } else { Selected::Exact(n) })
}
fn width_space(c: &mut GeomContext, ctx: &Context<'_>, p: &Value, width: bool) -> Result<Outcome> {
    let d = number(field(p, "d")?)?;
    let window = present(p.get("window")).map(|v| ctx.local(c, ctx.at, v)).transpose()?;
    let w = window.as_ref();
    if let Some(w) = w
        && w.is_empty(c)?
    {
        return Ok(Outcome::new(count(0)));
    }
    let target = p
        .get("layer")
        .or_else(|| p.get("target"))
        .or_else(|| p.get("target_a"))
        .ok_or(Invalid("target"))?;
    let a = ctx.geometry(c, target, if w.is_some() { "final" } else { "self" })?;
    let b = p.get("target_b").map(|v| ctx.geometry(c, v, "self")).transpose()?;
    let mut selected = Selected::Exact(0);
    let mut zone = Upper::default();
    let mut affected = Region::default();
    for g in std::iter::once(&a).chain(&b) {
        if g.hidden {
            return Ok(Outcome::hidden("unavailable boundary dependency"));
        }
        let delta = delta(c, g)?;
        let count = complete_count(c, g, &delta, w, &mut affected)?;
        zone = zone.union(c, delta)?;
        selected = match (selected, count) {
            (Selected::Exact(n), Selected::Exact(m)) => {
                Selected::Exact(n.checked_add(m).ok_or(Error::limit("limit:components"))?)
            }
            _ => Selected::Unknown,
        }
    }
    let mut out = Outcome::new(selected);
    let zone = zone.grow(c, &d)?;
    if let Some(w) = w
        && !zone.is_empty(c)?
    {
        out.details.source_window = Some(w.grow(c, &d, None)?.union(c, &affected)?);
    }
    for mark in measures::measure(c, &a.lo, b.as_ref().map(|v| &v.lo), &d, width, w)? {
        if measures::affected(c, &mark, &zone)? {
            match mark {
                Mark::Area(part) => affected = affected.union(c, &part)?,
                m => push(&mut out.details.marks, m)?,
            }
        } else {
            push(&mut out.units, mark)?
        }
    }
    let clipped = if let Some(w) = w {
        let clipped = zone.clone().intersection(c, Upper::Finite(w.clone()))?;
        if zone.closed(c, w)? {
            for m in measures::contacts(c, w, zone.boundary(), clipped.finite()?)? {
                c.work(1)?;
                push(&mut out.details.marks, m)?
            }
        }
        clipped
    } else {
        zone
    };
    let scope = clipped.union(c, Upper::Finite(affected))?;
    if !scope.is_empty(c)? || !out.details.marks.is_empty() || selected == Selected::Unknown {
        out.unchecked =
            Some("uncertain geometry may affect boundary measurements or component counts");
        out.details.affected = Some(scope);
    }
    Ok(out)
}
fn area_check(c: &mut GeomContext, ctx: &Context<'_>, p: &Value) -> Result<Outcome> {
    let min_a = present(p.get("min_area")).map(number).transpose()?;
    let max_a = present(p.get("max_area")).map(number).transpose()?;
    if min_a.is_none() && max_a.is_none() {
        return Err(Invalid("area bounds"));
    }
    if let (Some(lo), Some(hi)) = (&min_a, &max_a)
        && lo > hi
    {
        return Err(Invalid("area bounds"));
    }
    let target = field(p, "target")?;
    let is_selection = target.get("selection").is_some();
    let window = present(p.get("window")).map(|v| ctx.local(c, ctx.at, v)).transpose()?;
    if is_selection && window.is_some() {
        return Err(Invalid("selection window"));
    }
    if let Some(w) = &window
        && w.is_empty(c)?
    {
        return Ok(Outcome::new(count(0)));
    }
    let (g, selector) = if is_selection {
        let g = ctx.geometry(c, target, "self")?;
        if g.hidden {
            return Ok(Outcome::hidden("unavailable area selection"));
        }
        (g, None)
    } else if let Some(w) = window {
        let g = ctx.geometry(c, target, "final")?;
        let sel = Geo::exact(w);
        (g, Some(sel))
    } else {
        let sel = ctx.geometry(c, target, "self")?;
        if sel.hidden {
            return Ok(Outcome::hidden("unavailable area dependency"));
        }
        if sel.hi.is_empty(c)? {
            return Ok(Outcome::new(count(0)));
        }
        let g = ctx.geometry(c, target, "final")?;
        (g, Some(sel))
    };
    if g.hidden
        && (g.issue || g.hi.infinite() || selector.is_none() || g.hidden_area.is_empty(c)?)
    {
        return Ok(Outcome::hidden("unavailable area dependency"));
    }

    let has_expect = present(p.get("expect")).is_some();
    let delta_g = delta(c, &g)?;

    // Exact target fast path: when g.lo == g.hi and no hidden/issue flags apply, enumerate
    // g.lo components once without computing hi_parts or quadratic bbox pairing.
    if !g.issue && !g.hidden && !g.hi.infinite() && delta_g.is_empty(c)? {
        let sel_issue = selector.as_ref().is_some_and(|s| s.issue);
        let mut exact_count: Option<u64> = if sel_issue { None } else { Some(0) };
        let mut units = Vec::new();
        let mut affected = Region::default();
        let mut count_uncertain_region = Region::default();
        let mut is_unchecked = false;

        for part in g.lo.components(c)? {
            c.work(1)?;
            let (def_sel, pos_sel) = match &selector {
                None => (true, true),
                Some(s) => {
                    let d = part.intersects(c, &s.lo)?;
                    let p = if d { true } else { s.hi.intersects(c, &part)? };
                    (d, p)
                }
            };
            if !pos_sel {
                continue;
            }
            let a = part.area(c)?;
            let out_of_bounds = min_a.as_ref().is_some_and(|lo| &a < lo)
                || max_a.as_ref().is_some_and(|hi| &a > hi);
            if def_sel {
                if sel_issue {
                    count_uncertain_region = count_uncertain_region.union(c, &part)?;
                } else if let Some(n) = &mut exact_count {
                    *n = n.checked_add(1).ok_or(Error::limit("limit:components"))?;
                }
                if out_of_bounds {
                    push(&mut units, Mark::Area(part))?;
                }
            } else {
                exact_count = None;
                count_uncertain_region = count_uncertain_region.union(c, &part)?;
                if out_of_bounds {
                    is_unchecked = true;
                    affected = affected.union(c, &part)?;
                }
            }
        }

        let selected = exact_count.map_or(Selected::Unknown, Selected::Exact);
        let mut out = Outcome::new(selected);
        out.units = units;
        if exact_count.is_none() && has_expect {
            affected = affected.union(c, &count_uncertain_region)?;
        }
        if is_unchecked || (exact_count.is_none() && has_expect) {
            if is_unchecked {
                out.unchecked = Some("uncertain geometry may affect component area or selection");
            }
            out.details.source_window = Some(affected.clone());
            out.details.affected = Some(Upper::Finite(affected));
        }
        return Ok(out);
    }

    let delta_s = selector.as_ref().map(|s| delta(c, s)).transpose()?;
    let lo_parts = g.lo.components(c)?;

    match &g.hi {
        Upper::Finite(r_hi) => {
            let hi_parts = r_hi.components(c)?;
            let mut hi_bboxes = vec_for(hi_parts.len())?;
            let mut grouped: Vec<Vec<Region>> = vec_for(hi_parts.len())?;
            for part in &hi_parts {
                hi_bboxes.push(part.bbox(c)?.ok_or(Invalid("empty component"))?);
                grouped.push(Vec::new());
            }
            for c_lo in lo_parts {
                let b_lo = c_lo.bbox(c)?.ok_or(Invalid("empty component"))?;
                let mut found = None;
                for (idx, b_hi) in hi_bboxes.iter().enumerate() {
                    c.work(1)?;
                    if b_hi.x0() <= b_lo.x0()
                        && b_hi.y0() <= b_lo.y0()
                        && b_hi.x1() >= b_lo.x1()
                        && b_hi.y1() >= b_lo.y1()
                        && hi_parts[idx].intersects(c, &c_lo)?
                    {
                        found = Some(idx);
                        break;
                    }
                }
                let idx = found.ok_or(Invalid("lower component outside upper bound"))?;
                push(&mut grouped[idx], c_lo)?;
            }

            let sel_issue = selector.as_ref().is_some_and(|s| s.issue);
            let mut exact_count: Option<u64> = if g.issue || sel_issue { None } else { Some(0) };
            let mut units = Vec::new();
            let mut affected = Region::default();
            let mut count_uncertain_region = Region::default();
            let mut is_unchecked = false;
            let mut hidden_hit = false;

            for (c_hi, lo_in_hi) in hi_parts.into_iter().zip(grouped) {
                let possibly_sel = match &selector {
                    None => true,
                    Some(s) => s.hi.intersects(c, &c_hi)?,
                };
                if !possibly_sel {
                    continue;
                }
                if g.hidden && closed(c, &c_hi, &g.hidden_area)? {
                    exact_count = None;
                    hidden_hit = true;
                    continue;
                }
                let mut def_sel_lo = Vec::new();
                let mut pos_only_lo = Vec::new();
                for part in lo_in_hi {
                    let (sel_lo, sel_hi) = match &selector {
                        None => (true, true),
                        Some(s) => {
                            let d = part.intersects(c, &s.lo)?;
                            let p = if d { true } else { s.hi.intersects(c, &part)? };
                            (d, p)
                        }
                    };
                    if sel_lo {
                        push(&mut def_sel_lo, part)?;
                    } else if sel_hi {
                        push(&mut pos_only_lo, part)?;
                    }
                }
                let geom_uncertain = g.issue || delta_g.closed(c, &c_hi)?;
                if !geom_uncertain && !def_sel_lo.is_empty() {
                    if sel_issue {
                        count_uncertain_region = count_uncertain_region.union(c, &c_hi)?;
                    } else if let Some(n) = &mut exact_count {
                        *n = n.checked_add(1).ok_or(Error::limit("limit:components"))?;
                    }
                    let a = c_hi.area(c)?;
                    if min_a.as_ref().is_some_and(|lo| &a < lo)
                        || max_a.as_ref().is_some_and(|hi| &a > hi)
                    {
                        push(&mut units, Mark::Area(c_hi))?;
                    }
                    continue;
                }

                let a_hi = c_hi.area(c)?;
                let mut c_hi_uncertain = false;
                let mut c_hi_count_uncertain = false;
                let mut uncertain_ext: Option<Region> = None;

                if !def_sel_lo.is_empty() {
                    c_hi_count_uncertain = true;
                    let multi = def_sel_lo.len() > 1;
                    let min_viol = min_a.as_ref().is_some_and(|lo| &a_hi < lo);
                    let mut max_viol_parts: Vec<Region> = Vec::new();

                    for c_lo in &def_sel_lo {
                        let a_lo = c_lo.area(c)?;
                        let max_viol = max_a.as_ref().is_some_and(|hi| &a_lo > hi);
                        let min_unc = min_a.as_ref().is_some_and(|lo| &a_lo < lo && lo <= &a_hi);
                        let max_unc = max_a.as_ref().is_some_and(|hi| &a_lo <= hi && hi < &a_hi);
                        if max_viol {
                            push(&mut max_viol_parts, c_lo.clone())?;
                        }
                        if min_unc || max_unc {
                            c_hi_uncertain = true;
                        }
                    }

                    if min_viol || !max_viol_parts.is_empty() {
                        if !multi {
                            let c_lo = &def_sel_lo[0];
                            let ext = c_hi.difference(c, c_lo)?;
                            if g.issue {
                                c_hi_uncertain = true;
                            } else if !ext.is_empty(c)? {
                                uncertain_ext = Some(ext);
                            }
                            push(&mut units, Mark::Area(c_lo.clone()))?;
                        } else {
                            let mut core = Region::default();
                            if !max_viol_parts.is_empty() {
                                for p_lo in &max_viol_parts {
                                    core = core.union(c, p_lo)?;
                                }
                            } else {
                                for p_lo in &def_sel_lo {
                                    core = core.union(c, p_lo)?;
                                }
                            }
                            push(&mut units, Mark::Area(core))?;
                            c_hi_uncertain = true;
                        }
                    }

                    if !c_hi_uncertain && min_a.as_ref().is_some_and(Num::is_positive) {
                        let rest = delta_g.finite()?.intersection(c, &c_hi)?;
                        if !rest.is_empty(c)?
                            && match &selector {
                                None => true,
                                Some(s) => s.hi.intersects(c, &rest)?,
                            }
                        {
                            c_hi_uncertain = true;
                        }
                    }
                }

                if !pos_only_lo.is_empty() {
                    c_hi_count_uncertain = true;
                    for c_lo in &pos_only_lo {
                        let a_lo = c_lo.area(c)?;
                        if min_a.as_ref().is_some_and(|lo| &a_lo < lo)
                            || max_a.as_ref().is_some_and(|hi| &a_hi > hi)
                        {
                            c_hi_uncertain = true;
                            break;
                        }
                    }
                }

                if def_sel_lo.is_empty() && pos_only_lo.is_empty() {
                    if !geom_uncertain {
                        let sel_uncertain = match (&selector, &delta_s) {
                            (Some(s), Some(ds)) => s.issue || ds.intersects(c, &c_hi)?,
                            _ => false,
                        };
                        if sel_uncertain {
                            c_hi_count_uncertain = true;
                            if min_a.as_ref().is_some_and(|lo| &a_hi < lo)
                                || max_a.as_ref().is_some_and(|hi| &a_hi > hi)
                            {
                                c_hi_uncertain = true;
                            }
                        }
                    } else {
                        c_hi_count_uncertain = true;
                        if min_a.as_ref().is_some_and(Num::is_positive)
                            || max_a.as_ref().is_some_and(|hi| &a_hi > hi)
                        {
                            c_hi_uncertain = true;
                        }
                    }
                }

                if c_hi_count_uncertain {
                    exact_count = None;
                    count_uncertain_region = count_uncertain_region.union(c, &c_hi)?;
                }
                if c_hi_uncertain {
                    is_unchecked = true;
                    affected = affected.union(c, &c_hi)?;
                } else if let Some(ext) = uncertain_ext {
                    is_unchecked = true;
                    affected = affected.union(c, &ext)?;
                }
            }

            if hidden_hit {
                let mut out = Outcome::hidden("unavailable area dependency");
                out.units = units;
                return Ok(out);
            }
            let selected = exact_count.map_or(Selected::Unknown, Selected::Exact);
            let mut out = Outcome::new(selected);
            out.units = units;
            if exact_count.is_none() && has_expect {
                affected = affected.union(c, &count_uncertain_region)?;
            }
            if is_unchecked || (exact_count.is_none() && has_expect) {
                if is_unchecked {
                    out.unchecked =
                        Some("uncertain geometry may affect component area or selection");
                }
                out.details.source_window = Some(affected.clone());
                out.details.affected = Some(Upper::Finite(affected));
            }
            Ok(out)
        }
        Upper::AllExcept(_) => {
            let mut units = Vec::new();
            let mut uncertain_max_core = Region::default();
            let mut has_uncertain_max_viol = false;
            let mut def_count = 0u64;
            let mut any_lo_touches_delta = false;
            let mut has_pos_only = false;
            let mut is_unchecked = false;
            for c_lo in lo_parts {
                let (def_sel, pos_sel) = match &selector {
                    None => (true, true),
                    Some(s) => {
                        let d = c_lo.intersects(c, &s.lo)?;
                        let p = if d { true } else { s.hi.intersects(c, &c_lo)? };
                        (d, p)
                    }
                };
                if !pos_sel {
                    continue;
                }
                let a_lo = c_lo.area(c)?;
                let touches_lo_delta = delta_g.closed(c, &c_lo)?;
                if def_sel {
                    def_count = def_count.checked_add(1).ok_or(Error::limit("limit:components"))?;
                    any_lo_touches_delta |= touches_lo_delta;
                    if max_a.as_ref().is_some_and(|hi| &a_lo > hi) {
                        if !touches_lo_delta {
                            push(&mut units, Mark::Area(c_lo))?;
                        } else {
                            uncertain_max_core = uncertain_max_core.union(c, &c_lo)?;
                            has_uncertain_max_viol = true;
                            is_unchecked = true;
                        }
                    } else if min_a.as_ref().is_some_and(|lo| &a_lo < lo) {
                        if !touches_lo_delta {
                            push(&mut units, Mark::Area(c_lo))?;
                        } else {
                            is_unchecked = true;
                        }
                    } else if touches_lo_delta && max_a.is_some() {
                        is_unchecked = true;
                    }
                } else {
                    has_pos_only = true;
                    if min_a.as_ref().is_some_and(|lo| &a_lo < lo)
                        || max_a.as_ref().is_some_and(|hi| &a_lo > hi || touches_lo_delta)
                    {
                        is_unchecked = true;
                    }
                }
            }
            if has_uncertain_max_viol {
                push(&mut units, Mark::Area(uncertain_max_core))?;
            }
            let touches_delta = match &selector {
                None => !delta_g.is_empty(c)?,
                Some(s) => match &s.hi {
                    Upper::AllExcept(_) => !delta_g.is_empty(c)?,
                    Upper::Finite(r) => delta_g.intersects(c, r)?,
                },
            };
            if touches_delta && (max_a.is_some() || min_a.as_ref().is_some_and(Num::is_positive)) {
                is_unchecked = true;
            }
            let selected = if def_count >= 2
                || any_lo_touches_delta
                || has_pos_only
                || touches_delta
                || g.issue
                || selector.as_ref().is_some_and(|s| s.issue)
            {
                Selected::Unknown
            } else {
                Selected::Exact(def_count)
            };
            let mut out = Outcome::new(selected);
            out.units = units;
            if is_unchecked || (matches!(selected, Selected::Unknown) && has_expect) {
                if is_unchecked {
                    out.unchecked =
                        Some("uncertain geometry may affect component area or selection");
                }
                out.details.affected = Some(delta_g);
            }
            Ok(out)
        }
    }
}
pub(super) fn check(
    c: &mut GeomContext,
    ctx: &Context<'_>,
    cls: &str,
    p: &Value,
) -> Result<Outcome> {
    match cls {
        "keepout" => keepout(c, ctx, p),
        "width" | "space" => width_space(c, ctx, p, cls == "width"),
        "enclosure" => enclosure(c, ctx, p),
        "area" => area_check(c, ctx, p),
        "symmetric" => symmetric(c, ctx, p),
        "inside_ring" => ring(c, ctx, p),
        _ => Err(Invalid("unknown assertion")),
    }
}
