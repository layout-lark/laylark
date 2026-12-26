use super::*;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default)]
struct Site<'a> {
    rec: Option<&'a Value>,
    exec: u64,
    skipped: u64,
    instances: u64,
    unvisited: u64,
    states: [u64; 4],
    names: Vec<String>,
}
type Key<'a> = (metadata::Location<'a>, waivers::Owner<'a>);
fn key<'a>(a: &'a Value, source: &'a Value) -> Result<Key<'a>> {
    Ok((metadata::loc(field(a, "loc")?)?, waivers::owner(source)?))
}
pub(super) fn states(n: [u64; 4]) -> Result<Value> {
    object([
        ("satisfied", int(n[0])),
        ("violation", int(n[1])),
        ("unchecked", int(n[2])),
        ("waived", int(n[3])),
    ])
}
pub(super) fn counts(
    c: &mut GeomContext,
    ctx: Context<'_>,
    instances: &[Value],
    diag: Option<&Value>,
) -> Result<(Value, Value)> {
    let mut sites = BTreeMap::<Key<'_>, Site<'_>>::new();
    let mut skipped = 0;
    let mut expected = 0;
    let mut classes = Vec::new();
    let mut names = Vec::new();
    let mut totals = [0; 4];
    c.work(ctx.cells.len() as u64)?;
    let mut reachable = BTreeSet::new();
    let mut scheduled = instances.iter();
    for (id, e) in ctx.trace.entries.iter().enumerate() {
        c.work(1)?;
        let row = ctx.cells[e.cell].row;
        let skip = id != 0 && ctx.trace.level != CheckLevel::Full;
        let first = reachable.insert(string(field(row, "gen_id")?)?);
        for a in arr(field(row, "assertions")?)? {
            c.work(1)?;
            let site = sites.entry(key(a, field(row, "cell_source")?)?).or_default();
            site.rec.get_or_insert(a);
            if first {
                site.exec = checked(site.exec, 1)?;
                if let Some(n) = optional(a, "name") {
                    c.work(n.len() as u64)?;
                    push(&mut site.names, text(n)?)?
                }
            }
            if skip {
                skipped = checked(skipped, 1)?;
                site.skipped = checked(site.skipped, 1)?;
                continue;
            }
            expected = checked(expected, 1)?;
            if diag.is_some() {
                // A deterministic abort discards every provisional verdict.
                // Enumeration has still established the complete schedule.
                site.unvisited = checked(site.unvisited, 1)?;
                continue;
            }
            // assess publishes scheduled instances in this same occurrence order.
            let i = scheduled.next().ok_or(Invalid("missing instance"))?;
            let s = match optional(i, "status") {
                Some("satisfied") => 0,
                Some("violation") => 1,
                Some("unchecked") => 2,
                Some("waived") => 3,
                _ => return Err(Invalid("status")),
            };
            site.instances = checked(site.instances, 1)?;
            site.states[s] = checked(site.states[s], 1)?;
            totals[s] = checked(totals[s], 1)?;
            push(&mut classes, text(string(field(i, "cls")?)?)?)?;
            if let Some(n) = optional(i, "name") {
                c.work(n.len() as u64)?;
                push(&mut names, text(n)?)?
            }
        }
    }
    // The global E.3 table is authoritative. A sibling generation of
    // the same lexical cell may never have called the helper at this site.
    for a in
        arr(ctx.evidence.fields().get("unexecuted_assertions").ok_or(Invalid("statements"))?)?
    {
        c.work(1)?;
        if reachable.contains(string(field(a, "gen_id")?)?) {
            sites.entry(key(a, field(a, "cell_source")?)?).or_default().rec.get_or_insert(a);
        }
    }
    let mut rows = Vec::new();
    let mut unexecuted = 0;
    for s in sites.into_values() {
        c.work(1)?;
        if s.exec == 0 {
            unexecuted = checked(unexecuted, 1)?
        }
        let a = s.rec.ok_or(Invalid("site"))?;
        let names = unique(c, s.names)?;
        let name = match arr(&names)? {
            [] => copy_value(c, field(a, "name")?)?,
            [name] => copy_value(c, name)?,
            _ => Value::Null,
        };
        push(
            &mut rows,
            object([
                ("cls", copy_value(c, field(a, "cls")?)?),
                ("loc", copy_value(c, field(a, "loc")?)?),
                ("name", name),
                ("names", names),
                ("exec_count", int(s.exec)),
                ("instance_count", int(s.instances)),
                ("skipped_count", int(s.skipped)),
                ("state_counts", states(s.states)?),
                ("unvisited_count", int(s.unvisited)),
                ("unexecuted", Value::Bool(s.exec == 0)),
            ])?,
        )?;
    }
    let summary = object([
        ("check_level", level_value(ctx.trace.level)?),
        ("expected_instances", int(expected)),
        ("completed_instances", int(instances.len() as u64)),
        (
            "unvisited_instances",
            int(expected.checked_sub(instances.len() as u64).ok_or(Invalid("instance count"))?),
        ),
        ("skipped_subcell_assertions", int(skipped)),
        (
            "abort_location",
            if let Some(d) = diag { copy_value(c, field(d, "loc")?)? } else { Value::Null },
        ),
        ("state_counts", states(totals)?),
        ("unexecuted_statements", int(unexecuted)),
        ("covered_classes", unique(c, classes)?),
        ("covered_named_assertions", unique(c, names)?),
    ])?;
    Ok((summary, Value::Array(rows)))
}
pub(super) fn policy(decisions: Vec<Value>) -> Result<Value> {
    object([
        ("name", vstr("logical-dag")?),
        ("version", int(1)),
        ("threshold", int(64)),
        ("saturation", int(65)),
        ("thresholds", object([("complexity", int(64)), ("saturation", int(65))])?),
        (
            "metric",
            vstr(
                "generation + source shapes + pins + devices + references weighted by array size",
            )?,
        ),
        ("decisions", Value::Array(decisions)),
    ])
}
pub(super) fn merge(c: &mut GeomContext, out: &mut Vec<Value>, v: Value) -> Result<()> {
    for other in out.iter_mut() {
        c.work(1)?;
        if ["parent_gen_id", "place_seq", "target_gen_id", "multiplicity", "complexity", "decision"]
            .iter()
            .all(|k| v.get(k) == other.get(k))
        {
            let n = checked(
                unsigned(field(other, "occurrences")?)?,
                unsigned(field(&v, "occurrences")?)?,
            )?;
            return set(other, "occurrences", int(n));
        }
    }
    push(out, v)
}
pub(super) fn expansion(
    c: &mut GeomContext,
    trace: &Trace,
    generations: &[Value],
    global: &mut Vec<Value>,
) -> Result<Value> {
    let mut max = 0;
    let mut hidden = 0;
    let mut count = 0;
    c.work(checked(generations.len() as u64, trace.entries.len() as u64)?)?;
    let mut seen = flags(generations.len())?;
    for e in &trace.entries {
        if !e.hidden {
            max = max.max(e.depth);
            let visited = seen.get_mut(e.cell).ok_or(Invalid("generation index"))?;
            if !*visited {
                count = checked(count, 1)?;
                *visited = true
            }
        }
    }
    let mut out = Vec::new();
    let mut decisions = Vec::new();
    for d in &trace.decisions {
        c.work(1)?;
        push(&mut decisions, d)?
    }
    sort_work(c, decisions.len())?;
    decisions.sort_unstable_by_key(|d| (d.parent, std::cmp::Reverse(d.ordinal)));
    for d in decisions {
        let p = index(d.parent)?;
        c.work(1)?;
        let entry = trace.entries.get(p).ok_or(Invalid("decision parent"))?;
        let parent = generations.get(entry.cell).ok_or(Invalid("decision generation"))?;
        let placement = arr(field(parent, "placements")?)?
            .get(d.ordinal)
            .ok_or(Invalid("decision placement"))?;
        let action = match d.action {
            Action::Forced => "forced",
            Action::Expanded => "expanded",
            Action::Hidden => {
                hidden = checked(hidden, d.copies)?;
                "hidden"
            }
        };
        let entry = object([
            ("parent_gen_id", copy_value(c, field(parent, "gen_id")?)?),
            ("target_gen_id", copy_value(c, field(placement, "target_gen_id")?)?),
            ("place_seq", int(d.placement)),
            ("multiplicity", int(d.copies)),
            ("complexity", int(d.complexity)),
            ("decision", vstr(action)?),
            ("occurrences", int(1)),
        ])?;
        merge(c, &mut out, entry)?;
    }
    for d in &out {
        let v = copy_value(c, d)?;
        merge(c, global, v)?
    }
    object([
        ("expanded_generations", int(count)),
        ("truncated_placements", int(hidden)),
        ("max_expanded_depth", int(max)),
        ("decisions", Value::Array(out)),
    ])
}
