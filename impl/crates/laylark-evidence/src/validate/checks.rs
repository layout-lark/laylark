use std::collections::{BTreeMap, BTreeSet};

use super::*;

pub(super) fn validate(doc: &Object, limits: Limits) -> Result {
    let level = &doc["check_level"];
    let auto = level.as_str() == Some("auto");
    ensure(auto == doc.get("auto_policy").and_then(Value::as_object).is_some(), "auto policy")?;
    let mut complete = true;
    let mut roots = BTreeSet::new();
    for top in array(&doc["tops"])? {
        let top = object(top)?;
        let completed = flag(&top["completed"]);
        complete &= completed;
        if let Some(selection) = top["check_top"].as_object() {
            ensure(roots.insert(text(&selection["logical_root_id"])?), "duplicate check top")?;
        }
        ensure(
            auto == top.get("auto_expansion_summary").and_then(Value::as_object).is_some(),
            "auto expansion summary",
        )?;
        let summary = object(&top["summary"])?;
        ensure(&summary["check_level"] == level, "check level mismatch")?;
        let instances = array(&top["instances"])?;
        let diagnostics = array(&top["diagnostics"])?;
        ensure(completed == diagnostics.is_empty(), "check diagnostics")?;
        if completed {
            ensure(
                present(&top["check_top"]) && present(&top["inputs_md5"]),
                "missing top inputs",
            )?;
            for key in ["unexecuted_statements", "covered_classes", "covered_named_assertions"] {
                required(summary, key)?;
            }
            ensure(
                summary["unvisited_instances"].as_u64() == Some(0)
                    && summary["expected_instances"].as_u64() == Some(instances.len() as u64)
                    && summary["skipped_subcell_assertions"].as_u64().is_some()
                    && !present(&summary["abort_location"]),
                "completed top counts",
            )?;
        }
        if let Some(ports) = top.get("ports") {
            let ports = object(ports)?;
            let counts = object(&ports["counts"])?;
            for state in ["valid", "lost", "unknown"] {
                ensure(
                    number(&counts[state])? == array(&ports[state])?.len() as u64,
                    "inconsistent port count",
                )?;
            }
        }
        if level.as_str() == Some("full") {
            ensure(
                summary["skipped_subcell_assertions"].as_u64() == Some(0),
                "full check cannot skip",
            )?;
        }
        if summary["expected_instances"].as_str() == Some("unknown") {
            ensure(
                summary["unvisited_instances"].as_str() == Some("unknown"),
                "unknown unvisited count",
            )?;
        } else {
            let expected = number(&summary["expected_instances"])?;
            ensure(
                number(&summary["unvisited_instances"])?.checked_add(instances.len() as u64)
                    == Some(expected),
                "instance accounting",
            )?;
        }
        if diagnostics.iter().any(|d| {
            d.get("code").and_then(Value::as_str).is_some_and(|code| {
                matches!(code, "E16-2" | "E14-6" | "E14-7")
                    || ["spice:", "cdl:", "spectre:"].iter().any(|prefix| code.starts_with(prefix))
            })
        }) {
            ensure(
                instances.is_empty()
                    && present(&summary["abort_location"])
                    && summary["expected_instances"].as_u64().is_some(),
                "deterministic check abort",
            )?;
        }
        ensure(
            number(&summary["completed_instances"])? == instances.len() as u64,
            "completed instances",
        )?;
        let mut states = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for item in instances {
            let row = object(item)?;
            ensure(ids.insert(text(&row["instance_id"])?), "duplicate assertion instance")?;
            *states.entry(text(&row["status"])?).or_insert(0u64) += 1;
            instance(row, limits)?;
        }
        for (key, value) in object(&summary["state_counts"])? {
            ensure(
                number(value)? == states.get(key.as_str()).copied().unwrap_or(0),
                "state count",
            )?;
        }
        let mut skipped = 0u64;
        let mut visited = 0u64;
        for statement in array(&top["by_statement"])? {
            let s = object(statement)?;
            let mut total = 0u64;
            for v in object(&s["state_counts"])?.values() {
                total = total.checked_add(number(v)?).ok_or(Limit)?;
            }
            ensure(total == number(&s["instance_count"])?, "statement counts")?;
            skipped = skipped.checked_add(number(&s["skipped_count"])?).ok_or(Limit)?;
            visited = visited.checked_add(total).ok_or(Limit)?;
            let unexecuted = number(&s["exec_count"])? == 0;
            ensure(flag(&s["unexecuted"]) == unexecuted, "unexecuted flag")?;
            ensure(unexecuted || s["name"].as_str() != Some(""), "empty assertion name")?;
        }
        if completed {
            ensure(
                visited == instances.len() as u64
                    && skipped == number(&summary["skipped_subcell_assertions"])?,
                "statement totals",
            )?;
        }
        let mut waivers = BTreeSet::new();
        for item in array(&top["waivers"])? {
            let audit = object(item)?;
            ensure(waivers.insert(text(&audit["waiver_id"])?), "duplicate waiver ID")?;
            expressions::waiver(audit, None, limits)?;
            let hits = array(&audit["hit_units"])?;
            let suppressed = array(&audit["suppressed_geometry"])?;
            ensure(
                number(&audit["hit_count"])? == hits.len() as u64
                    && number(&audit["suppressed_count"])? == suppressed.len() as u64
                    && suppressed.len() <= hits.len()
                    && number(&audit["overflow_count"])? <= (hits.len() - suppressed.len()) as u64,
                "waiver counts",
            )?;
            if let Some(quota) = audit["max_hits"].as_u64() {
                ensure(
                    suppressed.len() as u64 <= quota && (quota != 0 || flag(&audit["unused"])),
                    "waiver quota",
                )?;
            }
            let mut pairs = BTreeSet::new();
            for hit in hits {
                let hit = object(hit)?;
                let id = text(&hit["instance_id"])?;
                ensure(
                    ids.contains(id) && pairs.insert((id, text(&hit["unit_id"])?)),
                    "invalid waiver hit",
                )?;
            }
            for unit in suppressed {
                let unit = object(unit)?;
                ensure(
                    pairs.remove(&(text(&unit["instance_id"])?, text(&unit["unit_id"])?)),
                    "unmatched suppressed unit",
                )?;
                violation(unit, limits)?;
            }
        }
    }
    ensure(complete == flag(&doc["completed"]), "report completion")
}

