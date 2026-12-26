//! Project the already validated E.5 fields onto W15's typed record API.
//! Directory fields have already been bound to native capabilities.
use super::{Json, Setup, bad};
use crate::check::CheckLevel;
use laylark_eval::{
    AllowOverrides, ArgumentValue as Arg, GdsName, LoadOverride, MountKind, MountMaturity,
    MountVisibility, NetlistBinding, SingleCell, Tech,
};
use laylark_view::query::Num;
use std::{collections::BTreeMap, io::Result};

type Object = BTreeMap<String, Json>;
fn object(v: &Json) -> Result<&Object> {
    if let Json::Object(m) = v { Ok(m) } else { Err(bad()) }
}
fn array(v: &Json) -> Result<&[Json]> {
    if let Json::Array(a) = v { Ok(a) } else { Err(bad()) }
}
fn string(v: &Json) -> Result<String> {
    if let Json::String(s) = v { Ok(s.clone()) } else { Err(bad()) }
}
fn get<'a>(o: &'a Object, k: &str) -> Result<&'a Json> {
    o.get(k).ok_or_else(bad)
}
fn name(o: &Object, k: &str) -> Result<String> {
    string(get(o, k)?)
}
fn present<'a>(o: &'a Object, k: &str) -> Option<&'a Json> {
    o.get(k).filter(|v| **v != Json::Null)
}
fn optional(o: &Object, k: &str) -> Result<Option<String>> {
    present(o, k).map(string).transpose()
}
fn strings(o: &Object, k: &str) -> Result<Option<BTreeMap<String, String>>> {
    present(o, k)
        .map(|v| object(v)?.iter().map(|(k, v)| Ok((k.clone(), string(v)?))).collect())
        .transpose()
}
fn list<'a>(o: &'a Object, k: &str) -> Result<&'a [Json]> {
    Ok(present(o, k).map(array).transpose()?.unwrap_or_default())
}
fn exact(v: &Json) -> Result<Num> {
    let m = object(v)?;
    let int = |k| Num::parse_int(&name(m, k)?, 10).map_err(|_| bad());
    int("num")?.div(&int("den")?).map_err(|_| bad())
}
fn unsigned(v: &Json) -> Result<u64> {
    let Json::Number(n) = v else { return Err(bad()) };
    n.parse().map_err(|_| bad())
}

impl Setup {
    pub(crate) fn decode(&mut self) -> Result<()> {
        let Some(document) = &self.document else { return Ok(()) };
        let doc = object(&document.json)?;
        let cfg = &mut self.cfg;
        cfg.production = match doc.get("production") {
            None => false,
            Some(Json::Bool(b)) => *b,
            Some(_) => return Err(bad()),
        };
        for (id, root) in &mut cfg.roots {
            let m = object(get(object(get(doc, "roots")?)?, id)?)?;
            root.label = optional(m, "label")?;
            if let Some(s) = optional(m, "kind")? {
                root.kind = MountKind::parse(&s).ok_or_else(bad)?;
            }
            if let Some(s) = optional(m, "maturity")? {
                root.maturity = MountMaturity::parse(&s).ok_or_else(bad)?;
            }
            if let Some(s) = optional(m, "visibility")? {
                root.visibility = MountVisibility::parse(&s).ok_or_else(bad)?;
            }
            if let Some(s) = optional(m, "allow_overrides")? {
                root.allow_overrides = AllowOverrides::parse(&s).ok_or_else(bad)?;
            }
            root.mounts = strings(m, "mounts")?.unwrap_or_default();
            for row in list(m, "gds_names")? {
                let r = object(row)?;
                root.gds_names
                    .push(GdsName { pattern: name(r, "pattern")?, template: name(r, "template")? });
            }
        }
        for row in list(doc, "load_overrides")? {
            let r = object(row)?;
            cfg.load_overrides.push(LoadOverride {
                caller_root: name(r, "caller_root")?,
                caller_file: optional(r, "caller_file")?,
                from_path: name(r, "from_path")?,
                from_symbol: name(r, "from_symbol")?,
                to_root: name(r, "to_root")?,
                to_path: name(r, "to_path")?,
                to_symbol: name(r, "to_symbol")?,
            });
        }
        if let Some(map) = doc.get("netlist_map") {
            for (id, row) in object(map)? {
                let r = object(row)?;
                let net = cfg.netlist_map.entry(id.clone()).or_default();
                net.path = name(r, "path")?;
                net.format = optional(r, "format")?;
                net.section = optional(r, "section")?;
                net.md5 = optional(r, "md5")?;
            }
        }
        if let Some(cell) = present(doc, "single_cell") {
            self.opts.single_cell = Some(single(object(cell)?)?);
        } else {
            cfg.entry_root = name(doc, "entry_root")?;
            cfg.entry_file = name(doc, "entry_file")?;
            cfg.entry_name = optional(doc, "entry_name")?;
        }
        self.opts.lenient = optional(doc, "mode")?.as_deref() == Some("lenient");
        if let Some(v) = doc.get("lenient") {
            let m = object(v)?;
            self.opts.netlist_rounding = m.get("sqrt_floor_to").map(exact).transpose()?;
            if let Some(grid) = m.get("grid") {
                self.opts.measurement_default = Some((exact(grid)?, name(m, "rounding")?));
            }
        }
        if let Some(limits) = doc.get("resource_limits") {
            let m = object(limits)?;
            let read = |k: &str| m.get(k).map(unsigned).transpose();
            let l = &mut cfg.limits;
            l.steps = read("steps")?.unwrap_or(l.steps);
            l.depth = read("depth")?.unwrap_or(l.depth.into()).try_into().unwrap_or(u32::MAX);
            l.number_bits = read("rational_bits")?.unwrap_or(l.number_bits);
            self.policy.memory = read("memory_bytes")?.or(read("memory")?);
            l.memory_bytes = self.policy.memory.unwrap_or(l.memory_bytes);
            self.policy.vertices = read("max_vertices")?;
            self.policy.occurrences = read("max_occurrences")?;
        }
        self.policy.tops = list(doc, "check_tops")?.iter().map(string).collect::<Result<_>>()?;
        if let Some(v) = doc.get("check_level") {
            self.policy.level = CheckLevel::parse(v).ok_or_else(bad)?;
        }
        Ok(())
    }
}

