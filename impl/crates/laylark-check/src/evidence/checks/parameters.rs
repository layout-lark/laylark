//! I-11 controls agreement across dialect readers and owns their manifests.
use super::*;
pub(super) fn deferred(d: &Diagnostic) -> bool {
    matches!(d.code.as_str(), "E14-6" | "E14-7") || d.kind == Kind::Adapter
}
fn failed(e: OpenError) -> Result<Outcome> {
    match e {
        OpenError::Diagnostic(d) if deferred(&d) => Err(Error::Diagnostic(d)),
        OpenError::Diagnostic(d) if d.kind != Kind::ResourceAbort => {
            Ok(Outcome::unknown("unavailable schematic binding"))
        }
        other => Err(Error::Netlist(other)),
    }
}
// E.1 already guarantees canonical signed decimal integers and reduced
// fractions. This comparison also works for numbers wider than machine words.
fn same_scalar(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Integer(n), v @ Value::Object(_)) | (v @ Value::Object(_), Value::Integer(n)) => {
            optional(v, "den") == Some("1") && optional(v, "num") == Some(n.as_str())
        }
        _ => a == b,
    }
}

// A hashable dictionary key can itself be a nested tuple of scalar keys.
fn same_key(c: &mut GeomContext, a: &Value, b: &Value) -> Result<bool> {
    if a.as_array().is_none() || b.as_array().is_none() {
        return Ok(same_scalar(a, b));
    }
    let mut pending = Vec::new();
    push(&mut pending, (a, b))?;
    while let Some((a, b)) = pending.pop() {
        if let (Value::Array(x), Value::Array(y)) = (a, b) {
            if x.len() != y.len() {
                return Ok(false);
            }
            c.work(x.len() as u64)?;
            for pair in x.iter().zip(y) {
                push(&mut pending, pair)?;
            }
        } else if !same_scalar(a, b) {
            return Ok(false);
        }
    }
    Ok(true)
}