fn instance(row: &Object, limits: Limits) -> Result {
    let effective = object(&row["effective_params"])?;
    let class = text(&row["cls"])?;
    expressions::params(effective, class, limits, present(&row["unchecked_scope"]))?;
    let unknown = row["selected_exact"].as_str() == Some("unknown");
    if let Some(flag_value) = row.get("selected_unknown") {
        ensure(unknown == flag(flag_value), "unknown selection flag")?;
    }
    if let Some(interval) = row.get("selected_interval") {
        let pair = array(interval)?;
        ensure(unknown && number(&pair[0])? <= number(&pair[1])?, "selection interval")?;
    }
    let violations = array(&row["violations"])?;
    let mut unwaived = 0u64;
    for item in violations {
        let unit = object(item)?;
        violation(unit, limits)?;
        if array(&unit["waived_by"])?.is_empty() {
            unwaived += 1;
        }
    }
    ensure(
        violations.len() as u64 == number(&row["confirmed_violation_count"])?
            && unwaived == number(&row["unwaived_violation_count"])?,
        "violation counts",
    )?;
    let scope = present(&row["unchecked_scope"]);
    ensure(
        match text(&row["status"])? {
            "satisfied" => violations.is_empty() && !scope,
            "violation" => unwaived > 0,
            "waived" => !violations.is_empty() && unwaived == 0 && !scope,
            "unchecked" => scope,
            _ => false,
        },
        "assertion state",
    )?;
    Ok(())
}

fn violation(unit: &Object, limits: Limits) -> Result {
    let area = unit["area"].exact(limits.exact)?;
    ensure(area >= Num::ZERO, "negative violation area")?;
    if !present(&unit["geometry"]) {
        ensure(!present(&unit["bbox"]) && unit.contains_key("unit_key"), "unlocated violation")?;
    } else {
        bounds(&unit["bbox"], limits, false)?;
        let marker = object(&unit["geometry"])?;
        if text(&marker["kind"])? == "region" {
            ensure(
                area.is_positive() && !array(&marker["contours"])?.is_empty(),
                "empty violation region",
            )?;
        } else {
            ensure(area.is_zero(), "nonzero area for line or point")?;
        }
    }
    Ok(())
}
