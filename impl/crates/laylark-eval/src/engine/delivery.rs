//! Snapshot the evaluator-owned parts of Appendix E. The checker consumes
//! these declarations independently of the language VM.
use super::*;
use crate::assembly::{display_name, host_absolute};
use laylark_evidence::{Object, Value as V};
use laylark_geom as g;
use laylark_layout as l;
use laylark_record::graph::ReadKind;
use std::collections::BTreeSet;

pub(super) fn object<const N: usize>(fields: [(&str, V); N]) -> Object {
    fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}
pub(super) fn obj<const N: usize>(fields: [(&str, V); N]) -> V {
    V::Object(object(fields))
}
// I-05 values can form very wide trees. Charge the full retained payload
// before copying, including object keys, strings and integer lexemes.
pub(super) fn charge(budget: &mut crate::Budget<'_>, v: &V) -> Result<()> {
    let mut todo = vec![(v, 0u32)];
    let mut bytes = 0u64;
    while let Some((v, depth)) = todo.pop() {
        if depth > 76 {
            return Err(limit("depth"));
        }
        let mut add = |n: u64| -> Result<()> {
            bytes = bytes.checked_add(n).ok_or_else(|| limit("memory"))?;
            Ok(())
        };
        add(64)?;
        match v {
            V::Object(m) => {
                todo.try_reserve(m.len()).map_err(|_| limit("memory"))?;
                for (k, v) in m {
                    add(k.len() as u64)?;
                    todo.push((v, depth + 1));
                }
            }
            V::Array(xs) => {
                todo.try_reserve(xs.len()).map_err(|_| limit("memory"))?;
                todo.extend(xs.iter().map(|v| (v, depth + 1)));
            }
            V::String(s) | V::Integer(s) => add(s.len() as u64)?,
            _ => {}
        }
    }
    budget.reserve(bytes)
}
fn copy_rows(budget: &mut crate::Budget<'_>, rows: &[V]) -> Result<V> {
    let mut out = vec![];
    for row in rows {
        charge(budget, row)?;
    }
    out.try_reserve_exact(rows.len()).map_err(|_| limit("memory"))?;
    out.extend_from_slice(rows);
    Ok(V::Array(out))
}
pub(super) fn int(n: impl ToString) -> V {
    V::Integer(n.to_string())
}
pub(super) fn text(s: impl Into<String>) -> V {
    V::String(s.into())
}
pub(super) fn arr(xs: impl IntoIterator<Item = V>) -> V {
    V::Array(xs.into_iter().collect())
}
// A single placeholder would collapse distinct keys. Assign aliases in
// sorted order and skip any literal names already using that spelling.
pub(super) fn aliases<'a>(
    names: impl Iterator<Item = &'a str> + Clone,
) -> BTreeMap<&'a str, String> {
    if !names.clone().any(host_absolute) {
        return BTreeMap::new();
    }
    let all: BTreeSet<_> = names.collect();
    let available =
        (0u64..).map(|i| format!("[redacted:{i}]")).filter(|s| !all.contains(s.as_str()));
    all.iter().copied().filter(|s| host_absolute(s)).zip(available).collect()
}
fn gds_names(root: &crate::MountedRoot) -> V {
    let patterns = aliases(root.gds_names.iter().map(|g| g.pattern.as_str()));
    arr(root.gds_names.iter().map(|g| {
        let pattern = patterns.get(g.pattern.as_str()).unwrap_or(&g.pattern);
        obj([("pattern", text(pattern)), ("template", text(display_name(&g.template)))])
    }))
}
pub(super) fn loc(site: &Loc) -> V {
    let (file, line, col) = match site {
        Loc::Text(t) => (t.path.rel(), t.start.line, t.start.col),
        // Discovery can abort at a search root. Its VPath is empty, but
        // Appendix E requires a nonempty file label even for a file-only site.
        Loc::File(path) if path.is_root() => (".", 0, 0),
        _ => (site.path().map_or("<config>", VPath::rel), 0, 0),
    };
    let (root, file) = file.split_once('/').unwrap_or(("workspace", file));
    obj([
        ("root", text(root)),
        ("file", text(file)),
        ("line", int(line.max(1))),
        ("col", int(col.max(1))),
    ])
}
pub(super) fn layer(x: &l::Layer) -> V {
    arr([int(x.number()), int(x.datatype())])
}
pub(super) fn point(x: &g::Point) -> V {
    arr([V::from(&x.x), V::from(&x.y)])
}
pub(super) fn bounds_value(x: &g::Box2) -> V {
    arr([x.x0(), x.y0(), x.x1(), x.y1()].map(V::from))
}
pub(super) fn region(ctx: &mut g::GeomContext, r: &g::Region) -> Result<V> {
    let c = r.contours(ctx)?;
    Ok(arr(c.components().map(|c| {
        obj([
            ("outer", arr(c.outer.iter().map(point))),
            ("holes", arr(c.holes().map(|h| arr(h.iter().map(point))))),
        ])
    })))
}

