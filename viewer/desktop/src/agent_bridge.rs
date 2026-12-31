//! Opt-in localhost Agent bridge for Laylark Viewer Desktop and `--agent-exec` CLI.
//!
//! Default-off at startup (zero listening ports, zero background threads). When explicitly
//! enabled by the user, binds an ephemeral loopback port on `127.0.0.1:0` (avoiding browser-
//! blocked ports) protected by a high-entropy random key checked in constant time.

use std::collections::{BTreeMap, HashMap};
use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, State};

use crate::panel;

const MAX_CONNECTIONS: usize = 16;
const MAX_HEAD_BYTES: u64 = 16 * 1024;
const MAX_EXEC_BODY: u64 = 1 << 20;
const MAX_CLI_RESPONSE: u64 = 64 << 20;
const DEFAULT_EXEC_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 120;
const MIN_EXEC_TIMEOUT_MS: u64 = 100;
const MAX_EXEC_TIMEOUT_MS: u64 = MAX_TIMEOUT_SECS * 1000;

type Dispatcher = Arc<dyn Fn(BridgeExecEvent) -> Result<(), String> + Send + Sync>;
type StopNotifier = Arc<dyn Fn(u64) + Send + Sync>;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatus {
    pub running: bool,
    pub epoch: u64,
    pub port: Option<u16>,
    pub url: Option<String>,
    pub key: Option<String>,
}

impl BridgeStatus {
    pub fn stopped_with_epoch(epoch: u64) -> Self {
        Self {
            running: false,
            epoch,
            port: None,
            url: None,
            key: None,
        }
    }

    pub fn stopped() -> Self {
        Self::stopped_with_epoch(0)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeExecEvent {
    pub req_id: String,
    pub epoch: u64,
    pub timeout_ms: u64,
    pub command: String,
    pub args: Value,
}

struct PendingReply {
    reply: Mutex<Option<Value>>,
    ready: Condvar,
}

impl PendingReply {
    fn new() -> Self {
        Self {
            reply: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn resolve(&self, value: Value) {
        let mut guard = self.reply.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(value);
            self.ready.notify_all();
        }
    }

    fn wait(&self, timeout: Duration) -> Option<Value> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.reply.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(val) = guard.take() {
                return Some(val);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, res) = self
                .ready
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
            if let Some(val) = guard.take() {
                return Some(val);
            }
            if res.timed_out() {
                return None;
            }
        }
    }
}

struct BridgeRuntime {
    epoch: u64,
    port: u16,
    key: Mutex<String>,
    stop: AtomicBool,
    seq: AtomicU64,
    pending: Mutex<HashMap<String, Arc<PendingReply>>>,
    dispatcher: Dispatcher,
    on_stop: Option<StopNotifier>,
}

impl BridgeRuntime {
    fn current_key(&self) -> String {
        self.key.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn status(&self) -> BridgeStatus {
        let key = self.current_key();
        BridgeStatus {
            running: true,
            epoch: self.epoch,
            port: Some(self.port),
            url: Some(format!("http://127.0.0.1:{}", self.port)),
            key: Some(key),
        }
    }

    fn next_req_id(&self) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let suffix = random_hex(6).unwrap_or_else(|_| "000000000000".into());
        format!("ag-{n}-{suffix}")
    }

    fn wake_all_stopped(&self) {
        let waiters: Vec<Arc<PendingReply>> = {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, v)| v).collect()
        };
        let stopped = json!({
            "ok": false,
            "code": "bridge_stopped",
            "error": "Agent bridge stopped"
        });
        for waiter in waiters {
            waiter.resolve(stopped.clone());
        }
    }
}

struct RunningBridge {
    runtime: Arc<BridgeRuntime>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub struct AgentBridge {
    epoch: AtomicU64,
    inner: Mutex<Option<RunningBridge>>,
}

impl Drop for AgentBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let raw = laylark_serve::secret().map_err(|e| e.to_string())?;
    let take = bytes.min(raw.len());
    Ok(raw[..take].iter().map(|b| format!("{b:02x}")).collect())
}

