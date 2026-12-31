//! Dedicated single owner thread for the native Laylark 0.2 core.
//!
//! Mirrors `laylark-serve/src/session.rs` and `rnl/apps/desktop/src/core_thread.rs`:
//! - One owner thread (`laylark-core`, 64 MiB stack) owns `Budget`, active `Design`, and `Engine`.
//! - Never transfers a live `Engine`, `Design`, or `Lease` across threads.
//! - Switching or closing a design cleanly drops `Engine`, `Design`, all `Lease`s, and the old
//!   `Budget` before allocating a fresh `Budget` for the next design.
//! - Polls disk changes periodically via `Design::refresh` so external editor saves reload
//!   automatically while preserving view/selection state.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::assembly::{
    AssemblyPatch, ManifestAssembly, PathResolution, SessionAssembly, build_assembly_json,
    export_eval_config_json, resolve_path_netlists, valid_library_gds_paths,
};
use crate::settings::{PerformanceSettings, ResourceLibrary};
use crate::source_only::{EnvelopeSessionCtx, extract_envelope_entry_info};

use laylark_raster::engine::{Engine, Event, Plan, Progress, Publication};
use laylark_raster::{Budget, Error, Result as RasterResult};
use laylark_record::display::{Capabilities, VerifiedInputs};
use laylark_record::sidecar::Json;
use laylark_record::{Bounds, Layer};
#[cfg(test)]
use laylark_serve::envelope::RemoteFetcher;
use laylark_serve::envelope::{
    ApprovedHttpsFetcher, EnvelopeOptions, MAX_DOCUMENT_BYTES, OfflineFetcher, WorkspaceEnvelope,
    is_envelope_json,
};
use laylark_serve::{
    Design, DesignOptions, EntryError, EvaluationFailure, Feed, GdsCacheConfig, GdsDesign,
    GdsOptions, LayerEvent, LayerJob, LayerOutcome, LayerResult, OpenStage, PartialTile,
    PreparedDesign, PreparedGds, QueryInput, QuerySource, Response, Scene,
};
#[cfg(test)]
use laylark_view::budget::Class;
use laylark_view::budget::Usage;
use laylark_view::query::Need;
use laylark_view::session::control::{self, Command};
use laylark_view::session::{
    ALL_PLANES, Begin, Change, Invalidation, Key, Offer, SourceFile, VECTOR_KINDS, Viewport,
};
use serde::Serialize;

const DEFAULT_MEMORY_LIMIT: u64 = 1u64 << 30;
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const CLIPBOARD_ENVELOPE_PATH: &str = "clipboard://clipboard.json";

const OFFER: Offer = Offer {
    lldb_version: 1,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    filter_groups: true,
    electrical: Capabilities {
        connectivity: false,
        assertions: false,
        check_full: false,
    },
};

/// Reply returned by the core thread: raw UTF-8 JSON or zero-base64 binary bytes.
#[derive(Debug)]
pub enum CoreReply {
    Json(String),
    Binary(Vec<u8>),
}

/// Structured error serialized across IPC so `shells/desktop.js` matches `shells/serve.js`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreError {
    pub status: u16,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active_cleared: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored: Option<Box<OpenSummary>>,
}

impl CoreError {
    pub fn simple(status: u16, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            status,
            error: Some(message.clone()),
            message,
            diagnostics: None,
            active_cleared: false,
            restored: None,
        }
    }

    pub fn http(path: &str, status: u16) -> Self {
        Self {
            status,
            message: format!("{path} · HTTP {status}"),
            error: None,
            diagnostics: None,
            active_cleared: false,
            restored: None,
        }
    }

    pub fn to_ipc_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| self.message.clone())
    }
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Metadata describing the currently opened design or workspace.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenSummary {
    pub path: String,
    pub path_key: String,
    pub resolved_path: String,
    pub folder: String,
    pub display_name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_name: Option<String>,
}

/// User approval payload sent back from `#envelopeApproveModal` for a pending envelope.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeApproval {
    #[serde(default)]
    pub approved_origins: Vec<String>,
    #[serde(default)]
    pub envelope_sha256: Option<String>,
    #[serde(default)]
    pub approved_local: bool,
}

/// Return type of `open_target`: either a committed design summary or a pre-flight approval request
/// that leaves any currently active design untouched.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum OpenOutcome {
    Opened(OpenSummary),
    ApprovalRequired {
        #[serde(rename = "approvalRequired")]
        approval_required: bool,
        inspection: serde_json::Value,
    },
}

struct PendingEnvelope {
    path_key: String,
    bytes: Vec<u8>,
    envelope_sha256: String,
    opened_path: PathBuf,
    resolved_path: PathBuf,
    folder: PathBuf,
    display_name: String,
}

/// Non-blocking progress update emitted while opening a design or multi-GB GDS.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenProgress {
    pub open_id: u64,
    pub file_name: String,
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_cells: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_cells: Option<u64>,
    #[serde(default)]
    pub cache_hit: bool,
    pub indeterminate: bool,
}

/// Request descriptor for one layer in a parallel desktop render batch.
#[derive(Debug, Clone)]
pub struct ParallelLayerRequest {
    pub layer: Layer,
    pub bitmap: bool,
    pub prefer_vectors: bool,
    pub whole_scope: bool,
    pub preview_step: Option<u32>,
    pub covered_box: Option<Bounds>,
    pub focus_box: Option<Bounds>,
}

/// Encode a `LayerResult` into a zero-base64 binary packet for Tauri `Channel<InvokeResponseBody>`.
///
/// Header layout (16 bytes, little-endian):
/// - `0..4`: `index: u32`
/// - `4..8`: `kind: u32` (`0 = Ready`, `1 = Reduce`, `2 = Cancelled`, `3 = Error`, `4 = Unsupported`, `255 = Done`)
/// - `8..12`: `step: u32`
/// - `12..16`: `flags: u32` (`bit 0 = bitmap, bit 1 = streamed complete`)
/// - `16..`: raw LLDB bytes (`Ready`) or UTF-8 error text (`Error`, `Unsupported`)
pub fn encode_layer_packet(result: LayerResult) -> Vec<u8> {
    let idx = u32::try_from(result.index).unwrap_or(u32::MAX);
    let (kind, step, flags, payload): (u32, u32, u32, Vec<u8>) = match result.outcome {
        LayerOutcome::Ready { lldb, step, bitmap } => (
            0,
            step,
            u32::from(bitmap) | (u32::from(result.diagnostics.streamed_complete) << 1),
            lldb,
        ),
        LayerOutcome::Reduce => (1, 0, 0, Vec::new()),
        LayerOutcome::Cancelled => (2, 0, 0, Vec::new()),
        LayerOutcome::Error(msg) => (3, 0, 0, msg.into_bytes()),
        LayerOutcome::Unsupported => {
            let reason = result
                .diagnostics
                .unsupported
                .map(|(ordinal, reason)| format!("{reason} (element {ordinal})"))
                .unwrap_or_else(|| "Unsupported geometry".to_owned());
            (4, 0, 0, reason.into_bytes())
        }
    };
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(&idx.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&step.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

/// Kind 5 carries preview metadata after the common header. Grid::new validates i32 bounds.
pub fn encode_partial_packet(tile: PartialTile) -> Vec<u8> {
    let mut out = Vec::with_capacity(36 + tile.blocks_lldb.len());
    for n in [tile.index as u32, 5, tile.step, 1, tile.attempt] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    for n in tile.area.min.into_iter().chain(tile.area.max) {
        out.extend_from_slice(&(n as i32).to_le_bytes());
    }
    out.extend_from_slice(&tile.blocks_lldb);
    out
}

/// Summary returned alongside the existing ordered binary channel.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParallelBatchSummary {
    pub sent: usize,
    pub cancelled: bool,
    pub stats: BatchStats,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchStats {
    complete_vectors: Vec<usize>,
    tile_hits: usize,
    tile_misses: usize,
    page_hits: usize,
    page_rebuilds: usize,
    total_bytes: usize,
    max_batch_wait_ms: u64,
    first_unsupported: Option<UnsupportedLayer>,
    reduced_count: usize,
    elapsed_ms: u64,
    layers: Vec<LayerStats>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UnsupportedLayer {
    layer: [u16; 2],
    ordinal: Option<u64>,
    reason: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LayerStats {
    index: usize,
    layer: [u16; 2],
    requested_bitmap: bool,
    actual_bitmap: bool,
    actual_step: u32,
    approximate: bool,
    unique_pages: usize,
    expanded_parts: usize,
    page_rebuilds: usize,
    page_cache_hits: usize,
    payload_bytes: usize,
    reduce_reason: Option<&'static str>,
}

impl BatchStats {
    fn record(&mut self, r: &LayerResult) {
        let d = &r.diagnostics;
        if matches!(r.outcome, LayerOutcome::Unsupported) && self.first_unsupported.is_none() {
            self.first_unsupported = Some(UnsupportedLayer {
                layer: [r.layer.0, r.layer.1],
                ordinal: d.unsupported.map(|(n, _)| n),
                reason: d
                    .unsupported
                    .map_or("Unsupported geometry", |(_, reason)| reason),
            });
        }
        self.page_hits += d.page_cache_hits;
        if d.complete_vectors {
            self.complete_vectors.push(r.index);
        }
        self.tile_hits += d.tile_hits;
        self.tile_misses += d.tile_misses;
        self.page_rebuilds += d.page_rebuilds;
        self.total_bytes += d.payload_bytes;
        let reduced = matches!(r.outcome, LayerOutcome::Reduce);
        self.reduced_count += usize::from(reduced);
        // Include reductions and layers over the planner's bitmap or large-payload thresholds.
        if reduced
            || d.approximate
            || d.unique_pages > 32
            || d.expanded_parts > 256
            || d.payload_bytes >= 1 << 20
        {
            self.layers.push(LayerStats {
                index: r.index,
                layer: [r.layer.0, r.layer.1],
                requested_bitmap: d.requested_bitmap,
                actual_bitmap: d.actual_bitmap,
                actual_step: d.actual_step,
                approximate: d.approximate,
                unique_pages: d.unique_pages,
                expanded_parts: d.expanded_parts,
                page_rebuilds: d.page_rebuilds,
                page_cache_hits: d.page_cache_hits,
                payload_bytes: d.payload_bytes,
                reduce_reason: d.reduce_reason,
            });
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn process_memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut info = PROCESS_MEMORY_COUNTERS_EX::default();
    info.cb = std::mem::size_of_val(&info) as u32;
    // SAFETY: the pseudo-handle belongs to this process. EX has the base
    // counters prefix and cb describes the entire writable stack allocation.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            std::ptr::addr_of_mut!(info).cast(),
            info.cb,
        )
    };
    (ok != 0).then_some((info.WorkingSetSize as u64, info.PrivateUsage as u64))
}
#[cfg(not(windows))]
fn process_memory() -> Option<(u64, u64)> {
    None
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStats {
    process_working_set_bytes: Option<u64>,
    process_private_bytes: Option<u64>,
    page_entries_bytes: u64,
    page_chunks_bytes: u64,
    page_refs_bytes: u64,
    page_cache_hits: u64,
    page_cache_misses: u64,
    page_cache_rebuilds: u64,
    shared_cache_limit_bytes: u64,
    mask_cache_bytes: u64,
    tile_cache_bytes: u64,
    managed_used_bytes: u64,
    managed_limit_bytes: u64,
    page_cache_bytes: u64,
    page_cache_limit_bytes: u64,
    disk_cache_used_bytes: u64,
    disk_cache_max_bytes: u64,
    disk_cache_enabled: bool,
}

/// Ordered end-of-batch sentinel frame sent on the same `Channel` after all layer packets.
///
/// Header layout:
/// - `0..4`: `expected_count: u32`
/// - `4..8`: `kind: u32 = 255`
/// - `8..12`: `0`
/// - `12..16`: `flags: u32` (`bit 0 = cancelled`)
pub fn encode_done_packet(expected_count: usize, cancelled: bool) -> Vec<u8> {
    let count = u32::try_from(expected_count).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&255u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&u32::from(cancelled).to_le_bytes());
    out
}

type ProgressSink = Arc<dyn Fn(OpenProgress) + Send + Sync>;
struct LayerStream {
    stream_tiles: bool,
    tx: mpsc::SyncSender<LayerEvent>,
}
#[cfg(test)]
type BoxedFetcher = Arc<dyn RemoteFetcher + Send + Sync>;

struct SharedControl {
    memory_limit_bytes: AtomicU64,
    perf: Mutex<PerformanceSettings>,
    resource_library: Mutex<ResourceLibrary>,
    default_cache_dir: Mutex<Option<PathBuf>>,
    cancelled_render_token: AtomicU64,
    active_render_cancel: Mutex<Option<(u64, Arc<AtomicBool>)>>,
    text_seq: AtomicU64,
    active_text_cancel: Mutex<Option<(u64, Arc<AtomicBool>)>>,
    open_seq: AtomicU64,
    current_open_cancel: Mutex<Option<Arc<AtomicBool>>>,
    progress_sink: Mutex<Option<ProgressSink>>,
    pending_envelope: Mutex<Option<PendingEnvelope>>,
    clipboard_temp_dirs: Mutex<Vec<PathBuf>>,
}

impl SharedControl {
    fn new(memory_limit: u64) -> Self {
        Self {
            memory_limit_bytes: AtomicU64::new(memory_limit),
            perf: Mutex::new(PerformanceSettings::default()),
            resource_library: Mutex::new(ResourceLibrary::default()),
            default_cache_dir: Mutex::new(None),
            cancelled_render_token: AtomicU64::new(0),
            active_render_cancel: Mutex::new(None),
            text_seq: AtomicU64::new(0),
            active_text_cancel: Mutex::new(None),
            open_seq: AtomicU64::new(0),
            current_open_cancel: Mutex::new(None),
            progress_sink: Mutex::new(None),
            pending_envelope: Mutex::new(None),
            clipboard_temp_dirs: Mutex::new(Vec::new()),
        }
    }

    fn current_resource_library(&self) -> ResourceLibrary {
        self.resource_library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn write_clipboard_lyk(&self, text: &str, open_id: u64) -> Result<(PathBuf, PathBuf), CoreError> {
        use std::io::Write as _;
        let pid = std::process::id();
        let mut dir = None;
        for attempt in 0..64u32 {
            let candidate = std::env::temp_dir().join(format!(
                "laylark-viewer-clipboard-{pid}-{open_id}-{attempt}"
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    dir = Some(candidate);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(CoreError::simple(
                        500,
                        format!("Failed to create temporary clipboard directory: {e}"),
                    ));
                }
            }
        }
        let dir = dir.ok_or_else(|| {
            CoreError::simple(
                500,
                "Failed to allocate a unique temporary clipboard directory.",
            )
        })?;
        let file = dir.join("clipboard.lyk");
        let write_res = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
            .and_then(|mut f| f.write_all(text.as_bytes()));
        if let Err(e) = write_res {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(CoreError::simple(
                500,
                format!("Failed to write clipboard.lyk: {e}"),
            ));
        }
        if let Ok(mut dirs) = self.clipboard_temp_dirs.lock() {
            dirs.push(dir.clone());
        }
        Ok((dir, file))
    }

    fn remove_clipboard_temp_dir(&self, dir: &Path) {
        if let Ok(mut dirs) = self.clipboard_temp_dirs.lock() {
            dirs.retain(|d| d.as_path() != dir);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    fn prune_clipboard_temp_dirs(&self, keep: Option<&Path>) {
        let stale = if let Ok(mut dirs) = self.clipboard_temp_dirs.lock() {
            let mut removed = Vec::new();
            dirs.retain(|d| {
                if keep.is_some_and(|k| k == d.as_path()) {
                    true
                } else {
                    removed.push(d.clone());
                    false
                }
            });
            removed
        } else {
            Vec::new()
        };
        for d in stale {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    fn clear_pending_envelope(&self) {
        if let Ok(mut guard) = self.pending_envelope.lock() {
            *guard = None;
        }
    }

    fn stage_pending_envelope(&self, pending: PendingEnvelope) {
        if let Ok(mut guard) = self.pending_envelope.lock() {
            *guard = Some(pending);
        }
    }

    fn take_matching_pending_envelope(
        &self,
        path_key: &str,
        expected_sha256: &str,
    ) -> Option<PendingEnvelope> {
        let mut guard = self.pending_envelope.lock().ok()?;
        let pending = guard.take()?;
        if pending.path_key == path_key && pending.envelope_sha256 == expected_sha256 {
            Some(pending)
        } else {
            None
        }
    }

    fn memory_limit(&self) -> u64 {
        self.memory_limit_bytes.load(Ordering::Relaxed)
    }

    // Session storage keeps its original leases. Each RGBA request has
    // independent worker budgets and can use the newly configured ceiling.
    fn rgba_memory(&self, managed: u64, mailbox: u64) -> u64 {
        let free = self
            .memory_limit()
            .saturating_sub(managed)
            .saturating_sub(mailbox);
        free.saturating_sub((free / 8).min(32 << 20))
    }

    fn current_perf(&self) -> PerformanceSettings {
        self.perf.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn gds_cache_config(&self, perf: &PerformanceSettings) -> Option<GdsCacheConfig> {
        if !perf.disk_cache_enabled {
            return None;
        }
        Some(GdsCacheConfig {
            dir: self.cache_dir(perf)?,
            max_bytes: perf.disk_cache_max_bytes(),
        })
    }

    fn cache_dir(&self, perf: &PerformanceSettings) -> Option<PathBuf> {
        perf.disk_cache_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                self.default_cache_dir
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            })
    }

    fn is_render_cancelled(&self, token: Option<u64>) -> bool {
        token.is_some_and(|t| t <= self.cancelled_render_token.load(Ordering::Relaxed))
    }

    fn emit_progress(&self, progress: OpenProgress) {
        let sink = self
            .progress_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(sink) = sink {
            sink(progress);
        }
    }
}

fn map_open_stage(stage: OpenStage) -> &'static str {
    match stage {
        OpenStage::CheckingCache => "checking_cache",
        OpenStage::Digesting => "hashing",
        OpenStage::Indexing => "indexing",
        OpenStage::Scanning => "scanning",
        OpenStage::BuildingGraph => "building",
        OpenStage::WritingCache => "writing_cache",
        OpenStage::Ready => "ready",
    }
}

/// Verified GDS export payload returned only when the recording is clean and non-stale.
#[derive(Debug)]
pub struct ExportPayload {
    pub bytes: Vec<u8>,
    pub suggested_name: String,
    pub default_dir: PathBuf,
}

/// Snapshot of active budget charges (for unit tests).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetStats {
    pub active: bool,
    pub generation_id: u64,
    pub limit: u64,
    pub pinned: u64,
    pub decoded: u64,
    pub scratch: u64,
    pub transfer: u64,
    pub display: u64,
}

#[derive(Debug, Clone)]
enum TargetKind {
    File {
        entry: PathBuf,
        workspace_root: Option<PathBuf>,
    },
    Config {
        file: PathBuf,
    },
    MultiLykFolder {
        folder: PathBuf,
        files: Vec<PathBuf>,
    },
    Envelope {
        bytes: Vec<u8>,
    },
    Gds {
        file: PathBuf,
    },
}

#[derive(Debug, Clone)]
struct ResolvedTarget {
    kind: TargetKind,
    opened_path: PathBuf,
    resolved_path: PathBuf,
    folder: PathBuf,
    display_name: String,
    kind_label: &'static str,
}

impl ResolvedTarget {
    fn summary(&self, entry_name: Option<String>) -> OpenSummary {
        let path = self.opened_path.to_string_lossy().into_owned();
        let path_key = crate::settings::normalize_path_key(&path);
        OpenSummary {
            path,
            path_key,
            resolved_path: self.resolved_path.to_string_lossy().into_owned(),
            folder: self.folder.to_string_lossy().into_owned(),
            display_name: self.display_name.clone(),
            kind: self.kind_label.to_string(),
            entry_name,
        }
    }
}

fn is_ext_ci(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn is_gds_path(path: &Path) -> bool {
    is_ext_ci(path, "gds") || is_ext_ci(path, "gdsii") || is_ext_ci(path, "gds2")
}

fn read_bounded_json(path: &Path) -> Result<Vec<u8>, CoreError> {
    let label = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let meta = std::fs::metadata(path)
        .map_err(|e| CoreError::simple(400, format!("Cannot read {label}: {e}")))?;
    if !meta.is_file() || meta.len() > MAX_DOCUMENT_BYTES {
        return Err(CoreError::simple(
            400,
            format!("{label} exceeds maximum JSON document size."),
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| CoreError::simple(400, format!("Cannot read {label}: {e}")))?
        .take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CoreError::simple(400, format!("Cannot read {label}: {e}")))?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(CoreError::simple(
            400,
            format!("{label} exceeds maximum JSON document size."),
        ));
    }
    Ok(bytes)
}

fn validate_json_object(label: &str, bytes: &[u8]) -> Result<(), CoreError> {
    let parsed: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| CoreError::simple(400, format!("Invalid JSON in {label}: {e}")))?;
    if !parsed.is_object() {
        return Err(CoreError::simple(
            400,
            format!("Invalid eval config {label}: expected a JSON object."),
        ));
    }
    Ok(())
}

fn validate_json_config(path: &Path) -> Result<(), CoreError> {
    let label = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let bytes = read_bounded_json(path)?;
    validate_json_object(&label, &bytes)
}

/// Resolve a user-supplied file or workspace folder path before touching the active session.
fn resolve_target(input: &Path) -> Result<ResolvedTarget, CoreError> {
    let abs = std::path::absolute(input)
        .map_err(|e| CoreError::simple(400, format!("Invalid path {}: {e}", input.display())))?;
    let meta = std::fs::metadata(&abs)
        .map_err(|e| CoreError::simple(404, format!("Cannot access {}: {e}", abs.display())))?;

    if meta.is_dir() {
        let folder_name = abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| abs.to_string_lossy().into_owned());

        let config = abs.join("eval-config.json");
        if config.is_file() {
            validate_json_config(&config)?;
            return Ok(ResolvedTarget {
                kind: TargetKind::Config {
                    file: config.clone(),
                },
                opened_path: abs.clone(),
                resolved_path: config,
                folder: abs,
                display_name: folder_name,
                kind_label: "folder",
            });
        }

        let main_lyk = abs.join("main.lyk");
        if main_lyk.is_file() {
            return Ok(ResolvedTarget {
                kind: TargetKind::File {
                    entry: main_lyk.clone(),
                    workspace_root: Some(abs.clone()),
                },
                opened_path: abs.clone(),
                resolved_path: main_lyk,
                folder: abs,
                display_name: folder_name,
                kind_label: "folder",
            });
        }

        let mut lyk_files: Vec<PathBuf> = std::fs::read_dir(&abs)
            .map_err(|e| {
                CoreError::simple(500, format!("Cannot read folder {}: {e}", abs.display()))
            })?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && is_ext_ci(p, "lyk"))
            .collect();
        lyk_files.sort();

        if lyk_files.len() == 1 {
            let entry = lyk_files.pop().unwrap();
            let name = entry
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(folder_name);
            return Ok(ResolvedTarget {
                kind: TargetKind::File {
                    entry: entry.clone(),
                    workspace_root: Some(abs.clone()),
                },
                opened_path: abs.clone(),
                resolved_path: entry,
                folder: abs,
                display_name: name,
                kind_label: "folder",
            });
        }

        if lyk_files.len() > 1 {
            let first = lyk_files[0].clone();
            return Ok(ResolvedTarget {
                kind: TargetKind::MultiLykFolder {
                    folder: abs.clone(),
                    files: lyk_files,
                },
                opened_path: abs.clone(),
                resolved_path: first,
                folder: abs,
                display_name: folder_name,
                kind_label: "folder",
            });
        }

        return Err(CoreError::simple(
            400,
            format!(
                "Folder {} contains no eval-config.json or .lyk file.",
                abs.display()
            ),
        ));
    }

    if !meta.is_file() {
        return Err(CoreError::simple(
            400,
            format!("Unsupported path: {}", abs.display()),
        ));
    }

    let folder = abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let file_name = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| abs.to_string_lossy().into_owned());

    if is_ext_ci(&abs, "json") {
        let bytes = read_bounded_json(&abs)?;
        if is_envelope_json(&bytes) {
            return Ok(ResolvedTarget {
                kind: TargetKind::Envelope { bytes },
                opened_path: abs.clone(),
                resolved_path: abs,
                folder,
                display_name: file_name,
                kind_label: "envelope",
            });
        }
        validate_json_object(&file_name, &bytes)?;
        let display_name = if file_name.eq_ignore_ascii_case("eval-config.json") {
            folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(file_name)
        } else {
            file_name
        };
        Ok(ResolvedTarget {
            kind: TargetKind::Config { file: abs.clone() },
            opened_path: abs.clone(),
            resolved_path: abs,
            folder,
            display_name,
            kind_label: "config",
        })
    } else if is_ext_ci(&abs, "lyk") {
        Ok(ResolvedTarget {
            kind: TargetKind::File {
                entry: abs.clone(),
                workspace_root: None,
            },
            opened_path: abs.clone(),
            resolved_path: abs,
            folder,
            display_name: file_name,
            kind_label: "file",
        })
    } else if is_gds_path(&abs) {
        Ok(ResolvedTarget {
            kind: TargetKind::Gds { file: abs.clone() },
            opened_path: abs.clone(),
            resolved_path: abs,
            folder,
            display_name: file_name,
            kind_label: "gds",
        })
    } else {
        Err(CoreError::simple(
            400,
            format!(
                "Unsupported file {}. Open a .lyk source file, .gds layout file, eval-config.json, or workspace folder.",
                file_name
            ),
        ))
    }
}

pub(crate) fn format_open_error(err: io::Error) -> CoreError {
    if err.kind() == io::ErrorKind::Interrupted {
        return cancelled_open_error();
    }
    match err.downcast::<EvaluationFailure>() {
        Ok(failure) => match &failure.0 {
            laylark_eval::EvalError::Diagnostic(diag) => {
                let parsed = failure
                    .diagnostic_json()
                    .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
                    .or_else(|| {
                        let json =
                            laylark_diag::render::to_json(diag, &laylark_diag::render::PlainSources);
                        serde_json::from_str::<serde_json::Value>(&json).ok()
                    });
                let msg = format!("{} · {}", diag.code, diag.message);
                CoreError {
                    status: 422,
                    message: msg.clone(),
                    error: Some(msg),
                    diagnostics: parsed.map(|v| vec![v]),
                    active_cleared: false,
                    restored: None,
                }
            }
            other => CoreError::simple(422, format!("Evaluation failed: {other:?}")),
        },
        Err(other) => CoreError::simple(400, format!("Failed to open design: {other}")),
    }
}

enum ActiveDesign<'a> {
    Laylark(Box<Design<'a>>),
    Gds(Box<GdsDesign<'a>>),
    SourceOnly(Box<crate::source_only::SourceOnlyDesign>),
}

impl Scene for ActiveDesign<'_> {
    fn query_input(&self) -> Option<QueryInput<'_>> {
        match self {
            Self::Laylark(d) => d.query_input(),
            Self::Gds(d) => d.query_input(),
            Self::SourceOnly(_) => None,
        }
    }

    fn readonly_gds(&self) -> bool {
        match self {
            Self::Laylark(d) => d.readonly_gds(),
            Self::Gds(d) => d.readonly_gds(),
            Self::SourceOnly(_) => false,
        }
    }

    fn query_sidecar(&self) -> Option<&[u8]> {
        match self {
            Self::Laylark(d) => d.query_sidecar(),
            Self::Gds(d) => d.query_sidecar(),
            Self::SourceOnly(_) => None,
        }
    }

    fn query_source(&mut self) -> Option<QuerySource<'_>> {
        match self {
            Self::Laylark(d) => d.query_source(),
            Self::Gds(d) => d.query_source(),
            Self::SourceOnly(_) => None,
        }
    }

    fn poll(&mut self) -> bool {
        match self {
            Self::Laylark(d) => d.poll(),
            Self::Gds(d) => d.poll(),
            Self::SourceOnly(_) => false,
        }
    }

    fn verified_inputs(&self) -> VerifiedInputs {
        match self {
            Self::Laylark(d) => d.verified_inputs(),
            Self::Gds(d) => d.verified_inputs(),
            Self::SourceOnly(_) => VerifiedInputs::default(),
        }
    }

    fn refresh(
        &mut self,
        force: bool,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> RasterResult<()>,
    ) -> RasterResult<bool> {
        match self {
            Self::Laylark(d) => d.refresh(force, publish),
            Self::Gds(d) => d.refresh(force, publish),
            Self::SourceOnly(_) => Ok(false),
        }
    }

    fn select_entry(
        &mut self,
        body: &[u8],
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> RasterResult<()>,
    ) -> Result<(), EntryError> {
        match self {
            Self::Laylark(d) => d.select_entry(body, publish),
            Self::Gds(d) => d.select_entry(body, publish),
            Self::SourceOnly(_) => Err(EntryError::Rejected(409)),
        }
    }

    fn status(&mut self, latest: Option<&str>) -> Result<Response<'_>, u16> {
        match self {
            Self::Laylark(d) => d.status(latest),
            Self::Gds(d) => d.status(latest),
            Self::SourceOnly(d) => Ok(Response::Json(d.status_json())),
        }
    }

    fn affects(&self, files: &[SourceFile<'_>]) -> RasterResult<bool> {
        match self {
            Self::Laylark(d) => d.affects(files),
            Self::Gds(d) => d.affects(files),
            Self::SourceOnly(_) => Ok(true),
        }
    }

    fn invalidate(&mut self) -> RasterResult<()> {
        match self {
            Self::Laylark(d) => d.invalidate(),
            Self::Gds(d) => d.invalidate(),
            Self::SourceOnly(_) => Ok(()),
        }
    }

    fn request(&mut self, path: &str, body: &[u8]) -> Result<Response<'_>, u16> {
        match self {
            Self::Laylark(d) => d.request(path, body),
            Self::Gds(d) => d.request(path, body),
            Self::SourceOnly(d) => d.handle_request(path, body),
        }
    }

    fn prepare(&mut self, begin: Begin, view: Viewport) -> RasterResult<(Plan<'_>, &mut dyn Feed)> {
        match self {
            Self::Laylark(d) => d.prepare(begin, view),
            Self::Gds(d) => d.prepare(begin, view),
            Self::SourceOnly(_) => Err(Error::Stale),
        }
    }
}

// The owner remains the serialized query/control lane. No mutable
// ticket, budget lease or live view is transferred to raster workers.
struct RenderTask {
    cancel: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}
