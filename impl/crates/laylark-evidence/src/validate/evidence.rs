use std::collections::{BTreeMap, BTreeSet};

use super::*;

pub(super) fn validate(doc: &Object, limits: Limits) -> Result {
    units(&doc["effective_dbu_um"], &doc["effective_grid_um"], limits)?;
    let rules = &doc["connectivity_rules"];
    let md5 = &doc["connectivity_md5"];
    if present(rules) {
        expressions::connectivity(object(rules)?, limits)?;
        ensure(
            present(&doc["connectivity_source"]) && digest(md5)? == rules.digest()?,
            "connectivity binding",
        )?;
    } else {
        ensure(
            (!present(md5) || md5.as_str() == Some("not_provided"))
                && !present(&doc["connectivity_source"]),
            "unexpected connectivity digest",
        )?;
    }
    let inputs = object(&doc["source_inputs"])?;
    let roots = assembly::inputs(inputs)?;
    let tech = object(&doc["bound_tech_impl"])?;
    let mut bound = false;
    for source in array(&inputs["sources"])? {
        let row = object(source)?;
        digest(&row["md5"])?;
        if row["root"] == tech["root"] && row["file"] == tech["file"] {
            bound = row["md5"] == tech["file_md5"];
        }
    }
    ensure(bound, "technology implementation source digest")?;
    ensure(
        present(&doc["lenient_netlist_rounding"]) == (text(&doc["eval_mode"])? == "lenient"),
        "netlist rounding mode",
    )?;
    let mut nets = BTreeMap::new();
    for net in array(&inputs["netlists"])? {
        let net = object(net)?;
        ensure(nets.insert(text(&net["logical_name"])?, net).is_none(), "duplicate netlist")?;
    }
    let mut fingerprints = BTreeMap::new();
    for snapshot in array(&doc["netlist_snapshots"])? {
        let row = object(snapshot)?;
        let net = nets
            .remove(text(&row["logical_name"])?)
            .ok_or(Invalid("unexpected netlist snapshot"))?;
        ensure(net["dialect"] == row["dialect"], "snapshot dialect")?;
        for key in ["section", "root_file_root_index", "h_nl_md5"] {
            ensure(
                net.get(key).is_none_or(|value| value == &row[key]),
                "inconsistent netlist metadata",
            )?;
        }
        let participants = array(&net["participating_dialects"])?;
        if present(&net["dialect"]) {
            ensure(
                participants == std::slice::from_ref(&net["dialect"]),
                "declared dialect mismatch",
            )?;
        } else {
            let mut seen = BTreeSet::new();
            ensure(
                !participants.is_empty()
                    && participants.iter().all(|d| {
                        matches!(d.as_str(), Some("spice" | "cdl" | "spectre"))
                            && seen.insert(d.as_str())
                    }),
                "invalid participating dialects",
            )?;
        }
        let snapshot = crate::snapshot::decode(row, net, limits)?;
        fingerprints.insert(snapshot.logical_name, snapshot.h_nl_md5);
    }
    ensure(nets.is_empty(), "missing netlist snapshot")?;
    let mut generations = BTreeMap::new();
    for g in array(&doc["generations"])? {
        let g = object(g)?;
        ensure(generations.insert(text(&g["gen_id"])?, g).is_none(), "duplicate generation ID")?;
        if let Some(source) = g["cell_source"].as_object() {
            ensure(roots.contains(text(&source["root"])?), "unknown generation source root")?;
        }
    }
    for row in array(&doc["unexecuted_assertions"])? {
        let row = object(row)?;
        let gen_row = generations
            .get(text(&row["gen_id"])?)
            .ok_or(Invalid("unknown statement generation"))?;
        ensure(gen_row["cell_source"] == row["cell_source"], "statement generation source")?;
    }
    let mut logical_ids = BTreeSet::new();
    let mut unbound = BTreeSet::new();
    for root in array(&doc["logical_roots"])? {
        let root = object(root)?;
        ensure(logical_ids.insert(text(&root["logical_root_id"])?), "duplicate root ID")?;
        let gen_id = text(&root["gen_id"])?;
        if let Some(binding) = root["top_netlist_binding"].as_object() {
            let name = text(required(binding, "netlist_name")?)?;
            let fingerprint = digest(required(binding, "h_nl_md5")?)?;
            ensure(
                fingerprints.get(name) == Some(&fingerprint),
                "inconsistent top netlist binding",
            )?;
        } else {
            unbound.insert(gen_id);
        }
        let g = generations.get(gen_id).ok_or(Invalid("missing root generation"))?;
        ensure(
            root["final_strname"].bytes(limits.max_logical_bytes)?
                == g["final_strname"].bytes(limits.max_logical_bytes)?,
            "root name mismatch",
        )?;
    }
    for source in array(&doc["external_gds_provenance"])? {
        let g = generations
            .get(text(&object(source)?["gen_id"])?)
            .ok_or(Invalid("provenance generation"))?;
        ensure(!present(&g["cell_source"]), "provenance for a generated cell")?;
    }
    // Validate even disconnected definitions. No recursion on the generation DAG.
    let mut pending: BTreeMap<_, usize> = generations.keys().map(|&key| (key, 0)).collect();
    for g in generations.values() {
        for edge in array(&g["placements"])? {
            let key = text(&object(edge)?["target_gen_id"])?;
            *pending.get_mut(key).ok_or(Invalid("unknown placement target"))? += 1;
        }
    }
    let mut ready: Vec<_> =
        pending.iter().filter_map(|(&key, &n)| (n == 0).then_some(key)).collect();
    let mut visited = 0;
    while let Some(key) = ready.pop() {
        visited += 1;
        // All parents have contributed by this point. A single unbound root
        // makes a relative binding invalid, even in a shared descendant.
        let context =
            BindingContext { fingerprints: &fingerprints, unbound: unbound.contains(key) };
        generation(generations[key], &roots, &context, limits)?;
        for edge in array(&generations[key]["placements"])? {
            let child = text(&object(edge)?["target_gen_id"])?;
            if context.unbound {
                unbound.insert(child);
            }
            let count = pending.get_mut(child).expect("resolved edge");
            *count -= 1;
            if *count == 0 {
                ready.push(child);
            }
        }
    }
    ensure(visited == generations.len(), "cyclic generation graph")
}

