//! One W15 snapshot and one W26 producer, exclusively on the session owner.
use crate::envelope::{
    self, ApprovedHttpsFetcher, EnvelopeOptions, RemoteFetcher, WorkspaceEnvelope,
};
use crate::{DesignOptions, EntryError, config::EntrySource, planner::LayoutInventoryExt as _};
use crate::{Feed, Scene, snapshot::Snapshot};
use laylark_raster::{
    Budget, Error, Result,
    engine::{Part, Plan},
};
use laylark_record::{
    Hash,
    display::VerifiedInputs,
    sidecar::{Json, Sidecar},
};
use laylark_view::session::{Begin, Change, SourceFile, Viewport, control};
use std::{borrow::Cow, io, path::PathBuf};

mod pages;
pub enum Response<'a> {
    Json(String),
    Data(Cow<'a, [u8]>),
}
/// Pre-evaluated and verified W15 design snapshot that owns all data without borrowing a `Budget`.
/// Enables transactional design switching before dropping an active session or budget.
pub struct PreparedDesign {
    assets: Option<PathBuf>,
    options: DesignOptions,
    data: pages::PreparedData,
}
impl PreparedDesign {
    pub fn open_envelope(
        file: PathBuf,
        options: DesignOptions,
        envelope_opts: EnvelopeOptions,
    ) -> io::Result<Self> {
        Self::envelope_bytes(&envelope::read(&file)?, options, envelope_opts, None)
    }
    /// Use the exact bytes checked by a native caller, applying the same remote policy as open_envelope.
    pub fn open_envelope_bytes(
        bytes: &[u8],
        options: DesignOptions,
        envelope_opts: EnvelopeOptions,
    ) -> io::Result<Self> {
        Self::envelope_bytes(bytes, options, envelope_opts, None)
    }
    pub fn open_envelope_with_fetcher(
        bytes: &[u8],
        options: DesignOptions,
        envelope_opts: EnvelopeOptions,
        fetcher: &dyn RemoteFetcher,
    ) -> io::Result<Self> {
        Self::open_envelope_with_fetcher_cancel(bytes, options, envelope_opts, fetcher, None)
    }
    pub fn open_envelope_with_fetcher_cancel(
        bytes: &[u8],
        options: DesignOptions,
        envelope_opts: EnvelopeOptions,
        fetcher: &dyn RemoteFetcher,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> io::Result<Self> {
        Self::from_envelope(
            WorkspaceEnvelope::parse(bytes)?,
            options,
            envelope_opts,
            fetcher,
            None,
            cancel,
        )
    }
    pub(crate) fn envelope_bytes(
        bytes: &[u8],
        options: DesignOptions,
        envelope_opts: EnvelopeOptions,
        assets: Option<PathBuf>,
    ) -> io::Result<Self> {
        let env = WorkspaceEnvelope::parse(bytes)?;
        let fetcher = ApprovedHttpsFetcher::approved(&env, &envelope_opts);
        Self::from_envelope(env, options, envelope_opts, &fetcher, assets, None)
    }
    fn from_envelope(
        env: WorkspaceEnvelope,
        mut options: DesignOptions,
        envelope_opts: EnvelopeOptions,
        fetcher: &dyn RemoteFetcher,
        assets: Option<PathBuf>,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> io::Result<Self> {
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
        let w =
            envelope::freeze_cancellable(&env, &envelope_opts, fetcher, assets.as_deref(), cancel)?;
        let spill = options.spill.clone().unwrap_or_else(laylark_eval::SpillConfig::from_env);
        options.spill = Some(spill.clone());
        let data = pages::PreparedData::new(Snapshot::workspace_cancellable(
            w,
            &options,
            assets.as_deref(),
            spill,
            cancel,
        )?)?;
        Ok(Self { assets, options, data })
    }

    /// Logical netlists tolerated as missing during viewer-mode preview evaluation.
    pub fn missing_netlists(&self) -> &[laylark_eval::MissingNetlist] {
        &self.data.snapshot.meta.missing_netlists
    }

    pub fn open(entry: PathBuf, options: DesignOptions) -> io::Result<Self> {
        Self::from_source(EntrySource::File(entry), options, None)
    }
    pub fn open_config(file: PathBuf, options: DesignOptions) -> io::Result<Self> {
        Self::from_source(EntrySource::Config(file), options, None)
    }
    fn from_source(
        entry: EntrySource,
        mut options: DesignOptions,
        assets: Option<PathBuf>,
    ) -> io::Result<Self> {
        let data =
            pages::PreparedData::new(Snapshot::open(entry, &mut options, assets.as_deref())?)?;
        Ok(Self { assets, options, data })
    }
}
pub struct Design<'a> {
    assets: Option<PathBuf>,
    options: DesignOptions,
    data: pages::Data<'a>,
    parts: crate::planner::Storage<'a, Part<'static>>,
    generation: u64,
    stale: bool,
    diagnostic: Option<String>,
}
impl<'a> Design<'a> {
    pub fn open_envelope(
        budget: &'a Budget<'a>,
        file: PathBuf,
        options: DesignOptions,
        envelope_opts: EnvelopeOptions,
    ) -> io::Result<Self> {
        Ok(Self::from_prepared(
            budget,
            PreparedDesign::open_envelope(file, options, envelope_opts)?,
        ))
    }

