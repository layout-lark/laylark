//! I-10 load and I-06 recording take typed requests. W15 deliver_config
//! remains authoritative for staged errors and the portable artifacts.
use super::*;
use laylark_eval::{
    AllowOverrides, ArgumentValue as Arg, GdsName, LoadOverride, MountKind, MountMaturity,
    MountVisibility, MountedRoot, NetlistBinding, NetlistOverride, SingleCell, Tech,
};
use laylark_host::VPath;
use laylark_num::Num;
use std::collections::BTreeMap;

fn invalid() -> Failure {
    Failure::usage("inconsistent typed evaluation request")
}
fn exact(v: &Value) -> Result<Num, Failure> {
    v.exact(laylark_evidence::Limits::default().exact).map_err(|_| invalid())
}
fn strings(v: &Value, key: &str) -> Option<BTreeMap<String, String>> {
    Some(
        v.get(key)?
            .as_object()?
            .iter()
            .filter_map(|(k, s)| Some((k.clone(), s.as_str()?.into())))
            .collect(),
    )
}
fn optional(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(Into::into)
}

pub(super) fn request(
    f: &Object,
    mut grant: impl FnMut(&str) -> Result<VPath, Failure>,
    full: bool,
) -> Result<(Config, GenerateOptions), Failure> {
    let mut cfg = Config {
        limits: eval_limits(f),
        production: matches!(f.get("production"), Some(Value::Bool(true))),
        ..Default::default()
    };
    let mut opts = GenerateOptions::default();
    for (id, row) in f.get("roots").and_then(Value::as_object).ok_or_else(invalid)? {
        let mut root = MountedRoot::new(grant(field(row, "path")?)?);
        root.label = optional(row, "label");
        if let Some(k) = optional(row, "kind").and_then(|s| MountKind::parse(&s)) {
            root.kind = k;
        }
        if let Some(m) = optional(row, "maturity").and_then(|s| MountMaturity::parse(&s)) {
            root.maturity = m;
        }
        if let Some(v) = optional(row, "visibility").and_then(|s| MountVisibility::parse(&s)) {
            root.visibility = v;
        }
        if let Some(a) = optional(row, "allow_overrides").and_then(|s| AllowOverrides::parse(&s)) {
            root.allow_overrides = a;
        }
        root.mounts = strings(row, "mounts").unwrap_or_default();
        for g in row.get("gds_names").and_then(Value::as_array).unwrap_or_default() {
            root.gds_names.push(GdsName {
                pattern: field(g, "pattern")?.into(),
                template: field(g, "template")?.into(),
            });
        }
        cfg.roots.insert(id.clone(), root);
    }
    for r in array(f, "load_overrides") {
        cfg.load_overrides.push(LoadOverride {
            caller_root: field(r, "caller_root")?.into(),
            caller_file: optional(r, "caller_file"),
            from_path: field(r, "from_path")?.into(),
            from_symbol: field(r, "from_symbol")?.into(),
            to_root: field(r, "to_root")?.into(),
            to_path: field(r, "to_path")?.into(),
            to_symbol: field(r, "to_symbol")?.into(),
        });
    }
    if let Some(cell @ Value::Object(_)) = f.get("single_cell") {
        opts.single_cell = Some(single(cell)?);
    } else {
        cfg.entry_root = text(f, "entry_root").ok_or_else(invalid)?.into();
        cfg.entry_file = text(f, "entry_file").ok_or_else(invalid)?.into();
        cfg.entry_name = text(f, "entry_name").map(Into::into);
    }
    for dir in array(f, "gds_search_paths") {
        opts.gds_search_paths.push(grant(dir.as_str().ok_or_else(invalid)?)?);
    }
    if !full {
        return Ok((cfg, opts));
    }
    if let Some(map) = f.get("netlist_map").and_then(Value::as_object) {
        for (name, row) in map {
            let roots = row
                .get("roots")
                .and_then(Value::as_array)
                .map(|paths| {
                    paths
                        .iter()
                        .map(|p| grant(p.as_str().ok_or_else(invalid)?))
                        .collect::<Result<_, Failure>>()
                })
                .transpose()?;
            cfg.netlist_map.insert(
                name.clone(),
                NetlistOverride {
                    path: field(row, "path")?.into(),
                    format: optional(row, "format"),
                    md5: optional(row, "md5"),
                    section: optional(row, "section"),
                    roots,
                },
            );
        }
    }
    opts.lenient = text(f, "mode") == Some("lenient");
    if let Some(row) = f.get("lenient") {
        opts.netlist_rounding = row.get("sqrt_floor_to").map(exact).transpose()?;
        if let Some(grid) = row.get("grid") {
            opts.measurement_default =
                Some((exact(grid)?, optional(row, "rounding").unwrap_or_default()));
        }
    }
    Ok((cfg, opts))
}