impl Drop for RenderTask {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct PreparedAssemblyMeta {
    manifest: ManifestAssembly,
    assembly: SessionAssembly,
    path_res: PathResolution,
    envelope_ctx: Option<EnvelopeSessionCtx>,
}

struct ActiveSession<'a> {
    // Drop the worker before releasing any of the snapshot's leases.
    task: Option<RenderTask>,
    rgba: Arc<laylark_serve::RgbaEngines>,
    target: ResolvedTarget,
    entry_name: Option<String>,
    manifest: Option<ManifestAssembly>,
    assembly: SessionAssembly,
    path_res: PathResolution,
    envelope_ctx: Option<EnvelopeSessionCtx>,
    budget: &'a Budget<'a>,
    design: ActiveDesign<'a>,
    engine: Option<Engine<'a>>,
    latest: Option<String>,
    accepted: (u64, u64),
}

enum PreparedCandidate {
    Laylark(Box<PreparedDesign>),
    Gds(Box<PreparedGds>),
    SourceOnly(Box<crate::source_only::SourceOnlyDesign>),
}

enum PreparedStep {
    Ready(PreparedCandidate, Option<String>, Option<PreparedAssemblyMeta>),
    ApprovalRequired(serde_json::Value),
}

fn read_entry_text_for_manifest(
    target: &ResolvedTarget,
    manifest: &ManifestAssembly,
) -> Option<String> {
    match &target.kind {
        TargetKind::File {
            entry,
            workspace_root,
        } => {
            if let Some(ws) = workspace_root.as_deref()
                && let Ok(rel) = entry.strip_prefix(ws)
                && let Some(rel_str) = rel.to_str()
            {
                let norm = rel_str.replace(std::path::MAIN_SEPARATOR, "/");
                let safe = crate::source_only::resolve_relative_safe(ws, &norm)?;
                return crate::source_only::read_regular_utf8_file(&safe)
                    .ok()
                    .map(|(text, _, _)| text);
            }
            crate::source_only::read_regular_utf8_file(entry)
                .ok()
                .map(|(text, _, _)| text)
        }
        TargetKind::Config { .. } => {
            let root_dir = manifest.entry_root_disk_dir()?;
            let safe = crate::source_only::resolve_relative_safe(&root_dir, &manifest.entry_file)?;
            crate::source_only::read_regular_utf8_file(&safe)
                .ok()
                .map(|(text, _, _)| text)
        }
        TargetKind::Envelope { bytes } => extract_envelope_entry_info(bytes).0,
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_candidate(
    target: &ResolvedTarget,
    entry_name: Option<String>,
    approval: Option<EnvelopeApproval>,
    #[cfg(test)] fetcher_override: Option<BoxedFetcher>,
    open_id: u64,
    cancel: Option<Arc<AtomicBool>>,
    memory_limit: u64,
    shared: &Arc<SharedControl>,
) -> Result<PreparedStep, CoreError> {
    let library = shared.current_resource_library();
    match &target.kind {
        TargetKind::File {
            entry,
            workspace_root,
        } => {
            shared.clear_pending_envelope();
            let clipboard = target.kind_label == "clipboard";
            let manifest = ManifestAssembly::for_file(
                entry,
                workspace_root.as_deref(),
                entry_name.clone(),
                clipboard,
            );
            let session_asm = SessionAssembly::default();
            let entry_text = read_entry_text_for_manifest(target, &manifest);
            let path_res = resolve_path_netlists(
                &manifest,
                &session_asm,
                &library,
                entry_text.as_deref(),
                None,
                entry_name.as_deref(),
            );
            let extra_gds_search_paths = valid_library_gds_paths(&manifest, &library);
            let options = DesignOptions {
                entry_name: entry_name.clone(),
                workspace_root: workspace_root.clone(),
                netlist_map: path_res.unique_netlists.clone(),
                netlist_constraints: path_res.unique_constraints.clone(),
                extra_gds_search_paths,
                allow_missing_netlists: true,
                checker: Some(laylark_serve::offline_checker!(laylark_check)),
                ..DesignOptions::default()
            };
            match PreparedDesign::open(entry.clone(), options) {
                Ok(d) => Ok(PreparedStep::Ready(
                    PreparedCandidate::Laylark(Box::new(d)),
                    entry_name,
                    Some(PreparedAssemblyMeta {
                        manifest,
                        assembly: session_asm,
                        path_res,
                        envelope_ctx: None,
                    }),
                )),
                Err(err) => {
                    let core_err = format_open_error(err);
                    if core_err.status == 499 {
                        return Err(core_err);
                    }
                    let src = crate::source_only::SourceOnlyDesign::from_file(
                        entry.clone(),
                        workspace_root.clone(),
                        entry_name.clone(),
                        clipboard,
                        manifest.clone(),
                        session_asm.clone(),
                        library,
                        core_err,
                    )?;
                    let meta = PreparedAssemblyMeta {
                        manifest: src.manifest.clone(),
                        assembly: src.assembly.clone(),
                        path_res: src.path_res.clone(),
                        envelope_ctx: None,
                    };
                    Ok(PreparedStep::Ready(
                        PreparedCandidate::SourceOnly(Box::new(src)),
                        entry_name,
                        Some(meta),
                    ))
                }
            }
        }
        TargetKind::Config { file } => {
            shared.clear_pending_envelope();
            let manifest = ManifestAssembly::from_config_file(file, entry_name.clone());
            let session_asm = SessionAssembly::default();
            let entry_text = read_entry_text_for_manifest(target, &manifest);
            let path_res = resolve_path_netlists(
                &manifest,
                &session_asm,
                &library,
                entry_text.as_deref(),
                None,
                entry_name.as_deref(),
            );
            let extra_gds_search_paths = valid_library_gds_paths(&manifest, &library);
            let options = DesignOptions {
                entry_name: entry_name.clone(),
                netlist_map: path_res.unique_netlists.clone(),
                netlist_constraints: path_res.unique_constraints.clone(),
                extra_gds_search_paths,
                allow_missing_netlists: true,
                checker: Some(laylark_serve::offline_checker!(laylark_check)),
                ..DesignOptions::default()
            };
            match PreparedDesign::open_config(file.clone(), options) {
                Ok(d) => Ok(PreparedStep::Ready(
                    PreparedCandidate::Laylark(Box::new(d)),
                    entry_name,
                    Some(PreparedAssemblyMeta {
                        manifest,
                        assembly: session_asm,
                        path_res,
                        envelope_ctx: None,
                    }),
                )),
                Err(err) => {
                    let core_err = format_open_error(err);
                    if core_err.status == 499 {
                        return Err(core_err);
                    }
                    let src = crate::source_only::SourceOnlyDesign::from_config(
                        file.clone(),
                        entry_name.clone(),
                        manifest.clone(),
                        session_asm.clone(),
                        library,
                        core_err,
                    )?;
                    let meta = PreparedAssemblyMeta {
                        manifest: src.manifest.clone(),
                        assembly: src.assembly.clone(),
                        path_res: src.path_res.clone(),
                        envelope_ctx: None,
                    };
                    Ok(PreparedStep::Ready(
                        PreparedCandidate::SourceOnly(Box::new(src)),
                        entry_name,
                        Some(meta),
                    ))
                }
            }
        }
        TargetKind::MultiLykFolder { folder, files } => {
            shared.clear_pending_envelope();
            let src = crate::source_only::SourceOnlyDesign::from_multi_lyk_folder(
                folder.clone(),
                files,
                library,
            )?;
            let meta = PreparedAssemblyMeta {
                manifest: src.manifest.clone(),
                assembly: src.assembly.clone(),
                path_res: src.path_res.clone(),
                envelope_ctx: None,
            };
            Ok(PreparedStep::Ready(
                PreparedCandidate::SourceOnly(Box::new(src)),
                None,
                Some(meta),
            ))
        }
        TargetKind::Envelope { bytes } => {
            let path_key =
                crate::settings::normalize_path_key(&target.opened_path.to_string_lossy());
            if approval.is_none() {
                shared.clear_pending_envelope();
            }
            let effective_bytes = bytes.clone();
            let cancel_ref = cancel.as_deref();

            let env = WorkspaceEnvelope::parse(&effective_bytes).map_err(format_open_error)?;
            let inspection = env.inspect();
            let manifest = ManifestAssembly::from_envelope_bytes(&effective_bytes);
            let session_asm = SessionAssembly::default();
            let (env_entry_text, env_entry_files) = extract_envelope_entry_info(&effective_bytes);
            let path_res = resolve_path_netlists(
                &manifest,
                &session_asm,
                &library,
                env_entry_text.as_deref(),
                Some(&env_entry_files),
                manifest.entry_name.as_deref(),
            );
            let design_options = DesignOptions {
                netlist_map: path_res.unique_netlists.clone(),
                netlist_constraints: path_res.unique_constraints.clone(),
                allow_missing_netlists: true,
                checker: Some(laylark_serve::offline_checker!(laylark_check)),
                ..DesignOptions::default()
            };

            if !inspection.has_remote {
                shared.clear_pending_envelope();
                let env_opts = EnvelopeOptions {
                    allow_remote: false,
                    ..EnvelopeOptions::default()
                };
                let ctx = EnvelopeSessionCtx {
                    bytes: effective_bytes.clone(),
                    env_opts: env_opts.clone(),
                    approved_origins: BTreeSet::new(),
                    entry_files: env_entry_files,
                };
                match PreparedDesign::open_envelope_with_fetcher_cancel(
                    &effective_bytes,
                    design_options,
                    env_opts,
                    &OfflineFetcher,
                    cancel_ref,
                ) {
                    Ok(d) => {
                        return Ok(PreparedStep::Ready(
                            PreparedCandidate::Laylark(Box::new(d)),
                            None,
                            Some(PreparedAssemblyMeta {
                                manifest,
                                assembly: session_asm,
                                path_res,
                                envelope_ctx: Some(ctx),
                            }),
                        ));
                    }
                    Err(err) => {
                        let core_err = format_open_error(err);
                        if core_err.status == 422 {
                            let src = crate::source_only::SourceOnlyDesign::from_envelope(
                                ctx.clone(),
                                manifest.clone(),
                                session_asm.clone(),
                                library,
                                core_err,
                            )?;
                            let meta = PreparedAssemblyMeta {
                                manifest: src.manifest.clone(),
                                assembly: src.assembly.clone(),
                                path_res: src.path_res.clone(),
                                envelope_ctx: Some(ctx),
                            };
                            return Ok(PreparedStep::Ready(
                                PreparedCandidate::SourceOnly(Box::new(src)),
                                None,
                                Some(meta),
                            ));
                        }
                        return Err(core_err);
                    }
                }
            }

            let Some(appr) = approval else {
                // Stage exact raw bytes + digest + target metadata BEFORE reading any local files or making any network calls.
                let inspection_json: serde_json::Value =
                    serde_json::from_str(&inspection.to_json()).map_err(|e| {
                        CoreError::simple(500, format!("Inspection JSON error: {e}"))
                    })?;
                shared.stage_pending_envelope(PendingEnvelope {
                    path_key,
                    bytes: effective_bytes,
                    envelope_sha256: inspection.envelope_sha256,
                    opened_path: target.opened_path.clone(),
                    resolved_path: target.resolved_path.clone(),
                    folder: target.folder.clone(),
                    display_name: target.display_name.clone(),
                });
                return Ok(PreparedStep::ApprovalRequired(inspection_json));
            };

            if appr.envelope_sha256.as_deref() != Some(inspection.envelope_sha256.as_str()) {
                return Err(CoreError::simple(
                    409,
                    "Envelope digest mismatch; please reopen and re-approve.",
                ));
            }
            if inspection.has_local && !appr.approved_local {
                return Err(CoreError::simple(
                    403,
                    "Local directory access not approved.",
                ));
            }
            let approved_set: BTreeSet<String> = appr.approved_origins.iter().cloned().collect();
            for required in &inspection.remote_origins {
                if !approved_set.contains(required) {
                    return Err(CoreError::simple(
                        403,
                        format!("Remote origin not approved: {required}"),
                    ));
                }
            }
            let env_opts = EnvelopeOptions {
                allow_remote: true,
                allowed_origins: approved_set.iter().cloned().collect(),
                max_remote_bytes: 8 << 20,
            };
            let ctx = EnvelopeSessionCtx {
                bytes: effective_bytes.clone(),
                env_opts: env_opts.clone(),
                approved_origins: approved_set.clone(),
                entry_files: env_entry_files,
            };
            #[cfg(test)]
            let prepared = if let Some(custom) = fetcher_override {
                PreparedDesign::open_envelope_with_fetcher_cancel(
                    &effective_bytes,
                    design_options,
                    env_opts,
                    custom.as_ref(),
                    cancel_ref,
                )
            } else {
                let fetcher = ApprovedHttpsFetcher::new(approved_set);
                PreparedDesign::open_envelope_with_fetcher_cancel(
                    &effective_bytes,
                    design_options,
                    env_opts,
                    &fetcher,
                    cancel_ref,
                )
            };
            #[cfg(not(test))]
            let prepared = {
                let fetcher = ApprovedHttpsFetcher::new(approved_set);
                PreparedDesign::open_envelope_with_fetcher_cancel(
                    &effective_bytes,
                    design_options,
                    env_opts,
                    &fetcher,
                    cancel_ref,
                )
            };
            match prepared {
                Ok(d) => Ok(PreparedStep::Ready(
                    PreparedCandidate::Laylark(Box::new(d)),
                    None,
                    Some(PreparedAssemblyMeta {
                        manifest,
                        assembly: session_asm,
                        path_res,
                        envelope_ctx: Some(ctx),
                    }),
                )),
                Err(err) => {
                    let core_err = format_open_error(err);
                    if core_err.status == 422 {
                        let src = crate::source_only::SourceOnlyDesign::from_envelope(
                            ctx.clone(),
                            manifest.clone(),
                            session_asm.clone(),
                            library,
                            core_err,
                        )?;
                        let meta = PreparedAssemblyMeta {
                            manifest: src.manifest.clone(),
                            assembly: src.assembly.clone(),
                            path_res: src.path_res.clone(),
                            envelope_ctx: Some(ctx),
                        };
                        return Ok(PreparedStep::Ready(
                            PreparedCandidate::SourceOnly(Box::new(src)),
                            None,
                            Some(meta),
                        ));
                    }
                    Err(core_err)
                }
            }
        }
        TargetKind::Gds { file } => {
            shared.clear_pending_envelope();
            let perf = shared.current_perf();
            let cache = shared.gds_cache_config(&perf);
            let progress_shared = Arc::clone(shared);
            let file_name = target.display_name.clone();
            let auto_small = perf.workers == 0
                && std::fs::metadata(&file).is_ok_and(|m| m.len() < (1 << 20));
            let options = GdsOptions {
                workers: Some(if auto_small { 1 } else { perf.effective_workers() }),
                page_cache_bytes: Some(perf.page_cache_bytes()),
                cache,
                cancel,
                progress: Some(Arc::new(move |p| {
                    let has_bytes = p.bytes_total > 0 && p.bytes_done > 0;
                    let has_cells = p.cells_total > 0 && p.cells_done > 0;
                    let determinate = matches!(
                        p.stage,
                        OpenStage::Digesting
                            | OpenStage::Indexing
                            | OpenStage::Scanning
                            | OpenStage::BuildingGraph
                            | OpenStage::WritingCache
                            | OpenStage::Ready
                    ) && (has_bytes || has_cells || p.stage == OpenStage::Ready);
                    progress_shared.emit_progress(OpenProgress {
                        open_id,
                        file_name: file_name.clone(),
                        stage: map_open_stage(p.stage).to_string(),
                        done_bytes: if p.bytes_total > 0 {
                            Some(p.bytes_done)
                        } else {
                            None
                        },
                        total_bytes: if p.bytes_total > 0 {
                            Some(p.bytes_total)
                        } else {
                            None
                        },
                        done_cells: if p.cells_total > 0 {
                            Some(p.cells_done)
                        } else {
                            None
                        },
                        total_cells: if p.cells_total > 0 {
                            Some(p.cells_total)
                        } else {
                            None
                        },
                        cache_hit: p.cache_hit,
                        indeterminate: !determinate,
                    });
                })),
                ..Default::default()
            };
            let d = PreparedGds::prepare(file.clone(), options, memory_limit)
                .map_err(format_open_error)?;
            Ok(PreparedStep::Ready(
                PreparedCandidate::Gds(Box::new(d)),
                None,
                None,
            ))
        }
    }
}

impl<'a> ActiveSession<'a> {
    fn from_prepared(
        budget: &'a Budget<'a>,
        target: ResolvedTarget,
        entry_name: Option<String>,
        candidate: PreparedCandidate,
        assembly_meta: Option<PreparedAssemblyMeta>,
    ) -> Result<Self, CoreError> {
        let design = match candidate {
            PreparedCandidate::Laylark(d) => {
                ActiveDesign::Laylark(Box::new(Design::from_prepared(budget, *d)))
            }
            PreparedCandidate::Gds(d) => ActiveDesign::Gds(Box::new(
                GdsDesign::from_prepared(budget, *d).map_err(format_open_error)?,
            )),
            PreparedCandidate::SourceOnly(d) => ActiveDesign::SourceOnly(d),
        };
        let (manifest, assembly, path_res, envelope_ctx) = match assembly_meta {
            Some(m) => (Some(m.manifest), m.assembly, m.path_res, m.envelope_ctx),
            None => (None, SessionAssembly::default(), PathResolution::default(), None),
        };
        Ok(Self {
            target,
            entry_name,
            manifest,
            assembly,
            path_res,
            envelope_ctx,
            budget,
            design,
            engine: None,
            latest: None,
            accepted: (0, 0),
            rgba: Default::default(),
            task: None,
        })
    }

    fn apply_runtime_limits(
        &mut self,
        page_cache_bytes: u64,
        cache: Option<GdsCacheConfig>,
        workers: usize,
    ) {
        if let ActiveDesign::Gds(gds) = &mut self.design {
            gds.set_runtime_limits(page_cache_bytes);
            gds.set_cache_config(cache);
            gds.set_workers(Some(workers));
        }
    }

    fn render_layers_parallel(
        &mut self,
        requests: &[ParallelLayerRequest],
        cancel: &AtomicBool,
        shared: &SharedControl,
        on_layer: LayerStream,
    ) -> Result<ParallelBatchSummary, CoreError> {
        let started = Instant::now();
        let mut stats = BatchStats::default();
        let view = self
            .engine
            .as_ref()
            .ok_or_else(|| CoreError::http("control", 409))?
            .session()
            .viewport();
        let jobs: Vec<LayerJob> = requests
            .iter()
            .map(|r| LayerJob {
                layer: r.layer,
                bitmap: r.bitmap,
                prefer_vectors: r.prefer_vectors,
                whole_scope: r.whole_scope,
                preview_step: r.preview_step,
                focus_box: r.focus_box,
                streamed_only: on_layer.stream_tiles,
                covered_box: r.covered_box.unwrap_or(view.device_box),
            })
            .collect();
        let perf = shared.current_perf();
        let workers = perf.effective_workers();
        // Ensure generated `.lyk` designs finish initializing before measuring `owner_used`
        // so resident Decoded leases are counted in the active Budget before slicing workers.
        if let ActiveDesign::Laylark(d) = &mut self.design {
            d.ensure_initialized().map_err(|e| {
                CoreError::simple(500, format!("Parallel render initialization failed: {e:?}"))
            })?;
        }
        // Bound parallel workers strictly to the active session's remaining Budget (never the
        // pending next-open limit) so active leases cannot be exceeded.
        let owner_used = self.budget.managed_bytes();
        // The GDS batch replaces the resident tile lease with its cache allowance.
        let owner_used = match &self.design {
            ActiveDesign::Gds(gds) => owner_used.saturating_sub(gds.tile_cache_bytes()),
            ActiveDesign::Laylark(_) => owner_used,
            ActiveDesign::SourceOnly(_) => {
                return Err(CoreError::simple(
                    409,
                    "No layout recording is available while viewing source only.",
                ));
            }
        };
        let available_memory = self.budget.usage().limit.saturating_sub(owner_used);

        let mut sent = 0usize;
        let mut saw_cancelled = false;
        let mut send_err: Option<String> = None;
        let mut dispatch = |event: LayerEvent| {
            if send_err.is_some() {
                return;
            }
            let terminal = if let LayerEvent::Finished(r) = &event {
                saw_cancelled |= matches!(r.outcome, LayerOutcome::Cancelled);
                stats.record(r);
                true
            } else {
                false
            };
            match on_layer.tx.send(event) {
                Ok(()) => sent += usize::from(terminal),
                Err(msg) => {
                    cancel.store(true, Ordering::SeqCst);
                    send_err = Some(msg.to_string());
                }
            }
        };
        let render_res = match &mut self.design {
            ActiveDesign::Gds(gds) if on_layer.stream_tiles => gds
                .render_layers_parallel_with_tiles(
                    view,
                    &jobs,
                    available_memory,
                    workers,
                    cancel,
                    dispatch,
                )
                .map_err(|e| CoreError::simple(500, format!("Parallel render failed: {e}"))),
            ActiveDesign::Gds(gds) => gds
                .render_layers_parallel(view, &jobs, available_memory, workers, cancel, |r| {
                    dispatch(LayerEvent::Finished(r))
                })
                .map_err(|e| CoreError::simple(500, format!("Parallel render failed: {e}"))),
            ActiveDesign::Laylark(d) => d
                .render_layers_parallel(view, &jobs, available_memory, workers, cancel, |r| {
                    dispatch(LayerEvent::Finished(r))
                })
                .map_err(|e| CoreError::simple(500, format!("Parallel render failed: {e}"))),
            ActiveDesign::SourceOnly(_) => Err(CoreError::simple(
                409,
                "No layout recording is available while viewing source only.",
            )),
        };
        if let Some(msg) = send_err {
            return Err(CoreError::simple(
                500,
                format!("Parallel render channel send failed: {msg}"),
            ));
        }
        render_res?;
        stats.elapsed_ms = started.elapsed().as_millis() as u64;
        stats.complete_vectors.sort_unstable();
        stats.layers.sort_unstable_by_key(|l| l.index);
        Ok(ParallelBatchSummary {
            stats,
            sent,
            cancelled: saw_cancelled || cancel.load(Ordering::SeqCst),
        })
    }

    fn summary(&self) -> OpenSummary {
        self.target.summary(self.entry_name.clone())
    }

    fn publisher<'p>(
        engine: &'p mut Option<Engine<'a>>,
        latest: &'p mut Option<String>,
    ) -> impl FnMut(&[Change], VerifiedInputs) -> RasterResult<()> + 'p {
        move |changes, verified| {
            let Some(engine) = engine.as_mut() else {
                return Ok(());
            };
            let capacity = changes
                .len()
                .checked_mul(112)
                .and_then(|n| n.checked_add(256))
                .ok_or(Error::Capacity)?;
            let mut reply = String::new();
            reply
                .try_reserve_exact(capacity)
                .map_err(|_| Error::Capacity)?;
            let event = engine.invalidate(changes, verified)?;
            encode_invalidation(&mut reply, event);
            *latest = Some(reply);
            Ok(())
        }
    }

    fn build_live_assembly_json(
        &self,
        runtime_missing: &[laylark_eval::MissingNetlist],
        library: &ResourceLibrary,
    ) -> Option<serde_json::Value> {
        let manifest = self.manifest.as_ref()?;
        Some(build_assembly_json(
            manifest,
            &self.assembly,
            library,
            &self.path_res,
            &[],
            &[],
            runtime_missing,
            self.entry_name.as_deref(),
        ))
    }

    fn effective_netlist_maps(
        assembly: &SessionAssembly,
        path_res: &PathResolution,
    ) -> (
        std::collections::BTreeMap<String, PathBuf>,
        std::collections::BTreeMap<String, laylark_serve::NetlistConstraint>,
    ) {
        let mut netlists = path_res.unique_netlists.clone();
        let mut constraints = path_res.unique_constraints.clone();
        for (k, v) in &assembly.manual_netlists {
            netlists.insert(k.clone(), v.clone());
            constraints.remove(k);
        }
        (netlists, constraints)
    }

    fn refresh(&mut self, force: bool, shared: &SharedControl) -> RasterResult<bool> {
        if !force
            && self
                .task
                .as_ref()
                .and_then(|t| t.handle.as_ref())
                .is_some_and(|h| !h.is_finished())
        {
            return Ok(false);
        }
        self.task = None;
        let library = shared.current_resource_library();
        if let ActiveDesign::SourceOnly(src) = &mut self.design {
            return match src.refresh_with_library(force, &library) {
                crate::source_only::PromoteOutcome::Unchanged => Ok(false),
                crate::source_only::PromoteOutcome::StillSourceOnly => {
                    self.manifest = Some(src.manifest.clone());
                    self.assembly = src.assembly.clone();
                    self.path_res = src.path_res.clone();
                    Ok(true)
                }
                crate::source_only::PromoteOutcome::Promoted(prepared, effective_entry) => {
                    self.manifest = Some(src.manifest.clone());
                    self.assembly = src.assembly.clone();
                    self.path_res = src.path_res.clone();
                    self.design = ActiveDesign::Laylark(Box::new(Design::from_prepared(
                        self.budget,
                        *prepared,
                    )));
                    if effective_entry.is_some() {
                        self.entry_name = effective_entry;
                    }
                    self.rgba = Default::default();
                    Self::publisher(&mut self.engine, &mut self.latest)(
                        &[],
                        self.design.verified_inputs(),
                    )?;
                    Ok(true)
                }
            };
        }
        if let ActiveDesign::Laylark(design) = &mut self.design {
            let next_manifest = match &self.target.kind {
                TargetKind::Config { file } => {
                    Some(ManifestAssembly::from_config_file(file, self.entry_name.clone()))
                }
                _ => self.manifest.clone(),
            };
            if let Some(manifest) = next_manifest {
                let entry_text = read_entry_text_for_manifest(&self.target, &manifest);
                let env_files = self.envelope_ctx.as_ref().map(|c| &c.entry_files);
                let next_path_res = resolve_path_netlists(
                    &manifest,
                    &self.assembly,
                    &library,
                    entry_text.as_deref(),
                    env_files,
                    self.entry_name.as_deref(),
                );
                let (effective_netlists, effective_constraints) =
                    Self::effective_netlist_maps(&self.assembly, &next_path_res);
                let extra_gds_search_paths = valid_library_gds_paths(&manifest, &library);
                let workspace_root = match &self.target.kind {
                    TargetKind::File { workspace_root, .. } => workspace_root.clone(),
                    _ => None,
                };
                let next_options = DesignOptions {
                    entry_name: self.entry_name.clone(),
                    workspace_root,
                    mounts: self.assembly.manual_mounts.clone(),
                    netlist_map: effective_netlists,
                    netlist_constraints: effective_constraints,
                    extra_gds_search_paths,
                    allow_missing_netlists: true,
                    checker: Some(laylark_serve::offline_checker!(laylark_check)),
                    ..DesignOptions::default()
                };
                let changed = design.refresh_with_options(
                    force,
                    next_options,
                    &mut Self::publisher(&mut self.engine, &mut self.latest),
                )?;
                if changed {
                    self.manifest = Some(manifest);
                    self.path_res = next_path_res;
                }
                return Ok(changed);
            }
        }
        let changed = self.design.refresh(
            force,
            &mut Self::publisher(&mut self.engine, &mut self.latest),
        )?;
        Ok(changed)
    }

    fn select_entry(&mut self, body: &[u8], shared: &SharedControl) -> Result<(), EntryError> {
        self.task = None;
        self.rgba = Default::default();
        let library = shared.current_resource_library();
        if let ActiveDesign::SourceOnly(src) = &mut self.design {
            let (prepared, effective_entry) = src.try_select_entry(body, &library)?;
            self.manifest = Some(src.manifest.clone());
            self.assembly = src.assembly.clone();
            self.path_res = src.path_res.clone();
            self.design = ActiveDesign::Laylark(Box::new(Design::from_prepared(
                self.budget,
                *prepared,
            )));
            self.entry_name = effective_entry;
            Self::publisher(&mut self.engine, &mut self.latest)(
                &[],
                self.design.verified_inputs(),
            )
            .map_err(|_| EntryError::Rejected(503))?;
            return Ok(());
        }
        if let ActiveDesign::Laylark(design) = &mut self.design {
            if let Some(manifest) = self.manifest.clone()
                && let Ok(Json::Object(fields)) = std::str::from_utf8(body)
                    .map_err(|_| ())
                    .and_then(|s| Json::parse(s).map_err(|_| ()))
                && fields.len() == 1
                && let Some(entry_val) = fields.get("entry_name")
            {
                let requested = match entry_val {
                    Json::Null => None,
                    Json::String(name) if !name.is_empty() => Some(name.clone()),
                    _ => return Err(EntryError::Rejected(400)),
                };
                let entry_text = read_entry_text_for_manifest(&self.target, &manifest);
                let env_files = self.envelope_ctx.as_ref().map(|c| &c.entry_files);
                let next_path_res = resolve_path_netlists(
                    &manifest,
                    &self.assembly,
                    &library,
                    entry_text.as_deref(),
                    env_files,
                    requested.as_deref(),
                );
                let (effective_netlists, effective_constraints) =
                    Self::effective_netlist_maps(&self.assembly, &next_path_res);
                design.select_entry_with_netlists(
                    body,
                    effective_netlists,
                    effective_constraints,
                    &mut Self::publisher(&mut self.engine, &mut self.latest),
                )?;
                self.path_res = next_path_res;
                self.entry_name = requested;
                return Ok(());
            }
        }
        self.design.select_entry(
            body,
            &mut Self::publisher(&mut self.engine, &mut self.latest),
        )
    }

    fn apply_assembly(
        &mut self,
        body: &[u8],
        shared: &SharedControl,
    ) -> Result<CoreReply, CoreError> {
        let patch = AssemblyPatch::parse(body)?;
        let library = shared.current_resource_library();

        self.task = None;
        self.rgba = Default::default();

        if let ActiveDesign::SourceOnly(src) = &mut self.design {
            let outcome = src.apply_assembly(&patch, &library)?;
            self.manifest = Some(src.manifest.clone());
            self.assembly = src.assembly.clone();
            self.path_res = src.path_res.clone();
            if let crate::source_only::PromoteOutcome::Promoted(prepared, effective_entry) = outcome
            {
                self.design = ActiveDesign::Laylark(Box::new(Design::from_prepared(
                    self.budget,
                    *prepared,
                )));
                if effective_entry.is_some() {
                    self.entry_name = effective_entry;
                }
                Self::publisher(&mut self.engine, &mut self.latest)(
                    &[],
                    self.design.verified_inputs(),
                )
                .map_err(|e| CoreError::simple(503, format!("Invalidation failed: {e:?}")))?;
            }
            return self.status_reply(shared);
        }

        if !matches!(self.design, ActiveDesign::Laylark(_)) {
            return Err(CoreError::simple(
                403,
                "Assembly editing is not supported for read-only external GDS designs.",
            ));
        }
        let Some(manifest) = self.manifest.clone() else {
            return Err(CoreError::http("assembly", 403));
        };
        let next_assembly = self.assembly.apply_patch(&manifest, &patch)?;
        let entry_text = read_entry_text_for_manifest(&self.target, &manifest);
        let env_files = self.envelope_ctx.as_ref().map(|c| &c.entry_files);
        let next_path_res = resolve_path_netlists(
            &manifest,
            &next_assembly,
            &library,
            entry_text.as_deref(),
            env_files,
            self.entry_name.as_deref(),
        );
        let (effective_netlists, effective_constraints) =
            Self::effective_netlist_maps(&next_assembly, &next_path_res);
        let extra_gds_search_paths = valid_library_gds_paths(&manifest, &library);

        let attempt = match &self.target.kind {
            TargetKind::File {
                entry,
                workspace_root,
            } => {
                let options = DesignOptions {
                    entry_name: self.entry_name.clone(),
                    workspace_root: workspace_root.clone(),
                    mounts: next_assembly.manual_mounts.clone(),
                    netlist_map: effective_netlists,
                    netlist_constraints: effective_constraints,
                    extra_gds_search_paths,
                    allow_missing_netlists: true,
                    checker: Some(laylark_serve::offline_checker!(laylark_check)),
                    ..DesignOptions::default()
                };
                PreparedDesign::open(entry.clone(), options)
            }
            TargetKind::Config { file } => {
                let options = DesignOptions {
                    entry_name: self.entry_name.clone(),
                    mounts: next_assembly.manual_mounts.clone(),
                    netlist_map: effective_netlists,
                    netlist_constraints: effective_constraints,
                    extra_gds_search_paths,
                    allow_missing_netlists: true,
                    checker: Some(laylark_serve::offline_checker!(laylark_check)),
                    ..DesignOptions::default()
                };
                PreparedDesign::open_config(file.clone(), options)
            }
            TargetKind::Envelope { .. } => {
                let Some(ctx) = self.envelope_ctx.as_ref() else {
                    return Err(CoreError::http("assembly", 403));
                };
                let options = DesignOptions {
                    mounts: next_assembly.manual_mounts.clone(),
                    netlist_map: effective_netlists,
                    netlist_constraints: effective_constraints,
                    allow_missing_netlists: true,
                    checker: Some(laylark_serve::offline_checker!(laylark_check)),
                    ..DesignOptions::default()
                };
                if ctx.env_opts.allow_remote {
                    let fetcher = ApprovedHttpsFetcher::new(ctx.approved_origins.clone());
                    PreparedDesign::open_envelope_with_fetcher_cancel(
                        &ctx.bytes,
                        options,
                        ctx.env_opts.clone(),
                        &fetcher,
                        None,
                    )
                } else {
                    PreparedDesign::open_envelope_with_fetcher_cancel(
                        &ctx.bytes,
                        options,
                        ctx.env_opts.clone(),
                        &OfflineFetcher,
                        None,
                    )
                }
            }
            _ => return Err(CoreError::http("assembly", 403)),
        };

        match attempt {
            Ok(prepared) => {
                self.assembly = next_assembly;
                self.path_res = next_path_res;
                if let ActiveDesign::Laylark(design) = &mut self.design {
                    design
                        .replace_with_prepared(
                            prepared,
                            &mut Self::publisher(&mut self.engine, &mut self.latest),
                        )
                        .map_err(|e| CoreError::simple(503, format!("Invalidation failed: {e:?}")))?;
                } else {
                    self.design = ActiveDesign::Laylark(Box::new(Design::from_prepared(
                        self.budget,
                        prepared,
                    )));
                    Self::publisher(&mut self.engine, &mut self.latest)(
                        &[],
                        self.design.verified_inputs(),
                    )
                    .map_err(|e| CoreError::simple(503, format!("Invalidation failed: {e:?}")))?;
                }
                self.status_reply(shared)
            }
            Err(err) => {
                let core_err = format_open_error(err);
                if core_err.status == 400 && matches!(self.target.kind, TargetKind::Envelope { .. })
                {
                    return Err(core_err);
                }
                let fallback = match &self.target.kind {
                    TargetKind::File {
                        entry,
                        workspace_root,
                    } => crate::source_only::SourceOnlyDesign::from_file(
                        entry.clone(),
                        workspace_root.clone(),
                        self.entry_name.clone(),
                        self.target.kind_label == "clipboard",
                        manifest,
                        next_assembly.clone(),
                        library,
                        core_err,
                    )?,
                    TargetKind::Config { file } => {
                        crate::source_only::SourceOnlyDesign::from_config(
                            file.clone(),
                            self.entry_name.clone(),
                            manifest,
                            next_assembly.clone(),
                            library,
                            core_err,
                        )?
                    }
                    TargetKind::Envelope { .. } => {
                        let Some(ctx) = self.envelope_ctx.clone() else {
                            return Err(core_err);
                        };
                        crate::source_only::SourceOnlyDesign::from_envelope(
                            ctx,
                            manifest,
                            next_assembly.clone(),
                            library,
                            core_err,
                        )?
                    }
                    _ => return Err(core_err),
                };
                self.assembly = next_assembly;
                self.path_res = fallback.path_res.clone();
                self.design = ActiveDesign::SourceOnly(Box::new(fallback));
                self.status_reply(shared)
            }
        }
    }

    fn export_eval_config(
        &self,
        shared: &SharedControl,
        dest_dir: Option<&Path>,
    ) -> Result<(String, PathBuf), CoreError> {
        let library = shared.current_resource_library();
        let (manifest, assembly, path_res, entry_name) = match &self.design {
            ActiveDesign::SourceOnly(src) => (
                &src.manifest,
                &src.assembly,
                &src.path_res,
                src.entry_name.as_deref(),
            ),
            ActiveDesign::Laylark(_) => {
                let Some(manifest) = self.manifest.as_ref() else {
                    return Err(CoreError::simple(
                        409,
                        "Exporting eval-config.json is not available for this session.",
                    ));
                };
                (
                    manifest,
                    &self.assembly,
                    &self.path_res,
                    self.entry_name.as_deref(),
                )
            }
            ActiveDesign::Gds(_) => {
                return Err(CoreError::simple(
                    409,
                    "Exporting eval-config.json is not supported for external GDS files.",
                ));
            }
        };
        let content = export_eval_config_json(
            manifest,
            assembly,
            &library,
            path_res,
            entry_name,
            dest_dir,
        )?;
        let default_dir = manifest
            .base_dir
            .clone()
            .unwrap_or_else(|| self.target.folder.clone());
        Ok((content, default_dir))
    }

    fn handle_request(
        &mut self,
        path: &str,
        body: &[u8],
        render_token: Option<u64>,
        shared: &SharedControl,
    ) -> Result<CoreReply, CoreError> {
        let normalized = path.trim_start_matches('/');
        if normalized == "control" {
            return self
                .handle_control(body, render_token, shared)
                .map_err(|e| match e {
                    Error::Stale => CoreError::http("control", 409),
                    Error::Backpressure
                    | Error::Reduce
                    | Error::Capacity
                    | Error::Unavailable(_) => CoreError::http("control", 503),
                    _ => CoreError::http("control", 400),
                });
        }
        if normalized == "refresh" {
            let _ = self.refresh(true, shared);
            return self.status_reply(shared);
        }
        if normalized == "status" && body.is_empty() {
            return self.status_reply(shared);
        }
        if normalized == "assembly" {
            return self.apply_assembly(body, shared);
        }
        if normalized == "assembly/export" && body.is_empty() {
            let (content, _) = self.export_eval_config(shared, None)?;
            let reply = serde_json::json!({
                "filename": "eval-config.json",
                "content": content,
            });
            return Ok(CoreReply::Json(reply.to_string()));
        }
        if normalized == "entry" {
            match self.select_entry(body, shared) {
                Ok(()) => {
                    if let Ok(Json::Object(fields)) = std::str::from_utf8(body)
                        .map_err(|_| ())
                        .and_then(|s| Json::parse(s).map_err(|_| ()))
                    {
                        self.entry_name = match fields.get("entry_name") {
                            Some(Json::String(s)) => Some(s.clone()),
                            _ => None,
                        };
                    }
                    return self.status_reply(shared);
                }
                Err(EntryError::Rejected(code)) => return Err(CoreError::http("entry", code)),
                Err(EntryError::Evaluation(diagnostic)) => {
                    let diagnostics = diagnostic
                        .as_deref()
                        .and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok())
                        .map(|v| vec![v]);
                    return Err(CoreError {
                        status: 422,
                        message: "entry · HTTP 422".into(),
                        error: Some("entry evaluation failed".into()),
                        diagnostics,
                        active_cleared: false,
                        restored: None,
                    });
                }
            }
        }

        if self.target.kind_label == "clipboard" && normalized == "save" {
            return Err(CoreError::http("save", 403));
        }

        if normalized == "load" && body.is_empty() {
            if let ActiveDesign::SourceOnly(src) = &self.design {
                let library = shared.current_resource_library();
                return Ok(CoreReply::Json(src.load_json_with_library(&library)));
            }
        }

        let route = format!("/{normalized}");
        let response = self
            .design
            .request(&route, body)
            .map_err(|status| CoreError::http(normalized, status))?;
        Ok(match response {
            Response::Json(text) => {
                if normalized == "load" && matches!(self.design, ActiveDesign::Laylark(_)) {
                    let mut val: serde_json::Value = serde_json::from_str(&text)
                        .map_err(|e| CoreError::simple(500, format!("Invalid load JSON: {e}")))?;
                    let library = shared.current_resource_library();
                    let runtime_missing = match &self.design {
                        ActiveDesign::Laylark(d) => d.missing_netlists(),
                        _ => &[],
                    };
                    let asm_json = self.build_live_assembly_json(runtime_missing, &library);
                    if let Some(obj) = val.as_object_mut() {
                        if self.target.kind_label == "clipboard" {
                            obj.insert("readonly_clipboard".into(), serde_json::Value::Bool(true));
                            if let Some(mods) = obj.get_mut("modules").and_then(|v| v.as_array_mut())
                            {
                                for m in mods {
                                    if let Some(m_obj) = m.as_object_mut() {
                                        m_obj.insert("readonly".into(), serde_json::Value::Bool(true));
                                    }
                                }
                            }
                        }
                        if let Some(asm) = asm_json {
                            if let Some(missing) = asm
                                .get("missing_netlists")
                                .and_then(serde_json::Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                obj.insert(
                                    "missing_netlists".into(),
                                    serde_json::Value::Array(missing.clone()),
                                );
                            }
                            obj.insert("assembly".into(), asm);
                        }
                    }
                    CoreReply::Json(val.to_string())
                } else {
                    CoreReply::Json(text)
                }
            }
            Response::Data(bytes) => CoreReply::Binary(bytes.into_owned()),
        })
    }

    fn status_reply(&mut self, shared: &SharedControl) -> Result<CoreReply, CoreError> {
        let library = shared.current_resource_library();
        if let ActiveDesign::SourceOnly(src) = &self.design {
            return Ok(CoreReply::Json(src.status_json_with_library(&library)));
        }
        let response = self
            .design
            .status(self.latest.as_deref())
            .map_err(|status| CoreError::http("status", status))?;
        match response {
            Response::Json(text) => {
                if let ActiveDesign::Laylark(d) = &self.design {
                    let runtime_missing = d.missing_netlists().to_vec();
                    if let Some(asm) = self.build_live_assembly_json(&runtime_missing, &library) {
                        let mut val: serde_json::Value = serde_json::from_str(&text)
                            .map_err(|e| {
                                CoreError::simple(500, format!("Invalid status JSON: {e}"))
                            })?;
                        if let Some(obj) = val.as_object_mut() {
                            if let Some(missing) = asm
                                .get("missing_netlists")
                                .and_then(serde_json::Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                obj.insert(
                                    "missing_netlists".into(),
                                    serde_json::Value::Array(missing.clone()),
                                );
                            }
                            obj.insert("assembly".into(), asm);
                        }
                        return Ok(CoreReply::Json(val.to_string()));
                    }
                }
                Ok(CoreReply::Json(text))
            }
            Response::Data(bytes) => Ok(CoreReply::Binary(bytes.into_owned())),
        }
    }

    fn export_gds(&mut self, shared: &SharedControl) -> Result<ExportPayload, CoreError> {
        if matches!(self.design, ActiveDesign::Gds(_)) {
            return Err(CoreError::simple(
                409,
                "Cannot export GDS: the opened file is already a read-only external GDS.",
            ));
        }
        // Ensure we have the freshest disk status before validating export eligibility.
        let _ = self.refresh(false, shared);
        if matches!(self.design, ActiveDesign::SourceOnly(_)) {
            return Err(CoreError::simple(
                409,
                "Cannot export GDS while the design failed evaluation and has no layout recording.",
            ));
        }
        if let ActiveDesign::Laylark(d) = &self.design
            && !d.missing_netlists().is_empty()
        {
            let names: Vec<&str> = d
                .missing_netlists()
                .iter()
                .map(|m| m.name.as_str())
                .collect();
            return Err(CoreError::simple(
                409,
                format!(
                    "Cannot export GDS while netlists are missing ({}). Provide all required netlists first.",
                    names.join(", ")
                ),
            ));
        }
        let status_json = match self.status_reply(shared)? {
            CoreReply::Json(s) => s,
            CoreReply::Binary(_) => return Err(CoreError::simple(500, "Invalid status response")),
        };
        let status: serde_json::Value = serde_json::from_str(&status_json)
            .map_err(|e| CoreError::simple(500, format!("Invalid status JSON: {e}")))?;
        if status
            .get("stale")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
        {
            return Err(CoreError::simple(
                409,
                "Cannot export GDS while the recording is stale or evaluation failed.",
            ));
        }

        // Enforce conservative mode per docs/design/viewer.md §12 ("按 laylark build 的语义，
        // 保守模式、零基本错误；不从容错查看的部分结果导出").
        if let Some(q) = self.design.query_input()
            && (q.options.lenient
                || q.options.measurement_default.is_some()
                || q.options.netlist_rounding.is_some())
        {
            return Err(CoreError::simple(
                409,
                "Cannot export GDS from a lenient evaluation. Switch to conservative mode with zero errors.",
            ));
        }

        let report_json = match self.handle_request(
            "report",
            b"",
            None,
            &SharedControl::new(DEFAULT_MEMORY_LIMIT),
        )? {
            CoreReply::Json(s) => s,
            CoreReply::Binary(_) => return Err(CoreError::simple(500, "Invalid report response")),
        };
        let report: serde_json::Value = serde_json::from_str(&report_json)
            .map_err(|e| CoreError::simple(500, format!("Invalid report JSON: {e}")))?;
        let report_ok = report.get("status").and_then(|v| v.as_str()) == Some("ok")
            && report.get("completed").and_then(|v| v.as_bool()) == Some(true);
        let no_errors = report
            .get("diagnostics")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.is_empty());
        if !report_ok || !no_errors {
            return Err(CoreError::simple(
                409,
                "Cannot export GDS from a partial or errored recording.",
            ));
        }
        let report_mode = report
            .get("modes")
            .and_then(|m| m.get("eval_mode"))
            .and_then(|v| v.as_str());
        if report_mode != Some("conservative") {
            let mode_label = report_mode.unwrap_or("unknown");
            return Err(CoreError::simple(
                409,
                format!(
                    "Cannot export GDS from a {mode_label} evaluation. GDS export requires conservative mode with zero errors."
                ),
            ));
        }

        let evidence_json = match self.handle_request(
            "evidence",
            b"",
            None,
            &SharedControl::new(DEFAULT_MEMORY_LIMIT),
        )? {
            CoreReply::Json(s) => s,
            CoreReply::Binary(_) => {
                return Err(CoreError::simple(500, "Invalid evidence response"));
            }
        };
        let evidence: serde_json::Value = serde_json::from_str(&evidence_json)
            .map_err(|e| CoreError::simple(500, format!("Invalid evidence JSON: {e}")))?;
        if evidence.get("eval_mode").and_then(|v| v.as_str()) != Some("conservative") {
            return Err(CoreError::simple(
                409,
                "Cannot export GDS from a non-conservative recording. GDS export requires conservative mode with zero errors.",
            ));
        }

        let gds = match self.handle_request(
            "gds",
            b"",
            None,
            &SharedControl::new(DEFAULT_MEMORY_LIMIT),
        )? {
            CoreReply::Binary(bytes) => bytes,
            CoreReply::Json(_) => return Err(CoreError::simple(500, "Invalid GDS response")),
        };

        let base_stem = self
            .entry_name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                self.target
                    .resolved_path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "layout".into())
            });
        let suggested_name = format!("{base_stem}.gds");
        Ok(ExportPayload {
            bytes: gds,
            suggested_name,
            default_dir: self.target.folder.clone(),
        })
    }

    fn handle_control(
        &mut self,
        body: &[u8],
        render_token: Option<u64>,
        shared: &SharedControl,
    ) -> RasterResult<CoreReply> {
        let bad = Error::Protocol("invalid control");
        let json = Json::parse(std::str::from_utf8(body).map_err(|_| bad)?)
            .map_err(|_| Error::Protocol("invalid JSON"))?;

        if control::operation(&json)? == "invalidate" {
            let engine = self.engine.as_mut().ok_or(Error::Stale)?;
            let hit = engine
                .session()
                .should_invalidate(&json, |rows| self.design.affects(rows))?;
            if hit {
                if !self.refresh(true, shared)? {
                    return Err(Error::Stale);
                }
                let reply = self.latest.clone().ok_or(Error::Stale)?;
                return Ok(CoreReply::Json(reply));
            }
            let stamp = engine.session().stamp();
            return Ok(CoreReply::Json(format!(
                r#"{{"op":"reply","revision":"{}","view":"{}"}}"#,
                stamp.revision, stamp.view
            )));
        }

        let Json::Object(ref fields) = json else {
            return Err(Error::Protocol("object required"));
        };
        let request = control::unsigned(
            fields
                .get("request")
                .ok_or(Error::Protocol("missing request"))?,
        )?;
        if request == 0 {
            return Err(Error::Protocol("zero request"));
        }

        match control::decode(&json)? {
            Command::Open(_) if self.engine.is_none() => {
                let view = fields
                    .get("viewport")
                    .ok_or(Error::Protocol("missing viewport"))?;
                self.engine = Some(Engine::open_json(
                    self.budget,
                    view,
                    OFFER,
                    &json,
                    self.design.verified_inputs(),
                )?);
            }
            Command::View(_) => {
                let engine = self.engine.as_mut().ok_or(Error::Stale)?;
                let Event::View(_) = engine.control(&json, None)? else {
                    return Err(Error::Stale);
                };
            }
            Command::Query("pick" | "source" | "search" | "exact", ticket) => {
                let engine = self.engine.as_mut().ok_or(Error::Stale)?;
                let reply = laylark_serve::run_query(
                    engine,
                    self.budget,
                    ticket,
                    &json,
                    self.design.query_source(),
                )?;
                self.accepted.0 = request;
                return Ok(CoreReply::Json(reply));
            }
            Command::Begin(begin, []) => {
                let engine = self.engine.as_mut().ok_or(Error::Stale)?;
                if begin.key.stamp != engine.session().stamp()
                    || request <= self.accepted.0
                    || begin.key.tx_id <= self.accepted.1
                {
                    return Err(Error::Stale);
                }
                if shared.is_render_cancelled(render_token) {
                    return Ok(outcome(begin.key, "Cancelled"));
                }
                return match self.render(begin, &json, render_token, shared) {
                    Err(Error::Reduce | Error::Capacity) => Ok(outcome(begin.key, "Reduce")),
                    other => other,
                };
            }
            _ => return Err(Error::Protocol("unsupported control")),
        }

        let s = self.engine.as_ref().ok_or(Error::Stale)?.session();
        let stamp = s.stamp();
        let n = s.negotiated();
        Ok(CoreReply::Json(format!(
            r#"{{"op":"reply","request":"{request}","revision":"{}","view":"{}","limit":"{}","lldb_version":1,"vectors":{},"planes":{},"filter_groups":{},"electrical":{{"connectivity":{},"assertions":{},"check_full":{}}}}}"#,
            stamp.revision,
            stamp.view,
            self.budget.usage().limit,
            n.vectors,
            n.planes,
            n.filter_groups,
            n.electrical.connectivity,
            n.electrical.assertions,
            n.electrical.check_full
        )))
    }

    fn render(
        &mut self,
        begin: Begin,
        json: &Json,
        render_token: Option<u64>,
        shared: &SharedControl,
    ) -> RasterResult<CoreReply> {
        if shared.is_render_cancelled(render_token) {
            return Ok(outcome(begin.key, "Cancelled"));
        }
        let engine = self.engine.as_mut().ok_or(Error::Stale)?;
        let (plan, store) = self.design.prepare(begin, engine.session().viewport())?;
        if shared.is_render_cancelled(render_token) {
            return Ok(outcome(begin.key, "Cancelled"));
        }
        let mut run = engine.start_json(json, plan)?;
        self.accepted = (begin.key.request, begin.key.tx_id);
        let started = Instant::now();
        let deadline = Duration::from_secs(60);
        loop {
            if shared.is_render_cancelled(render_token) {
                return Ok(outcome(begin.key, "Cancelled"));
            }
            if started.elapsed() > deadline {
                return Err(Error::Backpressure);
            }
            let progress = match run.advance(begin.key, store) {
                Err(Error::Need(need @ Need::Blob(_))) => {
                    store.supply(need)?;
                    return Ok(outcome(begin.key, "RetryWithNewKey"));
                }
                result => result?,
            };
            match progress {
                Progress::Pending | Progress::Retry(_) => {}
                Progress::Missing(need) => store.supply(need)?,
                Progress::Ready(p) => return publish_bytes(&p),
            }
        }
    }
}

