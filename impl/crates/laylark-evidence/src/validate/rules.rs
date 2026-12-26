use super::*;

enum Step<'a> {
    Child(Segment<'a>, &'a Value, &'static Value),
    Leave,
    Check(&'a Value, &'static Value),
    Selection(&'a Value),
    Region(&'a Value),
}

// Save errors relative to the anyOf value. This keeps the path of a
// partially matched branch until another branch actually succeeds.
struct Choice<'a> {
    stack_len: usize,
    path_len: usize,
    target: &'a Value,
    rest: &'static [Value],
    best: Option<SchemaError>,
}

pub(super) fn validate(value: &Value, schema: &'static Value, limits: Limits) -> Result {
    let mut stack = vec![Step::Check(value, schema)];
    let mut path = Vec::new();
    let mut choices: Vec<Choice<'_>> = Vec::new();
    loop {
        while choices.last().is_some_and(|choice| stack.len() == choice.stack_len) {
            choices.pop();
        }
        let Some(next) = stack.pop() else { return Ok(()) };
        let outcome = match next {
            Step::Child(segment, v, schema) => {
                path.push(segment);
                stack.push(Step::Leave);
                stack.push(Step::Check(v, schema));
                Ok(())
            }
            Step::Leave => {
                path.pop();
                Ok(())
            }
            Step::Selection(v) => object(v).and_then(expressions::validate_selection),
            Step::Region(v) => region::validate(v, limits),
            Step::Check(v, s) => step(v, s, limits, path.len(), &mut stack, &mut choices),
        };
        match outcome {
            Ok(()) => {}
            Err(mut error @ (Invalid(_) | SchemaError::At { .. })) => loop {
                let Some(mut choice) = choices.pop() else {
                    return Err(located(error, &path));
                };
                stack.truncate(choice.stack_len);
                error = located(error, &path[choice.path_len..]);
                path.truncate(choice.path_len);
                // Escaped RFC 6901 tokens contain no literal slash.
                if let Some(best) = choice.best
                    && best.json_pointer().matches('/').count()
                        > error.json_pointer().matches('/').count()
                {
                    error = best;
                }
                if let Some((next, rest)) = choice.rest.split_first() {
                    choice.best = Some(error);
                    choice.rest = rest;
                    stack.push(Step::Check(choice.target, next));
                    choices.push(choice);
                    break;
                }
                // No alternatives left. Carry the best failure up to the
                // enclosing choice, if any, without recursing.
            },
            Err(error) => return Err(error),
        }
    }
}

fn step<'a>(
    value: &'a Value,
    schema: &'static Value,
    limits: Limits,
    level: usize,
    stack: &mut Vec<Step<'a>>,
    choices: &mut Vec<Choice<'a>>,
) -> Result {
    let rule = object(schema)?;
    if let Some(reference) = rule.get("$ref") {
        let key = text(reference)?.strip_prefix("#/$defs/").expect("local reference");
        return match key {
            "diagnostic" => {
                let d = object(value)?;
                for field in ["context", "execution_context"] {
                    if let Some(ctx) = d.get(field).and_then(Value::as_object)
                        && (ctx.get("kind").and_then(Value::as_str) == Some("config_precheck")
                            || ctx.contains_key("stage")
                            || ctx.contains_key("step"))
                    {
                        let stage = ctx.get("stage").and_then(Value::as_str);
                        let step = ctx.get("step").and_then(Value::as_u64);
                        ensure(
                            matches!(
                                (stage, step),
                                (Some("assembly"), Some(1)) | (Some("netlist_map"), Some(6))
                            ),
                            "invalid preflight stage and step",
                        )
                        .at(field)?;
                        required(ctx, "json_pointer").at("json_pointer").at(field)?;
                    }
                }
                stack.push(Step::Check(value, &definitions()[key]));
                Ok(())
            }
            "json_pointer" => {
                let pointer = text(value)?;
                ensure(pointer.is_empty() || pointer.starts_with('/'), "invalid JSON pointer")?;
                ensure(
                    pointer.split('~').skip(1).all(|s| s.starts_with(['0', '1'])),
                    "invalid JSON pointer escape",
                )
            }
            "loc" | "cell_source" | "tech" => {
                let row = object(value)?;
                assembly::id(text(required(row, "root")?)?)?;
                assembly::relative(text(required(row, "file")?)?, true)?;
                stack.push(Step::Check(value, &definitions()[key]));
                Ok(())
            }
            "exact" => value.exact(limits.exact).map(drop),
            "bytes" => value.bytes(limits.max_logical_bytes).map(drop),
            "md5" => digest(value).map(drop),
            "config_md5" => {
                Md5Digest::from_config_hex(text(value)?).map(drop).map_err(SchemaError::scalar)
            }
            "raw_hex_16b" => {
                let raw = text(value)?;
                ensure(
                    raw.len() == 32
                        && raw.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                    "invalid GDS units hex",
                )
            }
            "arg" | "structural_value" => {
                // Dispatch tagged arguments on this work list. A failed payload
                // must keep its own path, even inside deeply nested containers.
                let options = array(&object(&definitions()[key])?["anyOf"])?;
                let selected = if key == "arg" {
                    match value.get("kind").and_then(Value::as_str) {
                        Some("num") => &options[0],
                        Some("int") => &options[1],
                        _ if value.get("kind").is_some() => {
                            return Err(Invalid("unknown argument kind").at("kind"));
                        }
                        _ => &options[2],
                    }
                } else {
                    structural_schema(value, options)?
                };
                stack.push(Step::Check(value, selected));
                Ok(())
            }
            "selection" => {
                stack.push(Step::Selection(value));
                stack.push(Step::Check(value, &definitions()[key]));
                Ok(())
            }
            "bounds" => bounds(value, limits, false).map(drop),
            "region" => {
                stack.push(Step::Region(value));
                stack.push(Step::Check(value, &definitions()[key]));
                Ok(())
            }
            _ => {
                stack.push(Step::Check(value, &definitions()[key]));
                Ok(())
            }
        };
    }
    if let Some(options) = rule.get("anyOf") {
        let opts = array(options)?;
        let Some((first, rest)) = opts.split_first() else {
            return Err(Invalid("no matching Appendix E alternative"));
        };
        if !rest.is_empty() {
            choices.push(Choice {
                stack_len: stack.len(),
                path_len: level,
                target: value,
                rest,
                best: None,
            });
        }
        stack.push(Step::Check(value, first));
        return Ok(());
    }
    if let Some(options) = rule.get("enum") {
        return ensure(array(options)?.contains(value), "unexpected constant");
    }
    let Some(kind) = rule.get("type") else {
        // Opaque extension maps have no reserved structural keys.
        return Ok(());
    };
    match text(kind)? {
        "null" => ensure(!present(value), "expected null"),
        "boolean" => ensure(matches!(value, Value::Bool(_)), "expected boolean"),
        "integer" => {
            let Value::Integer(s) = value else { return Err(Invalid("expected integer")) };
            if let Some(lo) = rule.get("minimum") {
                ensure(compare(s, lo)?.is_ge(), "integer below minimum")?;
            }
            if let Some(hi) = rule.get("maximum") {
                ensure(compare(s, hi)?.is_le(), "integer above maximum")?;
            }
            Ok(())
        }
        "string" => {
            let string = text(value)?;
            ensure(!rule.contains_key("minLength") || !string.is_empty(), "empty string")
        }
        "array" => {
            let elements = array(value)?;
            let n = elements.len() as u64;
            if let Some(min) = rule.get("minItems") {
                ensure(n >= number(min)?, "array too short")?;
            }
            if let Some(max) = rule.get("maxItems") {
                ensure(n <= number(max)?, "array too long")?;
            }
            if let Some(items) = rule.get("prefixItems") {
                for (i, (v, item)) in elements.iter().zip(array(items)?).enumerate().rev() {
                    stack.push(Step::Child(Segment::Index(i), v, item));
                }
            } else {
                let item = &rule["items"];
                for (i, v) in elements.iter().enumerate().rev() {
                    stack.push(Step::Child(Segment::Index(i), v, item));
                }
            }
            Ok(())
        }
        "object" => members(object(value)?, rule, stack),
        _ => unreachable!("embedded schema type"),
    }
}

