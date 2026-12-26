use std::collections::{BTreeMap, BTreeSet};

use super::*;

pub(super) fn config(doc: &Object, limits: Limits) -> Result {
    assembly::config(doc, limits)?;
    ensure(
        !doc.contains_key("lenient") || doc.get("mode").and_then(Value::as_str) == Some("lenient"),
        "relaxations require lenient mode",
    )
    .at("lenient")?;
    if let Some(tops) = doc.get("check_tops") {
        let mut seen = BTreeSet::new();
        for (i, top) in array(tops)?.iter().enumerate() {
            ensure(seen.insert(text(top)?), "duplicate check top").at(i).at("check_tops")?;
        }
    }
    Ok(())
}

pub(super) fn manifest(doc: &Object, limits: Limits) -> Result {
    let masters = array(&doc["masters"])?;
    ensure(number(&doc["master_count"])? == masters.len() as u64, "master count")?;
    let mut names = BTreeSet::new();
    let mut hcells = BTreeMap::new();
    let mut ids = BTreeMap::new();
    let mut total = 0u64;
    for master in masters {
        let m = object(master)?;
        let name = m["final_strname"].bytes(limits.max_logical_bytes)?;
        ensure(names.insert(name.clone()), "duplicate master")?;
        if let Some(subckt) = m["hcell_subckt"].as_str() {
            hcells.insert(name.clone(), subckt);
        }
        let generations = array(&m["logical_generations"])?;
        let merged = generations.len() as u64 - 1;
        ensure(number(&m["merge_count"])? == merged + 1, "merge count")?;
        total += merged;
        for generation in generations {
            let g = object(generation)?;
            ensure(ids.insert(text(&g["gen_id"])?, generation).is_none(), "duplicate generation")?;
            if let Some(actual) = g.get("final_strname") {
                ensure(actual.bytes(limits.max_logical_bytes)? == name, "generation name")?;
            }
        }
        if let Some(fields) = m.get("merge_fields") {
            let fields = object(fields)?;
            for sites in object(&fields["pins"])?.values() {
                for site in array(sites)? {
                    let site = object(site)?;
                    ensure(
                        present(&site["shape"]) || present(&site["label_pos"]),
                        "empty merge pin",
                    )?;
                    ensure(site["shape"].as_array() != Some(&[]), "empty merge pin region")?;
                    if let Some(shape) = site["shape"].as_object() {
                        let (lo, hi) = (array(&shape["p0"])?, array(&shape["p1"])?);
                        for (a, b) in lo.iter().zip(hi) {
                            ensure(
                                a.exact(limits.exact)? < b.exact(limits.exact)?,
                                "invalid merge pin box",
                            )?;
                        }
                    }
                }
            }
            if present(&fields["declared_bbox"]) {
                bounds(&fields["declared_bbox"], limits, true)?;
            }
        } else if !doc.contains_key("generations") && text(&m["source_kind"])? == "generated" {
            return Err(Invalid("missing generated merge fields"));
        }
    }
    if let Some(rows) = doc.get("hcell") {
        for row in array(rows)? {
            let row = object(row)?;
            let name = row["final_strname"].bytes(limits.max_logical_bytes)?;
            ensure(hcells.remove(&name) == Some(text(&row["subckt"])?), "inconsistent hcell")?;
        }
        ensure(hcells.is_empty(), "missing hcell")?;
    }
    if let Some(index) = doc.get("generations") {
        let mut seen = BTreeSet::new();
        for entry in array(index)? {
            let id = text(&object(entry)?["gen_id"])?;
            ensure(
                seen.insert(id) && ids.get(id) == Some(&entry),
                "inconsistent generation index",
            )?;
        }
        ensure(seen.len() == ids.len(), "incomplete generation index")?;
    }
    for master in masters {
        for placement in array(&object(master)?["referencing_placements"])? {
            let p = object(placement)?;
            ensure(ids.contains_key(text(&p["parent_gen_id"])?), "missing placement parent")?;
            if let Some(target) = p.get("target_gen_id") {
                evidence::placement(p, limits)?;
                let target = ids.get(text(target)?).ok_or(Invalid("missing placement target"))?;
                if let Some(name) = target.get("final_strname") {
                    ensure(
                        name.bytes(limits.max_logical_bytes)?
                            == object(master)?["final_strname"].bytes(limits.max_logical_bytes)?,
                        "wrong placement master",
                    )?;
                }
            }
        }
    }
    ensure(total == number(&doc["total_merge_count"])?, "total merge count")?;
    let mut roots = BTreeSet::new();
    for item in array(&doc["output_roots"])? {
        let root = object(item)?;
        ensure(roots.insert(text(&root["logical_root_id"])?), "duplicate output root")?;
        if let Some(gen_id) = root.get("gen_id") {
            let g = ids.get(text(gen_id)?).ok_or(Invalid("unknown output generation"))?;
            if let Some(name) = g.get("final_strname") {
                ensure(
                    name.bytes(limits.max_logical_bytes)?
                        == root["final_strname"].bytes(limits.max_logical_bytes)?,
                    "output generation name",
                )?;
            }
        }
        ensure(
            names.contains(&root["final_strname"].bytes(limits.max_logical_bytes)?),
            "unknown output root",
        )?;
    }
    if let Some(logical) = doc.get("logical_roots") {
        ensure(*logical == doc["output_roots"], "inconsistent root indexes")?;
    }
    Ok(())
}