fn encode_invalidation(out: &mut String, event: Invalidation<'_>) {
    let e = event.electrical;
    write!(
        out,
        r#"{{"op":"invalidate","revision":"{}","view":"{}","electrical":{{"connectivity":{},"assertions":{},"check_full":{}}},"changes":["#,
        event.stamp.revision, event.stamp.view, e.connectivity, e.assertions, e.check_full
    )
    .expect("writing to String");
    for (i, change) in event.changes.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        write!(out, r#"{{"node":{},"segment_hash":"#, change.node).expect("writing to String");
        match change.segment_hash {
            Some(hash) => write!(out, r#""{hash}""#).expect("writing to String"),
            None => out.push_str("null"),
        }
        out.push('}');
    }
    out.push_str("]}");
}

fn outcome(key: Key, error: &str) -> CoreReply {
    CoreReply::Json(format!(
        r#"{{"op":"reply","request":"{}","revision":"{}","view":"{}","key":{key},"error":"{error}"}}"#,
        key.request, key.stamp.revision, key.stamp.view
    ))
}

fn publish_bytes(p: &Publication<'_>) -> RasterResult<CoreReply> {
    let mut text = String::new();
    text.try_reserve_exact(2048).map_err(|_| Error::Capacity)?;
    let mut out = Vec::new();
    for msg in p.messages() {
        text.clear();
        write!(text, "{msg}").map_err(|_| Error::Capacity)?;
        let binary = msg.binary().unwrap_or_default();
        let text_len = u32::try_from(text.len()).map_err(|_| Error::Capacity)?;
        let bin_len = u32::try_from(binary.len()).map_err(|_| Error::Capacity)?;
        let text_pad = (8 - text.len() % 8) % 8;
        let bin_pad = (8 - binary.len() % 8) % 8;
        let needed = 8 + text.len() + text_pad + binary.len() + bin_pad;
        out.try_reserve(needed).map_err(|_| Error::Capacity)?;
        out.extend_from_slice(&text_len.to_le_bytes());
        out.extend_from_slice(&bin_len.to_le_bytes());
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(&[0u8; 7][..text_pad]);
        out.extend_from_slice(binary);
        out.extend_from_slice(&[0u8; 7][..bin_pad]);
    }
    Ok(CoreReply::Binary(out))
}

/// Resolve clipboard text (`lyk` or `json` workspace envelope) without touching Recent Files.
fn resolve_clipboard(
    kind: &str,
    text: String,
    open_id: u64,
    shared: &SharedControl,
) -> Result<ResolvedTarget, CoreError> {
    if text.trim().is_empty() {
        return Err(CoreError::simple(400, "Clipboard text is empty."));
    }
    if text.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(CoreError::simple(
            400,
            "Clipboard content exceeds maximum document size.",
        ));
    }
    match kind {
        "json" => {
            let bytes = text.into_bytes();
            if !is_envelope_json(&bytes) {
                return Err(CoreError::simple(
                    400,
                    "Clipboard JSON must be a TOA / Laylark workspace envelope (laylark.workspace_envelope 0.1). Local eval-config.json files reference disk directories and must be opened via Open Manifest or Open Folder.",
                ));
            }
            let virtual_path = PathBuf::from(CLIPBOARD_ENVELOPE_PATH);
            Ok(ResolvedTarget {
                kind: TargetKind::Envelope { bytes },
                opened_path: virtual_path.clone(),
                resolved_path: virtual_path,
                folder: std::env::temp_dir(),
                display_name: "clipboard.json".to_string(),
                kind_label: "envelope",
            })
        }
        "lyk" => {
            let (dir, file) = shared.write_clipboard_lyk(&text, open_id)?;
            Ok(ResolvedTarget {
                kind: TargetKind::File {
                    entry: file.clone(),
                    workspace_root: None,
                },
                opened_path: file.clone(),
                resolved_path: file,
                folder: dir,
                display_name: "clipboard.lyk".to_string(),
                kind_label: "clipboard",
            })
        }
        other => Err(CoreError::simple(
            400,
            format!("Unsupported clipboard kind: {other}"),
        )),
    }
}

enum OpenSource {
    Path(PathBuf),
    Clipboard { kind: String, text: String },
}

enum Cmd {
    Open {
        open_id: u64,
        cancel: Arc<AtomicBool>,
        source: OpenSource,
        entry_name: Option<String>,
        approval: Option<EnvelopeApproval>,
        #[cfg(test)]
        fetcher: Option<BoxedFetcher>,
        reply: Sender<Result<OpenOutcome, CoreError>>,
    },
    Close {
        reply: Sender<Result<(), CoreError>>,
    },
    Current {
        reply: Sender<Option<OpenSummary>>,
    },
    Request {
        path: String,
        body: Vec<u8>,
        render_token: Option<u64>,
        reply: Sender<Result<CoreReply, CoreError>>,
    },
    RenderRgba {
        request: laylark_serve::RgbaRenderRequest,
        mailbox: Arc<crate::rgba::Mailbox>,
        cancel: Arc<AtomicBool>,
        reply: Sender<Result<laylark_serve::RgbaStreamSummary, CoreError>>,
    },
    TextSnapshot {
        reply: Sender<Result<laylark_serve::TextSnapshot, CoreError>>,
    },
    RenderParallel {
        jobs: Vec<ParallelLayerRequest>,
        cancel: Arc<AtomicBool>,
        on_layer: LayerStream,
        reply: Sender<Result<ParallelBatchSummary, CoreError>>,
    },
    ApplyRuntimeLimits {
        page_cache_bytes: u64,
        cache: Option<GdsCacheConfig>,
        workers: usize,
    },
    ExportGds {
        reply: Sender<Result<ExportPayload, CoreError>>,
    },
    ExportEvalConfig {
        dest_dir: Option<PathBuf>,
        reply: Sender<Result<(String, PathBuf), CoreError>>,
    },
    MemoryStats {
        reply: Sender<MemoryStats>,
    },
    #[cfg(test)]
    BudgetStats {
        reply: Sender<BudgetStats>,
    },
}

enum NextCycle {
    Shutdown,
    CommitPrepared(Box<PendingCommit>),
    Close {
        reply: Sender<Result<(), CoreError>>,
    },
}

struct OpenCancelGuard {
    shared: Arc<SharedControl>,
    token: Arc<AtomicBool>,
}

impl Drop for OpenCancelGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shared.current_open_cancel.lock()
            && guard
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.token))
        {
            *guard = None;
        }
    }
}

/// Cloneable handle to the single dedicated Laylark core owner thread.
#[derive(Clone)]
pub struct Core {
    tx: Sender<Cmd>,
    shared: Arc<SharedControl>,
}

impl Core {
    pub fn new() -> Self {
        Self::with_memory_limit(DEFAULT_MEMORY_LIMIT)
    }

