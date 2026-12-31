//! In-process Laylark 0.2 evaluation (I-10a). Module evaluation and GDS
//! generation have separate entry points and publication boundaries.
#![forbid(unsafe_code)]

mod assembly;
mod config;
pub use config::{
    deliver_config, deliver_config_spilled_to, deliver_config_spilled_to_with_options,
    deliver_config_to, deliver_config_to_with_options, record_config_spilled_light,
};
mod engine;
mod integrity;
mod loader;
pub use assembly::{
    AllowOverrides, Config, GdsName, LoadOverride, MountKind, MountMaturity, MountVisibility,
    MountedRoot, NetlistBinding, NetlistOverride, Tech,
};
mod value;

use laylark_diag::{Code, Diagnostic, ErrorCode, Loc, OtherCode};
use laylark_host::Host;
use laylark_num::{DEFAULT_NUMBER_BITS, NumError};
use std::cell::Cell;

pub use engine::domain::{
    ArgumentValue, ArtifactMask, DeliveryOptions, GenerateOptions, Generated, PlacementList,
    SingleCell, ViewStep,
};
pub use engine::load::{
    Attribute, FunctionKind, LayerMap, LoadedSource, ParameterView, Project, Signature, load,
};
pub use laylark_record::spill::{SpillConfig, SpillDiskLimit, SpillStore};
pub use laylark_syntax::ParameterKind;
pub use loader::{PRELUDE, PRELUDE_MD5};
pub use value::{Module, Value};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub steps: u64,
    pub memory_bytes: u64,
    pub number_bits: u64,
    pub depth: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            steps: 1_000_000,
            memory_bytes: 256 << 20,
            number_bits: DEFAULT_NUMBER_BITS,
            depth: 50,
        }
    }
}

impl Limits {
    /// Effective ceilings cap unbounded shifts, powers or recursion.
    /// Native 64-bit allows up to 64 GiB; wasm32 remains capped at 1 GiB.
    pub fn effective(self) -> Self {
        #[cfg(target_arch = "wasm32")]
        const MAX_MEMORY_BYTES: u64 = 1 << 30;
        #[cfg(not(target_arch = "wasm32"))]
        const MAX_MEMORY_BYTES: u64 = 1 << 36;
        Self {
            number_bits: self.number_bits.min(1 << 20),
            memory_bytes: self.memory_bytes.min(MAX_MEMORY_BYTES),
            depth: self.depth.min(50),
            ..self
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub steps: u64,
    pub memory_bytes: u64,
    pub modules: u64,
}

/// Ordered observable effects. Warning indexes address Evaluation::warnings.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Print(String),
    Warning(usize),
}

#[derive(Debug)]
pub struct Evaluation {
    pub module: Module,
    pub warnings: Vec<Diagnostic>,
    pub events: Vec<Event>,
    pub usage: Usage,
    pub active_overrides: std::collections::BTreeSet<LoadOverride>,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum EvalError {
    Diagnostic(Box<Diagnostic>),
    Host(laylark_host::HostError),
    NotImplemented(&'static str),
    Internal(&'static str),
}

type Result<T> = std::result::Result<T, EvalError>;

impl laylark_diag::render::Sources for Config {
    fn root_id(&self, root: laylark_diag::RootId) -> Option<&str> {
        self.roots.iter().find(|(_, r)| r.host_root.root() == root).map(|(id, _)| id.as_str())
    }
    fn display(&self, path: &laylark_diag::VPath) -> String {
        path.rel().into()
    }
}

impl EvalError {
    /// Render a diagnostic with logical module names, without host paths.
    pub fn diagnostic_json(&self, cfg: &Config) -> Option<String> {
        match self {
            Self::Diagnostic(d) => Some(laylark_diag::render::to_json(d, cfg)),
            _ => None,
        }
    }

    fn at(mut self, loc: impl FnOnce() -> Loc) -> Self {
        if let Self::Diagnostic(d) = &mut self
            && d.loc.is_none()
            && !matches!(d.context, Some(laylark_diag::Context::ConfigPreflight { .. }))
        {
            d.loc = Some(loc());
        }
        self
    }
}

impl From<NumError> for EvalError {
    fn from(e: NumError) -> Self {
        match e.code() {
            Code::Error(code) => error(code, e.to_string()),
            Code::Other(code) => {
                Self::Diagnostic(Box::new(Diagnostic::resource_abort(code, e.to_string())))
            }
            _ => Self::Internal("unknown number diagnostic"),
        }
    }
}

fn error(code: ErrorCode, message: impl Into<String>) -> EvalError {
    EvalError::Diagnostic(Box::new(Diagnostic::error(code, message)))
}

fn limit(name: &'static str) -> EvalError {
    let code = OtherCode::from_parts("limit", name).expect("static resource identifier");
    EvalError::Diagnostic(Box::new(Diagnostic::resource_abort(
        code,
        format!("evaluation exceeded {name}"),
    )))
}

pub(crate) fn spill_limit(info: SpillDiskLimit) -> EvalError {
    let code = OtherCode::from_parts("limit", "spill_disk").expect("static resource identifier");
    EvalError::Diagnostic(Box::new(Diagnostic::resource_abort(code, info.to_string())))
}

/// Run a fresh module graph. No cache or mutable value survives across runs.
pub fn evaluate(host: &dyn Host, config: &Config) -> Result<Evaluation> {
    evaluate_with_budget(host, config, &mut |_| true)
}

/// Before accepting a logical allocation, ask the session if the proposed
/// cumulative usage fits its shared budget. False aborts before committing it.
pub fn evaluate_with_budget(
    host: &dyn Host,
    config: &Config,
    accept: &mut dyn FnMut(Usage) -> bool,
) -> Result<Evaluation> {
    evaluate_with_events(host, config, accept, &mut |_, _| {})
}

/// Observe each ordered effect, including effects before an error or abort.
/// A Warning index is valid in the diagnostics slice passed with the event.
pub fn evaluate_with_events(
    host: &dyn Host,
    config: &Config,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic]),
) -> Result<Evaluation> {
    loader::run(host, config, accept, observe, loader::Mode::Evaluate, None, None, None)
        .map(|(module, _)| module)
}

/// Execute a selected entry or single cell and publish only fully assembled GDS.
pub fn generate(host: &dyn Host, config: &Config, options: &GenerateOptions) -> Result<Generated> {
    generate_with_events(host, config, options, &mut |_| true, &mut |_, _| {})
}

/// Execute and stream GDS to `writer` while spilling intermediate pages via `spill`.
pub fn generate_spilled_to(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    spill: SpillConfig,
    writer: &mut dyn std::io::Write,
) -> Result<Generated> {
    let (evaluation, output) = loader::run(
        host,
        config,
        &mut |_| true,
        &mut |_, _| {},
        loader::Mode::Generate(options),
        None,
        Some(writer),
        Some(&spill),
    )?;
    Ok(generated(evaluation, output))
}

pub fn generate_with_events(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic]),
) -> Result<Generated> {
    let (evaluation, output) = loader::run(
        host,
        config,
        accept,
        observe,
        loader::Mode::Generate(options),
        None,
        None,
        None,
    )?;
    Ok(generated(evaluation, output))
}