// E.3 encodes dictionaries as arrays of pairs. Their keys are immutable
// Laylark values, while the values can themselves contain dictionaries.
pub(super) fn equal(c: &mut GeomContext, left: &Value, right: &Value) -> Result<bool> {
    let mut stack = Vec::new();
    c.work(1)?;
    push(&mut stack, (left, right))?;
    while let Some((a, b)) = stack.pop() {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) if x.len() == y.len() => {
                c.work(x.len() as u64)?;
                for (key, v) in x {
                    let Some(other) = y.get(key) else { return Ok(false) };
                    if key != "entries" {
                        push(&mut stack, (v, other))?;
                        continue;
                    }
                    let (l, r) = (arr(v)?, arr(other)?);
                    if l.len() != r.len() {
                        return Ok(false);
                    }
                    c.work(l.len() as u64)?;
                    let mut used = vec_for(r.len())?;
                    used.resize(r.len(), false);
                    'pair: for pair in l {
                        let [k, value] = arr(pair)? else {
                            return Err(Invalid("parameter dictionary"));
                        };
                        for (i, candidate) in r.iter().enumerate() {
                            c.work(1)?;
                            let [rk, rv] = arr(candidate)? else {
                                return Err(Invalid("parameter dictionary"));
                            };
                            if !used[i] && same_key(c, k, rk)? {
                                used[i] = true;
                                push(&mut stack, (value, rv))?;
                                continue 'pair;
                            }
                        }
                        return Ok(false);
                    }
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                c.work(x.len() as u64)?;
                for pair in x.iter().zip(y) {
                    push(&mut stack, pair)?
                }
            }
            _ if !same_scalar(a, b) => return Ok(false),
            _ => {}
        }
    }
    Ok(true)
}
pub(super) fn compare(c: &mut GeomContext, ctx: &Context<'_>, p: &Value) -> Result<Outcome> {
    let name = optional(p, "param_name");
    if let Some(actual) = p.get("actual") {
        let mut out = Outcome::new(count(1));
        if !equal(c, actual, field(p, "expected")?)? {
            push(&mut out.units, Mark::Parameter(text(name.unwrap_or(""))?))?
        }
        return Ok(out);
    }
    let device = string(field(p, "device_name")?)?;
    let devices = arr(field(ctx.cell(ctx.at).row, "devices")?)?;
    c.work(devices.len() as u64)?;
    let Some(params) = devices
        .iter()
        .find(|d| optional(d, "name") == Some(device))
        .and_then(|d| d.get("params"))
        .and_then(|v| v.get("entries"))
        .and_then(Value::as_array)
    else {
        return Ok(Outcome::unknown("missing device snapshot"));
    };
    let selector = present(p.get("target_netlist_dev"));
    let binding = if let Some(reader) = ctx.bindings {
        match reader.resolve(&ctx.scene.occurrences, ctx.at as u64, device, selector) {
            Ok(b) => b,
            Err(e) => return failed(e),
        }
    } else {
        offline::resolve(c, *ctx, device, selector)?
    };
    let Some(binding) = binding else { return Ok(Outcome::unknown("unbound device")) };
    let mut keys = Vec::new();
    for entry in params {
        c.work(1)?;
        let [k, v] = arr(entry)? else { return Err(Invalid("parameter entry")) };
        if let Some(s) = k.as_str()
            && name.is_none_or(|n| n == s)
        {
            push(&mut keys, (s, v))?
        }
    }
    if name.is_some() && keys.is_empty() {
        return Ok(Outcome { selected: count(0), ..Outcome::unknown("missing device parameter") });
    }
    delivery::sort_work(c, keys.len())?;
    keys.sort_unstable_by_key(|k| k.0);
    let mut checked = 0u64;
    let mut out = Outcome::new(Selected::Unknown);
    for (key, v) in keys {
        c.work(binding.steps.len() as u64 + 1)?;
        let query = |nl: &laylark_netlist::Netlist| {
            let mut view = nl.subckt(binding.root)?;
            for (step, index) in binding.steps.iter() {
                view = view.member(step, index.as_ref())?
            }
            let value = if key == "count" { view.count()? } else { view.param(key)? };
            Ok((view.loc().clone(), value))
        };
        let expected = match binding.readers {
            Readers::Opened(r) => r.read(key, query),
            Readers::Single(nl) => query(nl).map(|(_, v)| v),
        };
        match expected {
            Ok(n) => {
                checked = checked.checked_add(1).ok_or(Error::limit("limit:parameters"))?;
                let actual = match v {
                    Value::Integer(s) => Num::parse_int(s, 10).ok(),
                    _ => number(v).ok(),
                };
                if actual.as_ref() != Some(&n) {
                    let path = parameter_path(c, binding.root, &binding.steps)?;
                    c.work(key.len() as u64)?;
                    push(&mut out.details.parameters, (path, delivery::copy_value(c, v)?, n))?;
                    push(&mut out.units, Mark::Parameter(text(key)?))?
                }
            }
            Err(d) if d.kind == Kind::ResourceAbort => {
                return Err(Error::Limit(LimitError::from_diagnostic(&d, "limit:netlist")));
            }
            Err(mut d) if deferred(&d) => {
                let path = parameter_path(c, binding.root, &binding.steps)?;
                *d = d.with_extra("check_instance", path).with_extra("check_parameter", text(key)?);
                return Err(Error::Diagnostic(d));
            }
            Err(_) => out.unchecked = Some("schematic parameter could not be read"),
        }
    }
    out.selected = Selected::Exact(checked);
    Ok(out)
}

fn parameter_path(c: &mut GeomContext, root: &str, steps: &[BindingStep<'_>]) -> Result<String> {
    let mut size = root.len() as u64;
    for (step, element) in steps {
        c.work(1)?;
        // Integral bus indices need at most one decimal digit per bit,
        // plus the sign and two delimiters.
        let suffix = element.as_ref().map_or(Some(0), |x| x.bit_size().checked_add(3));
        size = size
            .checked_add(1)
            .and_then(|n| n.checked_add(step.len() as u64))
            .and_then(|n| n.checked_add(suffix?))
            .ok_or(Error::limit("limit:parameter-path"))?;
    }
    c.work(size)?;
    let mut path = String::new();
    path.try_reserve_exact(index(size)?).map_err(|_| Error::limit("limit:parameter-path"))?;
    path.push_str(root);
    for (step, element) in steps {
        path.push('/');
        path.push_str(step);
        if let Some(x) = element {
            delivery::append(&mut path, format_args!("<{x}>"))?
        }
    }
    Ok(path)
}
#[test]
fn variable_path_bytes_are_precharged() {
    let steps = [("é".into(), None), ("device".into(), Some(27.into()))];
    let mut c = GeomContext::new(GeomLimits { work: 10, ..Default::default() });
    assert!(matches!(parameter_path(&mut c, "root", &steps), Err(Error::Limit(_))));
    assert_eq!(c.usage().work, 2);
    let mut c = GeomContext::new(Default::default());
    let result = parameter_path(&mut c, "root", &steps).unwrap();
    assert_eq!(result, "root/é/device<27>");
    assert!(c.usage().work >= result.len() as u64 + 2);
}