    pub fn with_memory_limit(memory_limit: u64) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let shared = Arc::new(SharedControl::new(memory_limit));
        let thread_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("laylark-core".into())
            .stack_size(64 << 20)
            .spawn(move || owner_loop(rx, thread_shared))
            .expect("the Laylark core thread could not be started");
        Self { tx, shared }
    }

    pub fn set_performance(&self, perf: PerformanceSettings) {
        let clean = perf.sanitized();
        let page_cache_bytes = clean.page_cache_bytes();
        let workers = clean.effective_workers();
        let cache = self.shared.gds_cache_config(&clean);
        self.shared
            .memory_limit_bytes
            .store(clean.memory_limit_bytes(), Ordering::Relaxed);
        if let Ok(mut guard) = self.shared.perf.lock() {
            *guard = clean;
        }
        let _ = self.tx.send(Cmd::ApplyRuntimeLimits {
            page_cache_bytes,
            cache,
            workers,
        });
    }

    pub fn set_default_cache_dir(&self, dir: Option<PathBuf>) {
        if let Ok(mut guard) = self.shared.default_cache_dir.lock() {
            *guard = dir;
        }
    }

    pub fn set_resource_library(&self, library: ResourceLibrary) {
        if let Ok(mut guard) = self.shared.resource_library.lock() {
            *guard = library;
        }
    }

    #[cfg(test)]
    pub fn performance(&self) -> PerformanceSettings {
        self.shared
            .perf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_progress_sink(&self, sink: ProgressSink) {
        if let Ok(mut guard) = self.shared.progress_sink.lock() {
            *guard = Some(sink);
        }
    }

    /// Immediately signal cancellation of any in-flight `open()` without blocking on the owner queue.
    pub fn cancel_open(&self) {
        self.shared.clear_pending_envelope();
        if let Ok(guard) = self.shared.current_open_cancel.lock()
            && let Some(flag) = guard.as_ref()
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Clear any staged unapproved workspace envelope bytes (zero network, zero disk reads).
    pub fn cancel_pending_envelope(&self) {
        self.shared.clear_pending_envelope();
    }

    /// Immediately signal cancellation for all render requests up to `token` (single & parallel).
    pub fn cancel_render(&self, token: u64) {
        self.shared
            .cancelled_render_token
            .fetch_max(token, Ordering::SeqCst);
        if let Ok(guard) = self.shared.active_render_cancel.lock()
            && let Some((active_token, flag)) = guard.as_ref()
            && *active_token <= token
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Run multi-core parallel layer rasterization for the current session viewport, invoking
    /// `on_layer` as each layer finishes. Honors `cancel_render(render_token)` in milliseconds
    /// and returns the delivered count plus explicit cancellation state.
    #[cfg(test)]
    pub fn render_layers_parallel<F>(
        &self,
        jobs: Vec<ParallelLayerRequest>,
        render_token: u64,
        on_layer: F,
    ) -> Result<ParallelBatchSummary, CoreError>
    where
        F: FnMut(LayerResult) -> Result<(), String> + Send + 'static,
    {
        let mut on_layer = on_layer;
        self.render_layer_events(jobs, render_token, false, move |event| match event {
            LayerEvent::Finished(r) => on_layer(r),
            LayerEvent::Partial(_) => unreachable!(),
        })
    }

    #[cfg(test)]
    pub fn render_layer_events(
        &self,
        jobs: Vec<ParallelLayerRequest>,
        render_token: u64,
        stream_tiles: bool,
        on_layer: impl FnMut(LayerEvent) -> Result<(), String> + Send + 'static,
    ) -> Result<ParallelBatchSummary, CoreError> {
        self.render_layer_stream(jobs, render_token, stream_tiles, |rx| {
            rx.into_iter().try_for_each(on_layer)?;
            Ok(0)
        })
    }

    fn register_render(&self, render_token: u64) -> Arc<AtomicBool> {
        let already_cancelled = self.shared.is_render_cancelled(Some(render_token));
        let cancel = Arc::new(AtomicBool::new(already_cancelled));
        {
            let mut guard = self
                .shared
                .active_render_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((prev_token, prev_flag)) = guard.as_ref()
                && *prev_token < render_token
            {
                prev_flag.store(true, Ordering::SeqCst);
            }
            if guard
                .as_ref()
                .is_some_and(|(token, _)| *token > render_token)
            {
                cancel.store(true, Ordering::SeqCst);
            } else {
                *guard = Some((render_token, Arc::clone(&cancel)));
            }
        }
        if self.shared.is_render_cancelled(Some(render_token)) {
            cancel.store(true, Ordering::SeqCst)
        }
        cancel
    }

    pub fn start_rgba(
        &self,
        request: laylark_serve::RgbaRenderRequest,
        mailbox: Arc<crate::rgba::Mailbox>,
    ) -> Result<Receiver<Result<laylark_serve::RgbaStreamSummary, CoreError>>, CoreError> {
        let cancel = self.register_render(request.token);
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::RenderRgba {
                request,
                mailbox,
                cancel,
                reply,
            })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        Ok(rx)
    }

    pub fn query_viewport_texts(
        &self,
        request: laylark_serve::ViewportTextRequest,
    ) -> Result<laylark_serve::ViewportTextReply, CoreError> {
        let seq = self.shared.text_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.shared.active_text_cancel.lock() {
            if let Some((prev_seq, prev_flag)) = guard.as_ref()
                && *prev_seq < seq
            {
                prev_flag.store(true, Ordering::SeqCst);
            }
            *guard = Some((seq, Arc::clone(&cancel)));
        }
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::TextSnapshot { reply })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        let snapshot = rx
            .recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))??;
        if cancel.load(Ordering::Acquire) {
            return Ok(laylark_serve::ViewportTextReply::default());
        }
        snapshot(&request, &cancel).map_err(|e| CoreError::simple(500, e.to_string()))
    }

    pub fn render_layer_stream(
        &self,
        jobs: Vec<ParallelLayerRequest>,
        render_token: u64,
        stream_tiles: bool,
        consume: impl FnOnce(Receiver<LayerEvent>) -> Result<u64, String>,
    ) -> Result<ParallelBatchSummary, CoreError> {
        let cancel = self.register_render(render_token);
        // Re-check after registration so a concurrent cancel_render(render_token) cannot be missed.
        if self.shared.is_render_cancelled(Some(render_token)) {
            cancel.store(true, Ordering::SeqCst);
            return Ok(ParallelBatchSummary {
                sent: 0,
                cancelled: true,
                stats: BatchStats::default(),
            });
        }
        let (reply, rx) = mpsc::channel();
        // The blocking IPC caller drains events independently of the owner thread.
        let (tx, events) = mpsc::sync_channel(128);
        self.tx
            .send(Cmd::RenderParallel {
                jobs,
                cancel: Arc::clone(&cancel),
                on_layer: LayerStream { stream_tiles, tx },
                reply,
            })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        let wait = consume(events).map_err(|msg| {
            cancel.store(true, Ordering::SeqCst);
            CoreError::simple(500, format!("Parallel render channel send failed: {msg}"))
        })?;
        let mut summary = rx
            .recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))??;
        summary.stats.max_batch_wait_ms = wait;
        Ok(summary)
    }

    #[cfg(test)]
    pub fn open(
        &self,
        path: PathBuf,
        entry_name: Option<String>,
    ) -> Result<OpenSummary, CoreError> {
        match self.open_with_approval(path, entry_name, None)? {
            OpenOutcome::Opened(summary) => Ok(summary),
            OpenOutcome::ApprovalRequired { .. } => Err(CoreError::simple(
                403,
                "Workspace envelope requires explicit approval before opening.",
            )),
        }
    }

    pub fn open_with_approval(
        &self,
        path: PathBuf,
        entry_name: Option<String>,
        approval: Option<EnvelopeApproval>,
    ) -> Result<OpenOutcome, CoreError> {
        #[cfg(test)]
        {
            self.open_source(OpenSource::Path(path), entry_name, approval, None)
        }
        #[cfg(not(test))]
        {
            self.open_source(OpenSource::Path(path), entry_name, approval)
        }
    }

    pub fn open_clipboard_with_approval(
        &self,
        kind: String,
        text: String,
        approval: Option<EnvelopeApproval>,
    ) -> Result<OpenOutcome, CoreError> {
        #[cfg(test)]
        {
            self.open_source(OpenSource::Clipboard { kind, text }, None, approval, None)
        }
        #[cfg(not(test))]
        {
            self.open_source(OpenSource::Clipboard { kind, text }, None, approval)
        }
    }

    pub fn cleanup_clipboard_temp(&self) {
        self.shared.prune_clipboard_temp_dirs(None);
    }

    #[cfg(not(test))]
    fn open_source(
        &self,
        source: OpenSource,
        entry_name: Option<String>,
        approval: Option<EnvelopeApproval>,
    ) -> Result<OpenOutcome, CoreError> {
        let open_id = self.shared.open_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut guard = self
                .shared
                .current_open_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = guard.replace(Arc::clone(&cancel)) {
                prev.store(true, Ordering::SeqCst);
            }
        }
        let _cancel_guard = OpenCancelGuard {
            shared: Arc::clone(&self.shared),
            token: Arc::clone(&cancel),
        };
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Open {
                open_id,
                cancel,
                source,
                entry_name,
                approval,
                reply,
            })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?
    }

    #[cfg(test)]
    pub fn open_with_approval_and_fetcher(
        &self,
        path: PathBuf,
        entry_name: Option<String>,
        approval: Option<EnvelopeApproval>,
        fetcher: Option<BoxedFetcher>,
    ) -> Result<OpenOutcome, CoreError> {
        self.open_source(OpenSource::Path(path), entry_name, approval, fetcher)
    }

    #[cfg(test)]
    fn open_source(
        &self,
        source: OpenSource,
        entry_name: Option<String>,
        approval: Option<EnvelopeApproval>,
        fetcher: Option<BoxedFetcher>,
    ) -> Result<OpenOutcome, CoreError> {
        let open_id = self.shared.open_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut guard = self
                .shared
                .current_open_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = guard.replace(Arc::clone(&cancel)) {
                prev.store(true, Ordering::SeqCst);
            }
        }
        let _cancel_guard = OpenCancelGuard {
            shared: Arc::clone(&self.shared),
            token: Arc::clone(&cancel),
        };
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Open {
                open_id,
                cancel,
                source,
                entry_name,
                approval,
                fetcher,
                reply,
            })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?
    }

    pub fn close(&self) -> Result<(), CoreError> {
        self.shared.clear_pending_envelope();
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Close { reply })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?
    }

    pub fn current(&self) -> Result<Option<OpenSummary>, CoreError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Current { reply })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))
    }

    #[cfg(test)]
    pub fn request(&self, path: String, body: Vec<u8>) -> Result<CoreReply, CoreError> {
        self.request_with_token(path, body, None)
    }

    pub fn request_with_token(
        &self,
        path: String,
        body: Vec<u8>,
        render_token: Option<u64>,
    ) -> Result<CoreReply, CoreError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Request {
                path,
                body,
                render_token,
                reply,
            })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?
    }

    pub fn export_gds(&self) -> Result<ExportPayload, CoreError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::ExportGds { reply })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?
    }

    pub fn export_eval_config(
        &self,
        dest_dir: Option<PathBuf>,
    ) -> Result<(String, PathBuf), CoreError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::ExportEvalConfig { dest_dir, reply })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?
    }

    pub fn memory_stats(&self) -> Result<MemoryStats, CoreError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::MemoryStats { reply })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        let mut stats = rx
            .recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        // Only the IPC blocking pool enumerates directory metadata, never the owner.
        let perf = self.shared.current_perf();
        if let Some(dir) = self.shared.cache_dir(&perf) {
            stats.disk_cache_used_bytes =
                laylark_serve::gds_cache_stats(&dir, stats.disk_cache_max_bytes)
                    .map_or(0, |s| s.total_bytes);
        }
        Ok(stats)
    }

    #[cfg(test)]
    pub fn budget_stats(&self) -> Result<BudgetStats, CoreError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Cmd::BudgetStats { reply })
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))?;
        rx.recv()
            .map_err(|_| CoreError::simple(503, "Core thread stopped"))
    }
}

struct PendingCommit {
    open_id: u64,
    target: ResolvedTarget,
    entry_name: Option<String>,
    candidate: PreparedCandidate,
    assembly_meta: Option<PreparedAssemblyMeta>,
    memory_limit: u64,
    reply: Sender<Result<OpenOutcome, CoreError>>,
}

fn cancelled_open_error() -> CoreError {
    CoreError {
        status: 499,
        message: "Open cancelled".into(),
        error: Some("cancelled".into()),
        diagnostics: None,
        active_cleared: false,
        restored: None,
    }
}

fn emit_stage(
    shared: &SharedControl,
    open_id: u64,
    target: &ResolvedTarget,
    stage: &str,
    done_bytes: Option<u64>,
    total_bytes: Option<u64>,
    indeterminate: bool,
) {
    shared.emit_progress(OpenProgress {
        open_id,
        file_name: target.display_name.clone(),
        stage: stage.to_string(),
        done_bytes,
        total_bytes,
        done_cells: None,
        total_cells: None,
        cache_hit: false,
        indeterminate,
    });
}