fn generated(evaluation: Evaluation, output: engine::domain::Output) -> Generated {
    Generated {
        evaluation,
        gds: output.gds,
        gds_md5: output.gds_md5,
        gds_length: output.gds_length,
        placements: output.placements,
        structures: output.structures,
        roots: output.roots,
        cache_hits: output.hits,
    }
}

/// Appendix E. Language and resource failures retain a validated report.
/// Infrastructure failures and encoding errors use the outer Result.
#[derive(Debug)]
pub struct Delivery {
    pub outcome: Result<Generated>,
    pub manifest: Option<laylark_evidence::StructureManifest>,
    pub evidence: Option<laylark_evidence::CheckEvidence>,
    pub report: laylark_evidence::EvalReport,
}
pub fn deliver(host: &dyn Host, config: &Config, options: &GenerateOptions) -> Result<Delivery> {
    deliver_with_events(host, config, options, &mut |_| true, &mut |_, _| {})
}

/// Observe ordered prints and warning indexes even if evaluation fails before
/// delivery. The warning slice includes the warning being reported.
pub fn deliver_with_events(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic]),
) -> Result<Delivery> {
    deliver_mode(host, config, loader::Mode::Generate(options), accept, observe, None, None)
}

/// Stream the GDS to a provisional host destination. `Generated::gds` remains empty.
pub fn deliver_to(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    writer: &mut dyn std::io::Write,
) -> Result<Delivery> {
    deliver_mode(
        host,
        config,
        loader::Mode::Generate(options),
        &mut |_| true,
        &mut |_, _| {},
        Some(writer),
        None,
    )
}

/// Delivery outcome when artifact generation is controlled via `ArtifactMask`.
#[derive(Debug)]
pub struct ConfiguredDelivery {
    pub outcome: Result<Generated>,
    pub manifest: Option<laylark_evidence::StructureManifest>,
    pub evidence: Option<laylark_evidence::CheckEvidence>,
    pub report: Option<laylark_evidence::EvalReport>,
}

/// Stream the GDS to a provisional host destination with explicit artifact selection.
pub fn deliver_to_with_options(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    delivery: DeliveryOptions,
    writer: &mut dyn std::io::Write,
) -> Result<ConfiguredDelivery> {
    let mut effective = options.clone();
    effective.cache = delivery.cache;
    effective.allow_missing_netlists |= delivery.allow_missing_netlists;
    deliver_configured_mode(
        host,
        config,
        loader::Mode::Generate(&effective),
        delivery,
        &mut |_| true,
        &mut |_, _| {},
        Some(writer),
        None,
    )
}

/// Stream the GDS with explicit artifact selection and disk spilling for cell pages,
/// without constructing a sidecar recording.
pub fn deliver_spilled_to_with_options(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    spill: SpillConfig,
    delivery: DeliveryOptions,
    writer: &mut dyn std::io::Write,
) -> Result<ConfiguredDelivery> {
    let mut effective = options.clone();
    effective.cache = delivery.cache;
    effective.allow_missing_netlists |= delivery.allow_missing_netlists;
    deliver_configured_mode(
        host,
        config,
        loader::Mode::Generate(&effective),
        delivery,
        &mut |_| true,
        &mut |_, _| {},
        Some(writer),
        Some(&spill),
    )
}

