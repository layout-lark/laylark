//! Compare the logical E.3 declarations before checking assertion outcomes.
use super::{Json, audit::*};
use laylark_check::{self as check, CheckLevel, Request};
use std::collections::BTreeMap;

fn layer_bounds(gen_row: &Json) -> Audit<BTreeMap<String, Json>> {
    let mut layers = BTreeMap::new();
    let env = gen_row.at("content_envelope")?;
    for layer in env.rows("by_layer")? {
        let [l, d] = layer.rows("layer")? else { return Err("layer pair".into()) };
        let key = format!("{},{}", l.encode().map_err(debug)?, d.num()?);
        if layers.insert(key, coordinates(layer.at("bounds")?)?).is_some() {
            return Err("duplicate physical layer".into());
        }
    }
    Ok(layers)
}

fn generation(name: &str, gen_row: &Json, case: &Json) -> Audit {
    let env = gen_row.at("content_envelope")?;
    let layers = layer_bounds(gen_row)?;
    if let Some(w) = case.opt("flags").and_then(|items| items.opt(name)) {
        gen_row.is("check_flatten", w)?;
    }
    if let Some(w) = case.opt("owners").and_then(|items| items.opt(name)) {
        same("method owner", gen_row.at("cell_source")?.at("cell")?, w)?;
    }
    if let Some(envelopes) = case.opt("envelopes") {
        let want = envelopes.at(name)?;
        for field in ["declared_bbox", "bounds"] {
            same(field, &coordinates(gen_row.at(field)?)?, &coordinates(want.at(field)?)?)?;
        }
        let Json::Object(expected) = want.at("layers")? else { return Err("layers".into()) };
        if layers.len() != expected.len() {
            return Err("layer count".into());
        }
        for (k, v) in expected {
            same(k, layers.get(k).ok_or("missing layer")?, &coordinates(v)?)?;
        }
        let special = gen_row.rows("special_layer_shapes")?;
        let mut actual = vec![];
        for item in special {
            if !item.rows("shapes")?.is_empty() {
                actual.push(format!(
                    "{},{}",
                    item.at("layer")?.encode().map_err(debug)?,
                    item.at("datatype")?.num()?
                ));
            }
        }
        actual.sort();
        if actual.iter().ne(expected.keys().filter(|k| k.starts_with('-'))) {
            return Err("special layers".into());
        }
    }
    if let Some(names) = case.opt("unknown_envelopes")
        && names.list()?.iter().any(|v| v.text() == Ok(name))
    {
        let unknown = Json::String("unknown".into());
        env.is("overall", &unknown)?;
        if layers.len() != 1 || layers.get("1,0") != Some(&unknown) {
            return Err("unknown extent".into());
        }
        return Ok(());
    }
    if name == "child"
        && let Some(bounds) = case.opt("child_content")
    {
        let expected = coordinates(bounds)?;
        same("child overall", &coordinates(env.at("overall")?)?, &expected)?;
        let actual = layers.iter().filter(|(_, v)| **v != Json::Null).collect::<Vec<_>>();
        if actual.len() != usize::from(expected != Json::Null)
            || actual.iter().any(|(k, v)| k.as_str() != "1,0" || **v != expected)
        {
            return Err("child layer bounds".into());
        }
    }
    // Appendix E.3 allows an uncomputable projected extent (e.g. a 45-degree
    // child). A finite parent bound must never hide an unknown layer.
    if layers.values().any(|v| v.text() == Ok("unknown")) {
        return env.is("overall", &Json::String("unknown".into()));
    }
    // The per-layer envelope excludes points with no area.
    let mut union: Option<Vec<laylark_num::Num>> = None;
    for b in layers.values().filter(|v| **v != Json::Null) {
        let xy = b
            .list()?
            .iter()
            .map(|v| super::reference::exact(v.text()?))
            .collect::<Audit<Vec<_>>>()?;
        if xy.len() != 4 {
            return Err("bounds".into());
        }
        if let Some(total) = &mut union {
            for (i, n) in xy.into_iter().enumerate() {
                if (i < 2 && n < total[i]) || (i >= 2 && n > total[i]) {
                    total[i] = n;
                }
            }
        } else {
            union = Some(xy);
        }
    }
    if let Some(xy) = union {
        for (i, v) in env.rows("overall")?.iter().enumerate() {
            if xy.get(i) != Some(&super::reference::exact(v.name("text")?)?) {
                return Err("overall extent".into());
            }
        }
    } else {
        env.is("overall", &Json::Null)?;
    }
    Ok(())
}