// Only the normalized key participates in layout equivalence. The ordered
// evidence and diagnostic site belong to one root or one placement.
pub(super) struct Binding {
    pub key: Arc<[u8]>,
    pub row: V,
    pub hcell: Option<(String, Loc)>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LocKey {
    Text(VPath, u32, u32, u32, u32, u32, u32),
    Binary(VPath, u64),
    File(VPath),
    Config(String),
    Other(String),
}

fn loc_key(loc: &Loc) -> LocKey {
    match loc {
        Loc::Text(t) => LocKey::Text(
            t.path.clone(),
            t.span.start,
            t.span.end,
            t.start.line,
            t.start.col,
            t.end.line,
            t.end.col,
        ),
        Loc::Binary { path, offset, .. } => LocKey::Binary(path.clone(), *offset),
        Loc::File(path) => LocKey::File(path.clone()),
        Loc::Config { item, .. } => LocKey::Config(item.clone()),
        other => LocKey::Other(format!("{other:?}")),
    }
}

/// Interned, run-length-encoded list of placement source locations.
/// Repeated loop iterations at the same `place(...)` site compress to a single run.
#[derive(Default)]
pub(super) struct SiteList {
    intern: BTreeMap<LocKey, u32>,
    unique: Vec<Loc>,
    runs: Vec<(u32, u64)>,
    len: u64,
    last_key: Option<(usize, Span)>,
}
impl SiteList {
    pub(super) fn push(&mut self, loc: Loc) -> Result<(bool, bool)> {
        self.last_key = None;
        if let Some(last) = self.runs.last_mut()
            && self.unique.get(last.0 as usize) == Some(&loc)
        {
            self.len = self.len.checked_add(1).ok_or_else(|| limit("steps"))?;
            last.1 = self.len;
            return Ok((false, false));
        }
        let key = loc_key(&loc);
        let (id, new_unique) = if let Some(&id) = self.intern.get(&key) {
            (id, false)
        } else {
            let id = u32::try_from(self.unique.len()).map_err(|_| limit("memory"))?;
            self.unique.try_reserve(1).map_err(|_| limit("memory"))?;
            self.unique.push(loc);
            self.intern.insert(key, id);
            (id, true)
        };
        self.len = self.len.checked_add(1).ok_or_else(|| limit("steps"))?;
        self.runs.try_reserve(1).map_err(|_| limit("memory"))?;
        self.runs.push((id, self.len));
        Ok((new_unique, true))
    }
    pub(super) fn push_lazy(
        &mut self,
        key: (usize, Span),
        make: impl FnOnce() -> Loc,
    ) -> Result<(bool, bool)> {
        if self.last_key == Some(key)
            && let Some(last) = self.runs.last_mut()
        {
            self.len = self.len.checked_add(1).ok_or_else(|| limit("steps"))?;
            last.1 = self.len;
            return Ok((false, false));
        }
        let res = self.push(make())?;
        self.last_key = Some(key);
        Ok(res)
    }
    pub(super) fn push_repeated(&mut self, loc: Loc, count: u64) -> Result<bool> {
        if count == 0 {
            return Ok(false);
        }
        let (new_unique, _) = self.push(loc)?;
        if count > 1
            && let Some(last) = self.runs.last_mut()
        {
            self.len = self.len.checked_add(count - 1).ok_or_else(|| limit("steps"))?;
            last.1 = self.len;
        }
        Ok(new_unique)
    }
    pub(super) fn get(&self, index: usize) -> Option<&Loc> {
        let target = u64::try_from(index).ok()?;
        if target >= self.len {
            return None;
        }
        let pos = self.runs.partition_point(|&(_, end)| end <= target);
        let (id, _) = *self.runs.get(pos)?;
        self.unique.get(id as usize)
    }
    pub(super) fn unique_iter(&self) -> std::slice::Iter<'_, Loc> {
        self.unique.iter()
    }
    pub(super) fn unique_len(&self) -> usize {
        self.unique.len()
    }
    pub(super) fn runs_len(&self) -> usize {
        self.runs.len()
    }
    pub(super) fn len(&self) -> usize {
        usize::try_from(self.len).unwrap_or(usize::MAX)
    }
}

