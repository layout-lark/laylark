use std::collections::BTreeSet;

use super::*;

pub(super) fn connectivity(table: &Object, limits: Limits) -> Result {
    let mut names = BTreeSet::new();
    for row in array(&table["derive"])? {
        let row = object(row)?;
        expression(&row["expr"], &names, &mut 0, limits)?;
        ensure(names.insert(text(&row["name"])?), "duplicate derived layer")?;
    }
    // Numbering restarts at each top-level operand, including each mask.
    let check = |v: &Value| expression(v, &names, &mut 0, limits);
    let conductors = array(&table["conductors"])?;
    let mut declared = BTreeSet::new();
    // Expression identities include the complete, locally numbered operand.
    let key = |v: &Value| -> Result<String> {
        check(v)?;
        let mut out = String::new();
        v.write(&mut out)?;
        Ok(out)
    };
    for layer in conductors {
        ensure(declared.insert(key(layer)?), "duplicate conductor")?;
    }
    let conductor = |v: &Value| ensure(declared.contains(&key(v)?), "undeclared conductor");
    for row in array(&table["connect"])? {
        let rule = object(row)?;
        check(&rule["via"])?;
        for layer in array(&rule["joins"])? {
            conductor(layer)?;
        }
        conductor(&rule["to"])?;
        for name in ["stop", "within"] {
            if let Some(v) = rule.get(name).filter(|v| present(v)) {
                check(v)?;
            }
        }
    }
    let mut stops = BTreeSet::new();
    for row in array(&table["stop"])? {
        let pair = array(row)?;
        let index = number(&pair[0])?;
        ensure(index < conductors.len() as u64 && stops.insert(index), "invalid stop conductor")?;
        check(&pair[1])?;
    }
    let mut pins = BTreeSet::new();
    for row in array(&table["pin_map"])? {
        let pair = array(row)?;
        ensure(pins.insert(layer_key(&pair[0])?), "duplicate pin mapping")?;
        for layer in array(&pair[1])? {
            conductor(layer)?;
        }
    }
    Ok(())
}

pub(super) fn layer_key(value: &Value) -> Result<(&str, u64)> {
    let pair = array(value)?;
    let Value::Integer(id) = &pair[0] else { return Err(Invalid("layer ID")) };
    Ok((id, number(&pair[1])?))
}

fn expression(root: &Value, names: &BTreeSet<&str>, done: &mut u64, limits: Limits) -> Result {
    enum Step<'a> {
        Visit(&'a Value),
        Finish,
    }
    let mut stack = vec![Step::Visit(root)];
    while let Some(step) = stack.pop() {
        let Step::Visit(v) = step else {
            *done += 1;
            continue;
        };
        if v.as_array().is_some() {
            continue;
        }
        let expr = object(v)?;
        if let Some(name) = expr.get("derived") {
            ensure(names.contains(text(name)?), "unresolved derived layer")?;
            continue;
        }
        if let Some(index) = expr.get("expr_ref") {
            ensure(number(index)? < *done, "invalid local expression reference")?;
            continue;
        }
        let args = array(&expr["args"])?;
        let arity = match text(&expr["op"])? {
            "chip" => 0,
            "grow" | "shrink" => 1,
            _ => 2,
        };
        ensure(
            args.len() == arity && (arity == 1) == expr.contains_key("distance"),
            "layer operation arity",
        )?;
        if let Some(distance) = expr.get("distance") {
            for d in array(distance)? {
                ensure(d.exact(limits.exact)? >= Num::ZERO, "negative sizing distance")?;
            }
        }
        stack.push(Step::Finish);
        for arg in args.iter().rev() {
            stack.push(Step::Visit(arg));
        }
    }
    Ok(())
}

fn selection(v: &Value) -> Result<&str> {
    let node = object(required(object(v)?, "selection")?)?;
    text(required(node, "kind")?)
}