#[expect(clippy::too_many_arguments, reason = "internal delivery dispatch")]
fn deliver_configured_mode(
    host: &dyn Host,
    config: &Config,
    mode: loader::Mode<'_>,
    delivery: DeliveryOptions,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic]),
    writer: Option<&mut dyn std::io::Write>,
    spill: Option<&SpillConfig>,
) -> Result<ConfiguredDelivery> {
    let mut docs = engine::delivery::Documents {
        artifacts: delivery.artifacts,
        skip_placements: delivery.skip_placements,
        ..Default::default()
    };
    let outcome = loader::run(host, config, accept, observe, mode, Some(&mut docs), writer, spill)
        .map(|(e, o)| generated(e, o));
    let expect_report = delivery.artifacts.contains(ArtifactMask::REPORT)
        || (outcome.is_err() && delivery.artifacts.contains(ArtifactMask::REPORT_ON_ERROR));
    if expect_report && docs.report.is_none() {
        return Err(outcome.err().unwrap_or(EvalError::Internal("delivery missing")));
    }
    Ok(ConfiguredDelivery {
        outcome,
        manifest: docs.manifest,
        evidence: docs.evidence,
        report: docs.report,
    })
}

fn deliver_mode(
    host: &dyn Host,
    config: &Config,
    mode: loader::Mode<'_>,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic]),
    writer: Option<&mut dyn std::io::Write>,
    spill: Option<&SpillConfig>,
) -> Result<Delivery> {
    let mut docs = engine::delivery::Documents::default();
    let outcome = loader::run(host, config, accept, observe, mode, Some(&mut docs), writer, spill)
        .map(|(e, o)| generated(e, o));
    let Some(report) = docs.report else {
        return Err(outcome.err().unwrap_or(EvalError::Internal("delivery missing")));
    };
    Ok(Delivery { outcome, report, manifest: docs.manifest, evidence: docs.evidence })
}

/// Borrowed `ReadAt` view over either an inline or disk-spilled recording sidecar.
pub enum SidecarSource<'a> {
    Inline(&'a [u8]),
    Spilled(&'a SpillStore),
}

impl laylark_record::blob::ReadAt for SidecarSource<'_> {
    fn length(&self) -> u64 {
        match self {
            Self::Inline(bytes) => bytes.len() as u64,
            Self::Spilled(store) => store.len(),
        }
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> laylark_record::Result<usize> {
        match self {
            Self::Inline(bytes) => bytes.read_at(offset, buffer),
            Self::Spilled(store) => store.read_at(offset, buffer),
        }
    }
}

/// A declared logical netlist whose file was absent and tolerated in viewer preview mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingNetlist {
    pub name: String,
    pub declared_path: String,
}

/// A successful delivery and its bound laylark-record/1 stream. Keeping the
/// recording alive retains the source, segment and provenance payloads for queries,
/// either inline in RAM (`sidecar`) or backed by an RAII spilled temp file.
#[derive(Debug)]
pub struct Recording {
    origins: Origins,
    integrity: integrity::Integrity,
    sidecar_store: Option<SpillStore>,
    pub generated: Generated,
    pub manifest: laylark_evidence::StructureManifest,
    pub evidence: laylark_evidence::CheckEvidence,
    pub report: laylark_evidence::EvalReport,
    pub sidecar: Vec<u8>,
    pub missing_netlists: Vec<MissingNetlist>,
}

/// Type alias highlighting the spill-capable recording returned by `record_spilled*`.
pub type SpilledRecording = Recording;

impl Recording {
    /// True when the sidecar container was spilled to a temporary file on disk.
    pub fn is_sidecar_spilled(&self) -> bool {
        self.sidecar_store.as_ref().is_some_and(SpillStore::is_spilled)
    }

    /// Total encoded byte length of the sidecar container (in RAM or on disk).
    pub fn sidecar_len(&self) -> u64 {
        match &self.sidecar_store {
            Some(store) => store.len(),
            None => self.sidecar.len() as u64,
        }
    }

    /// Bytes currently occupied on disk by the spilled sidecar (0 if in-memory).
    pub fn sidecar_disk_bytes(&self) -> u64 {
        self.sidecar_store.as_ref().map_or(0, SpillStore::disk_bytes)
    }

    /// Path of the temporary spill file when spilled to disk.
    pub fn sidecar_spill_path(&self) -> Option<&std::path::Path> {
        self.sidecar_store.as_ref().and_then(SpillStore::spill_path)
    }

    /// Borrow contiguous sidecar bytes if resident in RAM; `None` when spilled.
    pub fn sidecar_slice(&self) -> Option<&[u8]> {
        if self.sidecar_store.is_some() { None } else { Some(&self.sidecar) }
    }

    /// Borrow the underlying `SpillStore` when spilled to disk.
    pub fn sidecar_store(&self) -> Option<&SpillStore> {
        self.sidecar_store.as_ref()
    }

