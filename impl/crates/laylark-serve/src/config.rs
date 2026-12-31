//! Native grants stay here. Only root IDs and relative files reach W15.
use crate::{OfflineChecker, check::Policy, files};
use laylark_eval::{Config, GenerateOptions};
use laylark_host::{Blob, Host, Root, RootId, RootKind, VPath};
use laylark_host_fs::FsHost;
use laylark_record::{Hash, sidecar::Json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

mod decode;
mod wire;

const MAX_CONFIG: u64 = 4 << 20;

/// Optional metadata constraints (`format`/`section`/`md5`) preserved when PATH
/// auto-resolution supplies a netlist file for an unmapped declaration.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct NetlistConstraint {
    pub format: Option<String>,
    pub section: Option<String>,
    pub md5: Option<String>,
}

/// Explicit native options, applied again on each reload. The workspace
/// directory is for loose files only. E.5 owns its own root table.
#[derive(Clone, Default)]
pub struct DesignOptions {
    pub workspace_root: Option<PathBuf>,
    /// Optional explicit slot mounts (`SLOT` or `CALLER_ROOT:SLOT` -> local directory),
    /// applied again on each reload.
    pub mounts: BTreeMap<String, PathBuf>,
    /// Optional explicit logical netlist overrides (`LOGICAL_NAME` -> local netlist file),
    /// applied again on each reload.
    pub netlist_map: BTreeMap<String, PathBuf>,
    /// Optional metadata constraints (`format`/`section`/`md5`) forwarded alongside
    /// `netlist_map` entries (e.g. preserved from `@entry(netlists=...)` on PATH hits).
    pub netlist_constraints: BTreeMap<String, NetlistConstraint>,
    /// A nonempty CLI list replaces the E.5 ordered search paths.
    pub gds_search_paths: Vec<PathBuf>,
    /// Additional GDS search paths (e.g. from the persistent Resource Library) appended
    /// strictly after explicit manifest or CLI `gds_search_paths`.
    pub extra_gds_search_paths: Vec<PathBuf>,
    /// Viewer-mode non-blocking tolerance for missing logical netlist files (defaults to `false`).
    pub allow_missing_netlists: bool,
    pub entry_name: Option<String>,
    pub limits: Option<laylark_eval::Limits>,
    pub checker: Option<OfflineChecker>,
    /// Optional RAM-to-disk spill policy for large `.lyk` recordings.
    /// Defaults to `SpillConfig::from_env()` (64 MiB threshold, 2 GiB ceiling).
    pub spill: Option<laylark_eval::SpillConfig>,
    /// Optional soft byte cap for the bounded LRU page cache on `.lyk` scenes.
    pub page_cache_bytes: Option<u64>,
}

#[derive(Clone)]
pub(crate) enum EntrySource {
    File(PathBuf),
    Config(PathBuf),
    Document { base: PathBuf, bytes: Blob },
}

pub(crate) struct Setup {
    pub fs: FsHost,
    pub roots: Vec<PathBuf>,
    pub cfg: Config,
    pub opts: GenerateOptions,
    pub policy: Policy,
    pub document: Option<Document>,
}

pub(crate) struct Document {
    pub digest: Hash,
    json: Json,
    pub(crate) validation: Blob,
    base: PathBuf,
    pub(crate) roots: Vec<Root>,
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid evaluation configuration")
}

