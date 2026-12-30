//! E.5 validation for build, check and view. No design files are opened during configuration.
mod wire;
use crate::input::{Files, split_path};
use crate::output::Failure;
use crate::publish;
use laylark_evidence::{EvalConfig, Object, PendingConfig, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use wire::raw_member;

const FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct Options<'a> {
    config: Option<&'a str>,
    actions: Actions,
    lenient: Option<&'a str>,
    fields: Object,
    limits: Object,
    mounts: Object,
    netlists: Object,
    workspace: Option<&'a str>,
    cell: Option<crate::cell::Cell>,
}

#[derive(Default)]
pub(crate) struct Actions {
    pub(crate) envelope: laylark_serve::envelope::EnvelopeOptions,
    pub(crate) no_open: bool,
    pub(crate) ui_dir: Option<PathBuf>,
    pub(crate) port: Option<u16>,
    pub(crate) workers: Option<usize>,
    pub(crate) viewer_cache: Option<PathBuf>,
    pub(crate) cache_max_bytes: Option<u64>,
    pub(crate) deep: bool,
    pub(crate) check: bool,
    pub(crate) force: bool,
    pub(crate) out: Option<String>,
    pub(crate) dir: Option<String>,
    pub(crate) top: Option<String>,
    pub(crate) fail: Option<String>,
    pub(crate) cache_dir: Option<String>,
    pub(crate) cache: bool,
    pub(crate) no_cache: bool,
    pub(crate) verify_cache: bool,
    pub(crate) input_files: Vec<String>,
    pub(crate) record: Option<String>,
    pub(crate) spill_dir: Option<String>,
    pub(crate) no_spill: bool,
    pub(crate) public_roots: BTreeSet<String>,
    pub(crate) private_roots: BTreeSet<String>,
}

pub(crate) fn id(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(crate) fn mount(s: &str) -> Result<(&str, &str), Failure> {
    s.split_once('=')
        .filter(|(slot, dir)| id(slot) && *slot != "workspace" && !dir.is_empty())
        .ok_or_else(|| Failure::usage("expected --mount SLOT=DIR with a non-reserved slot"))
}

fn native(path: &Path) -> Result<Value, Failure> {
    Ok(Value::from(path.to_str().ok_or_else(|| Failure::usage("non-UTF8 path"))?))
}

fn map_netlist(s: &str, cwd: &Path, map: &mut Object) -> Result<(), Failure> {
    let (name, file) = s
        .split_once('=')
        .filter(|(n, f)| !n.is_empty() && !f.is_empty())
        .ok_or_else(|| Failure::usage("expected --map-netlist NAME=FILE"))?;
    validate_path(file)?;
    let (dir, leaf) = split_path(file)?;
    let row = Value::Object(Object::from([
        ("path".into(), Value::from(leaf)),
        ("roots".into(), Value::Array(vec![native(&cwd.join(dir))?])),
    ]));
    if map.insert(name.into(), row).is_some() {
        return Err(Failure::usage("duplicate --map-netlist name"));
    }
    Ok(())
}

fn integer(value: &str) -> Result<Value, Failure> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Failure::usage("expected a nonnegative integer"));
    }
    value
        .parse::<u64>()
        .map(|n| Value::Integer(n.to_string()))
        .map_err(|_| Failure::usage("integer outside u64 range"))
}