    /// Positional `ReadAt` view into the sidecar container (zero-copy in both modes).
    pub fn sidecar_source(&self) -> SidecarSource<'_> {
        match &self.sidecar_store {
            Some(store) => SidecarSource::Spilled(store),
            None => SidecarSource::Inline(&self.sidecar),
        }
    }

    /// Stream-compute the BLAKE3 hash of the complete sidecar container.
    pub fn sidecar_hash(&self) -> laylark_record::Result<laylark_record::Hash> {
        match &self.sidecar_store {
            Some(store) => store.hash(),
            None => Ok(laylark_record::Hash::of(&self.sidecar)),
        }
    }

    /// Materialize all sidecar bytes (for rare full-container export endpoints).
    pub fn read_sidecar_all(&self) -> laylark_record::Result<Vec<u8>> {
        match &self.sidecar_store {
            Some(store) => store.read_all(),
            None => Ok(self.sidecar.clone()),
        }
    }

    /// Stream the complete sidecar container to `writer` without loading spilled bytes into RAM.
    pub fn write_sidecar_to(&self, writer: &mut dyn std::io::Write) -> laylark_record::Result<()> {
        match &self.sidecar_store {
            Some(store) => {
                use laylark_record::blob::ReadAt;
                let total = store.len();
                let mut offset = 0u64;
                let mut buf = vec![0u8; 64 * 1024];
                while offset < total {
                    let want = usize::try_from((total - offset).min(buf.len() as u64))
                        .unwrap_or(buf.len());
                    let n = store.read_at(offset, &mut buf[..want])?;
                    if n == 0 {
                        return Err(laylark_record::RecordError::Format(
                            "truncated spilled sidecar",
                        ));
                    }
                    writer.write_all(&buf[..n])?;
                    offset += n as u64;
                }
                Ok(())
            }
            None => {
                writer.write_all(&self.sidecar)?;
                Ok(())
            }
        }
    }

    /// Streaming byte-for-byte sidecar equality across inline and spilled recordings.
    pub fn sidecar_eq(&self, other: &Self) -> laylark_record::Result<bool> {
        match (&self.sidecar_store, &other.sidecar_store) {
            (None, None) => Ok(self.sidecar == other.sidecar),
            (Some(a), Some(b)) => a.eq_store(b),
            (Some(a), None) => a.eq_slice(&other.sidecar),
            (None, Some(b)) => b.eq_slice(&self.sidecar),
        }
    }
}
#[derive(Default)]
struct Origins(
    std::collections::BTreeMap<
        laylark_record::graph::NodeId,
        std::sync::Arc<laylark_record::prov::DefaultProvenance>,
    >,
);
impl std::fmt::Debug for Origins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Origins").field(&self.0.len()).finish()
    }
}
/// Request I-06 storage in addition to all three Appendix E products.
pub fn record(host: &dyn Host, config: &Config, options: &GenerateOptions) -> Result<Recording> {
    let mut docs = engine::delivery::Documents { recording: true, ..Default::default() };
    run_record(host, config, options, &mut docs, None)
}

/// Record with a provisional GDS destination instead of retaining its bytes in memory.
pub fn record_to(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    writer: &mut dyn std::io::Write,
) -> Result<Recording> {
    let mut docs = engine::delivery::Documents { recording: true, ..Default::default() };
    run_record(host, config, options, &mut docs, Some(writer))
}

/// Record with automatic RAM-to-disk spilling for large workspaces.
pub fn record_spilled(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    spill: SpillConfig,
) -> Result<SpilledRecording> {
    let mut docs =
        engine::delivery::Documents { recording: true, spill: Some(spill), ..Default::default() };
    run_record(host, config, options, &mut docs, None)
}

/// Record with both a provisional GDS stream destination and automatic RAM-to-disk spilling.
pub fn record_spilled_to(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    spill: SpillConfig,
    writer: &mut dyn std::io::Write,
) -> Result<SpilledRecording> {
    let mut docs =
        engine::delivery::Documents { recording: true, spill: Some(spill), ..Default::default() };
    run_record(host, config, options, &mut docs, Some(writer))
}

/// Compact recording metadata extracted directly during evaluation without
/// serializing or parsing Appendix E.2/E.3/E.4 JSON documents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordingMeta {
    /// Loaded source modules in exact `source_inputs.sources` order: `(root, file)`.
    pub sources: Vec<(String, String)>,
    /// Hex MD5 digest of each loaded source module, 1:1 with `sources`.
    pub source_md5s: Vec<String>,
    /// External GDS input descriptors matching `source_inputs.external_gds`.
    pub external_gds: Vec<laylark_evidence::Value>,
    /// Netlist input descriptors matching `source_inputs.netlists`.
    pub netlists: Vec<laylark_evidence::Value>,
    /// Output generation indices matching `generations[*].gen_id` (`"gen:{n}"`).
    pub gen_ids: Vec<u64>,
    /// Output logical root identifiers matching `logical_roots[*].logical_root_id`.
    pub logical_roots: Vec<String>,
    /// Selected entry or single-cell target name (`report.entry.target`).
    pub entry_target: Option<String>,
    /// Whether technology connectivity rules were defined (`evidence.connectivity_md5.is_some()`).
    pub has_connectivity: bool,
    /// Declared logical netlists tolerated as missing under viewer preview mode.
    pub missing_netlists: Vec<MissingNetlist>,
}