fn valid_mount_slot(slot: &str) -> bool {
    !slot.is_empty()
        && slot != "workspace"
        && !slot.starts_with('-')
        && slot.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn parent(path: &Path) -> io::Result<PathBuf> {
    files::resolve_grant(
        path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")),
    )
}

fn read_config(path: &Path) -> io::Result<Vec<u8>> {
    files::root(path.parent().ok_or_else(bad)?)?;
    let meta = files::inspect(path)?;
    if !meta.is_file() || meta.len() > MAX_CONFIG {
        return Err(bad());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_CONFIG + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(bad());
    }
    Ok(bytes)
}

pub(crate) fn changed(path: &Path, digest: Hash) -> bool {
    !read_config(path).is_ok_and(|b| Hash::of(&b) == digest)
}

impl Document {
    // Run W15's single-pass E.5 decoder, deferred netlist validation, and
    // binary RLE sidecar recording on the captured host with zero E.2/E.3/E.4 JSON.
    pub(crate) fn record_light(
        &self,
        host: &crate::snapshot::Capture,
        assets: Option<&Path>,
        cfg: &laylark_eval::Config,
        spill: &laylark_eval::SpillConfig,
        allow_missing_netlists: bool,
    ) -> io::Result<laylark_eval::LightRecording> {
        let failure = std::cell::Cell::new(None);
        let mut sink = io::sink();
        let delivery_opts = laylark_eval::DeliveryOptions {
            cache: true,
            artifacts: laylark_eval::ArtifactMask::GDS_ONLY,
            skip_placements: true,
            allow_missing_netlists,
        };
        let result = laylark_eval::record_config_spilled_light(
            host,
            &self.validation,
            &|name| {
                let index = name.strip_prefix("grant_")?.parse::<usize>().ok()?;
                let root = self.roots.get(index)?;
                let path = VPath::root_dir(root.id);
                // Let W15 report a denied directory at the appropriate step and
                // JSON pointer. A host failure or asset conflict remains a native error.
                let dir = match files::relative_grant(&self.base, Path::new(&root.name)) {
                    Ok(dir) => dir,
                    Err(e) => {
                        if !matches!(
                            e.kind(),
                            io::ErrorKind::NotFound
                                | io::ErrorKind::NotADirectory
                                | io::ErrorKind::PermissionDenied
                                | io::ErrorKind::InvalidInput
                                | io::ErrorKind::InvalidFilename
                        ) {
                            failure.set(Some(e));
                        }
                        return None;
                    }
                };
                if assets.is_some_and(|a| a.starts_with(&dir) || dir.starts_with(a)) {
                    failure.set(Some(bad()));
                    return None;
                }
                if let Err(e) = host.grant(&path, dir) {
                    failure.set(Some(e));
                    return None;
                }
                Some(path)
            },
            spill.clone(),
            delivery_opts,
            Some(&mut sink),
        );
        if let Some(e) = failure.into_inner() {
            return Err(e);
        }
        result.map_err(|e| crate::snapshot::evaluation(e, cfg))
    }
}

pub(crate) fn fields(bytes: &[u8]) -> Option<Json> {
    Some(wire::parse(bytes)?.0)
}

impl Setup {
    fn empty() -> Self {
        Self {
            fs: FsHost::new(),
            roots: Vec::new(),
            cfg: Config::default(),
            opts: GenerateOptions { cache: true, ..Default::default() },
            policy: Policy::default(),
            document: None,
        }
    }

    fn grant(&mut self, kind: RootKind, dir: PathBuf) -> io::Result<VPath> {
        let id = self.fs.add_root(kind, &dir).map_err(|_| bad())?;
        self.roots.push(dir);
        Ok(VPath::root_dir(id))
    }

    pub(crate) fn new(
        source: &mut EntrySource,
        options: &mut DesignOptions,
        assets: Option<&Path>,
    ) -> io::Result<Self> {
        let mut setup = Self::empty();
        setup.opts.allow_missing_netlists = options.allow_missing_netlists;
        let dir = match source {
            EntrySource::Config(file) | EntrySource::File(file) => {
                let dir = parent(file)?;
                *file = dir.join(file.file_name().ok_or_else(bad)?);
                files::inspect(file)?;
                dir
            }
            EntrySource::Document { base, .. } => {
                *base = files::resolve_grant(base)?;
                base.clone()
            }
        };
        for path in &mut options.gds_search_paths {
            *path = files::resolve_grant(path)?;
        }
        for path in &mut options.extra_gds_search_paths {
            *path = files::resolve_grant(path)?;
        }
        match source {
            EntrySource::File(file) => {
                let root = if let Some(root) = &mut options.workspace_root {
                    *root = files::resolve_grant(root)?;
                    root.clone()
                } else {
                    dir
                };
                let rel = file
                    .strip_prefix(&root)
                    .map_err(|_| io::ErrorKind::PermissionDenied)?
                    .to_str()
                    .ok_or_else(bad)?
                    .replace(std::path::MAIN_SEPARATOR, "/");
                let mount = setup.grant(RootKind::Workspace, root)?;
                setup.cfg.roots.insert("workspace".into(), laylark_eval::MountedRoot::new(mount));
                let mut edges: Vec<(String, String, String)> = Vec::new();
                for (raw_slot, dir) in &mut options.mounts {
                    let (caller, slot) = match raw_slot.split_once(':') {
                        Some((c, s)) => (c, s),
                        None => ("workspace", raw_slot.as_str()),
                    };
                    if caller.is_empty() || !valid_mount_slot(slot) {
                        return Err(bad());
                    }
                    *dir = files::resolve_grant(dir)?;
                    let granted = setup.grant(RootKind::Mounted, dir.clone())?;
                    let mut target_id = slot.to_owned();
                    if setup.cfg.roots.contains_key(&target_id) {
                        let mut n = 1u32;
                        loop {
                            let candidate = format!("mount_{slot}_{n}");
                            if !setup.cfg.roots.contains_key(&candidate) {
                                target_id = candidate;
                                break;
                            }
                            n += 1;
                        }
                    }
                    setup.cfg.roots.insert(target_id.clone(), laylark_eval::MountedRoot::new(granted));
                    edges.push((caller.to_owned(), slot.to_owned(), target_id));
                }
                for (caller, slot, target_id) in edges {
                    let caller_root = setup.cfg.roots.get_mut(&caller).ok_or_else(bad)?;
                    caller_root.mounts.insert(slot, target_id);
                }
                setup.cfg.entry_root = "workspace".into();
                setup.cfg.entry_file = rel;
                setup.cfg.entry_name = options.entry_name.clone();
                setup.cfg.limits = options.limits.unwrap_or_default();
                for path in options.gds_search_paths.iter().chain(&options.extra_gds_search_paths) {
                    let grant = setup.grant(RootKind::GdsSearch, path.clone())?;
                    setup.opts.gds_search_paths.push(grant);
                }
                for (name, file_path) in &mut options.netlist_map {
                    if name.is_empty() {
                        return Err(bad());
                    }
                    let dir = parent(file_path)?;
                    let leaf = file_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(bad)?
                        .to_owned();
                    *file_path = dir.join(&leaf);
                    files::inspect(file_path)?;
                    let grant = setup.grant(RootKind::NetlistSearch, dir)?;
                    let meta = options.netlist_constraints.get(name);
                    setup.cfg.netlist_map.insert(
                        name.clone(),
                        laylark_eval::NetlistOverride {
                            path: leaf,
                            roots: Some(vec![grant]),
                            format: meta.and_then(|m| m.format.clone()),
                            section: meta.and_then(|m| m.section.clone()),
                            md5: meta.and_then(|m| m.md5.clone()),
                        },
                    );
                }
            }
            EntrySource::Config(_) | EntrySource::Document { .. } => {
                if options.workspace_root.is_some() {
                    return Err(bad());
                }
                let bytes: Blob = match source {
                    EntrySource::Config(file) if !assets.is_some_and(|a| file.starts_with(a)) => {
                        read_config(file)?.into()
                    }
                    EntrySource::Document { bytes, .. } if bytes.len() as u64 <= MAX_CONFIG => {
                        bytes.clone()
                    }
                    _ => return Err(bad()),
                };
                let digest = Hash::of(&bytes);
                let (json, roots, validation) = if let Some((mut json, order)) = wire::parse(&bytes)
                {
                    let roots = setup.plan(&mut json, options, None)?;
                    // Deferred and unused grants also belong to the design.
                    if let Some(a) = assets {
                        for grant in &roots {
                            if files::relative_grant(&dir, Path::new(&grant.name))
                                .is_ok_and(|root| root.starts_with(a) || a.starts_with(root))
                            {
                                return Err(bad());
                            }
                        }
                    }
                    let mut text = String::with_capacity(bytes.len());
                    wire::write(&json, &order, &mut text)?;
                    (json, roots, Blob::from(text.into_bytes()))
                } else {
                    // Syntax, duplicate keys and delivery limits fail before
                    // any grant. Preserve the exact input for W15's diagnostic.
                    (Json::Null, Vec::new(), bytes)
                };
                setup.document = Some(Document { digest, json, validation, base: dir, roots });
            }
        }
        if let Some(a) = assets
            && setup.roots.iter().any(|root| root.starts_with(a) || a.starts_with(root))
        {
            return Err(bad());
        }
        Ok(setup)
    }

    /// Prepare an evaluation setup for a workspace envelope, optionally patching ONLY
    /// unbound `@<slot>` mounts in `roots.<caller>.mounts` and missing `netlist_map` entries.
    /// Any attempt to overwrite already-bound slots/netlists or mutate sealed directories
    /// is rejected with `InvalidInput`.
    pub(crate) fn workspace_patched(
        w: &crate::envelope::Workspace,
        options: &DesignOptions,
        assets: Option<&Path>,
    ) -> io::Result<(Self, String, BTreeMap<String, VPath>, Vec<(RootKind, PathBuf)>)> {
        if options.entry_name.is_some()
            || options.workspace_root.is_some()
            || !options.gds_search_paths.is_empty()
            || !options.extra_gds_search_paths.is_empty()
            || options.limits.is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace envelope only allows patching unbound slot mounts and missing netlist mappings",
            ));
        }
        let (mut json, order) = wire::parse(w.config.as_bytes()).ok_or_else(bad)?;
        let mut paths = w.paths.clone();
        let sealed_count = u32::try_from(w.host.roots().len())
            .map_err(|_| io::Error::other("envelope root table overflow"))?;
        let mut external_grants: Vec<(RootKind, PathBuf)> = Vec::new();
        let mut alloc_ext_token = |kind: RootKind, dir: PathBuf| -> io::Result<String> {
            if assets.is_some_and(|a| a.starts_with(&dir) || dir.starts_with(a)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "external grant overlaps viewer assets",
                ));
            }
            let ext_idx = u32::try_from(external_grants.len())
                .map_err(|_| io::Error::other("external grant overflow"))?;
            let root_id = sealed_count
                .checked_add(ext_idx)
                .ok_or_else(|| io::Error::other("external grant overflow"))?;
            let mut suffix = ext_idx;
            let token = loop {
                let candidate = format!("ext_grant_{suffix}");
                if !paths.contains_key(&candidate) {
                    break candidate;
                }
                suffix = suffix
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("external grant overflow"))?;
            };
            paths.insert(token.clone(), VPath::root_dir(RootId(root_id)));
            external_grants.push((kind, dir));
            Ok(token)
        };

        let mut patched = false;
        if let Json::Object(fields) = &mut json {
            if !options.mounts.is_empty() {
                let default_caller = fields
                    .get("single_cell")
                    .and_then(|v| if let Json::Object(m) = v { m.get("root") } else { None })
                    .or_else(|| fields.get("entry_root"))
                    .and_then(|v| if let Json::String(s) = v { Some(s.clone()) } else { None });
                let Some(Json::Object(roots)) = fields.get_mut("roots") else {
                    return Err(bad());
                };
                let mut edges: Vec<(String, String, String)> = Vec::new();
                for (raw_slot, dir) in &options.mounts {
                    let (caller_root, slot) = match raw_slot.split_once(':') {
                        Some((c, s)) => (Some(c.to_owned()), s),
                        None => (default_caller.clone(), raw_slot.as_str()),
                    };
                    let Some(caller_id) = caller_root else {
                        return Err(bad());
                    };
                    if caller_id.is_empty() || !valid_mount_slot(slot) {
                        return Err(bad());
                    }
                    let Some(Json::Object(caller_obj)) = roots.get(&caller_id) else {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("unknown envelope caller root '{caller_id}'"),
                        ));
                    };
                    if let Some(Json::Object(existing)) = caller_obj.get("mounts")
                        && !matches!(existing.get(slot), None | Some(Json::Null))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("cannot override already-bound envelope slot '{caller_id}:{slot}'"),
                        ));
                    }
                    let resolved = files::resolve_grant(dir)?;
                    let ext_token = alloc_ext_token(RootKind::Mounted, resolved)?;
                    let mut target_id = slot.to_owned();
                    if roots.contains_key(&target_id)
                        || w.paths.contains_key(&target_id)
                        || target_id == ext_token
                    {
                        let mut n = 1u32;
                        loop {
                            let candidate = format!("mount_{slot}_{n}");
                            if !roots.contains_key(&candidate)
                                && !w.paths.contains_key(&candidate)
                                && candidate != ext_token
                            {
                                target_id = candidate;
                                break;
                            }
                            n += 1;
                        }
                    }
                    roots.insert(
                        target_id.clone(),
                        Json::Object(BTreeMap::from([("path".into(), Json::String(ext_token))])),
                    );
                    edges.push((caller_id, slot.to_owned(), target_id));
                    patched = true;
                }
                for (caller_id, slot, target_id) in edges {
                    let Some(Json::Object(caller_obj)) = roots.get_mut(&caller_id) else {
                        return Err(bad());
                    };
                    if matches!(caller_obj.get("mounts"), None | Some(Json::Null)) {
                        caller_obj.insert("mounts".into(), Json::Object(BTreeMap::new()));
                    }
                    if let Some(Json::Object(m)) = caller_obj.get_mut("mounts") {
                        m.insert(slot, Json::String(target_id));
                    }
                }
            }
            if !options.netlist_map.is_empty() {
                if matches!(fields.get("netlist_map"), None | Some(Json::Null)) {
                    fields.insert("netlist_map".into(), Json::Object(BTreeMap::new()));
                }
                let Some(Json::Object(map)) = fields.get_mut("netlist_map") else {
                    return Err(bad());
                };
                for (name, file_path) in &options.netlist_map {
                    if name.is_empty() {
                        return Err(bad());
                    }
                    if map.contains_key(name) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("cannot override already-bound envelope netlist '{name}'"),
                        ));
                    }
                    let dir = parent(file_path)?;
                    let leaf = file_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(bad)?
                        .to_owned();
                    let full = dir.join(&leaf);
                    if !files::inspect(&full)?.is_file() {
                        return Err(bad());
                    }
                    let ext_token = alloc_ext_token(RootKind::NetlistSearch, dir)?;
                    let mut entry = BTreeMap::from([
                        ("path".into(), Json::String(leaf)),
                        ("roots".into(), Json::Array(vec![Json::String(ext_token)])),
                    ]);
                    if let Some(meta) = options.netlist_constraints.get(name) {
                        if let Some(fmt) = &meta.format {
                            entry.insert("format".into(), Json::String(fmt.clone()));
                        }
                        if let Some(sec) = &meta.section {
                            entry.insert("section".into(), Json::String(sec.clone()));
                        }
                        if let Some(md5) = &meta.md5 {
                            entry.insert("md5".into(), Json::String(md5.clone()));
                        }
                    }
                    map.insert(name.clone(), Json::Object(entry));
                    patched = true;
                }
            }
        }

        let config_str = if patched {
            let mut out = String::with_capacity(w.config.len() + 256);
            wire::write(&json, &order, &mut out)?;
            out
        } else {
            w.config.clone()
        };

        let mut setup = Self::empty();
        setup.opts.allow_missing_netlists = options.allow_missing_netlists;
        setup.plan(&mut json, &DesignOptions::default(), Some(&paths))?;
        setup.document = Some(Document {
            digest: Hash::of(config_str.as_bytes()),
            json,
            validation: Blob::default(),
            base: PathBuf::new(),
            roots: Vec::new(),
        });
        setup.decode()?;
        Ok((setup, config_str, paths, external_grants))
    }

    // Reserve IDs in W15 resolution order. Preserve malformed rows for
    // deliver_config, especially the deferred step-6 netlist table.
    fn plan(
        &mut self,
        json: &mut Json,
        options: &DesignOptions,
        virtual_dirs: Option<&BTreeMap<String, VPath>>,
    ) -> io::Result<Vec<Root>> {
        let Json::Object(fields) = json else { return Ok(Vec::new()) };
        if let Some(name) = &options.entry_name {
            fields.insert("entry_name".into(), Json::String(name.clone()));
        }
        if let Some(l) = options.limits {
            let Json::Object(rows) = fields
                .entry("resource_limits".into())
                .or_insert_with(|| Json::Object(BTreeMap::new()))
            else {
                return Ok(Vec::new());
            };
            for (key, n) in [
                ("steps", l.steps),
                ("memory_bytes", l.memory_bytes),
                ("depth", u64::from(l.depth)),
                ("rational_bits", l.number_bits),
            ] {
                rows.insert(key.into(), Json::Number(n.to_string()));
            }
        }
        if !options.gds_search_paths.is_empty() {
            let Json::Array(rows) =
                fields.entry("gds_search_paths".into()).or_insert_with(|| Json::Array(Vec::new()))
            else {
                return Ok(Vec::new());
            };
            rows.clear();
            for dir in &options.gds_search_paths {
                rows.push(Json::String(dir.to_str().ok_or_else(bad)?.into()));
            }
        }
        if virtual_dirs.is_none() && !options.extra_gds_search_paths.is_empty() {
            if matches!(fields.get("gds_search_paths"), None | Some(Json::Null)) {
                fields.insert("gds_search_paths".into(), Json::Array(Vec::new()));
            }
            if let Some(Json::Array(rows)) = fields.get_mut("gds_search_paths") {
                for dir in &options.extra_gds_search_paths {
                    rows.push(Json::String(dir.to_str().ok_or_else(bad)?.into()));
                }
            }
        }
        if virtual_dirs.is_none() && !options.mounts.is_empty() {
            let default_caller = fields
                .get("single_cell")
                .and_then(|v| if let Json::Object(m) = v { m.get("root") } else { None })
                .or_else(|| fields.get("entry_root"))
                .and_then(|v| if let Json::String(s) = v { Some(s.clone()) } else { None });
            if let Some(Json::Object(roots)) = fields.get_mut("roots") {
                let mut edges: Vec<(String, String, String)> = Vec::new();
                for (raw_slot, dir) in &options.mounts {
                    let (caller_root, slot) = match raw_slot.split_once(':') {
                        Some((c, s)) => (Some(c.to_owned()), s),
                        None => (default_caller.clone(), raw_slot.as_str()),
                    };
                    let Some(caller_id) = caller_root else {
                        return Err(bad());
                    };
                    if caller_id.is_empty() || !valid_mount_slot(slot) {
                        return Err(bad());
                    }
                    let Some(Json::Object(caller_obj)) = roots.get(&caller_id) else {
                        return Err(bad());
                    };
                    if let Some(Json::Object(existing)) = caller_obj.get("mounts")
                        && !matches!(existing.get(slot), None | Some(Json::Null))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("cannot override manifest-bound slot '{caller_id}:{slot}'"),
                        ));
                    }
                    let resolved = files::resolve_grant(dir)?;
                    let dir_str = resolved.to_str().ok_or_else(bad)?.to_owned();
                    let mut target_id = slot.to_owned();
                    if roots.contains_key(&target_id) {
                        let mut n = 1u32;
                        loop {
                            let candidate = format!("mount_{slot}_{n}");
                            if !roots.contains_key(&candidate) {
                                target_id = candidate;
                                break;
                            }
                            n += 1;
                        }
                    }
                    roots.insert(
                        target_id.clone(),
                        Json::Object(BTreeMap::from([("path".into(), Json::String(dir_str))])),
                    );
                    edges.push((caller_id, slot.to_owned(), target_id));
                }
                for (caller_id, slot, target_id) in edges {
                    let Some(Json::Object(caller_obj)) = roots.get_mut(&caller_id) else {
                        return Err(bad());
                    };
                    if matches!(caller_obj.get("mounts"), None | Some(Json::Null)) {
                        caller_obj.insert("mounts".into(), Json::Object(BTreeMap::new()));
                    }
                    if let Some(Json::Object(m)) = caller_obj.get_mut("mounts") {
                        m.insert(slot, Json::String(target_id));
                    }
                }
            }
        }
        if virtual_dirs.is_none() && !options.netlist_map.is_empty() {
            if matches!(fields.get("netlist_map"), None | Some(Json::Null)) {
                fields.insert("netlist_map".into(), Json::Object(BTreeMap::new()));
            }
            if let Some(Json::Object(map)) = fields.get_mut("netlist_map") {
                for (name, file_path) in &options.netlist_map {
                    if name.is_empty() {
                        return Err(bad());
                    }
                    if map.contains_key(name) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("cannot override manifest-bound netlist '{name}'"),
                        ));
                    }
                    let dir = parent(file_path)?;
                    let leaf = file_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(bad)?
                        .to_owned();
                    let full = dir.join(&leaf);
                    files::inspect(&full)?;
                    let dir_str = dir.to_str().ok_or_else(bad)?.to_owned();
                    let mut entry = BTreeMap::from([
                        ("path".into(), Json::String(leaf)),
                        ("roots".into(), Json::Array(vec![Json::String(dir_str)])),
                    ]);
                    if let Some(meta) = options.netlist_constraints.get(name) {
                        if let Some(fmt) = &meta.format {
                            entry.insert("format".into(), Json::String(fmt.clone()));
                        }
                        if let Some(sec) = &meta.section {
                            entry.insert("section".into(), Json::String(sec.clone()));
                        }
                        if let Some(md5) = &meta.md5 {
                            entry.insert("md5".into(), Json::String(md5.clone()));
                        }
                    }
                    map.insert(name.clone(), Json::Object(entry));
                }
            }
        }
        let mut planned = Vec::new();
        let mut reserve = |kind, value: &mut Json| {
            let Json::String(name) = value else { return None };
            if let Some(paths) = virtual_dirs {
                return paths.get(name).cloned();
            }
            // Unique tokens preserve aliases and keep native grant paths out
            // of reports. Leave empty strings for the schema to diagnose.
            if name.is_empty() {
                return None;
            }
            let id = RootId(u32::try_from(planned.len()).ok()?);
            let original = std::mem::replace(name, format!("grant_{}", id.0));
            planned.push(Root::new(id, kind, original));
            Some(VPath::root_dir(id))
        };
        if let Some(Json::Object(roots)) = fields.get_mut("roots") {
            for (id, row) in roots {
                if let Json::Object(m) = row
                    && let Some(path) =
                        m.get_mut("path").and_then(|p| reserve(RootKind::Mounted, p))
                {
                    self.cfg.roots.insert(id.clone(), laylark_eval::MountedRoot::new(path));
                }
            }
        }
        if let Some(Json::Array(paths)) = fields.get_mut("gds_search_paths") {
            self.opts.gds_search_paths =
                paths.iter_mut().filter_map(|p| reserve(RootKind::GdsSearch, p)).collect();
        }
        if let Some(Json::Object(map)) = fields.get_mut("netlist_map") {
            for (name, row) in map {
                if let Json::Object(m) = row
                    && let Some(Json::Array(paths)) = m.get_mut("roots")
                {
                    let paths = paths
                        .iter_mut()
                        .filter_map(|p| reserve(RootKind::NetlistSearch, p))
                        .collect();
                    self.cfg.netlist_map.entry(name.clone()).or_default().roots = Some(paths);
                }
            }
        }
        Ok(planned)
    }
}
