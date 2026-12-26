//! Project E.5 into the typed API for the two operations unavailable on
//! deliver_config: observing events before failure and recording cache hits.
//! The original bytes and deliver_config remain the source of all verdicts.
use super::audit::{Audit, debug};
use laylark_diag::VPath;
use laylark_eval::{
    ArgumentValue as Arg, Config, GdsName, GenerateOptions, LoadOverride, MountedRoot,
    NetlistBinding, NetlistOverride, SingleCell, Tech,
};
use laylark_evidence::{Limits, Object, PendingConfig, Value as V};
use laylark_num::Num;
use std::collections::BTreeMap;

fn text(v: &V) -> Audit<String> {
    v.as_str().map(str::to_owned).ok_or_else(|| "expected E.5 string".into())
}

fn optional(o: &Object, key: &str) -> Option<String> {
    o.get(key).and_then(V::as_str).map(str::to_owned)
}

fn strings(o: &Object, key: &str) -> Audit<Option<BTreeMap<String, String>>> {
    o.get(key)
        .and_then(V::as_object)
        .map(|values| values.iter().map(|(k, v)| Ok((k.clone(), text(v)?))).collect())
        .transpose()
}

fn rows<'a>(o: &'a Object, key: &str) -> &'a [V] {
    o.get(key).and_then(V::as_array).unwrap_or_default()
}

fn exact(v: &V) -> Audit<Num> {
    v.exact(Limits::default().exact).map_err(debug)
}

pub(super) fn request(path: &VPath, raw: &[u8]) -> Audit<(Config, GenerateOptions)> {
    let dir = path.parent().ok_or("configuration directory")?;
    let resolve = |v: &V| dir.resolve(v.as_str().ok_or("directory")?).map_err(debug);
    let pending = PendingConfig::decode(raw, Limits::default()).map_err(debug)?;
    let doc = pending.assembly().fields();
    let mut cfg = Config::default();
    for (id, spec) in doc["roots"].as_object().ok_or("roots")? {
        let root = spec.as_object().ok_or("root")?;
        let gds_names = rows(root, "gds_names")
            .iter()
            .map(|v| {
                let rule = v.as_object().ok_or("name rule")?;
                Ok(GdsName { pattern: text(&rule["pattern"])?, template: text(&rule["template"])? })
            })
            .collect::<Audit<_>>()?;
        let kind = match optional(root, "kind").as_deref() {
            Some(s) => laylark_eval::MountKind::parse(s).ok_or("root kind")?,
            None => laylark_eval::MountKind::Module,
        };
        let maturity = match optional(root, "maturity").as_deref() {
            Some(s) => laylark_eval::MountMaturity::parse(s).ok_or("root maturity")?,
            None => laylark_eval::MountMaturity::Release,
        };
        let visibility = match optional(root, "visibility").as_deref() {
            Some(s) => laylark_eval::MountVisibility::parse(s).ok_or("root visibility")?,
            None => laylark_eval::MountVisibility::Public,
        };
        let allow_overrides = match optional(root, "allow_overrides").as_deref() {
            Some(s) => laylark_eval::AllowOverrides::parse(s).ok_or("root allow_overrides")?,
            None => laylark_eval::AllowOverrides::All,
        };
        cfg.roots.insert(
            id.clone(),
            MountedRoot {
                host_root: resolve(&root["path"])?,
                label: optional(root, "label"),
                kind,
                maturity,
                visibility,
                allow_overrides,
                mounts: strings(root, "mounts")?.unwrap_or_default(),
                gds_names,
            },
        );
    }
    cfg.production = matches!(doc.get("production"), Some(laylark_evidence::Value::Bool(true)));
    for v in rows(doc, "load_overrides") {
        let r = v.as_object().ok_or("load override")?;
        cfg.load_overrides.push(LoadOverride {
            caller_root: text(&r["caller_root"])?,
            caller_file: optional(r, "caller_file"),
            from_path: text(&r["from_path"])?,
            from_symbol: text(&r["from_symbol"])?,
            to_root: text(&r["to_root"])?,
            to_path: text(&r["to_path"])?,
            to_symbol: text(&r["to_symbol"])?,
        });
    }
    let mut opts = GenerateOptions {
        gds_search_paths: rows(doc, "gds_search_paths")
            .iter()
            .map(resolve)
            .collect::<Audit<_>>()?,
        lenient: doc.get("mode").and_then(V::as_str) == Some("lenient"),
        ..Default::default()
    };
    if let Some(cell) = doc.get("single_cell").and_then(V::as_object) {
        opts.single_cell = Some(single(cell)?);
    } else {
        cfg.entry_root = text(&doc["entry_root"])?;
        cfg.entry_file = text(&doc["entry_file"])?;
        cfg.entry_name = optional(doc, "entry_name");
    }
    if let Some(l) = doc.get("resource_limits") {
        let read = |key, default| l.get(key).and_then(V::as_u64).unwrap_or(default);
        let limits = &mut cfg.limits;
        limits.depth = read("depth", limits.depth.into()).try_into().unwrap_or(u32::MAX);
        limits.steps = read("steps", limits.steps);
        limits.memory_bytes = read("memory_bytes", read("memory", limits.memory_bytes));
        limits.number_bits = read("rational_bits", limits.number_bits);
    }
    if let Some(l) = doc.get("lenient").and_then(V::as_object) {
        opts.netlist_rounding = l.get("sqrt_floor_to").map(exact).transpose()?;
        if let Some(grid) = l.get("grid") {
            opts.measurement_default =
                Some((exact(grid)?, optional(l, "rounding").unwrap_or_default()));
        }
    }
    // An invalid deferred table cannot be represented by the typed API.
    // Keep the step-6 barrier in that case: never run the entry past it.
    // The E.5 diagnostic itself is read only from the original delivery.
    let map = pending.finish().map_err(debug).and_then(|config| netlists(config.fields(), &dir));
    cfg.netlist_map =
        map.unwrap_or_else(|_| BTreeMap::from([(String::new(), NetlistOverride::default())]));
    Ok((cfg, opts))
}

