//! Recompute logical-dag v1 on compressed occurrences, independently per root.
use super::{Json, audit::*};
use std::collections::{BTreeMap, BTreeSet};

type Nodes<'a> = BTreeMap<&'a str, &'a Json>;
type Edge<'a> = (&'a str, u64, &'a str, u64, u64, &'a str);
type Decisions<'a> = BTreeMap<Edge<'a>, u64>;

fn copies(p: &Json) -> Audit<u64> {
    let a = p.at("aref")?;
    if a == &Json::Null {
        return Ok(1);
    }
    a.at("rows")?.num()?.checked_mul(a.at("cols")?.num()?).ok_or("array size".into())
}
fn scores<'a>(nodes: &Nodes<'a>) -> Audit<BTreeMap<&'a str, u64>> {
    let mut known = BTreeMap::new();
    while known.len() != nodes.len() {
        let before = known.len();
        'node: for (&key, g) in nodes {
            if known.contains_key(key) {
                continue;
            }
            let mut s = 1
                + g.at("source_shape_count")?.num()?
                + g.rows("pins")?.len() as u64
                + g.rows("devices")?.len() as u64;
            for p in g.rows("placements")? {
                let Some(child) = known.get(p.name("target_gen_id")?) else { continue 'node };
                s = s.saturating_add(copies(p)?.saturating_mul(1 + child));
            }
            known.insert(key, s.min(65));
        }
        if known.len() == before {
            return Err("generation cycle or missing child".into());
        }
    }
    Ok(known)
}
fn decisions(report: &Json, expected: &Decisions<'_>) -> Audit {
    let mut actual = BTreeMap::new();
    for d in report.rows("decisions")? {
        let key = (
            d.name("parent_gen_id")?,
            d.at("place_seq")?.num()?,
            d.name("target_gen_id")?,
            d.at("multiplicity")?.num()?,
            d.at("complexity")?.num()?,
            d.name("decision")?,
        );
        if actual.insert(key, d.at("occurrences")?.num()?).is_some() {
            return Err("duplicate auto edge".into());
        }
    }
    if &actual != expected {
        return Err("auto decisions".into());
    }
    Ok(())
}

pub(super) fn verify(report: &Json, evidence: &Json) -> Audit {
    let policy = report.at("auto_policy")?;
    policy.is("name", &Json::String("logical-dag".into()))?;
    policy.is("version", &count(1))?;
    policy.is("threshold", &count(64))?;
    policy.is("saturation", &count(65))?;
    policy.at("thresholds")?.is("complexity", &count(64))?;
    policy.at("thresholds")?.is("saturation", &count(65))?;
    if policy.name("metric")?.is_empty() {
        return Err("missing metric".into());
    }
    let mut nodes = Nodes::new();
    for g in evidence.rows("generations")? {
        nodes.insert(g.name("gen_id")?, g);
    }
    let scores = scores(&nodes)?;
    let mut all = Decisions::new();
    for (top, root) in report.rows("tops")?.iter().zip(evidence.rows("logical_roots")?) {
        let mut level = BTreeMap::from([(root.name("gen_id")?, 1_u64)]);
        let mut seen = BTreeSet::new();
        let mut edges = Decisions::new();
        let (mut hidden, mut depth) = (0_u64, 0_u64);
        while !level.is_empty() {
            let mut next = BTreeMap::new();
            for (parent, n) in level {
                seen.insert(parent);
                for p in nodes.get(parent).ok_or("unknown root")?.rows("placements")? {
                    let child = p.name("target_gen_id")?;
                    let mult = copies(p)?;
                    let cost = mult.saturating_mul(scores[child]).min(65);
                    let action = if nodes[child].flag("check_flatten") {
                        "forced"
                    } else if cost <= 64 {
                        "expanded"
                    } else {
                        "hidden"
                    };
                    let edge = (parent, p.at("place_seq")?.num()?, child, mult, cost, action);
                    *edges.entry(edge).or_default() += n;
                    *all.entry(edge).or_default() += n;
                    let instances = n.checked_mul(mult).ok_or("too many occurrences")?;
                    if action == "hidden" {
                        hidden = hidden.checked_add(instances).ok_or("hidden count")?;
                    } else {
                        *next.entry(child).or_insert(0_u64) += instances;
                    }
                }
            }
            if !next.is_empty() {
                depth += 1;
            }
            level = next;
        }
        let summary = top.at("auto_expansion_summary")?;
        summary.is("expanded_generations", &count(seen.len()))?;
        summary.is("truncated_placements", &count(hidden))?;
        summary.is("max_expanded_depth", &count(depth))?;
        decisions(summary, &edges)?;
    }
    decisions(policy, &all)
}