fn parse<'a>(command: &str, args: &'a [String], cwd: &Path) -> Result<Options<'a>, Failure> {
    let mut opts = Options::default();
    let mut seen = BTreeSet::new();
    let mut cell = std::collections::BTreeMap::new();
    let mut iter = args.iter().map(String::as_str);
    let mut options = true;
    while let Some(arg) = iter.next() {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if !options || !arg.starts_with('-') {
            split_path(arg)?;
            if opts.fields.insert("entry_file".into(), Value::from(arg)).is_some() || arg.is_empty()
            {
                return Err(Failure::usage("expected a single entry file"));
            }
            continue;
        }
        let (key, inline) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
        let key = if key == "-o" { "--out" } else { key };
        if !matches!(
            key,
            "--allow-origin"
                | "--mount"
                | "--gds-path"
                | "--map-netlist"
                | "--public-root"
                | "--private-root"
        ) && !seen.insert(key)
        {
            return Err(Failure::usage(format!("duplicate {key}")));
        }
        if (matches!(command, "check" | "view") && key == "--allow-remote")
            || (command == "view" && key == "--no-open")
            || (command == "check" && key == "--deep")
            || (matches!(command, "check" | "build" | "deliver") && key == "--production")
            || (matches!(command, "build" | "deliver")
                && matches!(
                    key,
                    "--check"
                        | "--force"
                        | "--cache"
                        | "--no-cache"
                        | "--verify-cache"
                        | "--no-spill"
                ))
        {
            if inline.is_some() {
                return Err(Failure::usage(format!("{key} takes no value")));
            }
            match key {
                "--allow-remote" => opts.actions.envelope.allow_remote = true,
                "--no-open" => opts.actions.no_open = true,
                "--check" => opts.actions.check = true,
                "--deep" => opts.actions.deep = true,
                "--production" => {
                    opts.fields.insert("production".into(), Value::Bool(true));
                }
                "--force" => opts.actions.force = true,
                "--cache" => opts.actions.cache = true,
                "--no-cache" => opts.actions.no_cache = true,
                "--verify-cache" => opts.actions.verify_cache = true,
                "--no-spill" => opts.actions.no_spill = true,
                _ => unreachable!(),
            }
            continue;
        }
        let value = inline
            .or_else(|| iter.next().filter(|s| !s.starts_with('-')))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Failure::usage(format!("missing or invalid value for {key}")))?;
        if matches!(command, "build" | "deliver" | "view") && crate::cell::FLAGS.contains(&key) {
            cell.insert(key, value);
            continue;
        }
        let (field, v) = match key {
            "--allow-origin" if matches!(command, "check" | "view") => {
                if !laylark_serve::envelope::is_public_origin(value) {
                    return Err(Failure::usage("expected a public HTTPS origin"));
                }
                opts.actions.envelope.allowed_origins.push(value.into());
                continue;
            }
            "--ui-dir" if command == "view" => {
                opts.actions.ui_dir = Some(value.into());
                continue;
            }
            "--workers" if command == "view" => {
                opts.actions.workers = Some(
                    value
                        .parse()
                        .ok()
                        .filter(|n| *n != 0)
                        .ok_or_else(|| Failure::usage("expected a positive worker count"))?,
                );
                continue;
            }
            "--cache-dir" if command == "view" => {
                opts.actions.viewer_cache = Some(validate_path(value)?.to_owned());
                continue;
            }
            "--cache-max-mb" if command == "view" => {
                opts.actions.cache_max_bytes = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .and_then(|n| n.checked_mul(1 << 20))
                        .ok_or_else(|| Failure::usage("invalid cache size"))?,
                );
                continue;
            }
            "--port" if command == "view" => {
                opts.actions.port =
                    Some(value.parse().map_err(|_| Failure::usage("expected --port 0..65535"))?);
                continue;
            }
            "--config" => {
                validate_path(value)?;
                split_path(value)?;
                opts.config = Some(value);
                continue;
            }
            "--lenient-config" => {
                validate_path(value)?;
                split_path(value)?;
                opts.lenient = Some(value);
                continue;
            }
            "--entry" => {
                crate::cell::ident(value)?;
                ("entry_name", Value::from(value))
            }
            "--workspace-root" => {
                validate_path(value)?;
                opts.workspace = Some(value);
                continue;
            }
            "--mode" if matches!(value, "conservative" | "lenient") => ("mode", Value::from(value)),
            "--check-level" if matches!(command, "build" | "deliver") => (
                "check_level",
                match value {
                    "auto" | "full" => Value::from(value),
                    _ => integer(value)?,
                },
            ),
            "--public-root" | "--private-root" if command == "deliver" => {
                if !id(value) {
                    return Err(Failure::usage(format!("invalid root identifier: {value}")));
                }
                if key == "--public-root" {
                    opts.actions.public_roots.insert(value.into());
                } else {
                    opts.actions.private_roots.insert(value.into());
                }
                continue;
            }
            "--mount" => {
                let (slot, dir) = mount(value)?;
                let path = native(&cwd.join(validate_path(dir)?))?;
                if opts
                    .mounts
                    .insert(slot.into(), Value::Object(Object::from([("path".into(), path)])))
                    .is_some()
                {
                    return Err(Failure::usage("duplicate --mount slot"));
                }
                continue;
            }
            "--map-netlist" => {
                map_netlist(value, cwd, &mut opts.netlists)?;
                continue;
            }
            "--gds-path" => {
                if let Value::Array(paths) = opts
                    .fields
                    .entry("gds_search_paths".into())
                    .or_insert_with(|| Value::Array(vec![]))
                {
                    paths.push(native(&cwd.join(validate_path(value)?))?);
                }
                continue;
            }
            "--max-occurrences" | "--max-check-work" if matches!(command, "build" | "deliver") => {
                let field =
                    if key == "--max-occurrences" { "max_occurrences" } else { "max_check_work" };
                opts.limits.insert(field.into(), integer(value)?);
                continue;
            }
            "--max-steps" | "--max-depth" | "--max-vertices" | "--max-number-bits"
            | "--max-memory" => {
                let n = integer(value)?;
                if key == "--max-depth" && n.as_u64().is_some_and(|n| n > u64::from(u32::MAX)) {
                    return Err(Failure::usage("depth exceeds u32"));
                }
                let field = match key {
                    "--max-depth" => "depth",
                    "--max-steps" => "steps",
                    "--max-memory" => "memory_bytes",
                    "--max-number-bits" => "rational_bits",
                    _ => "max_vertices",
                };
                opts.limits.insert(field.into(), n);
                continue;
            }
            "--fail-on" | "--top" if matches!(command, "build" | "deliver") => {
                if key == "--top" {
                    crate::delivery::validate_top(value)?;
                    opts.actions.top = Some(value.into());
                } else {
                    opts.actions.fail = Some(value.into());
                }
                continue;
            }
            "--out" | "--out-dir" | "--record" | "--cache-dir" | "--spill-dir"
                if matches!(command, "build" | "deliver") =>
            {
                let path = validate_path(value)?;
                if matches!(key, "--out-dir" | "--cache-dir" | "--spill-dir") {
                    crate::import::output_directory(path)?;
                } else if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    crate::import::output_directory(dir)?;
                }
                match key {
                    "--out" => opts.actions.out = Some(value.into()),
                    "--out-dir" => opts.actions.dir = Some(value.into()),
                    "--cache-dir" => opts.actions.cache_dir = Some(value.into()),
                    "--spill-dir" => opts.actions.spill_dir = Some(value.into()),
                    _ => opts.actions.record = Some(value.into()),
                }
                if matches!(key, "--out" | "--record") {
                    split_path(value)?;
                }
                continue;
            }
            _ => return Err(Failure::usage(format!("unknown option or invalid value: {key}"))),
        };
        opts.fields.insert(field.into(), v);
    }
    if command == "view"
        && opts.fields.get("entry_file").and_then(Value::as_str).is_some_and(is_gds)
        && (seen.iter().any(|k| {
            !matches!(
                *k,
                "--workers"
                    | "--cache-dir"
                    | "--cache-max-mb"
                    | "--ui-dir"
                    | "--port"
                    | "--no-open"
            )
        }) || !opts.mounts.is_empty()
            || !opts.netlists.is_empty()
            || opts.fields.len() != 1)
    {
        return Err(Failure::usage("GDS viewing accepts only viewer, worker and cache options"));
    }
    if command == "view" {
        if opts.actions.cache_max_bytes.is_some() && opts.actions.viewer_cache.is_none() {
            return Err(Failure::usage("--cache-max-mb requires --cache-dir"));
        }
        if (opts.actions.workers.is_some() || opts.actions.viewer_cache.is_some())
            && !opts.fields.get("entry_file").and_then(Value::as_str).is_some_and(is_gds)
        {
            return Err(Failure::usage("viewer workers and cache require a GDS file"));
        }
    }
    opts.cell = crate::cell::Cell::parse(cell)?;
    if opts.cell.is_some() {
        if opts.fields.contains_key("entry_file") || opts.fields.contains_key("entry_name") {
            return Err(Failure::usage("--cell conflicts with FILE or --entry"));
        }
    } else if opts.config.is_none() && !opts.fields.contains_key("entry_file") {
        return Err(Failure::usage("expected an entry file or --config"));
    }
    for name in [opts.config, opts.lenient].into_iter().flatten() {
        opts.actions.input_files.push(name.into());
    }
    if !opts.actions.check && opts.limits.contains_key("max_occurrences") {
        return Err(Failure::usage("--max-occurrences requires build --check"));
    }
    if !opts.actions.check && opts.limits.contains_key("max_check_work") {
        return Err(Failure::usage("--max-check-work requires build --check"));
    }
    if !opts.actions.check
        && (opts.actions.fail.is_some()
            || opts.actions.top.is_some()
            || opts.actions.cache_dir.is_some())
    {
        return Err(Failure::usage("--top, --cache-dir and --fail-on require build --check"));
    }
    if let Some(f) = &opts.actions.fail {
        crate::delivery::policy(f)?;
    }
    if opts.workspace.is_some() && opts.config.is_some() {
        return Err(Failure::usage("--workspace-root applies only without --config"));
    }
    if opts.lenient.is_some() {
        let mode = opts.fields.get("mode").and_then(Value::as_str);
        if mode == Some("conservative") || (mode.is_none() && opts.config.is_none()) {
            return Err(Failure::usage("--lenient-config requires lenient mode"));
        }
    }
    if opts.actions.cache && opts.actions.no_cache {
        return Err(Failure::usage("--cache conflicts with --no-cache"));
    }
    if opts.actions.no_cache && opts.actions.verify_cache {
        return Err(Failure::usage("--no-cache conflicts with --verify-cache"));
    }
    if opts.actions.no_spill && opts.actions.spill_dir.is_some() {
        return Err(Failure::usage("--no-spill conflicts with --spill-dir"));
    }
    if command == "deliver" && opts.actions.dir.is_none() {
        return Err(Failure::usage("deliver requires --out-dir DIR"));
    }
    Ok(opts)
}