impl AgentBridge {
    pub fn status(&self) -> BridgeStatus {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(running) => running.runtime.status(),
            None => BridgeStatus::stopped_with_epoch(self.epoch.load(Ordering::Acquire)),
        }
    }

    pub fn start_with_dispatcher(&self, dispatcher: Dispatcher) -> Result<BridgeStatus, String> {
        self.start_with_callbacks(dispatcher, None)
    }

    pub fn start_with_callbacks(
        &self,
        dispatcher: Dispatcher,
        on_stop: Option<StopNotifier>,
    ) -> Result<BridgeStatus, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(running) = guard.as_ref() {
            return Ok(running.runtime.status());
        }
        let listener = panel::server::bind(0).map_err(|e| e.to_string())?;
        let port = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| e.to_string())?;
        let key = random_hex(16)?;
        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let runtime = Arc::new(BridgeRuntime {
            epoch,
            port,
            key: Mutex::new(key),
            stop: AtomicBool::new(false),
            seq: AtomicU64::new(0),
            pending: Mutex::new(HashMap::new()),
            dispatcher,
            on_stop,
        });
        let status = runtime.status();
        let bg = Arc::clone(&runtime);
        let thread = thread::Builder::new()
            .name("laylark-agent-bridge".into())
            .spawn(move || accept_loop(listener, bg))
            .map_err(|e| e.to_string())?;
        *guard = Some(RunningBridge {
            runtime,
            thread: Some(thread),
        });
        Ok(status)
    }

    pub fn stop(&self) -> BridgeStatus {
        let running = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        let next_epoch = if let Some(mut running) = running {
            let next_epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
            running.runtime.stop.store(true, Ordering::Release);
            {
                let mut key = running
                    .runtime
                    .key
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                key.clear();
            }
            running.runtime.wake_all_stopped();
            if let Some(on_stop) = &running.runtime.on_stop {
                on_stop(next_epoch);
            }
            if let Some(handle) = running.thread.take() {
                let _ = handle.join();
            }
            next_epoch
        } else {
            self.epoch.load(Ordering::Acquire)
        };
        BridgeStatus::stopped_with_epoch(next_epoch)
    }

    pub fn rotate_key(&self) -> Result<BridgeStatus, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(running) = guard.as_ref() else {
            return Err("Agent bridge is not running".into());
        };
        let next_key = random_hex(16)?;
        {
            let mut key = running
                .runtime
                .key
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *key = next_key;
        }
        Ok(running.runtime.status())
    }

    pub fn reply(&self, req_id: &str, result: Value) -> bool {
        let waiter = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(running) = guard.as_ref() else {
                return false;
            };
            let mut pending = running
                .runtime
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.remove(req_id)
        };
        if let Some(waiter) = waiter {
            waiter.resolve(result);
            true
        } else {
            false
        }
    }
}