fn netlists(doc: &Object, dir: &VPath) -> Audit<BTreeMap<String, NetlistOverride>> {
    let mut result = BTreeMap::new();
    if let Some(map) = doc.get("netlist_map").and_then(V::as_object) {
        for (name, v) in map {
            let spec = v.as_object().ok_or("netlist override")?;
            let roots = spec
                .get("roots")
                .and_then(V::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|v| dir.resolve(&text(v)?).map_err(debug))
                        .collect::<Audit<_>>()
                })
                .transpose()?;
            result.insert(
                name.clone(),
                NetlistOverride {
                    path: text(&spec["path"])?,
                    format: optional(spec, "format"),
                    md5: optional(spec, "md5"),
                    section: optional(spec, "section"),
                    roots,
                },
            );
        }
    }
    Ok(result)
}

fn single(o: &Object) -> Audit<SingleCell> {
    let tech = o["tech"].as_object().ok_or("technology")?;
    let netlist_binding = if let Some(b) = o.get("netlist_binding").and_then(V::as_object) {
        Some(NetlistBinding {
            netlist: text(&b["netlist"])?,
            subckt: text(&b["subckt"])?,
            netmap: strings(b, "netmap")?,
            devmap: strings(b, "devmap")?,
        })
    } else {
        None
    };
    let decl = |key| o.get(key).map(|v| argument(v, false, 0)).transpose();
    let mut units = decl("units")?;
    if let Some(Arg::List(values)) = &mut units {
        units = Some(Arg::Tuple(std::mem::take(values)));
    }
    Ok(SingleCell {
        root: text(&o["root"])?,
        file: text(&o["file"])?,
        cell: text(&o["cell"])?,
        name: optional(o, "name"),
        tech: Tech {
            root: text(&tech["root"])?,
            file: text(&tech["file"])?,
            class: text(&tech["class"])?,
        },
        dbu: exact(&o["dbu"])?,
        grid: exact(&o["grid"])?,
        units,
        libname: decl("libname")?,
        gds_header: decl("gds_header")?,
        netlists: o
            .get("netlists")
            .and_then(V::as_object)
            .map(|nets| dictionary(nets, false, 0))
            .transpose()?,
        netlist_binding,
        args: rows(o, "pos_args").iter().map(|v| argument(v, true, 0)).collect::<Audit<_>>()?,
        kwargs: o
            .get("args")
            .and_then(V::as_object)
            .into_iter()
            .flatten()
            .map(|(k, v)| Ok((k.clone(), argument(v, true, 0)?)))
            .collect::<Audit<_>>()?,
    })
}

