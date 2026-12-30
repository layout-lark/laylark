//! Chapter 16 captures delayed selection trees and declarations. No checker
//! code runs while evaluating a design.
use super::*;
use delivery::{arr, int, layer, loc, obj, region, text};
use laylark_evidence::{Object, Value as V};

pub(super) fn annotation(name: &str) -> bool {
    name.starts_with("assert_") || name == "waiver"
}
fn bad() -> EvalError {
    error(codes::E16_2, "invalid assertion or selection operand")
}
fn waiver() -> EvalError {
    error(codes::E16_4, "invalid waiver")
}
fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c.is_whitespace() || matches!(c, ':' | '/' | '@'))
}
// Dynamic suffix of a cache key. Keep the lexical caller even when the
// waiver came from a helper or a generated descendant.
pub(super) struct WaiverRoute {
    caller: laylark_layout::CellSource,
    raw: String,
    target: V,
}
impl WaiverRoute {
    pub(super) fn matches(&self, deps: &crate::assembly::Dependencies) -> bool {
        waiver_target(deps, &self.caller, &self.raw).is_ok_and(|target| target == self.target)
    }
}

fn waiver_target(
    deps: &crate::assembly::Dependencies,
    src: &laylark_layout::CellSource,
    s: &str,
) -> Result<V> {
    use crate::assembly::{canonical, id, module, symbol};
    let mut parts = s.rsplit(':');
    let label = parts.next().ok_or_else(waiver)?;
    if !valid_name(label) {
        return Err(waiver());
    }
    let Some(cell) = parts.next() else { return Ok(V::Null) };
    let (lookup, method) = cell.split_once('.').map_or((cell, None), |(c, m)| (c, Some(m)));
    if !symbol(lookup, false) || method.is_some_and(|m| !symbol(m, false)) {
        return Err(waiver());
    }
    let Some(path) = parts.next() else { return Ok(V::Null) };
    if parts.next().is_some() {
        return Err(waiver());
    }
    if !path.starts_with("./") && !path.starts_with('@') {
        let (root, rel) = path.split_once('/').map_or((path, None), |(r, f)| (r, Some(f)));
        if !id(root) || rel.is_some_and(|f| module(f, false).as_deref() != Some(f)) {
            return Err(waiver());
        }
        return Ok(V::Null);
    }
    // Form 3 is root-relative even inside a nested lexical helper.
    let path = canonical(path, "_.lyk").ok_or_else(waiver)?;
    let ((root, file), mut cell) = deps.resolve(&src.root.0, &src.module, &path, lookup)?;
    if let Some(method) = method {
        cell.push('.');
        cell.push_str(method);
    }
    Ok(obj([
        ("root", text(root)),
        ("file", text(file)),
        ("cell", text(cell)),
        ("assert_name", text(label)),
    ]))
}
pub(super) fn selector(op: &str) -> Option<(&'static str, &'static str)> {
    Some(match op {
        "own" | "self" | "final" => ("geometry", "layer window?"),
        "region" => ("geometry", "geom"),
        "net" => ("geometry", "name layer? window?"),
        "self_devices" => ("device", "cls? body? net?"),
        "self_pins" => ("pin", "name? layer? direction? use? own_only?"),
        "self_nets" => ("net", "name?"),
        "devices_in" => ("device", "geom_sel mode?"),
        "pins_in" => ("pin", "geom_sel mode?"),
        "region_of" => ("geometry", "obj_sel layer?"),
        "fill_holes" => ("geometry", "geom_sel"),
        _ => return None,
    })
}
pub(super) fn slots<'a>(
    form: &'a str,
    a: &[Id],
    kw: &[Kw<'_>],
) -> Result<Vec<(&'a str, Option<Id>)>> {
    let mut pos = true;
    let mut out = Vec::new();
    let mut named = 0;
    for key in form.split_whitespace() {
        if key == "*" {
            pos = false;
            continue;
        }
        let name = key.trim_end_matches('?');
        let mut v = if pos { a.get(out.len()).copied() } else { None };
        if !pos && a.len() > out.len() {
            return Err(signature());
        }
        if let Some((_, x)) = kw.iter().find(|p| p.0 == name) {
            if v.is_some() {
                return Err(signature());
            }
            v = Some(*x);
            named += 1;
        }
        if v.is_none() && !key.ends_with('?') {
            return Err(signature());
        }
        out.push((name, v))
    }
    if a.len() > out.len() || named != kw.len() {
        return Err(signature());
    }
    Ok(out)
}
fn operand(e: EvalError) -> EvalError {
    match e {
        EvalError::Diagnostic(d) if d.kind == laylark_diag::Kind::Error => bad(),
        e => e,
    }
}
fn to_connect(e: EvalError) -> EvalError {
    match e {
        EvalError::Diagnostic(d) if d.kind == laylark_diag::Kind::Error => bad_connect(),
        e => e,
    }
}
fn to_waiver(e: EvalError) -> EvalError {
    match e {
        EvalError::Diagnostic(d) if d.kind == laylark_diag::Kind::Error => waiver(),
        e => e,
    }
}
impl Engine<'_, '_> {
    fn string_arg(&self, x: Id) -> Result<&str> {
        self.string(x).ok().filter(|s| !s.is_empty()).ok_or_else(bad)
    }
    fn selection(&mut self, x: Id, kinds: &[&str]) -> Result<(&'static str, V)> {
        if let Ok(d) = self.dv(x)
            && let Domain::Selection(k, v) = d.as_ref()
            && (kinds.is_empty() || kinds.contains(k))
        {
            delivery::charge(&mut self.run.budget, v)?;
            return Ok((*k, obj([("selection", v.clone())])));
        }
        Err(bad())
    }
    fn selection_area(&mut self, x: Id, window: bool) -> Result<V> {
        if !matches!(self.data(x).kind(), "box" | "region")
            && (window || self.data(x).kind() != "polygon")
        {
            return Err(bad());
        }
        let r = self.area_shape(x)?;
        region(&mut self.run.job.geom, &r)
    }
    fn positive_layer(&self, x: Id) -> Result<V> {
        let l = self.layer(x).map_err(operand)?;
        if l.datatype() < 0 {
            return Err(bad());
        }
        Ok(layer(&l))
    }
    pub(super) fn select(&mut self, op: &str, a: &[Id], kw: &[Kw<'_>]) -> Result<Id> {
        let mut args = vec![];
        let kind = if let [a, b] = a
            && matches!(op, "|" | "-" | "&")
        {
            let (k, l) = self.selection(*a, &[])?;
            let (_, r) = self.selection(*b, &[k])?;
            args.extend([l, r]);
            k
        } else {
            let (k, form) = selector(op).ok_or_else(bad)?;
            for (key, id) in slots(form, a, kw)? {
                let value = match (key, self.opt(id)) {
                    ("own_only", _) => V::Bool(self.flag(id).map_err(operand)?),
                    ("mode", _) => {
                        let m = if let Some(i) = id { self.string_arg(i)? } else { "intersects" };
                        if !matches!(m, "intersects" | "inside") {
                            return Err(bad());
                        }
                        text(m)
                    }
                    ("layer", Some(i)) => {
                        if op == "region_of"
                            && args
                                .first()
                                .and_then(|v: &V| v.get("selection"))
                                .and_then(|v| v.get("kind"))
                                .and_then(V::as_str)
                                == Some("device")
                        {
                            return Err(bad());
                        }
                        obj([("layer", self.positive_layer(i)?)])
                    }
                    ("window" | "geom", Some(i)) => {
                        obj([("region", self.selection_area(i, key == "window").map_err(operand)?)])
                    }
                    ("obj_sel", Some(i)) => self.selection(i, &["device", "pin", "net"])?.1,
                    ("geom_sel", Some(i)) => self.selection(i, &["geometry"])?.1,
                    (_, Some(i)) => {
                        let s = self.string_arg(i)?;
                        if key == "direction"
                            && !matches!(s, "input" | "output" | "inout" | "tristate" | "feedthru")
                            || key == "use"
                                && !matches!(s, "signal" | "power" | "ground" | "clock" | "analog")
                        {
                            return Err(bad());
                        }
                        text(s)
                    }
                    (_, None) if form.split_whitespace().any(|n| n == key) => return Err(bad()),
                    _ => V::Null,
                };
                args.push(value);
            }
            k
        };
        let v = obj([("kind", text(kind)), ("op", text(op)), ("args", V::Array(args))]);
        self.charge_tree(&v)?;
        self.domain(Domain::Selection(kind, v))
    }
    pub(super) fn charge_tree(&mut self, v: &V) -> Result<()> {
        let mut todo = vec![(v, 0u32)];
        while let Some((v, depth)) = todo.pop() {
            if depth > 76 {
                return Err(limit("depth"));
            }
            self.run.budget.reserve(64)?;
            match v {
                V::Object(m) => todo.extend(m.values().map(|v| (v, depth + 1))),
                V::Array(xs) => todo.extend(xs.iter().map(|v| (v, depth + 1))),
                V::String(s) => self.run.budget.reserve(s.len() as u64)?,
                _ => {}
            }
        }
        Ok(())
    }
    fn param(&mut self, cls: &str, key: &str, id: Option<Id>, bare: bool) -> Result<V> {
        let Some(i) = self.opt(id) else {
            return match key {
                "expect" if cls != "count" && !bare => Ok(V::Null),
                "min_area" | "max_area" if !bare => Ok(V::Null),
                "window" | "nets" | "target_netlist_dev" | "actual" | "expected" => Ok(V::Null),
                "param_name" if !bare => Ok(V::Null),
                _ => Err(bad()),
            };
        };
        Ok(match key {
            "expect" => {
                let n = self.integer(i).map_err(operand)?;
                if n < Num::ZERO {
                    return Err(bad());
                }
                int(n)
            }
            "d" => {
                let d = self.number(i).map_err(operand)?;
                if d < Num::ZERO || (d.is_zero() && cls != "enclosure") {
                    return Err(bad());
                }
                V::from(&d)
            }
            "min_area" => {
                let a = self.number(i).map_err(operand)?;
                if a < Num::ZERO {
                    return Err(bad());
                }
                V::from(&a)
            }
            "max_area" => {
                let a = self.number(i).map_err(operand)?;
                if a <= Num::ZERO {
                    return Err(bad());
                }
                V::from(&a)
            }
            "axis" => {
                let Some(xs) = self.data(i).tuple_slice() else { return Err(bad()) };
                let &[x, y] = xs else { return Err(bad()) };
                let axis = self.string_arg(x)?;
                if !matches!(axis, "x" | "y") {
                    return Err(bad());
                }
                arr([text(axis), V::from(&self.number(y).map_err(operand)?)])
            }
            "scope" => {
                let s = self.string_arg(i)?;
                if !matches!(s, "self" | "own" | "global" | "outside") {
                    return Err(bad());
                }
                text(s)
            }
            "window" | "region" => self.selection_area(i, false)?,
            "layer" => self.positive_layer(i)?,
            "actual" | "expected" => self.structural(i, true).map_err(operand)?,
            "target" if cls == "connected" => text(self.string_arg(i)?),
            "devices" => self.selection(i, &["device"])?.1,
            "pins" => self.selection(i, &["pin"])?.1,
            "selection" => self.selection(i, &[])?.1,
            "nets" => match self.data(i) {
                Data::Str(_) => arr([text(self.string_arg(i)?)]),
                Data::List(xs) => V::Array(
                    xs.iter().map(|&x| self.string_arg(x).map(text)).collect::<Result<_>>()?,
                ),
                _ => self.selection(i, &["net"])?.1,
            },
            "target_netlist_dev" => self.assertion_device(i).map_err(operand)?,
            "target" | "target_a" | "target_b" | "outer" | "inner" | "ring" => {
                if bare || self.data(i).kind() == "layer" && !matches!(cls, "space" | "width") {
                    obj([("layer", self.positive_layer(i)?)])
                } else {
                    self.selection(i, &["geometry"])?.1
                }
            }
            _ => text(self.string_arg(i)?),
        })
    }
    pub(super) fn annotate(
        &mut self,
        name: &str,
        a: &[Id],
        kw: &[Kw<'_>],
        span: Span,
    ) -> Result<Id> {
        if self.run.job.defaults != 0
            || self.run.job.read_only_before.is_some()
            || self.run.job.naming.is_some()
            || self.run.job.active.is_empty()
        {
            return Err(domain::phase());
        }
        if name == "waiver" {
            return self.waive(a, kw, span);
        }
        let cls = name.trim_start_matches("assert_");
        let has = |k: &str| kw.iter().any(|p| p.0 == k);
        let form = match cls {
            "keepout" => "layer region scope * name?",
            "count" => "selection expect * name?",
            "space"
                if has("target_a")
                    || has("target_b")
                    || a.get(1).is_some_and(|&i| self.data(i).kind() == "selection") =>
            {
                "target_a target_b d * name? expect?"
            }
            "space" | "width"
                if has("layer")
                    || has("window")
                    || a.first().is_some_and(|&i| self.data(i).kind() == "layer") =>
            {
                "layer d window? * name? expect?"
            }
            "space" | "width" => "target d * name? expect?",
            "enclosure" => "outer inner d * name? expect?",
            "area" => "target min_area? max_area? * window? name? expect?",
            "inside_ring" => "devices ring * name? expect?",
            "connected" => "target * name? expect?",
            "isolated" => "nets? * name? expect?",
            "symmetric" => "target axis * name? expect?",
            "param_match" if a.len() == 3 || has("actual") || has("expected") => {
                "param_name actual expected * name? expect?"
            }
            "param_match" => "device_name param_name? * target_netlist_dev? name? expect?",
            _ => return Err(signature()),
        };
        let mut params = Object::new();
        let mut label = None;
        for (mut k, v) in slots(form, a, kw)? {
            if k == "name" {
                label = self.opt(v);
                continue;
            }
            if cls == "connected" && v.is_some_and(|i| self.data(i).kind() == "selection") {
                k = "pins"
            }
            if k == "param_name" && form.starts_with("param_name") && self.opt(v).is_none() {
                return Err(bad());
            }
            params.insert(k.into(), self.param(cls, k, v, false)?);
        }
        if cls == "area" {
            let exact_limit = laylark_evidence::Limits::default().exact;
            let min_a = params
                .get("min_area")
                .filter(|v| !matches!(v, V::Null))
                .map(|v| v.exact(exact_limit).map_err(|_| bad()))
                .transpose()?;
            let max_a = params
                .get("max_area")
                .filter(|v| !matches!(v, V::Null))
                .map(|v| v.exact(exact_limit).map_err(|_| bad()))
                .transpose()?;
            if min_a.is_none() && max_a.is_none() {
                return Err(bad());
            }
            if let (Some(lo), Some(hi)) = (&min_a, &max_a)
                && lo > hi
            {
                return Err(bad());
            }
            if params.get("target").is_some_and(|t| t.get("selection").is_some())
                && params.get("window").is_some_and(|w| !matches!(w, V::Null))
            {
                return Err(bad());
            }
        }
        let label = label.map(|i| self.string_arg(i).map(str::to_owned)).transpose()?;
        let site = self.location(span);
        let key = (self.cst.source().path().clone(), span.start);
        let light_trace = self.run.job.light_trace;
        let ac = self.run.job.active.last_mut().ok_or_else(domain::phase)?;
        if let Some(s) = &label {
            if !valid_name(s) {
                return Err(bad());
            }
            if !ac.assertion_names.insert(s.clone()) {
                return Err(error(codes::E16_3, "duplicate assertion name"));
            }
        }
        let exec_seq = if light_trace {
            0
        } else {
            let seq = ac.marks.executed.entry(key).or_default();
            let cur = *seq;
            *seq += 1;
            cur
        };
        let row = obj([
            ("cls", text(cls)),
            ("loc", loc(&site)),
            ("exec_seq", int(exec_seq)),
            ("name", label.map_or(V::Null, text)),
            ("params", V::Object(params)),
        ]);
        self.save_mark(row, None, false)
    }
    fn waive(&mut self, a: &[Id], kw: &[Kw<'_>], span: Span) -> Result<Id> {
        let [r, t, c, p, area, path, max] = domain::bind(
            ["reason", "target?", "cls?", "params?", "region?", "path?", "max_hits?"],
            7,
            a,
            kw,
        )?
        .map(|i| self.opt(i));
        let string = |i| self.string_arg(i).map(str::to_owned).map_err(to_waiver);
        let reason = string(r.ok_or_else(waiver)?)?;
        let target = t.map(string).transpose()?;
        let cls = c.map(string).transpose()?;
        if target.is_some() == cls.is_some()
            || t.is_some() && p.is_some()
            || c.is_some() && area.is_none() && path.is_none()
        {
            return Err(waiver());
        }
        let mut params = Object::new();
        if let Some(cls) = &cls {
            let keys = match cls.as_str() {
                "keepout" => "layer region scope",
                "width" | "space" => "layer d window expect",
                "enclosure" => "outer inner d expect",
                "area" => "target min_area max_area window expect",
                "symmetric" => "target axis expect",
                "inside_ring" => "ring expect",
                "isolated" | "count" => "expect",
                "connected" => "target expect",
                "param_match" => "param_name actual expected device_name expect",
                _ => return Err(waiver()),
            };
            if let Some(p) = p {
                for (k, v) in self.named(p).map_err(to_waiver)? {
                    if !keys.split_whitespace().any(|n| n == k) {
                        return Err(waiver());
                    }
                    params
                        .insert(k.clone(), self.param(cls, &k, Some(v), true).map_err(to_waiver)?);
                }
                if cls == "area"
                    && let (Some(lo), Some(hi)) = (params.get("min_area"), params.get("max_area"))
                {
                    let exact_limit = laylark_evidence::Limits::default().exact;
                    let lo = lo.exact(exact_limit).map_err(|_| waiver())?;
                    let hi = hi.exact(exact_limit).map_err(|_| waiver())?;
                    if lo > hi {
                        return Err(waiver());
                    }
                }
            }
        }
        let area = area
            .map(|i| self.selection_area(i, false))
            .transpose()
            .map_err(to_waiver)?
            .unwrap_or(V::Null);
        if area.as_array().is_some_and(|v| v.is_empty()) {
            return Err(waiver());
        }
        let max = max
            .map(|i| self.param("count", "expect", Some(i), true))
            .transpose()
            .map_err(to_waiver)?
            .unwrap_or(V::Null);
        let ac = self.run.job.active.last().ok_or_else(domain::phase)?;
        let path_value = if let Some(i) = path {
            let v = self.dv(i).map_err(to_waiver)?;
            let Domain::Placement(p) = v.as_ref() else { return Err(waiver()) };
            arr([
                int(p.id().place_seq),
                p.id().member.map_or(V::Null, |(x, y)| arr([int(x), int(y)])),
            ])
        } else {
            V::Null
        };
        let resolved = target
            .as_deref()
            .map(|s| waiver_target(&self.run.dependencies, &self.program.source, s))
            .transpose()?
            .unwrap_or(V::Null);
        if self.run.job.options.cache
            && resolved != V::Null
            && let Some(raw) = &target
        {
            self.run.job.routes.push(Arc::new(WaiverRoute {
                caller: self.program.source.clone(),
                raw: raw.clone(),
                target: resolved.clone(),
            }));
        }
        let row = obj([
            ("reason", text(reason)),
            ("resolved_target", resolved),
            ("target", target.map_or(V::Null, text)),
            ("cls", cls.map_or(V::Null, text)),
            ("params", V::Object(params)),
            ("region", area),
            ("path", path_value),
            ("max_hits", max),
            ("loc", loc(&self.location(span))),
            ("waiver_seq", int(ac.marks.waivers.len())),
        ]);
        self.save_mark(row, path, true)
    }
    fn save_mark(&mut self, row: V, path: Option<Id>, is_waiver: bool) -> Result<Id> {
        self.charge_tree(&row)?;
        let handle = path.map(|i| self.dv(i)).transpose()?;
        let light_trace = self.run.job.light_trace;
        let ac = self.run.job.active.last_mut().ok_or_else(domain::phase)?;
        let builder = ac.builder.as_mut().ok_or_else(domain::phase)?;
        let mut canonical = row.as_object().ok_or_else(invalid)?.clone();
        for k in ["loc", "exec_seq", "waiver_seq"] {
            canonical.remove(k);
        }
        let key = format!("{:?}", V::Object(canonical)).into_bytes().into();
        if let Some(Domain::Placement(p)) = handle.as_deref() {
            builder.annotate_placement(p, key).map_err(|e| to_waiver(e.into()))?;
        } else {
            builder.annotate(key)?;
        }
        if !light_trace {
            let rows = if is_waiver { &mut ac.marks.waivers } else { &mut ac.marks.assertions };
            rows.try_reserve(1).map_err(|_| limit("memory"))?;
            rows.push(row);
        }
        self.alloc(Data::None)
    }
}

impl Engine<'_, '_> {
    pub(super) fn rule(&mut self, name: &str, a: &[Id], kw: &[Kw<'_>]) -> Result<Id> {
        use domain::bind;
        let (kind, row) = match name {
            "connectivity" => {
                let [conds, derived, rules, stops, pins] =
                    bind(["conductors", "derive?", "connect?", "stop?", "pin_map?"], 3, a, kw)?;
                let list = |id| match self.opt(id).map(|i| self.data(i)) {
                    None => Ok(Vec::new()),
                    Some(Data::List(v)) => Ok(v.clone()),
                    _ => Err(bad_rule()),
                };
                let mut conductors = vec![];
                let mut derive = vec![];
                let mut connect = vec![];
                let mut pin_map = BTreeMap::new();
                let mut stop = BTreeMap::new();
                let mut names = BTreeMap::new();
                let derived = list(derived)?;
                let conds = list(conds)?;
                let rules = list(rules).map_err(to_connect)?;
                for id in derived {
                    let d = self.dv(id).map_err(|_| bad_rule())?;
                    let Domain::Derived(key) = d.as_ref() else { return Err(bad_rule()) };
                    let (name, expr) = self.run.job.layers.definition(*key)?;
                    self.run.budget.reserve(
                        (name.len() as u64).checked_mul(2).ok_or_else(|| limit("memory"))?,
                    )?;
                    let mut expr = self.run.job.layers.encode(&mut self.run.budget, expr)?;
                    resolve_refs(&mut expr, &names)?;
                    if names.insert(name.to_owned(), *key).is_some() {
                        return Err(bad_rule());
                    }
                    derive.push(obj([("name", text(name)), ("expr", expr)]));
                }
                for id in conds {
                    let mut v = self.rule_ref(id)?;
                    resolve_refs(&mut v, &names)?;
                    if conductors.contains(&v) {
                        return Err(bad_rule());
                    }
                    conductors.push(v);
                }
                if conductors.is_empty() {
                    return Err(bad_rule());
                }
                for id in rules {
                    let d = self.dv(id).map_err(to_connect)?;
                    let Domain::Rule("connect_rule", v) = d.as_ref() else {
                        return Err(bad_connect());
                    };
                    self.charge_tree(v)?;
                    let mut v = v.clone();
                    resolve_refs(&mut v, &names).map_err(to_connect)?;
                    if !v.get("to").is_some_and(|x| conductors.contains(x))
                        || v.get("joins")
                            .and_then(V::as_array)
                            .is_none_or(|xs| xs.iter().any(|x| !conductors.contains(x)))
                    {
                        return Err(bad_connect());
                    }
                    connect.push(v);
                }
                if let Some(i) = self.opt(pins) {
                    for j in 0..self.dict(i).map_err(|_| bad_rule())?.len() {
                        let (k, v) = self.dict(i)?[j];
                        let l = self.layer(k).map_err(|_| bad_rule())?;
                        let mut targets = self.rule_refs(v)?;
                        for target in &mut targets {
                            resolve_refs(target, &names)?;
                        }
                        if l.datatype() < 0
                            || targets.is_empty()
                            || targets.iter().any(|x| !conductors.contains(x))
                        {
                            return Err(bad_rule());
                        }
                        pin_map.insert(l.clone(), arr([layer(&l), arr(targets)]));
                    }
                }
                if let Some(i) = self.opt(stops) {
                    for j in 0..self.dict(i).map_err(|_| bad_rule())?.len() {
                        let (k, v) = self.dict(i)?[j];
                        let mut key = self.rule_ref(k)?;
                        resolve_refs(&mut key, &names)?;
                        let n = conductors.iter().position(|x| x == &key).ok_or_else(bad_rule)?;
                        let mut mask = self.blocker(v)?;
                        resolve_refs(&mut mask, &names)?;
                        if stop.insert(n, arr([int(n), mask])).is_some() {
                            return Err(bad_rule());
                        }
                    }
                }
                (
                    "connectivity",
                    obj([
                        ("derive", arr(derive)),
                        ("conductors", arr(conductors)),
                        ("connect", arr(connect)),
                        ("stop", arr(stop.into_values())),
                        ("pin_map", arr(pin_map.into_values())),
                    ]),
                )
            }
            "connect" => {
                let [via, joins, to, stop, within] =
                    bind(["via", "joins", "to", "stop?", "within?"], 3, a, kw)?;
                // §15.3.3 accepts an ordinary, special or named layer, never an
                // anonymous expression, in any connection endpoint.
                let via = self.rule_ref(via.ok_or_else(bad_connect)?).map_err(to_connect)?;
                let joins = self.rule_refs(joins.ok_or_else(signature)?).map_err(to_connect)?;
                let to = self.rule_ref(to.ok_or_else(bad_connect)?).map_err(to_connect)?;
                if joins.is_empty() {
                    return Err(bad_connect());
                }
                let mut mask = |v| {
                    self.opt(v)
                        .map(|i| self.blocker(i))
                        .transpose()
                        .map_err(to_connect)
                        .map(|v| v.unwrap_or(V::Null))
                };
                let stop = mask(stop)?;
                let within = mask(within)?;
                (
                    "connect_rule",
                    obj([
                        ("via", via),
                        ("joins", arr(joins)),
                        ("to", to),
                        ("stop", stop),
                        ("within", within),
                    ]),
                )
            }
            _ => return self.derived(name, a, kw),
        };
        self.charge_tree(&row)?;
        self.domain(Domain::Rule(kind, row))
    }
}
pub(super) fn bad_rule() -> EvalError {
    error(codes::E15_1, "invalid layer or connectivity table")
}
fn bad_connect() -> EvalError {
    error(codes::E15_2, "invalid via connection")
}

// Named operands carry a private interned definition key up to the point
// where the ordered declaration table becomes available. Strip it for E.3.
fn resolve_refs(root: &mut V, names: &BTreeMap<String, u32>) -> Result<()> {
    let mut todo = vec![root];
    while let Some(v) = todo.pop() {
        match v {
            V::Object(o) => {
                if let Some(key) = o.remove("_definition") {
                    let name = o.get("derived").and_then(V::as_str).ok_or_else(bad_rule)?;
                    if u64::from(*names.get(name).ok_or_else(bad_rule)?)
                        != key.as_u64().ok_or_else(bad_rule)?
                    {
                        return Err(bad_rule());
                    }
                }
                todo.try_reserve(o.len()).map_err(|_| limit("memory"))?;
                todo.extend(o.values_mut());
            }
            V::Array(a) => {
                todo.try_reserve(a.len()).map_err(|_| limit("memory"))?;
                todo.extend(a.iter_mut());
            }
            _ => {}
        }
    }
    Ok(())
}