fn accept_loop(listener: TcpListener, runtime: Arc<BridgeRuntime>) {
    while !runtime.stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if Arc::strong_count(&runtime) > MAX_CONNECTIONS + 2 {
                    drop(stream);
                    continue;
                }
                let rt = Arc::clone(&runtime);
                let _ = thread::Builder::new()
                    .name("laylark-agent-req".into())
                    .spawn(move || {
                        let _ = handle_connection(stream, rt);
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                if runtime.stop.load(Ordering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

type Headers = BTreeMap<String, String>;

fn send_json(stream: &mut TcpStream, status: u16, reason: &str, body: &Value) -> io::Result<()> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\n\r\n",
        payload.len()
    );
    let mut resp = Vec::with_capacity(header.len() + payload.len());
    resp.extend_from_slice(header.as_bytes());
    resp.extend_from_slice(&payload);
    stream.write_all(&resp)?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

fn verify_auth(headers: &Headers, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    if let Some(auth) = headers.get("authorization") {
        let mut parts = auth.splitn(2, char::is_whitespace);
        if let (Some(scheme), Some(rest)) = (parts.next(), parts.next())
            && scheme.eq_ignore_ascii_case("bearer")
        {
            let token = rest.trim();
            return !token.is_empty() && panel::crypto::equal(token, key);
        }
        return false;
    }
    if let (Some(nonce), Some(sig)) = (
        headers.get("x-laylark-agent-nonce"),
        headers.get("x-laylark-agent-key"),
    ) {
        if !panel::crypto::token(nonce) {
            return false;
        }
        let expected = panel::crypto::hmac(key.as_bytes(), format!("request:{nonce}").as_bytes());
        return panel::crypto::equal(sig, &expected);
    }
    false
}

fn origin_allowed(headers: &Headers, port: u16) -> bool {
    if let Some(site) = headers.get("sec-fetch-site")
        && !matches!(site.as_str(), "same-origin" | "none")
    {
        return false;
    }
    if let Some(origin) = headers.get("origin") {
        let expected = format!("http://127.0.0.1:{port}");
        return origin.eq_ignore_ascii_case(&expected);
    }
    true
}

enum ParsedRequest {
    Closed,
    Reply(u16, &'static str, Value),
    Exec(Vec<u8>),
}

fn read_request(stream: &mut TcpStream, runtime: &BridgeRuntime) -> io::Result<ParsedRequest> {
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    {
        let mut bounded = (&mut reader).take(MAX_HEAD_BYTES);
        loop {
            if bounded.read_until(b'\n', &mut head)? == 0 {
                return Ok(ParsedRequest::Closed);
            }
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
            if head.len() as u64 >= MAX_HEAD_BYTES {
                return Ok(ParsedRequest::Reply(
                    431,
                    "Request Header Fields Too Large",
                    json!({"ok": false, "code": "headers_too_large", "error": "Request headers too large"}),
                ));
            }
        }
    }

    let Ok(head_str) = std::str::from_utf8(&head) else {
        return Ok(ParsedRequest::Reply(
            400,
            "Bad Request",
            json!({"ok": false, "code": "bad_request", "error": "Invalid UTF-8 headers"}),
        ));
    };
    let mut lines = head_str.lines();
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default();
    let raw_target = first.next().unwrap_or_default();
    let path = raw_target.split('?').next().unwrap_or_default();

    let mut headers = Headers::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let Some((k, v)) = line.split_once(':') else {
            return Ok(ParsedRequest::Reply(
                400,
                "Bad Request",
                json!({"ok": false, "code": "bad_request", "error": "Malformed header"}),
            ));
        };
        if headers
            .insert(k.trim().to_ascii_lowercase(), v.trim().to_string())
            .is_some()
        {
            return Ok(ParsedRequest::Reply(
                400,
                "Bad Request",
                json!({"ok": false, "code": "bad_request", "error": "Duplicate header"}),
            ));
        }
    }

    let host = headers.get("host").map_or("", String::as_str);
    if method == "OPTIONS"
        || !panel::server::valid_host(host)
        || headers.contains_key("transfer-encoding")
        || !origin_allowed(&headers, runtime.port)
    {
        return Ok(ParsedRequest::Reply(
            403,
            "Forbidden",
            json!({"ok": false, "code": "forbidden", "error": "Request rejected by local origin guard"}),
        ));
    }

    if !matches!(
        (method, path),
        ("GET", "/agent/health") | ("POST", "/agent/exec")
    ) {
        return Ok(ParsedRequest::Reply(
            404,
            "Not Found",
            json!({"ok": false, "code": "not_found", "error": "Endpoint not found"}),
        ));
    }

    let active_key = runtime.current_key();
    if !verify_auth(&headers, &active_key) {
        return Ok(ParsedRequest::Reply(
            401,
            "Unauthorized",
            json!({"ok": false, "code": "unauthorized", "error": "Invalid or missing agent bridge key"}),
        ));
    }

    if method == "GET" && path == "/agent/health" {
        return Ok(ParsedRequest::Reply(
            200,
            "OK",
            json!({
                "ok": true,
                "shell": "desktop",
                "version": env!("CARGO_PKG_VERSION"),
                "port": runtime.port
            }),
        ));
    }

    let content_length = headers
        .get("content-length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(u64::MAX);
    if content_length > MAX_EXEC_BODY {
        return Ok(ParsedRequest::Reply(
            413,
            "Payload Too Large",
            json!({"ok": false, "code": "payload_too_large", "error": "Request body exceeds limit"}),
        ));
    }
    let mut body = vec![0u8; content_length as usize];
    if reader.read_exact(&mut body).is_err() {
        return Ok(ParsedRequest::Reply(
            400,
            "Bad Request",
            json!({"ok": false, "code": "bad_request", "error": "Incomplete request body"}),
        ));
    }
    Ok(ParsedRequest::Exec(body))
}

fn handle_connection(mut stream: TcpStream, runtime: Arc<BridgeRuntime>) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let body = match read_request(&mut stream, &runtime)? {
        ParsedRequest::Closed => return Ok(()),
        ParsedRequest::Reply(status, reason, payload) => {
            return send_json(&mut stream, status, reason, &payload);
        }
        ParsedRequest::Exec(body) => body,
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return send_json(
            &mut stream,
            400,
            "Bad Request",
            &json!({"ok": false, "code": "bad_request", "error": "Expected JSON object body"}),
        );
    };
    let Some(command) = payload
        .get("command")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return send_json(
            &mut stream,
            400,
            "Bad Request",
            &json!({"ok": false, "code": "bad_request", "error": "Missing command"}),
        );
    };
    let args = payload.get("args").cloned().unwrap_or_else(|| json!({}));
    let timeout_ms = payload
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_EXEC_TIMEOUT_SECS * 1000)
        .clamp(MIN_EXEC_TIMEOUT_MS, MAX_EXEC_TIMEOUT_MS);
    let timeout = Duration::from_millis(timeout_ms);

    let req_id = runtime.next_req_id();
    let waiter = Arc::new(PendingReply::new());
    {
        let mut pending = runtime.pending.lock().unwrap_or_else(|e| e.into_inner());
        if runtime.stop.load(Ordering::Acquire) {
            return send_json(
                &mut stream,
                503,
                "Service Unavailable",
                &json!({"ok": false, "code": "bridge_stopped", "error": "Agent bridge stopped"}),
            );
        }
        pending.insert(req_id.clone(), Arc::clone(&waiter));
    }

    let event = BridgeExecEvent {
        req_id: req_id.clone(),
        epoch: runtime.epoch,
        timeout_ms,
        command: command.to_string(),
        args,
    };
    if let Err(err) = (runtime.dispatcher)(event) {
        runtime
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&req_id);
        return send_json(
            &mut stream,
            503,
            "Service Unavailable",
            &json!({"ok": false, "code": "dispatch_failed", "error": err}),
        );
    }

    let _ = stream.set_write_timeout(Some(timeout + Duration::from_secs(5)));
    match waiter.wait(timeout) {
        Some(reply) => {
            let status = if reply["code"] == "bridge_stopped" {
                (503, "Service Unavailable")
            } else {
                (200, "OK")
            };
            send_json(&mut stream, status.0, status.1, &reply)
        }
        None => {
            runtime
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            send_json(
                &mut stream,
                504,
                "Gateway Timeout",
                &json!({
                    "ok": false,
                    "code": "timeout",
                    "error": format!("Timed out waiting for desktop viewer reply after {}ms", timeout_ms)
                }),
            )
        }
    }
}