pub(super) fn evaluation(doc: &Object, limits: Limits) -> Result {
    assembly::report(doc)?;
    let success = text(&doc["status"])? == "ok";
    ensure(
        success == flag(&doc["completed"]) && success == array(&doc["diagnostics"])?.is_empty(),
        "inconsistent evaluation outcome",
    )?;
    let entry = object(&doc["entry"])?;
    ensure(!success || !flag(&entry["failed_before_load"]), "failed successful entry")?;
    if success && text(&entry["kind"])? == "single_cell" {
        required(entry, "args")?;
    }
    let inputs = object(&doc["inputs"])?;
    let unit = object(&doc["units"])?;
    let modes = object(&doc["modes"])?;
    let early = flag(&entry["failed_before_load"]);
    let known = unit["effective_dbu_um"].as_object().is_some();
    ensure(
        known == unit["effective_grid_um"].as_object().is_some()
            && (!success || known)
            && !(early && known),
        "unit availability",
    )?;
    if known {
        units(&unit["effective_dbu_um"], &unit["effective_grid_um"], limits)?;
    }
    if success {
        let single = text(&entry["kind"])? == "single_cell";
        ensure(
            text(&unit["source"])? == if single { "eval_config" } else { "entry" },
            "unit source",
        )?;
        let tech = object(&inputs["bound_tech_impl"])?;
        ensure((text(&tech["source"])? == "entry") != single, "technology source")?;
        let raw = object(&unit["gds_units"])?;
        for k in ["user_unit_per_dbu", "meters_per_dbu"] {
            ensure(raw[k].exact(limits.exact)?.is_positive(), "nonpositive GDS unit")?;
        }
    }
    for output in object(&doc["outputs"])?.values() {
        ensure(success != (output.as_str() == Some("not_generated")), "output sentinel")?;
    }
    for item in [&doc["masters_summary"], &unit["gds_units"], &modes["skipped_non_output_layers"]] {
        ensure(success != (item.as_str() == Some("not_generated")), "evaluation stage")?;
    }
    if let Some(layers) = modes["skipped_non_output_layers"].as_array() {
        let mut seen = BTreeSet::new();
        for layer in layers {
            let layer = object(layer)?;
            ensure(
                seen.insert(expressions::layer_key(&layer["layer_ld"])?),
                "duplicate skipped layer",
            )?;
            let structures = array(&layer["structures"])?;
            let mut ids = BTreeSet::new();
            let mut count = 0u64;
            for row in structures {
                let row = object(row)?;
                ensure(ids.insert(text(&row["gen_id"])?), "duplicate skipped generation")?;
                count = count.checked_add(number(&row["shape_count"])?).ok_or(Limit)?;
            }
            ensure(
                number(&layer["structure_count"])? == structures.len() as u64
                    && number(&layer["shape_count"])? == count,
                "skipped layer counts",
            )?;
        }
    }
    let lenient = text(&modes["eval_mode"])? == "lenient";
    ensure(
        lenient == modes.contains_key("lenient")
            && lenient
                == object(&doc["implementation_defined"])?["lenient_rules"].as_object().is_some(),
        "lenient settings",
    )?;
    if let Some(settings) = modes.get("lenient") {
        let settings = object(settings)?;
        let mut counts = std::collections::BTreeMap::new();
        for event in array(&settings["events"])? {
            let event = object(event)?;
            let kind = text(&event["kind"])?;
            match kind {
                "placement_rounding" | "readback_rounding" => {
                    required(event, "original")?;
                    required(event, "rounded")?;
                }
                "netlist_rounding" => {
                    required(event, "rounded")?;
                    required(event, "line")?;
                    for key in ["file", "instance_path", "param"] {
                        ensure(
                            !text(required(event, key)?)?.is_empty(),
                            "empty netlist provenance",
                        )?;
                    }
                }
                _ => {}
            }
            *counts.entry(kind).or_insert(0u64) += 1;
        }
        for (k, v) in object(&settings["counts"])? {
            ensure(
                number(v)? == counts.get(k.as_str()).copied().unwrap_or(0),
                "lenient event count",
            )?;
        }
    }
    for (kind, group) in object(&doc["warnings"])? {
        let group = object(group)?;
        let items = array(&group["items"])?;
        ensure(flag(&group["enabled"]) || items.is_empty(), "disabled warnings")?;
        for item in items {
            let item = object(item)?;
            match kind.as_str() {
                "bbox_redefined" => {
                    ensure(present(&item["loc"]), "missing bbox location")?;
                    bounds(&item["previous_bbox"], limits, true)?;
                    bounds(&item["new_bbox"], limits, true)?;
                }
                "int_from_num" => {
                    ensure(item["value"].exact(limits.exact)?.is_integer(), "warning integer")?
                }
                "pin_render_cut" => {
                    let area = item["surviving_area"].exact(limits.exact)?;
                    ensure(
                        area >= Num::ZERO && area.is_zero() == flag(&item["fully_cut"]),
                        "surviving area",
                    )?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}