    /// Budget to use with page plans from Scene::prepare. Input leases are owner-bound.
    pub fn scene_budget(&self) -> &'a Budget<'a> {
        self.data.budget
    }
    pub fn physical_scene(&mut self) -> Result<crate::PhysicalScene<'_>> {
        self.data.layout().map(crate::PhysicalScene)
    }
    /// Native workspace path, when this is a local evaluation.
    pub fn workspace_root(&self) -> Option<PathBuf> {
        self.data.snapshot.workspace_root()
    }
    /// Logical netlists tolerated as missing during viewer-mode preview evaluation.
    pub fn missing_netlists(&self) -> &[laylark_eval::MissingNetlist] {
        &self.data.snapshot.meta.missing_netlists
    }
    /// Read a technology resource through the same mount as its declaring module.
    pub fn resource(&self, path: &laylark_host::VPath) -> io::Result<Vec<u8>> {
        self.data.snapshot.resource(path)
    }
    pub fn ensure_initialized(&mut self) -> Result<()> {
        self.data.initialize()
    }
    pub fn render_rgba(
        &mut self,
        engines: &crate::RgbaEngines,
        request: &crate::RgbaRenderRequest,
        memory: u64,
        workers: usize,
        cancel: &std::sync::atomic::AtomicBool,
        publish: &crate::PublishRgba<'_>,
    ) -> io::Result<crate::RgbaStreamSummary> {
        let shared = self
            .ensure_initialized()
            .and_then(|()| self.data.shared())
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        engines.run(&shared, request, memory, workers, cancel, publish)
    }

    pub fn viewport_texts(
        &mut self,
        request: &crate::ViewportTextRequest,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> io::Result<crate::ViewportTextReply> {
        let shared = self
            .ensure_initialized()
            .and_then(|()| self.data.shared())
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        shared
            .query_viewport_texts(request, self.data.dbu_um, cancel)
            .map_err(|e| io::Error::other(format!("{e:?}")))
    }

    #[cfg(test)]
    pub(crate) fn shared_for_test(&mut self) -> Result<crate::gds_design::parallel::Shared<'_>> {
        self.ensure_initialized()?;
        self.data.shared()
    }