#[tauri::command]
pub fn agent_bridge_status(bridge: State<'_, AgentBridge>) -> BridgeStatus {
    bridge.status()
}

#[tauri::command]
pub fn agent_bridge_start(
    app: AppHandle,
    bridge: State<'_, AgentBridge>,
) -> Result<BridgeStatus, String> {
    let exec_app = app.clone();
    let dispatcher: Dispatcher = Arc::new(move |ev| {
        exec_app
            .emit_to("main", "agent-bridge-exec", ev)
            .map_err(|e| e.to_string())
    });
    let on_stop: StopNotifier = Arc::new(move |epoch| {
        let _ = app.emit_to("main", "agent-bridge-stopped", json!({ "epoch": epoch }));
    });
    bridge.start_with_callbacks(dispatcher, Some(on_stop))
}

#[tauri::command]
pub fn agent_bridge_stop(bridge: State<'_, AgentBridge>) -> BridgeStatus {
    bridge.stop()
}

#[tauri::command]
pub fn agent_bridge_rotate_key(bridge: State<'_, AgentBridge>) -> Result<BridgeStatus, String> {
    bridge.rotate_key()
}

#[tauri::command]
pub fn agent_bridge_reply(bridge: State<'_, AgentBridge>, req_id: String, result: Value) -> bool {
    bridge.reply(&req_id, result)
}