fn dictionary(m: &Object, tagged: bool, depth: u32) -> Audit<Arg> {
    m.iter()
        .map(|(k, v)| Ok((Arg::String(k.clone()), argument(v, tagged, depth + 1)?)))
        .collect::<Audit<_>>()
        .map(Arg::Dict)
}

fn argument(v: &V, tagged: bool, depth: u32) -> Audit<Arg> {
    if depth > 50 {
        return Err("single_cell argument depth".into());
    }
    let child = |v: &V| argument(v, tagged, depth + 1);
    let list = |a: &[V]| a.iter().map(child).collect::<Audit<_>>();
    Ok(match v {
        V::Null => Arg::None,
        V::Bool(b) => Arg::Bool(*b),
        V::Integer(n) => Arg::Int(Num::parse_int(n, 10).map_err(debug)?),
        V::String(s) => Arg::String(s.clone()),
        V::Array(a) => Arg::List(list(a)?),
        V::Object(m) if ["num", "den", "text"].iter().all(|key| m.contains_key(*key)) => {
            Arg::Num(exact(v)?)
        }
        V::Object(m) if m.len() == 1 && (m.contains_key("utf8") || m.contains_key("bytes_hex")) => {
            Arg::Bytes(v.bytes(1 << 28).map_err(debug)?.into_owned())
        }
        V::Object(m) if tagged && m.contains_key("kind") => {
            let value = m.get("value").ok_or("typed value")?;
            match m["kind"].as_str() {
                Some("int") => child(value)?,
                Some("num") => Arg::Num(
                    Num::from_literal(&text(value)?, laylark_num::DEFAULT_NUMBER_BITS)
                        .map_err(debug)?,
                ),
                _ => return Err("typed argument".into()),
            }
        }
        V::Object(m) if tagged && m.len() == 1 => {
            let (key, v) = m.first_key_value().ok_or("argument")?;
            let a = v.as_array().ok_or("argument items")?;
            match key.as_str() {
                "list" => Arg::List(list(a)?),
                "tuple" => Arg::Tuple(list(a)?),
                "set" => Arg::Set(list(a)?),
                "dict" => Arg::Dict(
                    a.iter()
                        .map(|v| {
                            let [k, v] = v.as_array().ok_or("pair")? else {
                                return Err("pair".into());
                            };
                            Ok((child(k)?, child(v)?))
                        })
                        .collect::<Audit<_>>()?,
                ),
                "layer" => {
                    let [l, d] = a else { return Err("layer".into()) };
                    let (V::Integer(l), V::Integer(d)) = (l, d) else {
                        return Err("layer integers".into());
                    };
                    Arg::Layer(
                        Num::parse_int(l, 10).map_err(debug)?,
                        Num::parse_int(d, 10).map_err(debug)?,
                    )
                }
                _ => return Err("single_cell argument".into()),
            }
        }
        V::Object(m) => dictionary(m, tagged, depth)?,
    })
}