pub(crate) fn validate_path(name: &str) -> Result<&Path, Failure> {
    let path = Path::new(name);
    if name.contains('\0')
        || (cfg!(windows) && !path.is_absolute() && (path.has_root() || name.contains(':')))
    {
        return Err(Failure::usage("invalid or drive-relative path"));
    }
    publish::spelling(path)?;
    Ok(path)
}

pub(crate) fn relative_file(name: &str, workspace: &Path) -> Result<String, Failure> {
    validate_path(name)?;
    let (parent, leaf) = split_path(name)?;
    let file = laylark_serve::resolve_grant(parent)?.join(leaf);
    publish::destination(&file)?;
    if !file.is_file() {
        return Err(Failure::usage("expected source file"));
    }
    let rel = file.strip_prefix(workspace).map_err(|_| Failure::usage("file outside workspace"))?;
    Ok(rel
        .to_str()
        .ok_or_else(|| Failure::usage("non-UTF8 entry"))?
        .replace(std::path::MAIN_SEPARATOR, "/"))
}

pub(crate) fn is_gds(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ["gds", "gdsii", "gds2"].iter().any(|s| ext.eq_ignore_ascii_case(s)))
}

pub(crate) enum Source {
    Envelope(PathBuf),
    Gds(PathBuf),
    File(PathBuf),
    Watched(PathBuf),
    Document,
}