/// Interned, run-length-encoded list of call stacks for recorded placements.
#[derive(Default)]
pub(super) struct StackList {
    intern: BTreeMap<Vec<LocKey>, u32>,
    unique: Vec<Vec<Loc>>,
    runs: Vec<(u32, u64)>,
    len: u64,
}
impl StackList {
    pub(super) fn push_frames<'a>(
        &mut self,
        frames: impl Iterator<Item = &'a Loc> + Clone,
    ) -> Result<(usize, bool)> {
        if let Some(last) = self.runs.last_mut()
            && let Some(prev) = self.unique.get(last.0 as usize)
            && frames.clone().eq(prev.iter())
        {
            self.len = self.len.checked_add(1).ok_or_else(|| limit("steps"))?;
            last.1 = self.len;
            return Ok((0, false));
        }
        let count = frames.clone().count();
        let mut row = Vec::new();
        row.try_reserve(count).map_err(|_| limit("memory"))?;
        row.extend(frames.cloned());
        let mut key = Vec::new();
        key.try_reserve(count).map_err(|_| limit("memory"))?;
        key.extend(row.iter().map(loc_key));
        let (id, new_unique_len) = if let Some(&id) = self.intern.get(&key) {
            (id, 0)
        } else {
            let id = u32::try_from(self.unique.len()).map_err(|_| limit("memory"))?;
            self.unique.try_reserve(1).map_err(|_| limit("memory"))?;
            let n = row.len();
            self.unique.push(row);
            self.intern.insert(key, id);
            (id, n)
        };
        self.len = self.len.checked_add(1).ok_or_else(|| limit("steps"))?;
        self.runs.try_reserve(1).map_err(|_| limit("memory"))?;
        self.runs.push((id, self.len));
        Ok((new_unique_len, true))
    }
    pub(super) fn get(&self, index: usize) -> Option<&[Loc]> {
        let target = u64::try_from(index).ok()?;
        if target >= self.len {
            return None;
        }
        let pos = self.runs.partition_point(|&(_, end)| end <= target);
        let (id, _) = *self.runs.get(pos)?;
        self.unique.get(id as usize).map(Vec::as_slice)
    }
    pub(super) fn unique_iter(&self) -> std::slice::Iter<'_, Vec<Loc>> {
        self.unique.iter()
    }
    pub(super) fn runs_len(&self) -> usize {
        self.runs.len()
    }
}

