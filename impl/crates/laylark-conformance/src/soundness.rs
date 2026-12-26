//! Cross-check definite root assertions against full, after each level has
//! independently passed the manifest. See conformance/tools/check_levels.py.
use super::{Json, audit::*};
use std::collections::BTreeMap;

type Site<'a> = (&'a str, &'a str, &'a str, u64, u64, u64);

fn roots(top: &Json) -> Audit<BTreeMap<Site<'_>, &Json>> {
    let mut rows = BTreeMap::new();
    for row in top.rows("instances")? {
        if !row.rows("path")?.is_empty() {
            continue;
        }
        let loc = row.at("loc")?;
        let key = (
            row.name("name")?,
            loc.name("root")?,
            loc.name("file")?,
            loc.at("line")?.num()?,
            loc.at("col")?.num()?,
            row.at("exec_seq")?.num()?,
        );
        if rows.insert(key, row).is_some() {
            return Err("duplicate root site".into());
        }
    }
    Ok(rows)
}

fn units(row: &Json) -> Audit<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    for unit in row.rows("violations")? {
        let fields = ["unit_key", "geometry", "bbox", "area"]
            .into_iter()
            .map(|k| unit.at(k).cloned())
            .collect::<Audit<Vec<_>>>()?;
        *counts.entry(Json::Array(fields).encode().map_err(debug)?).or_default() += 1;
    }
    Ok(counts)
}

pub(super) fn verify(partial: &Json, full: &Json) -> Audit {
    for top in partial.rows("tops")? {
        let id = top.at("check_top")?.name("logical_root_id")?;
        let other = full
            .rows("tops")?
            .iter()
            .find(|t| t.at("check_top").and_then(|v| v.name("logical_root_id")) == Ok(id))
            .ok_or("missing full root")?;
        if !top.flag("completed") || !other.flag("completed") {
            continue;
        }
        let actual = roots(top)?;
        let reference = roots(other)?;
        if actual.keys().ne(reference.keys()) {
            return Err("root sites differ".into());
        }
        for (key, row) in actual {
            let target = reference[&key];
            if row.name("status")? != "unchecked" {
                target.is("status", row.at("status")?)?;
            }
            if row.name("selected_exact") != Ok("unknown") {
                target.is("selected_exact", row.at("selected_exact")?)?;
            }
            let available = units(target)?;
            for (unit, n) in units(row)? {
                if available.get(&unit).copied().unwrap_or(0) < n {
                    return Err(format!("{key:?}: confirmed unit absent from full"));
                }
            }
        }
    }
    Ok(())
}

#[test]
fn partial_cannot_invent_a_definite_result_or_duplicate_a_unit() {
    let data = r#"{"tops":[{"check_top":{"logical_root_id":"r"},"completed":true,"instances":[{
        "path":[],"name":"n","loc":{"root":"app","file":"m","line":1,"col":1},"exec_seq":0,
        "status":"violation","selected_exact":1,"violations":[UNIT]}]}]}"#;
    let unit = r#"{"unit_key":[],"geometry":null,"bbox":null,"area":null}"#;
    let full = Json::parse(&data.replace("UNIT", unit)).unwrap();
    verify(&full, &full).unwrap();
    for changed in [
        data.replace("violation\"", "satisfied\""),
        data.replace("exact\":1", "exact\":2"),
        data.replace("UNIT", "UNIT,UNIT"),
    ] {
        let partial = Json::parse(&changed.replace("UNIT", unit)).unwrap();
        assert!(verify(&partial, &full).is_err());
    }
}