struct BindingContext<'a> {
    fingerprints: &'a BTreeMap<String, Md5Digest>,
    unbound: bool,
}

impl BindingContext<'_> {
    fn relative(&self) -> Result {
        // Trial generations have no incoming root context, but still require
        // the evidence needed to resolve their netlist references.
        ensure(!self.fingerprints.is_empty(), "child binding without netlist evidence")?;
        ensure(!self.unbound, "child binding reachable without a top netlist binding")
    }

    fn reference(&self, value: &Value) -> Result {
        if !present(value) {
            return Ok(());
        }
        if value.as_str().is_some() {
            return self.relative();
        }
        // A multi-reader reference and each dialect-specific view describe
        // the same logical netlist. Check nested variants without recursion.
        let name = text(&object(value)?["netlist"])?;
        let expected = self.fingerprints.get(name).ok_or(Invalid("unknown child netlist"))?;
        let mut pending = vec![value];
        while let Some(item) = pending.pop() {
            let row = object(item)?;
            ensure(
                text(&row["netlist"])? == name && digest(&row["hnl"])? == *expected,
                "inconsistent child netlist reference",
            )?;
            if let Some(variants) = row.get("by_dialect") {
                pending.extend(object(variants)?.values());
            }
        }
        Ok(())
    }

    fn placement(&self, binding: &Object) -> Result {
        if binding.get("netlist_inst").is_some_and(present)
            || binding.get("netlist_subckt").is_some_and(present)
        {
            self.relative()?;
        }
        if let Some(c) = binding.get("correspondence").and_then(Value::as_object) {
            self.reference(&c["inst"])?;
            // §13.3.4: string devmap targets name local devices in the parent.
            // Only the nested encoding also admits explicit netlist references.
            for target in object(&c["devmap"])?.values() {
                if target.as_object().is_some() {
                    self.reference(target)?;
                }
            }
        }
        Ok(())
    }
}