fn compare(s: &str, limit: &Value) -> Result<std::cmp::Ordering> {
    use std::cmp::Ordering;
    let Value::Integer(bound) = limit else { return Err(Invalid("invalid integer bound")) };
    let order = s.len().cmp(&bound.len()).then_with(|| s.cmp(bound));
    Ok(match (s.starts_with('-'), bound.starts_with('-')) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (true, true) => order.reverse(),
        _ => order,
    })
}

fn members<'a>(o: &'a Object, rule: &'static Object, stack: &mut Vec<Step<'a>>) -> Result {
    if let Some(keys) = rule.get("required") {
        for k in array(keys)? {
            let key = text(k)?;
            ensure(o.contains_key(key), key).at(key)?;
        }
    }
    let start = stack.len();
    for (k, v) in o.iter().rev() {
        let child =
            rule.get("properties").and_then(|p| p.get(k)).unwrap_or(&rule["additionalProperties"]);
        if matches!(child, Value::Bool(false)) {
            stack.truncate(start);
            return Err(Invalid("unknown object member").at(k));
        }
        stack.push(Step::Child(Segment::Key(k), v, child));
    }
    Ok(())
}

fn structural_schema(value: &Value, options: &'static [Value]) -> Result<&'static Value> {
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::String(_) => "string",
        Value::Integer(_) => "integer",
        Value::Array(_) => "array",
        Value::Object(fields) => {
            for option in options {
                if let Some(props) = option.get("properties").and_then(Value::as_object)
                    && props.keys().any(|key| fields.contains_key(key))
                {
                    return Ok(option);
                }
                if let Some(reference) = option.get("$ref").and_then(Value::as_str) {
                    let keys: &[&str] = match reference {
                        "#/$defs/exact" => &["num", "den", "text"],
                        "#/$defs/bytes" => &["utf8", "bytes_hex"],
                        _ => continue,
                    };
                    if keys.iter().any(|&k| fields.contains_key(k)) {
                        return Ok(option);
                    }
                }
            }
            return Err(Invalid("unknown structural value"));
        }
    };
    options
        .iter()
        .find(|s| s.get("type").and_then(Value::as_str) == Some(kind))
        .ok_or(Invalid("invalid structural type"))
}