pub(crate) struct Document {
    pub(crate) base: PathBuf,
    pub(crate) bytes: Vec<u8>,
    pub(crate) fields: Object,
    pub(crate) source: Source,
    // Independent of the directories W15 eventually asks the host to open.
    pub(crate) input_dirs: BTreeSet<PathBuf>,
    // An incomplete projection cannot prove an existing report is disjoint.
    pub(crate) can_replace_report: bool,
    pub(crate) viewer: laylark_serve::DesignOptions,
}

impl Document {
    // Only record paths here. W15 owns authorization, including the deferred
    // netlist preflight. The entry root contains all single_cell.netlists
    // files and their entry-relative search paths (section 14.6.1).
    fn reserve_inputs(&mut self, roots: &Object, netlists: &Object, gds: &[Value]) {
        let mounts = roots.values().filter_map(|row| row.get("path"));
        let external = netlists.values().filter_map(|row| row.get("roots")?.as_array()).flatten();
        for name in mounts.chain(external).chain(gds).filter_map(Value::as_str) {
            if let Ok(path) = validate_path(name) {
                self.input_dirs.insert(self.base.join(path));
            }
        }
    }
}

// The I-05 Value formatter uses the same integer-only writer as the
// envelope encoder, including for selections awaiting W15 validation.
fn envelope(mut fields: Object, deferred: Option<&str>) -> Vec<u8> {
    fields.insert("schema".into(), Value::from("laylark.eval_config"));
    fields.insert("schema_version".into(), Value::from(laylark_evidence::SCHEMA_VERSION));
    let mut json = format!("{:?}", Value::Object(fields));
    if let Some(member) = deferred {
        json.pop();
        json.push(',');
        json.push_str(member);
        json.push('}');
    }
    json.into_bytes()
}