fn target_file_bytes(target: &ResolvedTarget) -> Option<u64> {
    std::fs::metadata(&target.resolved_path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

fn owner_loop(rx: Receiver<Cmd>, shared: Arc<SharedControl>) {
    let mut pending: Option<PendingCommit> = None;
    let mut budget_gen: u64 = 0;

    loop {
        budget_gen = budget_gen.wrapping_add(1);
        let memory_limit = pending
            .as_ref()
            .map(|p| p.memory_limit)
            .unwrap_or_else(|| shared.memory_limit());
        let Ok(budget) = Budget::new(
            Usage {
                limit: memory_limit,
                ..Usage::default()
            },
            None,
        ) else {
            return;
        };

        let mut active: Option<ActiveSession<'_>> = None;
        if let Some(PendingCommit {
            open_id,
            target,
            entry_name,
            candidate,
            assembly_meta,
            memory_limit: _,
            reply,
        }) = pending.take()
        {
            let total_bytes = target_file_bytes(&target);
            let is_gds = matches!(target.kind, TargetKind::Gds { .. });
            match ActiveSession::from_prepared(
                &budget,
                target.clone(),
                entry_name,
                candidate,
                assembly_meta,
            ) {
                Ok(session) => {
                    let keep_dir = (session.target.kind_label == "clipboard")
                        .then_some(session.target.folder.as_path());
                    shared.prune_clipboard_temp_dirs(keep_dir);
                    let summary = session.summary();
                    active = Some(session);
                    if !is_gds {
                        emit_stage(
                            &shared,
                            open_id,
                            &target,
                            "ready",
                            total_bytes,
                            total_bytes,
                            false,
                        );
                    }
                    let _ = reply.send(Ok(OpenOutcome::Opened(summary)));
                }
                Err(mut err) => {
                    shared.prune_clipboard_temp_dirs(None);
                    err.active_cleared = true;
                    emit_stage(&shared, open_id, &target, "error", None, total_bytes, false);
                    let _ = reply.send(Err(err));
                }
            }
        }

        let next = run_cycle(&rx, &budget, budget_gen, &mut active, &shared);
        // Explicitly drop active session (Engine + Design + all Leases) before Budget drops!
        drop(active);
        drop(budget);

        match next {
            NextCycle::Shutdown => {
                shared.prune_clipboard_temp_dirs(None);
                break;
            }
            NextCycle::CommitPrepared(next_commit) => {
                pending = Some(*next_commit);
            }
            NextCycle::Close { reply } => {
                shared.prune_clipboard_temp_dirs(None);
                let _ = reply.send(Ok(()));
            }
        }
    }
}

fn run_cycle<'a>(
    rx: &Receiver<Cmd>,
    budget: &'a Budget<'a>,
    #[cfg_attr(not(test), allow(unused_variables))] budget_gen: u64,
    active: &mut Option<ActiveSession<'a>>,
    shared: &Arc<SharedControl>,
) -> NextCycle {
    let mut last_poll = Instant::now();
    loop {
        let cmd = if active.is_some() {
            let wait = POLL_INTERVAL.saturating_sub(last_poll.elapsed());
            match rx.recv_timeout(wait) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(session) = active.as_mut() {
                        let _ = catch_unwind(AssertUnwindSafe(|| session.refresh(false, shared)));
                    }
                    last_poll = Instant::now();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return NextCycle::Shutdown,
            }
        } else {
            match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => return NextCycle::Shutdown,
            }
        };

        if active.is_some() && last_poll.elapsed() >= POLL_INTERVAL {
            if let Some(session) = active.as_mut() {
                let _ = catch_unwind(AssertUnwindSafe(|| session.refresh(false, shared)));
            }
            last_poll = Instant::now();
        }

        match cmd {
            Cmd::Open {
                open_id,
                cancel,
                source,
                entry_name,
                approval,
                #[cfg(test)]
                fetcher,
                reply,
            } => {
                if cancel.load(Ordering::SeqCst) {
                    let _ = reply.send(Err(cancelled_open_error()));
                    continue;
                }
                // P1 #1: When approval is provided, consume the exact staged PendingEnvelope BEFORE
                // touching disk (never re-run resolve_target() which could fall through to E.5/lyk/gds).
                let resolved = if let Some(appr) = approval.as_ref() {
                    let path_key = match &source {
                        OpenSource::Path(path) => match std::path::absolute(path) {
                            Ok(a) => crate::settings::normalize_path_key(&a.to_string_lossy()),
                            Err(e) => {
                                shared.clear_pending_envelope();
                                let _ = reply.send(Err(CoreError::simple(
                                    400,
                                    format!("Invalid path {}: {e}", path.display()),
                                )));
                                continue;
                            }
                        },
                        OpenSource::Clipboard { .. } => {
                            crate::settings::normalize_path_key(CLIPBOARD_ENVELOPE_PATH)
                        }
                    };
                    let Some(expected_sha) = appr.envelope_sha256.as_deref() else {
                        shared.clear_pending_envelope();
                        let _ = reply.send(Err(CoreError::simple(
                            400,
                            "Envelope approval requires envelopeSha256.",
                        )));
                        continue;
                    };
                    let Some(pending) =
                        shared.take_matching_pending_envelope(&path_key, expected_sha)
                    else {
                        let _ = reply.send(Err(CoreError::simple(
                            409,
                            "Pending envelope approval expired or digest mismatch; reopen the file to re-approve.",
                        )));
                        continue;
                    };
                    ResolvedTarget {
                        kind: TargetKind::Envelope {
                            bytes: pending.bytes,
                        },
                        opened_path: pending.opened_path,
                        resolved_path: pending.resolved_path,
                        folder: pending.folder,
                        display_name: pending.display_name,
                        kind_label: "envelope",
                    }
                } else {
                    match source {
                        OpenSource::Path(path) => match resolve_target(&path) {
                            Ok(r) => r,
                            Err(e) => {
                                let _ = reply.send(Err(e));
                                continue;
                            }
                        },
                        OpenSource::Clipboard { kind, text } => {
                            match resolve_clipboard(&kind, text, open_id, shared) {
                                Ok(r) => r,
                                Err(e) => {
                                    let _ = reply.send(Err(e));
                                    continue;
                                }
                            }
                        }
                    }
                };
                let candidate_clipboard_dir =
                    (resolved.kind_label == "clipboard").then(|| resolved.folder.clone());
                let cleanup_candidate_clipboard = || {
                    if let Some(ref dir) = candidate_clipboard_dir {
                        shared.remove_clipboard_temp_dir(dir);
                    }
                };
                if cancel.load(Ordering::SeqCst) {
                    cleanup_candidate_clipboard();
                    let total_bytes = target_file_bytes(&resolved);
                    emit_stage(
                        shared,
                        open_id,
                        &resolved,
                        "cancelled",
                        None,
                        total_bytes,
                        false,
                    );
                    let _ = reply.send(Err(cancelled_open_error()));
                    continue;
                }
                let total_bytes = target_file_bytes(&resolved);
                let is_gds = matches!(resolved.kind, TargetKind::Gds { .. });
                let target_limit = shared.memory_limit();
                if !is_gds {
                    emit_stage(
                        shared,
                        open_id,
                        &resolved,
                        "building",
                        Some(0),
                        total_bytes,
                        true,
                    );
                }
                // Transactional two-phase prepare: build and validate the candidate design BEFORE
                // dropping any currently active session or budget, so cancellation or failure
                // preserves the live session intact in milliseconds with zero reload.
                let cancel_for_open = Arc::clone(&cancel);
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    prepare_candidate(
                        &resolved,
                        entry_name,
                        approval,
                        #[cfg(test)]
                        fetcher,
                        open_id,
                        Some(cancel_for_open),
                        target_limit,
                        shared,
                    )
                }));
                if cancel.load(Ordering::SeqCst) {
                    drop(outcome);
                    cleanup_candidate_clipboard();
                    emit_stage(
                        shared,
                        open_id,
                        &resolved,
                        "cancelled",
                        None,
                        total_bytes,
                        false,
                    );
                    let _ = reply.send(Err(cancelled_open_error()));
                    continue;
                }
                match outcome {
                    Ok(Ok(PreparedStep::ApprovalRequired(inspection))) => {
                        let _ = reply.send(Ok(OpenOutcome::ApprovalRequired {
                            approval_required: true,
                            inspection,
                        }));
                    }
                    Ok(Ok(PreparedStep::Ready(candidate, effective_entry, assembly_meta))) => {
                        if active.is_some() || budget.usage().limit != target_limit {
                            return NextCycle::CommitPrepared(Box::new(PendingCommit {
                                open_id,
                                target: resolved,
                                entry_name: effective_entry,
                                candidate,
                                assembly_meta,
                                memory_limit: target_limit,
                                reply,
                            }));
                        }
                        match ActiveSession::from_prepared(
                            budget,
                            resolved.clone(),
                            effective_entry,
                            candidate,
                            assembly_meta,
                        ) {
                            Ok(session) => {
                                let keep_dir = (session.target.kind_label == "clipboard")
                                    .then_some(session.target.folder.as_path());
                                shared.prune_clipboard_temp_dirs(keep_dir);
                                let summary = session.summary();
                                *active = Some(session);
                                last_poll = Instant::now();
                                if !is_gds {
                                    emit_stage(
                                        shared,
                                        open_id,
                                        &resolved,
                                        "ready",
                                        total_bytes,
                                        total_bytes,
                                        false,
                                    );
                                }
                                let _ = reply.send(Ok(OpenOutcome::Opened(summary)));
                            }
                            Err(err) => {
                                cleanup_candidate_clipboard();
                                emit_stage(
                                    shared,
                                    open_id,
                                    &resolved,
                                    "error",
                                    None,
                                    total_bytes,
                                    false,
                                );
                                let _ = reply.send(Err(err));
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        cleanup_candidate_clipboard();
                        emit_stage(
                            shared,
                            open_id,
                            &resolved,
                            if err.status == 499 {
                                "cancelled"
                            } else {
                                "error"
                            },
                            None,
                            total_bytes,
                            false,
                        );
                        let _ = reply.send(Err(err));
                    }
                    Err(_) => {
                        cleanup_candidate_clipboard();
                        emit_stage(
                            shared,
                            open_id,
                            &resolved,
                            "error",
                            None,
                            total_bytes,
                            false,
                        );
                        let _ = reply.send(Err(CoreError::simple(
                            500,
                            "The core panicked while opening this design.",
                        )));
                    }
                }
            }
            Cmd::Close { reply } => {
                if active.is_some() {
                    return NextCycle::Close { reply };
                }
                shared.prune_clipboard_temp_dirs(None);
                let _ = reply.send(Ok(()));
            }
            Cmd::Current { reply } => {
                let _ = reply.send(active.as_ref().map(ActiveSession::summary));
            }
            Cmd::Request {
                path,
                body,
                render_token,
                reply,
            } => {
                let result = match active.as_mut() {
                    Some(session) => match catch_unwind(AssertUnwindSafe(|| {
                        session.handle_request(&path, &body, render_token, shared)
                    })) {
                        Ok(res) => res,
                        Err(_) => Err(CoreError::simple(
                            500,
                            format!("The core failed while handling {path}"),
                        )),
                    },
                    None => Err(CoreError::simple(404, "No design is currently open.")),
                };
                let _ = reply.send(result);
            }
            Cmd::RenderRgba {
                request,
                mailbox,
                cancel,
                reply,
            } => {
                let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), CoreError> {
                    let session = active
                        .as_mut()
                        .ok_or_else(|| CoreError::simple(404, "No design is currently open."))?;
                    if cancel.load(Ordering::Acquire) {
                        let _ = reply.send(Ok(laylark_serve::RgbaStreamSummary {
                            cancelled: true,
                            ..Default::default()
                        }));
                        mailbox.finish();
                        return Ok(());
                    }
                    session.task = None;
                    let snapshot = match &mut session.design {
                        ActiveDesign::Laylark(d) => d
                            .rgba_snapshot()
                            .map_err(|e| CoreError::simple(500, format!("{e:?}")))?,
                        ActiveDesign::Gds(d) => d.rgba_snapshot(),
                        ActiveDesign::SourceOnly(_) => {
                            return Err(CoreError::simple(
                                409,
                                "No layout recording is available while viewing source only.",
                            ));
                        }
                    };
                    let memory =
                        shared.rgba_memory(session.budget.managed_bytes(), mailbox.bytes());
                    let workers = shared.current_perf().effective_workers();
                    let engines = session.rgba.clone();
                    let (tx, mail, stop) = (reply.clone(), mailbox.clone(), cancel.clone());
                    let handle = std::thread::Builder::new()
                        .name("laylark-rgba".into())
                        .spawn(move || {
                            let result = catch_unwind(AssertUnwindSafe(|| {
                                snapshot(&engines, &request, memory, workers, &stop, &|p| {
                                    mail.publish(p)
                                })
                            }))
                            .map_err(|_| CoreError::simple(500, "RGBA render failed"))
                            .and_then(|result| {
                                result.map_err(|e| CoreError::simple(500, e.to_string()))
                            });
                            let _ = tx.send(result);
                            mail.finish();
                        })
                        .map_err(|e| CoreError::simple(500, e.to_string()))?;
                    session.task = Some(RenderTask {
                        cancel,
                        handle: Some(handle),
                    });
                    Ok(())
                }))
                .unwrap_or_else(|_| Err(CoreError::simple(500, "RGBA snapshot failed")));
                if let Err(error) = result {
                    let _ = reply.send(Err(error));
                    mailbox.finish();
                }
            }
            Cmd::TextSnapshot { reply } => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let session = active
                        .as_mut()
                        .ok_or_else(|| CoreError::simple(404, "No design is currently open."))?;
                    match &mut session.design {
                        ActiveDesign::Laylark(d) => d
                            .text_snapshot()
                            .map_err(|e| CoreError::simple(500, format!("{e:?}"))),
                        ActiveDesign::Gds(d) => Ok(d.text_snapshot()),
                        ActiveDesign::SourceOnly(_) => Err(CoreError::simple(
                            409,
                            "No layout recording is available while viewing source only.",
                        )),
                    }
                }))
                .unwrap_or_else(|_| Err(CoreError::simple(500, "Text snapshot failed")));
                let _ = reply.send(result);
            }
            Cmd::RenderParallel {
                jobs,
                cancel,
                on_layer,
                reply,
            } => {
                let result = match active.as_mut() {
                    Some(session) => match catch_unwind(AssertUnwindSafe(|| {
                        session.task = None;
                        session.rgba = Default::default();
                        session.render_layers_parallel(&jobs, &cancel, shared, on_layer)
                    })) {
                        Ok(res) => res,
                        Err(_) => Err(CoreError::simple(
                            500,
                            "The core failed during parallel layer rendering.",
                        )),
                    },
                    None => Err(CoreError::simple(404, "No design is currently open.")),
                };
                let _ = reply.send(result);
            }
            Cmd::ApplyRuntimeLimits {
                page_cache_bytes,
                cache,
                workers,
            } => {
                if let Some(session) = active.as_mut() {
                    session.apply_runtime_limits(page_cache_bytes, cache, workers);
                }
            }
            Cmd::ExportGds { reply } => {
                let result = match active.as_mut() {
                    Some(session) => {
                        match catch_unwind(AssertUnwindSafe(|| session.export_gds(shared))) {
                            Ok(res) => res,
                            Err(_) => Err(CoreError::simple(
                                500,
                                "The core failed while exporting GDS.",
                            )),
                        }
                    }
                    None => Err(CoreError::simple(404, "No design is currently open.")),
                };
                let _ = reply.send(result);
            }
            Cmd::ExportEvalConfig { dest_dir, reply } => {
                let result = match active.as_ref() {
                    Some(session) => match catch_unwind(AssertUnwindSafe(|| {
                        session.export_eval_config(shared, dest_dir.as_deref())
                    })) {
                        Ok(res) => res,
                        Err(_) => Err(CoreError::simple(
                            500,
                            "The core failed while exporting eval-config.json.",
                        )),
                    },
                    None => Err(CoreError::simple(404, "No design is currently open.")),
                };
                let _ = reply.send(result);
            }
            Cmd::MemoryStats { reply } => {
                let perf = shared.current_perf();
                let limit = shared.memory_limit();
                let (pages, page_limit) = match active.as_ref().map(|s| &s.design) {
                    Some(ActiveDesign::Gds(gds)) => gds.page_cache_usage(),
                    Some(ActiveDesign::Laylark(d)) => {
                        (d.page_cache_bytes(), perf.page_cache_bytes().min(limit))
                    }
                    Some(ActiveDesign::SourceOnly(_)) | None => {
                        (0, perf.page_cache_bytes().min(limit))
                    }
                };
                let tile_cache_bytes = match active.as_ref().map(|s| &s.design) {
                    Some(ActiveDesign::Gds(gds)) => gds.tile_cache_bytes(),
                    _ => 0,
                };
                let cache = active
                    .as_ref()
                    .map(|s| s.rgba.cache_stats())
                    .unwrap_or_default();
                let process = process_memory();
                let _ = reply.send(MemoryStats {
                    process_working_set_bytes: process.map(|v| v.0),
                    process_private_bytes: process.map(|v| v.1),
                    page_entries_bytes: cache.entries_bytes,
                    page_chunks_bytes: cache.chunks_bytes,
                    page_refs_bytes: cache.refs_bytes,
                    page_cache_hits: cache.hits,
                    page_cache_misses: cache.misses,
                    page_cache_rebuilds: cache.rebuilds,
                    shared_cache_limit_bytes: cache.capacity,
                    mask_cache_bytes: cache.mask_bytes,
                    tile_cache_bytes,
                    managed_used_bytes: budget.managed_bytes(),
                    managed_limit_bytes: limit,
                    page_cache_bytes: pages,
                    page_cache_limit_bytes: page_limit,
                    disk_cache_used_bytes: 0,
                    disk_cache_max_bytes: perf.disk_cache_max_bytes(),
                    disk_cache_enabled: perf.disk_cache_enabled,
                });
            }
            #[cfg(test)]
            Cmd::BudgetStats { reply } => {
                let _ = reply.send(BudgetStats {
                    active: active.is_some(),
                    generation_id: budget_gen,
                    limit: budget.usage().limit,
                    pinned: budget.charged(Class::Pinned),
                    decoded: budget.charged(Class::Decoded),
                    scratch: budget.charged(Class::Scratch),
                    transfer: budget.charged(Class::Transfer),
                    display: budget.charged(Class::Display),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("repo root")
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "laylark-desktop-test-{label}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn json_req(core: &Core, path: &str, body: &Value) -> Value {
        let bytes = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(body).unwrap()
        };
        match core.request(path.into(), bytes).expect(path) {
            CoreReply::Json(s) => serde_json::from_str(&s).expect("valid JSON reply"),
            CoreReply::Binary(_) => panic!("expected JSON reply from {path}"),
        }
    }

    fn bin_req(core: &Core, path: &str, body: &Value) -> Vec<u8> {
        let bytes = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(body).unwrap()
        };
        match core.request(path.into(), bytes).expect(path) {
            CoreReply::Binary(b) => b,
            CoreReply::Json(s) => panic!("expected binary reply from {path}, got {s}"),
        }
    }

    fn open_session(core: &Core) -> (String, String) {
        let opened = json_req(
            core,
            "control",
            &serde_json::json!({
                "op": "open",
                "request": "1",
                "lldb_version": 1,
                "vectors": 15,
                "planes": 511,
                "filter_groups": false,
                "electrical": {"connectivity": false, "assertions": false, "check_full": false},
                "viewport": {
                    "op": "view",
                    "device_box": ["0", "0", "1024", "768"],
                    "credit": "67108864",
                    "grid": {
                        "center": [{"num": "0", "den": 1}, {"num": "0", "den": 1}],
                        "dbu_per_pixel": {"num": "1", "den": 1},
                        "dpr": {"num": "1", "den": 1},
                        "offset": [0, 0],
                        "cross_width": 1,
                        "halo": false
                    }
                }
            }),
        );
        (
            opened["revision"].as_str().unwrap().to_string(),
            opened["view"].as_str().unwrap().to_string(),
        )
    }

    #[test]
    fn site_cases_eval_config_entries_level_pick_stop_depth_queries_and_check() {
        let core = Core::new();
        let cfg = repo_root().join("site/src/cases/eval-config.json");
        let summary = core.open(cfg.clone(), None).expect("open site eval-config");
        assert_eq!(summary.kind, "config");

        let (mut rev, mut view) = open_session(&core);
        let load = json_req(&core, "load", &Value::Null);
        assert_eq!(load["entry_name"], "sky_ota2");

        // Offline check on sky_ota2 passes 25/25 assertions with zero violations!
        let check = json_req(&core, "check", &serde_json::json!({ "level": "full" }));
        assert_eq!(check["completed"], true);
        let top0 = &check["tops"][0];
        assert_eq!(top0["completed"], true);
        assert_eq!(top0["summary"]["state_counts"]["satisfied"], 25);
        assert_eq!(top0["summary"]["state_counts"]["violation"], 0);
        assert_eq!(top0["summary"]["state_counts"]["unchecked"], 0);

        // Verified GDS export succeeds on clean recording.
        let export = core.export_gds().expect("export GDS");
        assert!(export.bytes.len() > 64);
        assert!(export.suggested_name.ends_with(".gds"));

        // Exact + Level-mode pick + stop_depth pick + source + search + replay_interval.
        let record_bytes = bin_req(&core, "record", &Value::Null);
        let record_slice = record_bytes.as_slice();
        let side = laylark_record::sidecar::Sidecar::open(&record_slice, record_slice.len() as u64)
            .expect("open sidecar");
        let stored = side
            .load_graph(record_slice.len() as u64)
            .expect("load graph");
        let root_node = stored.graph().roots()[0];

        let exact = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "exact",
                "revision": rev,
                "view": view,
                "request": "2",
                "group": 0,
                "node": root_node
            }),
        );
        assert_eq!(exact["status"], "ok");
        let bounds_fallback = serde_json::json!(["-1000000", "-1000000", "1000000", "1000000"]);
        let bounds = if exact["structure"]["spatial_bounds"].is_array() {
            &exact["structure"]["spatial_bounds"]
        } else {
            &bounds_fallback
        };

        let layers: Vec<[u16; 2]> = {
            let mut set = std::collections::BTreeSet::new();
            for l in stored.graph().layers() {
                set.insert([l.0, l.1]);
            }
            set.into_iter().collect()
        };
        assert!(!layers.is_empty());

        let level_pick = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "pick",
                "revision": rev,
                "view": view,
                "request": "3",
                "group": 0,
                "root": root_node,
                "window": bounds,
                "layers": layers,
                "mode": "level",
                "limit": 16,
                "max_depth": 32,
                "path_scratch": "1048576"
            }),
        );
        assert_eq!(level_pick["stage"], "exact");
        assert!(!level_pick["hits"].as_array().unwrap().is_empty());

        let stopped_pick = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "pick",
                "revision": rev,
                "view": view,
                "request": "4",
                "group": 0,
                "root": root_node,
                "window": bounds,
                "layers": layers,
                "mode": "through",
                "limit": 16,
                "max_depth": 32,
                "stop_depth": 1,
                "path_scratch": "1048576"
            }),
        );
        assert_eq!(stopped_pick["stage"], "exact");
        assert!(
            stopped_pick["hits"]
                .as_array()
                .unwrap()
                .iter()
                .all(|h| h["path"].as_array().unwrap().len() <= 1)
        );

        let through_pick = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "pick",
                "revision": rev,
                "view": view,
                "request": "5",
                "group": 0,
                "root": root_node,
                "window": bounds,
                "layers": layers,
                "mode": "through",
                "limit": 16,
                "max_depth": 32,
                "path_scratch": "1048576"
            }),
        );
        let hit = through_pick["hits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| !h["ordinal"].is_null())
            .expect("at least one element hit");
        let hit_node = hit["node"].as_u64().unwrap() as u32;
        let hit_ord = hit["ordinal"].as_str().unwrap();

        let src = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "source",
                "revision": rev,
                "view": view,
                "request": "6",
                "group": 0,
                "node": hit_node,
                "ordinal": hit_ord,
                "root": 0,
                "path": hit["path"],
                "tier": "default"
            }),
        );
        assert_eq!(src["status"], "ok");
        let loc = &src["trace"][0]["source"];
        let search_file = format!(
            "{}/{}",
            loc["root"].as_str().unwrap(),
            loc["file"].as_str().unwrap()
        );
        let line = loc["line"].as_u64().unwrap();
        let search = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "search",
                "revision": rev,
                "view": view,
                "request": "7",
                "group": 0,
                "file": search_file,
                "lines": [line, line + 1],
                "limit": 16,
                "offset": "0",
                "tier": "default"
            }),
        );
        assert_eq!(search["status"], "hit");

        // Replay interval verification.
        let index = side
            .content_index(record_bytes.len() as u64)
            .unwrap()
            .unwrap();
        let seg_hash = stored.graph().node(hit_node).unwrap().segment.unwrap();
        let prov_block = *index.provenance.get(&hit_node).unwrap() as usize;
        let prov_bytes = side
            .block_bytes(prov_block, record_bytes.len() as u64)
            .unwrap();
        let prov_hash = laylark_record::Hash::of(&prov_bytes);
        let ord_u64: u64 = hit_ord.parse().unwrap();
        let replay = bin_req(
            &core,
            "replay_interval",
            &serde_json::json!({
                "node": hit_node.to_string(),
                "cold": src["cold"],
                "start": hit_ord,
                "end": (ord_u64 + 1).to_string(),
                "segment": seg_hash.to_string(),
                "default_provenance": prov_hash.to_string()
            }),
        );
        assert!(!replay.is_empty());

        // Switch @entry: sky_ota2 -> sky -> gf!
        for next_entry in ["sky", "gf"] {
            let status = json_req(
                &core,
                "entry",
                &serde_json::json!({ "entry_name": next_entry }),
            );
            assert!(status["invalidation"].is_object());
            rev = status["invalidation"]["revision"]
                .as_str()
                .unwrap()
                .to_string();
            view = status["invalidation"]["view"].as_str().unwrap().to_string();
            let loaded = json_req(&core, "load", &Value::Null);
            assert_eq!(loaded["entry_name"], next_entry);
            assert!(!rev.is_empty() && !view.is_empty());
        }
    }

    #[test]
    fn single_file_save_409_conflict_folder_open_and_budget_drop_on_switch() {
        let dir = temp_dir("save-switch");
        let main_lyk = dir.join("main.lyk");
        let source = "\
from __future__ import laylark_0_2
METAL = layer(1, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name=\"leaf\", tech=T)
def leaf():
    place(box((0, 0), (2, 1)), layer=METAL)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(leaf())
";
        std::fs::write(&main_lyk, source).unwrap();

        let core = Core::new();
        // Open by folder auto-detects main.lyk!
        let opened = core.open(dir.clone(), None).expect("open folder");
        assert_eq!(opened.kind, "folder");
        assert_eq!(PathBuf::from(&opened.resolved_path), main_lyk);
        let stats1 = core.budget_stats().unwrap();
        assert!(stats1.active);

        let (rev, view) = open_session(&core);
        // Trigger vector render so leases are allocated on Budget #1.
        let begin_reply = bin_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "tx_begin",
                "revision": rev,
                "view": view,
                "request": "2",
                "tx_id": "2",
                "group": 0,
                "layer": [1, 0],
                "covered_box": ["0", "0", "1024", "768"],
                "step": 1,
                "target": "vectors",
                "kinds": 15,
                "expected": null
            }),
        );
        assert!(!begin_reply.is_empty());

        // Stale base returns 409 conflict without modifying disk.
        let stale_err = core
            .request(
                "save".into(),
                serde_json::to_vec(&serde_json::json!({
                    "base": "0".repeat(64),
                    "text": format!("{source}# stale\n")
                }))
                .unwrap(),
            )
            .unwrap_err();
        assert_eq!(stale_err.status, 409);
        assert_eq!(std::fs::read_to_string(&main_lyk).unwrap(), source);

        // Save with matching base succeeds and updates disk.
        let status = json_req(&core, "status", &Value::Null);
        let base = status["base"].as_str().unwrap().to_string();
        let updated = format!("{source}# saved-by-test\n");
        let saved = json_req(
            &core,
            "save",
            &serde_json::json!({ "base": base, "text": updated }),
        );
        assert_ne!(saved["saved"].as_str().unwrap(), base);
        assert_eq!(std::fs::read_to_string(&main_lyk).unwrap(), updated);

        // External disk edit triggers 409 on next save using old base.
        std::fs::write(&main_lyk, format!("{updated}# external-edit\n")).unwrap();
        let ext_err = core
            .request(
                "save".into(),
                serde_json::to_vec(&serde_json::json!({
                    "base": saved["saved"],
                    "text": format!("{updated}# conflicting-draft\n")
                }))
                .unwrap(),
            )
            .unwrap_err();
        assert_eq!(ext_err.status, 409);

        // Switching to a second design drops old Budget & leases and increments budget generation!
        let dir2 = temp_dir("second");
        let second_lyk = dir2.join("other.lyk");
        std::fs::write(&second_lyk, source).unwrap();
        let opened2 = core.open(second_lyk.clone(), None).expect("switch design");
        assert_eq!(opened2.kind, "file");
        let stats2 = core.budget_stats().unwrap();
        assert!(stats2.active);
        assert!(stats2.generation_id > stats1.generation_id);
        assert_eq!(stats2.pinned, 0);
        assert_eq!(stats2.decoded, 0);

        // Closing drops everything cleanly and leaves zero leases charged.
        core.close().unwrap();
        let stats3 = core.budget_stats().unwrap();
        assert!(!stats3.active);
        assert!(stats3.generation_id > stats2.generation_id);
        assert_eq!(stats3.pinned, 0);
        assert_eq!(stats3.decoded, 0);
        assert_eq!(stats3.scratch, 0);
        assert_eq!(stats3.transfer, 0);
        assert_eq!(stats3.display, 0);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn export_gds_rejects_lenient_mode_and_allows_conservative_mode() {
        let dir = temp_dir("gds-eval-mode");
        let main_lyk = dir.join("main.lyk");
        let source = "\
from __future__ import laylark_0_2
METAL = layer(1, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name=\"leaf\", tech=T)
def leaf():
    place(box((0, 0), (2, 1)), layer=METAL)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(leaf())
";
        std::fs::write(&main_lyk, source).unwrap();

        let lenient_cfg = dir.join("lenient.json");
        std::fs::write(
            &lenient_cfg,
            serde_json::json!({
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "roots": { "app": { "path": "." } },
                "entry_root": "app",
                "entry_file": "main.lyk",
                "entry_name": "main",
                "mode": "lenient"
            })
            .to_string(),
        )
        .unwrap();

        let conservative_cfg = dir.join("conservative.json");
        std::fs::write(
            &conservative_cfg,
            serde_json::json!({
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "roots": { "app": { "path": "." } },
                "entry_root": "app",
                "entry_file": "main.lyk",
                "entry_name": "main",
                "mode": "conservative"
            })
            .to_string(),
        )
        .unwrap();

        let core = Core::new();
        core.open(lenient_cfg, None).expect("open lenient config");
        let report = json_req(&core, "report", &Value::Null);
        assert_eq!(report["modes"]["eval_mode"], "lenient");
        let evidence = json_req(&core, "evidence", &Value::Null);
        assert_eq!(evidence["eval_mode"], "lenient");

        let err = core
            .export_gds()
            .expect_err("lenient evaluation must refuse GDS export");
        assert_eq!(err.status, 409);
        assert!(
            err.message.to_ascii_lowercase().contains("lenient")
                || err.message.to_ascii_lowercase().contains("conservative"),
            "unexpected lenient export error: {}",
            err.message
        );

        core.open(conservative_cfg, None)
            .expect("open conservative config");
        let report2 = json_req(&core, "report", &Value::Null);
        assert_eq!(report2["modes"]["eval_mode"], "conservative");
        let exported = core
            .export_gds()
            .expect("conservative clean evaluation must export GDS");
        assert!(exported.bytes.len() > 64);
        assert!(exported.suggested_name.ends_with(".gds"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_open_preserves_prior_design_or_keeps_empty_state_consistent() {
        let dir = temp_dir("failed-open");
        let good_lyk = dir.join("good.lyk");
        let bad_lyk = dir.join("bad.lyk");
        let binary_lyk = dir.join("binary.lyk");
        let bad_json = dir.join("broken.json");
        let bad_schema = dir.join("bad-schema.json");

        let source = "\
from __future__ import laylark_0_2
METAL = layer(1, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name=\"leaf\", tech=T)
def leaf():
    place(box((0, 0), (2, 1)), layer=METAL)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(leaf())
";
        std::fs::write(&good_lyk, source).unwrap();
        std::fs::write(
            &bad_lyk,
            "from __future__ import laylark_0_2\ndef broken(:\n",
        )
        .unwrap();
        std::fs::write(&binary_lyk, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
        std::fs::write(&bad_json, "{not valid json").unwrap();
        std::fs::write(&bad_schema, r#"{"schema":"wrong","schema_version":"0.2"}"#).unwrap();

        let core = Core::new();
        assert_eq!(core.current().unwrap(), None);

        // Starting from empty: invalid JSON & non-UTF-8 .lyk leave core empty cleanly.
        let e1 = core.open(bad_json.clone(), None).unwrap_err();
        assert_eq!(e1.status, 400);
        assert!(!e1.active_cleared);
        assert!(e1.restored.is_none());
        assert_eq!(core.current().unwrap(), None);

        let e2 = core.open(binary_lyk.clone(), None).unwrap_err();
        assert_eq!(e2.status, 422);
        assert!(!e2.active_cleared);
        assert!(e2.restored.is_none());
        assert_eq!(core.current().unwrap(), None);

        // Valid UTF-8 .lyk with syntax errors opens in source-only mode so code & diagnostics load.
        let bad_opened = core.open(bad_lyk.clone(), None).expect("broken .lyk opens in source-only mode");
        assert_eq!(bad_opened.display_name, "bad.lyk");
        let bad_status = json_req(&core, "status", &Value::Null);
        assert_eq!(bad_status["no_recording"], true);
        assert_eq!(bad_status["stale"], true);
        assert!(!bad_status["diagnostics"].as_array().unwrap().is_empty());
        core.close().unwrap();
        assert_eq!(core.current().unwrap(), None);

        // Open a valid design first.
        let good = core.open(good_lyk.clone(), None).expect("open good.lyk");
        let stats_before = core.budget_stats().unwrap();
        assert!(stats_before.active);

        // Invalid JSON syntax is rejected before touching the active design or budget.
        let e3 = core.open(bad_json.clone(), None).unwrap_err();
        assert_eq!(e3.status, 400);
        assert!(!e3.active_cleared);
        assert!(e3.restored.is_none());
        assert_eq!(core.current().unwrap().as_ref(), Some(&good));
        assert_eq!(
            core.budget_stats().unwrap().generation_id,
            stats_before.generation_id
        );

        // Valid JSON with invalid E.5 schema leaves prior design untouched on the same budget.
        let e4 = core.open(bad_schema.clone(), None).unwrap_err();
        assert!(!e4.active_cleared);
        assert!(e4.restored.is_none());
        assert_eq!(core.current().unwrap().as_ref(), Some(&good));
        assert_eq!(
            core.budget_stats().unwrap().generation_id,
            stats_before.generation_id
        );

        // Non-UTF-8 binary .lyk leaves prior design untouched on the same budget and fully usable.
        let e5 = core.open(binary_lyk.clone(), None).unwrap_err();
        assert_eq!(e5.status, 422);
        assert!(!e5.active_cleared);
        assert!(e5.restored.is_none());
        assert_eq!(core.current().unwrap().as_ref(), Some(&good));
        assert_eq!(
            core.budget_stats().unwrap().generation_id,
            stats_before.generation_id
        );
        let (rev, view) = open_session(&core);
        assert!(!rev.is_empty() && !view.is_empty());
        let loaded = json_req(&core, "load", &Value::Null);
        assert_eq!(loaded["entry_name"], "main");

        // Even if the active file is deleted/renamed on disk while a failing open runs,
        // transactional prepare never drops the live session.
        std::fs::remove_file(&good_lyk).unwrap();
        let e6 = core.open(binary_lyk.clone(), None).unwrap_err();
        assert_eq!(e6.status, 422);
        assert!(!e6.active_cleared);
        assert!(e6.restored.is_none());
        assert_eq!(core.current().unwrap().as_ref(), Some(&good));
        assert_eq!(
            core.budget_stats().unwrap().generation_id,
            stats_before.generation_id
        );
        core.close().unwrap();
        assert_eq!(core.current().unwrap(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn direct_gds_open_inventory_control_queries_export_409_and_budget_switch() {
        let dir = temp_dir("direct-gds");
        let gen_lyk = dir.join("gen.lyk");
        let source = "\
from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name=\"unit\", tech=T)
def unit():
    place(box((0, 0), (10, 10)), layer=M1)

@cell(name=\"top\", tech=T)
def top():
    place(box((0, 0), (80, 80)), layer=M2)
    place(unit(), x=10, y=10, cols=2, rows=2, col_step=(20, 0), row_step=(0, 20))

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
";
        std::fs::write(&gen_lyk, source).unwrap();

        let core = Core::new();
        core.open(gen_lyk.clone(), None)
            .expect("open generator lyk");
        let exported = core.export_gds().expect("export generator gds");
        let gds_path = dir.join("sample.gds");
        std::fs::write(&gds_path, &exported.bytes).unwrap();
        core.close().unwrap();

        // 1) Open raw .gds directly (entry_name override ignored for read-only GDS).
        let summary = core
            .open(gds_path.clone(), Some("ignored".into()))
            .expect("open raw gds");
        assert_eq!(summary.kind, "gds");
        assert_eq!(summary.display_name, "sample.gds");
        assert_eq!(summary.entry_name, None);
        let stats_gds1 = core.budget_stats().unwrap();
        assert!(stats_gds1.active);

        // 2) /load exposes has_inventory + readonly_gds + gds_bytes, and /inventory returns compact graph.
        let load = json_req(&core, "load", &Value::Null);
        assert_eq!(load["has_inventory"], true);
        assert_eq!(load["readonly_gds"], true);
        assert_eq!(load["entry"], -1);
        assert!(load["entry_name"].is_null());
        assert_eq!(
            load["gds_bytes"].as_u64(),
            Some(exported.bytes.len() as u64)
        );

        let inv = json_req(&core, "inventory", &Value::Null);
        let roots = inv["roots"].as_array().expect("roots array");
        assert!(!roots.is_empty());
        let root_node = roots[0].as_u64().unwrap() as u32;
        let refs = json_req(
            &core,
            "node_refs",
            &serde_json::json!({"node":root_node, "offset":0, "limit":10, "revision":"1"}),
        );
        let root = inv["structs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["node"] == root_node)
            .unwrap();
        assert_eq!(refs["refs"], root["refs"]);
        assert_eq!(refs["total"], root["refCount"]);
        let layers = inv["layers"].as_array().expect("layers array");
        assert!(layers.contains(&serde_json::json!([1, 0])));
        assert!(layers.contains(&serde_json::json!([2, 0])));
        assert!(!inv["structs"].as_array().unwrap().is_empty());

        // 3) control: open -> view -> tx_begin -> pick -> exact -> source (unavailable).
        let (rev, view0) = open_session(&core);
        let view_reply = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "view",
                "request": "2",
                "device_box": ["0", "0", "800", "600"],
                "credit": "67108864",
                "grid": {
                    "center": [{"num": "40", "den": 1}, {"num": "40", "den": 1}],
                    "dbu_per_pixel": {"num": "1", "den": 4},
                    "dpr": {"num": "1", "den": 1},
                    "offset": [0, 0],
                    "cross_width": 1,
                    "halo": false
                }
            }),
        );
        let view = view_reply["view"].as_str().unwrap().to_string();
        assert_ne!(view, view0);

        let lldb = bin_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "tx_begin",
                "revision": rev,
                "view": view,
                "request": "3",
                "tx_id": "3",
                "group": 0,
                "layer": [1, 0],
                "covered_box": ["0", "0", "800", "600"],
                "step": 1,
                "target": "vectors",
                "kinds": 15,
                "expected": null
            }),
        );
        assert!(!lldb.is_empty());

        let pick = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "pick",
                "revision": rev,
                "view": view,
                "request": "4",
                "group": 0,
                "root": root_node,
                "window": ["0", "0", "80", "80"],
                "layers": [[1, 0], [2, 0]],
                "mode": "through",
                "limit": 16,
                "max_depth": 16,
                "path_scratch": "1048576"
            }),
        );
        assert_eq!(pick["stage"], "exact");
        let hit = pick["hits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| !h["ordinal"].is_null())
            .expect("expected element hit in direct GDS");
        let hit_node = hit["node"].as_u64().unwrap() as u32;
        let hit_ord = hit["ordinal"].as_str().unwrap();

        let exact = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "exact",
                "revision": rev,
                "view": view,
                "request": "5",
                "group": 0,
                "node": hit_node,
                "ordinal": hit_ord
            }),
        );
        assert_eq!(exact["status"], "ok");

        let src = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "source",
                "revision": rev,
                "view": view,
                "request": "6",
                "group": 0,
                "node": hit_node,
                "ordinal": hit_ord,
                "root": 0,
                "path": hit["path"],
                "tier": "default"
            }),
        );
        assert_eq!(src["status"], "unavailable");

        // 4) export_gds on external read-only GDS returns 409.
        let export_err = core
            .export_gds()
            .expect_err("export_gds must reject external GDS");
        assert_eq!(export_err.status, 409);
        assert!(export_err.message.contains("read-only external GDS"));

        // 5) Switch .gds -> .lyk -> .gds -> close: Budget generation advances and zeroes cleanly.
        core.open(gen_lyk.clone(), None)
            .expect("switch from gds to lyk");
        let stats_lyk = core.budget_stats().unwrap();
        assert!(stats_lyk.active);
        assert!(stats_lyk.generation_id > stats_gds1.generation_id);

        core.open(gds_path.clone(), None)
            .expect("switch from lyk back to gds");
        let stats_gds2 = core.budget_stats().unwrap();
        assert!(stats_gds2.active);
        assert!(stats_gds2.generation_id > stats_lyk.generation_id);

        core.close().unwrap();
        let stats_closed = core.budget_stats().unwrap();
        assert!(!stats_closed.active);
        assert!(stats_closed.generation_id > stats_gds2.generation_id);
        assert_eq!(stats_closed.pinned, 0);
        assert_eq!(stats_closed.decoded, 0);
        assert_eq!(stats_closed.scratch, 0);
        assert_eq!(stats_closed.transfer, 0);
        assert_eq!(stats_closed.display, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn performance_memory_limit_applies_on_next_open_and_cancel_render_aborts_token() {
        let dir = temp_dir("perf-and-cancel");
        let lyk = dir.join("tiny.lyk");
        std::fs::write(
            &lyk,
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "class T(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
                "@cell(name=\"top\", tech=T)\n",
                "def top():\n",
                "    place(box((0, 0), (10, 10)), layer=M1)\n",
                "@entry(tech=T, dbu=nm, grid=nm)\n",
                "def main():\n",
                "    place(top())\n",
            ),
        )
        .unwrap();

        let core = Core::new();
        let events: Arc<Mutex<Vec<OpenProgress>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        core.set_progress_sink(Arc::new(move |ev| {
            sink_events.lock().unwrap().push(ev);
        }));

        // Update memory budget BEFORE first open -> owner loop must reallocate Budget with 512 MiB.
        let perf = PerformanceSettings {
            memory_limit_mb: 512,
            page_cache_mb: 64,
            workers: 2,
            disk_cache_enabled: true,
            disk_cache_dir: None,
            disk_cache_max_mb: 1024,
            ..PerformanceSettings::default()
        };
        core.set_performance(perf.clone());
        assert_eq!(core.performance(), perf);

        core.open(lyk.clone(), None).expect("open tiny.lyk");
        let stats = core.budget_stats().unwrap();
        assert_eq!(stats.limit, 512 * 1024 * 1024);

        // Progress sink received building -> ready events.
        {
            let recorded = events.lock().unwrap();
            assert!(
                recorded.iter().any(|e| e.stage == "building"),
                "expected building stage in {recorded:?}"
            );
            assert!(
                recorded.iter().any(|e| e.stage == "ready"),
                "expected ready stage in {recorded:?}"
            );
        }

        // Open I-07 control session, cancel token 5, then issue tx_begin with token 5 -> Cancelled!
        let open_reply = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "open",
                "request": "1",
                "lldb_version": 1,
                "vectors": 15,
                "planes": 511,
                "filter_groups": false,
                "electrical": { "connectivity": false, "assertions": false, "check_full": false },
                "viewport": {
                    "op": "view",
                    "device_box": ["0", "0", "256", "256"],
                    "credit": "67108864",
                    "grid": {
                        "center": [{"num": "5", "den": 1}, {"num": "5", "den": 1}],
                        "dbu_per_pixel": {"num": "1", "den": 1},
                        "dpr": {"num": "1", "den": 1},
                        "offset": [0, 0],
                        "cross_width": 1,
                        "halo": false
                    }
                }
            }),
        );
        let rev = open_reply["revision"].as_str().unwrap();
        let view = open_reply["view"].as_str().unwrap();

        core.cancel_render(5);
        let cancelled_reply = core
            .request_with_token(
                "control".into(),
                serde_json::to_vec(&serde_json::json!({
                    "op": "tx_begin",
                    "revision": rev,
                    "view": view,
                    "request": "2",
                    "tx_id": "2",
                    "group": 0,
                    "layer": [1, 0],
                    "covered_box": ["0", "0", "256", "256"],
                    "step": 1,
                    "target": "vectors",
                    "kinds": 15,
                    "expected": null
                }))
                .unwrap(),
                Some(5),
            )
            .unwrap();
        let CoreReply::Json(text) = cancelled_reply else {
            panic!("expected Cancelled JSON outcome");
        };
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["error"], "Cancelled");

        // Higher token (6 > 5) renders normally!
        let ok_reply = core
            .request_with_token(
                "control".into(),
                serde_json::to_vec(&serde_json::json!({
                    "op": "tx_begin",
                    "revision": rev,
                    "view": view,
                    "request": "3",
                    "tx_id": "3",
                    "group": 0,
                    "layer": [1, 0],
                    "covered_box": ["0", "0", "256", "256"],
                    "step": 1,
                    "target": "vectors",
                    "kinds": 15,
                    "expected": null
                }))
                .unwrap(),
                Some(6),
            )
            .unwrap();
        assert!(matches!(ok_reply, CoreReply::Binary(_)));

        // cancel_open with no in-flight open is a safe no-op and keeps active session intact.
        core.cancel_open();
        assert!(core.current().unwrap().is_some());

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gds_disk_cache_options_parallel_render_and_runtime_limits_end_to_end() {
        let dir = temp_dir("gds-parallel-e2e");
        let gen_lyk = dir.join("gen.lyk");
        let gds_path = dir.join("sample.gds");
        let cache_dir = dir.join("cache");
        std::fs::write(
            &gen_lyk,
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "M2 = layer(2, 0)\n",
                "class T(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
                "@cell(name=\"top\", tech=T)\n",
                "def top():\n",
                "    place(box((0, 0), (0.08, 0.08)), layer=M1)\n",
                "    place(box((0.01, 0.01), (0.07, 0.07)), layer=M2)\n",
                "@entry(tech=T, dbu=nm, grid=nm)\n",
                "def main():\n",
                "    place(top())\n",
            ),
        )
        .unwrap();

        let core = Core::new();
        core.open(gen_lyk, None).expect("open gen.lyk");
        let payload = core.export_gds().expect("export sample.gds");
        std::fs::write(&gds_path, &payload.bytes).unwrap();
        core.close().unwrap();

        let events: Arc<Mutex<Vec<OpenProgress>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        core.set_progress_sink(Arc::new(move |ev| sink.lock().unwrap().push(ev)));
        core.set_default_cache_dir(Some(cache_dir.clone()));
        core.set_performance(PerformanceSettings {
            memory_limit_mb: 512,
            page_cache_mb: 64,
            workers: 2,
            disk_cache_enabled: true,
            disk_cache_dir: None,
            disk_cache_max_mb: 512,
            ..PerformanceSettings::default()
        });

        // Cold open writes verified .llcache and reports CheckingCache -> Ready (cache_hit=false).
        core.open(gds_path.clone(), None).expect("cold open gds");
        {
            let log = events.lock().unwrap();
            assert!(log.iter().any(|e| e.stage == "checking_cache"));
            let ready = log
                .iter()
                .rfind(|e| e.stage == "ready")
                .expect("ready event");
            assert!(!ready.cache_hit);
        }
        let stats = laylark_serve::gds_cache_stats(&cache_dir, 512 << 20).unwrap();
        assert_eq!(stats.entries, 1);
        assert!(stats.total_bytes > 0);

        let memory = core.memory_stats().unwrap();
        #[cfg(windows)]
        assert!(
            memory.process_working_set_bytes.unwrap() > 0
                && memory.process_private_bytes.unwrap() > 0
        );
        assert!(
            memory.page_entries_bytes + memory.page_chunks_bytes + memory.page_refs_bytes
                <= memory.shared_cache_limit_bytes
        );
        let live = core.budget_stats().unwrap();
        assert_eq!(memory.managed_used_bytes, live.pinned + live.decoded);
        assert!(memory.managed_used_bytes > 0);
        assert!(
            memory.page_cache_bytes > 0 && memory.page_cache_bytes <= (64 << 20),
            "cold open should report prewarmed warm_pages within page_cache_limit_bytes, got {}",
            memory.page_cache_bytes
        );
        assert_eq!(
            serde_json::to_value(&memory).unwrap(),
            serde_json::json!({
                "managedUsedBytes": live.pinned + live.decoded, "managedLimitBytes": 512 << 20,
                "processWorkingSetBytes": memory.process_working_set_bytes,
                "processPrivateBytes": memory.process_private_bytes,
                "pageEntriesBytes":0,"pageChunksBytes":0,"pageRefsBytes":0,"pageCacheHits":0,
                "pageCacheMisses":0,"pageCacheRebuilds":0,"sharedCacheLimitBytes":0,"maskCacheBytes":0,
                "tileCacheBytes": 0, "pageCacheBytes": memory.page_cache_bytes, "pageCacheLimitBytes": 64 << 20,
                "diskCacheUsedBytes": stats.total_bytes, "diskCacheMaxBytes": 512 << 20, "diskCacheEnabled": true,
            })
        );

        // Runtime page_cache_mb update applies without closing.
        core.set_performance(PerformanceSettings {
            memory_limit_mb: 512,
            page_cache_mb: 128,
            workers: 2,
            disk_cache_enabled: true,
            disk_cache_dir: None,
            disk_cache_max_mb: 512,
            ..PerformanceSettings::default()
        });

        assert_eq!(
            core.memory_stats().unwrap().page_cache_limit_bytes,
            128 << 20
        );
        // Warm open hits disk cache (cache_hit=true).
        events.lock().unwrap().clear();
        core.open(gds_path.clone(), None).expect("warm open gds");
        {
            let log = events.lock().unwrap();
            let ready = log
                .iter()
                .rfind(|e| e.stage == "ready")
                .expect("warm ready");
            assert!(ready.cache_hit, "second open must hit verified disk cache");
        }

        // Open I-07 control session and run parallel render across both layers (coarse step 4 + fine step 1).
        let _ = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op": "open",
                "request": "1",
                "lldb_version": 1,
                "vectors": 15,
                "planes": 511,
                "filter_groups": false,
                "electrical": { "connectivity": false, "assertions": false, "check_full": false },
                "viewport": {
                    "op": "view",
                    "device_box": ["0", "0", "256", "256"],
                    "credit": "67108864",
                    "grid": {
                        "center": [{"num": "40", "den": 1}, {"num": "40", "den": 1}],
                        "dbu_per_pixel": {"num": "1", "den": 1},
                        "dpr": {"num": "1", "den": 1},
                        "offset": [0, 0],
                        "cross_width": 1,
                        "halo": false
                    }
                }
            }),
        );

        type StreamedPacket = (usize, u32, u32, bool, usize);
        let streamed: Arc<Mutex<Vec<StreamedPacket>>> = Arc::new(Mutex::new(Vec::new()));
        let s_clone = Arc::clone(&streamed);
        let sent = core
            .render_layer_events(
                vec![
                    ParallelLayerRequest {
                        layer: Layer(1, 0),
                        bitmap: true,
                        prefer_vectors: false,
                        whole_scope: false,
                        preview_step: Some(4),
                        focus_box: Some(Bounds {
                            min: [60, 60],
                            max: [196, 196],
                        }),
                        covered_box: Some(Bounds {
                            min: [0, 0],
                            max: [256, 256],
                        }),
                    },
                    ParallelLayerRequest {
                        layer: Layer(2, 0),
                        bitmap: false,
                        prefer_vectors: true,
                        whole_scope: true,
                        preview_step: None,
                        // Deliberately exclude the page from the viewport plan.
                        focus_box: None,
                        covered_box: Some(Bounds {
                            min: [220, 220],
                            max: [256, 256],
                        }),
                    },
                ],
                10,
                true,
                move |res| {
                    let pkt = match res {
                        LayerEvent::Partial(tile) => encode_partial_packet(tile),
                        LayerEvent::Finished(r) => encode_layer_packet(r),
                    };
                    let idx = u32::from_le_bytes(pkt[0..4].try_into().unwrap()) as usize;
                    let kind = u32::from_le_bytes(pkt[4..8].try_into().unwrap());
                    let step = u32::from_le_bytes(pkt[8..12].try_into().unwrap());
                    if idx == 0 && kind == 0 {
                        assert_eq!(pkt[12], 3);
                    }
                    let bitmap = (u32::from_le_bytes(pkt[12..16].try_into().unwrap()) & 1) != 0;
                    s_clone
                        .lock()
                        .unwrap()
                        .push((idx, kind, step, bitmap, pkt.len() - 16));
                    Ok(())
                },
            )
            .expect("render_layers_parallel");
        assert_eq!(sent.sent, 2);
        assert!(!sent.cancelled);

        let mut got = streamed.lock().unwrap().clone();
        assert!(got.iter().any(|r| r.1 == 5 && r.4 >= 20));
        let partial_bytes: usize = got.iter().filter(|r| r.1 == 5).map(|r| r.4 - 20).sum();
        assert!(partial_bytes > 0);
        got.retain(|r| r.1 != 5);
        got.sort_by_key(|r| r.0);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1, 0); // Ready
        assert_eq!(got[0].2, 4); // coarse step 4
        assert!(got[0].3); // bitmap
        assert_eq!(got[0].4, 0);
        assert_eq!(got[1].1, 0); // Ready
        assert_eq!(got[1].2, 1); // step 1
        assert!(got[1].4 > 0);
        assert!(!got[1].3);

        let wire = serde_json::to_value(&sent).unwrap();
        assert_eq!(wire["stats"]["completeVectors"], serde_json::json!([1]));
        assert_eq!(wire["stats"]["totalBytes"], partial_bytes + got[1].4);
        assert_eq!(wire["stats"]["pageRebuilds"], 1);
        // The viewport straddles both world axes. All four tile tasks
        // read the page already rebuilt for the sparse vector layer.
        assert_eq!(wire["stats"]["pageHits"], 4);
        assert_eq!(wire["stats"]["reducedCount"], 0);
        assert!(wire["stats"]["elapsedMs"].is_number());

        // A newly unhidden layer has its own batch-local index, with no prior cache.
        let job = ParallelLayerRequest {
            layer: Layer(2, 0),
            bitmap: true,
            prefer_vectors: false,
            whole_scope: false,
            preview_step: Some(4),
            focus_box: None,
            covered_box: None,
        };
        let subset = core
            .render_layers_parallel(vec![job.clone()], 11, |r| {
                assert_eq!(r.index, 0);
                assert_eq!(r.layer, Layer(2, 0));
                assert!(matches!(r.outcome, LayerOutcome::Ready { .. }));
                Ok(())
            })
            .unwrap();
        assert_eq!(subset.sent, 1);
        assert_eq!(subset.stats.page_rebuilds, 1);
        assert_eq!(subset.stats.page_hits, 0);
        assert!(subset.stats.tile_misses > 0);
        let memory = core.memory_stats().unwrap();
        let live = core.budget_stats().unwrap();
        assert!(memory.tile_cache_bytes > 0);
        assert_eq!(memory.managed_used_bytes, live.pinned + live.decoded);
        let repeated = core
            .render_layers_parallel(vec![job.clone()], 11, |_| Ok(()))
            .unwrap();
        assert_eq!(repeated.stats.tile_hits, subset.stats.tile_misses);
        assert_eq!(repeated.stats.tile_misses, 0);
        assert_eq!(repeated.stats.page_rebuilds, 0);
        let reduced = core
            .render_layers_parallel(
                vec![ParallelLayerRequest {
                    preview_step: Some(3),
                    ..job
                }],
                12,
                |_| Ok(()),
            )
            .unwrap();
        let wire = serde_json::to_value(reduced).unwrap();
        assert_eq!(wire["stats"]["reducedCount"], 1);
        assert_eq!(wire["stats"]["layers"][0]["reduceReason"], "invalid_scope");

        // Cancelled token skips immediately.
        core.cancel_render(20);
        let cancelled_hits = Arc::new(Mutex::new(0usize));
        let c_clone = Arc::clone(&cancelled_hits);
        let sent_cancelled = core
            .render_layers_parallel(
                vec![ParallelLayerRequest {
                    layer: Layer(1, 0),
                    bitmap: false,
                    prefer_vectors: false,
                    whole_scope: false,
                    preview_step: None,
                    focus_box: None,
                    covered_box: None,
                }],
                20,
                move |_| {
                    *c_clone.lock().unwrap() += 1;
                    Ok(())
                },
            )
            .expect("cancelled batch ok");
        assert_eq!(sent_cancelled.sent, 0);
        assert!(sent_cancelled.cancelled);
        assert_eq!(*cancelled_hits.lock().unwrap(), 0);
        assert_eq!(sent_cancelled.stats.total_bytes, 0);

        core.close().unwrap();
        assert_eq!(core.memory_stats().unwrap().managed_used_bytes, 0);
        assert_eq!(core.memory_stats().unwrap().tile_cache_bytes, 0);
        let _ = laylark_serve::gds_cache_clear(&cache_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_r1_transactional_open_idle_cancel_channel_error_and_cache_sync() {
        let dir = temp_dir("r1-desktop-fixes");
        let cache_dir = dir.join("cache");
        let gen_lyk = dir.join("gen_a.lyk");
        let gds_a = dir.join("design_a.gds");
        let gds_a_renamed = dir.join("design_a_moved.gds");
        let gds_bad = dir.join("broken.gds");
        std::fs::write(
            &gen_lyk,
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "M2 = layer(2, 0)\n",
                "class T(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
                "@cell(name=\"top\", tech=T)\n",
                "def top():\n",
                "    place(box((0, 0), (80, 80)), layer=M1)\n",
                "    place(box((10, 10), (70, 70)), layer=M2)\n",
                "@entry(tech=T, dbu=nm, grid=nm)\n",
                "def main():\n",
                "    place(top())\n",
            ),
        )
        .unwrap();
        let core = Core::new();
        core.open(gen_lyk, None).expect("open gen_a.lyk");
        let payload = core.export_gds().expect("export design_a.gds");
        std::fs::write(&gds_a, &payload.bytes).unwrap();
        core.close().unwrap();
        std::fs::write(&gds_bad, b"not-a-valid-gds").unwrap();
        core.set_default_cache_dir(Some(cache_dir.clone()));
        core.set_performance(PerformanceSettings {
            memory_limit_mb: 256,
            page_cache_mb: 64,
            workers: 2,
            disk_cache_enabled: true,
            disk_cache_dir: None,
            disk_cache_max_mb: 512,
            ..PerformanceSettings::default()
        });

        let summary_a = core.open(gds_a.clone(), None).expect("open gds_a");
        let gen_a = core.budget_stats().unwrap().generation_id;
        assert_eq!(core.budget_stats().unwrap().limit, 256 << 20);
        assert_eq!(
            laylark_serve::gds_cache_stats(&cache_dir, 512 << 20)
                .unwrap()
                .entries,
            1
        );

        // P1 #4: Calling cancel_open() while idle MUST NOT poison subsequent refresh on gds_a!
        core.cancel_open();
        let st_after_idle_cancel = json_req(&core, "refresh", &Value::Null);
        assert_eq!(st_after_idle_cancel["stale"], false);

        // P2 #8: Disabling disk cache via set_performance immediately stops refresh from writing cache,
        // and raising memory_limit_mb does NOT mutate the active session's Budget limit.
        laylark_serve::gds_cache_clear(&cache_dir).unwrap();
        core.set_performance(PerformanceSettings {
            memory_limit_mb: 512,
            page_cache_mb: 64,
            workers: 2,
            disk_cache_enabled: false,
            disk_cache_dir: None,
            disk_cache_max_mb: 512,
            ..PerformanceSettings::default()
        });
        assert_eq!(core.budget_stats().unwrap().limit, 256 << 20);
        assert_eq!(core.memory_stats().unwrap().managed_limit_bytes, 512 << 20);
        assert_eq!(core.budget_stats().unwrap().generation_id, gen_a);
        let st_refresh = json_req(&core, "refresh", &Value::Null);
        assert_eq!(st_refresh["stale"], false);
        assert_eq!(
            laylark_serve::gds_cache_stats(&cache_dir, 512 << 20)
                .unwrap()
                .entries,
            0,
            "refresh() must respect newly disabled disk cache"
        );

        // P1 #1 & P2 #3: encode_done_packet (normal & cancelled) and channel send failure propagate cleanly.
        let partial = encode_partial_packet(PartialTile {
            index: 3,
            attempt: 2,
            step: 4,
            area: Bounds {
                min: [-8, 0],
                max: [48, 40],
            },
            blocks_lldb: vec![1, 2, 3],
        });
        let fields = partial[..36]
            .chunks_exact(4)
            .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(fields, [3, 5, 4, 1, 2, -8, 0, 48, 40]);
        assert_eq!(&partial[36..], &[1, 2, 3]);
        let done_pkt = encode_done_packet(3, false);
        assert_eq!(done_pkt.len(), 16);
        assert_eq!(u32::from_le_bytes(done_pkt[0..4].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(done_pkt[4..8].try_into().unwrap()), 255);
        assert_eq!(u32::from_le_bytes(done_pkt[12..16].try_into().unwrap()), 0);
        let done_cancel_pkt = encode_done_packet(0, true);
        assert_eq!(done_cancel_pkt.len(), 16);
        assert_eq!(
            u32::from_le_bytes(done_cancel_pkt[0..4].try_into().unwrap()),
            0
        );
        assert_eq!(
            u32::from_le_bytes(done_cancel_pkt[4..8].try_into().unwrap()),
            255
        );
        assert_eq!(
            u32::from_le_bytes(done_cancel_pkt[12..16].try_into().unwrap()),
            1
        );
        let unsupported = LayerResult {
            index: 7,
            layer: Layer(1, 0),
            outcome: LayerOutcome::Unsupported,
            diagnostics: laylark_serve::LayerDiagnostics {
                unsupported: Some((8, "invalid shape")),
                ..Default::default()
            },
        };
        let mut stats = BatchStats::default();
        stats.record(&unsupported);
        let info = stats.first_unsupported.unwrap();
        assert_eq!(
            (info.layer, info.ordinal, info.reason),
            ([1, 0], Some(8), "invalid shape")
        );
        let unsup_pkt = encode_layer_packet(unsupported);
        assert_eq!(&unsup_pkt[16..], b"invalid shape (element 8)");
        assert_eq!(u32::from_le_bytes(unsup_pkt[0..4].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(unsup_pkt[4..8].try_into().unwrap()), 4);

        let _ = open_session(&core);
        let send_err = core
            .render_layers_parallel(
                vec![
                    ParallelLayerRequest {
                        layer: Layer(1, 0),
                        bitmap: false,
                        prefer_vectors: false,
                        whole_scope: false,
                        preview_step: None,
                        focus_box: None,
                        covered_box: None,
                    },
                    ParallelLayerRequest {
                        layer: Layer(2, 0),
                        bitmap: false,
                        prefer_vectors: false,
                        whole_scope: false,
                        preview_step: None,
                        focus_box: None,
                        covered_box: None,
                    },
                ],
                30,
                move |_| Err("channel closed".into()),
            )
            .unwrap_err();
        assert_eq!(send_err.status, 500);
        assert!(send_err.message.contains("channel send failed"));

        // P1 #3: Even when design_a.gds is renamed on disk before a failing open of broken.gds,
        // transactional open NEVER drops the active session or budget!
        std::fs::rename(&gds_a, &gds_a_renamed).unwrap();
        let err_bad = core.open(gds_bad.clone(), None).unwrap_err();
        assert!(!err_bad.active_cleared);
        assert!(err_bad.restored.is_none());
        assert_eq!(core.current().unwrap().as_ref(), Some(&summary_a));
        assert_eq!(core.budget_stats().unwrap().generation_id, gen_a);
        let inv = json_req(&core, "inventory", &Value::Null);
        assert!(inv["structs"].is_array());

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rgba_budget_tracks_saved_limit_without_reopening() {
        let core = Core::with_memory_limit(256 << 20);
        assert_eq!(core.shared.rgba_memory(64 << 20, 32 << 20), 140 << 20);
        core.set_performance(PerformanceSettings {
            memory_limit_mb: 4096,
            ..Default::default()
        });
        assert_eq!(
            core.shared.rgba_memory(64 << 20, 32 << 20),
            (4096 - 64 - 32 - 32) << 20
        );
        assert_eq!(core.memory_stats().unwrap().managed_limit_bytes, 4096 << 20);
        core.set_performance(PerformanceSettings {
            memory_limit_mb: 256,
            ..Default::default()
        });
        assert_eq!(core.shared.rgba_memory(240 << 20, 32 << 20), 0);
    }

    #[test]
    fn rgba_center_and_preempted_surround_share_the_session() {
        let dir = temp_dir("rgba-owner");
        let file = dir.join("main.lyk");
        std::fs::write(
            &file,
            r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="Dot",tech=T)
def dot():
    place(box((0,0),(0.02,0.02)),layer=layer(1,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(dot())
"#,
        )
        .unwrap();
        let core = Core::new();
        core.open(file, None).unwrap();
        let (rev, view) = open_session(&core);
        let record = bin_req(&core, "record", &Value::Null);
        let bytes = record.as_slice();
        let side = laylark_record::sidecar::Sidecar::open(&bytes, record.len() as u64).unwrap();
        let root = side
            .load_graph(record.len() as u64)
            .unwrap()
            .graph()
            .roots()[0];
        let (ready, waiting) = mpsc::channel();
        let (resume, gate) = mpsc::channel();
        let mut gate = Some(gate);
        let mut request = |token: u64, stage: &str| {
            let request:crate::rgba::Request=serde_json::from_value(serde_json::json!({
                "generation":"1:1","token":token,"attempt":1,"stage":stage,"dbuPerPx":[1,1],
                "anchorDbu":[0,0],"anchorWorldPx":["0","0"],"rectRelPx":[0,0,128,128],
                "ks":1,"precisionPx":2,"engineMode":"auto","styleRevision":1,"background":[1,2,3],
                "passes":[{"layers":[[1,0]],"fill":[255,0,0],"opacity":1,"width":1,"dashScale":true,"pattern":[],"dash":""}]
            })).unwrap();
            let request = request.resolve().unwrap();
            let mail = Arc::new(crate::rgba::Mailbox::new(
                request.rect_rel_px,
                request.dimensions().unwrap(),
            ));
            if let Some(gate) = gate.take() {
                *mail.publish_gate.lock().unwrap() = Some((ready.clone(), gate));
            }
            (core.start_rgba(request, mail.clone()).unwrap(), mail)
        };
        let (rx, mail) = request(1, "center");
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let pick = json_req(
            &core,
            "control",
            &serde_json::json!({
                "op":"pick","revision":rev,"view":view,"request":"2","group":0,
                "root":root,"window":["5","5","5","5"],"layers":[[1,0]],
                "mode":"level","limit":4,"max_depth":32,"path_scratch":"1048576"
            }),
        );
        assert!(!pick["hits"].as_array().unwrap().is_empty());
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        resume.send(()).unwrap();
        let summary = rx.recv().unwrap().unwrap();
        assert!(!summary.cancelled && !summary.unsupported && summary.degraded_layers.is_empty());
        let mut seen = 0;
        mail.take(|rect, _, done, bytes, _| {
            assert!(done);
            assert_eq!(rect[1], if seen == 0 { 64 } else { 0 });
            if rect[1] == 0 {
                assert_eq!(&bytes[..4], &[255, 0, 0, 255]);
            }
            if rect[1] == 64 {
                assert_eq!(&bytes[bytes.len() - 4..], &[1, 2, 3, 128]);
            }
            seen += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, 2);
        core.cancel_render(2);
        assert!(request(2, "surround").0.recv().unwrap().unwrap().cancelled);
        assert!(core.current().unwrap().is_some());
        assert!(!request(3, "surround").0.recv().unwrap().unwrap().cancelled);
        core.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn review_r2_laylark_first_parallel_render_initializes_owner_budget() {
        // P2 #4: Opening a generated .lyk design and invoking render_layers_parallel as the
        // VERY first render (before any sequential tx_begin) must call ensure_initialized()
        // first so resident Decoded leases are charged before computing worker memory budget.
        let dir = temp_dir("r2-lyk-first-parallel");
        let main_lyk = dir.join("main.lyk");
        std::fs::write(
            &main_lyk,
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "M2 = layer(2, 0)\n",
                "class T(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
                "@cell(name=\"top\", tech=T)\n",
                "def top():\n",
                "    place(box((0, 0), (80, 80)), layer=M1)\n",
                "    place(box((10, 10), (70, 70)), layer=M2)\n",
                "@entry(tech=T, dbu=nm, grid=nm)\n",
                "def main():\n",
                "    place(top())\n",
            ),
        )
        .unwrap();

        let core = Core::new();
        core.set_performance(PerformanceSettings {
            memory_limit_mb: 256,
            page_cache_mb: 64,
            workers: 2,
            disk_cache_enabled: false,
            disk_cache_dir: None,
            disk_cache_max_mb: 512,
            ..PerformanceSettings::default()
        });
        core.open(main_lyk, None).expect("open main.lyk");
        let _ = open_session(&core);
        assert_eq!(
            core.budget_stats().unwrap().decoded,
            0,
            "before first render, generated .lyk Decoded cache is not yet initialized"
        );

        let packets: Arc<Mutex<Vec<(usize, u32, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        let p_clone = Arc::clone(&packets);
        let summary = core
            .render_layers_parallel(
                vec![
                    ParallelLayerRequest {
                        layer: Layer(1, 0),
                        bitmap: false,
                        prefer_vectors: false,
                        whole_scope: false,
                        preview_step: None,
                        focus_box: None,
                        covered_box: Some(Bounds {
                            min: [0, 0],
                            max: [256, 256],
                        }),
                    },
                    ParallelLayerRequest {
                        layer: Layer(2, 0),
                        bitmap: false,
                        prefer_vectors: false,
                        whole_scope: false,
                        preview_step: None,
                        focus_box: None,
                        covered_box: Some(Bounds {
                            min: [0, 0],
                            max: [256, 256],
                        }),
                    },
                ],
                1,
                move |res| {
                    let pkt = encode_layer_packet(res);
                    let idx = u32::from_le_bytes(pkt[0..4].try_into().unwrap()) as usize;
                    let kind = u32::from_le_bytes(pkt[4..8].try_into().unwrap());
                    p_clone.lock().unwrap().push((idx, kind, pkt.len() - 16));
                    Ok(())
                },
            )
            .expect("first parallel render on .lyk succeeds");
        assert_eq!(summary.sent, 2);
        assert!(!summary.cancelled);
        let got = packets.lock().unwrap();
        assert_eq!(got.len(), 2);
        assert!(
            got.iter()
                .all(|&(_, kind, payload_len)| kind == 0 && payload_len > 0)
        );
        assert!(
            core.budget_stats().unwrap().decoded > 0,
            "ensure_initialized() must charge resident Decoded leases on first parallel render"
        );

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Pure SHA-256 helper for envelope test fixtures (standard SHA-256).
    fn sha256_hex(data: &[u8]) -> String {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];
        let mut buf = data.to_vec();
        let bit_len = (data.len() as u64) * 8;
        buf.push(0x80);
        while (buf.len() % 64) != 56 {
            buf.push(0);
        }
        buf.extend_from_slice(&bit_len.to_be_bytes());
        for chunk in buf.chunks_exact(64) {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
            }
            for i in 16..64 {
                let s0 =
                    w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 =
                    w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let t1 = hh
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(t1);
                d = c;
                c = b;
                b = a;
                a = t1.wrapping_add(t2);
            }
            for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
                *slot = slot.wrapping_add(delta);
            }
        }
        let mut out = String::with_capacity(64);
        for word in h {
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }

    #[test]
    fn workspace_envelope_routing_approval_anti_toctou_cancel_and_readonly_locks() {
        struct MockFetcher {
            url: String,
            bytes: Vec<u8>,
            calls: AtomicU64,
        }
        impl RemoteFetcher for MockFetcher {
            fn fetch(&self, url: &str, max_bytes: u64) -> io::Result<Vec<u8>> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if url != self.url {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("unexpected url {url}"),
                    ));
                }
                if self.bytes.len() as u64 > max_bytes {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "too large"));
                }
                Ok(self.bytes.clone())
            }
        }

        let dir = temp_dir("desktop-envelope-e2e");
        let app_dir = dir.join("app");
        std::fs::create_dir_all(&app_dir).unwrap();
        let source = concat!(
            "from __future__ import laylark_0_2\n",
            "M1 = layer(1, 0)\n",
            "class T(BaseTech):\n",
            "    dbu = nm\n",
            "    grid = nm\n",
            "@cell(name=\"top\", tech=T)\n",
            "def top():\n",
            "    place(box((0, 0), (20, 20)), layer=M1)\n",
            "@entry(tech=T, dbu=nm, grid=nm)\n",
            "def main():\n",
            "    place(top())\n",
            "@entry(tech=T, dbu=nm, grid=nm)\n",
            "def alt():\n",
            "    place(top())\n",
        );
        let main_lyk = app_dir.join("main.lyk");
        std::fs::write(&main_lyk, source).unwrap();
        let src_sha = sha256_hex(source.as_bytes());
        let src_len = source.len();

        let eval_cfg = serde_json::json!({
            "schema": "laylark.eval_config",
            "schema_version": "0.2",
            "entry_root": "app",
            "entry_file": "main.lyk",
            "entry_name": "main",
            "roots": { "app": { "path": "d0001" } }
        })
        .to_string();

        // 1. Pure local (mixed path+allow, no remote src) opens directly offline and enforces readonly_envelope.
        let local_env_path = dir.join("local-envelope.json");
        let local_env_json = serde_json::json!({
            "schema": "laylark.workspace_envelope",
            "schema_version": "0.1",
            "eval_config": eval_cfg,
            "directories": {
                "d0001": {
                    "path": app_dir.to_string_lossy(),
                    "allow": {
                        "main.lyk": { "sha256": src_sha, "size": src_len }
                    }
                }
            }
        })
        .to_string();
        std::fs::write(&local_env_path, &local_env_json).unwrap();

        let core = Arc::new(Core::new());
        let opened_local = match core
            .open_with_approval(local_env_path.clone(), None, None)
            .expect("pure local envelope opens offline")
        {
            OpenOutcome::Opened(summary) => summary,
            OpenOutcome::ApprovalRequired { .. } => {
                panic!("pure local envelope without remote src must not require remote approval")
            }
        };
        assert_eq!(opened_local.kind, "envelope");
        let load = json_req(&core, "load", &Value::Null);
        assert_eq!(load["readonly_envelope"], true);
        assert_eq!(load["modules"][0]["readonly"], true);

        // /save and /entry must return 403 on readonly envelope!
        let save_err = core
            .request(
                "save".into(),
                serde_json::to_vec(&serde_json::json!({
                    "base": "0".repeat(64),
                    "text": source
                }))
                .unwrap(),
            )
            .unwrap_err();
        assert_eq!(save_err.status, 403);
        let entry_err = core
            .request(
                "entry".into(),
                serde_json::to_vec(&serde_json::json!({ "entry_name": "alt" })).unwrap(),
            )
            .unwrap_err();
        assert_eq!(entry_err.status, 403);

        // 2. Remote src envelope returns ApprovalRequired without touching the active design or calling fetcher!
        let remote_url = "https://cdn.example.org/d0001/main.lyk";
        let remote_env_path = dir.join("remote-envelope.json");
        let remote_env_json = serde_json::json!({
            "schema": "laylark.workspace_envelope",
            "schema_version": "0.1",
            "eval_config": eval_cfg,
            "directories": {
                "d0001": {
                    "files": {
                        "main.lyk": {
                            "sha256": src_sha,
                            "size": src_len,
                            "src": remote_url
                        }
                    }
                }
            }
        })
        .to_string();
        std::fs::write(&remote_env_path, &remote_env_json).unwrap();

        let mock = Arc::new(MockFetcher {
            url: remote_url.to_string(),
            bytes: source.as_bytes().to_vec(),
            calls: AtomicU64::new(0),
        });
        let insp = match core
            .open_with_approval_and_fetcher(remote_env_path.clone(), None, None, Some(mock.clone()))
            .expect("unapproved remote envelope returns ApprovalRequired")
        {
            OpenOutcome::ApprovalRequired {
                approval_required,
                inspection,
            } => {
                assert!(approval_required);
                inspection
            }
            OpenOutcome::Opened(_) => panic!("remote envelope must require approval first"),
        };
        assert_eq!(
            mock.calls.load(Ordering::SeqCst),
            0,
            "zero fetch before approval"
        );
        assert_eq!(insp["has_remote"], true);
        assert_eq!(
            insp["remote_origins"],
            serde_json::json!(["https://cdn.example.org"])
        );
        let env_sha = insp["envelope_sha256"].as_str().unwrap().to_string();
        // Prior active design remains 100% intact!
        assert_eq!(core.current().unwrap().as_ref(), Some(&opened_local));

        // 3. Cancel clears staged pending envelope -> subsequent approval fails with 409!
        core.cancel_pending_envelope();
        let stale_appr = core
            .open_with_approval_and_fetcher(
                remote_env_path.clone(),
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://cdn.example.org".into()],
                    envelope_sha256: Some(env_sha.clone()),
                    approved_local: false,
                }),
                Some(mock.clone()),
            )
            .unwrap_err();
        assert_eq!(stale_appr.status, 409);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 0);

        // 4. Re-stage, mutate disk file (TOCTOU test!), then approve with original digest ->
        //    must consume exact staged bytes and succeed cleanly!
        let _ = core
            .open_with_approval_and_fetcher(remote_env_path.clone(), None, None, Some(mock.clone()))
            .unwrap();
        // Tamper the disk file after staging!
        std::fs::write(
            &remote_env_path,
            remote_env_json.replace("cdn.example.org", "evil.example.org"),
        )
        .unwrap();

        // Missing origin is rejected with 403 and zero fetch!
        let unapproved_origin = core
            .open_with_approval_and_fetcher(
                remote_env_path.clone(),
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://other.example.org".into()],
                    envelope_sha256: Some(env_sha.clone()),
                    approved_local: false,
                }),
                Some(mock.clone()),
            )
            .unwrap_err();
        assert_eq!(unapproved_origin.status, 403);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 0);

        // Re-stage original bytes, tamper disk again, then approve with exact digest + origin!
        std::fs::write(&remote_env_path, &remote_env_json).unwrap();
        let _ = core
            .open_with_approval_and_fetcher(remote_env_path.clone(), None, None, Some(mock.clone()))
            .unwrap();
        std::fs::write(
            &remote_env_path,
            remote_env_json.replace("cdn.example.org", "evil.example.org"),
        )
        .unwrap();

        let opened_remote = match core
            .open_with_approval_and_fetcher(
                remote_env_path.clone(),
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://cdn.example.org".into()],
                    envelope_sha256: Some(env_sha),
                    approved_local: false,
                }),
                Some(mock.clone()),
            )
            .expect("approved remote envelope consumes staged bytes despite disk TOCTOU mutation")
        {
            OpenOutcome::Opened(summary) => summary,
            OpenOutcome::ApprovalRequired { .. } => panic!("expected Opened after approval"),
        };
        assert_eq!(opened_remote.kind, "envelope");
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        let load2 = json_req(&core, "load", &Value::Null);
        assert_eq!(load2["readonly_envelope"], true);

        // 5. P1 #1: Overwrite staged remote envelope on disk with a valid E.5 eval-config.json;
        //    approval retry MUST NEVER fall through to E.5 Config — wrong digest returns 409 and
        //    matching digest still consumes the exact staged envelope bytes!
        let plain_e5 = serde_json::json!({
            "schema": "laylark.eval_config",
            "schema_version": "0.2",
            "entry_root": "app",
            "entry_file": "main.lyk",
            "roots": { "app": { "path": app_dir.to_string_lossy() } }
        })
        .to_string();
        std::fs::write(&remote_env_path, &remote_env_json).unwrap();
        let insp5 = match core
            .open_with_approval_and_fetcher(remote_env_path.clone(), None, None, Some(mock.clone()))
            .unwrap()
        {
            OpenOutcome::ApprovalRequired { inspection, .. } => inspection,
            OpenOutcome::Opened(_) => panic!("expected ApprovalRequired"),
        };
        // P2 #8: inspection JSON includes entry_summary & inline_files.
        assert_eq!(insp5["entry_summary"]["mode"], "entry");
        assert_eq!(insp5["entry_summary"]["root"], "app");
        assert_eq!(insp5["entry_summary"]["file"], "main.lyk");
        assert!(insp5["inline_files"].is_array());
        let sha5 = insp5["envelope_sha256"].as_str().unwrap().to_string();
        std::fs::write(&remote_env_path, &plain_e5).unwrap();
        let wrong_digest_err = core
            .open_with_approval_and_fetcher(
                remote_env_path.clone(),
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://cdn.example.org".into()],
                    envelope_sha256: Some("f".repeat(64)),
                    approved_local: false,
                }),
                Some(mock.clone()),
            )
            .unwrap_err();
        assert_eq!(
            wrong_digest_err.status, 409,
            "wrong digest must return 409, never open disk E.5"
        );

        // Re-stage, replace disk file with plain E.5 eval-config.json again, then approve with exact digest.
        std::fs::write(&remote_env_path, &remote_env_json).unwrap();
        let _ = core
            .open_with_approval_and_fetcher(remote_env_path.clone(), None, None, Some(mock.clone()))
            .unwrap();
        std::fs::write(&remote_env_path, &plain_e5).unwrap();
        let opened_from_staged = match core
            .open_with_approval_and_fetcher(
                remote_env_path.clone(),
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://cdn.example.org".into()],
                    envelope_sha256: Some(sha5),
                    approved_local: false,
                }),
                Some(mock.clone()),
            )
            .expect(
                "matching approval must consume staged envelope even if disk was replaced with E.5",
            ) {
            OpenOutcome::Opened(s) => s,
            OpenOutcome::ApprovalRequired { .. } => panic!("expected Opened"),
        };
        assert_eq!(opened_from_staged.kind, "envelope");

        // 6. P1 #3: Hybrid envelope (local path+allow + remote src) MUST reject approved_local=false with 403!
        let hybrid_cfg = serde_json::json!({
            "schema": "laylark.eval_config",
            "schema_version": "0.2",
            "entry_root": "app",
            "entry_file": "main.lyk",
            "entry_name": "main",
            "roots": {
                "app": { "path": "d0001" },
                "extra": { "path": "d0002" }
            }
        })
        .to_string();
        let helper_text = "from __future__ import laylark_0_2\n";
        let helper_sha = sha256_hex(helper_text.as_bytes());
        let helper_url = "https://cdn.example.org/d0002/helper.lyk";
        let hybrid_path = dir.join("hybrid-envelope.json");
        let hybrid_json = serde_json::json!({
            "schema": "laylark.workspace_envelope",
            "schema_version": "0.1",
            "eval_config": hybrid_cfg,
            "directories": {
                "d0001": {
                    "path": app_dir.to_string_lossy(),
                    "allow": {
                        "main.lyk": { "sha256": src_sha, "size": src_len }
                    }
                },
                "d0002": {
                    "files": {
                        "helper.lyk": {
                            "sha256": helper_sha,
                            "size": helper_text.len(),
                            "src": helper_url
                        }
                    }
                }
            }
        })
        .to_string();
        std::fs::write(&hybrid_path, &hybrid_json).unwrap();
        let hybrid_mock = Arc::new(MockFetcher {
            url: helper_url.to_string(),
            bytes: helper_text.as_bytes().to_vec(),
            calls: AtomicU64::new(0),
        });
        let hybrid_insp = match core
            .open_with_approval_and_fetcher(
                hybrid_path.clone(),
                None,
                None,
                Some(hybrid_mock.clone()),
            )
            .unwrap()
        {
            OpenOutcome::ApprovalRequired { inspection, .. } => inspection,
            OpenOutcome::Opened(_) => panic!("hybrid envelope must require approval"),
        };
        assert_eq!(hybrid_insp["has_local"], true);
        assert_eq!(hybrid_insp["has_remote"], true);
        let hybrid_sha = hybrid_insp["envelope_sha256"].as_str().unwrap().to_string();
        let local_denied = core
            .open_with_approval_and_fetcher(
                hybrid_path.clone(),
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://cdn.example.org".into()],
                    envelope_sha256: Some(hybrid_sha.clone()),
                    approved_local: false,
                }),
                Some(hybrid_mock.clone()),
            )
            .unwrap_err();
        assert_eq!(
            local_denied.status, 403,
            "hybrid envelope with approved_local=false must return 403"
        );
        assert_eq!(
            hybrid_mock.calls.load(Ordering::SeqCst),
            0,
            "zero fetches when local access denied"
        );

        // Re-stage and approve with approved_local=true -> succeeds!
        let _ = core
            .open_with_approval_and_fetcher(
                hybrid_path.clone(),
                None,
                None,
                Some(hybrid_mock.clone()),
            )
            .unwrap();
        let hybrid_opened = match core
            .open_with_approval_and_fetcher(
                hybrid_path.clone(),
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://cdn.example.org".into()],
                    envelope_sha256: Some(hybrid_sha),
                    approved_local: true,
                }),
                Some(hybrid_mock.clone()),
            )
            .expect("hybrid envelope opens when both remote origins and local access are approved")
        {
            OpenOutcome::Opened(s) => s,
            OpenOutcome::ApprovalRequired { .. } => panic!("expected Opened"),
        };
        assert_eq!(hybrid_opened.kind, "envelope");
        assert_eq!(hybrid_mock.calls.load(Ordering::SeqCst), 1);

        // 7. P1 #4: Cancellation during envelope remote fetch aborts before second file & preserves active design!
        struct CancelDuringFirstFetcher {
            core_cancel: Arc<dyn Fn() + Send + Sync>,
            calls: AtomicU64,
            bytes: Vec<u8>,
        }
        impl laylark_serve::envelope::RemoteFetcher for CancelDuringFirstFetcher {
            fn fetch(&self, _url: &str, _max_bytes: u64) -> std::io::Result<Vec<u8>> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                (self.core_cancel)();
                Ok(self.bytes.clone())
            }
        }
        let two_remote_path = dir.join("two-remote.json");
        let two_remote_json = serde_json::json!({
            "schema": "laylark.workspace_envelope",
            "schema_version": "0.1",
            "eval_config": eval_cfg,
            "directories": {
                "d0001": {
                    "files": {
                        "a.lyk": {
                            "sha256": src_sha,
                            "size": src_len,
                            "src": "https://cdn.example.org/d0001/a.lyk"
                        },
                        "main.lyk": {
                            "sha256": src_sha,
                            "size": src_len,
                            "src": "https://cdn.example.org/d0001/main.lyk"
                        }
                    }
                }
            }
        })
        .to_string();
        std::fs::write(&two_remote_path, &two_remote_json).unwrap();
        let two_insp = match core
            .open_with_approval(two_remote_path.clone(), None, None)
            .unwrap()
        {
            OpenOutcome::ApprovalRequired { inspection, .. } => inspection,
            OpenOutcome::Opened(_) => panic!("expected ApprovalRequired"),
        };
        let two_sha = two_insp["envelope_sha256"].as_str().unwrap().to_string();
        let core_ref = Arc::clone(&core);
        let cancel_fetcher = Arc::new(CancelDuringFirstFetcher {
            core_cancel: Arc::new(move || core_ref.cancel_open()),
            calls: AtomicU64::new(0),
            bytes: source.as_bytes().to_vec(),
        });
        let cancel_err = core
            .open_with_approval_and_fetcher(
                two_remote_path,
                None,
                Some(EnvelopeApproval {
                    approved_origins: vec!["https://cdn.example.org".into()],
                    envelope_sha256: Some(two_sha),
                    approved_local: false,
                }),
                Some(cancel_fetcher.clone()),
            )
            .unwrap_err();
        assert_eq!(
            cancel_err.status, 499,
            "cancelled envelope open must return 499"
        );
        assert_eq!(
            cancel_fetcher.calls.load(Ordering::SeqCst),
            1,
            "second remote file must not be fetched after cancel_open"
        );
        // Active hybrid session remains completely untouched after cancel!
        assert_eq!(core.current().unwrap().as_ref(), Some(&hybrid_opened));

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_clipboard_supports_lyk_and_envelope_and_cleans_up_temp() {
        let core = Core::new();
        let lyk_src = concat!(
            "from __future__ import laylark_0_2\n",
            "M1 = layer(1, 0)\n",
            "class T(BaseTech):\n",
            "    dbu = nm\n",
            "    grid = nm\n",
            "@cell(name=\"clip\", tech=T)\n",
            "def clip():\n",
            "    place(box((0, 0), (4, 4)), layer=M1)\n",
            "@entry(tech=T, dbu=nm, grid=nm)\n",
            "def main():\n",
            "    place(clip())\n",
        );

        let opened = match core
            .open_clipboard_with_approval("lyk".into(), lyk_src.into(), None)
            .unwrap()
        {
            OpenOutcome::Opened(summary) => summary,
            OpenOutcome::ApprovalRequired { .. } => panic!("clipboard .lyk must not ask approval"),
        };
        assert_eq!(opened.display_name, "clipboard.lyk");
        assert_eq!(opened.kind, "clipboard");
        let temp_folder = PathBuf::from(&opened.folder);
        assert!(temp_folder.is_dir(), "temp clipboard dir exists while open");

        // Clipboard .lyk is strictly read-only: /load marks modules readonly and /save returns 403.
        let load = json_req(&core, "load", &Value::Null);
        assert_eq!(load["readonly_clipboard"], true);
        assert_eq!(load["modules"][0]["readonly"], true);
        let save_err = core
            .request(
                "save".into(),
                serde_json::to_vec(&serde_json::json!({
                    "base": "0".repeat(64),
                    "text": lyk_src
                }))
                .unwrap(),
            )
            .unwrap_err();
        assert_eq!(save_err.status, 403);

        // Broken clipboard .lyk opens in read-only source-only mode and replaces old temp dir cleanly.
        let bad_clip = match core
            .open_clipboard_with_approval(
                "lyk".into(),
                "from __future__ import laylark_0_2\nbroken !!!\n".into(),
                None,
            )
            .unwrap()
        {
            OpenOutcome::Opened(summary) => summary,
            OpenOutcome::ApprovalRequired { .. } => panic!("clipboard .lyk must not ask approval"),
        };
        assert_eq!(bad_clip.display_name, "clipboard.lyk");
        let bad_temp_folder = PathBuf::from(&bad_clip.folder);
        assert!(bad_temp_folder.is_dir());
        assert!(
            !temp_folder.exists(),
            "old clipboard temp dir must be cleaned up after switching to source-only clipboard"
        );
        assert_eq!(
            core.shared.clipboard_temp_dirs.lock().unwrap().as_slice(),
            &[bad_temp_folder.clone()],
        );
        let bad_load = json_req(&core, "load", &Value::Null);
        assert_eq!(bad_load["no_recording"], true);
        assert_eq!(bad_load["readonly_clipboard"], true);
        assert_eq!(bad_load["modules"][0]["readonly"], true);
        let bad_save_err = core
            .request(
                "save".into(),
                serde_json::to_vec(&serde_json::json!({
                    "base": "0".repeat(64),
                    "text": lyk_src
                }))
                .unwrap(),
            )
            .unwrap_err();
        assert_eq!(bad_save_err.status, 403);

        // Reject non-envelope JSON cleanly with 400 while preserving active clipboard design.
        let bad_json = core
            .open_clipboard_with_approval("json".into(), r#"{"hello":"world"}"#.into(), None)
            .unwrap_err();
        assert_eq!(bad_json.status, 400);
        assert_eq!(core.current().unwrap().as_ref(), Some(&bad_clip));

        // Inline workspace envelope opens in-memory without touching disk and cleans up old temp dir.
        let eval_cfg = serde_json::json!({
            "schema": "laylark.eval_config",
            "schema_version": "0.2",
            "entry_root": "app",
            "entry_file": "main.lyk",
            "roots": { "app": { "path": "d0001" } }
        })
        .to_string();
        let src_sha = sha256_hex(lyk_src.as_bytes());
        let env_json = serde_json::json!({
            "schema": "laylark.workspace_envelope",
            "schema_version": "0.1",
            "eval_config": eval_cfg,
            "directories": {
                "d0001": {
                    "files": {
                        "main.lyk": {
                            "sha256": src_sha,
                            "size": lyk_src.len(),
                            "text": lyk_src
                        }
                    }
                }
            }
        })
        .to_string();
        let opened_env = match core
            .open_clipboard_with_approval("json".into(), env_json, None)
            .unwrap()
        {
            OpenOutcome::Opened(summary) => summary,
            OpenOutcome::ApprovalRequired { .. } => panic!("inline envelope needs no approval"),
        };
        assert_eq!(opened_env.display_name, "clipboard.json");
        assert_eq!(opened_env.kind, "envelope");
        assert!(
            !bad_temp_folder.exists(),
            "old clipboard temp folder should be cleaned up on switching design"
        );

        core.close().unwrap();
    }

    #[test]
    fn source_only_fallback_loads_broken_lyk_config_folder_and_promotes_on_fix() {
        let dir = temp_dir("source-only-fallback");
        let broken_lyk = dir.join("broken.lyk");
        let broken_src = "from __future__ import laylark_0_2\nM1 = layer(1, 0)\ndef oops(:\n";
        let fixed_src = concat!(
            "from __future__ import laylark_0_2\n",
            "M1 = layer(1, 0)\n",
            "class T(BaseTech):\n",
            "    dbu = nm\n",
            "    grid = nm\n",
            "@cell(name=\"ok\", tech=T)\n",
            "def ok():\n",
            "    place(box((0, 0), (4, 4)), layer=M1)\n",
            "@entry(tech=T, dbu=nm, grid=nm)\n",
            "def main():\n",
            "    place(ok())\n",
        );
        std::fs::write(&broken_lyk, broken_src).unwrap();

        let core = Core::new();
        let opened = core.open(broken_lyk.clone(), None).expect("open broken.lyk");
        assert_eq!(opened.display_name, "broken.lyk");
        let (rev0, _) = open_session(&core);
        assert!(!rev0.is_empty());

        let status = json_req(&core, "status", &Value::Null);
        assert_eq!(status["no_recording"], true);
        assert_eq!(status["stale"], true);
        assert_eq!(status["generation"], "source:1");
        let diags = status["diagnostics"].as_array().unwrap();
        assert!(!diags.is_empty());
        assert_eq!(diags[0]["loc"]["root"], "workspace");
        assert_eq!(diags[0]["loc"]["file"], "workspace/broken.lyk");

        let load = json_req(&core, "load", &Value::Null);
        assert_eq!(load["no_recording"], true);
        assert_eq!(load["modules"][0]["root"], "workspace");
        assert_eq!(load["modules"][0]["file"], "broken.lyk");
        assert_eq!(load["modules"][0]["readonly"], false);

        let file = json_req(
            &core,
            "file",
            &serde_json::json!({ "root": "workspace", "file": "broken.lyk" }),
        );
        assert_eq!(file["text"], broken_src);
        assert_eq!(file["readonly"], false);

        // Layout-only routes cleanly return 409 in source-only mode.
        assert_eq!(core.export_gds().unwrap_err().status, 409);
        assert_eq!(core.request("manifest".into(), Vec::new()).unwrap_err().status, 409);

        // Optimistic save conflict check works in source-only mode.
        let wrong_save = core
            .request(
                "save".into(),
                serde_json::to_vec(&serde_json::json!({
                    "base": "0".repeat(64),
                    "text": fixed_src
                }))
                .unwrap(),
            )
            .unwrap_err();
        assert_eq!(wrong_save.status, 409);

        // Saving a valid fix and refreshing transparently promotes to a full Design recording.
        let base_hex = status["base"].as_str().unwrap().to_string();
        let saved = json_req(
            &core,
            "save",
            &serde_json::json!({ "base": base_hex, "text": fixed_src }),
        );
        assert!(saved["saved"].as_str().is_some());

        let promoted_status = json_req(&core, "refresh", &Value::Null);
        assert!(promoted_status.get("no_recording").is_none());
        assert_eq!(promoted_status["stale"], false);
        assert_eq!(promoted_status["generation"], "1");
        let manifest = json_req(&core, "manifest", &Value::Null);
        assert!(!manifest["logical_roots"].as_array().unwrap().is_empty());
        assert!(core.export_gds().is_ok());

        // Multi-@entry file without `main` loads exports and promotes on selecting an @entry.
        let multi_entry = dir.join("multi_entry.lyk");
        let multi_src = concat!(
            "from __future__ import laylark_0_2\n",
            "M1 = layer(1, 0)\n",
            "class T(BaseTech):\n",
            "    dbu = nm\n",
            "    grid = nm\n",
            "@cell(name=\"c\", tech=T)\n",
            "def c():\n",
            "    place(box((0, 0), (2, 2)), layer=M1)\n",
            "@entry(tech=T, dbu=nm, grid=nm)\n",
            "def alpha():\n",
            "    place(c())\n",
            "@entry(tech=T, dbu=nm, grid=nm)\n",
            "def beta():\n",
            "    place(c())\n",
        );
        std::fs::write(&multi_entry, multi_src).unwrap();
        core.open(multi_entry, None).expect("open multi-entry without main");
        let multi_load = json_req(&core, "load", &Value::Null);
        assert_eq!(multi_load["no_recording"], true);
        assert_eq!(multi_load["entry_name"], "");
        let names: Vec<&str> = multi_load["modules"][0]["exports"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert_eq!(names, vec!["alpha", "beta"]);

        let switched = json_req(&core, "entry", &serde_json::json!({ "entry_name": "alpha" }));
        assert!(switched.get("no_recording").is_none());
        assert_eq!(switched["stale"], false);
        let switched_load = json_req(&core, "load", &Value::Null);
        assert_eq!(switched_load["entry_name"], "alpha");

        // Config workspace with error in imported helper loads entry + helper + eval-config.json and promotes on fix.
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let helper = ws.join("helper.lyk");
        let ws_main = ws.join("top.lyk");
        let ws_cfg = ws.join("eval-config.json");
        std::fs::write(&helper, "from __future__ import laylark_0_2\ndef broken_helper(:\n").unwrap();
        std::fs::write(
            &ws_main,
            concat!(
                "from __future__ import laylark_0_2\n",
                "load(\"helper.lyk\", \"T\", \"box_cell\")\n",
                "@entry(tech=T, dbu=nm, grid=nm)\n",
                "def main():\n",
                "    place(box_cell())\n",
            ),
        )
        .unwrap();
        std::fs::write(
            &ws_cfg,
            serde_json::json!({
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "roots": { "app": { "path": "." } },
                "entry_root": "app",
                "entry_file": "top.lyk",
                "entry_name": "main"
            })
            .to_string(),
        )
        .unwrap();
        core.open(ws_cfg, None).expect("open broken eval-config workspace");
        let ws_load = json_req(&core, "load", &Value::Null);
        assert_eq!(ws_load["no_recording"], true);
        let ws_files: Vec<(&str, &str)> = ws_load["modules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| (m["root"].as_str().unwrap(), m["file"].as_str().unwrap()))
            .collect();
        assert!(ws_files.contains(&("app", "top.lyk")));
        assert!(ws_files.contains(&("app", "helper.lyk")));
        assert!(ws_files.contains(&("config", "eval-config.json")));

        std::fs::write(
            &helper,
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "class T(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
                "@cell(name=\"box_cell\", tech=T)\n",
                "def box_cell():\n",
                "    place(box((0, 0), (2, 2)), layer=M1)\n",
            ),
        )
        .unwrap();
        let ws_promoted = json_req(&core, "refresh", &Value::Null);
        assert!(ws_promoted.get("no_recording").is_none());
        assert_eq!(ws_promoted["stale"], false);

        // Multi-.lyk folder without main.lyk / eval-config.json opens all .lyk files read-only.
        let multi_dir = dir.join("multi_folder");
        std::fs::create_dir_all(&multi_dir).unwrap();
        std::fs::write(multi_dir.join("a.lyk"), "from __future__ import laylark_0_2\n").unwrap();
        std::fs::write(multi_dir.join("b.lyk"), "from __future__ import laylark_0_2\n").unwrap();
        core.open(multi_dir, None).expect("open multi-.lyk folder");
        let mf_load = json_req(&core, "load", &Value::Null);
        assert_eq!(mf_load["no_recording"], true);
        let mf_names: Vec<&str> = mf_load["modules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["file"].as_str().unwrap())
            .collect();
        assert_eq!(mf_names, vec!["a.lyk", "b.lyk"]);
        assert_eq!(mf_load["modules"][0]["readonly"], true);

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unified_assembly_mounts_missing_netlist_tolerance_and_gds_export_guard() {
        let dir = temp_dir("unified-assembly");
        let pdk_dir = dir.join("mock_pdk");
        let cells_dir = dir.join("demo_cells");
        std::fs::create_dir_all(pdk_dir.join("native")).unwrap();
        std::fs::create_dir_all(&cells_dir).unwrap();

        std::fs::write(
            pdk_dir.join("native/tech.lyk"),
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "class Tech(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
            ),
        )
        .unwrap();
        std::fs::write(
            cells_dir.join("unit.lyk"),
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "@cell(name=\"unit_box\", tech=BaseTech)\n",
                "def unit_box():\n",
                "    place(box((0, 0), (4, 4)), layer=M1)\n",
            ),
        )
        .unwrap();

        let main_lyk = dir.join("main.lyk");
        let main_src = concat!(
            "from __future__ import laylark_0_2\n",
            "load(\"@pdk/native/tech.lyk\", \"Tech\")\n",
            "load(\"@cells/unit.lyk\", \"unit_box\")\n",
            "@entry(tech=Tech, dbu=nm, grid=nm)\n",
            "def main():\n",
            "    place(unit_box())\n",
        );
        std::fs::write(&main_lyk, main_src).unwrap();

        let core = Core::new();
        // Register mock_pdk in the Resource Library — MUST NOT auto-mount @pdk!
        core.set_resource_library(crate::settings::ResourceLibrary {
            roots: vec![crate::settings::RegisteredRoot {
                id: "mock_pdk".into(),
                label: "Mock PDK".into(),
                path: pdk_dir.to_string_lossy().into_owned(),
                slots: vec!["pdk".into()],
            }],
            search_paths: vec![],
        });

        core.open(main_lyk.clone(), None)
            .expect("open main.lyk with unmounted slots");
        let (rev0, _) = open_session(&core);
        assert!(!rev0.is_empty());

        // Opens in source-only mode (never auto-mounts @pdk) and highlights mock_pdk as a matched candidate.
        let load0 = json_req(&core, "load", &Value::Null);
        assert_eq!(load0["no_recording"], true);
        assert_eq!(load0["assembly"]["can_patch_mounts"], true);
        let missing0: Vec<(&str, bool)> = load0["assembly"]["missing_mounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["slot"].as_str().unwrap(),
                    m["from_diagnostic"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(missing0, vec![("pdk", true), ("cells", false)]);
        let pdk_cands = load0["assembly"]["missing_mounts"][0]["candidates"]
            .as_array()
            .unwrap();
        assert_eq!(pdk_cands.len(), 1);
        assert_eq!(pdk_cands[0]["id"], "mock_pdk");
        assert_eq!(pdk_cands[0]["matched"], true);
        assert_eq!(pdk_cands[0]["matched_files"][0], "native/tech.lyk");

        // Manual mount of @pdk resolves @pdk and now reports only @cells as E4-9 missing.
        let s1 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "mounts": { "pdk": pdk_dir.to_string_lossy() } }),
        );
        assert_eq!(s1["no_recording"], true);
        assert_eq!(s1["assembly"]["mounts"][0]["slot"], "pdk");
        assert_eq!(s1["assembly"]["mounts"][0]["source"], "manual");
        let missing1: Vec<(&str, bool)> = s1["assembly"]["missing_mounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["slot"].as_str().unwrap(),
                    m["from_diagnostic"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(missing1, vec![("cells", true)]);

        // Mounting @cells satisfies all slots and transparently promotes to a full Design recording.
        let s2 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "mounts": { "cells": cells_dir.to_string_lossy() } }),
        );
        assert!(s2.get("no_recording").is_none());
        assert_eq!(s2["stale"], false);
        let load2 = json_req(&core, "load", &Value::Null);
        assert_eq!(load2["assembly"]["can_patch_mounts"], true);
        assert_eq!(load2["assembly"]["mounts"].as_array().unwrap().len(), 2);
        assert!(core.export_gds().is_ok());

        // Saving an edit to main.lyk and refreshing preserves the manual mounts.
        let base_hex = s2["base"].as_str().unwrap().to_string();
        let updated_src = format!("{main_src}# comment\n");
        json_req(
            &core,
            "save",
            &serde_json::json!({ "base": base_hex, "text": updated_src }),
        );
        let s3 = json_req(&core, "refresh", &Value::Null);
        assert!(s3.get("no_recording").is_none());
        assert_eq!(s3["stale"], false);

        // Unmounting @pdk transitions cleanly back to source-only mode while keeping @cells mounted.
        let s4 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "mounts": { "pdk": Value::Null } }),
        );
        assert_eq!(s4["no_recording"], true);
        assert_eq!(s4["assembly"]["mounts"].as_array().unwrap().len(), 1);
        assert_eq!(s4["assembly"]["mounts"][0]["slot"], "cells");
        assert_eq!(s4["assembly"]["missing_mounts"][0]["slot"], "pdk");

        // Binding-only layout missing netlist (`sch`: `ota.sp`) renders full geometry immediately
        // once `@pdk` is mounted, reports `missing_netlists`, refuses `export_gds` with 409,
        // and unlocks `export_gds` once `sch` is mapped.
        let nl_dir = dir.join("ckt_obj");
        std::fs::create_dir_all(&nl_dir).unwrap();
        let ota_sp = nl_dir.join("ota.sp");
        std::fs::write(
            &ota_sp,
            concat!(
                "* synthetic test netlist\n",
                ".subckt ota inp out vdd vss\n",
                "R1 inp out 1k\n",
                ".ends ota\n",
            ),
        )
        .unwrap();
        let nl_lyk = dir.join("nl_top.lyk");
        std::fs::write(
            &nl_lyk,
            concat!(
                "from __future__ import laylark_0_2\n",
                "load(\"@pdk/native/tech.lyk\", \"Tech\")\n",
                "M1 = layer(1, 0)\n",
                "@cell(name=\"ota\", tech=Tech)\n",
                "def ota():\n",
                "    place(box((0, 0), (4, 4)), layer=M1)\n",
                "@entry(tech=Tech, dbu=nm, grid=nm, netlists={\"sch\": \"ota.sp\"})\n",
                "def main():\n",
                "    s = netlist(\"sch\").subckts[\"ota\"]\n",
                "    place(ota(), subckt=s)\n",
            ),
        )
        .unwrap();

        core.open(nl_lyk, None).expect("open nl_top.lyk");
        let nl_load0 = json_req(&core, "load", &Value::Null);
        assert_eq!(nl_load0["no_recording"], true);
        assert_eq!(nl_load0["assembly"]["missing_mounts"][0]["slot"], "pdk");
        assert_eq!(nl_load0["assembly"]["missing_netlists"][0]["name"], "sch");
        assert_eq!(
            nl_load0["assembly"]["missing_netlists"][0]["declared_path"],
            "ota.sp"
        );

        // Mount @pdk: renders immediately in missing-netlist tolerant mode!
        let nl_s1 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "mounts": { "pdk": pdk_dir.to_string_lossy() } }),
        );
        assert!(nl_s1.get("no_recording").is_none());
        assert_eq!(nl_s1["stale"], false);
        assert_eq!(nl_s1["missing_netlists"][0]["name"], "sch");
        assert_eq!(nl_s1["assembly"]["netlists"][0]["source"], "missing");
        // Export GDS MUST be refused with 409 while netlists are missing.
        let gds_err = core.export_gds().unwrap_err();
        assert_eq!(gds_err.status, 409);

        // Map `sch` to ota.sp: clears missing_netlists and unlocks export_gds!
        let nl_s2 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "netlist_map": { "sch": ota_sp.to_string_lossy() } }),
        );
        assert!(nl_s2.get("no_recording").is_none());
        assert!(nl_s2.get("missing_netlists").is_none());
        assert_eq!(nl_s2["assembly"]["netlists"][0]["source"], "manual");
        assert!(core.export_gds().is_ok());

        // Unmapping `sch` returns cleanly to non-blocking tolerant geometry preview (409 on export).
        let nl_s3 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "netlist_map": { "sch": Value::Null } }),
        );
        assert!(nl_s3.get("no_recording").is_none());
        assert_eq!(nl_s3["missing_netlists"][0]["name"], "sch");
        assert_eq!(core.export_gds().unwrap_err().status, 409);

        // Parameter-driven layout reading `.params[...]` stays SourceOnly with E14-1 until mapped.
        let param_lyk = dir.join("param_top.lyk");
        std::fs::write(
            &param_lyk,
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "class LocalT(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
                "@cell(name=\"ota\", tech=LocalT)\n",
                "def ota(w):\n",
                "    place(box((0, 0), (w, 4)), layer=M1)\n",
                "@entry(tech=LocalT, dbu=nm, grid=nm, netlists={\"sch\": \"ota.sp\"})\n",
                "def main():\n",
                "    s = netlist(\"sch\").subckts[\"ota\"]\n",
                "    d = s.devices[\"R1\"]\n",
                "    _ = d.params[\"r\"]\n",
                "    place(ota(10), subckt=s)\n",
            ),
        )
        .unwrap();
        core.open(param_lyk, None).expect("open param_top.lyk");
        let p_load = json_req(&core, "load", &Value::Null);
        assert_eq!(p_load["no_recording"], true);
        assert_eq!(p_load["assembly"]["missing_netlists"][0]["name"], "sch");
        let p_promoted = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "netlist_map": { "sch": ota_sp.to_string_lossy() } }),
        );
        assert!(p_promoted.get("no_recording").is_none());
        assert!(core.export_gds().is_ok());

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resource_library_path_netlist_resolution_and_disambiguation() {
        let dir = temp_dir("path-netlists");
        let sp1 = dir.join("sp1");
        let sp2 = dir.join("sp2");
        std::fs::create_dir_all(&sp1).unwrap();
        std::fs::create_dir_all(&sp2).unwrap();

        let lyk = dir.join("design.lyk");
        std::fs::write(
            &lyk,
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "class T(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
                "@cell(name=\"ota\", tech=T)\n",
                "def ota():\n",
                "    place(box((0, 0), (4, 4)), layer=M1)\n",
                "@entry(tech=T, dbu=nm, grid=nm, netlists={\"sch\": \"ota.sp\"})\n",
                "def main():\n",
                "    place(ota(), subckt=netlist(\"sch\").subckts[\"ota\"])\n",
            ),
        )
        .unwrap();

        let core = Core::new();
        // 0 hits in PATH -> renders in tolerant mode with missing_netlists & empty candidates.
        core.set_resource_library(crate::settings::ResourceLibrary {
            roots: vec![],
            search_paths: vec![sp1.to_string_lossy().into_owned()],
        });
        core.open(lyk.clone(), None).unwrap();
        let s0 = json_req(&core, "status", &Value::Null);
        assert!(s0.get("no_recording").is_none());
        assert_eq!(s0["missing_netlists"][0]["name"], "sch");
        assert_eq!(
            s0["missing_netlists"][0]["candidates"].as_array().unwrap().len(),
            0
        );

        // 1 unique hit in PATH -> refresh_library resolves with source "path" and unlocks export_gds!
        let nl1 = sp1.join("ota.sp");
        std::fs::write(&nl1, ".subckt ota a b\nR1 a b 1k\n.ends ota\n").unwrap();
        let s1 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "refresh_library": true }),
        );
        assert!(s1.get("missing_netlists").is_none());
        assert_eq!(s1["assembly"]["netlists"][0]["source"], "path");
        assert!(core.export_gds().is_ok());

        // 2 distinct physical files in PATH -> NEVER silently guesses; stays missing with 2 candidates.
        let nl2 = sp2.join("ota.sp");
        std::fs::write(&nl2, ".subckt ota a b\nR1 a b 2k\n.ends ota\n").unwrap();
        core.set_resource_library(crate::settings::ResourceLibrary {
            roots: vec![],
            search_paths: vec![
                sp1.to_string_lossy().into_owned(),
                sp2.to_string_lossy().into_owned(),
            ],
        });
        let s2 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "refresh_library": true }),
        );
        assert_eq!(s2["missing_netlists"][0]["name"], "sch");
        assert_eq!(
            s2["missing_netlists"][0]["candidates"].as_array().unwrap().len(),
            2
        );
        assert_eq!(core.export_gds().unwrap_err().status, 409);

        // User disambiguates by manually picking candidate 2 -> resolves with source "manual".
        let s3 = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "netlist_map": { "sch": nl2.to_string_lossy() } }),
        );
        assert!(s3.get("missing_netlists").is_none());
        assert_eq!(s3["assembly"]["netlists"][0]["source"], "manual");
        assert!(core.export_gds().is_ok());

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toa_partial_eval_config_and_envelope_unbound_slot_patching_and_export() {
        let dir = temp_dir("toa-partial");
        let pdk_dir = dir.join("mock_pdk");
        std::fs::create_dir_all(pdk_dir.join("native")).unwrap();
        std::fs::write(
            pdk_dir.join("native/tech.lyk"),
            concat!(
                "from __future__ import laylark_0_2\n",
                "M1 = layer(1, 0)\n",
                "class Tech(BaseTech):\n",
                "    dbu = nm\n",
                "    grid = nm\n",
            ),
        )
        .unwrap();

        let alt_nl = dir.join("other.sp");
        std::fs::write(&alt_nl, ".subckt ota a b\n.ends\n").unwrap();

        // 1. TOA partial eval-config.json: `./netlists/nl-0001` manifest-bound, missing `@pdk`.
        let toa_ws = dir.join("toa_ws");
        std::fs::create_dir_all(toa_ws.join("netlists/nl-0001")).unwrap();
        std::fs::write(
            toa_ws.join("netlists/nl-0001/ota.sp"),
            ".subckt ota a b\nR1 a b 1k\n.ends ota\n",
        )
        .unwrap();
        let top_src = concat!(
            "from __future__ import laylark_0_2\n",
            "load(\"@pdk/native/tech.lyk\", \"Tech\")\n",
            "M1 = layer(1, 0)\n",
            "@cell(name=\"ota\", tech=Tech)\n",
            "def ota():\n",
            "    place(box((0, 0), (4, 4)), layer=M1)\n",
            "@entry(tech=Tech, dbu=nm, grid=nm, netlists={\"sch\": \"ota.sp\"})\n",
            "def main():\n",
            "    place(ota(), subckt=netlist(\"sch\").subckts[\"ota\"])\n",
        );
        std::fs::write(toa_ws.join("top.lyk"), top_src).unwrap();
        let cfg_path = toa_ws.join("eval-config.json");
        std::fs::write(
            &cfg_path,
            serde_json::json!({
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "roots": { "app": { "path": "." } },
                "netlist_map": {
                    "sch": { "path": "ota.sp", "roots": ["./netlists/nl-0001"] }
                },
                "entry_root": "app",
                "entry_file": "top.lyk",
                "entry_name": "main"
            })
            .to_string(),
        )
        .unwrap();

        let core = Core::new();
        core.set_resource_library(crate::settings::ResourceLibrary {
            roots: vec![crate::settings::RegisteredRoot {
                id: "mock_pdk".into(),
                label: "Mock PDK".into(),
                path: pdk_dir.to_string_lossy().into_owned(),
                slots: vec!["pdk".into()],
            }],
            search_paths: vec![],
        });

        core.open(cfg_path, None).expect("open TOA partial eval-config");
        let cfg_load = json_req(&core, "load", &Value::Null);
        assert_eq!(cfg_load["no_recording"], true);
        assert_eq!(cfg_load["assembly"]["missing_mounts"][0]["slot"], "pdk");
        assert_eq!(
            cfg_load["assembly"]["missing_mounts"][0]["candidates"][0]["matched"],
            true
        );
        assert_eq!(cfg_load["assembly"]["netlists"][0]["source"], "manifest");

        // Reject overriding manifest-bound netlist `sch` with HTTP 400.
        let override_err = core
            .request(
                "assembly".into(),
                serde_json::json!({ "netlist_map": { "sch": alt_nl.to_string_lossy() } })
                    .to_string()
                    .into_bytes(),
            )
            .unwrap_err();
        assert_eq!(override_err.status, 400);

        // Manually bind unbound `@pdk` -> promotes cleanly!
        let cfg_s = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "mounts": { "pdk": pdk_dir.to_string_lossy() } }),
        );
        assert!(cfg_s.get("no_recording").is_none());
        assert_eq!(cfg_s["stale"], false);
        assert!(cfg_s.get("missing_netlists").is_none());
        assert!(core.export_gds().is_ok());

        // Export `eval-config.json` and verify it reopens directly without any manual patching!
        let exported_dir = dir.join("exported_cfg");
        std::fs::create_dir_all(&exported_dir).unwrap();
        let (exported_json, _) = core
            .export_eval_config(Some(exported_dir.clone()))
            .expect("export eval-config.json");
        let exported_file = exported_dir.join("eval-config.json");
        std::fs::write(&exported_file, &exported_json).unwrap();
        let api_export = json_req(&core, "assembly/export", &Value::Null);
        assert_eq!(api_export["filename"], "eval-config.json");
        assert!(api_export["content"].as_str().unwrap().contains("\"pdk\""));

        core.open(exported_file, None)
            .expect("reopen exported eval-config.json");
        let reopen_status = json_req(&core, "status", &Value::Null);
        assert!(reopen_status.get("no_recording").is_none());
        assert_eq!(reopen_status["stale"], false);
        assert!(core.export_gds().is_ok());

        // 2. TOA partial workspace-envelope.json: sealed `d0001` + `d0002` netlist, missing `@pdk`.
        let inner_cfg = serde_json::json!({
            "schema": "laylark.eval_config",
            "schema_version": "0.2",
            "roots": { "app": { "path": "d0001" } },
            "netlist_map": {
                "sch": { "path": "ota.sp", "roots": ["d0002"] }
            },
            "entry_root": "app",
            "entry_file": "top.lyk",
            "entry_name": "main"
        })
        .to_string();
        let nl_text = ".subckt ota a b\nR1 a b 1k\n.ends ota\n";
        let env_path = dir.join("toa-partial-envelope.json");
        std::fs::write(
            &env_path,
            serde_json::json!({
                "schema": "laylark.workspace_envelope",
                "schema_version": "0.1",
                "eval_config": inner_cfg,
                "directories": {
                    "d0001": {
                        "files": {
                            "top.lyk": {
                                "text": top_src,
                                "size": top_src.len(),
                                "sha256": sha256_hex(top_src.as_bytes()),
                            }
                        }
                    },
                    "d0002": {
                        "files": {
                            "ota.sp": {
                                "text": nl_text,
                                "size": nl_text.len(),
                                "sha256": sha256_hex(nl_text.as_bytes()),
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        core.open(env_path, None)
            .expect("open TOA partial workspace envelope");
        let env_load = json_req(&core, "load", &Value::Null);
        assert_eq!(env_load["no_recording"], true);
        assert_eq!(env_load["assembly"]["kind"], "envelope");
        assert_eq!(env_load["assembly"]["can_patch_mounts"], true);
        assert_eq!(env_load["assembly"]["missing_mounts"][0]["slot"], "pdk");

        // Overriding sealed manifest-bound netlist `sch` MUST be rejected with 400!
        let env_nl_err = core
            .request(
                "assembly".into(),
                serde_json::json!({ "netlist_map": { "sch": alt_nl.to_string_lossy() } })
                    .to_string()
                    .into_bytes(),
            )
            .unwrap_err();
        assert_eq!(env_nl_err.status, 400);

        // Manually patching unbound `@pdk` promotes the envelope cleanly to a live Design!
        let env_promoted = json_req(
            &core,
            "assembly",
            &serde_json::json!({ "mounts": { "pdk": pdk_dir.to_string_lossy() } }),
        );
        assert!(env_promoted.get("no_recording").is_none());
        assert_eq!(env_promoted["stale"], false);
        assert!(env_promoted.get("missing_netlists").is_none());
        assert!(core.export_gds().is_ok());

        // Attempting to override manifest-bound `sch` on the live promoted envelope still rejects 400!
        let live_err = core
            .request(
                "assembly".into(),
                serde_json::json!({ "netlist_map": { "sch": alt_nl.to_string_lossy() } })
                    .to_string()
                    .into_bytes(),
            )
            .unwrap_err();
        assert_eq!(live_err.status, 400);

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_path_respects_declared_local_roots_and_preserves_metadata_constraints() {
        let dir = std::env::temp_dir().join(format!(
            "laylark-desktop-path-meta-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("ws");
        let local_nl = ws.join("local_nl");
        let path_dir = dir.join("path_nl");
        std::fs::create_dir_all(&local_nl).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        // 1. Local declared `roots: ["local_nl"]` MUST win over a conflicting file in PATH.
        let local_sp = ".subckt ota in out\nm1 out in 0 0 nmos w=2u l=1u\n.ends\n";
        let path_sp = ".subckt ota in out\nm1 out in 0 0 nmos w=8u l=1u\n.ends\n";
        std::fs::write(local_nl.join("ota.sp"), local_sp).unwrap();
        std::fs::write(path_dir.join("ota.sp"), path_sp).unwrap();

        let local_main = ws.join("local_main.lyk");
        std::fs::write(
            &local_main,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top(w):
    place(box((0, 0), (w, 1 * um)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": {"path": "ota.sp", "roots": ["local_nl"], "format": "spice"}})
def main():
    s = netlist("sch").subckts["ota"]
    w = s.devices["m1"].params["w"]
    if w != 2 * um:
        fail("PATH wrongly overrode local declared root netlist")
    place(top(w), subckt=s)
"#,
        )
        .unwrap();

        let core = Core::new();
        core.set_resource_library(crate::settings::ResourceLibrary {
            roots: vec![],
            search_paths: vec![path_dir.to_string_lossy().into_owned()],
        });
        core.open(local_main, None)
            .expect("open with local declared roots");
        let load = json_req(&core, "load", &Value::Null);
        assert!(load.get("no_recording").is_none());
        assert_eq!(load["assembly"]["netlists"][0]["source"], "workspace");
        let ev_str = json_req(&core, "evidence", &Value::Null).to_string();
        assert!(ev_str.contains("local_nl/ota.sp") || ev_str.contains("ota.sp"));

        // 2. When absent locally, PATH auto-resolution MUST preserve declared format/md5 constraints.
        let path_only_sp = ".subckt ota in out\nM1 out in 0 0 nmos w=4u l=1u\n.ends\n";
        std::fs::write(path_dir.join("only_path.sp"), path_only_sp).unwrap();

        // Wrong MD5 must fail E14-1 (proving md5 constraint was NOT dropped!).
        let bad_md5_main = ws.join("bad_md5.lyk");
        std::fs::write(
            &bad_md5_main,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (2, 2)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": {"path": "only_path.sp", "format": "spice", "md5": "00000000000000000000000000000000"}})
def main():
    place(top(), subckt=netlist("sch").subckts["ota"])
"#,
        )
        .unwrap();
        core.open(bad_md5_main, None)
            .expect("bad md5 opens into source-only with E14-1");
        let bad_load = json_req(&core, "load", &Value::Null);
        assert_eq!(
            bad_load["no_recording"], true,
            "PATH resolution must preserve md5 constraint and reject mismatch"
        );

        // Uppercase M1 queried as lowercase m1 requires format="spice" (otherwise CDL disagrees with E14-7).
        let spice_fmt_main = ws.join("spice_fmt.lyk");
        std::fs::write(
            &spice_fmt_main,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top(w):
    place(box((0, 0), (w, 1 * um)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": {"path": "only_path.sp", "format": "spice"}})
def main():
    s = netlist("sch").subckts["ota"]
    w = s.devices["m1"].params["w"]
    place(top(w), subckt=s)
"#,
        )
        .unwrap();
        core.open(spice_fmt_main, None)
            .expect("PATH resolution preserves format='spice'");
        let ok_load = json_req(&core, "load", &Value::Null);
        assert!(ok_load.get("no_recording").is_none());
        assert_eq!(ok_load["assembly"]["netlists"][0]["source"], "path");
        let exported = json_req(&core, "assembly/export", &Value::Null);
        let cfg_val: Value = serde_json::from_str(exported["content"].as_str().unwrap()).unwrap();
        assert_eq!(cfg_val["netlist_map"]["sch"]["format"], "spice");

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_hot_reload_syncs_evaluator_status_and_export_after_netlist_change() {
        let dir = std::env::temp_dir().join(format!(
            "laylark-desktop-hot-reload-nl-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("ws");
        let path_dir = dir.join("path_nl");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        std::fs::write(
            path_dir.join("a.sp"),
            ".subckt ota in out\nm1 out in 0 0 nmos w=2u l=1u\n.ends\n",
        )
        .unwrap();
        std::fs::write(
            path_dir.join("b.sp"),
            ".subckt ota in out\nm1 out in 0 0 nmos w=6u l=1u\n.ends\n",
        )
        .unwrap();

        let make_src = |nl: &str| {
            format!(
                r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top(w):
    place(box((0, 0), (w, 1 * um)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={{"sch": "{nl}"}})
def main():
    s = netlist("sch").subckts["ota"]
    w = s.devices["m1"].params["w"]
    place(top(w), subckt=s)
"#
            )
        };
        let main_path = ws.join("main.lyk");
        std::fs::write(&main_path, make_src("a.sp")).unwrap();

        let core = Core::new();
        core.set_resource_library(crate::settings::ResourceLibrary {
            roots: vec![],
            search_paths: vec![path_dir.to_string_lossy().into_owned()],
        });
        core.open(main_path.clone(), None).expect("open with a.sp");

        let ev_a = json_req(&core, "evidence", &Value::Null);
        assert!(ev_a["source_inputs"]["netlists"][0]["main_path"] == "a.sp");
        let st_a = json_req(&core, "status", &Value::Null);
        assert!(
            st_a["assembly"]["netlists"][0]["resolved_path"]
                .as_str()
                .unwrap()
                .ends_with("a.sp")
        );
        let exp_a = json_req(&core, "assembly/export", &Value::Null);
        assert!(exp_a["content"].as_str().unwrap().contains("\"a.sp\""));

        // Edit entry file from a.sp -> b.sp and trigger refresh.
        std::fs::write(&main_path, make_src("b.sp")).unwrap();
        let st_b = json_req(&core, "refresh", &Value::Null);
        assert_eq!(st_b["stale"], false);
        assert!(
            st_b["assembly"]["netlists"][0]["resolved_path"]
                .as_str()
                .unwrap()
                .ends_with("b.sp"),
            "status panel must report b.sp: {st_b}"
        );
        let ev_b = json_req(&core, "evidence", &Value::Null);
        assert_eq!(
            ev_b["source_inputs"]["netlists"][0]["main_path"], "b.sp",
            "evaluator must evaluate b.sp, not stale a.sp: {ev_b}"
        );
        let exp_b = json_req(&core, "assembly/export", &Value::Null);
        assert!(
            exp_b["content"].as_str().unwrap().contains("\"b.sp\""),
            "exported eval-config.json must contain b.sp"
        );
        assert!(
            !exp_b["content"].as_str().unwrap().contains("\"a.sp\""),
            "exported eval-config.json must not retain stale a.sp"
        );

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_source_only_and_entry_prescan_reject_intermediate_dir_link() {
        let dir = std::env::temp_dir().join(format!(
            "laylark-desktop-dirlink-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("ws");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("secret.lyk"),
            "from __future__ import laylark_0_2\n# SECRET_OUTSIDE_CONTENT\n",
        )
        .unwrap();

        let link_dir = ws.join("sub_link");
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_dir.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .output()
            .is_ok_and(|o| o.status.success());
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link_dir).is_ok();
        assert!(linked, "expected test fixture directory junction/symlink creation to succeed");

        // 1. resolve_relative_safe rejects intermediate directory junction/symlink.
        assert!(
            crate::source_only::resolve_relative_safe(&ws, "sub_link/secret.lyk").is_none(),
            "intermediate directory link must be rejected"
        );

        // 2. Entry prescan and SourceOnlyDesign::from_config must NOT read through sub_link.
        let cfg_path = ws.join("eval-config.json");
        std::fs::write(
            &cfg_path,
            serde_json::json!({
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "roots": { "app": { "path": "." } },
                "entry_root": "app",
                "entry_file": "sub_link/secret.lyk"
            })
            .to_string(),
        )
        .unwrap();
        let manifest = ManifestAssembly::from_config_file(&cfg_path, None);
        let target = ResolvedTarget {
            opened_path: cfg_path.clone(),
            resolved_path: cfg_path.clone(),
            folder: ws.clone(),
            display_name: "eval-config.json".into(),
            kind_label: "config".into(),
            kind: TargetKind::Config {
                file: cfg_path.clone(),
            },
        };
        assert!(
            read_entry_text_for_manifest(&target, &manifest).is_none(),
            "entry prescan must not read through intermediate dir link"
        );
        let src = crate::source_only::SourceOnlyDesign::from_config(
            cfg_path,
            None,
            manifest,
            SessionAssembly::default(),
            crate::settings::ResourceLibrary::default(),
            CoreError::simple(400, "test"),
        )
        .expect("fallback to config text");
        assert!(
            !src.modules
                .iter()
                .any(|m| m.text.contains("SECRET_OUTSIDE_CONTENT")),
            "SourceOnlyDesign must never load file across intermediate directory link"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_multi_entry_netlist_scoping_and_entry_switch_recomputes_path() {
        let dir = std::env::temp_dir().join(format!(
            "laylark-desktop-multi-entry-nl-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("ws");
        let ws_local = ws.join("local");
        let path_dir = dir.join("path_nl");
        std::fs::create_dir_all(&ws_local).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        std::fs::write(
            path_dir.join("a.sp"),
            ".subckt ota in out\nm1 out in 0 0 nmos w=2u l=1u\n.ends\n",
        )
        .unwrap();
        std::fs::write(
            path_dir.join("b.sp"),
            ".subckt ota in out\nm1 out in 0 0 nmos w=9u l=1u\n.ends\n",
        )
        .unwrap();
        std::fs::write(
            ws_local.join("b.sp"),
            ".subckt ota in out\nm1 out in 0 0 nmos w=6u l=1u\n.ends\n",
        )
        .unwrap();

        let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="top", tech=T)
def top(w):
    place(box((0, 0), (w, 1 * um)), layer=M1)

@entry(
    tech=T,
    dbu=nm,
    grid=nm,
    netlists={"sch": "a.sp"},
)
def entry_one():
    s = netlist("sch").subckts["ota"]
    w = s.devices["m1"].params["w"]
    place(top(w), subckt=s)

@entry(
    tech=T,
    dbu=nm,
    grid=nm,
    netlists={"sch": {"path": "b.sp", "roots": ["local"], "format": "spice"}},
)
def entry_two():
    s = netlist("sch").subckts["ota"]
    w = s.devices["m1"].params["w"]
    place(top(w), subckt=s)
"#;

        // 1. Scanner scopes cleanly per entry and omits conflicting `sch` when unspecified.
        let d1 = crate::source_only::extract_entry_netlists_for(src, Some("entry_one"));
        assert_eq!(d1.len(), 1);
        assert_eq!(d1[0].name, "sch");
        assert_eq!(d1[0].path, "a.sp");
        assert!(d1[0].roots.is_empty());

        let d2 = crate::source_only::extract_entry_netlists_for(src, Some("entry_two"));
        assert_eq!(d2.len(), 1);
        assert_eq!(d2[0].name, "sch");
        assert_eq!(d2[0].path, "b.sp");
        assert_eq!(d2[0].roots, vec!["local"]);
        assert_eq!(d2[0].format.as_deref(), Some("spice"));

        let d_none = crate::source_only::extract_entry_netlists_for(src, None);
        assert!(
            d_none.is_empty(),
            "conflicting `sch` across multiple entries must not be guessed when entry_name is unspecified: {d_none:?}"
        );

        let main_path = ws.join("main.lyk");
        std::fs::write(&main_path, src).unwrap();

        let core = Core::new();
        core.set_resource_library(crate::settings::ResourceLibrary {
            roots: vec![],
            search_paths: vec![path_dir.to_string_lossy().into_owned()],
        });

        // 2. Open with unspecified entry_name -> lands in SourceOnly without guessing a.sp from PATH;
        // selecting entry_two promotes using local/b.sp.
        core.open(main_path.clone(), None).expect("open multi-entry source-only");
        let st_src = json_req(&core, "status", &Value::Null);
        assert_eq!(st_src["no_recording"], true);
        assert!(
            st_src["assembly"]["netlists"]
                .as_array()
                .unwrap()
                .iter()
                .all(|n| n["source"] != "path"),
            "unspecified multi-entry must not auto-guess conflicting netlist from PATH: {st_src}"
        );

        let st_e2 = json_req(&core, "entry", &serde_json::json!({ "entry_name": "entry_two" }));
        assert_ne!(st_e2["no_recording"], true, "entry_two must promote to live Design: {st_e2}");
        assert_eq!(st_e2["assembly"]["netlists"][0]["source"], "workspace");
        let ev_e2 = json_req(&core, "evidence", &Value::Null);
        assert_eq!(
            ev_e2["source_inputs"]["netlists"][0]["main_path"], "b.sp",
            "entry_two must use workspace local/b.sp, not PATH a.sp: {ev_e2}"
        );
        assert!(
            ev_e2["netlist_snapshots"][0]["files"][0]["content"]
                .as_str()
                .unwrap()
                .contains("w=6u"),
            "entry_two must evaluate workspace local/b.sp (w=6u), not PATH b.sp (w=9u): {ev_e2}"
        );
        let exp_e2 = json_req(&core, "assembly/export", &Value::Null);
        assert!(
            !exp_e2["content"].as_str().unwrap().contains("\"a.sp\""),
            "entry_two export must not inject entry_one's a.sp"
        );

        // 3. Switch live Design from entry_two -> entry_one -> resolves a.sp from PATH everywhere.
        let st_e1 = json_req(&core, "entry", &serde_json::json!({ "entry_name": "entry_one" }));
        assert_eq!(st_e1["assembly"]["netlists"][0]["source"], "path");
        assert!(
            st_e1["assembly"]["netlists"][0]["resolved_path"]
                .as_str()
                .unwrap()
                .ends_with("a.sp"),
            "entry_one status must report PATH a.sp: {st_e1}"
        );
        let ev_e1 = json_req(&core, "evidence", &Value::Null);
        assert_eq!(
            ev_e1["source_inputs"]["netlists"][0]["main_path"], "a.sp",
            "entry_one evaluator must use PATH a.sp: {ev_e1}"
        );
        assert!(
            ev_e1["netlist_snapshots"][0]["files"][0]["content"]
                .as_str()
                .unwrap()
                .contains("w=2u"),
            "entry_one must evaluate PATH a.sp (w=2u): {ev_e1}"
        );
        let exp_e1 = json_req(&core, "assembly/export", &Value::Null);
        assert!(exp_e1["content"].as_str().unwrap().contains("\"a.sp\""));

        // 4. Switch back entry_one -> entry_two -> returns to workspace local/b.sp cleanly.
        let st_e2_again =
            json_req(&core, "entry", &serde_json::json!({ "entry_name": "entry_two" }));
        assert_eq!(st_e2_again["assembly"]["netlists"][0]["source"], "workspace");
        let ev_e2_again = json_req(&core, "evidence", &Value::Null);
        assert_eq!(ev_e2_again["source_inputs"]["netlists"][0]["main_path"], "b.sp");
        assert!(
            ev_e2_again["netlist_snapshots"][0]["files"][0]["content"]
                .as_str()
                .unwrap()
                .contains("w=6u"),
            "switching back to entry_two must restore workspace local/b.sp (w=6u): {ev_e2_again}"
        );
        let exp_e2_again = json_req(&core, "assembly/export", &Value::Null);
        assert!(!exp_e2_again["content"].as_str().unwrap().contains("\"a.sp\""));

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_missing_netlist_eval_config_snapshot_sequence_renders_gds_while_blocking_export() {
        let dir = std::env::temp_dir().join(format!(
            "laylark-desktop-missing-nl-snapshot-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let layout_dir = dir.join("layout");
        let pdk_dir = dir.join("mock_pdk");
        std::fs::create_dir_all(&layout_dir).unwrap();
        std::fs::create_dir_all(&pdk_dir).unwrap();

        std::fs::write(
            pdk_dir.join("tech.lyk"),
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class MockTech(BaseTech):
    dbu = nm
    grid = nm
"#,
        )
        .unwrap();
        std::fs::write(
            layout_dir.join("main.lyk"),
            r#"from __future__ import laylark_0_2
load("@pdk/tech.lyk", "MockTech", "M1")

@cell(name="ota_top", tech=MockTech)
def ota_top():
    place(box((0, 0), (4, 2)), layer=M1)
    device("m1", "mos", region=box((0, 0), (4, 2)), netlist_dev="m1")

@entry(tech=MockTech, dbu=nm, grid=nm, netlists={"sch": "ota.sp"})
def main():
    sch = netlist("sch").subckts["ota"]
    place(ota_top(), subckt=sch, devmap={"m1": "m1"})
"#,
        )
        .unwrap();

        let cfg_path = dir.join("eval-config.json");
        std::fs::write(
            &cfg_path,
            serde_json::json!({
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "roots": {
                    "app": { "path": "./layout", "mounts": { "pdk": "pdk" } },
                    "pdk": { "path": "./mock_pdk" }
                },
                "entry_root": "app",
                "entry_file": "main.lyk"
            })
            .to_string(),
        )
        .unwrap();

        let core = Core::new();
        core.open(cfg_path, None)
            .expect("open eval-config.json with missing netlist");

        // Follow the exact `desktop.js` `snapshot()` request sequence for non-inventory designs:
        // status -> load -> manifest -> report -> evidence -> record -> gds.
        let status = json_req(&core, "status", &Value::Null);
        assert_eq!(status["stale"], false);
        assert_eq!(status["missing_netlists"][0]["name"], "sch");
        assert_eq!(status["missing_netlists"][0]["declared_path"], "ota.sp");

        let load = json_req(&core, "load", &Value::Null);
        assert_eq!(load["missing_netlists"][0]["name"], "sch");

        let manifest = json_req(&core, "manifest", &Value::Null);
        assert!(manifest.is_object());

        let report = json_req(&core, "report", &Value::Null);
        assert!(report.is_object());

        let evidence = json_req(&core, "evidence", &Value::Null);
        assert_eq!(evidence["netlist_snapshots"].as_array().unwrap().len(), 0);

        let record_bytes = bin_req(&core, "record", &Value::Null);
        assert!(!record_bytes.is_empty(), "/record must succeed for desktop snapshot()");

        let gds_bytes = bin_req(&core, "gds", &Value::Null);
        assert!(!gds_bytes.is_empty(), "/gds rendering stream must return 200 for desktop snapshot()");

        // True user-facing export must still be blocked with HTTP 409.
        let export_err = core
            .export_gds()
            .expect_err("export_gds must still block with 409 while netlists are missing");
        assert_eq!(export_err.status, 409);

        core.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