#[derive(Default)]
pub(super) struct Marks {
    pub owner: Option<Arc<l::CellSource>>,
    pub capture: bool,
    pub frame_start: usize,
    pub stacks: StackList,
    pub reads: Vec<(u64, ReadKind)>,
    pub descendants: u64,
    pub explicit: bool,
    pub work: u64,
    pub definition: Option<Loc>,
    pub lines: u64,
    pub statements: BTreeSet<(VPath, u32)>,
    pub slots: BTreeMap<u64, u32>,
    pub sites: SiteList,
    pub bindings: BTreeMap<l::PlacementId, Binding>,
    pub shapes: BTreeMap<l::PlacementId, l::Shape>,
    pub donors: BTreeMap<u64, (u64, g::Transform)>,
    pub boxes: Vec<(g::Box2, Loc)>,

    pub devices: Vec<V>,
    pub assertions: Vec<V>,
    pub waivers: Vec<V>,
    pub unrendered_pins: BTreeSet<u64>,
    pub candidates: BTreeMap<(VPath, u32), V>,
    pub executed: BTreeMap<(VPath, u32), u64>,
}
impl Marks {
    pub(super) fn is_empty(&self) -> bool {
        self.owner.is_none()
            && !self.capture
            && self.frame_start == 0
            && self.stacks.runs_len() == 0
            && self.reads.is_empty()
            && self.descendants == 0
            && !self.explicit
            && self.work == 0
            && self.definition.is_none()
            && self.lines == 0
            && self.statements.is_empty()
            && self.slots.is_empty()
            && self.sites.len() == 0
            && self.bindings.is_empty()
            && self.shapes.is_empty()
            && self.donors.is_empty()
            && self.boxes.is_empty()
            && self.devices.is_empty()
            && self.assertions.is_empty()
            && self.waivers.is_empty()
            && self.unrendered_pins.is_empty()
            && self.candidates.is_empty()
            && self.executed.is_empty()
    }
}
/// Compact RLE placement-site table `((module_id, span), end_seq_exclusive)`
/// retained only for non-leaf cells under `light_trace` (0 bytes on leaf cells).
pub(super) type LightSites = Arc<[((u32, Span), u64)]>;

