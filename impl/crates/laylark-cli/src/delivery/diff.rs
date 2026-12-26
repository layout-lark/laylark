//! Compare E.4.2 identities independently of display order. Use one geometry
//! meter for every contour comparison in the pair of reports.
use super::*;
use laylark_geom::{ContourInput, GeomContext, Point, Region};
use std::collections::{BTreeMap, BTreeSet};

fn malformed() -> Failure {
    Failure::usage("invalid check report geometry")
}
fn ring(v: &Value) -> Result<Vec<Point>, Failure> {
    let coord =
        |v: &Value| v.exact(laylark_evidence::Limits::default().exact).map_err(|_| malformed());
    let mut result = Vec::new();
    for p in v.as_array().ok_or_else(malformed)? {
        let [x, y] = p.as_array().ok_or_else(malformed)? else {
            return Err(malformed());
        };
        result.push(Point::new(coord(x)?, coord(y)?));
    }
    Ok(result)
}
fn geom(e: laylark_geom::GeomError) -> Failure {
    checker::error(laylark_check::Error::Geometry(e))
}
fn region(c: &mut GeomContext, items: &[Value]) -> Result<Region, Failure> {
    let mut r = Region::default();
    for item in items {
        let outer = ring(item.get("outer").ok_or_else(malformed)?)?;
        let holes = item
            .get("holes")
            .and_then(Value::as_array)
            .ok_or_else(malformed)?
            .iter()
            .map(ring)
            .collect::<Result<Vec<_>, _>>()?;
        let refs = holes.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let component = Region::from_components(c, &[ContourInput { outer: &outer, holes: &refs }])
            .map_err(geom)?;
        r = r.union(c, &component).map_err(geom)?;
    }
    Ok(r)
}
fn index<'a>(rows: &'a [Value], id: &str) -> Result<BTreeMap<&'a str, &'a Value>, Failure> {
    let mut map = BTreeMap::new();
    for row in rows {
        let identity =
            if id == "logical_root_id" { row.get("check_top").ok_or_else(malformed)? } else { row };
        if map.insert(field(identity, id)?, row).is_some() {
            return Err(Failure::usage("duplicate report identity"));
        }
    }
    Ok(map)
}
type Statement<'a> =
    (Option<&'a str>, Option<&'a str>, Option<u64>, Option<u64>, Option<&'a str>, Option<&'a str>);
fn statement(v: &Value) -> Statement<'_> {
    let loc = |key| v.get("loc")?.get(key);
    (
        loc("root").and_then(Value::as_str),
        loc("file").and_then(Value::as_str),
        loc("line").and_then(Value::as_u64),
        loc("col").and_then(Value::as_u64),
        v.get("cls").and_then(Value::as_str),
        v.get("name").and_then(Value::as_str),
    )
}

// Project only E.4.2 rows. Identically named keys inside user parameters
// and the ordered evaluation records of section 17.2 retain their meaning.
pub(super) fn normalize_top(top: &mut Object) {
    top.remove("ports");
    if let Some(Value::Array(rows)) = top.get_mut("by_statement") {
        for row in rows.iter_mut() {
            if let Value::Object(fields) = row {
                fields.remove("names");
            }
        }
        rows.sort_unstable_by(|a, b| statement(a).cmp(&statement(b)));
        // Value's Debug writer emits compact JSON in key order. Materialize
        // the full normalized key only for repeated statement identities.
        for group in rows.chunk_by_mut(|a, b| statement(a) == statement(b)) {
            if group.len() > 1 {
                group.sort_by_cached_key(|row| format!("{row:?}"));
            }
        }
    }
    // E.4 defines sort_key on violation units and separately on audit copies.
    for (owners, children) in [("instances", "violations"), ("waivers", "suppressed_geometry")] {
        let Some(Value::Array(items)) = top.get_mut(owners) else {
            continue;
        };
        for item in items {
            if let Value::Object(fields) = item
                && let Some(Value::Array(units)) = fields.get_mut(children)
            {
                for unit in units {
                    if let Value::Object(fields) = unit {
                        fields.remove("sort_key");
                    }
                }
            }
        }
    }
}

