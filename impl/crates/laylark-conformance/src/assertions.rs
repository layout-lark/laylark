//! Chapter 16 and Appendix E.4. Compare instances by logical placement path.
use super::{Json, audit::*};
use std::collections::{BTreeMap, BTreeSet};

fn path(row: &Json) -> Audit<Json> {
    let mut out = vec![];
    for step in row.rows("path")? {
        let mut coords = vec![step.at("place_seq")?.clone()];
        coords.extend_from_slice(step.rows("element")?);
        out.push(Json::Array(coords));
    }
    Ok(Json::Array(out))
}

fn source(src: &Json, target: &Json, file: &str) -> Audit {
    location(src.at("loc")?, target, file)?;
    for key in ["name", "layer"] {
        if let Some(v) = target.opt(key) {
            src.is(key, v)?;
        }
    }
    if let Some(bounds) = target.opt("bounds") {
        same("source bounds", &coordinates(src.at("bbox")?)?, &coordinates(bounds)?)?;
    }
    Ok(())
}

fn instance(row: &Json, item: &Json) -> Audit {
    let proved = item.flag("orthogonal_screen") && row.name("status")? == "violation";
    row.is("cls", item.at("cls")?)?;
    for (k, expected) in [
        ("status", "status"),
        ("confirmed_violation_count", "confirmed"),
        ("unwaived_violation_count", "unwaived"),
        ("selected_exact", "selected"),
        ("selected_interval", "interval"),
        ("empty_selection_kind", "empty"),
    ] {
        if proved && matches!(expected, "confirmed" | "unwaived" | "selected") {
            row.is(k, &count(1))?;
        } else if let Some(value) = item.opt(expected)
            && !(proved && expected == "status")
        {
            row.is(k, value)?;
        }
    }
    let scope = row.at("unchecked_scope")?;
    if (*scope != Json::Null) != (item.flag("unknown") && !proved) {
        return Err("unchecked scope".into());
    }
    if !proved && item.flag("source_required") {
        let sources = scope.rows("sources")?;
        if sources.is_empty() || scope.name("reason")?.is_empty() {
            return Err("missing dependency".into());
        }
        if let Some(target) = item.opt("dependency") {
            let file = row.at("loc")?.name("file")?.rsplit('/').next().ok_or("source")?;
            if !sources.iter().any(|s| source(s, target, file).is_ok()) {
                return Err(format!("missing source {target:?}"));
            }
        }
    }
    let units = row.rows("violations")?;
    row.is("confirmed_violation_count", &count(units.len()))?;
    let free = units.iter().filter(|u| u.rows("waived_by").is_ok_and(|w| w.is_empty())).count();
    row.is("unwaived_violation_count", &count(free))?;
    if item.flag("unlocated_expect") {
        let [unit] = units else { return Err("expect unit".into()) };
        unit.is("geometry", &Json::Null)?;
        unit.is("bbox", &Json::Null)?;
        if !unit.name("reason")?.contains("expect") {
            return Err("expect mismatch reason".into());
        }
    }
    Ok(())
}

fn waivers(top: &Json, want: &Json) -> Audit {
    let mut units = BTreeMap::new();
    let mut links = BTreeSet::new();
    for row in top.rows("instances")? {
        for unit in row.rows("violations")? {
            let key = (row.name("instance_id")?, unit.name("unit_id")?);
            if units.insert(key, unit).is_some() {
                return Err("duplicate unit".into());
            }
            for wid in unit.rows("waived_by")? {
                links.insert((key, wid.text()?));
            }
        }
    }
    let mut audit = BTreeSet::new();
    let mut by_reason = BTreeMap::new();
    for waiver in top.rows("waivers")? {
        if by_reason.insert(waiver.name("reason")?, waiver).is_some() {
            return Err("duplicate waiver".into());
        }
    }
    for expected in want.rows("waivers")? {
        let row = by_reason.remove(expected.name("reason")?).ok_or("missing waiver")?;
        for (field, key) in [
            ("hit_count", "hits"),
            ("suppressed_count", "suppressed"),
            ("overflow_count", "overflow"),
        ] {
            row.is(field, expected.at(key)?)?;
        }
        let unused = Json::Bool(expected.at("suppressed")?.num()? == 0);
        row.is("unused", expected.opt("unused").unwrap_or(&unused))?;
        if expected.flag("zero_limit") {
            row.is("max_hits", &count(0))?;
            row.is("overflow_count", row.at("hit_count")?)?;
            if row.name("unused_reason")?.trim().is_empty() {
                return Err("zero cap reason".into());
            }
        }
        if let Some(conflicts) = expected.opt("conflicts") {
            let mut names = vec![];
            for owner in row.rows("conflicting_sources")? {
                let file = owner.at("file")?;
                if owner.name("cell")? != "TOP" {
                    return Err("conflicting method".into());
                }
                names.push(file.text()?.rsplit('/').next().ok_or("file")?);
            }
            names.sort();
            let mut wanted =
                conflicts.list()?.iter().map(JsonFields::text).collect::<Audit<Vec<_>>>()?;
            wanted.sort();
            if names != wanted {
                return Err("conflicting definitions".into());
            }
        }
        let mut hits = BTreeSet::new();
        for hit in row.rows("hit_units")? {
            let key = (hit.name("instance_id")?, hit.name("unit_id")?);
            if !units.contains_key(&key) || !hits.insert(key) {
                return Err("invalid hit".into());
            }
        }
        row.is("hit_count", &count(hits.len()))?;
        let suppressed = row.rows("suppressed_geometry")?;
        row.is("suppressed_count", &count(suppressed.len()))?;
        for u in suppressed {
            let key = (u.name("instance_id")?, u.name("unit_id")?);
            if !hits.contains(&key) || !audit.insert((key, row.name("waiver_id")?)) {
                return Err("invalid suppression".into());
            }
            for field in ["bbox", "area", "geometry"] {
                if let Some(v) = units[&key].opt(field) {
                    u.is(field, v)?;
                }
            }
        }
    }
    if !by_reason.is_empty() || links != audit {
        return Err("waiver audit mismatch".into());
    }
    Ok(())
}

