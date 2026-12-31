//! Bind one complete assembly, then replay only from the frozen I-01 host.
use crate::{
    check::Policy,
    config::{EntrySource, Setup},
};
use laylark_eval::{ArtifactMask, Config, DeliveryOptions, GenerateOptions, LightRecording};
use laylark_evidence::{CheckEvidence, EvalReport, StructureManifest};
use laylark_host::{Blob, Entry, Host, HostError, HostErrorKind, RootId, VPath};
use laylark_host_fs::FsHost;
use laylark_record::{Hash, sidecar::Json};
use laylark_view::session::SourceFile;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

const CAP: u64 = 256 << 20;
mod capture;
mod modules;
pub(crate) use capture::Capture;
use capture::{Frozen, HybridCapture, HybridFrozen};

#[derive(Debug)]
pub struct EvaluationFailure(pub laylark_eval::EvalError, pub(crate) Option<String>);
impl EvaluationFailure {
    /// Pre-rendered diagnostic JSON bound to the evaluation's logical mount roots.
    pub fn diagnostic_json(&self) -> Option<&str> {
        self.1.as_deref()
    }
}
impl std::fmt::Display for EvaluationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            laylark_eval::EvalError::Diagnostic(d) => write!(f, "evaluation failed ({})", d.code),
            _ => f.write_str("evaluation failed"),
        }
    }
}
impl std::error::Error for EvaluationFailure {}
pub(crate) fn evaluation(e: laylark_eval::EvalError, cfg: &Config) -> io::Error {
    let diagnostic = e.diagnostic_json(cfg);
    io::Error::other(EvaluationFailure(e, diagnostic))
}
fn invalid(p: &VPath) -> HostError {
    HostError::new(HostErrorKind::Io, p, "viewer input limit or changed file")
}
fn disk(fs: &FsHost, p: &VPath, cap: u64) -> Result<Blob, HostError> {
    let Some(Entry::File { len }) = fs.stat(p)? else { return Err(invalid(p)) };
    if len > cap {
        return Err(invalid(p));
    }
    let data = fs.read_range(p, 0, len.saturating_add(1))?.ok_or_else(|| invalid(p))?;
    if data.len() as u64 != len {
        return Err(invalid(p));
    }
    Ok(data)
}