fn same(c: &mut GeomContext, x: &Value, y: &Value) -> Result<bool, Failure> {
    let mut stack = vec![("tops", x, y)];
    while let Some((key, a, b)) = stack.pop() {
        match (a, b) {
            (Value::Object(left), Value::Object(right)) => {
                if left.keys().ne(right.keys()) {
                    return Ok(false);
                }
                for (k, v) in left {
                    stack.push((k, v, &right[k]));
                }
            }
            (Value::Array(left), Value::Array(right)) => {
                if matches!(key, "contours" | "region")
                    && left
                        .first()
                        .or_else(|| right.first())
                        .is_some_and(|v| v.get("outer").is_some())
                {
                    if left != right {
                        let l = region(c, left)?;
                        let r = region(c, right)?;
                        if !l.xor(c, &r).map_err(geom)?.is_empty(c).map_err(geom)? {
                            return Ok(false);
                        }
                    }
                    continue;
                }
                if left.len() != right.len() {
                    return Ok(false);
                }
                let id = match key {
                    "tops" => "logical_root_id",
                    "instances" => "instance_id",
                    "violations" => "unit_id",
                    "waivers" => "waiver_id",
                    _ => {
                        stack.extend(left.iter().zip(right).map(|(l, r)| ("", l, r)));
                        continue;
                    }
                };
                if key == "tops"
                    && left.iter().chain(right).any(|v| v.get("check_top") == Some(&Value::Null))
                {
                    stack.extend(left.iter().zip(right).map(|(l, r)| ("", l, r)));
                    continue;
                }
                let l = index(left, id)?;
                let r = index(right, id)?;
                for (k, v) in l {
                    let Some(other) = r.get(k) else {
                        return Ok(false);
                    };
                    stack.push(("", v, *other));
                }
            }
            _ if a != b => return Ok(false),
            _ => {}
        }
    }
    Ok(true)
}

pub(super) fn differences<'a>(
    x: &'a Object,
    y: &'a Object,
) -> Result<BTreeSet<&'a String>, Failure> {
    let mut c = GeomContext::new(Default::default());
    let mut diff = BTreeSet::new();
    for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
        if x.get(k) == y.get(k) {
            continue;
        }
        if k == "tops"
            && let (Some(a), Some(b)) = (x.get(k), y.get(k))
            && same(&mut c, a, b)?
        {
            continue;
        }
        diff.insert(k);
    }
    Ok(diff)
}

#[test]
fn alternate_contour_starts_compare_as_point_sets() {
    let pt = |x: i64, y: i64| {
        Value::Array(vec![
            Value::from(&laylark_num::Num::from(x)),
            Value::from(&laylark_num::Num::from(y)),
        ])
    };
    let shape = |points: Vec<Value>| {
        Value::Array(vec![Value::Object(Object::from([
            (
                "check_top".into(),
                Value::Object(Object::from([("logical_root_id".into(), Value::from("root:0"))])),
            ),
            (
                "contours".into(),
                Value::Array(vec![Value::Object(Object::from([
                    ("outer".into(), Value::Array(points)),
                    ("holes".into(), Value::Array(vec![])),
                ]))]),
            ),
        ]))])
    };
    let a = shape(vec![pt(0, 0), pt(1, 0), pt(0, 1)]);
    let b = shape(vec![pt(0, 1), pt(0, 0), pt(1, 0)]);
    let d = shape(vec![pt(0, 1), pt(0, 0), pt(2, 0)]);
    let c = &mut GeomContext::new(Default::default());
    assert_eq!(same(c, &a, &b).ok(), Some(true));
    assert_eq!(same(c, &a, &d).ok(), Some(false));
}