#[derive(Clone)]
pub(super) struct Generation {
    pub marks: Arc<Marks>,
    pub site: Loc,
    pub args: Vec<(String, Id)>,
    pub cell: Arc<l::FrozenCell>,
}
pub(super) struct Mount {
    pub path: VPath,
    pub site: V,
    pub found: V,
    pub check: Option<V>,
}
#[derive(Default)]
pub(super) struct Trace {
    pub libname: Option<Vec<u8>>,
    pub output: BTreeMap<Vec<u8>, laylark_record::sidecar::GdsStructure>,
    pub imports: BTreeMap<u64, (Arc<l::FrozenCell>, Loc)>,
    pub entry_reads: Vec<(u64, ReadKind)>,
    pub entry_statements: BTreeSet<(VPath, u32)>,
    pub calls: BTreeMap<u64, Generation>,
    /// Per-generation compact instance-placement sites populated only for non-leaf
    /// cells under `light_trace` (when `marks.sites` was not materialized).
    pub light_sites: BTreeMap<u64, LightSites>,
    pub arg_roots: Vec<Id>,
    remap: BTreeMap<(u64, u64), u64>,
    pub entry: Option<(String, Loc)>,
    pub contexts: Vec<V>,
    pub context_keys: BTreeMap<String, usize>,
    pub mounts: BTreeMap<u64, (usize, Arc<Mount>)>,
    pub next_assembly_token: u32,
    pub gds_files: BTreeMap<VPath, V>,
    pub net_inputs: Vec<V>,
    pub snapshots: Vec<V>,
    pub relaxations: Vec<V>,
    pub aborted: Vec<(Loc, Marks)>,
    pub warning_owners: BTreeMap<usize, u64>,
}
impl Trace {
    pub(super) fn mount(
        &mut self,
        id: u64,
        index: usize,
        argument: Arc<Mount>,
        budget: &mut crate::Budget<'_>,
    ) -> Result<()> {
        charge(budget, &argument.site)?;
        let Some(V::Object(file)) = self.gds_files.get_mut(&argument.path) else {
            return Err(invalid());
        };
        let Some(V::Array(found)) = file.get_mut("found_in") else { return Err(invalid()) };
        if !found.contains(&argument.found) {
            found.try_reserve(1).map_err(|_| limit("memory"))?;
            found.push(argument.found.clone());
        }
        if let Some(check) = &argument.check {
            charge(budget, check)?;
            let Some(V::Array(checks)) = file.get_mut("md5_checks") else { return Err(invalid()) };
            checks.try_reserve(1).map_err(|_| limit("memory"))?;
            checks.push(check.clone());
        }
        let Some(V::Object(o)) = self.contexts.get_mut(index) else { return Err(invalid()) };
        let Some(V::Array(sites)) = o.get_mut("call_sites") else { return Err(invalid()) };
        sites.try_reserve(1).map_err(|_| limit("memory"))?;
        sites.push(argument.site.clone());
        let count = sites.len() - 1;
        o.insert("reuse_count".into(), int(count));
        self.mounts.insert(id, (index, argument));
        Ok(())
    }
    pub(super) fn occurrence(&self, parent: u64, original: u64) -> u64 {
        self.remap.get(&(parent, original)).copied().unwrap_or(original)
    }
    pub(super) fn target(&self, mut id: u64, p: l::InstanceRef<'_>) -> u64 {
        let Some(original) = p.occurrence() else { return id };
        // A shared reference can be copied from several cached calls. Its
        // occurrence belongs to the original donor, not the flattening cell.
        let mut placement = p.id();
        while let Some(index) = placement.flatten_copy {
            let Some(call) = self.calls.get(&id) else { break };
            let Some((child, _)) = call.marks.donors.get(&placement.place_seq) else { break };
            let Some(origin) = call.cell.flatten_copy_origin(placement.place_seq, index) else {
                break;
            };
            id = self.occurrence(id, *child);
            placement = origin.source;
        }
        self.occurrence(id, original)
    }
    fn light_site_loc(&self, id: u64, seq: u64, programs: &[Arc<Program>]) -> Option<Loc> {
        let runs = self.light_sites.get(&id)?;
        let pos = runs.partition_point(|&(_, end)| end <= seq);
        let &((module_id, eff), _) = runs.get(pos)?;
        let program = programs.get(module_id as usize)?;
        let source = program.cst.source();
        let text = std::str::from_utf8(source.bytes()).ok()?;
        Some(TextLoc::of(program.path().clone(), text, &program.lines, eff).into())
    }
    pub(super) fn placement_error(
        &self,
        mut e: EvalError,
        roots: &[l::Root<'_>],
        programs: &[Arc<Program>],
    ) -> EvalError {
        let EvalError::Diagnostic(d) = &mut e else { return e };
        // I-08 carries the builder site through name conflicts. Resolve its
        // private occurrence token before returning either diagnostic location.
        let resolve = |loc: &mut Loc| {
            let Loc::Config { item, .. } = loc else { return None };
            let i = item.strip_prefix("assembly:")?.parse::<u32>().ok()?;
            let found = self.calls.values().find(|g| g.cell.assembly_token() == Some(i))?;
            *loc = found.site.clone();
            Some(i)
        };
        let occurrence = d.loc.as_mut().and_then(resolve);
        let related_tokens: Vec<Option<u32>> =
            d.related.iter_mut().map(|related| resolve(&mut related.loc)).collect();
        let mut related_resolved: Vec<bool> = related_tokens.iter().map(Option::is_none).collect();
        let name = d.extra.iter().find_map(|(k, v)| match v {
            laylark_diag::Value::Str(s) if k == "structure" => Some(s),
            _ => None,
        });
        let mut seen = BTreeSet::new();
        let mut stack: Vec<_> = roots
            .iter()
            .rev()
            .map(|r| (r.id, r.cell, r.cell.info().name.clone(), Vec::new()))
            .collect();
        while let Some((id, cell, root, path)) = stack.pop() {
            if !seen.insert((id, cell.name_bytes())) {
                continue;
            }
            let call = self.calls.get(&id);
            if let Some(c) = call {
                let tok_c = c.cell.assembly_token();
                for (i, tok) in related_tokens.iter().enumerate() {
                    if !related_resolved[i] && tok.is_some() && *tok == tok_c {
                        d.related[i].loc = c.site.clone();
                        related_resolved[i] = true;
                    }
                }
            }
            if d.context.is_none()
                && name.is_none_or(|n| n == &cell.info().name)
                && occurrence.map_or_else(
                    || d.loc.is_none() || call.is_some_and(|c| Some(&c.site) == d.loc.as_ref()),
                    |i| call.is_some_and(|c| c.cell.assembly_token() == Some(i)),
                )
            {
                if occurrence.is_some()
                    && let Some(c) = call
                {
                    d.loc = Some(c.site.clone());
                }
                d.context = Some(laylark_diag::Context::placement(root.clone(), path.clone()));
                if related_resolved.iter().all(|&done| done) {
                    break;
                }
            }
            for p in cell.instances().rev() {
                let seq = p.id().place_seq;
                let site = call
                    .and_then(|c| c.marks.sites.get(usize::try_from(seq).ok()?))
                    .cloned()
                    .or_else(|| self.light_site_loc(id, seq, programs))
                    .or_else(|| d.loc.clone())
                    .unwrap_or_else(|| Loc::config("output"));
                let mut next = path.clone();
                next.push(laylark_diag::PlacementStep::new(
                    site,
                    seq,
                    None,
                    p.target().info().name.clone(),
                ));
                stack.push((self.target(id, p), p.target(), root.clone(), next))
            }
        }
        e
    }
}
impl Engine<'_, '_> {
    pub(super) fn track_read(&mut self, receiver: &Domain, kind: ReadKind) -> Result<()> {
        let job = &mut self.run.job;
        if !job.recording {
            return Ok(());
        }
        let id = match receiver {
            Domain::Structure(_, id) => *id,
            Domain::Placement(p) => p.reference().occurrence.ok_or_else(invalid)?,
            _ => return Ok(()),
        };
        self.run.budget.reserve(64)?;
        let reads = if let Some(ac) = job.active.last_mut() {
            &mut ac.marks.reads
        } else {
            &mut job.trace.entry_reads
        };
        reads.try_reserve(1).map_err(|_| limit("memory"))?;
        reads.push((id, kind));
        Ok(())
    }
    // Occurrence numbers are local postorder IDs. A hit shares sealed
    // geometry but copies the cold interval, excluding argument structures.
    pub(super) fn replay_calls(&mut self, range: std::ops::Range<u64>) -> Result<()> {
        if range.is_empty() {
            return Ok(());
        }
        let job = &mut self.run.job;
        let offset = job
            .next
            .checked_add(1)
            .and_then(|v| v.checked_sub(range.start))
            .ok_or_else(|| limit("steps"))?;
        let trace = &mut job.trace;
        for old in range.start..=range.end {
            let new = old.checked_add(offset).ok_or_else(|| limit("steps"))?;
            if let Some(mut call) = trace.calls.get(&old).cloned() {
                for p in call.cell.instances().filter(|p| p.id().flatten_copy.is_none()) {
                    let child = trace.target(old, p);
                    if range.contains(&child)
                        && let Some(key) = p.occurrence()
                    {
                        self.run.budget.reserve(48)?;
                        trace.remap.insert(
                            (new, key),
                            child.checked_add(offset).ok_or_else(|| limit("steps"))?,
                        );
                    }
                }
                for key in call
                    .marks
                    .donors
                    .values()
                    .map(|(id, _)| id)
                    .chain(call.marks.slots.keys())
                    .chain(call.marks.reads.iter().map(|(id, _)| id))
                {
                    let child = trace.remap.get(&(old, *key)).copied().unwrap_or(*key);
                    if range.contains(&child) {
                        self.run.budget.reserve(48)?;
                        trace.remap.insert(
                            (new, *key),
                            child.checked_add(offset).ok_or_else(|| limit("steps"))?,
                        );
                    }
                }
                if old < range.end {
                    self.run.budget.reserve(256)?;
                    if job.light_trace {
                        call.args.clear();
                        if let Some(ls) = trace.light_sites.get(&old).cloned() {
                            trace.light_sites.insert(new, ls);
                        }
                    } else if !call.args.is_empty() {
                        trace.arg_roots.extend(call.args.iter().map(|&(_, id)| id));
                    }
                    trace.calls.insert(new, call);
                }
            } else if let Some(mount) = trace.mounts.get(&old).cloned() {
                self.run.budget.reserve(256)?;
                trace.mount(new, mount.0, mount.1, &mut self.run.budget)?;
                if let Some(import) = trace.imports.get(&old).cloned() {
                    trace.imports.insert(new, import);
                }
            }
            if old < range.end {
                job.next = new;
            }
        }
        Ok(())
    }
    pub(super) fn register(
        &mut self,
        cell: Arc<l::FrozenCell>,
        marks: Arc<Marks>,
        light_sites: Option<LightSites>,
        site: Loc,
        args: Vec<(String, Id)>,
    ) -> Result<Id> {
        let out = self.structure(cell.clone())?;
        let job = &mut self.run.job;
        let args = if job.light_trace {
            Vec::new()
        } else {
            if !args.is_empty() {
                job.trace.arg_roots.extend(args.iter().map(|&(_, id)| id));
            }
            args
        };
        if let Some(ls) = light_sites {
            job.trace.light_sites.insert(job.next, ls);
        }
        job.trace.calls.insert(job.next, Generation { marks, site, args, cell });
        Ok(out)
    }
    pub(super) fn structural(&mut self, root: Id, comparable: bool) -> Result<V> {
        enum Task {
            Visit(Id),
            End(Id, usize),
        }
        let mut pending = vec![Task::Visit(root)];
        let mut stack = BTreeMap::new();
        let mut out = Vec::<V>::new();
        while let Some(task) = pending.pop() {
            self.run.budget.step()?;
            let id = match task {
                Task::Visit(id) => id,
                Task::End(id, start) => {
                    stack.remove(&id);
                    let mut items = out.split_off(start);
                    let value = match self.data(id) {
                        Data::Pair(_) | Data::Tuple(_) => V::Array(items),
                        Data::List(_) => obj([("list", V::Array(items))]),
                        Data::Set(_) => {
                            items.sort_by_cached_key(|v| format!("{v:?}"));
                            obj([("set", V::Array(items))])
                        }
                        _ => {
                            let mut pairs = items
                                .chunks_exact(2)
                                .map(|p| V::Array(p.to_vec()))
                                .collect::<Vec<_>>();
                            pairs.sort_by_cached_key(|v| {
                                v.as_array().map(|p| format!("{:?}", p[0]))
                            });
                            obj([("entries", V::Array(pairs))])
                        }
                    };
                    out.push(value);
                    continue;
                }
            };
            self.run.budget.reserve(64)?;
            out.try_reserve(1).map_err(|_| limit("memory"))?;
            if let Some(n) = stack.get(&id) {
                if comparable {
                    return Err(invalid());
                }
                out.push(obj([("ancestor_ref", int(n))]));
                continue;
            }
            let data = self.data(id);
            if matches!(
                data,
                Data::Pair(_) | Data::Tuple(_) | Data::List(_) | Data::Dict(_) | Data::Set(_)
            ) {
                if comparable && matches!(data, Data::Set(_)) {
                    return Err(invalid());
                }
                if stack.len() >= 300 {
                    return Err(limit("depth"));
                }
                let n = data.length().unwrap_or(0);
                pending
                    .try_reserve(
                        n.checked_mul(2)
                            .and_then(|n| n.checked_add(1))
                            .ok_or_else(|| limit("memory"))?,
                    )
                    .map_err(|_| limit("memory"))?;
                stack.insert(id, stack.len() as u64);
                pending.push(Task::End(id, out.len()));
                match data {
                    Data::Pair(xs) => pending.extend(xs.iter().rev().copied().map(Task::Visit)),
                    Data::Tuple(xs) | Data::List(xs) | Data::Set(xs) => {
                        pending.extend(xs.iter().rev().copied().map(Task::Visit))
                    }
                    Data::Dict(xs) => {
                        for &(k, v) in xs.iter().rev() {
                            pending.extend([Task::Visit(v), Task::Visit(k)]);
                        }
                    }
                    _ => return Err(invalid()),
                }
                continue;
            }
            let value = match data {
                Data::None => V::Null,
                Data::Bool(b) => V::Bool(*b),
                Data::Int(n) | Data::Num(n) => V::from(n),
                Data::Str(s) => text(s),
                _ if comparable => return Err(invalid()),
                Data::Bytes(b) => V::logical_bytes(b),
                Data::Domain(d) if matches!(d.as_ref(), Domain::Layer(_)) => {
                    obj([("layer", layer(&self.layer(id)?))])
                }
                Data::Domain(d) if matches!(d.kind(), "box" | "region" | "polygon") => {
                    let s = self.shape(id)?;
                    match geometry::region(&mut self.run.job.geom, &s) {
                        Ok(r) => obj([("region", region(&mut self.run.job.geom, &r)?)]),
                        Err(EvalError::Diagnostic(d))
                            if d.code == laylark_diag::Code::Error(codes::E6_1) =>
                        {
                            let l::Shape::Polygon(p) = s else { return Err(invalid()) };
                            obj([("polygon", arr(p.points().iter().map(point)))])
                        }
                        Err(e) => return Err(e),
                    }
                }
                _ => obj([
                    ("type", text(data.kind())),
                    ("description", text(self.display(id, true)?)),
                ]),
            };
            out.push(value)
        }
        out.pop().ok_or_else(invalid)
    }
}

pub(super) fn hex(b: &[u8]) -> Result<String> {
    use std::fmt::Write;
    let mut out = String::new();
    out.try_reserve_exact(b.len().checked_mul(2).ok_or_else(|| limit("memory"))?)
        .map_err(|_| limit("memory"))?;
    for x in b {
        write!(out, "{x:02x}").map_err(|_| invalid())?;
    }
    Ok(out)
}
impl Engine<'_, '_> {
    pub(super) fn capture_device(&mut self, slots: [Option<Id>; 7], span: Span) -> Result<()> {
        let [name, cls, r, terms, body, params, targets] = slots.map(|v| self.opt(v));
        let mut refs = vec![];
        if let Some(i) = targets {
            match self.data(i) {
                Data::List(xs) => {
                    for &x in xs {
                        refs.push(self.net_reference(x)?);
                    }
                }
                _ => refs.push(self.net_reference(i)?),
            }
        }
        let terms = if let Some(i) = terms {
            V::Object(
                self.named(i)?
                    .into_iter()
                    .map(|(n, x)| Ok((n, text(self.string(x)?))))
                    .collect::<Result<_>>()?,
            )
        } else {
            V::Object(Object::new())
        };
        let region = r.map(|i| self.structural(i, false)).transpose()?.unwrap_or(V::Null);
        let params = params.map(|i| self.structural(i, false)).transpose()?.unwrap_or(V::Null);
        let row = obj([
            ("name", text(self.string(name.ok_or_else(invalid)?)?)),
            ("cls", text(self.string(cls.ok_or_else(invalid)?)?)),
            ("body", body.map(|i| self.string(i).map(text)).transpose()?.unwrap_or(V::Null)),
            ("terminals", terms),
            ("region", region),
            ("params", params),
            ("netlist_dev", arr(refs)),
            ("loc", loc(&self.location(span))),
        ]);
        if !self.run.job.light_trace {
            self.run.job.active.last_mut().ok_or_else(domain::phase)?.marks.devices.push(row);
        }
        Ok(())
    }
}

mod documents;
mod record;
pub(crate) use record::Query;
mod rows;
pub(super) use documents::netlist_map;
pub(crate) use documents::{Documents, EncodedSidecar, publish};