fn is_host_absolute(value: &str) -> bool {
    let value = value.trim_start();
    value.starts_with(['/', '\\'])
        || matches!(value.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

/// Lightweight metadata extracted directly from `LightRecording::meta` and the binary
/// `Sidecar::header` so open, reload, `/file`, `/load`, `/check`, and `PreparedData::new`
/// construct and parse 0 bytes of E.2/E.3/E.4 JSON documents.
#[derive(Clone, Debug)]
pub(crate) struct SnapshotMeta {
    pub(crate) sources: Vec<(String, String)>,
    pub(crate) gen_ids: Vec<u64>,
    pub(crate) logical_roots: Option<Vec<String>>,
    pub(crate) entry_target: Option<String>,
    pub(crate) has_connectivity: bool,
    pub(crate) gds_md5: [u8; 16],
    pub(crate) complete_evidence: bool,
    pub(crate) effective_dbu_um: Option<Json>,
    pub(crate) effective_grid_um: Option<Json>,
    pub(crate) bound_tech_impl: Option<Json>,
    pub(crate) source_inputs: Option<Json>,
    pub(crate) missing_netlists: Vec<laylark_eval::MissingNetlist>,
}

fn evidence_value_to_json(value: &laylark_evidence::Value) -> Json {
    use laylark_evidence::Value;
    match value {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Integer(n) => Json::Number(n.clone()),
        Value::String(s) => Json::String(s.clone()),
        Value::Array(items) => Json::Array(items.iter().map(evidence_value_to_json).collect()),
        Value::Object(map) => {
            Json::Object(map.iter().map(|(k, v)| (k.clone(), evidence_value_to_json(v))).collect())
        }
    }
}

impl SnapshotMeta {
    pub(crate) fn from_light(recording: &LightRecording) -> Self {
        let meta = &recording.meta;
        Self {
            sources: meta.sources.clone(),
            gen_ids: meta.gen_ids.clone(),
            logical_roots: Some(meta.logical_roots.clone()),
            entry_target: meta.entry_target.clone(),
            has_connectivity: meta.has_connectivity,
            gds_md5: recording.generated.gds_md5,
            complete_evidence: false,
            effective_dbu_um: None,
            effective_grid_um: None,
            bound_tech_impl: None,
            source_inputs: None,
            missing_netlists: meta.missing_netlists.clone(),
        }
    }

    pub(crate) fn missing_netlists_json(&self) -> Json {
        Json::Array(
            self.missing_netlists
                .iter()
                .map(|m| {
                    Json::Object(BTreeMap::from([
                        ("name".into(), Json::String(m.name.clone())),
                        ("declared_path".into(), Json::String(m.declared_path.clone())),
                    ]))
                })
                .collect(),
        )
    }

    pub(crate) fn load_meta_json(&self) -> Json {
        let mut fields = BTreeMap::new();
        if let Some(roots) = &self.logical_roots {
            fields.insert(
                "logical_roots".into(),
                Json::Array(roots.iter().map(|id| Json::String(id.clone())).collect()),
            );
        }
        if let Some(dbu) = &self.effective_dbu_um {
            fields.insert("effective_dbu_um".into(), dbu.clone());
        }
        if let Some(grid) = &self.effective_grid_um {
            fields.insert("effective_grid_um".into(), grid.clone());
        }
        if let Some(tech) = &self.bound_tech_impl {
            fields.insert("bound_tech_impl".into(), tech.clone());
        }
        if let Some(inputs) = &self.source_inputs {
            fields.insert("source_inputs".into(), inputs.clone());
        }
        fields.insert("has_connectivity".into(), Json::Bool(self.has_connectivity));
        if !self.missing_netlists.is_empty() {
            fields.insert("missing_netlists".into(), self.missing_netlists_json());
        }
        Json::Object(fields)
    }
}

/// Frozen E.5 document retained strictly for on-demand artifact materialization
/// against the already-frozen snapshot host (performs zero live filesystem I/O).
enum FrozenConfig {
    Validation { bytes: Blob, root_count: usize },
    Envelope { bytes: Blob, paths: BTreeMap<String, VPath> },
}

pub(crate) struct CachedArtifacts {
    pub(crate) manifest: StructureManifest,
    pub(crate) evidence: CheckEvidence,
    pub(crate) report: EvalReport,
}

impl CachedArtifacts {
    fn as_ref(&self) -> ArtifactsRef<'_> {
        ArtifactsRef { manifest: &self.manifest, evidence: &self.evidence, report: &self.report }
    }
}

pub(crate) struct ArtifactsRef<'a> {
    pub(crate) manifest: &'a StructureManifest,
    pub(crate) evidence: &'a CheckEvidence,
    pub(crate) report: &'a EvalReport,
}

pub(crate) struct Snapshot {
    host: Frozen,
    envelope: Option<HybridFrozen>,
    pub(crate) cfg: Config,
    pub(crate) policy: Policy,
    pub(crate) entry_path: Option<VPath>,
    sources: Vec<VPath>,
    source_names: BTreeSet<PathBuf>,
    config_digest: Option<Hash>,
    frozen_config: Option<FrozenConfig>,
    pub(crate) opts: GenerateOptions,
    pub(crate) spill: laylark_eval::SpillConfig,
    pub(crate) recording: Arc<LightRecording>,
    artifacts: OnceLock<CachedArtifacts>,
    artifacts_init: Mutex<()>,
    pub(crate) meta: SnapshotMeta,
    pub(crate) digest: Hash,
    pub(crate) saved: Hash,
    // Keep the caller's .lyk spelling across reloads even on case-folding volumes.
    pub(crate) logical_entry: Option<EntrySource>,
    entry: Option<PathBuf>,
    roots: Vec<PathBuf>,
    fs: FsHost,
    watched: BTreeMap<VPath, Hash>,
}
fn io_error(_: HostError) -> io::Error {
    io::Error::other("cannot read viewer input")
}

fn native(roots: &[PathBuf], path: &VPath) -> PathBuf {
    path.segments().fold(roots[path.root().0 as usize].clone(), |dir, s| dir.join(s))
}

fn source_path(cfg: &Config, row: SourceFile<'_>) -> laylark_view::Result<VPath> {
    use laylark_view::Error;
    let root = cfg.roots.get(row.root).ok_or(Error::Protocol("unknown source root"))?;
    root.host_root.join(row.file).map_err(|_| Error::Protocol("invalid source file"))
}

