//! Laylark Viewer: standalone Tauri 2 native desktop application for Laylark 0.2 layouts.
//!
//! Runs the 100% same native Rust core as `laylark view` on a dedicated single owner thread
//! (`core_thread.rs`) with zero loopback TCP server, zero background network egress, and a
//! strict CSP whitelist permitting only explicit user-triggered GitHub release checks.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![deny(unsafe_code)]

#[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod agent_bridge;
mod assembly;
mod core_thread;
mod macos;
mod menu;
mod panel;
mod rgba;
mod settings;
mod source_only;
mod startup;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use core_thread::{
    Core, CoreReply, EnvelopeApproval, OpenOutcome, OpenSummary, ParallelLayerRequest,
    encode_done_packet, encode_layer_packet, encode_partial_packet,
};
use laylark_record::{Bounds, Layer};
use settings::{OpenedGdsEntry, RecentEntry};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, State, WebviewWindow, WindowEvent};
use tauri_plugin_dialog::DialogExt;

/// Tracks whether the active source file has unsaved edits in the UI.
#[derive(Default)]
struct Unsaved(AtomicBool);

impl Unsaved {
    fn is_dirty(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// DevTools switch forwarded to WebView2 on Windows for automated CDP/Playwright E2E tests.
const DEVTOOLS_SWITCH: &str = "--remote-debugging-port=";

/// Default WebView2 flags matching wry's defaults when supplying custom browser args.
const WEBVIEW_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";

const HELP: &str = "\
Laylark Viewer: standalone Tauri 2 native desktop viewer for Laylark 0.2 layouts

usage: laylark-viewer [OPTIONS] [FILE.lyk | FILE.gds | eval-config.json | envelope.json | FOLDER]

  --panel-push [--port P] [--key K] [--no-browser] [--allow DIR] [--entry NAME] [--cell NAME] INPUT
  --panel-pull --port P [--key K] [--out FILE] [--force] [--keep]
  --panel-exec --port P [--key K] [--out FILE] COMMAND [--arg KEY=VALUE] [--json KEY=JSON]
  --agent-exec --port P [--key K] [--out FILE] [--timeout SEC] COMMAND [--arg KEY=VALUE] [--json KEY=JSON]
  --minimal                    launch with only the canvas and floating controls
  --entry NAME                 override @entry name when opening a file or config
  --remote-debugging-port=PORT open WebView2 DevTools on 127.0.0.1:PORT for tests
  --version, -V                print the viewer version and exit
  --help, -h                   print this message and exit
";

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    target: Option<OsString>,
    entry_name: Option<String>,
    minimal: bool,
    devtools_port: Option<u16>,
    info: Option<&'static str>,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> CliArgs {
    let mut parsed = CliArgs::default();
    let mut iter = args.into_iter().peekable();
    let mut first = true;
    while let Some(arg) = iter.next() {
        let text = arg.to_str();
        if first {
            first = false;
            match text {
                Some("--version" | "-V") => {
                    parsed.info = Some("version");
                    return parsed;
                }
                Some("--help" | "-h") => {
                    parsed.info = Some("help");
                    return parsed;
                }
                _ => {}
            }
        }
        if let Some(s) = text {
            if s == "--minimal" {
                parsed.minimal = true;
                continue;
            }
            if let Some(port) = s.strip_prefix(DEVTOOLS_SWITCH) {
                parsed.devtools_port = port.parse().ok();
                continue;
            }
            if let Some(name) = s.strip_prefix("--entry=") {
                if !name.is_empty() {
                    parsed.entry_name = Some(name.to_string());
                }
                continue;
            }
            if s == "--entry" {
                if let Some(next) = iter.next()
                    && let Some(name) = next.to_str()
                    && !name.is_empty()
                {
                    parsed.entry_name = Some(name.to_string());
                }
                continue;
            }
            if s == "--" {
                if parsed.target.is_none() {
                    parsed.target = iter.next();
                }
                break;
            }
            // Ignore macOS LaunchServices / AppKit system flags (e.g. `-psn_...`,
            // `-NSDocumentRevisionsDebugMode YES`) so they never shadow a real file or Finder open.
            if s == "-NSDocumentRevisionsDebugMode" {
                if iter
                    .peek()
                    .and_then(|v| v.to_str())
                    .is_some_and(|v| v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("no"))
                {
                    let _ = iter.next();
                }
                continue;
            }
            if s.starts_with('-') {
                continue;
            }
        }
        if parsed.target.is_none() {
            parsed.target = Some(arg);
        }
    }
    parsed
}

fn request_exit(app: &AppHandle) {
    if app.state::<Unsaved>().is_dirty() {
        let _ = app.emit_to("main", "close-requested", ());
    } else {
        app.state::<agent_bridge::AgentBridge>().stop();
        app.state::<Core>().cleanup_clipboard_temp();
        app.exit(0);
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LaunchTarget {
    path: String,
    entry_name: Option<String>,
}

fn resolve_cli_path(raw: OsString) -> Option<PathBuf> {
    if let Some(s) = raw.to_str()
        && s.len() >= 7
        && s[..7].eq_ignore_ascii_case("file://")
        && let Some(path) = tauri::Url::parse(s)
            .ok()
            .and_then(|u| u.to_file_path().ok())
    {
        return Some(path);
    }
    std::path::absolute(PathBuf::from(raw)).ok()
}

#[tauri::command]
fn initial_target(app: AppHandle) -> Option<LaunchTarget> {
    let cli = parse_args(std::env::args_os().skip(1));
    #[cfg(target_os = "macos")]
    if let Some(path) = macos::initial(&app) {
        return Some(LaunchTarget {
            path,
            entry_name: cli.entry_name,
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    let raw = cli.target?;
    let abs = resolve_cli_path(raw)?;
    Some(LaunchTarget {
        path: abs.to_string_lossy().into_owned(),
        entry_name: cli.entry_name,
    })
}

#[tauri::command]
fn open_events_ready(app: AppHandle) {
    #[cfg(target_os = "macos")]
    macos::ready(&app);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

/// Windows owns the choice of a default application; show its supported Default Apps settings UI.
#[tauri::command]
fn open_default_apps(app: AppHandle) -> Result<(), String> {
    #[cfg(windows)]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener()
            .open_url("ms-settings:defaultapps", None::<&str>)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Err("File associations are configured in the operating system.".into())
    }
}

#[tauri::command]
fn desktop_info() -> serde_json::Value {
    serde_json::json!({
        "name": "Laylark Viewer",
        "version": env!("CARGO_PKG_VERSION"),
        "spec": "0.2",
        "minimal": parse_args(std::env::args_os().skip(1)).minimal,
        "platform": std::env::consts::OS,
    })
}

#[tauri::command]
fn finish_startup(
    window: WebviewWindow,
    startup: State<'_, startup::Startup>,
) -> Result<(), String> {
    startup.finish(&window)
}

#[tauri::command]
fn set_title(window: WebviewWindow, title: String) {
    let _ = window.set_title(&title);
}

#[tauri::command]
fn set_dirty(unsaved: State<'_, Unsaved>, dirty: bool) {
    unsaved.0.store(dirty, Ordering::SeqCst);
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.state::<agent_bridge::AgentBridge>().stop();
    app.state::<Core>().cleanup_clipboard_temp();
    app.exit(0);
}

#[tauri::command]
async fn open_target(
    app: AppHandle,
    core: State<'_, Core>,
    settings: State<'_, settings::Settings>,
    path: String,
    entry_name: Option<String>,
    approval: Option<EnvelopeApproval>,
) -> Result<OpenOutcome, String> {
    let core = core.inner().clone();
    let target = PathBuf::from(&path);
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        core.open_with_approval(target, entry_name, approval)
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
    .map_err(|e| e.to_ipc_string())?;

    if let OpenOutcome::Opened(ref summary) = outcome {
        let recent_entry = RecentEntry {
            path: summary.path.clone(),
            display_name: summary.display_name.clone(),
            kind: summary.kind.clone(),
            entry_name: summary.entry_name.clone(),
        };
        if let Ok(list) = settings.record_recent(&app, recent_entry) {
            menu::refresh_recent(&app, &list);
        }
        if summary.kind == "gds" {
            let bytes = std::fs::metadata(&summary.resolved_path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());
            let gds_entry = OpenedGdsEntry {
                path: summary.path.clone(),
                display_name: summary.display_name.clone(),
                path_key: Some(summary.path_key.clone()),
                bytes,
                structures: None,
                layers: None,
                roots: None,
            };
            let _ = settings.record_opened_gds(&app, vec![gds_entry]);
        }
    }
    Ok(outcome)
}

#[tauri::command]
async fn open_clipboard(
    core: State<'_, Core>,
    kind: String,
    text: String,
    approval: Option<EnvelopeApproval>,
) -> Result<OpenOutcome, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        core.open_clipboard_with_approval(kind, text, approval)
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
    .map_err(|e| e.to_ipc_string())
}

#[tauri::command]
fn cancel_open(core: State<'_, Core>) {
    core.cancel_open();
}

#[tauri::command]
fn cancel_pending_envelope(core: State<'_, Core>) {
    core.cancel_pending_envelope();
}

#[tauri::command]
fn cancel_render(core: State<'_, Core>, token: u64) {
    core.cancel_render(token);
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParallelJobInput {
    layer: [u16; 2],
    bitmap: bool,
    #[serde(default)]
    prefer_vectors: bool,
    #[serde(default)]
    whole_scope: bool,
    #[serde(default)]
    preview_step: Option<u32>,
    #[serde(default)]
    covered_box: Option<[String; 4]>,
    #[serde(default)]
    focus_box: Option<[String; 4]>,
}

fn parse_covered_box(raw: Option<[String; 4]>) -> Result<Option<Bounds>, String> {
    let Some([x0, y0, x1, y1]) = raw else {
        return Ok(None);
    };
    let parse_i64 = |s: &str| {
        s.parse::<i64>()
            .map_err(|_| core_thread::CoreError::simple(400, "Invalid covered_box").to_ipc_string())
    };
    Ok(Some(Bounds {
        min: [parse_i64(&x0)?, parse_i64(&y0)?],
        max: [parse_i64(&x1)?, parse_i64(&y1)?],
    }))
}

// Kind 6 reuses the header index for the count, followed by length-prefixed kind 5 packets.
#[derive(Default)]
struct PartialBatch {
    bytes: Vec<u8>,
    count: u32,
    started: Option<std::time::Instant>,
}

impl PartialBatch {
    fn push(&mut self, packet: &[u8]) -> bool {
        if self.count == 0 {
            self.started = Some(std::time::Instant::now());
            self.bytes.resize(16, 0);
            self.bytes[4] = 6;
        }
        self.count += 1;
        self.bytes
            .extend_from_slice(&(packet.len() as u32).to_le_bytes());
        self.bytes.extend_from_slice(packet);
        self.bytes.len() >= 256 * 1024 || self.remaining().is_some_and(|d| d.is_zero())
    }

    fn remaining(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_millis(16).saturating_sub(self.started?.elapsed()))
    }

    fn flush(
        &mut self,
        send: &mut impl FnMut(Vec<u8>) -> Result<(), String>,
        max_wait: &mut u64,
    ) -> Result<(), String> {
        if let Some(start) = self.started {
            *max_wait = (*max_wait).max(start.elapsed().as_millis() as u64);
            send(self.take().unwrap())?;
        }
        Ok(())
    }

    fn take(&mut self) -> Option<Vec<u8>> {
        if self.count == 0 {
            return None;
        }
        let mut batch = std::mem::take(self);
        batch.bytes[..4].copy_from_slice(&batch.count.to_le_bytes());
        Some(batch.bytes)
    }
}

fn forward_layers(
    rx: std::sync::mpsc::Receiver<laylark_serve::LayerEvent>,
    mut send: impl FnMut(Vec<u8>) -> Result<(), String>,
) -> Result<u64, String> {
    use laylark_serve::LayerEvent;
    use std::sync::mpsc::RecvTimeoutError;
    let mut batch = PartialBatch::default();
    let mut max_wait = 0;
    loop {
        let event = match batch.remaining() {
            None => rx.recv().ok(),
            Some(remaining) => match rx.recv_timeout(remaining) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => {
                    batch.flush(&mut send, &mut max_wait)?;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => None,
            },
        };
        match event {
            Some(LayerEvent::Partial(tile)) => {
                if batch.push(&encode_partial_packet(tile)) {
                    batch.flush(&mut send, &mut max_wait)?;
                }
            }
            Some(LayerEvent::Finished(r)) => {
                batch.flush(&mut send, &mut max_wait)?;
                send(encode_layer_packet(r))?;
            }
            None => {
                batch.flush(&mut send, &mut max_wait)?;
                return Ok(max_wait);
            }
        }
    }
}

#[test]
fn partial_flushes_while_sender_is_idle() {
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel();
    let (out, received) = mpsc::channel();
    let worker = std::thread::spawn(move || forward_layers(rx, |p| Ok(out.send(p).unwrap())));
    tx.send(laylark_serve::LayerEvent::Partial(
        laylark_serve::PartialTile {
            index: 0,
            attempt: 1,
            step: 4,
            area: laylark_record::Bounds {
                min: [0; 2],
                max: [4; 2],
            },
            blocks_lldb: vec![],
        },
    ))
    .unwrap();
    assert_eq!(
        received
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()[4],
        6
    );
    drop(tx);
    assert!(worker.join().unwrap().unwrap() >= 16);
}

#[test]
fn partial_batch_preserves_packet_boundaries() {
    let mut batch = PartialBatch::default();
    assert!(batch.take().is_none());
    batch.push(&[10, 20]);
    batch.push(&[30]);
    let bytes = batch.take().unwrap();
    assert_eq!(&bytes[..8], &[2, 0, 0, 0, 6, 0, 0, 0]);
    assert_eq!(&bytes[16..], &[2, 0, 0, 0, 10, 20, 1, 0, 0, 0, 30]);
    assert!(batch.take().is_none());
    assert!(batch.push(&vec![0; 256 * 1024]));
}

#[tauri::command]
async fn render_layers_parallel(
    core: State<'_, Core>,
    jobs: Vec<ParallelJobInput>,
    render_token: u64,
    stream_tiles: Option<bool>,
    on_layer: Channel<InvokeResponseBody>,
) -> Result<core_thread::ParallelBatchSummary, String> {
    let mut requests = Vec::with_capacity(jobs.len());
    for job in jobs {
        requests.push(ParallelLayerRequest {
            layer: Layer(job.layer[0], job.layer[1]),
            bitmap: job.bitmap,
            prefer_vectors: job.prefer_vectors,
            whole_scope: job.whole_scope,
            preview_step: job.preview_step,
            focus_box: parse_covered_box(job.focus_box)?,
            covered_box: parse_covered_box(job.covered_box)?,
        });
    }
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let on_layer_done = on_layer.clone();
        let send = move |bytes| {
            on_layer
                .send(InvokeResponseBody::Raw(bytes))
                .map_err(|e| e.to_string())
        };
        let summary = core.render_layer_stream(
            requests,
            render_token,
            stream_tiles.unwrap_or(false),
            move |rx| forward_layers(rx, send),
        )?;
        // Emit an ordered end-of-batch sentinel on the same Channel carrying both the delivered
        // frame count and explicit cancellation flag so the frontend never commits truncated or
        // pre-cancelled batches.
        on_layer_done
            .send(InvokeResponseBody::Raw(encode_done_packet(
                summary.sent,
                summary.cancelled,
            )))
            .map_err(|e| {
                core_thread::CoreError::simple(
                    500,
                    format!("Parallel render channel sentinel failed: {e}"),
                )
            })?;
        Ok::<_, core_thread::CoreError>(summary)
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
    .map_err(|e| e.to_ipc_string())
}

#[tauri::command]
async fn close_target(core: State<'_, Core>) -> Result<(), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.close())
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
        .map_err(|e| e.to_ipc_string())
}

#[tauri::command]
async fn current_target(core: State<'_, Core>) -> Result<Option<OpenSummary>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.current())
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
        .map_err(|e| e.to_ipc_string())
}

#[tauri::command]
async fn core_memory_stats(core: State<'_, Core>) -> Result<core_thread::MemoryStats, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.memory_stats())
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
        .map_err(|e| e.to_ipc_string())
}

/// Unified zero-base64 IPC command for Laylark native core operations.
///
/// - JSON responses (`status`, `load`, `manifest`, `report`, `evidence`, `inventory`, `file`,
///   `save`, `entry`, non-render `control`) return `InvokeResponseBody::Json(s)`.
/// - Binary responses (`record`, `gds`, `replay_interval`, binary LLDB frames from `control`)
///   return `InvokeResponseBody::Raw(bytes)` so WebView receives `ArrayBuffer` directly.
/// - `check` returns `InvokeResponseBody::Raw(utf8_bytes)` so `shells/desktop.js` decodes the
///   exact raw text through `checkReport(text)` without rounding 64-bit u64 depth tokens.
#[tauri::command]
async fn core_call(
    core: State<'_, Core>,
    path: String,
    body: Option<String>,
    render_token: Option<u64>,
) -> Result<tauri::ipc::Response, String> {
    let core = core.inner().clone();
    let raw_text_mode = path.trim_start_matches('/') == "check";
    let body_bytes = body.map(String::into_bytes).unwrap_or_default();
    let reply = tauri::async_runtime::spawn_blocking(move || {
        core.request_with_token(path, body_bytes, render_token)
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
    .map_err(|e| e.to_ipc_string())?;

    Ok(match reply {
        CoreReply::Json(text) if raw_text_mode => {
            tauri::ipc::Response::new(InvokeResponseBody::Raw(text.into_bytes()))
        }
        CoreReply::Json(text) => tauri::ipc::Response::new(InvokeResponseBody::Json(text)),
        CoreReply::Binary(bytes) => tauri::ipc::Response::new(InvokeResponseBody::Raw(bytes)),
    })
}

#[tauri::command]
async fn pick_open_file(window: WebviewWindow) -> Option<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Open Laylark File, GDS Layout, or Eval Config")
        .add_filter(
            "Laylark Designs & GDS",
            &["lyk", "json", "gds", "gdsii", "gds2"],
        )
        .add_filter("Laylark Source (*.lyk)", &["lyk"])
        .add_filter(
            "GDSII Layout (*.gds, *.gdsii, *.gds2)",
            &["gds", "gdsii", "gds2"],
        )
        .add_filter("Eval Config / Envelope (*.json)", &["json"]);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_open_folder(window: WebviewWindow) -> Option<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Open Laylark Workspace Folder");
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_folder())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_mount_folder(window: WebviewWindow, slot: String) -> Option<String> {
    let clean_slot = slot.trim();
    let title = if clean_slot.is_empty() {
        "Select Mount Directory".to_owned()
    } else {
        format!("Select Directory for @{clean_slot}")
    };
    let dialog = window.dialog().file().set_parent(&window).set_title(&title);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_folder())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_netlist_file(
    window: WebviewWindow,
    name: String,
    default_path: Option<String>,
) -> Option<String> {
    let clean_name = name.trim();
    let title = match (clean_name.is_empty(), default_path.as_deref().map(str::trim).filter(|s| !s.is_empty())) {
        (false, Some(def)) => format!("Select Netlist File for {clean_name} ({def})"),
        (false, None) => format!("Select Netlist File for {clean_name}"),
        (true, _) => "Select Netlist File".to_owned(),
    };
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(&title)
        .add_filter(
            "Netlist Files",
            &["sp", "spi", "cir", "scs", "cdl", "net", "ckt", "subckt", "inc", "txt"],
        );
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_open_manifest(window: WebviewWindow) -> Option<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Open Manifest (TOA / Workspace Envelope / Eval Config)")
        .add_filter("TOA / Laylark Manifest (*.json)", &["json"]);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_open_gds_files(window: WebviewWindow) -> Vec<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Add External GDSII Files")
        .add_filter(
            "GDSII Layout (*.gds, *.gdsii, *.gds2)",
            &["gds", "gdsii", "gds2"],
        );
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_files())
        .await
        .ok()
        .flatten();
    picked
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

#[tauri::command]
async fn pick_resource_root_folder(window: WebviewWindow) -> Option<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Add Resource Library Root (PDK / Cell Library)");
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_folder())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_search_path_folder(window: WebviewWindow) -> Option<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Add Search Path Directory (PATH for Netlists & GDS)");
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_folder())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn export_eval_config(
    window: WebviewWindow,
    core: State<'_, Core>,
) -> Result<Option<String>, String> {
    let core_check = core.inner().clone();
    let (_, default_dir) = tauri::async_runtime::spawn_blocking(move || {
        core_check.export_eval_config(None)
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
    .map_err(|e| e.to_ipc_string())?;

    let mut dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Export eval-config.json")
        .set_file_name("eval-config.json")
        .add_filter("Laylark Eval Config (*.json)", &["json"]);
    if default_dir.is_dir() {
        dialog = dialog.set_directory(&default_dir);
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || dialog.blocking_save_file())
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let dest = chosen
        .into_path()
        .map_err(|e| core_thread::CoreError::simple(400, e.to_string()).to_ipc_string())?;
    let dest_parent = dest.parent().map(std::path::Path::to_path_buf);
    let core_export = core.inner().clone();
    let (content, _) = tauri::async_runtime::spawn_blocking(move || {
        core_export.export_eval_config(dest_parent)
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
    .map_err(|e| e.to_ipc_string())?;

    tauri::async_runtime::spawn_blocking(move || {
        let temp = dest.with_file_name(format!(".laylark-cfg-{}.tmp", std::process::id()));
        std::fs::write(&temp, content.as_bytes()).map_err(|e| {
            core_thread::CoreError::simple(500, format!("Failed to write eval-config.json: {e}"))
                .to_ipc_string()
        })?;
        if let Err(e) = std::fs::rename(&temp, &dest) {
            let _ = std::fs::remove_file(&temp);
            return Err(core_thread::CoreError::simple(
                500,
                format!("Failed to save {}: {e}", dest.display()),
            )
            .to_ipc_string());
        }
        Ok(Some(dest.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
}

#[tauri::command]
async fn pick_cache_dir(window: WebviewWindow) -> Option<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Choose Local GDS Index Cache Directory");
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_folder())
        .await
        .ok()??;
    let path = picked.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// Export verified GDSII bytes strictly on explicit user Save As confirmation.
/// Never exports stale, partial, or errored recordings (`docs/design/viewer.md` §12 & §14).
#[tauri::command]
async fn export_gds(
    window: WebviewWindow,
    core: State<'_, Core>,
) -> Result<Option<String>, String> {
    let core = core.inner().clone();
    let payload = tauri::async_runtime::spawn_blocking(move || core.export_gds())
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
        .map_err(|e| e.to_ipc_string())?;

    let mut dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Export GDSII")
        .set_file_name(&payload.suggested_name)
        .add_filter("GDSII Layout (*.gds)", &["gds"]);
    if payload.default_dir.is_dir() {
        dialog = dialog.set_directory(&payload.default_dir);
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || dialog.blocking_save_file())
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let dest = chosen
        .into_path()
        .map_err(|e| core_thread::CoreError::simple(400, e.to_string()).to_ipc_string())?;

    tauri::async_runtime::spawn_blocking(move || {
        let temp = dest.with_file_name(format!(".laylark-gds-{}.tmp", std::process::id()));
        std::fs::write(&temp, &payload.bytes).map_err(|e| {
            core_thread::CoreError::simple(500, format!("Failed to write GDS: {e}")).to_ipc_string()
        })?;
        if let Err(e) = std::fs::rename(&temp, &dest) {
            let _ = std::fs::remove_file(&temp);
            return Err(core_thread::CoreError::simple(
                500,
                format!("Failed to save {}: {e}", dest.display()),
            )
            .to_ipc_string());
        }
        Ok(Some(dest.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ViewportTextFilterInput {
    #[serde(default = "default_true_flag")]
    shapes: bool,
    #[serde(default = "default_true_flag")]
    text: bool,
    #[serde(default = "default_true_flag")]
    pins: bool,
    #[serde(default = "default_full_mode")]
    cells: String,
    #[serde(default = "default_full_mode")]
    external_gds: String,
}

fn default_true_flag() -> bool {
    true
}
fn default_full_mode() -> String {
    "full".into()
}
fn default_text_limit() -> usize {
    2000
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ViewportTextInput {
    root: Option<u32>,
    max_depth: Option<u32>,
    window: [String; 4],
    layers: Vec<[u16; 2]>,
    #[serde(default)]
    object_filter: Option<ViewportTextFilterInput>,
    #[serde(default = "default_text_limit")]
    limit: usize,
    #[serde(default)]
    min_height_dbu: Option<f64>,
    #[serde(default)]
    default_text_height_dbu: Option<f64>,
    #[serde(default)]
    fixed_px_layers: Vec<[u16; 2]>,
    #[serde(default)]
    layer_default_height_dbu: Vec<([u16; 2], f64)>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportTextAttrsOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    mag: Option<f64>,
    angle: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    presentation: Option<u16>,
    reflect: bool,
    abs_mag: bool,
    abs_angle: bool,
}

#[derive(serde::Serialize)]
struct ViewportTextStepOut {
    owner: u32,
    child: u32,
    element: String,
    place_seq: Option<String>,
    flatten_copy: Option<String>,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    col: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    row: Option<u16>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportTextItemOut {
    root: usize,
    node: u32,
    ordinal: String,
    layer: [u16; 2],
    text: String,
    local: [i32; 2],
    world: [f64; 2],
    m: [f64; 6],
    #[serde(skip_serializing_if = "Option::is_none")]
    attrs: Option<ViewportTextAttrsOut>,
    path: Vec<ViewportTextStepOut>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportTextResponse {
    items: Vec<ViewportTextItemOut>,
    truncated: bool,
}

#[tauri::command]
async fn viewport_texts(
    core: State<'_, Core>,
    request: ViewportTextInput,
) -> Result<ViewportTextResponse, String> {
    let parse_i64 = |s: &str| {
        s.parse::<i64>()
            .map_err(|_| core_thread::CoreError::simple(400, "Invalid window").to_ipc_string())
    };
    let window = Bounds {
        min: [parse_i64(&request.window[0])?, parse_i64(&request.window[1])?],
        max: [parse_i64(&request.window[2])?, parse_i64(&request.window[3])?],
    };
    let parse_disp = |s: &str| match s {
        "full" => Ok(laylark_serve::CellDisplay::Full),
        "frame" => Ok(laylark_serve::CellDisplay::Frame),
        "hide" => Ok(laylark_serve::CellDisplay::Hide),
        _ => Err(core_thread::CoreError::simple(400, "Invalid cell display mode").to_ipc_string()),
    };
    let object_filter = match request.object_filter {
        Some(f) => laylark_serve::ObjectFilter {
            shapes: f.shapes,
            text: f.text,
            pins: f.pins,
            cells: parse_disp(&f.cells)?,
            external_gds: parse_disp(&f.external_gds)?,
        },
        None => laylark_serve::ObjectFilter::default(),
    };
    let req = laylark_serve::ViewportTextRequest {
        root: request.root,
        max_depth: request.max_depth,
        window,
        layers: request
            .layers
            .into_iter()
            .map(|[l, d]| Layer(l, d))
            .collect(),
        object_filter,
        limit: request.limit,
        min_height_dbu: request
            .min_height_dbu
            .filter(|v| v.is_finite() && *v > 0.0),
        default_text_height_dbu: request
            .default_text_height_dbu
            .filter(|v| v.is_finite() && *v > 0.0),
        fixed_px_layers: request
            .fixed_px_layers
            .into_iter()
            .map(|[l, d]| Layer(l, d))
            .collect(),
        layer_default_height_dbu: request
            .layer_default_height_dbu
            .into_iter()
            .filter(|(_, h)| h.is_finite() && *h > 0.0)
            .map(|([l, d], h)| (Layer(l, d), h))
            .collect(),
    };
    let core = core.inner().clone();
    let reply = tauri::async_runtime::spawn_blocking(move || core.query_viewport_texts(req))
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
        .map_err(|e| e.to_ipc_string())?;
    let items = reply
        .items
        .into_iter()
        .map(|it| ViewportTextItemOut {
            root: it.root,
            node: it.node,
            ordinal: it.ordinal.to_string(),
            layer: [it.layer.0, it.layer.1],
            text: it.text,
            local: it.local,
            world: it.world,
            m: it.matrix,
            attrs: it.attrs.map(|a| ViewportTextAttrsOut {
                mag: a.mag,
                angle: a.angle.unwrap_or(0.0),
                presentation: a.presentation,
                reflect: a.reflect,
                abs_mag: a.abs_mag,
                abs_angle: a.abs_angle,
            }),
            path: it
                .path
                .into_iter()
                .map(|st| ViewportTextStepOut {
                    owner: st.owner,
                    child: st.child,
                    element: st.element.to_string(),
                    place_seq: st.place_seq.map(|v| v.to_string()),
                    flatten_copy: st.flatten_copy.map(|v| v.to_string()),
                    kind: if st.col.is_some() { "AREF" } else { "SREF" },
                    col: st.col,
                    row: st.row,
                })
                .collect(),
        })
        .collect();
    Ok(ViewportTextResponse {
        items,
        truncated: reply.truncated,
    })
}

#[tauri::command]
async fn save_style_file(
    window: WebviewWindow,
    suggested_name: String,
    content: String,
) -> Result<Option<String>, String> {
    let name = if suggested_name.trim().is_empty() {
        "laylark-styles.json".to_string()
    } else {
        suggested_name
    };
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Export Layer Styles")
        .set_file_name(&name)
        .add_filter("Laylark Layer Styles (*.json)", &["json"]);
    let chosen = tauri::async_runtime::spawn_blocking(move || dialog.blocking_save_file())
        .await
        .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let dest = chosen
        .into_path()
        .map_err(|e| core_thread::CoreError::simple(400, e.to_string()).to_ipc_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        let temp = dest.with_file_name(format!(".laylark-styles-{}.tmp", std::process::id()));
        std::fs::write(&temp, content.as_bytes()).map_err(|e| {
            core_thread::CoreError::simple(500, format!("Failed to write styles: {e}"))
                .to_ipc_string()
        })?;
        if let Err(e) = std::fs::rename(&temp, &dest) {
            let _ = std::fs::remove_file(&temp);
            return Err(core_thread::CoreError::simple(
                500,
                format!("Failed to save {}: {e}", dest.display()),
            )
            .to_ipc_string());
        }
        Ok(Some(dest.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| core_thread::CoreError::simple(500, e.to_string()).to_ipc_string())?
}

fn context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

fn main() {
    if let Some(code) = panel::dispatch() {
        std::process::exit(code);
    }
    if let Some(code) = agent_bridge::dispatch() {
        std::process::exit(code);
    }
    let cli = parse_args(std::env::args_os().skip(1));
    if let Some(kind) = cli.info {
        if kind == "version" {
            println!("laylark-viewer {} (Laylark 0.2)", env!("CARGO_PKG_VERSION"));
        } else {
            print!("{HELP}");
        }
        let _ = std::io::Write::flush(&mut std::io::stdout());
        return;
    }

    let startup = startup::Startup::new();
    let mut context = context();

    #[cfg(windows)]
    context.set_default_window_icon(Some(tauri::include_image!("icons/32x32.png")));

    if let Some(port) = cli.devtools_port {
        for window in &mut context.config_mut().app.windows {
            window.additional_browser_args =
                Some(format!("{WEBVIEW_ARGS} {DEVTOOLS_SWITCH}{port}"));
        }
    }

    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.manage(macos::OpenedFiles::default());
    builder
        .plugin(tauri_plugin_dialog::init())
        // Opens repository release pages for Help > Check for Updates and Windows Default Apps;
        // capabilities/default.json limits webview open_url calls strictly to layout-lark/laylark/*.
        .plugin(tauri_plugin_opener::init())
        .manage(Unsaved::default())
        .manage(settings::Settings::default())
        .manage(menu::MenuState::default())
        .manage(Core::new())
        .manage(rgba::Streams::default())
        .manage(agent_bridge::AgentBridge::default())
        .manage(startup)
        .setup(|app| {
            let settings_state = app.state::<settings::Settings>();
            let perf = settings_state.performance(app.handle());
            let library = settings_state.resource_library(app.handle());
            let core = app.state::<Core>();
            core.set_default_cache_dir(settings::default_cache_dir(app.handle()).ok());
            core.set_performance(perf);
            core.set_resource_library(library);
            let handle = app.handle().clone();
            core.set_progress_sink(Arc::new(move |progress| {
                let _ = handle.emit_to("main", "open-progress", progress);
            }));
            Ok(())
        })
        .menu(menu::initial_menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "exit" => request_exit(app),
            id if id.starts_with("recent:") => {
                if let Some(idx) = id
                    .strip_prefix("recent:")
                    .and_then(|n| n.parse::<usize>().ok())
                    && let Some(entry) = menu::recent_path_by_index(app, idx)
                {
                    let _ = app.emit_to("main", "open-recent", entry);
                }
            }
            id if id.starts_with("entry:") => {
                if let Some(idx) = id
                    .strip_prefix("entry:")
                    .and_then(|n| n.parse::<usize>().ok())
                    && let Some(name) = menu::entry_name_by_index(app, idx)
                {
                    let _ = app.emit_to("main", "switch-entry", name);
                }
            }
            id => {
                let _ = app.emit_to("main", "menu", id);
            }
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                if window.state::<Unsaved>().is_dirty() {
                    api.prevent_close();
                    let _ = window.emit("close-requested", ());
                } else {
                    window.state::<agent_bridge::AgentBridge>().stop();
                }
            }
            WindowEvent::Destroyed => {
                window.state::<agent_bridge::AgentBridge>().stop();
                window.state::<Core>().cleanup_clipboard_temp();
            }
            WindowEvent::DragDrop(drop_event) => match drop_event {
                DragDropEvent::Enter { .. } | DragDropEvent::Over { .. } => {
                    let _ = window.emit("desktop-drop-hover", true);
                }
                DragDropEvent::Leave => {
                    let _ = window.emit("desktop-drop-hover", false);
                }
                DragDropEvent::Drop { paths, .. } => {
                    let _ = window.emit("desktop-drop-hover", false);
                    let list: Vec<String> = paths
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    let _ = window.emit("desktop-drop", list);
                }
                _ => {}
            },
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            initial_target,
            open_events_ready,
            open_default_apps,
            desktop_info,
            finish_startup,
            set_title,
            set_dirty,
            quit,
            open_target,
            open_clipboard,
            close_target,
            current_target,
            cancel_open,
            cancel_pending_envelope,
            cancel_render,
            rgba::render_rgba,
            rgba::ack_rgba,
            render_layers_parallel,
            core_call,
            core_memory_stats,
            pick_open_file,
            pick_open_gds_files,
            pick_open_folder,
            pick_mount_folder,
            pick_netlist_file,
            pick_resource_root_folder,
            pick_search_path_folder,
            pick_open_manifest,
            pick_cache_dir,
            export_gds,
            export_eval_config,
            viewport_texts,
            save_style_file,
            settings::load_settings,
            settings::save_setting,
            settings::clear_recent_files,
            settings::list_opened_gds,
            settings::add_opened_gds,
            settings::remove_opened_gds,
            settings::get_performance_settings,
            settings::save_performance_settings,
            settings::get_resource_library,
            settings::save_resource_library,
            settings::add_resource_root,
            settings::remove_resource_root,
            settings::add_search_path,
            settings::remove_search_path,
            settings::gds_cache_stats,
            settings::gds_cache_clear,
            menu::sync_menu,
            menu::set_menu_enabled,
            agent_bridge::agent_bridge_status,
            agent_bridge::agent_bridge_start,
            agent_bridge::agent_bridge_stop,
            agent_bridge::agent_bridge_rotate_key,
            agent_bridge::agent_bridge_reply,
        ])
        .build(context)
        .expect("the Laylark Viewer window could not be started")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = event {
                macos::opened(app, urls);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn conf() -> Value {
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json is JSON")
    }

    #[test]
    fn cli_parsing_extracts_target_entry_and_devtools_port() {
        let args = |a: &[&str]| a.iter().map(OsString::from).collect::<Vec<_>>();
        let p = parse_args(args(&[
            "--remote-debugging-port=9222",
            "--entry",
            "sky",
            "site/src/cases/eval-config.json",
        ]));
        assert_eq!(p.devtools_port, Some(9222));
        assert_eq!(p.entry_name.as_deref(), Some("sky"));
        assert_eq!(
            p.target.as_deref(),
            Some(std::ffi::OsStr::new("site/src/cases/eval-config.json"))
        );

        let p2 = parse_args(args(&[
            "main.lyk",
            "--entry=gf",
            "--remote-debugging-port=9333",
        ]));
        assert_eq!(p2.devtools_port, Some(9333));
        assert_eq!(p2.entry_name.as_deref(), Some("gf"));
        assert_eq!(p2.target.as_deref(), Some(std::ffi::OsStr::new("main.lyk")));

        assert_eq!(parse_args(args(&["--version"])).info, Some("version"));
        assert_eq!(parse_args(args(&["-h"])).info, Some("help"));
        assert_eq!(parse_args(args(&[])).target, None);
        let minimal = parse_args(args(&["--minimal", "layout.lyk", "--entry", "main"]));
        assert!(minimal.minimal);
        assert_eq!(minimal.target, Some("layout.lyk".into()));
        assert_eq!(minimal.entry_name.as_deref(), Some("main"));

        // Double-click CLI targets with spaces, non-ASCII characters, and mixed-case extensions.
        for path in [
            r"C:\My Designs\模拟版图\top_cell.lyk",
            r"D:\tape out\chip v2.gds",
            r"D:\tape out\宏单元 01.GDSII",
        ] {
            let parsed = parse_args(args(&[path]));
            assert_eq!(parsed.target.as_deref(), Some(std::ffi::OsStr::new(path)));
        }

        // macOS LaunchServices / AppKit system flags must be ignored so they never mask targets.
        let psn_only = parse_args(args(&["-psn_0_123456"]));
        assert_eq!(psn_only.target, None);
        let mac_flags = parse_args(args(&[
            "-psn_0_98765",
            "-NSDocumentRevisionsDebugMode",
            "YES",
            "chip.lyk",
        ]));
        assert_eq!(mac_flags.target.as_deref(), Some(std::ffi::OsStr::new("chip.lyk")));
        let mac_flags_no_target = parse_args(args(&["-NSDocumentRevisionsDebugMode", "YES"]));
        assert_eq!(mac_flags_no_target.target, None);
        let after_ddash = parse_args(args(&["--", "-leading-dash.lyk"]));
        assert_eq!(
            after_ddash.target.as_deref(),
            Some(std::ffi::OsStr::new("-leading-dash.lyk"))
        );
    }

    #[test]
    fn resolve_cli_path_decodes_file_uris_and_falls_back_to_paths() {
        #[cfg(windows)]
        {
            let decoded = resolve_cli_path(OsString::from(
                "file:///C:/My%20Designs/top%20cell.lyk",
            ))
            .expect("decode Windows file URI");
            assert_eq!(decoded, PathBuf::from(r"C:\My Designs\top cell.lyk"));
            let upper_scheme = resolve_cli_path(OsString::from(
                "FILE:///D:/tape%20out/macro%2001.gdsii",
            ))
            .expect("decode uppercase FILE URI");
            assert_eq!(upper_scheme, PathBuf::from(r"D:\tape out\macro 01.gdsii"));
        }
        #[cfg(not(windows))]
        {
            let decoded = resolve_cli_path(OsString::from(
                "file:///tmp/my%20designs/top%20cell.lyk",
            ))
            .expect("decode POSIX file URI");
            assert_eq!(decoded, PathBuf::from("/tmp/my designs/top cell.lyk"));
        }
        let plain = resolve_cli_path(OsString::from("relative/layout.lyk")).expect("relative path");
        assert!(plain.is_absolute());
        assert!(plain.ends_with(PathBuf::from("relative").join("layout.lyk")));
    }

    #[test]
    fn update_check_and_file_associations_enforce_strict_whitelists_and_extensions() {
        let c = conf();
        assert_eq!(c["version"], env!("CARGO_PKG_VERSION"));
        let csp = c["app"]["security"]["csp"].as_str().expect("CSP string");

        assert!(csp.contains("default-src 'self'"), "{csp}");
        assert!(csp.contains("script-src 'self'"), "{csp}");
        assert!(csp.contains("object-src 'none'"), "{csp}");
        assert!(csp.contains("base-uri 'none'"), "{csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");

        let connect = csp
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("connect-src "))
            .expect("connect-src directive");
        let tokens: Vec<&str> = connect.split_whitespace().skip(1).collect();
        assert!(
            tokens.contains(&"https://api.github.com"),
            "CSP connect-src must permit GitHub Releases API for manual update checks: {csp}"
        );
        for token in &tokens {
            assert!(
                matches!(
                    *token,
                    "'self'"
                        | "ipc:"
                        | "http://ipc.localhost"
                        | "https://ipc.localhost"
                        | "https://api.github.com"
                ),
                "Unexpected connect-src token in desktop CSP: {token}"
            );
        }

        let cap: Value = serde_json::from_str(include_str!("../capabilities/default.json"))
            .expect("capabilities/default.json");
        let perms = cap["permissions"].as_array().expect("permissions array");
        assert!(
            !perms.iter().any(|p| p
                .as_str()
                .or_else(|| p["identifier"].as_str())
                .is_some_and(|id| id.starts_with("http:"))),
            "Desktop capability must not grant generic http plugin permissions"
        );
        let opener: Vec<&Value> = perms
            .iter()
            .filter(|p| {
                p.as_str()
                    .or_else(|| p["identifier"].as_str())
                    .is_some_and(|id| id.starts_with("opener:"))
            })
            .collect();
        let scope = "https://github.com/layout-lark/laylark/*";
        let pa_scope = "https://plain-analog.github.io/*";
        let expected_opener = serde_json::json!({
            "identifier": "opener:allow-open-url",
            "allow": [
                { "url": scope },
                { "url": pa_scope }
            ]
        });
        assert_eq!(opener, vec![&expected_opener]);

        // Frontend update checker and ecosystem badge URLs must strictly match the allowlist.
        let updates_js = include_str!("../../ui/render/updates.js");
        assert!(
            updates_js.contains("https://api.github.com/repos/layout-lark/laylark/releases?"),
            "updates.js must query layout-lark/laylark GitHub Releases API"
        );
        assert!(
            updates_js.contains(&format!("{}releases", scope.trim_end_matches('*'))),
            "updates.js must point to layout-lark/laylark/releases"
        );
        let badges_js = include_str!("../../ui/render/ecosystem-badges.js");
        assert!(
            badges_js.contains("https://plain-analog.github.io/")
                && badges_js.contains("https://plain-analog.github.io/zh/")
                && badges_js.contains("data:image/svg+xml;charset=utf-8,"),
            "ecosystem-badges.js must package offline data-URI badges and point strictly to plain-analog.github.io"
        );
        assert!(
            !badges_js.contains("https://plain-analog.github.io/badges/"),
            "ecosystem-badges.js must not fetch badges over the network at runtime"
        );

        // Windows NSIS hooks: register .lyk/.gds/.gdsii via OpenWithProgids + Capabilities,
        // and never overwrite Windows UserChoice.
        assert_eq!(c["bundle"]["windows"]["nsis"]["installerHooks"], "nsis-hooks.nsh");
        assert_eq!(c["bundle"]["windows"]["wix"]["language"], "en-US");
        assert!(
            c["bundle"]["windows"]["wix"]["upgradeCode"]
                .as_str()
                .is_some_and(|s| s.len() == 36 && s.contains('-')),
            "WiX upgradeCode must be a stable GUID"
        );
        let nsis = include_str!("../nsis-hooks.nsh");
        assert!(nsis.contains("LaylarkViewer.Layout"));
        assert!(nsis.contains("UPDATEFILEASSOC"));
        assert!(nsis.contains("NSIS_HOOK_POSTINSTALL"));
        assert!(nsis.contains("NSIS_HOOK_POSTUNINSTALL"));
        assert!(
            !nsis.lines().any(|line| {
                let trimmed = line.trim_start();
                !trimmed.starts_with(';') && trimmed.contains("UserChoice")
            }),
            "nsis-hooks.nsh must never write or touch Windows UserChoice"
        );
        for ext in ["lyk", "gds", "gdsii"] {
            assert!(
                nsis.contains(&format!("LAYLARK_REGISTER_EXTENSION \"{ext}\"")),
                "nsis-hooks.nsh missing register for .{ext}"
            );
            assert!(
                nsis.contains(&format!("LAYLARK_UNREGISTER_EXTENSION \"{ext}\"")),
                "nsis-hooks.nsh missing unregister for .{ext}"
            );
        }

        // Windows WiX fragment & platform override config
        let win_conf: Value = serde_json::from_str(include_str!("../tauri.windows.conf.json"))
            .expect("tauri.windows.conf.json");
        assert_eq!(
            win_conf["bundle"]["windows"]["wix"]["fragmentPaths"],
            serde_json::json!(["file-associations.wxs"])
        );
        assert_eq!(
            win_conf["bundle"]["windows"]["wix"]["componentRefs"],
            serde_json::json!(["LaylarkDefaultApps"])
        );
        let wxs = include_str!("../file-associations.wxs");
        assert!(wxs.contains("Id=\"LaylarkDefaultApps\""));
        assert!(wxs.contains("[INSTALLDIR]laylark-viewer.exe"));
        assert!(!wxs.contains("UserChoice"));
        for ext in [".lyk", ".gds", ".gdsii"] {
            assert!(wxs.contains(&format!("Software\\Classes\\{ext}\\OpenWithProgids")));
            assert!(wxs.contains(&format!("Name=\"{ext}\" Value=\"LaylarkViewer.Layout\"")));
        }

        // macOS & Linux platform configs declare .lyk / .gds / .gdsii associations
        let expected_exts = serde_json::json!(["lyk", "gds", "gdsii"]);
        let mac_conf: Value = serde_json::from_str(include_str!("../tauri.macos.conf.json"))
            .expect("tauri.macos.conf.json");
        assert_eq!(mac_conf["bundle"]["targets"], serde_json::json!(["app", "dmg"]));
        assert_eq!(mac_conf["bundle"]["category"], "DeveloperTool");
        assert_eq!(mac_conf["bundle"]["fileAssociations"][0]["ext"], expected_exts);
        assert_eq!(mac_conf["bundle"]["fileAssociations"][0]["role"], "Editor");

        let linux_conf: Value = serde_json::from_str(include_str!("../tauri.linux.conf.json"))
            .expect("tauri.linux.conf.json");
        assert_eq!(linux_conf["bundle"]["targets"], serde_json::json!(["appimage", "deb"]));
        assert_eq!(linux_conf["bundle"]["category"], "DeveloperTool");
        let linux_assocs = linux_conf["bundle"]["fileAssociations"]
            .as_array()
            .expect("Linux fileAssociations array");
        assert_eq!(linux_assocs.len(), 2);
        for assoc in linux_assocs {
            assert!(
                assoc["mimeType"]
                    .as_str()
                    .is_some_and(|m| !m.trim().is_empty()),
                "Every Linux fileAssociation must declare a non-empty mimeType: {assoc}"
            );
        }
        assert_eq!(linux_assocs[0]["ext"], serde_json::json!(["lyk"]));
        assert_eq!(linux_assocs[0]["mimeType"], "text/x-laylark");
        assert_eq!(linux_assocs[1]["ext"], serde_json::json!(["gds", "gdsii"]));
        assert_eq!(linux_assocs[1]["mimeType"], "application/x-gdsii");

        // On macOS, initial_target must check macos::initial before falling back to CLI target.
        let main_src = include_str!("main.rs");
        let init_fn = &main_src[main_src
            .find("fn initial_target(")
            .expect("initial_target fn")..];
        let mac_pos = init_fn.find("macos::initial(&app)").expect("macos::initial call");
        let cli_pos = init_fn.find("cli.target?").expect("cli.target fallback");
        assert!(
            mac_pos < cli_pos,
            "initial_target must prefer macos::initial(&app) over CLI args on macOS"
        );
    }
}
