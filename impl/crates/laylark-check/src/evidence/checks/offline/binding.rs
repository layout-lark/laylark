//! Decode the split top binding carried by some 0.2 producers. I-05's
//! binding schema describes both representations, but its semantic check
//! expects the canonical netlist_name/h_nl_md5 pair and inline devmap.
use super::*;
use laylark_evidence::SchemaError;

fn invalid(e: SchemaError) -> Error {
    match e {
        SchemaError::Limit => Error::limit("limit:evidence"),
        SchemaError::Invalid(reason) | SchemaError::At { reason, .. } => Invalid(reason),
        _ => Invalid("E.3 evidence"),
    }
}

// The canonical I-05 binding has no view slot. Keep each view alongside
// its logical root ordinal, including when multiple roots share a generation.
pub(in crate::evidence::checks) fn decode(
    bytes: &[u8],
) -> Result<(CheckEvidence, Vec<(usize, Value)>)> {
    let limits = laylark_evidence::Limits::default();
    let err = match CheckEvidence::decode(bytes, limits) {
        Ok(doc) => return Ok((doc, Vec::new())),
        Err(e @ SchemaError::Invalid("netlist_name")) => e,
        Err(e @ SchemaError::At { .. })
            if e.json_pointer().starts_with("/logical_roots/")
                && e.json_pointer().contains("/top_netlist_binding") =>
        {
            e
        }
        Err(e) => return Err(invalid(e)),
    };
    // Only adapt the affected binding objects. Keep the original binding
    // intact in the open map for I-05 to parse, including duplicate-key,
    // string, integer and nesting checks. The original bytes still bind E.4.
    let input = std::str::from_utf8(bytes).map_err(|_| Invalid("E.3 UTF-8"))?;
    let Some(roots) = member(input, "logical_roots") else { return Err(invalid(err)) };
    let mut indices = Vec::new();
    let mut staged = String::new();
    let mut start = 0;
    for (i, root) in parts(roots).enumerate() {
        let Some(b) = member(root, "top_netlist_binding")
            .filter(|s| member(s, "netlist").is_some() || member(s, "device_targets").is_some())
        else {
            continue;
        };
        let name = member(b, "netlist_name")
            .or_else(|| member(b, "netlist"))
            .ok_or(Invalid("netlist_name"))?;
        let h = member(b, "h_nl_md5").or_else(|| member(b, "hnl")).ok_or(Invalid("h_nl_md5"))?;
        let subckt = member(b, "subckt").ok_or(Invalid("subckt"))?;
        // b is a subslice of this root. Replace its exact span, even if
        // other maps or file contents contain an identical spelling.
        let offset = (b.as_ptr() as usize)
            .checked_sub(input.as_ptr() as usize)
            .ok_or(Invalid("binding offset"))?;
        let prefix = input.get(start..offset).ok_or(Invalid("binding offset"))?;
        push(&mut indices, i)?;
        delivery::append(
            &mut staged,
            format_args!(
                r#"{prefix}{{"netlist_name":{name},"h_nl_md5":{h},"subckt":{subckt},"netmap":{{}},"params":{{}},"devmap":{b}}}"#
            ),
        )?;
        start = offset + b.len();
    }
    if indices.is_empty() {
        return Err(invalid(err));
    }
    delivery::append(&mut staged, format_args!("{}", &input[start..]))?;
    let mut fields =
        CheckEvidence::decode(staged.as_bytes(), limits).map_err(invalid)?.into_fields();
    drop(staged);
    let Some(Value::Array(roots)) = fields.get_mut("logical_roots") else {
        return Err(Invalid("roots"));
    };
    let mut views = Vec::new();
    for i in indices {
        let root = object(roots.get_mut(i).ok_or(Invalid("binding index"))?)?;
        let b = root.get_mut("top_netlist_binding").ok_or(Invalid("binding"))?;
        *b = object(b)?.remove("devmap").ok_or(Invalid("binding"))?;
        if let Some(view) = normalize(object(b)?)? {
            push(&mut views, (i, view))?;
        }
    }
    Ok((CheckEvidence::from_fields(fields, limits).map_err(invalid)?, views))
}

fn object(v: &mut Value) -> Result<&mut Object> {
    if let Value::Object(o) = v { Ok(o) } else { Err(Invalid("binding object")) }
}