impl Snapshot {
    /// Populate compact display metadata from the binary `Sidecar::header`, `RecordingMeta`,
    /// and `Config` without constructing or parsing E.2/E.3/E.4 JSON documents.
    pub(crate) fn populate_header_meta(
        &mut self,
        header: &laylark_record::sidecar::Header,
    ) -> io::Result<()> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        // For in-process `LightRecording` (`ArtifactMask::GDS_ONLY`), evaluation has already
        // completed cleanly without error or resource abort (`status == "success"`), while
        // `/check` still enforces full `gds_md5` and `check_evidence_md5` verification (409 on
        // drift) via `artifacts()` before running the offline checker.
        self.meta.complete_evidence =
            if let (Some(ev), Some(rep)) = (&self.recording.evidence, &self.recording.report) {
                let mut digest = String::new();
                ev.md5().map_err(|_| bad())?.write_hex(&mut digest).map_err(|_| bad())?;
                rep.fields()
                    .get("outputs")
                    .and_then(|v| v.get("check_evidence_md5"))
                    .and_then(|v| v.as_str())
                    == Some(digest.as_str())
            } else {
                matches!(
                    header.evaluation.as_ref(),
                    Some(Json::Object(m))
                        if m.get("status") == Some(&Json::String("success".into()))
                )
            };
        self.meta.effective_dbu_um = header
            .dbu_um
            .as_ref()
            .map(|n| evidence_value_to_json(&laylark_evidence::Value::from(n)));
        self.meta.effective_grid_um =
            header.grid.as_ref().map(|n| evidence_value_to_json(&laylark_evidence::Value::from(n)));
        self.meta.bound_tech_impl = header.technology.clone();

