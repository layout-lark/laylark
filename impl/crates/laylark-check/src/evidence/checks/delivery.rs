//! E.4 construction after the complete placement and assertion index exists.
use super::*;
use laylark_evidence::Object;
use metadata::Record;
use units::Unit;
use value::*;
fn object<const N: usize>(pairs: [(&str, Value); N]) -> Result<Value> {
    let mut fields = Object::new();
    for (k, v) in pairs {
        fields.insert(text(k)?, v);
    }
    Ok(Value::Object(fields))
}
mod abort;
mod cache;
mod metadata;
mod render;
mod scope;
mod summary;
mod units;
mod value;
mod waivers;
pub use abort::{CheckFailure, CheckResult};
pub use cache::{CacheKey, cache_key, restore_report, store_report};
pub use render::{DisplayLimits, render, report};
pub(super) use value::{append, copy_value, sort_work};
pub(super) use waivers::verify_resolutions;

const DISCLAIMER: &str =
    "Design-intent checks. Final physical and electrical signoff requires official DRC/LVS tools.";
fn vstr(s: &str) -> Result<Value> {
    Ok(Value::String(text(s)?))
}
fn level_value(l: CheckLevel) -> Result<Value> {
    match l {
        CheckLevel::Full => vstr("full"),
        CheckLevel::Auto => vstr("auto"),
        CheckLevel::Depth(n) => Ok(int(n)),
    }
}
struct Item<'a> {
    r: Record<'a>,
    result: Option<Instance>,
    scope: Value,
    extent: Option<Region>,
    units: Vec<Unit>,
}
fn finish_units(c: &mut GeomContext, items: &mut [Item<'_>]) -> Result<()> {
    for item in items {
        c.work(1)?;
        for u in &mut item.units {
            c.work(1)?;
            set(&mut u.doc, "waived_by", unique(c, std::mem::take(&mut u.by))?)?;
        }
    }
    Ok(())
}
fn instance(
    c: &mut GeomContext,
    items: &[Item<'_>],
    a: &Item<'_>,
    ctx: Context<'_>,
) -> Result<Value> {
    let i = a.result.as_ref().ok_or(Invalid("skipped assertion"))?;
    let r = &a.r;
    let mut unwaived = 0;
    let mut violation = false;
    let mut rivals = Vec::new();
    let mut by = Vec::new();
    let mut units = Vec::new();
    for u in &a.units {
        c.work(1)?;
        let ids = arr(field(&u.doc, "waived_by")?)?;
        if ids.is_empty() {
            unwaived = checked(unwaived, 1)?;
            violation |= u.pending.is_empty();
            for &other in &u.pending {
                c.work(1)?;
                let competitor = &items[other];
                let sources = arr(field(&competitor.scope, "sources")?)?;
                if sources.is_empty() {
                    push(
                        &mut rivals,
                        object([
                            ("kind", vstr("unchecked_assertion")?),
                            ("loc", copy_value(c, field(competitor.r.raw, "loc")?)?),
                            ("instance_id", vstr(&competitor.r.id)?),
                        ])?,
                    )?;
                }
                for v in sources {
                    push(&mut rivals, copy_value(c, v)?)?
                }
            }
        }
        for id in ids {
            c.work(string(id)?.len() as u64)?;
            push(&mut by, text(string(id)?)?)?
        }
        push(&mut units, copy_value(c, &u.doc)?)?;
    }
    let mut scope = copy_value(c, &a.scope)?;
    if !rivals.is_empty() {
        if scope == Value::Null {
            scope = object([
                ("reason", vstr("finite waiver quota has unresolved competitors")?),
                ("sources", list([])?),
                ("region", Value::Null),
            ])?
        }
        let Some(Value::Array(sources)) = map(&mut scope)?.get_mut("sources") else {
            return Err(Invalid("rivals"));
        };
        for x in rivals {
            push(sources, x)?
        }
    }
    let status = if violation {
        "violation"
    } else if scope != Value::Null {
        "unchecked"
    } else if units.is_empty() {
        "satisfied"
    } else {
        "waived"
    };
    let selected = match i.selected {
        Selected::Exact(n) => int(n),
        _ => vstr("unknown")?,
    };
    let empty = if i.class == "keepout" && i.selected == Selected::Exact(0) {
        Some("empty_keepout")
    } else {
        i.details.empty
    };
    c.work(ctx.scene.occurrences[r.at].generation.len() as u64)?;
    let mut doc = object([
        ("instance_id", vstr(&r.id)?),
        ("gen_id", vstr(&ctx.scene.occurrences[r.at].generation)?),
        ("loc", copy_value(c, field(r.raw, "loc")?)?),
        ("exec_seq", int(r.seq)),
        ("path", copy_value(c, &r.path)?),
        ("cls", vstr(&i.class)?),
        ("name", copy_value(c, field(r.raw, "name")?)?),
        ("status", vstr(status)?),
        ("selected_exact", selected),
        ("empty_selection_kind", empty.map(vstr).transpose()?.unwrap_or(Value::Null)),
        ("effective_params", copy_value(c, &r.params)?),
        ("unchecked_scope", scope),
        ("confirmed_violation_count", int(units.len() as u64)),
        ("unwaived_violation_count", int(unwaived)),
        ("violations", Value::Array(units)),
        ("waived_by", unique(c, by)?),
    ])?;
    if i.class != "keepout"
        && !(optional(field(&doc, "unchecked_scope")?, "reason")
            == Some("child interface does not prove the required dependency")
            && i.selected == Selected::Unknown)
    {
        set(&mut doc, "selected_unknown", Value::Bool(!matches!(i.selected, Selected::Exact(_))))?;
        if let Selected::Interval(l, h) = i.selected {
            set(&mut doc, "selected_interval", list([int(l), int(h)])?)?
        }
        if matches!(i.class.as_str(), "connected" | "isolated")
            && !matches!(
                i.unchecked,
                Some("selected pins are uncertain" | "pass-through occurrence")
            )
            && !(ctx.trace.level != CheckLevel::Full
                && i.unchecked == Some("missing or truncated connectivity inputs")
                && !ctx.net.missing_rules)
        {
            set(&mut doc, "dangling_declarations", int(i.dangling))?
        }
    }
    Ok(doc)
}
fn assess(
    c: &mut GeomContext,
    ctx: Context<'_>,
    req: &Request<'_>,
    uncertain: bool,
    top: &Value,
) -> Result<Value> {
    c.work(ctx.cells.len() as u64)
        .map_err(|err| Error::from(err).with_stage("assertion").with_root(req.root))?;
    let has_waivers = ctx.cells.iter().any(|cell| {
        cell.row.get("waivers").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
    });
    let mut items = Vec::new();
    let mut waivers = Vec::new();
    let mut diagnostic = None;
    'assess: for (at, e) in ctx.trace.entries.iter().enumerate() {
        c.work(1).map_err(|err| Error::from(err).with_stage("assertion").with_root(req.root))?;
        let here = Context { at, ..ctx };
        let cell = ctx.cells[e.cell].row;
        for raw in arr(field(cell, "waivers")?)? {
            let tag_waiver = |err: Error| {
                err.with_stage("waiver").with_root(req.root).with_loc(present(raw.get("loc")))
            };
            c.work(1).map_err(Error::from).map_err(tag_waiver)?;
            let target = waivers::validate(c, here, raw, req.root).map_err(tag_waiver)?;
            let rec = Record::new(c, here, raw, true).map_err(tag_waiver)?;
            push(&mut waivers, (rec, target)).map_err(tag_waiver)?;
        }
        for (idx, raw) in arr(field(cell, "assertions")?)?.iter().enumerate() {
            let cls_hint = raw.get("cls").and_then(Value::as_str).unwrap_or("");
            let tag_assert = |err: Error| {
                err.with_stage("assertion").with_root(req.root).with_assertion(
                    cls_hint,
                    optional(raw, "name"),
                    present(raw.get("loc")),
                    || here.occurrence_path(),
                )
            };
            c.work(1).map_err(Error::from).map_err(&tag_assert)?;
            let skipped = at > 0 && ctx.trace.level != CheckLevel::Full;
            // The statement index below always walks the full tree. Only a
            // waiver needs the effective parameters of unscheduled rows.
            if skipped && !has_waivers {
                continue;
            }
            let r = Record::new(c, here, raw, false).map_err(&tag_assert)?;
            let result = if skipped {
                None
            } else {
                match here.instance(c, req.root, uncertain, idx, raw) {
                    Ok(i) => Some(i),
                    Err(Error::Diagnostic(d)) if d.code == laylark_diag::codes::E16_2.into() => {
                        diagnostic = Some(scope::abort(c, here, &r, top).map_err(&tag_assert)?);
                        break 'assess;
                    }
                    Err(Error::Diagnostic(d)) if parameters::deferred(&d) => {
                        diagnostic =
                            Some(scope::netlist_abort(c, &r, top, &d).map_err(&tag_assert)?);
                        break 'assess;
                    }
                    Err(e) => return Err(tag_assert(e)),
                }
            };
            let mut units = Vec::new();
            if let Some(i) = &result {
                for j in 0..i.units.len() {
                    c.work(1).map_err(Error::from).map_err(&tag_assert)?;
                    push(&mut units, units::build(c, here, &r, i, j).map_err(&tag_assert)?)
                        .map_err(&tag_assert)?
                }
            }
            let (scope, extent) =
                scope::unchecked(c, here, &r, result.as_ref()).map_err(&tag_assert)?;
            push(&mut items, Item { r, result, scope, extent, units }).map_err(&tag_assert)?;
        }
    }
    let tag_report = |err: Error| err.with_stage("report").with_root(req.root);
    let mut audits = Vec::new();
    let mut unused = Vec::new();
    let mut instances = Vec::new();
    let completed = diagnostic.is_none();
    if completed {
        let mut pending = Vec::new();
        for (w, target) in waivers {
            let w_loc = w.raw.get("loc").filter(|v| !matches!(v, Value::Null)).cloned();
            let tag_waiver =
                |err: Error| err.with_stage("waiver").with_root(req.root).with_loc(w_loc.as_ref());
            c.work(1).map_err(Error::from).map_err(&tag_waiver)?;
            push(
                &mut pending,
                waivers::audit(c, Context { at: w.at, ..ctx }, w, &mut items, target)
                    .map_err(&tag_waiver)?,
            )
            .map_err(&tag_waiver)?;
        }
        finish_units(c, &mut items).map_err(&tag_report)?;
        for a in pending {
            let doc =
                a.finish(c, &items).map_err(|e| e.with_stage("waiver").with_root(req.root))?;
            if field(&doc, "unused")? == &Value::Bool(true) {
                push(&mut unused, copy_value(c, field(&doc, "waiver_id")?).map_err(&tag_report)?)
                    .map_err(&tag_report)?
            }
            push(&mut audits, doc).map_err(&tag_report)?;
        }
        for item in &items {
            c.work(1).map_err(Error::from).map_err(&tag_report)?;
            if item.result.is_some() {
                push(&mut instances, instance(c, &items, item, ctx).map_err(&tag_report)?)
                    .map_err(&tag_report)?
            }
        }
    }
    let (summary, sites) =
        summary::counts(c, ctx, &instances, diagnostic.as_ref()).map_err(&tag_report)?;
    object([
        ("completed", Value::Bool(completed)),
        ("summary", summary),
        ("by_statement", sites),
        ("instances", Value::Array(instances)),
        ("waivers", Value::Array(audits)),
        ("unused_waivers", Value::Array(unused)),
        (
            "diagnostics",
            match diagnostic {
                Some(d) => list([d])?,
                None => list([])?,
            },
        ),
    ])
}

/// Check raw E.3 bytes with their embedded readers. Select all roots with
/// None. Malformed input can produce an incomplete E.4 even before the
/// root list is known. A deterministic check abort is an Ok report whose
/// affected top is incomplete, as for the in-memory functions.
pub fn check_offline(
    bytes: &[u8],
    gds: &[u8],
    root: Option<&str>,
    level: CheckLevel,
    limits: Limits,
) -> CheckResult {
    let request =
        OfflineRequest::decode(bytes, gds, root.unwrap_or_default(), limits).map_err(|error| {
            let report = match error {
                Invalid(message) => abort::undecodable(level, limits, message).ok(),
                _ => None,
            };
            CheckFailure { error, report }
        })?;
    if root.is_some() {
        request.check_with_incomplete(level, None)
    } else {
        request.check_all_with_incomplete(level, None)
    }
}

/// Aggregate final verdicts only. Incomplete tops have no published verdict.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StateCounts {
    pub satisfied: u64,
    pub violation: u64,
    pub unchecked: u64,
    pub waived: u64,
}

