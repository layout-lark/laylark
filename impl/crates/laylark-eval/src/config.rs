//! E.5 decoding at the application boundary. Host paths only reach the
//! capability resolver. The interpreter stores the resulting virtual paths.
use crate::assembly::{pointer, precheck};
use crate::{
    AllowOverrides, ArgumentValue as Arg, Config, ConfiguredDelivery, Delivery, DeliveryOptions,
    EvalError, GdsName, GenerateOptions, LightRecording, LoadOverride, MountKind, MountMaturity,
    MountVisibility, MountedRoot, NetlistBinding, NetlistOverride, Result, SingleCell, SpillConfig,
    Tech, deliver_configured_mode, deliver_mode, engine, loader, run_record_light,
};
use laylark_diag::{VPath, codes};
use laylark_evidence::{PendingConfig, SchemaError, Value as V};
use laylark_host::Host;
use laylark_num::Num;
use std::collections::BTreeMap;

type Resolve<'a> = &'a dyn Fn(&str) -> Option<VPath>;
pub(crate) struct Deferred<'a> {
    pending: PendingConfig,
    resolve: Resolve<'a>,
    pub(crate) declaration_error: Option<EvalError>,
}

/// Run an Appendix E.5 document. Resolve authorized directory strings relative
/// to the configuration directory in the caller. Return None for denied paths.
/// Every preflight failure produces a validated, redacted E.4 report.
pub fn deliver_config(host: &dyn Host, json: &[u8], resolve: Resolve<'_>) -> Result<Delivery> {
    deliver_config_to(host, json, resolve, None)
}

/// Stream the GDS to a provisional host destination instead of retaining bytes in memory.
/// A supplied writer receives provisional bytes and must be discarded on failure.
pub fn deliver_config_to(
    host: &dyn Host,
    json: &[u8],
    resolve: Resolve<'_>,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<Delivery> {
    deliver_config_mode(host, json, resolve, None, None, writer)
}

