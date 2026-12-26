//! Verified E.3 snapshots and occurrence-specific schematic paths. No host lookup.
use super::*;
use laylark_evidence::{Md5Digest, Object};
use std::collections::BTreeMap;

mod binding;
pub(super) use binding::decode;

pub(super) type Replay = BTreeMap<String, Opened>;

pub(in crate::evidence) fn open(e: &CheckEvidence) -> Result<Replay> {
    delivery::verify_resolutions(e)?;
    let limits = laylark_evidence::Limits::default();
    let grid = e.netlist_rounding(limits).map_err(|_| Invalid("lenient_netlist_rounding"))?;
    let bundles = e.netlist_snapshots(limits).map_err(|_| Invalid("netlist_snapshots"))?;
    let mut readers = Replay::new();
    for bundle in bundles {
        let opened =
            Opened::replay(&bundle, grid.as_ref(), Default::default()).map_err(
                |err| match err {
                    OpenError::Diagnostic(d) if d.kind == Kind::ResourceAbort => {
                        Error::Limit(LimitError::from_diagnostic(&d, "limit:netlist"))
                    }
                    _ => Invalid("netlist snapshot replay"),
                },
            )?;
        readers.insert(bundle.logical_name, opened);
    }
    // The E.3 canonical devmap is an open data map. Validate typed values
    // independently of root selection, reachability and assertion scheduling.
    for root in arr(e.fields().get("logical_roots").ok_or(Invalid("logical roots"))?)? {
        if let Some(b) = present(root.get("top_netlist_binding")) {
            let devices = field(b, "devmap")?.as_object().ok_or(Invalid("top devmap"))?;
            for target in devices.values() {
                if let Some(name) = reference(target)? {
                    let reader = readers.get(name).ok_or(Invalid("unknown top device netlist"))?;
                    if optional(target, "kind") != Some("device")
                        || Md5Digest::from_hex(string(field(target, "hnl")?)?).ok()
                            != Some(reader.h_nl)
                    {
                        return Err(Invalid("inconsistent top device binding"));
                    }
                }
            }
        }
    }
    // Check the typed slots even in hidden children and disconnected
    // generations. Arbitrary parameter dictionaries are not references.
    for g in arr(e.fields().get("generations").ok_or(Invalid("generations"))?)? {
        for device in arr(field(g, "devices")?)? {
            for target in arr(field(device, "netlist_dev")?)? {
                reference(target)?;
            }
        }
        for p in arr(field(g, "placements")?)? {
            if let Some(c) = present(p.get("correspondence")) {
                reference(field(c, "inst")?)?;
                for target in field(c, "devmap")?.as_object().ok_or(Invalid("devmap"))?.values() {
                    reference(target)?;
                }
            }
        }
        for a in arr(field(g, "assertions")?)?.iter().chain(arr(field(g, "waivers")?)?) {
            if let Some(t) = a.get("params").and_then(|p| p.get("target_netlist_dev")) {
                reference(t)?;
            }
        }
    }
    Ok(readers)
}

// The open canonical devmap does not impose the closed E.3 netlist_ref
// schema. Check its required fields and consume the display path from the
// typed components, never by reparsing a potentially ambiguous bus name.
fn verify_path(v: &Value) -> Result<()> {
    let bad = || Invalid("invalid netlist reference");
    let row = v.as_object().ok_or_else(bad)?;
    if row.len() != 8 + usize::from(row.contains_key("by_dialect"))
        || ["netlist", "kind", "dialect"].iter().any(|k| optional(v, k).is_none_or(str::is_empty))
    {
        return Err(bad());
    }
    let nullable = |k| match field(v, k)? {
        Value::Null => Ok(None),
        other => string(other).map(Some),
    };
    nullable("subckt")?;
    let root = nullable("root_subckt")?;
    let mismatch = || Invalid("netlist path and steps disagree");
    let mut path = match nullable("path")? {
        Some(s) => Some(s.strip_prefix(root.ok_or_else(mismatch)?).ok_or_else(mismatch)?),
        None => None,
    };
    for step in arr(field(v, "steps")?)? {
        let [Value::String(name), index] = arr(step)? else { return Err(bad()) };
        if !matches!(index, Value::Integer(_) | Value::Null) {
            return Err(bad());
        }
        if let Some(rest) = path {
            let tail =
                rest.strip_prefix('/').and_then(|s| s.strip_prefix(name)).ok_or_else(mismatch)?;
            path = Some(if let Value::Integer(n) = index {
                // The evaluator writes [i], the prototype writes <i>.
                let (digits, close) = match tail.strip_prefix('[') {
                    Some(t) => (t, ']'),
                    None => (tail.strip_prefix('<').ok_or_else(mismatch)?, '>'),
                };
                digits.strip_prefix(n).and_then(|s| s.strip_prefix(close)).ok_or_else(mismatch)?
            } else {
                tail
            });
        }
    }
    if path.is_some_and(|rest| !rest.is_empty()) {
        return Err(mismatch());
    }
    Ok(())
}