        let md5_by_path: BTreeMap<&str, [u8; 16]> =
            header.sources.iter().flatten().map(|row| (row.path.as_str(), row.md5)).collect();
        let roots_json = Json::Array(
            self.cfg
                .roots
                .iter()
                .map(|(id, root)| {
                    let label = root.label.as_deref().filter(|s| !is_host_absolute(s));
                    let mut row = BTreeMap::from([
                        ("id".into(), Json::String(id.clone())),
                        ("label".into(), label.map_or(Json::Null, |s| Json::String(s.to_owned()))),
                        (
                            "mounts".into(),
                            Json::Object(
                                root.mounts
                                    .iter()
                                    .map(|(s, t)| (s.clone(), Json::String(t.clone())))
                                    .collect(),
                            ),
                        ),
                        (
                            "gds_names".into(),
                            Json::Array(
                                root.gds_names
                                    .iter()
                                    .map(|g| {
                                        Json::Object(BTreeMap::from([
                                            ("pattern".into(), Json::String(g.pattern.clone())),
                                            ("template".into(), Json::String(g.template.clone())),
                                        ]))
                                    })
                                    .collect(),
                            ),
                        ),
                    ]);
                    if root.kind != laylark_eval::MountKind::Module {
                        row.insert("kind".into(), Json::String(root.kind.as_str().into()));
                    }
                    if root.maturity != laylark_eval::MountMaturity::Release {
                        row.insert("maturity".into(), Json::String(root.maturity.as_str().into()));
                    }
                    Json::Object(row)
                })
                .collect(),
        );
        let sources_json = Json::Array(
            self.meta
                .sources
                .iter()
                .enumerate()
                .map(|(idx, (root, file))| {
                    let md5_hex =
                        self.recording.meta.source_md5s.get(idx).cloned().or_else(|| {
                            let logical = format!("{root}/{file}");
                            md5_by_path
                                .get(logical.as_str())
                                .copied()
                                .or_else(|| {
                                    self.sources.get(idx).and_then(|p| {
                                        md5_by_path.get(p.rel()).copied().or_else(|| {
                                            self.host().canonical(p).ok().flatten().and_then(
                                                |real| md5_by_path.get(real.rel()).copied(),
                                            )
                                        })
                                    })
                                })
                                .map(|bytes| bytes.map(|b| format!("{b:02x}")).concat())
                        });
                    let mut row = BTreeMap::from([
                        ("root".into(), Json::String(root.clone())),
                        ("file".into(), Json::String(file.clone())),
                        ("lang_version".into(), Json::String("0.2".into())),
                    ]);
                    if let Some(hex) = md5_hex {
                        row.insert("md5".into(), Json::String(hex));
                    }
                    Json::Object(row)
                })
                .collect(),
        );
        let external_gds_json = Json::Array(
            self.recording.meta.external_gds.iter().map(evidence_value_to_json).collect(),
        );
        let netlists_json =
            Json::Array(self.recording.meta.netlists.iter().map(evidence_value_to_json).collect());
        self.meta.source_inputs = Some(Json::Object(BTreeMap::from([
            ("roots".into(), roots_json),
            ("sources".into(), sources_json),
            ("external_gds".into(), external_gds_json),
            ("netlists".into(), netlists_json),
        ])));
        Ok(())
    }

    /// Lazily materialize and cache `StructureManifest`, `CheckEvidence`, and `EvalReport`
    /// once per `Snapshot` against the frozen host, rejecting any GDS digest/length drift with 409.
    pub(crate) fn artifacts(&self) -> Result<ArtifactsRef<'_>, u16> {
        if let (Some(manifest), Some(evidence), Some(report)) = (
            self.recording.manifest.as_ref(),
            self.recording.evidence.as_ref(),
            self.recording.report.as_ref(),
        ) {
            return Ok(ArtifactsRef { manifest, evidence, report });
        }
        if let Some(cached) = self.artifacts.get() {
            return Ok(cached.as_ref());
        }
        let _guard = self.artifacts_init.lock().map_err(|_| 503u16)?;
        if let Some(cached) = self.artifacts.get() {
            return Ok(cached.as_ref());
        }
        let built = self.materialize_artifacts()?;
        let _ = self.artifacts.set(built);
        self.artifacts.get().map(CachedArtifacts::as_ref).ok_or(503u16)
    }

    fn materialize_artifacts(&self) -> Result<CachedArtifacts, u16> {
        let host = self.host();
        let (generated, manifest, evidence, report) = match &self.frozen_config {
            Some(FrozenConfig::Validation { bytes, root_count }) => {
                let mut sink = io::sink();
                let delivery_opts = DeliveryOptions {
                    cache: true,
                    artifacts: ArtifactMask::ALL,
                    skip_placements: true,
                    allow_missing_netlists: self.opts.allow_missing_netlists,
                };
                let delivery = laylark_eval::deliver_config_spilled_to_with_options(
                    host,
                    bytes,
                    &|name| {
                        let index = name.strip_prefix("grant_")?.parse::<usize>().ok()?;
                        if index >= *root_count {
                            return None;
                        }
                        let id = RootId(u32::try_from(index).ok()?);
                        host.roots().iter().any(|r| r.id == id).then(|| VPath::root_dir(id))
                    },
                    self.spill.clone(),
                    delivery_opts,
                    Some(&mut sink),
                )
                .map_err(|_| 503u16)?;
                let generated = delivery.outcome.map_err(|_| 503u16)?;
                (generated, delivery.manifest, delivery.evidence, delivery.report)
            }
            Some(FrozenConfig::Envelope { bytes, paths }) => {
                let mut sink = io::sink();
                let delivery_opts = DeliveryOptions {
                    cache: true,
                    artifacts: ArtifactMask::ALL,
                    skip_placements: true,
                    allow_missing_netlists: self.opts.allow_missing_netlists,
                };
                let delivery = laylark_eval::deliver_config_spilled_to_with_options(
                    host,
                    bytes,
                    &|name| paths.get(name).cloned(),
                    self.spill.clone(),
                    delivery_opts,
                    Some(&mut sink),
                )
                .map_err(|_| 503u16)?;
                let generated = delivery.outcome.map_err(|_| 503u16)?;
                (generated, delivery.manifest, delivery.evidence, delivery.report)
            }
            None => {
                let mut sink = io::sink();
                let delivery_opts = DeliveryOptions {
                    cache: self.opts.cache,
                    artifacts: ArtifactMask::ALL,
                    skip_placements: true,
                    allow_missing_netlists: self.opts.allow_missing_netlists,
                };
                let delivery = laylark_eval::deliver_spilled_to_with_options(
                    host,
                    &self.cfg,
                    &self.opts,
                    self.spill.clone(),
                    delivery_opts,
                    &mut sink,
                )
                .map_err(|_| 503u16)?;
                let generated = delivery.outcome.map_err(|_| 503u16)?;
                (generated, delivery.manifest, delivery.evidence, delivery.report)
            }
        };
        let expected = &self.recording.generated;
        if generated.gds_md5 != expected.gds_md5 || generated.gds_length != expected.gds_length {
            return Err(409);
        }
        let (Some(manifest), Some(evidence), Some(report)) = (manifest, evidence, report) else {
            return Err(503);
        };
        let mut ev_md5 = String::new();
        evidence.md5().map_err(|_| 503u16)?.write_hex(&mut ev_md5).map_err(|_| 503u16)?;
        if report
            .fields()
            .get("outputs")
            .and_then(|v| v.get("check_evidence_md5"))
            .and_then(|v| v.as_str())
            != Some(ev_md5.as_str())
        {
            return Err(409);
        }
        Ok(CachedArtifacts { manifest, evidence, report })
    }

    pub(crate) fn gds_bytes(&self) -> std::result::Result<std::borrow::Cow<'_, [u8]>, u16> {
        let g = &self.recording.generated;
        if !g.gds.is_empty() || g.gds_length == 0 {
            return Ok(std::borrow::Cow::Borrowed(&g.gds));
        }
        let mut out = Vec::new();
        let cap = usize::try_from(g.gds_length).map_err(|_| 503u16)?;
        out.try_reserve_exact(cap).map_err(|_| 503u16)?;
        let regenerated = laylark_eval::generate_spilled_to(
            self.host(),
            &self.cfg,
            &self.opts,
            self.spill.clone(),
            &mut out,
        )
        .map_err(|_| 503u16)?;
        if regenerated.gds_md5 != g.gds_md5
            || regenerated.gds_length != g.gds_length
            || out.len() as u64 != g.gds_length
        {
            return Err(409);
        }
        Ok(std::borrow::Cow::Owned(out))
    }
    pub(crate) fn workspace_root(&self) -> Option<PathBuf> {
        let root = &self.cfg.roots.get(&self.cfg.entry_root)?.host_root;
        (!self.readonly()).then(|| native(&self.roots, root))
    }
    pub(crate) fn resource(&self, path: &VPath) -> io::Result<Vec<u8>> {
        let root = self
            .cfg
            .roots
            .values()
            .find(|r| path.starts_with(&r.host_root))
            .ok_or(io::ErrorKind::PermissionDenied)?;
        if let Some(env) = &self.envelope {
            if path.root().0 < env.sealed_count() {
                let host: &dyn Host = env.sealed();
                let real = host.canonical(path).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
                if !real.starts_with(&root.host_root) || real.touches_git() {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                return Ok(
                    host.read(&real).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?.to_vec()
                );
            }
            let shifted_root = path
                .root()
                .0
                .checked_sub(env.sealed_count())
                .ok_or(io::ErrorKind::PermissionDenied)?;
            let local_path =
                VPath::new(RootId(shifted_root), path.rel()).map_err(|_| io::ErrorKind::InvalidInput)?;
            let local_root = VPath::new(
                RootId(
                    root.host_root
                        .root()
                        .0
                        .checked_sub(env.sealed_count())
                        .ok_or(io::ErrorKind::PermissionDenied)?,
                ),
                root.host_root.rel(),
            )
            .map_err(|_| io::ErrorKind::InvalidInput)?;
            let real =
                self.fs.canonical(&local_path).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
            if !real.starts_with(&local_root) || real.touches_git() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(
                self.fs.read(&real).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?.to_vec()
            );
        }
        let host: &dyn Host = &self.fs;
        let real = host.canonical(path).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
        if !real.starts_with(&root.host_root) || real.touches_git() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(host.read(&real).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?.to_vec())
    }
    pub(crate) fn readonly(&self) -> bool {
        self.envelope.is_some()
    }
    pub(crate) fn host(&self) -> &dyn Host {
        if let Some(h) = &self.envelope { h } else { &self.host }
    }
    fn source_paths_from_meta(
        meta_sources: &[(String, String)],
        cfg: &Config,
    ) -> io::Result<Vec<VPath>> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let mut sources = Vec::with_capacity(meta_sources.len());
        for (root, file) in meta_sources {
            let logical = SourceFile::new(root, file).map_err(|_| bad())?;
            sources.push(source_path(cfg, logical).map_err(|_| bad())?);
        }
        Ok(sources)
    }
    pub(crate) fn workspace_cancellable(
        w: crate::envelope::Workspace,
        options: &crate::DesignOptions,
        assets: Option<&Path>,
        spill: laylark_eval::SpillConfig,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> io::Result<Self> {
        let cancelled = || {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"))
            } else {
                Ok(())
            }
        };
        cancelled()?;
        let (Setup { cfg, opts, policy, .. }, config_str, paths, external_grants) =
            Setup::workspace_patched(&w, options, assets)?;
        cancelled()?;
        let mut sink = io::sink();
        let delivery_opts = DeliveryOptions {
            cache: true,
            artifacts: ArtifactMask::GDS_ONLY,
            skip_placements: true,
            allow_missing_netlists: options.allow_missing_netlists,
        };
        let (recording, envelope_host, fs, ext_roots) = if external_grants.is_empty() {
            let rec = laylark_eval::record_config_spilled_light(
                &w.host,
                config_str.as_bytes(),
                &|s| paths.get(s).cloned(),
                spill.clone(),
                delivery_opts,
                Some(&mut sink),
            )
            .map_err(|e| evaluation(e, &cfg))?;
            (rec, HybridFrozen::sealed_only(w.host), FsHost::new(), Vec::new())
        } else {
            let mut ext_fs = FsHost::new();
            let mut ext_dirs = Vec::with_capacity(external_grants.len());
            for (kind, dir) in external_grants {
                ext_fs.add_root(kind, &dir).map_err(io_error)?;
                ext_dirs.push(dir);
            }
            let hybrid = HybridCapture::new(w.host, ext_fs, ext_dirs)?;
            let rec = laylark_eval::record_config_spilled_light(
                &hybrid,
                config_str.as_bytes(),
                &|s| paths.get(s).cloned(),
                spill.clone(),
                delivery_opts,
                Some(&mut sink),
            )
            .map_err(|e| evaluation(e, &cfg))?;
            let (frozen_env, fs, roots) = hybrid.finish()?;
            (rec, frozen_env, fs, roots)
        };
        cancelled()?;
        let entry_path = cfg.entry_path();
        let digest = if let Some(p) = &entry_path {
            Hash::of(&envelope_host.read(p).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?)
        } else {
            Hash::of(config_str.as_bytes())
        };
        let meta = SnapshotMeta::from_light(&recording);
        let sources = Self::source_paths_from_meta(&meta.sources, &cfg)?;
        let frozen_config = Some(FrozenConfig::Envelope {
            bytes: Blob::from(config_str.into_bytes()),
            paths,
        });
        Ok(Self {
            host: Frozen::default(),
            envelope: Some(envelope_host),
            cfg,
            opts,
            spill,
            policy,
            recording: recording.into(),
            artifacts: OnceLock::new(),
            artifacts_init: Mutex::new(()),
            meta,
            entry_path,
            digest,
            saved: digest,
            sources,
            source_names: Default::default(),
            config_digest: None,
            frozen_config,
            logical_entry: None,
            entry: None,
            roots: ext_roots,
            fs,
            watched: Default::default(),
        })
    }

    pub(crate) fn open(
        mut logical_entry: EntrySource,
        options: &mut crate::DesignOptions,
        assets: Option<&Path>,
    ) -> io::Result<Self> {
        let mut setup = Setup::new(&mut logical_entry, options, assets)?;
        let spill = options.spill.clone().unwrap_or_else(laylark_eval::SpillConfig::from_env);
        options.spill = Some(spill.clone());
        let fs = std::mem::take(&mut setup.fs);
        let roots = std::mem::take(&mut setup.roots);
        let planned = setup.document.as_ref().map_or(&[][..], |doc| doc.roots.as_slice());
        let capture = Capture::new(fs, roots, planned);
        let recording = if let Some(doc) = setup.document.as_ref() {
            let rec = doc.record_light(
                &capture,
                assets,
                &setup.cfg,
                &spill,
                setup.opts.allow_missing_netlists,
            )?;
            setup.decode()?;
            rec
        } else {
            setup.decode()?;
            let mut sink = io::sink();
            let delivery_opts = DeliveryOptions {
                cache: setup.opts.cache,
                artifacts: ArtifactMask::GDS_ONLY,
                skip_placements: true,
                allow_missing_netlists: setup.opts.allow_missing_netlists,
            };
            laylark_eval::record_spilled_light(
                &capture,
                &setup.cfg,
                &setup.opts,
                spill.clone(),
                delivery_opts,
                Some(&mut sink),
            )
            .map_err(|e| evaluation(e, &setup.cfg))?
        };
        let Setup { cfg, opts, policy, document, .. } = setup;
        let entry_path = cfg.entry_path();
        let (entry, digest) = if let Some(p) = &entry_path {
            let real = capture.canonical(p).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
            let bytes = capture.read(p).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
            (Some(real), Hash::of(&bytes))
        } else {
            // Route 1 has no editable entry. Bind its status to the config.
            (None, document.as_ref().ok_or(io::ErrorKind::InvalidData)?.digest)
        };
        let meta = SnapshotMeta::from_light(&recording);
        let sources = Self::source_paths_from_meta(&meta.sources, &cfg)?;
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let (host, fs, roots) = capture.finish()?;
        let entry = entry.map(|path| native(&roots, &path));
        // Keep both spellings from the successful revision. After a deletion
        // neither canonicalization nor a file-ID query can recover the leaf.
        let mut source_names = BTreeSet::new();
        for p in &sources {
            let real = host.canonical(p).map_err(io_error)?.ok_or_else(bad)?;
            source_names.insert(native(&roots, p));
            source_names.insert(native(&roots, &real));
        }
        let watched = host.files.iter().map(|(p, b)| (p.clone(), Hash::of(b))).collect();
        let (config_digest, frozen_config) = match document {
            Some(d) => (
                Some(d.digest),
                Some(FrozenConfig::Validation { bytes: d.validation, root_count: d.roots.len() }),
            ),
            None => (None, None),
        };
        Ok(Self {
            host,
            cfg,
            opts,
            spill,
            policy,
            recording: recording.into(),
            artifacts: OnceLock::new(),
            artifacts_init: Mutex::new(()),
            meta,
            digest,
            entry_path,
            sources,
            source_names,
            config_digest,
            frozen_config,
            logical_entry: Some(logical_entry),
            envelope: None,
            roots,
            entry,
            fs,
            saved: digest,
            watched,
        })
    }

    pub(crate) fn affects(&self, rows: &[SourceFile<'_>]) -> laylark_view::Result<bool> {
        if self.readonly() {
            return Ok(false);
        }
        // Resolve every root before matching. A late invalid row rejects
        // the entire batch even if an earlier row was a hit.
        let denied = |_| laylark_view::Error::Protocol("invalid source lookup");
        let mut hit = false;
        let mut live = BTreeSet::new();
        for row in rows {
            let p = source_path(&self.cfg, *row)?;
            let real = self.fs.canonical(&p).map_err(denied)?;
            hit |= self.source_names.contains(&native(&self.roots, &p));
            if let Some(real) = real {
                hit |= self.source_names.contains(&native(&self.roots, &real));
                live.insert(p);
            } else if let Some(dir) = p.parent()
                && let Some(parent) = self.fs.canonical(&dir).map_err(denied)?
                && let Some(leaf) = p.file_name()
            {
                // A live junction can still identify a removed child.
                hit |= self.source_names.contains(&native(&self.roots, &parent).join(leaf));
            }
        }
        if hit {
            return Ok(true);
        }
        for p in live {
            for watched in &self.sources {
                if self.fs.same_file(&p, watched).map_err(denied)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn config_changed(&self) -> bool {
        matches!((&self.logical_entry,self.config_digest), (Some(EntrySource::Config(file)),Some(digest))
            if crate::config::changed(file,digest))
    }

    pub(crate) fn changed(&self) -> bool {
        self.config_changed()
            || self.roots.iter().any(|p| crate::files::root(p).is_err())
            || self.host.relisted(&self.fs, &self.roots)
            || self
                .watched
                .iter()
                .any(|(p, h)| disk(&self.fs, p, CAP).ok().is_none_or(|b| Hash::of(&b) != *h))
    }
    fn editable_entry(&self) -> bool {
        let (Some(entry), Some(p)) = (&self.entry, &self.entry_path) else { return false };
        self.opts.single_cell.is_none()
            && fs::symlink_metadata(entry).is_ok_and(|m| m.is_file() && !m.permissions().readonly())
            && !self
                .roots
                .iter()
                .enumerate()
                .any(|(i, root)| i != p.root().0 as usize && entry.starts_with(root))
    }

    fn verify(&self, expected: Hash) -> io::Result<()> {
        let entry = self.entry.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        let parent = entry.parent().ok_or(io::ErrorKind::InvalidInput)?;
        crate::files::root(parent)?;
        let p = self.entry_path.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        if !self.editable_entry()
            || self.config_changed()
            || self.fs.canonical(p).map_err(io_error)?
                != self.host.canonical(p).map_err(io_error)?
            || !matches!(self.fs.stat(p), Ok(Some(Entry::File { .. })))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if expected != self.saved
            || Hash::of(&disk(&self.fs, p, CAP).map_err(io_error)?) != expected
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }
    pub(crate) fn save(&mut self, expected: Hash, bytes: &[u8]) -> io::Result<()> {
        self.verify(expected)?;
        let entry = self.entry.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        let temp = entry.with_file_name(format!(".laylark-save-{}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.create_new(true).write(true).open(&temp)?;
        let result = (|| {
            f.write_all(bytes)?;
            f.flush()?;
            let perms = fs::symlink_metadata(entry)?.permissions();
            if perms.readonly() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            f.set_permissions(perms)?;
            drop(f);
            self.verify(expected)?;
            fs::rename(&temp, entry)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        self.saved = Hash::of(bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("laylark-serve-snap-{label}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SAMPLE_LYK: &str = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (4, 4)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(leaf())
"#;

    #[test]
    fn light_open_constructs_zero_json_caches_lazy_artifacts_and_rejects_drift_with_409() {
        let dir = TempDir::new("lazy-artifacts");
        fs::create_dir_all(dir.0.join("app")).unwrap();
        let lyk_path = dir.0.join("app/main.lyk");
        fs::write(&lyk_path, SAMPLE_LYK).unwrap();
        let cfg_path = dir.0.join("eval-config.json");
        fs::write(
            &cfg_path,
            r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "app": { "path": "app" } },
  "entry_root": "app",
  "entry_file": "main.lyk",
  "entry_name": "main"
}"#,
        )
        .unwrap();

        for source in [EntrySource::File(lyk_path), EntrySource::Config(cfg_path)] {
            let mut opts = crate::DesignOptions::default();
            let mut snap = Snapshot::open(source, &mut opts, None).unwrap();

            // 1. Single-pass open constructs 0 bytes of E.2/E.3/E.4 JSON and leaves cache empty.
            assert!(snap.recording.manifest.is_none());
            assert!(snap.recording.evidence.is_none());
            assert!(snap.recording.report.is_none());
            assert!(snap.artifacts.get().is_none());

            // 2. replay_light succeeds without materializing heavy JSON artifacts.
            laylark_eval::replay_light(snap.host(), &snap.cfg, &snap.opts, &snap.recording)
                .unwrap();
            assert!(snap.artifacts.get().is_none());

            // 3. Mismatched gds_md5 / gds_length rejects lazy materialization with 409 and
            // does not populate the cache.
            let orig_md5 = snap.recording.generated.gds_md5;
            Arc::get_mut(&mut snap.recording).unwrap().generated.gds_md5[0] ^= 0xff;
            assert_eq!(snap.artifacts().err(), Some(409));
            assert!(snap.artifacts.get().is_none());
            Arc::get_mut(&mut snap.recording).unwrap().generated.gds_md5 = orig_md5;

            let orig_len = snap.recording.generated.gds_length;
            Arc::get_mut(&mut snap.recording).unwrap().generated.gds_length = orig_len + 1;
            assert_eq!(snap.artifacts().err(), Some(409));
            assert!(snap.artifacts.get().is_none());
            Arc::get_mut(&mut snap.recording).unwrap().generated.gds_length = orig_len;

            // 4. First valid artifacts() call materializes and caches all 3 documents;
            // subsequent calls hit the exact cached allocation.
            let first_ptr = {
                let first = snap.artifacts().unwrap();
                assert!(snap.artifacts.get().is_some());
                first.evidence as *const CheckEvidence
            };
            let second_ptr = snap.artifacts().unwrap().evidence as *const CheckEvidence;
            assert_eq!(first_ptr, second_ptr);
        }
    }
}