/// Stream the GDS to a provisional host destination while allowing large intermediate
/// cell pages to spill to temporary storage under `spill`.
pub fn deliver_config_spilled_to(
    host: &dyn Host,
    json: &[u8],
    resolve: Resolve<'_>,
    spill: SpillConfig,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<Delivery> {
    deliver_config_mode(host, json, resolve, None, Some(&spill), writer)
}

/// Run an Appendix E.5 document with trusted host-side caching and artifact selection.
pub fn deliver_config_to_with_options(
    host: &dyn Host,
    json: &[u8],
    resolve: Resolve<'_>,
    delivery: DeliveryOptions,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<ConfiguredDelivery> {
    deliver_config_configured(host, json, resolve, delivery, None, writer)
}

/// Run a spill-capable Appendix E.5 document with trusted host-side options.
pub fn deliver_config_spilled_to_with_options(
    host: &dyn Host,
    json: &[u8],
    resolve: Resolve<'_>,
    spill: SpillConfig,
    delivery: DeliveryOptions,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<ConfiguredDelivery> {
    deliver_config_configured(host, json, resolve, delivery, Some(&spill), writer)
}

/// Single-pass Appendix E.5 decoding/deferred validation + GDS streaming + binary RLE
/// `Sidecar` + compact `RecordingMeta`. Honors `delivery.artifacts` so `ArtifactMask::GDS_ONLY`
/// constructs 0 bytes of E.2/E.3/E.4 JSON documents.
pub fn record_config_spilled_light(
    host: &dyn Host,
    json: &[u8],
    resolve: Resolve<'_>,
    spill: SpillConfig,
    delivery: DeliveryOptions,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<LightRecording> {
    let mut cfg = Config::default();
    let mut opts = GenerateOptions::default();
    let pending = decode(json, resolve, &mut cfg, &mut opts);
    opts.cache = delivery.cache;
    opts.allow_missing_netlists = delivery.allow_missing_netlists;
    let mut docs = engine::delivery::Documents {
        recording: true,
        artifacts: delivery.artifacts,
        skip_placements: delivery.skip_placements,
        spill: Some(spill),
        ..Default::default()
    };
    run_record_light(host, &cfg, loader::Mode::Configured(&opts, pending), &mut docs, writer)
}

fn deliver_config_mode(
    host: &dyn Host,
    json: &[u8],
    resolve: Resolve<'_>,
    cache: Option<bool>,
    spill: Option<&SpillConfig>,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<Delivery> {
    let mut cfg = Config::default();
    let mut opts = GenerateOptions::default();
    let pending = decode(json, resolve, &mut cfg, &mut opts);
    if let Some(c) = cache {
        opts.cache = c;
    }
    deliver_mode(
        host,
        &cfg,
        loader::Mode::Configured(&opts, pending),
        &mut |_| true,
        &mut |_, _| {},
        writer,
        spill,
    )
}

fn deliver_config_configured(
    host: &dyn Host,
    json: &[u8],
    resolve: Resolve<'_>,
    delivery: DeliveryOptions,
    spill: Option<&SpillConfig>,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<ConfiguredDelivery> {
    let mut cfg = Config::default();
    let mut opts = GenerateOptions::default();
    let pending = decode(json, resolve, &mut cfg, &mut opts);
    opts.cache = delivery.cache;
    opts.allow_missing_netlists = delivery.allow_missing_netlists;
    deliver_configured_mode(
        host,
        &cfg,
        loader::Mode::Configured(&opts, pending),
        delivery,
        &mut |_| true,
        &mut |_, _| {},
        writer,
        spill,
    )
}
fn shape(e: SchemaError) -> EvalError {
    let path = e.json_pointer();
    let code = match &e {
        SchemaError::DuplicateKey(_) => codes::E4_10,
        SchemaError::At { reason, .. } if reason.starts_with("E11-5") => codes::E11_5,
        _ if path == "/single_cell/name" => codes::E2_2,
        _ if matches!(
            path.strip_prefix("/single_cell/").and_then(|s| s.split('/').next()),
            Some("dbu" | "grid" | "netlists" | "units" | "libname" | "gds_header")
        ) =>
        {
            codes::E5_4
        }
        _ => codes::E4_10,
    };
    precheck(code, path, e.to_string())
}
fn field(o: &V, k: &str) -> Option<String> {
    o.get(k)?.as_str().map(str::to_owned)
}
fn string(o: &V, k: &str) -> String {
    field(o, k).unwrap_or_default()
}
fn items<'a>(o: &'a V, k: &str) -> &'a [V] {
    o.get(k).and_then(V::as_array).unwrap_or_default()
}
fn pairs<'a>(o: &'a V, k: &str) -> impl Iterator<Item = (&'a String, &'a V)> {
    o.get(k).and_then(V::as_object).into_iter().flatten()
}
fn strings(o: &V, k: &str) -> Option<BTreeMap<String, String>> {
    Some(
        o.get(k)?
            .as_object()?
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().into()))
            .collect(),
    )
}
// I-05 validates all JSON shapes before it can return an assembly. On a
// declaration failure only, validate a locator-only projection to allow
// higher-priority assembly errors (including physical checks) to win.
// The original document always fails and the projection is never executed.
fn staged(json: &[u8]) -> Result<(PendingConfig, Option<EvalError>)> {
    let err = match PendingConfig::decode(json, Default::default()) {
        Ok(p) => return Ok((p, None)),
        Err(e) => e,
    };
    if matches!(err, SchemaError::DuplicateKey(_))
        || !matches!(
            err.json_pointer().strip_prefix("/single_cell/").and_then(|p| p.split('/').next()),
            Some("dbu" | "grid" | "units" | "libname" | "netlists" | "gds_header" | "name")
        ) && err.json_pointer() != "/single_cell"
    {
        return Err(shape(err));
    }
    let Some(projected) = locators(json) else { return Err(shape(err)) };
    let pending = PendingConfig::decode(projected.as_bytes(), Default::default()).map_err(shape)?;
    Ok((pending, Some(shape(err))))
}
fn locators(json: &[u8]) -> Option<String> {
    use laylark_record::sidecar::Json;
    let mut document = Json::parse(std::str::from_utf8(json).ok()?).ok()?;
    let Json::Object(fields) = &mut document else { return None };
    let Json::Object(cell) = fields.get_mut("single_cell")? else { return None };
    for key in ["units", "libname", "netlists", "gds_header", "name"] {
        cell.remove(key);
    }
    for key in ["dbu", "grid"] {
        cell.insert(key.into(), Json::parse(r#"{"num":"1","den":"1","text":"1"}"#).ok()?);
    }
    document.encode().ok()
}

fn decode<'a>(
    json: &[u8],
    resolve: Resolve<'a>,
    cfg: &mut Config,
    opts: &mut GenerateOptions,
) -> Result<Deferred<'a>> {
    let (pending, mut declaration_error) = staged(json)?;
    let doc = pending.assembly().fields();
    for (id, o) in doc["roots"]
        .as_object()
        .ok_or_else(|| precheck(codes::E4_10, "/roots", "expected a root table"))?
    {
        let host_root = resolve(&string(o, "path")).ok_or_else(|| {
            precheck(codes::E4_10, format!("/roots/{id}/path"), "mounted directory not authorized")
        })?;
        let gds_names = items(o, "gds_names")
            .iter()
            .map(|r| GdsName { pattern: string(r, "pattern"), template: string(r, "template") })
            .collect();
        let kind = field(o, "kind").and_then(|s| MountKind::parse(&s)).unwrap_or(MountKind::Module);
        let maturity = field(o, "maturity")
            .and_then(|s| MountMaturity::parse(&s))
            .unwrap_or(MountMaturity::Release);
        let visibility = field(o, "visibility")
            .and_then(|s| MountVisibility::parse(&s))
            .unwrap_or(MountVisibility::Public);
        let allow_overrides = field(o, "allow_overrides")
            .and_then(|s| AllowOverrides::parse(&s))
            .unwrap_or(AllowOverrides::All);
        cfg.roots.insert(
            id.clone(),
            MountedRoot {
                host_root,
                label: field(o, "label"),
                kind,
                maturity,
                visibility,
                allow_overrides,
                mounts: strings(o, "mounts").unwrap_or_default(),
                gds_names,
            },
        );
    }
    if let Some(rules) = doc.get("load_overrides").and_then(V::as_array) {
        cfg.load_overrides = rules
            .iter()
            .map(|r| LoadOverride {
                caller_root: string(r, "caller_root"),
                caller_file: field(r, "caller_file"),
                from_path: string(r, "from_path"),
                from_symbol: string(r, "from_symbol"),
                to_root: string(r, "to_root"),
                to_path: string(r, "to_path"),
                to_symbol: string(r, "to_symbol"),
            })
            .collect();
    }
    if let Some(cell @ V::Object(_)) = doc.get("single_cell") {
        opts.single_cell = Some(single(cell, &mut declaration_error)?);
    } else {
        let get = |k: &str| doc.get(k).and_then(V::as_str).map(str::to_owned);
        cfg.entry_root = get("entry_root").unwrap_or_default();
        cfg.entry_file = get("entry_file").unwrap_or_default();
        cfg.entry_name = get("entry_name");
    }
    if let Some(paths) = doc.get("gds_search_paths").and_then(V::as_array) {
        for (i, p) in paths.iter().enumerate() {
            opts.gds_search_paths.push(p.as_str().and_then(resolve).ok_or_else(|| {
                precheck(
                    codes::E4_10,
                    format!("/gds_search_paths/{i}"),
                    "GDS directory not authorized",
                )
            })?);
        }
    }
    if let Some(l) = doc.get("resource_limits") {
        let read = |key: &str, d: u64| l.get(key).and_then(V::as_u64).unwrap_or(d);
        let limits = &mut cfg.limits;
        limits.depth = read("depth", limits.depth.into()).try_into().unwrap_or(u32::MAX);
        limits.steps = read("steps", limits.steps);
        limits.number_bits = read("rational_bits", limits.number_bits);
        limits.memory_bytes = read("memory_bytes", read("memory", limits.memory_bytes));
    }
    cfg.production = matches!(doc.get("production"), Some(V::Bool(true)));
    opts.lenient = doc.get("mode").and_then(V::as_str) == Some("lenient");
    if let Some(o) = doc.get("lenient") {
        if let Some(g) = o.get("sqrt_floor_to") {
            opts.netlist_rounding =
                Some(g.exact(laylark_evidence::Limits::default().exact).map_err(|_| {
                    precheck(
                        codes::E4_10,
                        "/lenient/sqrt_floor_to",
                        "expected an exact rounding grid",
                    )
                })?);
        }
        if let Some(g) = o.get("grid") {
            opts.measurement_default = Some((
                g.exact(laylark_evidence::Limits::default().exact).map_err(|_| {
                    precheck(codes::E4_10, "/lenient/grid", "expected an exact measurement grid")
                })?,
                string(o, "rounding"),
            ));
        }
    }
    Ok(Deferred { pending, resolve, declaration_error })
}
impl Deferred<'_> {
    pub(crate) fn finish(self) -> Result<BTreeMap<String, NetlistOverride>> {
        let doc = self
            .pending
            .finish()
            .map_err(|e| precheck(codes::E14_1, e.json_pointer(), e.to_string()))?;
        let mut map = BTreeMap::new();
        for (name, o) in
            doc.fields().get("netlist_map").and_then(V::as_object).into_iter().flatten()
        {
            let roots = o
                .get("roots")
                .and_then(V::as_array)
                .map(|roots| {
                    roots
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            v.as_str().and_then(self.resolve).ok_or_else(|| {
                                precheck(
                                    codes::E14_1,
                                    format!("/netlist_map/{}/roots/{i}", pointer(name)),
                                    "netlist directory not authorized",
                                )
                            })
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?;
            map.insert(
                name.clone(),
                NetlistOverride {
                    path: string(o, "path"),
                    format: field(o, "format"),
                    md5: field(o, "md5"),
                    section: field(o, "section"),
                    roots,
                },
            );
        }
        Ok(map)
    }
}

// Header slots contain E.1 logical byte objects. Decode them while the
// array index and encoding key are still available for the JSON pointer.
fn header_value(name: &str, value: &V) -> Result<Arg> {
    let path = format!("/single_cell/gds_header/{}", pointer(name));
    let bytes = |v: &V, at: &str| -> Result<Arg> {
        if let V::String(s) = v {
            return Ok(Arg::String(s.clone()));
        }
        let Some((key, field)) =
            v.as_object().filter(|m| m.len() == 1).and_then(|m| m.first_key_value())
        else {
            return Err(precheck(codes::E5_4, at, "expected a string or logical byte object"));
        };
        let bad = |reason| precheck(codes::E5_4, format!("{at}/{}", pointer(key)), reason);
        let raw = field.as_str().ok_or_else(|| bad("expected a string"))?;
        let data = v.bytes(44).map_err(|err| {
            bad(match (key.as_str(), err) {
                (_, SchemaError::Limit) => "GDS string exceeds the 44-byte field width",
                ("bytes_hex", _) if !raw.len().is_multiple_of(2) => {
                    "bytes_hex must have even length"
                }
                ("bytes_hex", _) => "bytes_hex requires lowercase hexadecimal digits",
                ("utf8", _) => "utf8 must not contain NUL",
                _ => "expected bytes_hex or utf8",
            })
        })?;
        if (name != "attrtable" && data.contains(&0))
            || (data.len().is_multiple_of(2) && data.last() == Some(&0))
        {
            return Err(bad("invalid NUL in GDS byte string"));
        }
        Ok(Arg::Bytes(data.into_owned()))
    };
    match (name, value) {
        ("fonts" | "reflibs", V::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(i, v)| bytes(v, &format!("{path}/{i}")))
            .collect::<Result<_>>()
            .map(Arg::List),
        ("attrtable", _) => bytes(value, &path),
        _ => argument(value, 0, false)
            .map_err(|_| precheck(codes::E5_4, path, "invalid GDS header value")),
    }
}
fn single(cell: &V, declaration_error: &mut Option<EvalError>) -> Result<SingleCell> {
    let bad = |k: &str| {
        precheck(codes::E5_4, format!("/single_cell/{k}"), "invalid single-cell declaration")
    };
    let number = |key: &str| {
        cell.get(key)
            .ok_or_else(|| bad(key))?
            .exact(laylark_evidence::Limits::default().exact)
            .map_err(|_| bad(key))
    };
    let tech = cell
        .get("tech")
        .ok_or_else(|| precheck(codes::E4_10, "/single_cell/tech", "missing technology locator"))?;
    let netlist_binding =
        cell.get("netlist_binding").filter(|v| **v != V::Null).map(|b| NetlistBinding {
            netlist: string(b, "netlist"),
            subckt: string(b, "subckt"),
            netmap: strings(b, "netmap"),
            devmap: strings(b, "devmap"),
        });
    // I-05 leaves GDS header values open. Defer conversion errors too, so
    // even a malformed byte field cannot mask a missing physical locator.
    let mut decl = |key: &str| -> Option<Arg> {
        let value = cell.get(key)?;
        let decoded = if matches!(key, "netlists" | "gds_header") {
            pairs(cell, key)
                .map(|(name, v)| {
                    let value = if key == "gds_header" {
                        header_value(name, v)?
                    } else {
                        argument(v, 0, false)
                            .map_err(|_| bad(&format!("{key}/{}", pointer(name))))?
                    };
                    Ok((Arg::String(name.clone()), value))
                })
                .collect::<Result<Vec<_>>>()
                .map(Arg::Dict)
        } else {
            argument(value, 0, false).map_err(|_| bad(key))
        };
        match decoded {
            Ok(v) => Some(v),
            Err(e) => {
                declaration_error.get_or_insert(e);
                None
            }
        }
    };
    let mut units = decl("units");
    if let Some(Arg::List(a)) = &mut units {
        units = Some(Arg::Tuple(std::mem::take(a)));
    }
    Ok(SingleCell {
        root: string(cell, "root"),
        file: string(cell, "file"),
        cell: string(cell, "cell"),
        name: field(cell, "name"),
        tech: Tech {
            root: string(tech, "root"),
            file: string(tech, "file"),
            class: string(tech, "class"),
        },
        dbu: number("dbu")?,
        grid: number("grid")?,
        units,
        libname: decl("libname"),
        gds_header: decl("gds_header"),
        netlists: decl("netlists"),
        netlist_binding,
        args: items(cell, "pos_args")
            .iter()
            .map(|v| argument(v, 0, true))
            .collect::<Result<_>>()?,
        kwargs: pairs(cell, "args")
            .map(|(k, v)| Ok((k.clone(), argument(v, 0, true)?)))
            .collect::<Result<_>>()?,
    })
}
fn argument(v: &V, depth: u32, tagged: bool) -> Result<Arg> {
    let invalid = || precheck(codes::E5_1, "/single_cell/args", "unsupported single-cell argument");
    if depth > 50 {
        return Err(crate::limit("depth"));
    }
    let child = |v: &V| argument(v, depth + 1, tagged);
    let list = |xs: &[V]| xs.iter().map(child).collect::<Result<Vec<_>>>();
    let int = |n: &str| Num::parse_int(n, 10).map_err(|_| invalid());
    Ok(match v {
        V::Null => Arg::None,
        V::Bool(b) => Arg::Bool(*b),
        V::Integer(n) => Arg::Int(int(n)?),
        V::String(s) => Arg::String(s.clone()),
        V::Array(a) => Arg::List(list(a)?),
        V::Object(m)
            if m.contains_key("den") && m.contains_key("num") && m.contains_key("text") =>
        {
            Arg::Num(v.exact(laylark_evidence::Limits::default().exact).map_err(|_| invalid())?)
        }
        V::Object(m) if m.len() == 1 && (m.contains_key("bytes_hex") || m.contains_key("utf8")) => {
            Arg::Bytes(v.bytes(1 << 28).map_err(|_| invalid())?.into_owned())
        }
        V::Object(m) if tagged && m.contains_key("kind") => match string(v, "kind").as_str() {
            "int" => child(m.get("value").ok_or_else(invalid)?)?,
            "num" => Arg::Num(
                Num::from_literal(&string(v, "value"), laylark_num::DEFAULT_NUMBER_BITS)
                    .map_err(|_| invalid())?,
            ),
            _ => return Err(invalid()),
        },
        V::Object(m) if tagged && m.len() == 1 => {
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
                        .collect::<Result<_>>()?,
                ),
                "layer" => {
                    let [V::Integer(l), V::Integer(d)] = a else { return Err(invalid()) };
                    Arg::Layer(int(l)?, int(d)?)
                }
                _ => return Err(invalid()),
            }
        }
        V::Object(m) => Arg::Dict(
            m.iter()
                .map(|(k, v)| Ok((Arg::String(k.clone()), child(v)?)))
                .collect::<Result<_>>()?,
        ),
    })
}