fn name_map(v: &mut Value) -> Result<()> {
    if let Value::Array(pairs) = v {
        let mut map = Object::new();
        for pair in pairs {
            let [name, target] = arr(pair)? else { return Err(Invalid("binding pair")) };
            if map.insert(text(string(name)?)?, Value::String(text(string(target)?)?)).is_some() {
                return Err(Invalid("duplicate binding name"));
            }
        }
        *v = Value::Object(map);
    }
    let map = object(v)?;
    if map.values().any(|v| v.as_str().is_none()) {
        return Err(Invalid("non-string name mapping"));
    }
    Ok(())
}

fn normalize(b: &mut Object) -> Result<Option<Value>> {
    let mut bound = None;
    if b.contains_key("netlist") {
        // Validate the closed split form before replacing any fields. Only
        // device_targets is optional. Even empty maps must be supplied.
        if b.keys().any(|k| {
            !matches!(
                k.as_str(),
                "netlist" | "hnl" | "subckt" | "netmap" | "devmap" | "view_ref" | "device_targets"
            )
        }) {
            return Err(Invalid("unknown split binding field"));
        }
        name_map(b.get_mut("netmap").ok_or(Invalid("netmap"))?)?;
        name_map(b.get_mut("devmap").ok_or(Invalid("devmap"))?)?;
        let view = b.remove("view_ref").ok_or(Invalid("view_ref"))?;
        if let Some(name) = reference(&view)?
            && (Some(name) != b.get("netlist").and_then(Value::as_str)
                || view.get("hnl") != b.get("hnl")
                || optional(&view, "kind") != Some("subckt")
                || present(view.get("subckt")).is_some_and(|s| Some(s) != b.get("subckt")))
        {
            return Err(Invalid("inconsistent top view"));
        }
        if view != Value::Null {
            bound = Some(view);
        }
        for (old, new) in [("netlist", "netlist_name"), ("hnl", "h_nl_md5")] {
            let v = b.remove(old).ok_or(Invalid("split binding"))?;
            if b.insert(new.into(), v).is_some() {
                return Err(Invalid("duplicate binding field"));
            }
        }
        b.insert("params".into(), Value::Object(Object::new()));
    }
    let Some(mut targets) = b.remove("device_targets") else { return Ok(bound) };
    let devices = object(b.entry("devmap".into()).or_insert_with(|| Value::Object(Object::new())))?;
    for (key, target) in std::mem::take(object(&mut targets)?) {
        reference(&target)?;
        // A display path may accompany a typed reference. Never discard a
        // conflicting typed fingerprint, even if this device is never read.
        if let Some(previous) = devices.get(&key)
            && previous != &target
            && (previous.as_str().is_none() || target.get("path") != Some(previous))
        {
            return Err(Invalid("conflicting top device targets"));
        }
        devices.insert(key, target);
    }
    Ok(bound)
}

// Split only the outermost members of an I-05 JSON object or array. Never
// search the raw document for substrings inside user keys or snapshot bytes.
fn parts(raw: &str) -> impl Iterator<Item = &str> {
    let raw = raw.trim();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escape = false;
    raw.get(1..raw.len().saturating_sub(1))
        .unwrap_or("")
        .split(move |ch| {
            if escape {
                escape = false;
            } else if ch == '"' {
                quoted = !quoted;
            } else if quoted {
                escape = ch == '\\';
            } else if ch == '{' || ch == '[' {
                depth += 1;
            } else if ch == '}' || ch == ']' {
                depth = depth.saturating_sub(1);
            } else if ch == ',' && depth == 0 {
                return true;
            }
            false
        })
        .map(str::trim)
}

fn member<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    if !raw.trim_start().starts_with('{') {
        return None;
    }
    parts(raw).find_map(|part| {
        let (key, value) = part.split_once(':')?;
        let key = key.trim().strip_prefix('"')?.strip_suffix('"')?;
        field_name(key, name).then(|| value.trim())
    })
}

// All binding field names are ASCII identifiers. A JSON producer may
// escape individual letters. I-05 decodes the actual contents and keys.
fn field_name(mut key: &str, name: &str) -> bool {
    for expected in name.bytes() {
        if let Some(tail) = key.strip_prefix(char::from(expected)) {
            key = tail;
        } else if let Some(tail) = key.strip_prefix(r"\u")
            && let Some((digits, rest)) = tail.split_at_checked(4)
            && u8::from_str_radix(digits, 16) == Ok(expected)
        {
            key = rest;
        } else {
            return false;
        }
    }
    key.is_empty()
}
