//! OpenPDK dual-build SHA-256 delivery manifests: separates public inputs from
//! protected/private mounts & `load_overrides`, ensuring zero host/private path leaks.

use super::sha256::{Sha256, sha256_hex};
use super::*;
use laylark_host::{Blob, RootKind};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct SnapshotFile {
    pub(super) root_ordinal: usize,
    pub(super) root_kind: RootKind,
    pub(super) root_name: String,
    pub(super) rel_path: String,
    pub(super) blob: Blob,
}

fn host_absolute(value: &str) -> bool {
    let value = value.trim_start();
    value.starts_with(['/', '\\'])
        || matches!(value.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

fn safe_id(value: &str) -> String {
    if host_absolute(value) { "[redacted]".into() } else { value.to_owned() }
}

fn classify_file_kind(rel: &str, root_kind: RootKind) -> &'static str {
    match root_kind {
        RootKind::GdsSearch => "gds",
        RootKind::NetlistSearch => "netlist",
        _ => {
            if rel.ends_with(".lyk") {
                "lyk"
            } else if crate::config::is_gds(rel) {
                "gds"
            } else if [".sp", ".cir", ".cdl", ".scs", ".net", ".lib"]
                .iter()
                .any(|ext| rel.to_ascii_lowercase().ends_with(ext))
            {
                "netlist"
            } else {
                "asset"
            }
        }
    }
}

pub(super) fn preflight_deliver(a: &Actions, f: &Object) -> Result<(), Failure> {
    if a.dir.is_none() {
        return Err(Failure::usage("deliver requires --out-dir DIR"));
    }
    let Some(roots) = f.get("roots").and_then(Value::as_object) else {
        return Err(Failure::usage("missing configured roots"));
    };
    for id in &a.public_roots {
        if !roots.contains_key(id) {
            return Err(Failure::usage(format!("unknown --public-root: {id}")));
        }
        if a.private_roots.contains(id) {
            return Err(Failure::usage(format!(
                "root '{id}' cannot be both --public-root and --private-root"
            )));
        }
    }
    for id in &a.private_roots {
        if !roots.contains_key(id) {
            return Err(Failure::usage(format!("unknown --private-root: {id}")));
        }
    }
    // Under `laylark deliver`, every effective public root (explicit `--public-root`,
    // `"visibility": "public"`, or default public visibility) forbids hijacking its internal
    // `./...` relative imports via `load_overrides` unless the root explicitly opted into
    // `"allow_overrides": "all"` in eval-config.json.
    let public_set = effective_public_roots(a, roots);
    for r in array(f, "load_overrides") {
        let Some(caller) = r.get("caller_root").and_then(Value::as_str) else { continue };
        if !public_set.contains(caller) {
            continue;
        }
        let Some(root_obj) = roots.get(caller).and_then(Value::as_object) else { continue };
        let explicit_all = root_obj.get("allow_overrides").and_then(Value::as_str) == Some("all");
        if explicit_all {
            continue;
        }
        let from_path = r.get("from_path").and_then(Value::as_str).unwrap_or_default();
        let slot =
            from_path.strip_prefix('@').and_then(|s| s.split_once('/')).map(|(slot, _)| slot);
        let declared_slot = slot.is_some_and(|s| {
            root_obj.get("mounts").and_then(Value::as_object).is_some_and(|m| m.contains_key(s))
        });
        if !declared_slot {
            let diag = laylark_diag::Diagnostic::error(
                laylark_diag::codes::E4_10,
                format!(
                    "unauthorized load_override on public root '{caller}': cannot override internal path '{from_path}' without declared @slot mount"
                ),
            );
            return Err(super::diagnostic(&diag));
        }
    }
    Ok(())
}

fn effective_public_roots(a: &Actions, roots: &Object) -> BTreeSet<String> {
    let mut public = BTreeSet::new();
    let explicit_public_filter = !a.public_roots.is_empty();
    for (id, row) in roots {
        if a.private_roots.contains(id) {
            continue;
        }
        if a.public_roots.contains(id) {
            public.insert(id.clone());
            continue;
        }
        let vis = row.get("visibility").and_then(Value::as_str);
        if vis == Some("private") {
            continue;
        }
        if !explicit_public_filter || vis == Some("public") {
            public.insert(id.clone());
        }
    }
    public
}

pub(super) struct OutputDigests<'a> {
    pub(super) gds_sha256: &'a str,
    pub(super) gds_bytes: u64,
    pub(super) structure_manifest_sha256: &'a str,
    pub(super) check_evidence_sha256: &'a str,
}