/// A lightweight recording produced with selective Appendix E artifact generation.
/// When constructed with `ArtifactMask::GDS_ONLY`, `manifest`, `evidence`, and `report`
/// are `None` (0 bytes constructed) while `meta` and the binary sidecar remain complete.
#[derive(Debug)]
pub struct LightRecording {
    origins: Origins,
    integrity: integrity::Integrity,
    sidecar_store: Option<SpillStore>,
    pub generated: Generated,
    pub manifest: Option<laylark_evidence::StructureManifest>,
    pub evidence: Option<laylark_evidence::CheckEvidence>,
    pub report: Option<laylark_evidence::EvalReport>,
    pub sidecar: Vec<u8>,
    pub meta: RecordingMeta,
}

impl LightRecording {
    /// True when the sidecar container was spilled to a temporary file on disk.
    pub fn is_sidecar_spilled(&self) -> bool {
        self.sidecar_store.as_ref().is_some_and(SpillStore::is_spilled)
    }

    /// Total encoded byte length of the sidecar container (in RAM or on disk).
    pub fn sidecar_len(&self) -> u64 {
        match &self.sidecar_store {
            Some(store) => store.len(),
            None => self.sidecar.len() as u64,
        }
    }

    /// Bytes currently occupied on disk by the spilled sidecar (0 if in-memory).
    pub fn sidecar_disk_bytes(&self) -> u64 {
        self.sidecar_store.as_ref().map_or(0, SpillStore::disk_bytes)
    }

    /// Path of the temporary spill file when spilled to disk.
    pub fn sidecar_spill_path(&self) -> Option<&std::path::Path> {
        self.sidecar_store.as_ref().and_then(SpillStore::spill_path)
    }

    /// Borrow contiguous sidecar bytes if resident in RAM; `None` when spilled.
    pub fn sidecar_slice(&self) -> Option<&[u8]> {
        if self.sidecar_store.is_some() { None } else { Some(&self.sidecar) }
    }

    /// Borrow the underlying `SpillStore` when spilled to disk.
    pub fn sidecar_store(&self) -> Option<&SpillStore> {
        self.sidecar_store.as_ref()
    }

    /// Positional `ReadAt` view into the sidecar container (zero-copy in both modes).
    pub fn sidecar_source(&self) -> SidecarSource<'_> {
        match &self.sidecar_store {
            Some(store) => SidecarSource::Spilled(store),
            None => SidecarSource::Inline(&self.sidecar),
        }
    }

    /// Stream-compute the BLAKE3 hash of the complete sidecar container.
    pub fn sidecar_hash(&self) -> laylark_record::Result<laylark_record::Hash> {
        match &self.sidecar_store {
            Some(store) => store.hash(),
            None => Ok(laylark_record::Hash::of(&self.sidecar)),
        }
    }

    /// Materialize all sidecar bytes (for rare full-container export endpoints).
    pub fn read_sidecar_all(&self) -> laylark_record::Result<Vec<u8>> {
        match &self.sidecar_store {
            Some(store) => store.read_all(),
            None => Ok(self.sidecar.clone()),
        }
    }

    /// Stream the complete sidecar container to `writer` without loading spilled bytes into RAM.
    pub fn write_sidecar_to(&self, writer: &mut dyn std::io::Write) -> laylark_record::Result<()> {
        match &self.sidecar_store {
            Some(store) => {
                use laylark_record::blob::ReadAt;
                let total = store.len();
                let mut offset = 0u64;
                let mut buf = vec![0u8; 64 * 1024];
                while offset < total {
                    let want = usize::try_from((total - offset).min(buf.len() as u64))
                        .unwrap_or(buf.len());
                    let n = store.read_at(offset, &mut buf[..want])?;
                    if n == 0 {
                        return Err(laylark_record::RecordError::Format(
                            "truncated spilled sidecar",
                        ));
                    }
                    writer.write_all(&buf[..n])?;
                    offset += n as u64;
                }
                Ok(())
            }
            None => {
                writer.write_all(&self.sidecar)?;
                Ok(())
            }
        }
    }

    /// Streaming byte-for-byte sidecar equality across inline and spilled recordings.
    pub fn sidecar_eq(&self, other: &Self) -> laylark_record::Result<bool> {
        match (&self.sidecar_store, &other.sidecar_store) {
            (None, None) => Ok(self.sidecar == other.sidecar),
            (Some(a), Some(b)) => a.eq_store(b),
            (Some(a), None) => a.eq_slice(&other.sidecar),
            (None, Some(b)) => b.eq_slice(&self.sidecar),
        }
    }
}