pub(super) fn verify(doc: &Json, case: &Json, req: Request<'_>) -> Audit {
    let mut names = Vec::new();
    let mut obs = vec![];
    for g in doc.rows("generations")? {
        let name = g.at("final_strname")?.name("utf8")?;
        names.push(name);
        obs.extend(g.rows("obstructions")?);
        generation(name, g, case)?;
    }
    for field in ["flags", "owners", "envelopes"] {
        if let Some(Json::Object(items)) = case.opt(field)
            && (items.keys().any(|k| !names.contains(&k.as_str()))
                || field == "envelopes" && items.len() != names.len())
        {
            return Err(format!("{field} generation names"));
        }
    }
    if let Some(items) = case.opt("unknown_envelopes") {
        for item in items.list()? {
            if !names.contains(&item.text()?) {
                return Err("missing unknown envelope".into());
            }
        }
    }
    if case.opt("child_content").is_some() && !names.contains(&"child") {
        return Err("missing child".into());
    }
    if let Some(layer) = case.opt("obstruction_layer") {
        let [item] = obs.as_slice() else { return Err("obstruction count".into()) };
        item.is("layer", layer)?;
        if item.rows("region")?.is_empty() {
            return Err("empty obstruction".into());
        }
    }
    if let Some(expected) = case.opt("components") {
        let graph = check::extract(req).map_err(debug)?.connectivity.known;
        let mut components = graph
            .components
            .into_iter()
            .map(|c| c.labels)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>();
        for labels in &mut components {
            labels.sort();
        }
        components.sort();
        let actual = Json::Array(
            components
                .into_iter()
                .map(|v| Json::Array(v.into_iter().map(Json::String).collect()))
                .collect(),
        );
        same("components", &actual, expected)?;
    }
    if case.flag("reject_flatten") {
        let Json::Object(mut damaged) = doc.clone() else { return Err("E.3 object".into()) };
        let Some(Json::Array(rows)) = damaged.get_mut("generations") else {
            return Err("generations".into());
        };
        let Some(Json::Object(last)) = rows.last_mut() else { return Err("generation".into()) };
        last.remove("check_flatten");
        reject(&Json::Object(damaged), req)?;
    }
    if case.flag("reject_missing_inputs") {
        for key in ["lenient_netlist_rounding", "netlist_snapshots", "gen_id"] {
            let Json::Object(mut damaged) = doc.clone() else { return Err("E.3 object".into()) };
            if key == "gen_id" {
                let Some(Json::Array(rows)) = damaged.get_mut("unexecuted_assertions") else {
                    return Err("unexecuted_assertions".into());
                };
                let Some(Json::Object(first)) = rows.first_mut() else {
                    return Err("expected a dead assertion".into());
                };
                first.remove(key).ok_or(key)?;
            } else {
                damaged.remove(key).ok_or(key)?;
            }
            reject(&Json::Object(damaged), req)?;
        }
    }
    if let Some(versions) = case.opt("reject_versions") {
        for v in versions.list()? {
            let Json::Object(mut damaged) = doc.clone() else { return Err("E.3 object".into()) };
            damaged.insert("schema_version".into(), v.clone());
            reject(&Json::Object(damaged), req)?;
        }
    }
    Ok(())
}

fn reject(damaged: &Json, req: Request<'_>) -> Audit {
    let data = damaged.encode().map_err(debug)?;
    let failure =
        check::check_offline(data.as_bytes(), req.gds, None, CheckLevel::Full, req.limits)
            .err()
            .ok_or("accepted damaged E.3")?;
    if !matches!(failure.error, check::Error::InvalidEvidence(_)) {
        return Err("wrong diagnostic for damaged E.3".into());
    }
    let report = parse(&failure.report.ok_or("missing failure report")?.encode())?;
    report.is("completed", &Json::Bool(false))?;
    if report.rows("tops")?.is_empty() {
        return Err("missing invalid_evidence top".into());
    }
    for top in report.rows("tops")? {
        top.is("completed", &Json::Bool(false))?;
        let [diag] = top.rows("diagnostics")? else {
            return Err("missing invalid_evidence diagnostic".into());
        };
        diag.is("code", &Json::String("invalid_evidence".into()))?;
        for field in ["expected_instances", "unvisited_instances", "unexecuted_statements"] {
            top.at("summary")?.is(field, &Json::String("unknown".into()))?;
        }
    }
    Ok(())
}