// Every dialect-specific encoding must refer to the same logical input,
// including variants that will never be selected for a parameter read.
fn reference(value: &Value) -> Result<Option<&str>> {
    if matches!(value, Value::Null | Value::String(_)) {
        return Ok(None);
    }
    let name = string(field(value, "netlist")?)?;
    let digest = string(field(value, "hnl")?)?;
    let mut pending = Vec::new();
    push(&mut pending, value)?;
    while let Some(v) = pending.pop() {
        verify_path(v)?;
        if optional(v, "netlist") != Some(name) || optional(v, "hnl") != Some(digest) {
            return Err(Invalid("inconsistent dialect binding"));
        }
        if let Some(variants) = v.get("by_dialect") {
            for child in variants.as_object().ok_or(Invalid("by_dialect"))?.values() {
                push(&mut pending, child)?;
            }
        }
    }
    Ok(Some(name))
}

struct Edge<'a> {
    common: &'a Value,
    element: Option<&'a Value>,
}
impl<'a> Edge<'a> {
    fn incoming(c: &mut GeomContext, ctx: Context<'a>, at: usize, parent: usize) -> Result<Self> {
        let p = ctx.cell(parent).children[ctx.trace.entries[at].ordinal].placement;
        let mut element = None;
        if let Some((col, row)) = ctx.scene.occurrences[at].element
            && let Some(elements) = p.get("aref").and_then(|a| a.get("element_bindings"))
        {
            for e in arr(elements)? {
                c.work(1)?;
                if unsigned(field(e, "col")?)? == col && unsigned(field(e, "row")?)? == row {
                    element = Some(e);
                    break;
                }
            }
        }
        Ok(Self { common: present(p.get("correspondence")).unwrap_or(p), element })
    }
    fn target(&self, device: &str) -> Option<&'a Value> {
        let lookup = |v: &'a Value| v.get("devmap")?.get(device);
        self.element.and_then(lookup).or_else(|| lookup(self.common))
    }
    fn view(&self) -> Option<&'a Value> {
        let lookup = |v: &'a Value| {
            present(v.get("netlist_inst"))
                .or_else(|| present(v.get("inst")))
                .or_else(|| present(v.get("netlist_subckt")))
        };
        self.element.and_then(lookup).or_else(|| lookup(self.common))
    }
}

// E.3 string references are relative to the current schematic context.
// A typed view retains every member name and bus index separately.
struct Address<'a> {
    reader: &'a Opened,
    root: &'a str,
    steps: Vec<BindingStep<'a>>,
}
impl<'a> Address<'a> {
    fn typed(c: &mut GeomContext, readers: &'a Replay, v: &'a Value) -> Result<Self> {
        let reader =
            readers.get(string(field(v, "netlist")?)?).ok_or(Invalid("netlist reference"))?;
        let root = string(field(v, "root_subckt")?)?;
        let mut steps = Vec::new();
        for step in arr(field(v, "steps")?)? {
            c.work(1)?;
            let [name, index] = arr(step)? else { return Err(Invalid("netlist step")) };
            let index = match index {
                Value::Null => None,
                Value::Integer(n) => {
                    Some(Num::parse_int(n, 10).map_err(|_| Invalid("netlist index"))?)
                }
                _ => return Err(Invalid("netlist index")),
            };
            push(&mut steps, (Cow::Borrowed(string(name)?), index))?;
        }
        Ok(Self { reader, root, steps })
    }

    fn relative(&mut self, c: &mut GeomContext, path: &'a str) -> Result<()> {
        c.work(path.len() as u64)?;
        for name in path.split('/') {
            let indexed = name
                .strip_suffix('>')
                .and_then(|n| n.rsplit_once('<'))
                .or_else(|| name.strip_suffix(']').and_then(|n| n.rsplit_once('[')))
                .and_then(|(base, n)| Some((base, Num::parse_int(n, 10).ok()?)));
            let (name, index) = indexed.map_or((name, None), |(base, n)| (base, Some(n)));
            push(&mut self.steps, (Cow::Borrowed(name), index))?;
        }
        Ok(())
    }