// Nested nodes have already passed the selection reference check.
pub(super) fn validate_selection(node: &Object) -> Result {
    let kind = text(required(node, "kind")?)?;
    let args = array(required(node, "args")?)?;
    let op = text(required(node, "op")?)?;
    let optional_name = |v: &Value| !present(v) || v.as_str().is_some_and(|s| !s.is_empty());
    let layer = |v: &Value| v.get("layer").is_some();
    let window = |v: &Value| !present(v) || v.get("region").is_some();
    let valid = match (op, args) {
        ("&" | "|" | "-", [a, b]) => selection(a)? == kind && selection(b)? == kind,
        ("own" | "self" | "final", [l, w]) => kind == "geometry" && layer(l) && window(w),
        ("region", [r]) => kind == "geometry" && r.get("region").is_some(),
        ("net", [n, l, w]) => {
            kind == "geometry" && !text(n)?.is_empty() && (!present(l) || layer(l)) && window(w)
        }
        ("self_devices", [_, _, _]) => kind == "device" && args.iter().all(optional_name),
        ("self_pins", [n, l, d, u, own]) => {
            kind == "pin"
                && optional_name(n)
                && (!present(l) || layer(l))
                && array(&object(&definitions()["direction"])?["enum"])?.contains(d)
                && array(&object(&definitions()["use"])?["enum"])?.contains(u)
                && matches!(own, Value::Bool(_))
        }
        ("self_nets", [n]) => kind == "net" && optional_name(n),
        ("devices_in" | "pins_in", [child, mode]) => {
            kind == if op == "devices_in" { "device" } else { "pin" }
                && selection(child)? == "geometry"
                && matches!(text(mode)?, "inside" | "intersects")
        }
        ("region_of", [child, l]) => {
            let child = selection(child)?;
            kind == "geometry"
                && child != "geometry"
                && (!present(l) || (child != "device" && layer(l)))
        }
        ("fill_holes", [child]) => kind == "geometry" && selection(child)? == "geometry",
        _ => false,
    };
    ensure(valid, "selection operands or subtype")?;
    Ok(())
}

pub(super) fn params(params: &Object, class: &str, limits: Limits, unchecked: bool) -> Result {
    // A failed transform can discard all operands. Pass-through occurrences
    // retain invariant filters but lose selections and spatial operands.
    if unchecked && params.is_empty() {
        return Ok(());
    }

    let allowed: &[&str] = match class {
        "keepout" => &["layer", "region", "scope"],
        "count" => &["selection", "expect"],
        "connected" => &["target", "pins", "expect"],
        "isolated" => &["nets", "expect"],
        "inside_ring" => &["devices", "ring", "expect"],
        "symmetric" => &["target", "axis", "expect"],
        "param_match" => {
            &["device_name", "target_netlist_dev", "param_name", "actual", "expected", "expect"]
        }
        "width" => &["layer", "target", "d", "window", "expect"],
        "space" => &["layer", "target", "target_a", "target_b", "d", "window", "expect"],
        "enclosure" => &["outer", "inner", "d", "expect"],
        "area" => &["target", "min_area", "max_area", "window", "expect"],
        _ => return Err(Invalid("unsupported assertion class")),
    };
    for (key, value) in params {
        ensure(allowed.contains(&key.as_str()), "unexpected assertion parameter")?;
        if !matches!(key.as_str(), "actual" | "expected") && value.get("selection").is_some() {
            let kind = selection(value)?;
            let expected = match key.as_str() {
                "pins" => "pin",
                "devices" => "device",
                "nets" => "net",
                "selection" => kind,
                "target" if class == "connected" => "pin",
                _ => "geometry",
            };
            ensure(kind == expected, "selection subtype")?;
        }
    }
    let has = |key: &str| params.contains_key(key);
    let supplied = |key: &str| params.get(key).is_some_and(present);
    let valid = match class {
        "keepout" => {
            has("scope") && has("layer") && (supplied("region") || (unchecked && !has("region")))
        }
        "count" => (unchecked || has("selection")) && supplied("expect"),
        "connected" => {
            ((has("target") ^ has("pins")) || (unchecked && !has("target") && !has("pins")))
                && params
                    .get("target")
                    .is_none_or(|v| v.as_str().is_some() || v.get("selection").is_some())
        }
        "isolated" => unchecked || has("nets"),
        "inside_ring" => unchecked || (has("devices") && has("ring")),
        "symmetric" => {
            (unchecked || has("axis"))
                && match params.get("target") {
                    None => unchecked,
                    Some(v) => v.get("selection").is_some() || v.get("layer").is_some(),
                }
        }
        "param_match" => {
            (supplied("device_name") && !has("actual") && !has("expected"))
                || (!has("device_name")
                    && !has("target_netlist_dev")
                    && supplied("param_name")
                    && has("actual")
                    && has("expected"))
        }
        "width" | "space" | "enclosure" => {
            let d = required(params, "d")?.exact(limits.exact)?;
            if class == "enclosure" {
                (unchecked || (has("outer") && has("inner"))) && d >= Num::ZERO
            } else {
                d.is_positive()
                    && match (has("layer"), has("target"), has("target_a"), has("target_b")) {
                        (true, false, false, false) => true,
                        (false, false, false, false) => unchecked && !has("window"),
                        (false, true, false, false) => {
                            !has("window") && params["target"].get("selection").is_some()
                        }
                        (false, false, true, true) => !has("window") && class == "space",
                        _ => false,
                    }
            }
        }
        "area" => {
            let min_a = params
                .get("min_area")
                .filter(|v| present(v))
                .map(|v| v.exact(limits.exact))
                .transpose()?;
            let max_a = params
                .get("max_area")
                .filter(|v| present(v))
                .map(|v| v.exact(limits.exact))
                .transpose()?;
            let bounds_ok = (min_a.is_some() || max_a.is_some())
                && min_a.as_ref().is_none_or(|n| *n >= Num::ZERO)
                && max_a.as_ref().is_none_or(Num::is_positive)
                && match (&min_a, &max_a) {
                    (Some(lo), Some(hi)) => lo <= hi,
                    _ => true,
                };
            let target_ok = match params.get("target") {
                None => unchecked && !supplied("window"),
                Some(v) if v.get("layer").is_some() => true,
                Some(v) if v.get("selection").is_some() => !supplied("window"),
                _ => false,
            };
            bounds_ok && target_ok
        }
        _ => false,
    };
    ensure(valid, "missing assertion parameter")
}