fn single(cell: &Value) -> Result<SingleCell, Failure> {
    let tech = cell.get("tech").ok_or_else(invalid)?;
    let declaration = |key| cell.get(key).map(|v| argument(v, false)).transpose();
    let named = |key| {
        cell.get(key).map(|v| dictionary(v.as_object().ok_or_else(invalid)?, false)).transpose()
    };
    let units = match declaration("units")? {
        Some(Arg::List(ref mut a)) => Some(Arg::Tuple(std::mem::take(a))),
        other => other,
    };
    let netlist_binding = if let Some(b @ Value::Object(_)) = cell.get("netlist_binding") {
        Some(NetlistBinding {
            netlist: field(b, "netlist")?.into(),
            subckt: field(b, "subckt")?.into(),
            netmap: strings(b, "netmap"),
            devmap: strings(b, "devmap"),
        })
    } else {
        None
    };
    Ok(SingleCell {
        root: field(cell, "root")?.into(),
        file: field(cell, "file")?.into(),
        cell: field(cell, "cell")?.into(),
        name: optional(cell, "name"),
        tech: Tech {
            root: field(tech, "root")?.into(),
            file: field(tech, "file")?.into(),
            class: field(tech, "class")?.into(),
        },
        dbu: exact(cell.get("dbu").ok_or_else(invalid)?)?,
        grid: exact(cell.get("grid").ok_or_else(invalid)?)?,
        units,
        libname: declaration("libname")?,
        gds_header: named("gds_header")?,
        netlists: named("netlists")?,
        netlist_binding,
        args: cell
            .get("pos_args")
            .and_then(Value::as_array)
            .unwrap_or_default()
            .iter()
            .map(|v| argument(v, true))
            .collect::<Result<_, _>>()?,
        kwargs: cell
            .get("args")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, v)| Ok((k.clone(), argument(v, true)?)))
            .collect::<Result<_, Failure>>()?,
    })
}

fn dictionary(m: &Object, tagged: bool) -> Result<Arg, Failure> {
    m.iter()
        .map(|(k, v)| Ok((Arg::String(k.clone()), argument(v, tagged)?)))
        .collect::<Result<_, _>>()
        .map(Arg::Dict)
}
fn argument(v: &Value, tagged: bool) -> Result<Arg, Failure> {
    let child = |v| argument(v, tagged);
    let list = |a: &[Value]| a.iter().map(|v| argument(v, tagged)).collect::<Result<_, _>>();
    let int = |n: &str| Num::parse_int(n, 10).map_err(|_| invalid());
    Ok(match v {
        Value::Null => Arg::None,
        Value::Bool(b) => Arg::Bool(*b),
        Value::Integer(n) => Arg::Int(int(n)?),
        Value::String(s) => Arg::String(s.clone()),
        Value::Array(a) => Arg::List(list(a)?),
        Value::Object(m)
            if m.contains_key("den") && m.contains_key("num") && m.contains_key("text") =>
        {
            Arg::Num(exact(v)?)
        }
        Value::Object(m)
            if m.len() == 1 && (m.contains_key("utf8") || m.contains_key("bytes_hex")) =>
        {
            Arg::Bytes(v.bytes(DEFAULT_BYTES).map_err(|_| invalid())?.into_owned())
        }
        Value::Object(m) if tagged && m.contains_key("kind") => match field(v, "kind")? {
            "int" => child(m.get("value").ok_or_else(invalid)?)?,
            "num" => Arg::Num(
                Num::from_literal(field(v, "value")?, laylark_num::DEFAULT_NUMBER_BITS)
                    .map_err(|_| invalid())?,
            ),
            _ => return Err(invalid()),
        },
        Value::Object(m) if tagged && m.len() == 1 => {
            let (key, value) = m.first_key_value().ok_or_else(invalid)?;
            let a = value.as_array().ok_or_else(invalid)?;
            match key.as_str() {
                "list" => Arg::List(list(a)?),
                "tuple" => Arg::Tuple(list(a)?),
                "set" => Arg::Set(list(a)?),
                "dict" => Arg::Dict(
                    a.iter()
                        .map(|p| {
                            let [k, v] = p.as_array().ok_or_else(invalid)? else {
                                return Err(invalid());
                            };
                            Ok((child(k)?, child(v)?))
                        })
                        .collect::<Result<_, Failure>>()?,
                ),
                "layer" => {
                    let [Value::Integer(l), Value::Integer(d)] = a else { return Err(invalid()) };
                    Arg::Layer(int(l)?, int(d)?)
                }
                _ => return Err(invalid()),
            }
        }
        Value::Object(m) => dictionary(m, tagged)?,
    })
}