fn single(m: &Object) -> Result<SingleCell> {
    let t = object(get(m, "tech")?)?;
    let netlist_binding = if let Some(row) = present(m, "netlist_binding") {
        let b = object(row)?;
        Some(NetlistBinding {
            netlist: name(b, "netlist")?,
            subckt: name(b, "subckt")?,
            netmap: strings(b, "netmap")?,
            devmap: strings(b, "devmap")?,
        })
    } else {
        None
    };
    let declaration = |key: &str| m.get(key).map(|v| argument(v, false)).transpose();
    // The outer keys are arbitrary names, including "utf8" and "bytes_hex".
    // Only individual values can be E.1 logical byte strings.
    let named = |key: &str| m.get(key).map(|v| dictionary(object(v)?, false)).transpose();
    let units = match m.get("units") {
        Some(Json::Array(a)) => Some(Arg::Tuple(arguments(a, false)?)),
        _ => declaration("units")?,
    };
    let mut kwargs = Vec::new();
    if let Some(rows) = m.get("args") {
        for (k, v) in object(rows)? {
            kwargs.push((k.clone(), argument(v, true)?));
        }
    }
    Ok(SingleCell {
        root: name(m, "root")?,
        file: name(m, "file")?,
        cell: name(m, "cell")?,
        name: optional(m, "name")?,
        tech: Tech { root: name(t, "root")?, file: name(t, "file")?, class: name(t, "class")? },
        netlist_binding,
        dbu: exact(get(m, "dbu")?)?,
        grid: exact(get(m, "grid")?)?,
        units,
        libname: declaration("libname")?,
        gds_header: named("gds_header")?,
        netlists: named("netlists")?,
        args: arguments(list(m, "pos_args")?, true)?,
        kwargs,
    })
}

fn arguments(a: &[Json], tagged: bool) -> Result<Vec<Arg>> {
    a.iter().map(|v| argument(v, tagged)).collect()
}

fn dictionary(m: &Object, tagged: bool) -> Result<Arg> {
    m.iter()
        .map(|(k, v)| Ok((Arg::String(k.clone()), argument(v, tagged)?)))
        .collect::<Result<_>>()
        .map(Arg::Dict)
}