    fn lookup<'n>(
        &self,
        nl: &'n laylark_netlist::Netlist,
    ) -> std::result::Result<laylark_netlist::View<'n>, Box<Diagnostic>> {
        let mut v = nl.subckt(self.root)?;
        for (name, index) in &self.steps {
            v = v.member(name, index.as_ref())?;
        }
        Ok(v)
    }

    // A cached local device may have been captured under a different
    // instance of the same definition. Replace that prefix, retaining the
    // actual incoming instance's parameter overrides and array indices.
    fn compose(&mut self, c: &mut GeomContext, mut local: Self) -> Result<()> {
        if std::ptr::eq(self.reader, local.reader) && !self.steps.is_empty() {
            c.work((self.steps.len() + local.steps.len()) as u64)?;
            let prefix = self.reader.read("binding owner", |nl| {
                let incoming = self.lookup(nl)?;
                let mut captured = nl.subckt(local.root)?;
                let mut n = 0;
                while let Some(definition) = incoming.definition() {
                    if captured.definition().is_some_and(|d| d.name == definition.name) {
                        return Ok((incoming.loc().clone(), Some(n)));
                    }
                    let Some((step, index)) = local.steps.get(n) else { break };
                    captured = captured.member(step, index.as_ref())?;
                    n += 1;
                }
                Ok((incoming.loc().clone(), None))
            });
            if let Some(n) = read_member(prefix)?.flatten() {
                for step in local.steps.drain(n..) {
                    push(&mut self.steps, step)?;
                }
                return Ok(());
            }
        }
        *self = local;
        Ok(())
    }
}

fn read_member<T>(value: std::result::Result<T, Box<Diagnostic>>) -> Result<Option<T>> {
    match value {
        Ok(x) => Ok(Some(x)),
        Err(d) if d.code == laylark_diag::codes::E14_5.into() => Ok(None),
        Err(d) if d.kind == Kind::ResourceAbort => {
            Err(Error::Limit(LimitError::from_diagnostic(&d, "limit:netlist")))
        }
        Err(d) => Err(Error::Diagnostic(d)),
    }
}

fn candidate<'a>(
    c: &mut GeomContext,
    ctx: Context<'a>,
    mut at: usize,
    binding: Option<&'a Value>,
    target: Option<&'a Value>,
) -> Result<Option<Address<'a>>> {
    let mut views = Vec::new();
    while let Some(p) = ctx.scene.occurrences[at].parent {
        c.work(1)?;
        let parent = index(p)?;
        if let Some(v) = Edge::incoming(c, ctx, at, parent)?.view() {
            push(&mut views, v)?;
        }
        at = parent;
    }
    let at_top = views.is_empty();
    let mut address = if let Some(b) = binding {
        let reader =
            ctx.replay.get(string(field(b, "netlist_name")?)?).ok_or(Invalid("netlist binding"))?;
        // The top may be an instance of the named definition. Start at
        // its captured address so relative and typed children inherit the
        // same parameter overrides as fully qualified references.
        Some(match ctx.top_view {
            Some(Value::String(path)) => {
                let (root, tail) =
                    path.split_once('/').map_or((path.as_str(), None), |(r, s)| (r, Some(s)));
                let mut a = Address { reader, root, steps: Vec::new() };
                if let Some(tail) = tail {
                    a.relative(c, tail)?;
                }
                a
            }
            Some(view) => Address::typed(c, ctx.replay, view)?,
            None => Address { reader, root: string(field(b, "subckt")?)?, steps: Vec::new() },
        })
    } else {
        None
    };
    // A subcircuit placement supplies a scope for local references. A
    // device placement supplies only a fallback when there is no target.
    let incoming =
        views.into_iter().enumerate().rev().map(|(i, v)| (v, i == 0 && target.is_some()));
    for (view, leaf_with_target) in incoming.chain(target.map(|v| (v, false))) {
        if let Some(name) = view.as_str() {
            let Some(a) = address.as_mut() else { return Ok(None) };
            // Display-only mappings can already include either the
            // complete address or the local definition's name.
            let mut previous = None;
            let path = match name.split_once('/') {
                Some((root, path)) if root == a.root => {
                    previous = Some(std::mem::take(&mut a.steps));
                    path
                }
                Some((root, path))
                    if at_top && binding.and_then(|b| optional(b, "subckt")) == Some(root) =>
                {
                    path
                }
                _ => name,
            };
            let parent = a.steps.len();
            a.relative(c, path)?;
            if leaf_with_target {
                c.work(1 + a.steps.len() as u64)?;
                let scope = a.reader.read("placement scope", |nl| {
                    let v = a.lookup(nl)?;
                    Ok((v.loc().clone(), v.definition().is_some()))
                });
                if read_member(scope)? != Some(true) {
                    if let Some(old) = previous {
                        a.steps = old;
                    } else {
                        a.steps.truncate(parent);
                    }
                }
            }
        } else if view.as_object().is_some() {
            if leaf_with_target && optional(view, "kind") == Some("device") {
                continue;
            }
            let v = Address::typed(c, ctx.replay, view)?;
            if let Some(a) = address.as_mut() {
                a.compose(c, v)?;
            } else {
                address = Some(v);
            }
        } else {
            return Ok(None);
        }
    }
    Ok(address)
}