// ---------------------------------------------------------------------------
// `--agent-exec` CLI client
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub struct AgentExecArgs {
    pub port: u16,
    pub key: String,
    pub out: Option<PathBuf>,
    pub timeout: Duration,
    pub command: String,
    pub args: Value,
}

pub fn parse_agent_exec_args(
    raw_args: impl IntoIterator<Item = String>,
    env_key: Option<String>,
) -> Result<AgentExecArgs, String> {
    let mut port: u16 = 0;
    let mut key = env_key.unwrap_or_default();
    let mut out: Option<PathBuf> = None;
    let mut timeout = Duration::from_secs(DEFAULT_EXEC_TIMEOUT_SECS);
    let mut command: Option<String> = None;
    let mut fields = json!({});

    let mut iter = raw_args.into_iter();
    while let Some(flag) = iter.next() {
        let next_val = |it: &mut std::vec::IntoIter<String>| -> Result<String, String> {
            it.next().ok_or_else(|| "missing flag value".into())
        };
        let _ = next_val;
        if let Some(v) = flag.strip_prefix("--port=") {
            port = v.parse::<u16>().map_err(|_| format!("invalid --port value: {v}"))?;
            continue;
        }
        if let Some(v) = flag.strip_prefix("--key=") {
            key = v.to_string();
            continue;
        }
        if let Some(v) = flag.strip_prefix("--out=") {
            out = Some(PathBuf::from(v));
            continue;
        }
        if let Some(v) = flag.strip_prefix("--timeout=") {
            let secs = v
                .parse::<u64>()
                .map_err(|_| format!("invalid --timeout value: {v}"))?;
            if secs == 0 || secs > MAX_TIMEOUT_SECS {
                return Err(format!(
                    "--timeout must be between 1 and {MAX_TIMEOUT_SECS} seconds"
                ));
            }
            timeout = Duration::from_secs(secs);
            continue;
        }
        match flag.as_str() {
            "--port" => {
                let v = iter.next().ok_or("missing value for --port")?;
                port = v.parse::<u16>().map_err(|_| format!("invalid --port value: {v}"))?;
            }
            "--key" => {
                key = iter.next().ok_or("missing value for --key")?;
            }
            "--out" => {
                out = Some(PathBuf::from(iter.next().ok_or("missing value for --out")?));
            }
            "--timeout" => {
                let v = iter.next().ok_or("missing value for --timeout")?;
                let secs = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --timeout value: {v}"))?;
                if secs == 0 || secs > MAX_TIMEOUT_SECS {
                    return Err(format!(
                        "--timeout must be between 1 and {MAX_TIMEOUT_SECS} seconds"
                    ));
                }
                timeout = Duration::from_secs(secs);
            }
            "--arg" | "--json" => {
                let pair = iter
                    .next()
                    .ok_or_else(|| format!("missing KEY=VALUE for {flag}"))?;
                let (k, v) = pair
                    .split_once('=')
                    .ok_or_else(|| format!("expected KEY=VALUE for {flag}"))?;
                if k.is_empty() {
                    return Err(format!("empty key in {flag}"));
                }
                fields[k] = if flag == "--arg" {
                    json!(v)
                } else {
                    serde_json::from_str(v).map_err(|e| format!("invalid JSON for {k}: {e}"))?
                };
            }
            s if !s.starts_with('-') && command.is_none() => {
                command = Some(flag);
            }
            _ => return Err(format!("unexpected argument {flag}")),
        }
    }

    if port == 0 {
        return Err("--port required".into());
    }
    if !panel::crypto::token(&key) {
        return Err(
            "expected --key or LAYLARK_AGENT_KEY (8..128 ASCII letters, digits, _ or -)".into(),
        );
    }
    let command = command.ok_or("missing command")?;
    if out.is_some() && command != "export-png" {
        return Err("--out requires export-png".into());
    }

    Ok(AgentExecArgs {
        port,
        key,
        out,
        timeout,
        command,
        args: fields,
    })
}