// Waiver filters are partial and admit bare layers, not arbitrary assertion overloads.
pub(super) fn waiver(
    row: &Object,
    roots: Option<&std::collections::BTreeSet<&str>>,
    limits: Limits,
) -> Result {
    let target = present(&row["target"]);
    let resolved =
        row["target"].as_str().is_some_and(|s| s.starts_with("./") || s.starts_with('@'));
    ensure(resolved == present(&row["resolved_target"]), "waiver resolution mismatch")?;
    if let Some(resolution) = row["resolved_target"].as_object() {
        let root = text(&resolution["root"])?;
        let file = text(&resolution["file"])?;
        assembly::id(root)?;
        ensure(roots.is_none_or(|ids| ids.contains(root)), "unknown waiver root")?;
        assembly::relative(file, true)?;
        ensure(
            file.ends_with(".lyk")
                && !text(&resolution["cell"])?.is_empty()
                && !text(&resolution["assert_name"])?.is_empty(),
            "invalid waiver resolution",
        )?;
    }
    ensure(target ^ present(&row["cls"]), "waiver target or class")?;
    let Some(filters) = row["params"].as_object() else { return Ok(()) };
    if target {
        // The reference annotates absent parameters as an empty map.
        return ensure(filters.is_empty(), "target waiver filters");
    }
    let class = text(&row["cls"])?;
    let allowed: &[&str] = match class {
        "keepout" => &["layer", "region", "scope"],
        "width" | "space" => &["layer", "d", "window", "expect"],
        "enclosure" => &["outer", "inner", "d", "expect"],
        "area" => &["target", "min_area", "max_area", "window", "expect"],
        "symmetric" => &["target", "axis", "expect"],
        "inside_ring" => &["ring", "expect"],
        "connected" => &["target", "expect"],
        "param_match" => &["param_name", "actual", "expected", "device_name", "expect"],
        "isolated" | "count" => &["expect"],
        _ => return Err(Invalid("waiver class")),
    };
    for (k, v) in filters {
        ensure(allowed.contains(&k.as_str()), "unexpected waiver filter")?;
        let ok = match k.as_str() {
            "d" => {
                let d = v.exact(limits.exact)?;
                d.is_positive() || (class == "enclosure" && d.is_zero())
            }
            "min_area" => v.exact(limits.exact)? >= Num::ZERO,
            "max_area" => v.exact(limits.exact)?.is_positive(),
            "target" if class == "connected" => v.as_str().is_some(),
            "outer" | "inner" | "target" | "ring" => v.get("layer").is_some(),
            "actual" | "expected" | "window" => true,
            _ => present(v),
        };
        ensure(ok, "invalid waiver filter")?;
    }
    if class == "area"
        && let (Some(lo), Some(hi)) = (filters.get("min_area"), filters.get("max_area"))
    {
        ensure(lo.exact(limits.exact)? <= hi.exact(limits.exact)?, "invalid waiver filter")?;
    }
    Ok(())
}