fn generation(
    g: &Object,
    roots: &BTreeSet<&str>,
    context: &BindingContext<'_>,
    limits: Limits,
) -> Result {
    let external = !present(&g["cell_source"]);
    if let Some(value) = g.get("external") {
        ensure(flag(value) == external, "external source mismatch")?;
        for key in [
            "logical_name",
            "source_loc",
            "bounds",
            "source_shape_count",
            "special_layer_shapes",
            "external_source",
            "obstructions",
            "unexecuted_assertions",
        ] {
            required(g, key)?;
        }
        ensure(external == present(&g["external_source"]), "external provenance mismatch")?;
    } else {
        ensure(!g.contains_key("source_shape_count"), "missing external flag")?;
    }
    if !external {
        let name = text(&object(&g["cell_source"])?["cell"])?;
        ensure(
            name.split('.').count() <= 2
                && name.split('.').all(|part| {
                    let mut chars = part.chars();
                    chars.next().is_some_and(|ch| ch == '_' || ch.is_alphabetic())
                        && chars.all(|ch| ch == '_' || ch.is_alphanumeric())
                }),
            "invalid lexical cell name",
        )?;
    }
    ensure(!external || !flag(&g["check_flatten"]), "external check_flatten")?;
    ensure(
        g.contains_key("special_layer_shapes") ^ g.contains_key("non_output_layers"),
        "missing or ambiguous special layers",
    )?;
    if present(&g["declared_bbox"]) {
        bounds(&g["declared_bbox"], limits, true)?;
    }
    envelope(object(&g["content_envelope"])?, limits)?;
    let mut pins = BTreeSet::new();
    for pin in array(&g["pins"])? {
        let pin = object(pin)?;
        ensure(
            pins.insert((text(&pin["pin_name"])?, number(&pin["place_index"])?)),
            "duplicate pin site",
        )?;
        if g.contains_key("external") {
            required(pin, "loc")?;
            required(pin, "exec_seq")?;
        }
        ensure(present(&pin["shape"]) || present(&pin["label_pos"]), "empty pin")?;
    }
    if g.contains_key("external") {
        for declaration in array(&g["net_declarations"])? {
            required(object(declaration)?, "exec_seq")?;
        }
    }
    for name in ["special_layer_shapes", "non_output_layers"] {
        if let Some(layers) = g.get(name) {
            let mut seen = BTreeSet::new();
            for entry in array(layers)? {
                let entry = object(entry)?;
                let Value::Integer(id) = &entry["layer"] else { return Err(Invalid("layer ID")) };
                ensure(seen.insert((id, number(&entry["datatype"])?)), "duplicate special layer")?;
                for shape in array(&entry["shapes"])? {
                    let ld = array(&object(shape)?["layer"])?;
                    ensure(
                        ld[0] == entry["layer"] && ld[1] == entry["datatype"],
                        "special shape on wrong layer",
                    )?;
                }
            }
        }
    }
    let mut devices = BTreeSet::new();
    for device in array(&g["devices"])? {
        let device = object(device)?;
        ensure(devices.insert(text(&device["name"])?), "duplicate device name")?;
        for target in array(&device["netlist_dev"])? {
            context.reference(target)?;
        }
        if let Some(b) = device["terminals"].get("b") {
            ensure(!present(&device["body"]) || b == &device["body"], "conflicting body terminal")?;
        }
    }
    let mut names = BTreeSet::new();
    for item in array(&g["assertions"])? {
        let a = object(item)?;
        if let Some(name) = a["name"].as_str() {
            ensure(
                !name.contains([':', '/'])
                    && !name.contains(char::is_whitespace)
                    && names.insert(name),
                "invalid or duplicate assertion name",
            )?;
        }
        let params = object(&a["params"])?;
        expressions::params(params, text(&a["cls"])?, limits, false)?;
        if let Some(target) = params.get("target_netlist_dev") {
            context.reference(target)?;
        }
    }
    let mut arrays = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for item in array(&g["placements"])? {
        let p = object(item)?;
        let seq = number(&p["place_seq"])?;
        let copy = p.get("flatten_copy").filter(|v| present(v)).map(number).transpose()?;
        ensure(ids.insert((seq, copy)), "duplicate placement identity")?;
        context.placement(p)?;
        if let Some(a) = placement(p, limits)? {
            if let Some(bindings) = a.get("element_bindings") {
                for element in array(bindings)? {
                    context.placement(object(element)?)?;
                }
            }
            if copy.is_none() {
                arrays.insert(seq, a);
            }
        }
    }
    for w in array(&g["waivers"])? {
        let w = object(w)?;
        expressions::waiver(w, Some(roots), limits)?;
        ensure(
            present(&w["target"]) || present(&w["path"]) || present(&w["region"]),
            "class waiver scope",
        )?;
        ensure(w["region"].as_array().is_none_or(|r| !r.is_empty()), "empty waiver region")?;
        if let Some(path) = w.get("path").and_then(Value::as_array) {
            let seq = number(&path[0])?;
            ensure(ids.contains(&(seq, None)), "unknown waiver placement")?;
            if let Some(pair) = path[1].as_array() {
                check_index(arrays.get(&seq).copied(), (number(&pair[0])?, number(&pair[1])?))?;
            }
        }
    }
    Ok(())
}
pub(super) fn placement(p: &Object, limits: Limits) -> Result<Option<&Object>> {
    let aref = text(&p["kind"])? == "AREF";
    let dimensions = p.get("aref").and_then(Value::as_object);
    ensure(aref == dimensions.is_some(), "AREF dimensions")?;
    let transform = object(&p["transform"])?;
    if let Some(points) = transform.get("points") {
        ensure(array(points)?.len() == if aref { 3 } else { 1 }, "transform point count")?;
        ensure(transform["mag"].exact(limits.exact)?.is_positive(), "nonpositive magnification")?;
        for k in ["flatten_copy", "aref", "correspondence"] {
            required(p, k)?;
        }
    } else if !aref {
        required(transform, "x")?;
        required(transform, "y")?;
    }
    if let Some(a) = dimensions {
        if !transform.contains_key("points") {
            for k in ["p0", "p1", "p2", "element_bindings"] {
                required(a, k)?;
            }
        }
        if let Some(bindings) = a.get("element_bindings") {
            let mut seen = BTreeSet::new();
            for binding in array(bindings)? {
                let b = object(binding)?;
                let pair = (number(&b["col"])?, number(&b["row"])?);
                check_index(Some(a), pair)?;
                ensure(seen.insert(pair), "duplicate array binding")?;
            }
        }
    }
    if let Some(c) = p.get("correspondence").and_then(Value::as_object) {
        for map in array(&c["element_netmaps"])? {
            let index = array(&object(map)?["index"])?;
            check_index(dimensions, (number(&index[0])?, number(&index[1])?))?;
        }
    }
    Ok(dimensions)
}

fn check_index(a: Option<&Object>, (x, y): (u64, u64)) -> Result {
    let a = a.ok_or(Invalid("element on non-array"))?;
    ensure(x < number(&a["cols"])? && y < number(&a["rows"])?, "array index out of range")
}

fn envelope(env: &Object, limits: Limits) -> Result {
    let overall = &env["overall"];
    let outer =
        if overall.as_array().is_some() { Some(bounds(overall, limits, false)?) } else { None };
    let mut layers = BTreeSet::new();
    for item in array(&env["by_layer"])? {
        let item = object(item)?;
        let layer = array(&item["layer"])?;
        let Value::Integer(id) = &layer[0] else { return Err(Invalid("layer ID")) };
        ensure(layers.insert((id, number(&layer[1])?)), "duplicate envelope layer")?;
        let b = &item["bounds"];
        if !present(b) || overall.as_str() == Some("unknown") {
            continue;
        }
        let [x, y, u, v] = outer.as_ref().ok_or(Invalid("nonempty layer under null envelope"))?;
        let [a, b, c, d] = bounds(b, limits, false)?;
        ensure(x <= &a && y <= &b && u >= &c && v >= &d, "layer outside overall envelope")?;
    }
    Ok(())
}