pub(super) fn resolve<'a>(
    c: &mut GeomContext,
    ctx: Context<'a>,
    device: &str,
    explicit: Option<&Value>,
) -> Result<Option<Binding<'a>>> {
    let root = ctx.scene.occurrences[0].logical_root_id.as_deref();
    let roots = arr(ctx.evidence.fields().get("logical_roots").ok_or(Invalid("logical roots"))?)?;
    c.work(roots.len() as u64)?;
    let binding = present(
        roots
            .iter()
            .find(|r| optional(r, "logical_root_id") == root)
            .and_then(|r| r.get("top_netlist_binding")),
    );
    let mut at = ctx.at;
    let mut mapped = None;
    let targets = loop {
        c.work(1)?;
        let name = mapped.and_then(Value::as_str).unwrap_or(device);
        if let Some(parent) = ctx.scene.occurrences[at].parent {
            let p = index(parent)?;
            if let Some(t) = Edge::incoming(c, ctx, at, p)?.target(name) {
                at = p;
                if t.as_str().is_some() {
                    mapped = Some(t);
                    continue;
                }
                break std::slice::from_ref(t);
            }
        } else if let Some(t) = binding.and_then(|b| b.get("devmap")).and_then(|m| m.get(name)) {
            break std::slice::from_ref(t);
        }
        let devices = arr(field(ctx.cell(at).row, "devices")?)?;
        c.work(devices.len() as u64)?;
        if let Some(d) = devices.iter().find(|d| optional(d, "name") == Some(name)) {
            let refs = arr(field(d, "netlist_dev")?)?;
            if !refs.is_empty() {
                break refs;
            }
        }
        if let Some(v) = mapped {
            break std::slice::from_ref(v);
        }
        // A leaf placement bound directly to a device is itself a candidate.
        break &[];
    };
    if targets.len() > 1 && explicit.is_none() {
        return Ok(None);
    }
    // Compare typed selectors by their full composed address. A display
    // string alone cannot distinguish two netlists or a literal bus name
    // from an indexed element.
    let wanted = if let Some(v) = explicit.filter(|v| v.as_object().is_some()) {
        let Some(address) = candidate(c, ctx, ctx.at, binding, Some(v))? else { return Ok(None) };
        Some(address)
    } else {
        None
    };
    let mut found = None;
    for target in targets.iter().map(Some).chain(targets.is_empty().then_some(None)) {
        let Some(a) = candidate(c, ctx, at, binding, target)? else { return Ok(None) };
        c.work(1 + a.steps.len() as u64)?;
        let result = a.reader.read("device binding", |nl| {
            let v = a.lookup(nl)?;
            let selected = v.binding().and_then(|(member, element)| {
                if !matches!(member.target, laylark_netlist::Target::Device { .. }) {
                    return None;
                }
                let matches = match (&wanted, explicit) {
                    (_, None) => true,
                    (Some(w), _) => {
                        std::ptr::eq(w.reader, a.reader) && w.root == a.root && w.steps == a.steps
                    }
                    (None, Some(want)) => {
                        let name = want.as_str()?;
                        let key = if let Some(i) = &element.index {
                            format!("{}<{i}>", member.name)
                        } else {
                            member.name.clone()
                        };
                        let equal = |other: &str| {
                            other == key
                                || (member.dialect == laylark_netlist::Dialect::Spice
                                    && other.to_lowercase() == key)
                        };
                        equal(name)
                            || target.is_some_and(|t| {
                                t.as_str().or_else(|| optional(t, "path")) == Some(name)
                            })
                    }
                };
                Some(matches)
            });
            Ok((v.loc().clone(), selected))
        });
        match read_member(result)?.flatten() {
            None => return Ok(None),
            Some(false) => continue,
            Some(true) if found.is_some() => return Ok(None),
            Some(true) => {
                found = Some(Binding {
                    readers: Readers::Opened(a.reader),
                    root: a.root,
                    steps: Cow::Owned(a.steps),
                })
            }
        }
    }
    Ok(found)
}