fn fragment(name: &str) -> Result<Value, Failure> {
    let raw = Files::config(name, FILE_BYTES)?;
    let mut bytes=br#"{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"workspace","entry_file":"main.lyk","roots":{"workspace":{"path":"."}},"mode":"lenient","lenient":"#.to_vec();
    bytes.extend_from_slice(&raw);
    bytes.push(b'}');
    let mut fields = EvalConfig::decode(&bytes, Default::default())
        .map_err(|_| Failure::usage("invalid lenient object"))?
        .into_fields();
    if fields.len() != 5 {
        return Err(Failure::usage("expected only a lenient object"));
    }
    fields.remove("lenient").ok_or_else(|| Failure::usage("missing lenient object"))
}

fn add_mounts(fields: &mut Object, mounts: Object, mounted: bool) -> Result<(), Failure> {
    if mounts.is_empty() {
        return Ok(());
    }
    let entry = fields
        .get("entry_root")
        .or_else(|| fields.get("single_cell")?.get("root"))
        .and_then(Value::as_str)
        .unwrap_or("workspace")
        .to_owned();
    let Some(Value::Object(roots)) = fields.get_mut("roots") else {
        return Err(Failure::usage("missing roots"));
    };
    let mut slots = Object::new();
    for (slot, row) in mounts {
        if !mounted && roots.insert(slot.clone(), row).is_some() {
            return Err(Failure::usage("mount conflicts with configured root"));
        }
        slots.insert(slot.clone(), Value::String(slot));
    }
    let Some(Value::Object(root)) = roots.get_mut(&entry) else {
        return Err(Failure::usage("missing entry root"));
    };
    if let Some(Value::Object(configured)) = root.get_mut("mounts") {
        configured.extend(slots);
        return Ok(());
    }
    root.insert("mounts".into(), Value::Object(slots));
    Ok(())
}