pub fn state_totals(report: &CheckReport) -> Result<StateCounts> {
    let mut totals = StateCounts::default();
    for top in arr(report.fields().get("tops").ok_or(Invalid("tops"))?)? {
        if top.get("completed") != Some(&Value::Bool(true)) {
            continue;
        }
        let counts = field(field(top, "summary")?, "state_counts")?;
        let add = |sum, k| checked(sum, unsigned(field(counts, k)?)?);
        totals.satisfied = add(totals.satisfied, "satisfied")?;
        totals.violation = add(totals.violation, "violation")?;
        totals.unchecked = add(totals.unchecked, "unchecked")?;
        totals.waived = add(totals.waived, "waived")?;
    }
    Ok(totals)
}

#[derive(Clone, Copy)]
struct Input<'a> {
    digest: laylark_evidence::Md5Digest,
    views: &'a [(usize, Value)],
}

/// An incoming E.3 file and its exact byte identity. Construct these together
/// so a caller cannot accidentally pair an unrelated digest and document.
pub struct OfflineRequest<'a> {
    document: CheckEvidence,
    views: Vec<(usize, Value)>,
    digest: laylark_evidence::Md5Digest,
    gds: &'a [u8],
    root: &'a str,
    limits: Limits,
}
impl<'a> OfflineRequest<'a> {
    pub fn decode(bytes: &[u8], gds: &'a [u8], root: &'a str, limits: Limits) -> Result<Self> {
        let (document, views) = offline::decode(bytes)?;
        let digest = value::raw_digest(bytes)?;
        Ok(Self { document, views, digest, gds, root, limits })
    }
    fn input(&self) -> Input<'_> {
        Input { digest: self.digest, views: &self.views }
    }
    /// The canonical I-05 document. For split bindings, use this request's
    /// check and cache methods to retain the original bound instance views.
    pub fn evidence(&self) -> &CheckEvidence {
        &self.document
    }
    fn request(&self) -> Request<'_> {
        Request { evidence: &self.document, gds: self.gds, root: self.root, limits: self.limits }
    }
    pub fn check_with(
        &self,
        level: CheckLevel,
        bindings: Option<&dyn BindingSource>,
    ) -> Result<CheckReport> {
        generate(self.request(), level, bindings, false, self.input())
    }
    pub fn check_all(
        &self,
        level: CheckLevel,
        bindings: Option<&dyn BindingSource>,
    ) -> Result<CheckReport> {
        generate(self.request(), level, bindings, true, self.input())
    }
    /// Like check_with, with the raw E.3 digest preserved on abort.
    pub fn check_with_incomplete(
        &self,
        level: CheckLevel,
        bindings: Option<&dyn BindingSource>,
    ) -> CheckResult {
        run(self.request(), level, bindings, Roots::One(self.root), self.input(), true)
    }
    /// Like check_all, retaining completed roots on resource abort.
    pub fn check_all_with_incomplete(
        &self,
        level: CheckLevel,
        bindings: Option<&dyn BindingSource>,
    ) -> CheckResult {
        run(self.request(), level, bindings, Roots::All, self.input(), true)
    }
    /// Check an explicit root set using the original E.3 byte identity.
    pub fn check_roots(
        &self,
        ids: &[&str],
        level: CheckLevel,
        bindings: Option<&dyn BindingSource>,
    ) -> CheckResult {
        let mut req = self.request();
        let selection = Roots::subset(&mut req, ids)?;
        run(req, level, bindings, selection, self.input(), true)
    }
    pub fn cache_key(
        &self,
        level: CheckLevel,
        config: &[u8],
        waivers: &[u8],
        bindings: &[u8],
    ) -> Result<CacheKey<'_>> {
        cache::bind(self.request(), self.input(), level, config, waivers, bindings)
    }
}
fn canonical(req: &Request<'_>) -> Result<Input<'static>> {
    let digest = req.evidence.md5().map_err(|_| Invalid("evidence digest"))?;
    Ok(Input { digest, views: &[] })
}
/// For in-memory evidence emitted by I-05. Use OfflineRequest for incoming files.
pub fn check_assertions(request: Request<'_>, level: CheckLevel) -> Result<CheckReport> {
    check_with(request, level, None)
}
pub fn check_with(
    req: Request<'_>,
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
) -> Result<CheckReport> {
    generate(req, level, bindings, false, canonical(&req)?)
}
/// Evaluate all logical roots in E.3 order. The request's root is ignored.
pub fn check_all(
    req: Request<'_>,
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
) -> Result<CheckReport> {
    generate(req, level, bindings, true, canonical(&req)?)
}
/// Check the configured root and retain an incomplete report on resource abort.
pub fn check_with_incomplete(
    req: Request<'_>,
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
) -> CheckResult {
    run(req, level, bindings, Roots::One(req.root), canonical(&req)?, true)
}

/// Check every logical root in evidence order with a shared budget.
pub fn check_all_with_incomplete(
    req: Request<'_>,
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
) -> CheckResult {
    run(req, level, bindings, Roots::All, canonical(&req)?, true)
}

/// Check a nonempty set of distinct logical root IDs in evidence order.
/// The configured root is ignored. Validation precedes any binding reads.
pub fn check_roots(
    req: Request<'_>,
    ids: &[&str],
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
) -> CheckResult {
    let mut req = req;
    let selection = Roots::subset(&mut req, ids)?;
    run(req, level, bindings, selection, canonical(&req)?, true)
}

enum Roots<'a> {
    One(&'a str),
    All,
    Subset(Vec<&'a str>),
}
impl<'a> Roots<'a> {
    fn subset(req: &mut Request<'_>, ids: &[&'a str]) -> Result<Self> {
        let rows = arr(req.evidence.fields().get("logical_roots").ok_or(Invalid("roots"))?)?;
        if ids.is_empty() {
            return Err(Invalid("empty logical root selection"));
        }
        if ids.len() > rows.len() {
            return Err(Invalid("duplicate or unknown logical root"));
        }
        // Validate the selection before invoking the checker, including when
        // its work budget is zero. Charge fixed-width borrowed ID slots for
        // the lifetime of the request on both native and wasm32.
        let scratch = &mut req.limits.geometry.scratch_bytes;
        let mut validation = GeomContext::new(GeomLimits { work: *scratch, ..Default::default() });
        let slots = (ids.len() as u64).checked_mul(16).ok_or(Error::limit("limit:check-memory"))?;
        *scratch = scratch.checked_sub(slots).ok_or(Error::limit("limit:check-memory"))?;
        sort_work(&mut validation, ids.len())?;
        for id in ids {
            validation.work(id.len() as u64)?;
        }
        let mut sorted = vec_for(ids.len())?;
        sorted.extend_from_slice(ids);
        sorted.sort_unstable();
        if sorted.windows(2).any(|w| w.first() == w.last()) {
            return Err(Invalid("duplicate logical root"));
        }
        let selected = Self::Subset(sorted);
        let mut found = 0;
        for row in rows {
            let id = string(field(row, "logical_root_id")?)?;
            validation.work(checked(1, id.len() as u64)?)?;
            if selected.contains(id) {
                found = checked(found, 1)?;
            }
        }
        if found != ids.len() as u64 {
            return Err(Invalid("unknown logical root"));
        }
        Ok(selected)
    }
    fn contains(&self, id: &str) -> bool {
        match self {
            Self::One(root) => *root == id,
            Self::All => true,
            Self::Subset(ids) => ids.binary_search(&id).is_ok(),
        }
    }
}

struct Job<'a> {
    req: Request<'a>,
    level: CheckLevel,
    roots: Roots<'a>,
    evidence: String,
}
impl Job<'_> {
    fn generations(&self) -> Result<&[Value]> {
        arr(self.req.evidence.fields().get("generations").ok_or(Invalid("generations"))?)
    }
    fn top(&self, c: &mut GeomContext, row: &Value) -> Result<Value> {
        let mode =
            if matches!(self.roots, Roots::All) { "default_all_roots" } else { "config_selected" };
        let id = string(field(row, "logical_root_id")?)?;
        c.work(id.len() as u64)?;
        object([
            ("logical_root_id", vstr(id)?),
            ("final_strname", copy_value(c, field(row, "final_strname")?)?),
            ("selection_mode", vstr(mode)?),
        ])
    }
    fn inputs(&self, c: &mut GeomContext) -> Result<Value> {
        let get = |k| self.req.evidence.fields().get(k).ok_or(Invalid(k));
        let n = field(get("source_inputs")?, "netlists")?;
        object([
            ("gds", copy_value(c, get("gds_md5")?)?),
            ("check_evidence", vstr(&self.evidence)?),
            (
                "connectivity",
                match get("connectivity_md5")? {
                    Value::Null => vstr("not_provided")?,
                    digest => copy_value(c, digest)?,
                },
            ),
            (
                "netlists",
                if arr(n)?.is_empty() { vstr("not_provided")? } else { copy_value(c, n)? },
            ),
            ("external_waivers", vstr("not_provided")?),
        ])
    }
}
fn generate(
    req: Request<'_>,
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
    all: bool,
    input: Input<'_>,
) -> Result<CheckReport> {
    let roots = if all { Roots::All } else { Roots::One(req.root) };
    run(req, level, bindings, roots, input, false).map_err(|e| e.error)
}

