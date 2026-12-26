use super::*;
use std::fmt::{self, Write};

// Counting first prevents a small display budget from admitting a large line.
fn emit(out: &mut String, args: fmt::Arguments<'_>, c: &mut GeomContext) -> Result<()> {
    struct Length(u64);
    impl Write for Length {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 = self.0.checked_add(s.len() as u64).ok_or(fmt::Error)?;
            Ok(())
        }
    }
    let mut n = Length(1);
    n.write_fmt(args).map_err(|_| Error::limit("limit:render"))?;
    c.work(n.0)?;
    out.try_reserve(index(n.0)?).map_err(|_| Error::limit("limit:render"))?;
    out.write_fmt(args).map_err(|_| Error::limit("limit:render"))?;
    out.push('\n');
    Ok(())
}
/// Limit violation detail lines. Summaries and the audit remain complete.
#[derive(Clone, Copy, Debug)]
pub struct DisplayLimits {
    pub per_assertion: u64,
    pub total: u64,
    pub work: u64,
}
impl Default for DisplayLimits {
    fn default() -> Self {
        Self { per_assertion: 100, total: 1000, work: 100_000_000 }
    }
}
pub fn report(doc: &CheckReport) -> Result<String> {
    render(doc, DisplayLimits::default())
}
pub fn render(doc: &CheckReport, limits: DisplayLimits) -> Result<String> {
    let c = &mut GeomContext::new(GeomLimits { work: limits.work, ..Default::default() });
    let mut out = String::new();
    let mut remaining = limits.total;
    let mut omitted = 0;
    macro_rules! line {
        ($($args:tt)*) => {emit(&mut out,format_args!($($args)*),c)?}
    }
    line!("{DISCLAIMER}");
    for t in arr(doc.fields().get("tops").ok_or(Invalid("tops"))?)? {
        let s = field(t, "summary")?;
        let get = |c: &mut GeomContext, k| json(c, field(s, k)?);
        let top = json(c, field(t, "check_top")?)?;
        let status =
            if t.get("completed") == Some(&Value::Bool(true)) { "completed" } else { "INCOMPLETE" };
        line!(
            "{top}  {status}  level {}  skipped {}",
            get(c, "check_level")?,
            get(c, "skipped_subcell_assertions")?
        );
        line!(
            "{}  visited {} of {}",
            get(c, "state_counts")?,
            get(c, "completed_instances")?,
            get(c, "expected_instances")?
        );
        for d in arr(field(t, "diagnostics")?)? {
            line!("{}", json(c, d)?)
        }
        for statement in arr(field(t, "by_statement")?)? {
            if statement.get("unexecuted") == Some(&Value::Bool(true)) {
                line!(
                    "  unexecuted {}  {}",
                    string(field(statement, "cls")?)?,
                    json(c, field(statement, "loc")?)?
                )
            }
        }
        for i in arr(field(t, "instances")?)? {
            let units = arr(field(i, "violations")?)?;
            let (root, file, row, col) = metadata::loc(field(i, "loc")?)?;
            let selector = i.get("selected_interval").unwrap_or(field(i, "selected_exact")?);
            line!(
                "  {} {} {}  {root}/{file}:{row}:{col}  {}  selected {}  {} units",
                string(field(i, "status")?)?,
                string(field(i, "cls")?)?,
                optional(i, "name").unwrap_or(""),
                json(c, field(i, "path")?)?,
                json(c, selector)?,
                units.len()
            );
            if let Some(kind) = optional(i, "empty_selection_kind") {
                line!("    {kind}")
            }
            if let Some(n) = i.get("dangling_declarations").and_then(Value::as_u64)
                && n > 0
            {
                line!("    dangling declarations  {n}")
            }
            if let Some(scope) = present(i.get("unchecked_scope")) {
                line!("    unchecked {}", json(c, scope)?)
            }
            let take = limits.per_assertion.min(remaining).min(units.len() as u64);
            for u in &units[..index(take)?] {
                line!(
                    "    {}  {}  {}  waived by {}",
                    string(field(u, "unit_id")?)?,
                    json(c, field(u, "geometry")?)?,
                    json(c, u.get("reason").unwrap_or(&Value::Null))?,
                    json(c, field(u, "waived_by")?)?
                )
            }
            remaining -= take;
            let extra = units.len() as u64 - take;
            if extra > 0 {
                omitted = checked(omitted, extra)?;
                line!("    {extra} omitted")
            }
        }
        for w in arr(field(t, "waivers")?)? {
            let unrestricted =
                if field(w, "scope")?.get("unrestricted_scope") == Some(&Value::Bool(true)) {
                    " UNRESTRICTED"
                } else {
                    ""
                };
            line!(
                "  waiver {}{unrestricted}  {}  hits {}  suppressed {}  overflow {}  unused {}  {}",
                string(field(w, "waiver_id")?)?,
                json(c, field(w, "reason")?)?,
                unsigned(field(w, "hit_count")?)?,
                unsigned(field(w, "suppressed_count")?)?,
                unsigned(field(w, "overflow_count")?)?,
                json(c, field(w, "unused")?)?,
                json(c, field(w, "unused_reason")?)?
            );
        }
    }
    if arr(doc.fields().get("tops").ok_or(Invalid("tops"))?)?.len() > 1 {
        let n = state_totals(doc)?;
        line!(
            "Completed tops  satisfied {}  violation {}  unchecked {}  waived {}",
            n.satisfied,
            n.violation,
            n.unchecked,
            n.waived
        );
    }
    line!("Omitted violation details  {omitted}");
    Ok(out)
}