fn read_http_response(stream: &mut TcpStream) -> Result<(u16, Value), String> {
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    {
        let mut bounded = (&mut reader).take(MAX_HEAD_BYTES);
        loop {
            let n = bounded
                .read_until(b'\n', &mut head)
                .map_err(|e| format!("failed reading bridge response: {e}"))?;
            if n == 0 {
                return Err("malformed HTTP response from agent bridge".into());
            }
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
            if head.len() as u64 >= MAX_HEAD_BYTES {
                return Err("HTTP response headers from agent bridge exceeded limit".into());
            }
        }
    }
    let head_str = std::str::from_utf8(&head[..head.len() - 4])
        .map_err(|_| "invalid UTF-8 response headers from agent bridge")?;
    let mut lines = head_str.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("missing HTTP status code from agent bridge")?;
    let mut content_length: Option<u64> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            let parsed_len = v
                .trim()
                .parse::<u64>()
                .map_err(|_| "invalid Content-Length from agent bridge")?;
            if parsed_len > MAX_CLI_RESPONSE {
                return Err("bridge response body exceeded size limit".into());
            }
            content_length = Some(parsed_len);
        }
    }
    let body = if let Some(len) = content_length {
        let mut buf = vec![0u8; len as usize];
        reader
            .read_exact(&mut buf)
            .map_err(|e| format!("failed reading bridge response body: {e}"))?;
        buf
    } else {
        let mut buf = Vec::new();
        reader
            .take(MAX_CLI_RESPONSE)
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed reading bridge response: {e}"))?;
        buf
    };
    let parsed: Value = serde_json::from_slice(&body)
        .map_err(|e| format!("invalid JSON response (HTTP {status}): {e}"))?;
    Ok((status, parsed))
}

pub fn execute_cli_request(opts: &AgentExecArgs) -> Result<Value, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", opts.port))
        .map_err(|e| format!("failed to connect to 127.0.0.1:{}: {e}", opts.port))?;
    let io_timeout = Some(opts.timeout + Duration::from_secs(5));
    let _ = stream.set_read_timeout(io_timeout);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let request = if opts.command == "health" && opts.args.as_object().is_none_or(|m| m.is_empty()) {
        format!(
            "GET /agent/health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            opts.port, opts.key
        )
    } else {
        let payload = serde_json::to_vec(&json!({
            "command": opts.command,
            "args": opts.args,
            "timeoutMs": opts.timeout.as_millis() as u64,
        }))
        .map_err(|e| e.to_string())?;
        let head = format!(
            "POST /agent/exec HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            opts.port,
            opts.key,
            payload.len()
        );
        stream
            .write_all(head.as_bytes())
            .and_then(|_| stream.write_all(&payload))
            .and_then(|_| stream.flush())
            .map_err(|e| format!("failed sending request: {e}"))?;
        String::new()
    };

    if !request.is_empty() {
        stream
            .write_all(request.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|e| format!("failed sending request: {e}"))?;
    }

    let (_status, reply) = read_http_response(&mut stream)?;
    if reply["ok"] != true {
        return Ok(reply);
    }
    if opts.command == "export-png"
        && let Some(out_path) = &opts.out
    {
        let b64 = reply["result"]["base64"]
            .as_str()
            .ok_or("missing PNG base64 in export-png reply")?;
        let png_bytes = panel::files::decode_png(b64).map_err(|e| e.to_string())?;
        panel::files::write_atomic(out_path, &png_bytes).map_err(|e| e.to_string())?;
        return Ok(json!({
            "ok": true,
            "command": "export-png",
            "path": out_path,
            "bytes": png_bytes.len(),
        }));
    }
    Ok(reply)
}

