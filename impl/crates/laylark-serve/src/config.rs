//! Native grants stay here. Only root IDs and relative files reach W15.
use crate::{OfflineChecker, check::Policy, files};
use laylark_eval::{Config, GenerateOptions};
use laylark_host::{Blob, Root, RootId, RootKind, VPath};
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

/// Explicit native options, applied again on each reload. The workspace
/// directory is for loose files only. E.5 owns its own root table.
#[derive(Clone, Default)]
pub struct DesignOptions {
    pub workspace_root: Option<PathBuf>,
    /// A nonempty CLI list replaces the E.5 ordered search paths.
    pub gds_search_paths: Vec<PathBuf>,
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
    ) -> io::Result<laylark_eval::LightRecording> {
        let failure = std::cell::Cell::new(None);
        let mut sink = io::sink();
        let delivery_opts = laylark_eval::DeliveryOptions {
            cache: true,
            artifacts: laylark_eval::ArtifactMask::GDS_ONLY,
            skip_placements: true,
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
                setup.cfg.entry_root = "workspace".into();
                setup.cfg.entry_file = rel;
                setup.cfg.entry_name = options.entry_name.clone();
                setup.cfg.limits = options.limits.unwrap_or_default();
                for path in &options.gds_search_paths {
                    let grant = setup.grant(RootKind::GdsSearch, path.clone())?;
                    setup.opts.gds_search_paths.push(grant);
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

    pub(crate) fn workspace(w: &crate::envelope::Workspace) -> io::Result<Self> {
        let mut json = fields(w.config.as_bytes()).ok_or_else(bad)?;
        let mut setup = Self::empty();
        setup.plan(&mut json, &DesignOptions::default(), Some(&w.paths))?;
        setup.document = Some(Document {
            digest: Hash::of(w.config.as_bytes()),
            json,
            validation: Blob::default(),
            base: PathBuf::new(),
            roots: Vec::new(),
        });
        setup.decode()?;
        Ok(setup)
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