pub(super) fn build_delivery_manifests(
    a: &Actions,
    f: &Object,
    files: &[SnapshotFile],
    report: &EvalReport,
    active_overrides: &BTreeSet<laylark_eval::LoadOverride>,
    outputs: &OutputDigests<'_>,
) -> Result<(Vec<u8>, Vec<u8>), Failure> {
    let empty = Object::new();
    let roots = f.get("roots").and_then(Value::as_object).unwrap_or(&empty);
    let public_set = effective_public_roots(a, roots);
    let production = matches!(f.get("production"), Some(Value::Bool(true)));

    let mut loaded_mounted_roots = BTreeSet::new();
    let mut file_digests: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut public_files = Vec::new();
    let mut private_files = Vec::new();
    let mut gds_index_map: BTreeMap<usize, usize> = BTreeMap::new();
    let mut net_index_map: BTreeMap<usize, usize> = BTreeMap::new();

    for item in files {
        let digest = sha256_hex(&item.blob);
        let bytes_str = Value::Integer((item.blob.len() as u64).to_string());
        let file_kind = classify_file_kind(&item.rel_path, item.root_kind);
        match item.root_kind {
            RootKind::Mounted | RootKind::Workspace => {
                loaded_mounted_roots.insert(item.root_name.clone());
                file_digests
                    .insert((item.root_name.clone(), item.rel_path.clone()), digest.clone());
                let entry = Value::Object(Object::from([
                    ("root".into(), Value::String(safe_id(&item.root_name))),
                    ("file".into(), Value::String(safe_id(&item.rel_path))),
                    ("kind".into(), Value::from(file_kind)),
                    ("bytes".into(), bytes_str),
                    ("sha256".into(), Value::String(digest)),
                ]));
                if public_set.contains(&item.root_name) {
                    public_files.push(entry);
                } else {
                    private_files.push(entry);
                }
            }
            RootKind::GdsSearch => {
                let next = gds_index_map.len();
                let idx = *gds_index_map.entry(item.root_ordinal).or_insert(next);
                private_files.push(Value::Object(Object::from([
                    ("root".into(), Value::String(format!("gds_search:{idx}"))),
                    ("file".into(), Value::String(safe_id(&item.rel_path))),
                    ("kind".into(), Value::from(file_kind)),
                    ("bytes".into(), bytes_str),
                    ("sha256".into(), Value::String(digest)),
                ])));
            }
            RootKind::NetlistSearch | _ => {
                let next = net_index_map.len();
                let idx = *net_index_map.entry(item.root_ordinal).or_insert(next);
                private_files.push(Value::Object(Object::from([
                    ("root".into(), Value::String(format!("netlist_search:{idx}"))),
                    ("file".into(), Value::String(safe_id(&item.rel_path))),
                    ("kind".into(), Value::from(file_kind)),
                    ("bytes".into(), bytes_str),
                    ("sha256".into(), Value::String(digest)),
                ])));
            }
        }
    }

    let mut has_placeholders = false;
    let mut public_roots = Vec::new();
    let mut private_roots = Vec::new();
    for (id, row) in roots {
        let loaded = loaded_mounted_roots.contains(id);
        let kind = row.get("kind").and_then(Value::as_str).unwrap_or("module");
        let maturity = row.get("maturity").and_then(Value::as_str).unwrap_or("release");
        let allow_overrides = row.get("allow_overrides").and_then(Value::as_str).unwrap_or("all");
        if loaded && maturity == "placeholder" {
            has_placeholders = true;
        }
        let mut desc = Object::from([
            ("id".into(), Value::String(safe_id(id))),
            ("kind".into(), Value::from(kind)),
            ("maturity".into(), Value::from(maturity)),
            ("loaded".into(), Value::Bool(loaded)),
        ]);
        if public_set.contains(id) {
            public_roots.push(Value::Object(desc));
        } else {
            desc.insert("allow_overrides".into(), Value::from(allow_overrides));
            private_roots.push(Value::Object(desc));
        }
    }

    // Use normalized load_overrides from EvalReport (already validated & sorted by W15).
    let normalized_overrides = report
        .fields()
        .get("load_overrides")
        .and_then(Value::as_array)
        .unwrap_or_else(|| array(f, "load_overrides"));
    let mut private_overrides = Vec::new();
    let mut active_override_count = 0u64;
    for r in normalized_overrides {
        let caller_root = r.get("caller_root").and_then(Value::as_str).unwrap_or_default();
        let caller_file = r.get("caller_file").and_then(Value::as_str);
        let from_path = r.get("from_path").and_then(Value::as_str).unwrap_or_default();
        let from_symbol = r.get("from_symbol").and_then(Value::as_str).unwrap_or_default();
        let to_root = r.get("to_root").and_then(Value::as_str).unwrap_or_default();
        let to_path = r.get("to_path").and_then(Value::as_str).unwrap_or_default();
        let to_symbol = r.get("to_symbol").and_then(Value::as_str).unwrap_or_default();
        let target_sha = file_digests.get(&(to_root.to_owned(), to_path.to_owned())).cloned();
        let ov_key = laylark_eval::LoadOverride {
            caller_root: caller_root.to_owned(),
            caller_file: caller_file.map(str::to_owned),
            from_path: from_path.to_owned(),
            from_symbol: from_symbol.to_owned(),
            to_root: to_root.to_owned(),
            to_path: to_path.to_owned(),
            to_symbol: to_symbol.to_owned(),
        };
        let active = active_overrides.contains(&ov_key);
        if active {
            active_override_count += 1;
        }
        private_overrides.push(Value::Object(Object::from([
            ("caller_root".into(), Value::String(safe_id(caller_root))),
            ("caller_file".into(), caller_file.map_or(Value::Null, |s| Value::String(safe_id(s)))),
            ("from_path".into(), Value::String(safe_id(from_path))),
            ("from_symbol".into(), Value::String(safe_id(from_symbol))),
            ("to_root".into(), Value::String(safe_id(to_root))),
            ("to_path".into(), Value::String(safe_id(to_path))),
            ("to_symbol".into(), Value::String(safe_id(to_symbol))),
            ("active".into(), Value::Bool(active)),
            ("target_sha256".into(), target_sha.map_or(Value::Null, Value::String)),
        ])));
    }

    // Cryptographic rollup over private files & normalized overrides without leaking private names or paths.
    let mut rollup = Sha256::new();
    for (idx, pf) in private_files.iter().enumerate() {
        let sha = pf.get("sha256").and_then(Value::as_str).unwrap_or_default();
        let kind = pf.get("kind").and_then(Value::as_str).unwrap_or_default();
        rollup.update(format!("file:{idx}:{kind}:{sha}\n").as_bytes());
    }
    for (idx, ov) in private_overrides.iter().enumerate() {
        let caller_root = ov.get("caller_root").and_then(Value::as_str).unwrap_or_default();
        let has_caller_file = ov.get("caller_file").is_some_and(|v| !matches!(v, Value::Null));
        let caller_file = ov.get("caller_file").and_then(Value::as_str).unwrap_or_default();
        let from_path = ov.get("from_path").and_then(Value::as_str).unwrap_or_default();
        let from_symbol = ov.get("from_symbol").and_then(Value::as_str).unwrap_or_default();
        let to_root = ov.get("to_root").and_then(Value::as_str).unwrap_or_default();
        let to_path = ov.get("to_path").and_then(Value::as_str).unwrap_or_default();
        let to_symbol = ov.get("to_symbol").and_then(Value::as_str).unwrap_or_default();
        let active = matches!(ov.get("active"), Some(Value::Bool(true)));
        let tsha = ov.get("target_sha256").and_then(Value::as_str).unwrap_or("none");
        rollup.update(
            format!(
                "override:{idx}:{}:{caller_root}:{has_caller_file}:{}:{caller_file}:{}:{from_path}:{}:{from_symbol}:{}:{to_root}:{}:{to_path}:{}:{to_symbol}:{active}:{tsha}\n",
                caller_root.len(),
                caller_file.len(),
                from_path.len(),
                from_symbol.len(),
                to_root.len(),
                to_path.len(),
                to_symbol.len(),
            )
            .as_bytes(),
        );
    }
    let private_closure_sha256 = rollup.finish_hex();

    let loaded_private_root_count = roots
        .keys()
        .filter(|id| !public_set.contains(*id) && loaded_mounted_roots.contains(*id))
        .count();

    let outputs_obj = Value::Object(Object::from([
        (
            "layout_gds".into(),
            Value::Object(Object::from([
                ("bytes".into(), Value::Integer(outputs.gds_bytes.to_string())),
                ("sha256".into(), Value::String(outputs.gds_sha256.to_owned())),
            ])),
        ),
        (
            "structure_manifest_sha256".into(),
            Value::String(outputs.structure_manifest_sha256.to_owned()),
        ),
        ("check_evidence_sha256".into(), Value::String(outputs.check_evidence_sha256.to_owned())),
    ]));

    let public_doc = Value::Object(Object::from([
        ("schema".into(), Value::from("laylark.delivery_manifest.public")),
        ("schema_version".into(), Value::from("0.2")),
        ("production".into(), Value::Bool(production)),
        ("has_placeholders".into(), Value::Bool(has_placeholders)),
        ("public_roots".into(), Value::Array(public_roots)),
        ("public_files".into(), Value::Array(public_files)),
        (
            "private_boundary_summary".into(),
            Value::Object(Object::from([
                (
                    "private_root_count".into(),
                    Value::Integer(loaded_private_root_count.to_string()),
                ),
                ("private_file_count".into(), Value::Integer(private_files.len().to_string())),
                (
                    "configured_override_count".into(),
                    Value::Integer(private_overrides.len().to_string()),
                ),
                ("active_override_count".into(), Value::Integer(active_override_count.to_string())),
                ("private_closure_sha256".into(), Value::String(private_closure_sha256)),
            ])),
        ),
        ("outputs".into(), outputs_obj.clone()),
    ]));

    let private_doc = Value::Object(Object::from([
        ("schema".into(), Value::from("laylark.delivery_manifest.private")),
        ("schema_version".into(), Value::from("0.2")),
        ("production".into(), Value::Bool(production)),
        ("has_placeholders".into(), Value::Bool(has_placeholders)),
        ("private_roots".into(), Value::Array(private_roots)),
        ("private_files".into(), Value::Array(private_files)),
        ("load_overrides".into(), Value::Array(private_overrides)),
        ("outputs".into(), outputs_obj),
    ]));

    let encode = |v: &Value| -> Result<Vec<u8>, Failure> { Ok(format!("{v:?}\n").into_bytes()) };
    Ok((encode(&public_doc)?, encode(&private_doc)?))
}