pub fn dispatch() -> Option<i32> {
    let mode = env::args_os().nth(1)?.into_string().ok()?;
    if mode != "--agent-exec" {
        return None;
    }
    let _ = panel::console_locale();
    let raw_args: Vec<String> = env::args().skip(2).collect();
    let env_key = env::var("LAYLARK_AGENT_KEY").ok();
    let result = parse_agent_exec_args(raw_args, env_key)
        .and_then(|opts| execute_cli_request(&opts))
        .unwrap_or_else(|e| json!({"ok": false, "code": "agent_exec", "error": e}));
    println!("{result}");
    let _ = io::stdout().flush();
    Some(i32::from(result["ok"] != true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_http(port: u16, req: &str) -> (u16, Value) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect bridge");
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        s.flush().unwrap();
        read_http_response(&mut s).expect("parse http response")
    }

    #[test]
    fn default_bridge_is_stopped_with_zero_port() {
        let bridge = AgentBridge::default();
        assert_eq!(bridge.status(), BridgeStatus::stopped());
        assert!(bridge.rotate_key().is_err());
    }

    #[test]
    fn start_stop_releases_port_and_enforces_auth_and_origin() {
        let bridge = Arc::new(AgentBridge::default());
        let b_clone = Arc::clone(&bridge);
        let status = bridge
            .start_with_dispatcher(Arc::new(move |ev| {
                let b = Arc::clone(&b_clone);
                thread::spawn(move || {
                    b.reply(
                        &ev.req_id,
                        json!({"ok": true, "command": ev.command, "result": {"echo": ev.args}}),
                    );
                });
                Ok(())
            }))
            .expect("start bridge");
        assert!(status.running);
        let port = status.port.expect("port");
        let key = status.key.clone().expect("key");
        assert!(key.len() >= 24, "key must be >= 24 hex chars: {key}");
        assert_eq!(status.url.as_deref(), Some(format!("http://127.0.0.1:{port}").as_str()));

        // Missing auth -> 401
        let (code, body) = raw_http(
            port,
            &format!("GET /agent/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(code, 401);
        assert_eq!(body["ok"], false);

        // Wrong key -> 401
        let (code, _) = raw_http(
            port,
            &format!("GET /agent/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrongkey123456\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(code, 401);

        // Cross-origin -> 403
        let (code, _) = raw_http(
            port,
            &format!("GET /agent/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {key}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(code, 403);

        // Valid health -> 200
        let (code, body) = raw_http(
            port,
            &format!("GET /agent/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(code, 200);
        assert_eq!(body["ok"], true);
        assert_eq!(body["shell"], "desktop");
        assert_eq!(body["port"], port);

        // Valid exec round-trip via CLI client
        let cli_opts = parse_agent_exec_args(
            vec![
                "--port".into(),
                port.to_string(),
                "--key".into(),
                key.clone(),
                "set-view".into(),
                "--json".into(),
                "cx=12.5".into(),
            ],
            None,
        )
        .unwrap();
        let res = execute_cli_request(&cli_opts).unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["command"], "set-view");
        assert_eq!(res["result"]["echo"]["cx"], 12.5);

        // Rotate key invalidates old key and accepts new key
        let rotated = bridge.rotate_key().unwrap();
        let new_key = rotated.key.unwrap();
        assert_ne!(new_key, key);
        let (code, _) = raw_http(
            port,
            &format!("GET /agent/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(code, 401);
        let (code, body) = raw_http(
            port,
            &format!("GET /agent/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {new_key}\r\nConnection: close\r\n\r\n"),
        );
        assert_eq!(code, 200);
        assert_eq!(body["ok"], true);

        // Stop releases listener port and advances epoch
        let stopped = bridge.stop();
        assert!(!stopped.running);
        assert!(stopped.epoch > status.epoch);
        assert!(
            TcpStream::connect(("127.0.0.1", port)).is_err(),
            "port {port} must be closed after stop()"
        );
    }

    #[test]
    fn exec_timeout_and_stop_wakeup_return_clean_errors() {
        let bridge = Arc::new(AgentBridge::default());
        let (fit_tx, fit_rx) = std::sync::mpsc::channel();
        let fit_tx = Mutex::new(fit_tx);
        let status = bridge
            .start_with_dispatcher(Arc::new(move |ev| {
                if ev.command == "fit" {
                    let _ = fit_tx.lock().unwrap_or_else(|e| e.into_inner()).send(());
                }
                Ok(())
            }))
            .expect("start bridge");
        let port = status.port.unwrap();
        let key = status.key.unwrap();

        // Short timeout returns 504 cleanly
        let body = r#"{"command":"state","args":{},"timeoutMs":150}"#;
        let (code, reply) = raw_http(
            port,
            &format!(
                "POST /agent/exec HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(code, 504);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["code"], "timeout");

        // Stopping while a request is blocked wakes the waiter immediately with 503
        let req_thread = thread::spawn(move || {
            let body = r#"{"command":"fit","args":{},"timeoutMs":10000}"#;
            raw_http(
                port,
                &format!(
                    "POST /agent/exec HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            )
        });
        fit_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("fit request should enter pending queue before bridge stop");
        bridge.stop();
        let (code, reply) = req_thread.join().unwrap();
        assert_eq!(code, 503);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["code"], "bridge_stopped");
    }

    #[test]
    fn read_http_response_respects_content_length_without_waiting_for_eof() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let payload = br#"{"ok":true,"framed":1}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                payload.len()
            );
            conn.write_all(resp.as_bytes()).unwrap();
            conn.write_all(payload).unwrap();
            conn.flush().unwrap();
            // Intentionally keep the socket open until the client finishes reading.
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (status, body) = read_http_response(&mut client).expect("framed response");
        assert_eq!(status, 200);
        assert_eq!(body, json!({"ok": true, "framed": 1}));

        let _ = done_tx.send(());
        server.join().unwrap();
    }

    #[test]
    fn cli_arg_parsing_and_export_png_out_file() {
        // Env fallback
        let parsed = parse_agent_exec_args(
            vec![
                "--port=43210".into(),
                "--timeout=12".into(),
                "list-layers".into(),
                "--arg".into(),
                "filter=M1".into(),
                "--json".into(),
                "visible=true".into(),
            ],
            Some("env_secret_key_123456".into()),
        )
        .unwrap();
        assert_eq!(parsed.port, 43210);
        assert_eq!(parsed.key, "env_secret_key_123456");
        assert_eq!(parsed.timeout, Duration::from_secs(12));
        assert_eq!(parsed.command, "list-layers");
        assert_eq!(parsed.args["filter"], "M1");
        assert_eq!(parsed.args["visible"], true);

        // --timeout enforces shared MAX_TIMEOUT_SECS = 120 ceiling
        assert_eq!(
            parse_agent_exec_args(
                vec![
                    "--port".into(),
                    "1234".into(),
                    "--key".into(),
                    "secret_key_12345".into(),
                    "--timeout".into(),
                    "120".into(),
                    "state".into(),
                ],
                None
            )
            .unwrap()
            .timeout,
            Duration::from_secs(120)
        );
        for bad_timeout in ["0", "121", "300"] {
            assert!(
                parse_agent_exec_args(
                    vec![
                        "--port".into(),
                        "1234".into(),
                        "--key".into(),
                        "secret_key_12345".into(),
                        "--timeout".into(),
                        bad_timeout.into(),
                        "state".into(),
                    ],
                    None
                )
                .is_err(),
                "timeout {bad_timeout} must be rejected"
            );
        }

        // --out rejected for non-export-png
        assert!(
            parse_agent_exec_args(
                vec![
                    "--port".into(),
                    "1234".into(),
                    "--key".into(),
                    "secret_key_12345".into(),
                    "--out".into(),
                    "shot.png".into(),
                    "state".into(),
                ],
                None
            )
            .is_err()
        );

        // Round-trip export-png writes PNG bytes to --out FILE
        let bridge = Arc::new(AgentBridge::default());
        let b_clone = Arc::clone(&bridge);
        // Valid PNG magic + 3 bytes -> base64 "iVBORw0KGgoxMjM="
        let sample_png = b"\x89PNG\r\n\x1a\n123";
        let sample_b64 = "iVBORw0KGgoxMjM=";
        let status = bridge
            .start_with_dispatcher(Arc::new(move |ev| {
                let b = Arc::clone(&b_clone);
                thread::spawn(move || {
                    b.reply(
                        &ev.req_id,
                        json!({"ok": true, "command": ev.command, "result": {"base64": sample_b64}}),
                    );
                });
                Ok(())
            }))
            .unwrap();
        let out_file = env::temp_dir().join(format!(
            "laylark-agent-bridge-{}.png",
            random_hex(6).unwrap()
        ));
        let opts = parse_agent_exec_args(
            vec![
                "--port".into(),
                status.port.unwrap().to_string(),
                "--key".into(),
                status.key.unwrap(),
                "--out".into(),
                out_file.to_string_lossy().into_owned(),
                "export-png".into(),
            ],
            None,
        )
        .unwrap();
        let out = execute_cli_request(&opts).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["bytes"], sample_png.len());
        assert_eq!(std::fs::read(&out_file).unwrap(), sample_png);
        let _ = std::fs::remove_file(&out_file);
        bridge.stop();
    }
}