fn run(
    req: Request<'_>,
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
    selection: Roots<'_>,
    input: Input<'_>,
    capture: bool,
) -> CheckResult {
    let job = Job { req, level, roots: selection, evidence: hex(input.digest)? };
    let roots = arr(req.evidence.fields().get("logical_roots").ok_or(Invalid("roots"))?)?;
    let replay = offline::open(req.evidence).map_err(|error| {
        let error = error.with_stage("extraction");
        let report = if capture {
            abort::Progress::default().finish(&job, &error, Vec::new(), roots).ok()
        } else {
            None
        };
        CheckFailure { error, report }
    })?;
    let mut tops = Vec::new();
    let mut complete = true;
    let mut decisions = Vec::new();
    let mut limits = req.limits;
    let mut interfaces = plan::interface_limit(level, limits.occurrences);
    for (ordinal, row) in roots.iter().enumerate() {
        let id = string(field(row, "logical_root_id")?)?;
        if !job.roots.contains(id) {
            continue;
        }
        let request = Request { root: id, limits, ..req };
        let mut progress = abort::Progress::default();
        let result = prepare(&request, |c, cells, root, dbu, rules, mut uncertain| {
            let tag_extract = |e: Error| e.with_stage("extraction").with_root(id);
            let tag_report = |e: Error| e.with_stage("report").with_root(id);
            progress.cell = Some(root);
            let trace = progress
                .trace
                .insert(Trace::new(c, cells, level, limits.occurrences).map_err(tag_extract)?);
            let scene =
                walk::flatten(c, cells, (root, id), dbu, interfaces, &mut uncertain, Some(trace))
                    .inspect_err(|_| progress.cell = trace.current_cell.or(Some(root)))
                    .map_err(tag_extract)?;
            trace.close(&scene).map_err(tag_extract)?;
            progress.counts = Some((trace.expected, trace.skipped));
            let rules = rules.unwrap_or_default();
            let net = extract_scene(c, &rules, &scene).map_err(tag_extract)?;
            let ctx = Context {
                cells,
                trace,
                scene: &scene,
                net: &net,
                rules: &rules,
                dbu,
                bindings,
                evidence: req.evidence,
                replay: &replay,
                top_view: input
                    .views
                    .binary_search_by_key(&ordinal, |v| v.0)
                    .ok()
                    .map(|i| &input.views[i].1),
                at: 0,
            };
            let top = job.top(c, row).map_err(tag_extract)?;
            let mut result =
                assess(c, ctx, &request, uncertain, &top).map_err(|e| e.with_root(id))?;
            set(&mut result, "inputs_md5", job.inputs(c).map_err(tag_report)?)
                .map_err(tag_report)?;
            set(&mut result, "check_top", top).map_err(tag_report)?;
            if level == CheckLevel::Auto {
                set(
                    &mut result,
                    "auto_expansion_summary",
                    summary::expansion(c, trace, job.generations()?, &mut decisions)
                        .map_err(tag_report)?,
                )
                .map_err(tag_report)?;
            }
            account(c, &result).map_err(tag_report)?;
            let used = c.usage();
            limits.geometry.work =
                limits.geometry.work.checked_sub(used.work).ok_or_else(|| {
                    Error::limit_exceeded(
                        "limit:geometry-work",
                        u128::from(used.work),
                        limits.geometry.work,
                    )
                    .with_stage("report")
                    .with_root(id)
                })?;
            limits.geometry.vertices =
                limits.geometry.vertices.checked_sub(used.vertices).ok_or_else(|| {
                    Error::limit_exceeded(
                        "limit:geometry-vertices",
                        u128::from(used.vertices),
                        limits.geometry.vertices,
                    )
                    .with_stage("report")
                    .with_root(id)
                })?;
            limits.occurrences = trace.remaining;
            interfaces =
                interfaces.checked_sub(scene.occurrences.len() as u64).ok_or_else(|| {
                    Error::limit_exceeded(
                        "limit:occurrences",
                        scene.occurrences.len() as u128,
                        interfaces,
                    )
                    .with_stage("report")
                    .with_root(id)
                })?;
            Ok(result)
        });
        if capture && let Err(error @ (Error::Limit(_) | Invalid(_))) = result {
            if matches!(error, Invalid(_)) {
                let report =
                    abort::Progress::default().finish(&job, &error, Vec::new(), roots).ok();
                return Err(CheckFailure { error, report });
            }
            let pending = roots.get(ordinal..).ok_or(Invalid("logical root index"))?;
            drop(decisions);
            let report = progress.finish(&job, &error, tops, pending).ok();
            return Err(CheckFailure { error, report });
        }
        let result = result?;
        complete &= field(&result, "completed")? == &Value::Bool(true);
        push(&mut tops, result)?;
    }
    if tops.is_empty() {
        return Err(Invalid("unknown logical root").into());
    }
    Ok(document(level, complete, tops, decisions, Default::default())?)
}

fn document(
    level: CheckLevel,
    complete: bool,
    tops: Vec<Value>,
    decisions: Vec<Value>,
    limits: laylark_evidence::Limits,
) -> Result<CheckReport> {
    let mut doc = object([
        ("check_level", level_value(level)?),
        ("completed", Value::Bool(complete)),
        ("disclaimer", vstr(DISCLAIMER)?),
        ("tops", Value::Array(tops)),
    ])?;
    if level == CheckLevel::Auto {
        set(&mut doc, "auto_policy", summary::policy(decisions)?)?
    }
    CheckReport::from_fields(std::mem::take(map(&mut doc)?), limits).map_err(|err| match err {
        laylark_evidence::SchemaError::Limit => Error::limit("limit:report").with_stage("report"),
        _ => Invalid("E.4 report"),
    })
}