pub(super) fn completed(top: &Json, want: &Json) -> Audit {
    top.is("completed", &Json::Bool(true))?;
    top.is("diagnostics", &Json::Array(vec![]))?;
    let rows = top.rows("instances")?;
    let mut remaining = rows.iter().collect::<Vec<_>>();
    let mut ids = BTreeSet::new();
    for item in want.rows("instances")? {
        let name = item.name("name")?;
        let p = item.at("path")?;
        let i = remaining
            .iter()
            .position(|r| r.name("name") == Ok(name) && path(r).as_ref() == Ok(p))
            .ok_or_else(|| format!("missing {name} at {p:?}"))?;
        let row = remaining.swap_remove(i);
        if !ids.insert(row.name("instance_id")?.to_owned()) {
            return Err("duplicate assertion".into());
        }
        instance(row, item).map_err(|e| format!("{name}: {e}"))?;
    }
    if !remaining.is_empty() {
        return Err("extra assertion".into());
    }
    let summary = top.at("summary")?;
    summary.is("expected_instances", &count(rows.len()))?;
    summary.is("completed_instances", &count(rows.len()))?;
    summary.is("unvisited_instances", &count(0))?;
    summary.is("unexecuted_statements", want.at("unexecuted")?)?;
    summary.is("skipped_subcell_assertions", want.at("skipped")?)?;
    for (field, key) in [("covered_classes", "cls"), ("covered_named_assertions", "name")] {
        let expected = rows.iter().map(|r| r.name(key)).collect::<Audit<BTreeSet<_>>>()?;
        let actual = summary.rows(field)?;
        if actual.len() != expected.len()
            || actual.iter().map(JsonFields::text).collect::<Audit<BTreeSet<_>>>()? != expected
        {
            return Err(format!("incorrect {field}"));
        }
    }
    let mut sites = top.rows("by_statement")?.iter().collect::<Vec<_>>();
    sites.sort_by_key(|s| s.at("loc").and_then(|v| v.at("line")).and_then(JsonFields::num).ok());
    for state in ["satisfied", "unchecked", "violation", "waived"] {
        let n = rows.iter().filter(|r| r.name("status") == Ok(state)).count();
        summary.at("state_counts")?.is(state, &count(n))?;
        for site in &sites {
            let matches = rows
                .iter()
                .filter(|r| r.opt("loc") == site.opt("loc") && r.name("status") == Ok(state))
                .count();
            site.at("state_counts")?.is(state, &count(matches))?;
        }
    }
    let mut skipped = 0;
    let mut locations = BTreeSet::new();
    let mut dead = 0;
    let mut executions = vec![];
    for site in sites {
        let loc = site.at("loc")?;
        if !locations.insert((
            loc.name("root")?,
            loc.name("file")?,
            loc.at("line")?.num()?,
            loc.at("col")?.num()?,
        )) {
            return Err("duplicate statement".into());
        }
        let instances = rows.iter().filter(|r| r.opt("loc") == Some(loc)).count();
        site.is("instance_count", &count(instances))?;
        let omitted = site.at("skipped_count")?.num()?;
        if site.flag("unexecuted") {
            dead += 1;
            if instances != 0 || omitted != 0 {
                return Err("unexecuted statement counted".into());
            }
        }
        if want.opt("site_exec").is_none() && want.opt("executions").is_none() {
            site.is("exec_count", &count(u8::from(!site.flag("unexecuted"))))?;
        }
        skipped += omitted;
        site.is("unvisited_count", &count(0))?;
        executions.push(site.at("exec_count")?.clone());
    }
    summary.is("skipped_subcell_assertions", &count(skipped))?;
    summary.is("unexecuted_statements", &count(dead))?;
    if let Some(expected) = want.opt("site_exec").or_else(|| want.opt("executions")) {
        same("executions", &Json::Array(executions), expected)?;
    }
    waivers(top, want)
}