fn argument(v: &Json, tagged: bool) -> Result<Arg> {
    let int = |v: &Json| {
        let Json::Number(n) = v else { return Err(bad()) };
        Num::parse_int(n, 10).map_err(|_| bad())
    };
    let child = |x| argument(x, tagged);
    Ok(match v {
        Json::Null => Arg::None,
        Json::Bool(b) => Arg::Bool(*b),
        Json::Number(_) => Arg::Int(int(v)?),
        Json::String(s) => Arg::String(s.clone()),
        Json::Array(a) => Arg::List(arguments(a, tagged)?),
        Json::Object(m)
            if m.contains_key("num") && m.contains_key("den") && m.contains_key("text") =>
        {
            Arg::Num(exact(v)?)
        }
        Json::Object(m) if m.len() == 1 && m.contains_key("utf8") => {
            Arg::Bytes(name(m, "utf8")?.into_bytes())
        }
        Json::Object(m) if m.len() == 1 && m.contains_key("bytes_hex") => {
            let s = name(m, "bytes_hex")?;
            if !s.is_ascii() || !s.len().is_multiple_of(2) {
                return Err(bad());
            }
            Arg::Bytes(
                (0..s.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| bad()))
                    .collect::<Result<_>>()?,
            )
        }
        Json::Object(m) if tagged && m.contains_key("kind") => match name(m, "kind")?.as_str() {
            "int" => Arg::Int(int(get(m, "value")?)?),
            "num" => Arg::Num(
                Num::from_literal(&name(m, "value")?, laylark_eval::Limits::default().number_bits)
                    .map_err(|_| bad())?,
            ),
            _ => return Err(bad()),
        },
        Json::Object(m) if tagged && m.len() == 1 => {
            let (key, value) = m.first_key_value().ok_or_else(bad)?;
            let items = array(value)?;
            match key.as_str() {
                "list" => Arg::List(arguments(items, true)?),
                "tuple" => Arg::Tuple(arguments(items, true)?),
                "set" => Arg::Set(arguments(items, true)?),
                "dict" => Arg::Dict(
                    items
                        .iter()
                        .map(|v| {
                            let [k, x] = array(v)? else { return Err(bad()) };
                            Ok((child(k)?, child(x)?))
                        })
                        .collect::<Result<_>>()?,
                ),
                "layer" => {
                    let [l, d] = items else { return Err(bad()) };
                    Arg::Layer(int(l)?, int(d)?)
                }
                _ => return Err(bad()),
            }
        }
        Json::Object(m) => dictionary(m, tagged)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Document;
    use laylark_host::{Blob, RootId, VPath};
    use laylark_record::Hash;
    use std::path::PathBuf;

    fn decode_doc(raw: &str) -> Result<laylark_eval::Config> {
        let json = crate::config::fields(raw.as_bytes()).ok_or_else(bad)?;
        let mut setup = Setup {
            fs: laylark_host_fs::FsHost::new(),
            roots: Vec::new(),
            cfg: laylark_eval::Config::default(),
            opts: laylark_eval::GenerateOptions::default(),
            policy: crate::check::Policy::default(),
            document: None,
        };
        if let Json::Object(m) = &json
            && let Some(Json::Object(roots)) = m.get("roots")
        {
            for (idx, id) in roots.keys().enumerate() {
                let vpath = VPath::root_dir(RootId(idx as u32));
                setup.cfg.roots.insert(id.clone(), laylark_eval::MountedRoot::new(vpath));
            }
        }
        setup.document = Some(Document {
            digest: Hash::of(raw.as_bytes()),
            json,
            validation: Blob::default(),
            base: PathBuf::new(),
            roots: Vec::new(),
        });
        setup.decode()?;
        Ok(setup.cfg)
    }

    #[test]
    fn setup_decode_projects_openpdk_production_and_root_fields() {
        let cfg = decode_doc(
            r#"{
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "production": true,
                "roots": {
                    "app": {
                        "path": "app",
                        "kind": "module",
                        "maturity": "release",
                        "visibility": "public",
                        "allow_overrides": "slots"
                    },
                    "params": {
                        "path": "params",
                        "kind": "data",
                        "maturity": "placeholder",
                        "visibility": "private",
                        "allow_overrides": "none"
                    }
                },
                "entry_root": "app",
                "entry_file": "top.lyk"
            }"#,
        )
        .unwrap();
        assert!(cfg.production);
        let app = &cfg.roots["app"];
        assert_eq!(app.kind, MountKind::Module);
        assert_eq!(app.maturity, MountMaturity::Release);
        assert_eq!(app.visibility, MountVisibility::Public);
        assert_eq!(app.allow_overrides, AllowOverrides::Slots);

        let params = &cfg.roots["params"];
        assert_eq!(params.kind, MountKind::Data);
        assert_eq!(params.maturity, MountMaturity::Placeholder);
        assert_eq!(params.visibility, MountVisibility::Private);
        assert_eq!(params.allow_overrides, AllowOverrides::None);

        for invalid in [
            r#"{"roots":{"app":{"path":"a"}},"entry_root":"app","entry_file":"m.lyk","production":"yes"}"#,
            r#"{"roots":{"app":{"path":"a","kind":"script"}},"entry_root":"app","entry_file":"m.lyk"}"#,
            r#"{"roots":{"app":{"path":"a","maturity":"draft"}},"entry_root":"app","entry_file":"m.lyk"}"#,
            r#"{"roots":{"app":{"path":"a","visibility":"secret"}},"entry_root":"app","entry_file":"m.lyk"}"#,
            r#"{"roots":{"app":{"path":"a","allow_overrides":"partial"}},"entry_root":"app","entry_file":"m.lyk"}"#,
        ] {
            assert!(decode_doc(invalid).is_err(), "expected error for {invalid}");
        }
    }
}