    pub fn render_layers_parallel<F>(
        &mut self,
        viewport: Viewport,
        jobs: &[crate::LayerJob],
        memory_limit: u64,
        workers: usize,
        cancel: &std::sync::atomic::AtomicBool,
        on_layer: F,
    ) -> io::Result<()>
    where
        F: FnMut(crate::LayerResult),
    {
        self.ensure_initialized()
            .and_then(|()| self.data.shared())
            .map_err(|e| io::Error::other(format!("{e:?}")))?
            .render(viewport, jobs, memory_limit, workers, cancel, on_layer)
    }
    /// Construct on the session owner. Never transfer a live engine or lease.
    pub fn new(budget: &'a Budget<'a>, entry: PathBuf) -> io::Result<Self> {
        Self::open(budget, entry, DesignOptions::default())
    }
    pub fn open(
        budget: &'a Budget<'a>,
        entry: PathBuf,
        options: DesignOptions,
    ) -> io::Result<Self> {
        Self::from_source(budget, EntrySource::File(entry), options, None)
    }
    /// Read a trusted Appendix E.5 document and monitor it across reloads.
    pub fn open_config(
        budget: &'a Budget<'a>,
        file: PathBuf,
        options: DesignOptions,
    ) -> io::Result<Self> {
        Self::from_source(budget, EntrySource::Config(file), options, None)
    }
    /// Retain a caller-assembled E.5 document and watch its native inputs.
    pub fn open_document(
        budget: &'a Budget<'a>,
        base: PathBuf,
        bytes: Vec<u8>,
        options: DesignOptions,
    ) -> io::Result<Self> {
        Self::from_source(
            budget,
            EntrySource::Document { base, bytes: bytes.into() },
            options,
            None,
        )
    }
    pub fn from_prepared(budget: &'a Budget<'a>, prepared: PreparedDesign) -> Self {
        let page_cache_bytes = prepared
            .options
            .page_cache_bytes
            .or_else(|| prepared.options.spill.as_ref().map(|s| s.page_cache_bytes));
        Self {
            assets: prepared.assets,
            options: prepared.options,
            data: pages::Data::from_prepared(budget, prepared.data, page_cache_bytes),
            parts: crate::planner::Storage::new(budget),
            generation: 1,
            stale: false,
            diagnostic: None,
        }
    }
    /// Atomically replace the live design with a freshly prepared snapshot while preserving
    /// monotonic `generation` numbering and publishing invalidations.
    pub fn replace_with_prepared(
        &mut self,
        prepared: PreparedDesign,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> Result<()> {
        let next = Self::from_prepared(self.data.budget, prepared);
        self.install(next, publish)
    }
    /// Refresh the live design with updated `DesignOptions` (e.g. recomputed PATH netlist
    /// mappings/constraints on hot reload) before evaluating.
    pub fn refresh_with_options(
        &mut self,
        force: bool,
        options: DesignOptions,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> Result<bool> {
        let s = &mut self.data.snapshot;
        if s.readonly() {
            return Ok(false);
        }
        let options_changed = self.options.mounts != options.mounts
            || self.options.netlist_map != options.netlist_map
            || self.options.netlist_constraints != options.netlist_constraints
            || self.options.extra_gds_search_paths != options.extra_gds_search_paths;
        self.diagnostic = None;
        if !force && !options_changed && !s.changed() {
            s.saved = s.digest;
            self.stale = false;
            return Ok(false);
        }
        self.stale = true;
        let next = self.replacement(options).map_err(|e| {
            self.diagnostic = e.downcast::<crate::EvaluationFailure>().ok().and_then(|e| e.1);
            Error::Unavailable("reload failed")
        })?;
        self.install(next, publish)?;
        Ok(true)
    }
    /// Like `Scene::select_entry`, but stages updated `netlist_map` / `netlist_constraints`
    /// on the candidate before evaluating so multi-`@entry` files switching entries resolve
    /// the newly selected entry's PATH netlists atomically.
    pub fn select_entry_with_netlists(
        &mut self,
        body: &[u8],
        netlist_map: std::collections::BTreeMap<String, PathBuf>,
        netlist_constraints: std::collections::BTreeMap<String, crate::NetlistConstraint>,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> std::result::Result<(), EntryError> {
        use EntryError::Rejected;
        let snapshot = &self.data.snapshot;
        if snapshot.readonly() || snapshot.opts.single_cell.is_some() {
            return Err(Rejected(403));
        }
        let Json::Object(mut fields) = parse(body).map_err(Rejected)? else {
            return Err(Rejected(400));
        };
        if fields.len() != 1 {
            return Err(Rejected(400));
        }
        let mut options = self.options.clone();
        options.entry_name = match fields.remove("entry_name") {
            Some(Json::Null) => None,
            Some(Json::String(name)) if !name.is_empty() => {
                snapshot.validate_entry(&name).map_err(Rejected)?;
                Some(name)
            }
            _ => return Err(Rejected(400)),
        };
        options.netlist_map = netlist_map;
        options.netlist_constraints = netlist_constraints;
        let next = self.replacement(options).map_err(|e| {
            match e.downcast::<crate::EvaluationFailure>() {
                Ok(failure) => EntryError::Evaluation(failure.1),
                Err(_) => Rejected(503),
            }
        })?;
        self.install(next, publish).map_err(|_| Rejected(503))
    }
    pub(crate) fn from_source(
        budget: &'a Budget<'a>,
        entry: EntrySource,
        options: DesignOptions,
        assets: Option<PathBuf>,
    ) -> io::Result<Self> {
        Ok(Self::from_prepared(budget, PreparedDesign::from_source(entry, options, assets)?))
    }

    fn replacement(&self, options: DesignOptions) -> io::Result<Self> {
        Self::from_source(
            self.data.budget,
            self.data.snapshot.logical_entry.clone().ok_or(io::ErrorKind::PermissionDenied)?,
            options,
            self.assets.clone(),
        )
    }

    fn install(
        &mut self,
        mut next: Self,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> Result<()> {
        next.generation = self.generation.checked_add(1).ok_or(Error::Capacity)?;
        let changes = self.data.changes(&next.data, self.generation)?;
        publish(&changes, next.verified_inputs())?;
        *self = next;
        Ok(())
    }
}
fn hash(s: &str) -> Option<Hash> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return None;
    }
    let mut h = [0; 32];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(Hash(h))
}
fn parse(body: &[u8]) -> std::result::Result<Json, u16> {
    Json::parse(std::str::from_utf8(body).map_err(|_| 400u16)?).map_err(|_| 400)
}
fn trace(body: &[u8]) -> std::result::Result<laylark_eval::TraceRequest, u16> {
    let Json::Object(m) = parse(body)? else { return Err(400) };
    let number = |k: &str| control::unsigned(m.get(k).ok_or(400u16)?).map_err(|_| 400u16);
    let digest = |k: &str| match m.get(k) {
        Some(Json::String(s)) => hash(s).ok_or(400u16),
        _ => Err(400),
    };
    let elements = number("start")?..number("end")?;
    if elements.is_empty() || m.len() != 6 {
        return Err(400);
    }
    Ok(laylark_eval::TraceRequest {
        node: u32::try_from(number("node")?).map_err(|_| 400u16)?,
        cold: number("cold")?,
        elements,
        expected: laylark_record::prov::RerunIdentity {
            segment: digest("segment")?,
            default_provenance: digest("default_provenance")?,
        },
    })
}
fn replay_error(e: laylark_eval::ReplayError) -> u16 {
    match e {
        laylark_eval::ReplayError::Mismatch => 409,
        _ => 503,
    }
}
impl Scene for Design<'_> {
    fn query_input(&self) -> Option<crate::QueryInput<'_>> {
        let s = &self.data.snapshot;
        Some(crate::QueryInput {
            record: &s.recording,
            host: s.host(),
            config: &s.cfg,
            options: &s.opts,
        })
    }
    fn query_source(&mut self) -> Option<crate::QuerySource<'_>> {
        let ready = self.data.initialize().is_ok();
        if ready && self.data.snapshot.recording.is_sidecar_spilled() {
            return Some(crate::QuerySource::Live(&mut self.data));
        }
        let input = self.query_input()?;
        if ready && let Some(graph) = self.data.projection() {
            Some(crate::QuerySource::Indexed(input, graph, &self.data))
        } else {
            Some(crate::QuerySource::Recording(input))
        }
    }
    fn poll(&mut self) -> bool {
        self.refresh(false, &mut |_, _| Ok(())).unwrap_or(false)
    }
    fn verified_inputs(&self) -> VerifiedInputs {
        self.data.verified
    }
    fn refresh(
        &mut self,
        force: bool,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> Result<bool> {
        let s = &mut self.data.snapshot;
        if s.readonly() {
            return Ok(false);
        }
        self.diagnostic = None;
        if !force && !s.changed() {
            s.saved = s.digest;
            self.stale = false;
            return Ok(false);
        }
        self.stale = true;
        let next = self.replacement(self.options.clone()).map_err(|e| {
            self.diagnostic = e.downcast::<crate::EvaluationFailure>().ok().and_then(|e| e.1);
            Error::Unavailable("reload failed")
        })?;
        self.install(next, publish)?;
        Ok(true)
    }

    fn select_entry(
        &mut self,
        body: &[u8],
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> std::result::Result<(), EntryError> {
        use EntryError::Rejected;
        let snapshot = &self.data.snapshot;
        if snapshot.readonly() || snapshot.opts.single_cell.is_some() {
            return Err(Rejected(403));
        }
        let Json::Object(mut fields) = parse(body).map_err(Rejected)? else {
            return Err(Rejected(400));
        };
        if fields.len() != 1 {
            return Err(Rejected(400));
        }
        // Stage the override on the candidate only. A failed evaluation or
        // publication must leave even the next watch reload on the old entry.
        let mut options = self.options.clone();
        options.entry_name = match fields.remove("entry_name") {
            Some(Json::Null) => None,
            Some(Json::String(name)) if !name.is_empty() => {
                snapshot.validate_entry(&name).map_err(Rejected)?;
                Some(name)
            }
            _ => return Err(Rejected(400)),
        };
        let next = self.replacement(options).map_err(|e| {
            match e.downcast::<crate::EvaluationFailure>() {
                Ok(failure) => EntryError::Evaluation(failure.1),
                Err(_) => Rejected(503),
            }
        })?;
        self.install(next, publish).map_err(|_| Rejected(503))
    }
    fn status(&mut self, latest: Option<&str>) -> std::result::Result<Response<'_>, u16> {
        let s = &self.data.snapshot;
        let missing_field = if s.meta.missing_netlists.is_empty() {
            String::new()
        } else {
            let encoded = s.meta.missing_netlists_json().encode().map_err(|_| 503u16)?;
            format!(r#","missing_netlists":{encoded}"#)
        };
        Ok(Response::Json(format!(
            r#"{{"generation":"{}","base":"{}","recorded_base":"{}","stale":{},"diagnostics":[{}],"content":"{}","invalidation":{}{}}}"#,
            self.generation,
            s.saved,
            s.digest,
            self.stale,
            self.diagnostic.as_deref().unwrap_or(""),
            self.data.content,
            latest.unwrap_or("null"),
            missing_field
        )))
    }
    fn affects(&self, files: &[SourceFile<'_>]) -> Result<bool> {
        self.data.snapshot.affects(files)
    }
    fn invalidate(&mut self) -> Result<()> {
        self.refresh(true, &mut |_, _| Ok(())).map(|_| ())
    }
    fn request(&mut self, path: &str, body: &[u8]) -> std::result::Result<Response<'_>, u16> {
        if self.data.snapshot.readonly() && matches!(path, "/save" | "/overwrite") {
            return Err(403);
        }
        if path == "/entry" {
            self.select_entry(body, &mut |_, _| Ok(())).map_err(|e| match e {
                EntryError::Rejected(code) => code,
                EntryError::Evaluation(_) => 422,
            })?;
            return self.status(None);
        }
        if path == "/status" && body.is_empty() {
            return self.status(None);
        }
        if path == "/node_refs" {
            let budget = self.data.budget;
            let layout = self.data.layout().map_err(|_| 503u16)?;
            return Ok(Response::Json(layout.node_refs(body, self.generation, budget)?));
        }
        if path == "/inventory" && body.is_empty() {
            return Ok(Response::Json(self.data.inventory().map_err(|_| 503u16)?));
        }
        let s = &mut self.data.snapshot;
        if s.entry_path.is_none() {
            match path {
                "/source" => return Err(404),
                "/save" => return Err(403),
                _ => {}
            }
        }
        if path == "/file" {
            return Ok(Response::Json(s.file(parse(body)?)?));
        }
        if !body.is_empty() && !matches!(path, "/save" | "/replay_interval" | "/check") {
            return Err(400);
        }
        match path {
            "/check" => Ok(Response::Json(s.policy.run_with_loaders(
                self.options.checker,
                s.meta.logical_roots.as_deref(),
                body,
                || s.artifacts().map(|a| a.evidence),
                || s.gds_bytes(),
            )?)),
            "/load" => Ok(Response::Json(s.modules()?)),
            "/manifest" | "/evidence" | "/report" => {
                let artifacts = s.artifacts()?;
                let mut text = String::new();
                match path {
                    "/manifest" => artifacts.manifest.write_json(&mut text),
                    "/evidence" => artifacts.evidence.write_json(&mut text),
                    _ => artifacts.report.write_json(&mut text),
                }
                .map_err(|_| 503u16)?;
                Ok(Response::Json(text))
            }
            "/record" => match s.recording.sidecar_slice() {
                Some(bytes) => Ok(Response::Data(Cow::Borrowed(bytes))),
                None => Ok(Response::Data(Cow::Owned(
                    s.recording.read_sidecar_all().map_err(|_| 503u16)?,
                ))),
            },
            // Internal rendering geometry stream for viewer `snapshot()` (matches lenient mode;
            // user-facing GDS export is gated separately by `export_gds` / UI / wasm `artifact`).
            "/gds" => Ok(Response::Data(s.gds_bytes()?)),
            "/source" => {
                let bytes =
                    laylark_host::Host::read(s.host(), s.entry_path.as_ref().ok_or(404u16)?)
                        .map_err(|_| 500u16)?
                        .ok_or(404u16)?;
                let mut copy = Vec::new();
                copy.try_reserve_exact(bytes.len()).map_err(|_| 503u16)?;
                copy.extend_from_slice(&bytes);
                Ok(Response::Data(Cow::Owned(copy)))
            }
            "/replay" => {
                laylark_eval::replay_light(s.host(), &s.cfg, &s.opts, &s.recording)
                    .map_err(replay_error)?;
                Ok(Response::Json(r#"{"verified":true}"#.into()))
            }
            "/replay_interval" => {
                let result = laylark_eval::replay_interval_light(
                    s.host(),
                    &s.cfg,
                    &s.opts,
                    &s.recording,
                    trace(body)?,
                )
                .map_err(replay_error)?;
                Ok(Response::Data(Cow::Owned(result.encode().map_err(|_| 503u16)?)))
            }
            "/save" => {
                let Json::Object(m) = parse(body)? else { return Err(400) };
                let (Some(Json::String(base)), Some(Json::String(text))) =
                    (m.get("base"), m.get("text"))
                else {
                    return Err(400);
                };
                if m.len() != 2 {
                    return Err(400);
                }
                s.save(hash(base).ok_or(400u16)?, text.as_bytes()).map_err(|e| match e.kind() {
                    io::ErrorKind::AlreadyExists => 409u16,
                    io::ErrorKind::PermissionDenied => 403,
                    _ => 503,
                })?;
                Ok(Response::Json(format!(r#"{{"saved":"{}"}}"#, s.saved)))
            }
            _ => Err(404),
        }
    }
    fn prepare(&mut self, begin: Begin, view: Viewport) -> Result<(Plan<'_>, &mut dyn Feed)> {
        self.parts = crate::planner::Storage::new(self.data.budget);
        let visible = self.data.plan(begin, view, &mut self.parts)?;
        Ok((visible.render(&self.parts.rows, self.data.content, 256), &mut self.data))
    }
}