/// Spill-capable recording with explicit delivery options (e.g. skipping redundant
/// `Generated::placements` construction while preserving full sidecar metadata).
pub fn record_spilled_with_options(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    spill: SpillConfig,
    delivery: DeliveryOptions,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<SpilledRecording> {
    let mut effective = options.clone();
    effective.cache = delivery.cache;
    effective.allow_missing_netlists |= delivery.allow_missing_netlists;
    let mut docs = engine::delivery::Documents {
        recording: true,
        artifacts: ArtifactMask::ALL,
        skip_placements: delivery.skip_placements,
        spill: Some(spill),
        ..Default::default()
    };
    run_record(host, config, &effective, &mut docs, writer)
}

/// Single-pass spill-capable lightweight recording honoring `delivery.artifacts`
/// (e.g. `ArtifactMask::GDS_ONLY` constructs 0 bytes of E.2/E.3/E.4 JSON while
/// retaining full binary `Sidecar` and compact `RecordingMeta`).
pub fn record_spilled_light(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    spill: SpillConfig,
    delivery: DeliveryOptions,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<LightRecording> {
    let mut effective = options.clone();
    effective.cache = delivery.cache;
    effective.allow_missing_netlists |= delivery.allow_missing_netlists;
    let mut docs = engine::delivery::Documents {
        recording: true,
        artifacts: delivery.artifacts,
        skip_placements: delivery.skip_placements,
        spill: Some(spill),
        ..Default::default()
    };
    run_record_light(host, config, loader::Mode::Generate(&effective), &mut docs, writer)
}

pub(crate) fn run_record_light(
    host: &dyn Host,
    config: &Config,
    mode: loader::Mode<'_>,
    docs: &mut engine::delivery::Documents,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<LightRecording> {
    let streamed = writer.is_some();
    let spill = docs.spill.clone();
    let skip_placements = docs.skip_placements;
    let artifacts = docs.artifacts;
    let (evaluation, output) = loader::run(
        host,
        config,
        &mut |_| true,
        &mut |_, _| {},
        mode,
        Some(docs),
        writer,
        spill.as_ref(),
    )?;
    let generated = generated(evaluation, output);
    let integrity = integrity::Integrity::new(
        &generated,
        docs.policy.ok_or(EvalError::Internal("missing record policy"))?,
        streamed,
        spill,
        skip_placements,
        artifacts,
    )?;
    let missing = || EvalError::Internal("incomplete recording");
    let (sidecar, sidecar_store) = match docs.record.take().ok_or_else(missing)? {
        engine::delivery::EncodedSidecar::Inline(bytes) => (bytes, None),
        engine::delivery::EncodedSidecar::Spilled(store) => (Vec::new(), Some(store)),
    };
    let meta = docs.meta.take().ok_or_else(missing)?;
    Ok(LightRecording {
        origins: std::mem::take(&mut docs.origins),
        generated,
        integrity,
        sidecar_store,
        manifest: docs.manifest.take(),
        evidence: docs.evidence.take(),
        report: docs.report.take(),
        sidecar,
        meta,
    })
}

fn run_record(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    docs: &mut engine::delivery::Documents,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<Recording> {
    let streamed = writer.is_some();
    let spill = docs.spill.clone();
    let skip_placements = docs.skip_placements;
    let (evaluation, output) = loader::run(
        host,
        config,
        &mut |_| true,
        &mut |_, _| {},
        loader::Mode::Generate(options),
        Some(docs),
        writer,
        spill.as_ref(),
    )?;
    let generated = generated(evaluation, output);
    let integrity = integrity::Integrity::new(
        &generated,
        docs.policy.ok_or(EvalError::Internal("missing record policy"))?,
        streamed,
        spill,
        skip_placements,
        ArtifactMask::ALL,
    )?;
    let missing = || EvalError::Internal("incomplete recording");
    let (sidecar, sidecar_store) = match docs.record.take().ok_or_else(missing)? {
        engine::delivery::EncodedSidecar::Inline(bytes) => (bytes, None),
        engine::delivery::EncodedSidecar::Spilled(store) => (Vec::new(), Some(store)),
    };
    let missing_netlists = docs.meta.take().map(|m| m.missing_netlists).unwrap_or_default();
    Ok(Recording {
        origins: std::mem::take(&mut docs.origins),
        generated,
        integrity,
        sidecar_store,
        manifest: docs.manifest.take().ok_or_else(missing)?,
        evidence: docs.evidence.take().ok_or_else(missing)?,
        report: docs.report.take().ok_or_else(missing)?,
        sidecar,
        missing_netlists,
    })
}

#[derive(Debug)]
pub enum ReplayError {
    Evaluation(EvalError),
    Mismatch,
}
/// Verified deterministic rerun against a host snapshot. The caller selects
/// cold evaluation or in-run reuse with GenerateOptions::cache. Reject stale
/// sources or any change of generation, declaration, routing or product bytes.
pub fn replay(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    previous: &Recording,
) -> std::result::Result<Recording, ReplayError> {
    previous.integrity.check(&previous.generated, host, config, options)?;
    let mut docs = engine::delivery::Documents {
        recording: true,
        spill: previous.integrity.spill.clone(),
        skip_placements: previous.integrity.skip_placements,
        ..Default::default()
    };
    let mut sink = std::io::sink();
    let writer =
        if previous.integrity.streamed { Some(&mut sink as &mut dyn std::io::Write) } else { None };
    let next =
        run_record(host, config, options, &mut docs, writer).map_err(ReplayError::Evaluation)?;
    verify(previous, &next)?;
    Ok(next)
}

/// Verified deterministic rerun of a `LightRecording`, inheriting its artifact mask,
/// spill settings, streaming mode, and placement options from `Integrity`.
pub fn replay_light(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    previous: &LightRecording,
) -> std::result::Result<LightRecording, ReplayError> {
    previous.integrity.check(&previous.generated, host, config, options)?;
    let mut docs = engine::delivery::Documents {
        recording: true,
        artifacts: previous.integrity.artifacts,
        spill: previous.integrity.spill.clone(),
        skip_placements: previous.integrity.skip_placements,
        ..Default::default()
    };
    let mut sink = std::io::sink();
    let writer =
        if previous.integrity.streamed { Some(&mut sink as &mut dyn std::io::Write) } else { None };
    let next = run_record_light(host, config, loader::Mode::Generate(options), &mut docs, writer)
        .map_err(ReplayError::Evaluation)?;
    verify_light(previous, &next)?;
    Ok(next)
}

fn verify(previous: &Recording, next: &Recording) -> std::result::Result<(), ReplayError> {
    let same_sidecar = previous.sidecar_eq(next).map_err(|_| ReplayError::Mismatch)?;
    if previous.generated.roots != next.generated.roots
        || previous.generated.structures != next.generated.structures
        || previous.generated.placements != next.generated.placements
        || !same_sidecar
        || (!previous.integrity.streamed && previous.generated.gds != next.generated.gds)
        || previous.generated.gds_md5 != next.generated.gds_md5
        || previous.generated.gds_length != next.generated.gds_length
        || previous.manifest != next.manifest
        || previous.evidence != next.evidence
        || previous.report != next.report
    {
        return Err(ReplayError::Mismatch);
    }
    Ok(())
}

fn verify_light(
    previous: &LightRecording,
    next: &LightRecording,
) -> std::result::Result<(), ReplayError> {
    let same_sidecar = previous.sidecar_eq(next).map_err(|_| ReplayError::Mismatch)?;
    if previous.generated.roots != next.generated.roots
        || previous.generated.structures != next.generated.structures
        || previous.generated.placements != next.generated.placements
        || !same_sidecar
        || (!previous.integrity.streamed && previous.generated.gds != next.generated.gds)
        || previous.generated.gds_md5 != next.generated.gds_md5
        || previous.generated.gds_length != next.generated.gds_length
        || previous.manifest != next.manifest
        || previous.evidence != next.evidence
        || previous.report != next.report
        || previous.meta != next.meta
    {
        return Err(ReplayError::Mismatch);
    }
    Ok(())
}

/// I-06 node, cold occurrence, half-open physical interval and both expected addresses.
pub struct TraceRequest {
    pub node: laylark_record::graph::NodeId,
    pub cold: u64,
    pub elements: std::ops::Range<u64>,
    pub expected: laylark_record::prov::RerunIdentity,
}

/// Rerun cold, retaining loop bindings and arguments at placements in the requested
/// generated occurrence. Reject stale recordings, wrong addresses and invalid ranges.
pub fn replay_interval(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    previous: &Recording,
    request: TraceRequest,
) -> std::result::Result<laylark_record::prov::CompleteProvenance, ReplayError> {
    previous.integrity.check(&previous.generated, host, config, options)?;
    let origins = previous.origins.0.get(&request.node).ok_or(ReplayError::Mismatch)?.clone();
    let mut docs = engine::delivery::Documents {
        recording: true,
        spill: previous.integrity.spill.clone(),
        skip_placements: previous.integrity.skip_placements,
        query: Some(Box::new(engine::delivery::Query::new(request, origins))),
        ..Default::default()
    };
    let mut sink = std::io::sink();
    let writer =
        if previous.integrity.streamed { Some(&mut sink as &mut dyn std::io::Write) } else { None };
    let next =
        run_record(host, config, options, &mut docs, writer).map_err(ReplayError::Evaluation)?;
    verify(previous, &next)?;
    docs.query.and_then(|q| q.answer).ok_or(ReplayError::Mismatch)
}

/// Rerun cold against a `LightRecording`, retaining loop bindings and arguments
/// at placements in the requested occurrence without reconstructing skipped JSON artifacts.
pub fn replay_interval_light(
    host: &dyn Host,
    config: &Config,
    options: &GenerateOptions,
    previous: &LightRecording,
    request: TraceRequest,
) -> std::result::Result<laylark_record::prov::CompleteProvenance, ReplayError> {
    previous.integrity.check(&previous.generated, host, config, options)?;
    let origins = previous.origins.0.get(&request.node).ok_or(ReplayError::Mismatch)?.clone();
    let mut docs = engine::delivery::Documents {
        recording: true,
        artifacts: previous.integrity.artifacts,
        spill: previous.integrity.spill.clone(),
        skip_placements: previous.integrity.skip_placements,
        query: Some(Box::new(engine::delivery::Query::new(request, origins))),
        ..Default::default()
    };
    let mut sink = std::io::sink();
    let writer =
        if previous.integrity.streamed { Some(&mut sink as &mut dyn std::io::Write) } else { None };
    let next = run_record_light(host, config, loader::Mode::Generate(options), &mut docs, writer)
        .map_err(ReplayError::Evaluation)?;
    verify_light(previous, &next)?;
    docs.query.and_then(|q| q.answer).ok_or(ReplayError::Mismatch)
}

// The L2 geometry and L3 layout hooks require owned, synchronous callbacks.
// They and the interpreter update the same job-local live/peak logical total.
#[derive(Clone, Default)]
struct SharedMem {
    live: u64,
    peak: u64,
}
#[derive(Clone, Default)]
struct SharedBytes(std::sync::Arc<std::sync::Mutex<SharedMem>>);
impl SharedBytes {
    fn charge(&self, bytes: u64, cap: u64) -> bool {
        let Ok(mut mem) = self.0.lock() else { return false };
        let Some(next) = mem.live.checked_add(bytes).filter(|&n| n <= cap) else { return false };
        mem.live = next;
        if next > mem.peak {
            mem.peak = next;
        }
        true
    }
    fn release(&self, bytes: u64) {
        if let Ok(mut mem) = self.0.lock() {
            mem.live = mem.live.saturating_sub(bytes);
        }
    }
    #[allow(dead_code)]
    fn live(&self) -> u64 {
        self.0.lock().map(|m| m.live).unwrap_or(0)
    }
    fn peak(&self) -> u64 {
        self.0.lock().map(|m| m.peak).unwrap_or(0)
    }
}
struct Budget<'a> {
    shared: SharedBytes,
    limits: Limits,
    usage: Usage,
    accept: &'a mut dyn FnMut(Usage) -> bool,
    depth: &'a Cell<u32>,
}

// Borrow only the run-local counter, leaving the budget available to nested calls.
struct DepthGuard<'a>(&'a Cell<u32>);

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

impl<'a> Budget<'a> {
    fn new(limits: Limits, accept: &'a mut dyn FnMut(Usage) -> bool, depth: &'a Cell<u32>) -> Self {
        Budget {
            shared: SharedBytes::default(),
            limits: limits.effective(),
            usage: Usage::default(),
            accept,
            depth,
        }
    }

    fn reserve(&mut self, bytes: u64) -> Result<()> {
        let (next_live, next_peak) = {
            let mem = self.shared.0.lock().map_err(|_| EvalError::Internal("job budget lock"))?;
            let next_live = mem.live.checked_add(bytes).ok_or_else(|| limit("memory"))?;
            (next_live, mem.peak.max(next_live))
        };
        if next_live > self.limits.memory_bytes {
            return Err(limit("memory"));
        }
        let proposed = Usage { memory_bytes: next_peak, ..self.usage };
        if !(self.accept)(proposed) {
            return Err(limit("memory"));
        }
        if !self.shared.charge(bytes, self.limits.memory_bytes) {
            return Err(limit("memory"));
        }
        self.usage.memory_bytes = self.shared.peak();
        Ok(())
    }

    fn release(&mut self, bytes: u64) {
        self.shared.release(bytes);
    }

    fn sync_peak(&mut self) {
        self.usage.memory_bytes = self.usage.memory_bytes.max(self.shared.peak());
    }

    fn step(&mut self) -> Result<()> {
        if self.usage.steps >= self.limits.steps {
            return Err(limit("steps"));
        }
        self.usage.steps += 1;
        Ok(())
    }

    fn enter(&self) -> Result<DepthGuard<'a>> {
        // One guard across mutually recursive imports, blocks and expressions.
        if self.depth.get() >= self.limits.depth {
            return Err(limit("depth"));
        }
        self.depth.set(self.depth.get() + 1);
        Ok(DepthGuard(self.depth))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // §3.6.2. A veto must not advance the committed counter. Local
    // exhaustion must not request any reservation from the session.
    #[test]
    fn reservation_is_atomic() {
        let mut proposed = Vec::new();
        let mut accept = |u: Usage| {
            proposed.push(u.memory_bytes);
            u.memory_bytes <= 7
        };
        let depth = Cell::new(0);
        let mut budget =
            Budget::new(Limits { memory_bytes: 10, ..Limits::default() }, &mut accept, &depth);
        budget.reserve(6).unwrap();
        assert!(budget.reserve(4).is_err());
        assert!(budget.reserve(u64::MAX).is_err());
        assert!(budget.reserve(5).is_err());
        budget.reserve(1).unwrap();
        assert_eq!(budget.usage.memory_bytes, 7);
        assert_eq!(proposed, [6, 10, 7]);
    }

    #[test]
    fn budget_tracks_live_and_monotonic_peak_across_release() {
        let mut accept = |_: Usage| true;
        let depth = Cell::new(0);
        let mut budget =
            Budget::new(Limits { memory_bytes: 100, ..Limits::default() }, &mut accept, &depth);
        budget.reserve(60).unwrap();
        assert_eq!(budget.shared.live(), 60);
        assert_eq!(budget.usage.memory_bytes, 60);
        budget.release(40);
        assert_eq!(budget.shared.live(), 20);
        assert_eq!(budget.usage.memory_bytes, 60);
        // Live is 20, so reserving 70 fits under 100 and raises peak to 90.
        budget.reserve(70).unwrap();
        assert_eq!(budget.shared.live(), 90);
        assert_eq!(budget.usage.memory_bytes, 90);
        // Reserving 20 more would exceed 100 live.
        assert!(budget.reserve(20).is_err());
        assert_eq!(budget.shared.live(), 90);
        assert_eq!(budget.usage.memory_bytes, 90);
    }

    #[test]
    fn effective_memory_ceiling_lifts_on_native_and_preserves_default() {
        assert_eq!(Limits::default().memory_bytes, 256 << 20);
        let large = Limits { memory_bytes: 8 << 30, ..Limits::default() }.effective();
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(large.memory_bytes, 8 << 30);
        #[cfg(target_arch = "wasm32")]
        assert_eq!(large.memory_bytes, 1 << 30);

        let huge = Limits { memory_bytes: u64::MAX, ..Limits::default() }.effective();
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(huge.memory_bytes, 1 << 36);
        #[cfg(target_arch = "wasm32")]
        assert_eq!(huge.memory_bytes, 1 << 30);
    }
}