pub(crate) fn read(command: &str, args: &[String]) -> Result<(Actions, Document), Failure> {
    let cwd = std::env::current_dir()?;
    let mut opts = parse(command, args, &cwd)?;
    let file = opts.fields.remove("entry_file");
    let entry = file.as_ref().and_then(Value::as_str);
    if let Some(name) = entry {
        opts.actions.input_files.push(name.into());
    }
    let assembled = opts.cell.is_some()
        || !opts.mounts.is_empty()
        || !opts.netlists.is_empty()
        || opts.lenient.is_some()
        || opts.fields.contains_key("mode")
        || (opts.config.is_some() && entry.is_some())
        || opts.limits.contains_key("max_vertices");
    let mut doc = Document {
        base: cwd.clone(),
        bytes: vec![],
        fields: Object::new(),
        source: Source::Document,
        input_dirs: BTreeSet::new(),
        can_replace_report: true,
        viewer: Default::default(),
    };
    if matches!(command, "view" | "check") {
        let positional = entry.filter(|name| {
            Path::new(name).extension().is_some_and(|s| s.eq_ignore_ascii_case("json"))
        });
        if let Some(name) = opts.config.or(positional) {
            let bytes = Files::config(name, laylark_serve::envelope::MAX_DOCUMENT_BYTES)?;
            if laylark_serve::envelope::is_envelope_json(&bytes) {
                if assembled
                    || opts.workspace.is_some()
                    || !opts.fields.is_empty()
                    || !opts.limits.is_empty()
                {
                    return Err(Failure::usage(
                        "workspace envelope does not accept evaluation overrides",
                    ));
                }
                doc.source = Source::Envelope(name.into());
                doc.bytes = bytes.to_vec();
                return Ok((opts.actions, doc));
            }
        }
        if opts.actions.envelope.allow_remote || !opts.actions.envelope.allowed_origins.is_empty() {
            return Err(Failure::usage("remote options require a workspace envelope"));
        }
    }
    if let Some(name) = opts.lenient {
        publish::destination(Path::new(name))?;
    }
    for mount in opts.mounts.values() {
        if let Some(name) = mount.get("path").and_then(Value::as_str) {
            laylark_serve::resolve_grant(Path::new(name))?;
        }
    }
    if command == "view" && !assembled {
        doc.viewer.workspace_root = opts.workspace.map(Into::into);
        doc.viewer.entry_name = crate::delivery::text(&opts.fields, "entry_name").map(Into::into);
        doc.viewer.gds_search_paths = crate::delivery::array(&opts.fields, "gds_search_paths")
            .iter()
            .filter_map(Value::as_str)
            .map(Into::into)
            .collect();
        if let Some(name) = opts.config {
            doc.source = Source::Watched(name.into());
            if opts.limits.is_empty() {
                return Ok((opts.actions, doc));
            }
        } else if let Some(name) = entry {
            if is_gds(name) {
                doc.source = Source::Gds(validate_path(name)?.into());
                return Ok((opts.actions, doc));
            }
            doc.source = Source::File(name.into());
        }
    }
    // Keep explicit CLI directories even when the E.5 precheck rejects
    // the assembly before these overrides can be applied.
    doc.reserve_inputs(
        &opts.mounts,
        &opts.netlists,
        crate::delivery::array(&opts.fields, "gds_search_paths"),
    );
    let mut deferred = None;
    let mut mounted = false;
    let mut fields = if let Some(name) = opts.config {
        doc.base = cwd.join(split_path(name)?.0);
        doc.bytes = Files::config(name, FILE_BYTES)?.to_vec();
        if let Some(cell) = opts.cell.take() {
            let value = cell.selection(None)?;
            let rest = std::str::from_utf8(&doc.bytes)
                .ok()
                .and_then(|s| s.trim_start_matches([' ', '\t', '\n', '\r']).strip_prefix('{'))
                .ok_or_else(|| Failure::usage("expected E.5 object"))?;
            if PendingConfig::decode(&doc.bytes, Default::default()).is_ok() {
                return Err(Failure::usage("--cell conflicts with E.5 entry selection"));
            }
            doc.bytes = format!(r#"{{"single_cell":{value:?},{rest}"#).into_bytes();
        }
        // A rejected assembly goes to W15 in authored order, including duplicate keys.
        let mut parsed = PendingConfig::decode(&doc.bytes, Default::default());
        // A Route 1 locator may refer to a CLI mount. Add its root to the
        // validation copy before I-05 checks either root ID. Inserting raw
        // members preserves duplicate detection, including escaped keys.
        if !opts.mounts.is_empty()
            && matches!(&parsed,Err(laylark_evidence::SchemaError::At{pointer,..}) if matches!(pointer.as_str(),"/single_cell/root"|"/single_cell/tech/root"))
            && let Some((offset, row)) = raw_member(&doc.bytes, "roots")
            && let Some(start) = row.find('{')
        {
            let offset = offset + start + 1;
            let members =
                opts.mounts.iter().map(|(k, v)| format!(r#""{k}":{v:?},"#)).collect::<String>();
            doc.bytes.splice(offset..offset, members.bytes());
            mounted = true;
            parsed = PendingConfig::decode(&doc.bytes, Default::default());
        }
        let pending = match parsed {
            Ok(p) => p,
            Err(laylark_evidence::SchemaError::At { pointer, .. })
                if opts.actions.check
                    && (pointer == "/check_tops" || pointer.starts_with("/check_tops/")) =>
            {
                return Err(Failure::usage("invalid check_tops"));
            }
            Err(_) => {
                doc.reserve_rejected_inputs();
                return Ok((opts.actions, doc));
            }
        };
        let assembly = pending.assembly().clone().into_fields();
        let fields = match pending.finish() {
            Ok(config) => {
                let f = config.fields();
                let empty = Object::new();
                doc.reserve_inputs(
                    f.get("roots").and_then(Value::as_object).unwrap_or(&empty),
                    f.get("netlist_map").and_then(Value::as_object).unwrap_or(&empty),
                    crate::delivery::array(f, "gds_search_paths"),
                );
                config.into_fields()
            }
            Err(_) => {
                doc.reserve_rejected_inputs();
                // Do not mask an invalid authored table with CLI rows.
                deferred = Some(
                    raw_member(&doc.bytes, "netlist_map")
                        .map(|(_, member)| member)
                        .ok_or_else(|| Failure::usage("missing deferred netlist table"))?,
                );
                opts.netlists.clear();
                assembly
            }
        };
        if entry.is_some() && fields.get("single_cell").is_some_and(|v| v != &Value::Null) {
            return Err(Failure::usage("FILE conflicts with single_cell"));
        }
        fields
    } else if opts.workspace.is_none()
        && let Some(cell) = opts.cell.take_if(|cell| !cell.uses_workspace())
    {
        // Both selectors are mounted. Use the current directory only to resolve CLI paths.
        Object::from([
            ("roots".into(), Value::Object(Object::new())),
            ("single_cell".into(), cell.selection(None)?),
        ])
    } else {
        let parent = match &opts.cell {
            Some(cell) => cell.parent()?,
            None => split_path(entry.ok_or_else(|| Failure::usage("missing entry"))?)?.0,
        };
        let root = laylark_serve::resolve_grant(opts.workspace.map(Path::new).unwrap_or(parent))?;
        if opts.workspace.is_some() || opts.cell.is_some() {
            doc.input_dirs.insert(root.clone());
        }
        let row = Value::Object(Object::from([("path".into(), native(&root)?)]));
        let mut fields = Object::from([(
            "roots".into(),
            Value::Object(Object::from([("workspace".into(), row)])),
        )]);
        if let Some(cell) = opts.cell.take() {
            fields.insert("single_cell".into(), cell.selection(Some(&root))?);
        } else {
            fields.insert("entry_root".into(), Value::from("workspace"));
        }
        fields
    };
    let changed = doc.bytes.is_empty()
        || entry.is_some()
        || !opts.fields.is_empty()
        || !opts.limits.is_empty()
        || assembled;
    if let Some(name) = entry {
        let root = crate::delivery::text(&fields, "entry_root")
            .ok_or_else(|| Failure::usage("missing entry_root"))?;
        let path = fields
            .get("roots")
            .and_then(|r| r.get(root))
            .and_then(|r| r.get("path"))
            .and_then(Value::as_str)
            .ok_or_else(|| Failure::usage("missing entry grant"))?;
        let dir = laylark_serve::resolve_grant(&doc.base.join(validate_path(path)?))?;
        fields.insert("entry_file".into(), Value::String(relative_file(name, &dir)?));
    }
    if crate::delivery::text(&opts.fields, "mode") == Some("conservative") {
        fields.remove("lenient");
    }
    fields.extend(opts.fields);
    if let Some(name) = opts.lenient {
        if crate::delivery::text(&fields, "mode") != Some("lenient") {
            return Err(Failure::usage("--lenient-config requires lenient mode"));
        }
        fields.insert("lenient".into(), fragment(name)?);
    }
    add_mounts(&mut fields, opts.mounts, mounted)?;
    for (key, map) in [("resource_limits", opts.limits), ("netlist_map", opts.netlists)] {
        if !map.is_empty()
            && let Value::Object(rows) =
                fields.entry(key.into()).or_insert_with(|| Value::Object(Object::new()))
        {
            rows.extend(map);
        }
    }
    if command == "view" && !assembled && fields.contains_key("resource_limits") {
        doc.viewer.limits = Some(crate::delivery::eval_limits(&fields));
    }
    if changed {
        doc.bytes = envelope(fields.clone(), deferred);
    }
    doc.fields = fields;
    Ok((opts.actions, doc))
}
