//! Persisted desktop user settings (`settings.json` under Tauri's `app_config_dir()`).
//!
//! Only UI preferences and recent file paths live here — never design contents, source caches,
//! or recordings (`docs/design/viewer.md` §15). Writes use an advisory lock and atomic temp-file
//! replacement; corrupt or non-object JSON files are reported and preserved untouched.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::{AppHandle, Manager, State};

const MAX_RECENT: usize = 10;
const MAX_OPENED_GDS: usize = 32;
const MAX_RESOURCE_ROOTS: usize = 64;
const MAX_SEARCH_PATHS: usize = 64;
const MAX_ROOT_SLOTS: usize = 16;

pub const MIN_MEMORY_LIMIT_MB: u64 = 256;
pub const MAX_MEMORY_LIMIT_MB: u64 = 32_768;
pub const DEFAULT_MEMORY_LIMIT_MB: u64 = 1_024;

pub const MIN_PAGE_CACHE_MB: u64 = 24;
pub const MAX_PAGE_CACHE_MB: u64 = 512;
pub const DEFAULT_PAGE_CACHE_MB: u64 = 128;

pub const MAX_WORKERS: u32 = 256;

pub const MIN_DISK_CACHE_MAX_MB: u64 = 512;
pub const MAX_DISK_CACHE_MAX_MB: u64 = 16_384;
pub const DEFAULT_DISK_CACHE_MAX_MB: u64 = 2_048;

pub type Values = Map<String, Value>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecentEntry {
    pub path: String,
    pub display_name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenedGdsEntry {
    pub path: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structures: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roots: Option<Vec<String>>,
}

pub const MIN_VECTOR_AUTO_THRESHOLD: u64 = 1_000;
pub const MAX_VECTOR_AUTO_THRESHOLD: u64 = 50_000_000;
pub const DEFAULT_VECTOR_AUTO_THRESHOLD: u64 = 100_000;

fn default_vector_auto_threshold() -> u64 {
    DEFAULT_VECTOR_AUTO_THRESHOLD
}

fn default_precision() -> u8 {
    254
}
fn default_engine() -> String {
    "auto".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceSettings {
    #[serde(default = "default_precision")]
    pub precision_px: u8,
    #[serde(default = "default_engine")]
    pub engine_mode: String,
    #[serde(default = "default_vector_auto_threshold")]
    pub vector_auto_threshold: u64,
    pub memory_limit_mb: u64,
    pub page_cache_mb: u64,
    pub workers: u32,
    pub disk_cache_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_cache_dir: Option<String>,
    pub disk_cache_max_mb: u64,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            precision_px: default_precision(),
            engine_mode: default_engine(),
            vector_auto_threshold: DEFAULT_VECTOR_AUTO_THRESHOLD,
            memory_limit_mb: DEFAULT_MEMORY_LIMIT_MB,
            page_cache_mb: DEFAULT_PAGE_CACHE_MB,
            workers: 0,
            disk_cache_enabled: true,
            disk_cache_dir: None,
            disk_cache_max_mb: DEFAULT_DISK_CACHE_MAX_MB,
        }
    }
}

impl PerformanceSettings {
    pub fn memory_limit_bytes(&self) -> u64 {
        self.memory_limit_mb
            .clamp(MIN_MEMORY_LIMIT_MB, MAX_MEMORY_LIMIT_MB)
            .saturating_mul(1024 * 1024)
    }

    pub fn page_cache_bytes(&self) -> u64 {
        self.page_cache_mb
            .clamp(MIN_PAGE_CACHE_MB, MAX_PAGE_CACHE_MB)
            .saturating_mul(1024 * 1024)
    }

    pub fn disk_cache_max_bytes(&self) -> u64 {
        self.disk_cache_max_mb
            .clamp(MIN_DISK_CACHE_MAX_MB, MAX_DISK_CACHE_MAX_MB)
            .saturating_mul(1024 * 1024)
    }

    pub fn effective_workers(&self) -> usize {
        if self.workers == 0 {
            // Converge default recompute threads to the Wave 1 sweet spot (<= 4T)
            // before Wave 2 2D tiling unlocks higher core counts cleanly.
            match cpu_cores() as usize {
                6.. => 4,
                n @ 3.. => (n - 1).min(4),
                _ => 1,
            }
        } else {
            usize::try_from(self.workers).unwrap_or(1).clamp(1, 64)
        }
    }

    pub fn sanitized(mut self) -> Self {
        self.precision_px = match self.precision_px {
            0 | 2 => 1,
            8 => 16,
            255 => 64,
            1 | 16 | 64 | 254 => self.precision_px,
            _ => default_precision(),
        };
        if !matches!(
            self.engine_mode.as_str(),
            "auto" | "direct" | "cached" | "vectors"
        ) {
            self.engine_mode = default_engine();
        }
        self.vector_auto_threshold = self
            .vector_auto_threshold
            .clamp(MIN_VECTOR_AUTO_THRESHOLD, MAX_VECTOR_AUTO_THRESHOLD);
        self.memory_limit_mb = self
            .memory_limit_mb
            .clamp(MIN_MEMORY_LIMIT_MB, MAX_MEMORY_LIMIT_MB);
        self.page_cache_mb = self
            .page_cache_mb
            .clamp(MIN_PAGE_CACHE_MB, MAX_PAGE_CACHE_MB);
        self.workers = self.workers.min(MAX_WORKERS);
        self.disk_cache_dir = self
            .disk_cache_dir
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.disk_cache_max_mb = self
            .disk_cache_max_mb
            .clamp(MIN_DISK_CACHE_MAX_MB, MAX_DISK_CACHE_MAX_MB);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredRoot {
    pub id: String,
    pub label: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResourceLibrary {
    #[serde(default)]
    pub roots: Vec<RegisteredRoot>,
    #[serde(default)]
    pub search_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GdsCacheStats {
    pub dir: String,
    pub default_dir: String,
    pub used_bytes: u64,
    pub max_bytes: u64,
    pub entry_count: u64,
    pub cpu_cores: u32,
}

#[derive(Default)]
pub struct Settings(pub Mutex<Option<(PathBuf, Values)>>);

fn settings_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("LAYLARK_VIEWER_TEST_CONFIG_DIR")
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    app.path().app_config_dir().map_err(|e| e.to_string())
}

fn lock_file(path: &Path) -> Result<File, String> {
    let parent = path
        .parent()
        .ok_or("settings file has no parent directory")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))
        .map_err(|e| e.to_string())?;
    file.lock().map_err(|e| e.to_string())?;
    Ok(file)
}

fn read_file(path: &Path) -> Result<Option<Values>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            match value {
                Value::Object(map) => Ok(Some(map)),
                _ => Err(format!(
                    "cannot read {}: expected a JSON object",
                    path.display()
                )),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

pub fn write_atomic(path: &Path, values: &Values) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("settings file has no parent directory")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(values).map_err(|e| e.to_string())?;
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot save {}: {err}", path.display()));
    }
    Ok(())
}

pub fn load_from(path: &Path) -> Result<Values, String> {
    let _lock = lock_file(path)?;
    Ok(read_file(path)?.unwrap_or_default())
}

pub fn update_at(path: &Path, key: String, value: Value) -> Result<Values, String> {
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    values.insert(key, value);
    write_atomic(path, &values)?;
    Ok(values)
}

pub fn normalize_path_key_for(raw: &str, windows: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if windows {
        let mut s = trimmed.replace('/', "\\");
        if let Some(rest) = s
            .strip_prefix("\\\\?\\UNC\\")
            .or_else(|| s.strip_prefix("\\\\?\\unc\\"))
        {
            s = format!("\\\\{rest}");
        } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
            s = rest.to_string();
        }
        let resolved = if cfg!(windows) {
            std::path::absolute(Path::new(&s))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(s)
        } else {
            s
        };
        let resolved = resolved.replace('/', "\\");
        let (prefix, rest, is_abs) = if let Some(unc) = resolved.strip_prefix("\\\\") {
            let mut parts = unc.split('\\').filter(|p| !p.is_empty());
            match (parts.next(), parts.next()) {
                (Some(server), Some(share)) => {
                    let rem: Vec<&str> = parts.collect();
                    (format!("\\\\{server}\\{share}"), rem.join("\\"), true)
                }
                _ => ("\\\\".to_string(), unc.to_string(), true),
            }
        } else if resolved.len() >= 2 && resolved.as_bytes()[1] == b':' {
            let drive = &resolved[..2];
            let tail = &resolved[2..];
            let abs = tail.starts_with('\\');
            (
                drive.to_string(),
                tail.trim_start_matches('\\').to_string(),
                abs,
            )
        } else if let Some(tail) = resolved.strip_prefix('\\') {
            (String::new(), tail.to_string(), true)
        } else {
            (String::new(), resolved, false)
        };
        let mut stack: Vec<&str> = Vec::new();
        for seg in rest.split('\\') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if stack.last().is_some_and(|&top| top != "..") {
                    stack.pop();
                } else if !is_abs {
                    stack.push("..");
                }
            } else {
                stack.push(seg);
            }
        }
        let mut out = String::new();
        out.push_str(&prefix);
        if is_abs {
            if !prefix.starts_with("\\\\") || !stack.is_empty() {
                out.push('\\');
            }
            out.push_str(&stack.join("\\"));
        } else {
            out.push_str(&stack.join("\\"));
        }
        out.to_lowercase()
    } else {
        let resolved = if !cfg!(windows) {
            std::path::absolute(Path::new(trimmed))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| trimmed.to_string())
        } else {
            trimmed.to_string()
        };
        let is_abs = resolved.starts_with('/');
        let mut stack: Vec<&str> = Vec::new();
        for seg in resolved.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if stack.last().is_some_and(|&top| top != "..") {
                    stack.pop();
                } else if !is_abs {
                    stack.push("..");
                }
            } else {
                stack.push(seg);
            }
        }
        if is_abs {
            if stack.is_empty() {
                "/".to_string()
            } else {
                format!("/{}", stack.join("/"))
            }
        } else {
            stack.join("/")
        }
    }
}

pub fn normalize_path_key(raw: &str) -> String {
    normalize_path_key_for(raw, cfg!(windows))
}

pub(crate) fn same_path(a: &str, b: &str) -> bool {
    normalize_path_key(a) == normalize_path_key(b)
}

pub fn validate_cache_dir(dir: Option<&str>) -> Result<(), String> {
    let Some(raw) = dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let path = Path::new(raw);
    match fs::metadata(path) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err(format!(
                    "Cache directory path is an existing file, not a folder: {}",
                    path.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|err| {
                format!("Cannot create cache directory {}: {err}", path.display())
            })?;
        }
        Err(e) => {
            return Err(format!(
                "Cannot access cache directory {}: {e}",
                path.display()
            ));
        }
    }
    fs::read_dir(path)
        .map_err(|e| format!("Cannot read cache directory {}: {e}", path.display()))?;
    static PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let probe = path.join(format!(
        ".laylark-cache-probe-{}-{}.tmp",
        std::process::id(),
        PROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("Cache directory is not writable {}: {e}", path.display()))?;
    drop(_file);
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn infer_display_name(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    let is_drive_root = trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':';
    if trimmed.is_empty() || is_drive_root {
        return path.to_string();
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string())
}

fn infer_kind(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".json") {
        "config".into()
    } else if lower.ends_with(".lyk") {
        "file".into()
    } else if lower.ends_with(".gds") || lower.ends_with(".gdsii") || lower.ends_with(".gds2") {
        "gds".into()
    } else {
        "folder".into()
    }
}

fn sanitize_recent_entry(value: &Value) -> Option<RecentEntry> {
    match value {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            Some(RecentEntry {
                path: trimmed.to_string(),
                display_name: infer_display_name(trimmed),
                kind: infer_kind(trimmed),
                entry_name: None,
            })
        }
        Value::Object(map) => {
            let path = map
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let display_name = map
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| infer_display_name(path));
            let kind = map
                .get("kind")
                .and_then(Value::as_str)
                .filter(|k| matches!(*k, "file" | "config" | "folder" | "gds" | "envelope"))
                .map(str::to_string)
                .unwrap_or_else(|| infer_kind(path));
            let entry_name = map
                .get("entryName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Some(RecentEntry {
                path: path.to_string(),
                display_name,
                kind,
                entry_name,
            })
        }
        _ => None,
    }
}

pub fn sanitize_recent_value(value: &Value) -> Vec<RecentEntry> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<RecentEntry> = Vec::new();
    for item in items {
        let Some(entry) = sanitize_recent_entry(item) else {
            continue;
        };
        if out
            .iter()
            .any(|existing| same_path(&existing.path, &entry.path))
        {
            continue;
        }
        out.push(entry);
        if out.len() >= MAX_RECENT {
            break;
        }
    }
    out
}

pub fn recent_from_values(values: &Values) -> Vec<RecentEntry> {
    values
        .get("recentFiles")
        .map(sanitize_recent_value)
        .unwrap_or_default()
}

fn sanitize_opened_gds_entry(value: &Value) -> Option<OpenedGdsEntry> {
    match value {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            Some(OpenedGdsEntry {
                path: trimmed.to_string(),
                display_name: infer_display_name(trimmed),
                path_key: Some(normalize_path_key(trimmed)),
                bytes: None,
                structures: None,
                layers: None,
                roots: None,
            })
        }
        Value::Object(map) => {
            let path = map
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let display_name = map
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| infer_display_name(path));
            let bytes = map.get("bytes").and_then(Value::as_u64);
            let structures = map.get("structures").and_then(Value::as_u64);
            let layers = map.get("layers").and_then(Value::as_u64);
            let roots = map
                .get("roots")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .take(32)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty());
            Some(OpenedGdsEntry {
                path: path.to_string(),
                display_name,
                path_key: Some(normalize_path_key(path)),
                bytes,
                structures,
                layers,
                roots,
            })
        }
        _ => None,
    }
}

pub fn sanitize_opened_gds_value(value: &Value) -> Vec<OpenedGdsEntry> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<OpenedGdsEntry> = Vec::new();
    for item in items {
        let Some(entry) = sanitize_opened_gds_entry(item) else {
            continue;
        };
        if out
            .iter()
            .any(|existing| same_path(&existing.path, &entry.path))
        {
            continue;
        }
        out.push(entry);
        if out.len() >= MAX_OPENED_GDS {
            break;
        }
    }
    out
}

pub fn opened_gds_from_values(values: &Values) -> Vec<OpenedGdsEntry> {
    values
        .get("openedGds")
        .map(sanitize_opened_gds_value)
        .unwrap_or_default()
}

pub fn sanitize_performance_value(value: &Value) -> PerformanceSettings {
    let defaults = PerformanceSettings::default();
    let Some(map) = value.as_object() else {
        return defaults;
    };
    let memory_limit_mb = map
        .get("memoryLimitMb")
        .and_then(Value::as_u64)
        .unwrap_or(defaults.memory_limit_mb);
    let page_cache_mb = map
        .get("pageCacheMb")
        .and_then(Value::as_u64)
        .unwrap_or(defaults.page_cache_mb);
    let workers = map
        .get("workers")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(defaults.workers);
    let disk_cache_enabled = map
        .get("diskCacheEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(defaults.disk_cache_enabled);
    let disk_cache_dir = map
        .get("diskCacheDir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let disk_cache_max_mb = map
        .get("diskCacheMaxMb")
        .and_then(Value::as_u64)
        .unwrap_or(defaults.disk_cache_max_mb);
    PerformanceSettings {
        precision_px: map
            .get("precisionPx")
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok())
            .unwrap_or(defaults.precision_px),
        engine_mode: map
            .get("engineMode")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(defaults.engine_mode),
        vector_auto_threshold: map
            .get("vectorAutoThreshold")
            .and_then(Value::as_u64)
            .unwrap_or(defaults.vector_auto_threshold),
        memory_limit_mb,
        page_cache_mb,
        workers,
        disk_cache_enabled,
        disk_cache_dir,
        disk_cache_max_mb,
    }
    .sanitized()
}

pub fn performance_from_values(values: &Values) -> PerformanceSettings {
    values
        .get("performance")
        .map(sanitize_performance_value)
        .unwrap_or_default()
}

fn sanitize_slot_hint(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('@');
    if !trimmed.is_empty()
        && trimmed != "workspace"
        && !trimmed.starts_with('-')
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

fn slugify_root_id(label: &str, existing: &[RegisteredRoot]) -> String {
    let mut base = String::new();
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-' | ' ' | '.') && !base.ends_with('_') && !base.is_empty() {
            base.push('_');
        }
        if base.len() >= 32 {
            break;
        }
    }
    let base = base.trim_matches('_');
    let base = if base.is_empty() { "lib" } else { base };
    if !existing.iter().any(|r| r.id == base) {
        return base.to_owned();
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{base}_{n}");
        if !existing.iter().any(|r| r.id == candidate) {
            return candidate;
        }
        n += 1;
    }
}

pub fn sanitize_resource_library_value(value: &Value) -> ResourceLibrary {
    let Some(map) = value.as_object() else {
        return ResourceLibrary::default();
    };
    let mut roots: Vec<RegisteredRoot> = Vec::new();
    if let Some(items) = map.get("roots").and_then(Value::as_array) {
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(path) = obj
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if roots.iter().any(|r| same_path(&r.path, path)) {
                continue;
            }
            let label = obj
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| infer_display_name(path));
            let raw_id = obj
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                });
            let id = match raw_id {
                Some(id) if !roots.iter().any(|r| r.id == id) => id.to_owned(),
                _ => slugify_root_id(&label, &roots),
            };
            let mut slots: Vec<String> = Vec::new();
            if let Some(raw_slots) = obj.get("slots").and_then(Value::as_array) {
                for s in raw_slots {
                    if let Some(clean) = s.as_str().and_then(sanitize_slot_hint)
                        && !slots.contains(&clean)
                    {
                        slots.push(clean);
                        if slots.len() >= MAX_ROOT_SLOTS {
                            break;
                        }
                    }
                }
            }
            roots.push(RegisteredRoot {
                id,
                label,
                path: path.to_owned(),
                slots,
            });
            if roots.len() >= MAX_RESOURCE_ROOTS {
                break;
            }
        }
    }
    let mut search_paths: Vec<String> = Vec::new();
    if let Some(items) = map.get("searchPaths").and_then(Value::as_array) {
        for item in items {
            let Some(path) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if search_paths.iter().any(|existing| same_path(existing, path)) {
                continue;
            }
            search_paths.push(path.to_owned());
            if search_paths.len() >= MAX_SEARCH_PATHS {
                break;
            }
        }
    }
    ResourceLibrary { roots, search_paths }
}

pub fn resource_library_from_values(values: &Values) -> ResourceLibrary {
    values
        .get("resourceLibrary")
        .map(sanitize_resource_library_value)
        .unwrap_or_default()
}

pub fn save_resource_library_at(
    path: &Path,
    library: ResourceLibrary,
) -> Result<ResourceLibrary, String> {
    let clean = sanitize_resource_library_value(
        &serde_json::to_value(&library).map_err(|e| e.to_string())?,
    );
    let val = serde_json::to_value(&clean).map_err(|e| e.to_string())?;
    let _ = update_at(path, "resourceLibrary".into(), val)?;
    Ok(clean)
}

pub fn add_resource_root_at(
    path: &Path,
    root_path: &str,
    label: Option<&str>,
    slots: Vec<String>,
) -> Result<ResourceLibrary, String> {
    let trimmed = root_path.trim();
    if trimmed.is_empty() {
        return Err("Resource root path cannot be empty.".into());
    }
    let resolved = laylark_serve::resolve_grant(Path::new(trimmed))
        .map_err(|e| format!("Invalid resource root directory {trimmed}: {e}"))?;
    let resolved_str = resolved.to_string_lossy().into_owned();
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    let mut lib = resource_library_from_values(&values);
    let clean_label = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| infer_display_name(&resolved_str));
    let mut clean_slots: Vec<String> = Vec::new();
    for s in slots {
        if let Some(c) = sanitize_slot_hint(&s)
            && !clean_slots.contains(&c)
            && clean_slots.len() < MAX_ROOT_SLOTS
        {
            clean_slots.push(c);
        }
    }
    if let Some(existing) = lib
        .roots
        .iter_mut()
        .find(|r| same_path(&r.path, &resolved_str))
    {
        existing.path = resolved_str;
        if label.is_some_and(|l| !l.trim().is_empty()) {
            existing.label = clean_label;
        }
        for s in clean_slots {
            if !existing.slots.contains(&s) && existing.slots.len() < MAX_ROOT_SLOTS {
                existing.slots.push(s);
            }
        }
    } else {
        let id = slugify_root_id(&clean_label, &lib.roots);
        lib.roots.push(RegisteredRoot {
            id,
            label: clean_label,
            path: resolved_str,
            slots: clean_slots,
        });
        if lib.roots.len() > MAX_RESOURCE_ROOTS {
            lib.roots.truncate(MAX_RESOURCE_ROOTS);
        }
    }
    values.insert(
        "resourceLibrary".into(),
        serde_json::to_value(&lib).map_err(|e| e.to_string())?,
    );
    write_atomic(path, &values)?;
    Ok(lib)
}

pub fn remove_resource_root_at(
    path: &Path,
    id_or_path: &str,
) -> Result<ResourceLibrary, String> {
    let trimmed = id_or_path.trim();
    let resolved = laylark_serve::resolve_grant(Path::new(trimmed))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    let mut lib = resource_library_from_values(&values);
    lib.roots.retain(|r| {
        r.id != trimmed
            && !same_path(&r.path, trimmed)
            && !resolved
                .as_deref()
                .is_some_and(|res| same_path(&r.path, res))
    });
    values.insert(
        "resourceLibrary".into(),
        serde_json::to_value(&lib).map_err(|e| e.to_string())?,
    );
    write_atomic(path, &values)?;
    Ok(lib)
}

pub fn add_search_path_at(path: &Path, dir_path: &str) -> Result<ResourceLibrary, String> {
    let trimmed = dir_path.trim();
    if trimmed.is_empty() {
        return Err("Search path cannot be empty.".into());
    }
    let resolved = laylark_serve::resolve_grant(Path::new(trimmed))
        .map_err(|e| format!("Invalid search directory {trimmed}: {e}"))?;
    let resolved_str = resolved.to_string_lossy().into_owned();
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    let mut lib = resource_library_from_values(&values);
    if !lib
        .search_paths
        .iter()
        .any(|existing| same_path(existing, &resolved_str))
    {
        lib.search_paths.push(resolved_str);
        if lib.search_paths.len() > MAX_SEARCH_PATHS {
            lib.search_paths.truncate(MAX_SEARCH_PATHS);
        }
    }
    values.insert(
        "resourceLibrary".into(),
        serde_json::to_value(&lib).map_err(|e| e.to_string())?,
    );
    write_atomic(path, &values)?;
    Ok(lib)
}

pub fn remove_search_path_at(path: &Path, dir_path: &str) -> Result<ResourceLibrary, String> {
    let trimmed = dir_path.trim();
    let resolved = laylark_serve::resolve_grant(Path::new(trimmed))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    let mut lib = resource_library_from_values(&values);
    lib.search_paths.retain(|existing| {
        !same_path(existing, trimmed)
            && !resolved
                .as_deref()
                .is_some_and(|res| same_path(existing, res))
    });
    values.insert(
        "resourceLibrary".into(),
        serde_json::to_value(&lib).map_err(|e| e.to_string())?,
    );
    write_atomic(path, &values)?;
    Ok(lib)
}

pub fn sanitized_values(values: &Values) -> Values {
    let mut copy = values.clone();
    if let Some(raw) = values.get("recentFiles") {
        let clean = sanitize_recent_value(raw);
        if let Ok(val) = serde_json::to_value(&clean) {
            copy.insert("recentFiles".into(), val);
        }
    }
    if let Some(raw) = values.get("openedGds") {
        let clean = sanitize_opened_gds_value(raw);
        if let Ok(val) = serde_json::to_value(&clean) {
            copy.insert("openedGds".into(), val);
        }
    }
    if let Some(raw) = values.get("performance") {
        let clean = sanitize_performance_value(raw);
        if let Ok(val) = serde_json::to_value(&clean) {
            copy.insert("performance".into(), val);
        }
    }
    let clean_lib = resource_library_from_values(values);
    if let Ok(val) = serde_json::to_value(&clean_lib) {
        copy.insert("resourceLibrary".into(), val);
    }
    copy
}

pub fn push_opened_gds_at(
    path: &Path,
    entries: Vec<OpenedGdsEntry>,
) -> Result<Vec<OpenedGdsEntry>, String> {
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    let mut list = opened_gds_from_values(&values);
    for raw in entries {
        let trimmed = raw.path.trim();
        if trimmed.is_empty() {
            continue;
        }
        let clean = OpenedGdsEntry {
            path: trimmed.to_string(),
            display_name: if raw.display_name.trim().is_empty() {
                infer_display_name(trimmed)
            } else {
                raw.display_name.trim().to_string()
            },
            path_key: Some(normalize_path_key(trimmed)),
            bytes: raw.bytes,
            structures: raw.structures,
            layers: raw.layers,
            roots: raw.roots.filter(|r| !r.is_empty()),
        };
        if let Some(existing) = list
            .iter_mut()
            .find(|item| same_path(&item.path, &clean.path))
        {
            existing.display_name = clean.display_name;
            if clean.bytes.is_some() {
                existing.bytes = clean.bytes;
            }
            if clean.structures.is_some() {
                existing.structures = clean.structures;
            }
            if clean.layers.is_some() {
                existing.layers = clean.layers;
            }
            if clean.roots.is_some() {
                existing.roots = clean.roots;
            }
        } else {
            list.push(clean);
        }
    }
    if list.len() > MAX_OPENED_GDS {
        let excess = list.len() - MAX_OPENED_GDS;
        list.drain(0..excess);
    }
    values.insert(
        "openedGds".into(),
        serde_json::to_value(&list).map_err(|e| e.to_string())?,
    );
    write_atomic(path, &values)?;
    Ok(list)
}

pub fn remove_opened_gds_at(path: &Path, target_path: &str) -> Result<Vec<OpenedGdsEntry>, String> {
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    let mut list = opened_gds_from_values(&values);
    let trimmed = target_path.trim();
    list.retain(|item| !same_path(&item.path, trimmed));
    values.insert(
        "openedGds".into(),
        serde_json::to_value(&list).map_err(|e| e.to_string())?,
    );
    write_atomic(path, &values)?;
    Ok(list)
}

pub fn cpu_cores() -> u32 {
    std::thread::available_parallelism()
        .map(|n| u32::try_from(n.get()).unwrap_or(1).clamp(1, MAX_WORKERS))
        .unwrap_or(1)
}

pub fn default_cache_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("LAYLARK_VIEWER_TEST_CACHE_DIR")
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    Ok(app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("gds-index"))
}

pub fn resolved_cache_dir(app: &AppHandle, perf: &PerformanceSettings) -> Result<PathBuf, String> {
    if let Some(custom) = perf.disk_cache_dir.as_deref()
        && !custom.trim().is_empty()
    {
        return Ok(PathBuf::from(custom.trim()));
    }
    default_cache_dir(app)
}

pub fn cache_stats_at(dir: &Path, default_dir: &Path, max_mb: u64) -> GdsCacheStats {
    let max_bytes = max_mb
        .clamp(MIN_DISK_CACHE_MAX_MB, MAX_DISK_CACHE_MAX_MB)
        .saturating_mul(1024 * 1024);
    let stats = laylark_serve::gds_cache_stats(dir, max_bytes).unwrap_or_default();
    GdsCacheStats {
        dir: dir.to_string_lossy().into_owned(),
        default_dir: default_dir.to_string_lossy().into_owned(),
        used_bytes: stats.total_bytes,
        max_bytes,
        entry_count: u64::try_from(stats.entries).unwrap_or(u64::MAX),
        cpu_cores: cpu_cores(),
    }
}

pub fn clear_cache_at(dir: &Path) -> Result<u64, String> {
    let before = laylark_serve::gds_cache_stats(dir, 0)
        .map(|s| s.entries)
        .unwrap_or(0);
    let after = laylark_serve::gds_cache_clear(dir)
        .map_err(|e| format!("cannot clear cache directory {}: {e}", dir.display()))?;
    Ok(u64::try_from(before.saturating_sub(after.entries)).unwrap_or(0))
}

pub fn push_recent_at(path: &Path, entry: RecentEntry) -> Result<Vec<RecentEntry>, String> {
    let _lock = lock_file(path)?;
    let mut values = read_file(path)?.unwrap_or_default();
    let mut list = recent_from_values(&values);
    list.retain(|item| !same_path(&item.path, &entry.path));
    list.insert(0, entry);
    list.truncate(MAX_RECENT);
    values.insert(
        "recentFiles".into(),
        serde_json::to_value(&list).map_err(|e| e.to_string())?,
    );
    write_atomic(path, &values)?;
    Ok(list)
}

impl Settings {
    pub fn ensure_loaded(&self, app: &AppHandle) -> Result<(PathBuf, Values), String> {
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        if guard.is_none() {
            let path = settings_dir(app)?.join("settings.json");
            let values = load_from(&path)?;
            *guard = Some((path, values));
        }
        Ok(guard.as_ref().unwrap().clone())
    }

    pub fn recent(&self, app: &AppHandle) -> Vec<RecentEntry> {
        match self.ensure_loaded(app) {
            Ok((_, values)) => recent_from_values(&values),
            Err(_) => Vec::new(),
        }
    }

    pub fn record_recent(
        &self,
        app: &AppHandle,
        entry: RecentEntry,
    ) -> Result<Vec<RecentEntry>, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let list = push_recent_at(&path, entry)?;
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        if let Some((_, values)) = guard.as_mut() {
            values.insert(
                "recentFiles".into(),
                serde_json::to_value(&list).map_err(|e| e.to_string())?,
            );
        }
        Ok(list)
    }

    pub fn clear_recent(&self, app: &AppHandle) -> Result<(), String> {
        let (path, _) = self.ensure_loaded(app)?;
        let next = update_at(&path, "recentFiles".into(), Value::Array(Vec::new()))?;
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        *guard = Some((path, next));
        Ok(())
    }

    pub fn opened_gds(&self, app: &AppHandle) -> Vec<OpenedGdsEntry> {
        match self.ensure_loaded(app) {
            Ok((_, values)) => opened_gds_from_values(&values),
            Err(_) => Vec::new(),
        }
    }

    pub fn record_opened_gds(
        &self,
        app: &AppHandle,
        entries: Vec<OpenedGdsEntry>,
    ) -> Result<Vec<OpenedGdsEntry>, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let list = push_opened_gds_at(&path, entries)?;
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        if let Some((_, values)) = guard.as_mut() {
            values.insert(
                "openedGds".into(),
                serde_json::to_value(&list).map_err(|e| e.to_string())?,
            );
        }
        Ok(list)
    }

    pub fn remove_opened_gds(
        &self,
        app: &AppHandle,
        target_path: &str,
    ) -> Result<Vec<OpenedGdsEntry>, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let list = remove_opened_gds_at(&path, target_path)?;
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        if let Some((_, values)) = guard.as_mut() {
            values.insert(
                "openedGds".into(),
                serde_json::to_value(&list).map_err(|e| e.to_string())?,
            );
        }
        Ok(list)
    }

    pub fn performance(&self, app: &AppHandle) -> PerformanceSettings {
        match self.ensure_loaded(app) {
            Ok((_, values)) => performance_from_values(&values),
            Err(_) => PerformanceSettings::default(),
        }
    }

    pub fn save_performance(
        &self,
        app: &AppHandle,
        perf: PerformanceSettings,
    ) -> Result<PerformanceSettings, String> {
        let clean = perf.sanitized();
        validate_cache_dir(clean.disk_cache_dir.as_deref())?;
        let (path, _) = self.ensure_loaded(app)?;
        let val = serde_json::to_value(&clean).map_err(|e| e.to_string())?;
        let next = update_at(&path, "performance".into(), val)?;
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        *guard = Some((path, next));
        Ok(clean)
    }

    pub fn resource_library(&self, app: &AppHandle) -> ResourceLibrary {
        match self.ensure_loaded(app) {
            Ok((_, values)) => resource_library_from_values(&values),
            Err(_) => ResourceLibrary::default(),
        }
    }

    fn cache_resource_library(&self, lib: &ResourceLibrary) -> Result<(), String> {
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        if let Some((_, values)) = guard.as_mut() {
            values.insert(
                "resourceLibrary".into(),
                serde_json::to_value(lib).map_err(|e| e.to_string())?,
            );
        }
        Ok(())
    }

    pub fn save_resource_library(
        &self,
        app: &AppHandle,
        library: ResourceLibrary,
    ) -> Result<ResourceLibrary, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let saved = save_resource_library_at(&path, library)?;
        self.cache_resource_library(&saved)?;
        Ok(saved)
    }

    pub fn add_resource_root(
        &self,
        app: &AppHandle,
        root_path: &str,
        label: Option<&str>,
        slots: Vec<String>,
    ) -> Result<ResourceLibrary, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let saved = add_resource_root_at(&path, root_path, label, slots)?;
        self.cache_resource_library(&saved)?;
        Ok(saved)
    }

    pub fn remove_resource_root(
        &self,
        app: &AppHandle,
        id_or_path: &str,
    ) -> Result<ResourceLibrary, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let saved = remove_resource_root_at(&path, id_or_path)?;
        self.cache_resource_library(&saved)?;
        Ok(saved)
    }

    pub fn add_search_path(
        &self,
        app: &AppHandle,
        dir_path: &str,
    ) -> Result<ResourceLibrary, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let saved = add_search_path_at(&path, dir_path)?;
        self.cache_resource_library(&saved)?;
        Ok(saved)
    }

    pub fn remove_search_path(
        &self,
        app: &AppHandle,
        dir_path: &str,
    ) -> Result<ResourceLibrary, String> {
        let (path, _) = self.ensure_loaded(app)?;
        let saved = remove_search_path_at(&path, dir_path)?;
        self.cache_resource_library(&saved)?;
        Ok(saved)
    }
}

#[tauri::command]
pub fn load_settings(app: AppHandle, state: State<'_, Settings>) -> Result<Value, String> {
    let (path, values) = state.ensure_loaded(&app)?;
    Ok(serde_json::json!({ "path": path, "values": sanitized_values(&values) }))
}

// Reject any accidental attempt to persist source texts or binary payloads.
pub const ALLOWED_KEYS: &[&str] = &[
    "recentFiles",
    "openedGds",
    "performance",
    "resourceLibrary",
    "uiTheme",
    "canvasTheme",
    "language",
    "gridSettings",
    "dimSettings",
    "colorScheme",
    "stylePreset",
    "layerOverrides",
    "layerShortcuts",
    "textFixedSize",
    "textSettings",
    "windowBounds",
];

pub fn is_allowed_key(key: &str) -> bool {
    ALLOWED_KEYS.contains(&key)
}

#[tauri::command]
pub fn save_setting(
    app: AppHandle,
    state: State<'_, Settings>,
    key: String,
    value: Value,
) -> Result<(), String> {
    if !is_allowed_key(key.as_str()) {
        return Err(format!("Unsupported setting key: {key}"));
    }
    let value = match key.as_str() {
        "recentFiles" => {
            serde_json::to_value(sanitize_recent_value(&value)).map_err(|e| e.to_string())?
        }
        "openedGds" => {
            serde_json::to_value(sanitize_opened_gds_value(&value)).map_err(|e| e.to_string())?
        }
        "performance" => {
            let clean = sanitize_performance_value(&value);
            validate_cache_dir(clean.disk_cache_dir.as_deref())?;
            serde_json::to_value(clean).map_err(|e| e.to_string())?
        }
        "resourceLibrary" => {
            let clean = sanitize_resource_library_value(&value);
            serde_json::to_value(clean).map_err(|e| e.to_string())?
        }
        _ => value,
    };
    let (path, _) = state.ensure_loaded(&app)?;
    let next = update_at(&path, key, value)?;
    let mut guard = state.0.lock().map_err(|e| e.to_string())?;
    *guard = Some((path, next));
    Ok(())
}

#[tauri::command]
pub fn clear_recent_files(app: AppHandle, state: State<'_, Settings>) -> Result<(), String> {
    state.clear_recent(&app)?;
    crate::menu::refresh_recent(&app, &[]);
    Ok(())
}

#[tauri::command]
pub fn list_opened_gds(
    app: AppHandle,
    state: State<'_, Settings>,
) -> Result<Vec<OpenedGdsEntry>, String> {
    Ok(state.opened_gds(&app))
}

#[tauri::command]
pub fn add_opened_gds(
    app: AppHandle,
    state: State<'_, Settings>,
    entries: Vec<OpenedGdsEntry>,
) -> Result<Vec<OpenedGdsEntry>, String> {
    state.record_opened_gds(&app, entries)
}

#[tauri::command]
pub fn remove_opened_gds(
    app: AppHandle,
    state: State<'_, Settings>,
    path: String,
) -> Result<Vec<OpenedGdsEntry>, String> {
    state.remove_opened_gds(&app, &path)
}

#[tauri::command]
pub fn get_performance_settings(
    app: AppHandle,
    state: State<'_, Settings>,
) -> Result<PerformanceSettings, String> {
    Ok(state.performance(&app))
}

#[tauri::command]
pub fn save_performance_settings(
    app: AppHandle,
    state: State<'_, Settings>,
    core: State<'_, crate::core_thread::Core>,
    settings: PerformanceSettings,
) -> Result<PerformanceSettings, String> {
    let saved = state.save_performance(&app, settings)?;
    core.set_performance(saved.clone());
    Ok(saved)
}

#[tauri::command]
pub fn get_resource_library(
    app: AppHandle,
    state: State<'_, Settings>,
) -> Result<ResourceLibrary, String> {
    Ok(state.resource_library(&app))
}

#[tauri::command]
pub fn save_resource_library(
    app: AppHandle,
    state: State<'_, Settings>,
    core: State<'_, crate::core_thread::Core>,
    library: ResourceLibrary,
) -> Result<ResourceLibrary, String> {
    let saved = state.save_resource_library(&app, library)?;
    core.set_resource_library(saved.clone());
    Ok(saved)
}

#[tauri::command]
pub fn add_resource_root(
    app: AppHandle,
    state: State<'_, Settings>,
    core: State<'_, crate::core_thread::Core>,
    path: String,
    label: Option<String>,
    slots: Option<Vec<String>>,
) -> Result<ResourceLibrary, String> {
    let saved = state.add_resource_root(&app, &path, label.as_deref(), slots.unwrap_or_default())?;
    core.set_resource_library(saved.clone());
    Ok(saved)
}

#[tauri::command]
pub fn remove_resource_root(
    app: AppHandle,
    state: State<'_, Settings>,
    core: State<'_, crate::core_thread::Core>,
    id_or_path: String,
) -> Result<ResourceLibrary, String> {
    let saved = state.remove_resource_root(&app, &id_or_path)?;
    core.set_resource_library(saved.clone());
    Ok(saved)
}

#[tauri::command]
pub fn add_search_path(
    app: AppHandle,
    state: State<'_, Settings>,
    core: State<'_, crate::core_thread::Core>,
    path: String,
) -> Result<ResourceLibrary, String> {
    let saved = state.add_search_path(&app, &path)?;
    core.set_resource_library(saved.clone());
    Ok(saved)
}

#[tauri::command]
pub fn remove_search_path(
    app: AppHandle,
    state: State<'_, Settings>,
    core: State<'_, crate::core_thread::Core>,
    path: String,
) -> Result<ResourceLibrary, String> {
    let saved = state.remove_search_path(&app, &path)?;
    core.set_resource_library(saved.clone());
    Ok(saved)
}

#[tauri::command]
pub fn gds_cache_stats(
    app: AppHandle,
    state: State<'_, Settings>,
) -> Result<GdsCacheStats, String> {
    let perf = state.performance(&app);
    let default_dir = default_cache_dir(&app)?;
    let dir = resolved_cache_dir(&app, &perf)?;
    Ok(cache_stats_at(&dir, &default_dir, perf.disk_cache_max_mb))
}

#[tauri::command]
pub fn gds_cache_clear(
    app: AppHandle,
    state: State<'_, Settings>,
) -> Result<GdsCacheStats, String> {
    let perf = state.performance(&app);
    let default_dir = default_cache_dir(&app)?;
    let dir = resolved_cache_dir(&app, &perf)?;
    let _ = clear_cache_at(&dir)?;
    Ok(cache_stats_at(&dir, &default_dir, perf.disk_cache_max_mb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn rgba_performance_roundtrip() {
        assert_eq!(default_precision(), 254);
        for (old, expected) in [(0, 1), (2, 1), (8, 16), (255, 64)] {
            assert_eq!(
                sanitize_performance_value(&serde_json::json!({"precisionPx":old})).precision_px,
                expected
            );
        }
        for (mode, precision) in [
            ("auto", 254),
            ("vectors", 16),
            ("cached", 64),
            ("direct", 1),
        ] {
            let perf = sanitize_performance_value(
                &serde_json::json!({"engineMode":mode,"precisionPx":precision}),
            );
            assert_eq!(perf.precision_px, precision);
            assert_eq!(perf.engine_mode, mode);
            assert_eq!(
                sanitize_performance_value(&serde_json::to_value(&perf).unwrap()),
                perf
            );
        }
        assert_eq!(
            sanitize_performance_value(
                &serde_json::json!({"engineMode":"invalid","precisionPx":9})
            ),
            PerformanceSettings::default()
        );
    }

    fn temp_settings_path(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "laylark-settings-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        (dir, path)
    }

    #[test]
    fn settings_json_roundtrip_and_recent_dedup() {
        let (dir, path) = temp_settings_path("roundtrip");
        assert!(load_from(&path).unwrap().is_empty());

        let updated = update_at(&path, "uiTheme".into(), Value::String("light".into())).unwrap();
        assert_eq!(updated["uiTheme"], "light");
        assert_eq!(load_from(&path).unwrap()["uiTheme"], "light");

        let e1 = RecentEntry {
            path: "/tmp/a.lyk".into(),
            display_name: "a.lyk".into(),
            kind: "file".into(),
            entry_name: None,
        };
        let e2 = RecentEntry {
            path: "/tmp/b/eval-config.json".into(),
            display_name: "b".into(),
            kind: "config".into(),
            entry_name: Some("sky_ota2".into()),
        };
        push_recent_at(&path, e1.clone()).unwrap();
        push_recent_at(&path, e2.clone()).unwrap();
        let list = push_recent_at(&path, e1.clone()).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], e1);
        assert_eq!(list[1], e2);

        let loaded = load_from(&path).unwrap();
        assert_eq!(recent_from_values(&loaded), list);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_settings_file_is_reported_and_preserved_untouched() {
        let (dir, path) = temp_settings_path("corrupt");
        for bad in ["{not valid json", "[1, 2, 3]", "\"just-a-string\""] {
            fs::write(&path, bad).unwrap();
            assert!(load_from(&path).is_err());
            assert!(update_at(&path, "uiTheme".into(), Value::String("dark".into())).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_recent_files_entries_are_sanitized_without_breaking_startup() {
        let (dir, path) = temp_settings_path("malformed-recent");
        let raw = r#"{"recentFiles":[null, 123, "", {}, {"path":""}, "C:\\ok.lyk", {"path":"C:\\ok.lyk"}, {"path":"D:\\ws\\eval-config.json","entryName":"sky"}]}"#;
        fs::write(&path, raw).unwrap();

        let loaded = load_from(&path).expect("valid JSON object must load");
        let recent = recent_from_values(&loaded);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].path, r"C:\ok.lyk");
        assert_eq!(recent[0].display_name, "ok.lyk");
        assert_eq!(recent[0].kind, "file");
        assert_eq!(recent[1].path, r"D:\ws\eval-config.json");
        assert_eq!(recent[1].kind, "config");
        assert_eq!(recent[1].entry_name.as_deref(), Some("sky"));

        let sanitized = sanitized_values(&loaded);
        let arr = sanitized["recentFiles"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["path"], r"C:\ok.lyk");
        // Reading settings must never mutate the user's file on disk.
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);

        // Exact minimal case from review: {"recentFiles":[null, 123, "", "C:\\ok.lyk"]}
        fs::write(&path, r#"{"recentFiles":[null, 123, "", "C:\\ok.lyk"]}"#).unwrap();
        let loaded2 = load_from(&path).unwrap();
        let recent2 = recent_from_values(&loaded2);
        assert_eq!(recent2.len(), 1);
        assert_eq!(recent2[0].path, r"C:\ok.lyk");
        assert_eq!(recent2[0].display_name, "ok.lyk");

        // Cross-platform separator handling for both Windows and POSIX paths.
        assert_eq!(infer_display_name(r"C:\ok.lyk"), "ok.lyk");
        assert_eq!(infer_display_name(r"D:\ws\eval-config.json"), "eval-config.json");
        assert_eq!(infer_display_name("/tmp/design/top.gds"), "top.gds");
        assert_eq!(infer_display_name("/tmp/workspace/"), "workspace");
        assert_eq!(infer_display_name(r"C:\dir\sub\"), "sub");
        assert_eq!(infer_display_name("plain.lyk"), "plain.lyk");
        assert_eq!(infer_display_name(r"C:\"), r"C:\");
        assert_eq!(infer_display_name("/"), "/");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn allowed_keys_include_dimming_and_layer_style_preferences_and_reject_design_data() {
        for key in [
            "dimSettings",
            "stylePreset",
            "layerOverrides",
            "layerShortcuts",
            "gridSettings",
            "colorScheme",
            "uiTheme",
            "canvasTheme",
            "language",
            "recentFiles",
            "windowBounds",
        ] {
            assert!(is_allowed_key(key), "expected {key} to be allowed");
        }
        for rejected in ["sourceCode", "gdsBytes", "record", "manifest", ""] {
            assert!(
                !is_allowed_key(rejected),
                "expected {rejected} to be rejected"
            );
        }

        let (dir, path) = temp_settings_path("dim-and-layer-prefs");
        let dim = serde_json::json!({ "onSelect": false, "onInPlace": true, "mode": "grayscale" });
        update_at(&path, "dimSettings".into(), dim.clone()).unwrap();
        update_at(&path, "stylePreset".into(), Value::String("stipple".into())).unwrap();
        let overrides = serde_json::json!({ "68/20": { "fill": "#FF4D6D" } });
        update_at(&path, "layerOverrides".into(), overrides.clone()).unwrap();
        let shortcuts = serde_json::json!({ "68/20": "M" });
        update_at(&path, "layerShortcuts".into(), shortcuts.clone()).unwrap();
        assert!(is_allowed_key("textFixedSize"));
        update_at(&path, "textFixedSize".into(), Value::Bool(true)).unwrap();
        assert!(is_allowed_key("textSettings"));
        let text_settings = serde_json::json!({
            "fontMode": "stick",
            "customFont": "",
            "defaultSizeUm": 1.5,
            "fixedSizePx": 13
        });
        update_at(&path, "textSettings".into(), text_settings.clone()).unwrap();

        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded["dimSettings"], dim);
        assert_eq!(loaded["stylePreset"], "stipple");
        assert_eq!(loaded["layerOverrides"], overrides);
        assert_eq!(loaded["layerShortcuts"], shortcuts);
        assert_eq!(loaded["textFixedSize"], Value::Bool(true));
        assert_eq!(loaded["textSettings"], text_settings);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gds_recent_entries_roundtrip_and_infer_kind() {
        let (dir, path) = temp_settings_path("gds-recent");
        let gds = RecentEntry {
            path: r"D:\mpw\chip.gds".into(),
            display_name: "chip.gds".into(),
            kind: "gds".into(),
            entry_name: None,
        };
        let list = push_recent_at(&path, gds.clone()).unwrap();
        assert_eq!(list, vec![gds.clone()]);
        let loaded = load_from(&path).unwrap();
        assert_eq!(recent_from_values(&loaded), vec![gds]);

        let raw = serde_json::json!([
            r"D:\a\top.gds",
            r"D:\a\macro.GDSII",
            r"D:\a\pad.gds2",
            { "path": r"D:\a\custom", "kind": "gds", "displayName": "custom" }
        ]);
        let sanitized = sanitize_recent_value(&raw);
        assert_eq!(sanitized.len(), 4);
        assert!(sanitized.iter().all(|e| e.kind == "gds"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn opened_gds_persists_dedups_merges_metadata_caps_and_removes() {
        let (dir, path) = temp_settings_path("opened-gds");
        assert!(is_allowed_key("openedGds"));
        assert!(is_allowed_key("performance"));

        let list1 = push_opened_gds_at(
            &path,
            vec![
                OpenedGdsEntry {
                    path: r"D:\mpw\chip_a.gds".into(),
                    display_name: "chip_a.gds".into(),
                    path_key: None,
                    bytes: Some(1024),
                    structures: None,
                    layers: None,
                    roots: None,
                },
                OpenedGdsEntry {
                    path: r"D:\mpw\chip_b.gds".into(),
                    display_name: "chip_b.gds".into(),
                    path_key: None,
                    bytes: Some(2048),
                    structures: Some(12),
                    layers: Some(5),
                    roots: Some(vec!["TOP_B".into()]),
                },
            ],
        )
        .unwrap();
        assert_eq!(list1.len(), 2);
        assert_eq!(list1[0].display_name, "chip_a.gds");
        assert_eq!(list1[1].display_name, "chip_b.gds");

        // Re-adding chip_a updates metadata in-place without reordering or duplicating.
        let list2 = push_opened_gds_at(
            &path,
            vec![OpenedGdsEntry {
                path: r"D:\mpw\chip_a.gds".into(),
                display_name: "chip_a.gds".into(),
                path_key: None,
                bytes: None,
                structures: Some(42),
                layers: Some(9),
                roots: Some(vec!["TOP_A".to_string()]),
            }],
        )
        .unwrap();
        assert_eq!(list2.len(), 2);
        assert_eq!(list2[0].bytes, Some(1024));
        assert_eq!(list2[0].structures, Some(42));
        assert_eq!(list2[0].layers, Some(9));
        assert_eq!(list2[0].roots.as_deref(), Some(&["TOP_A".to_string()][..]));

        let after_remove = remove_opened_gds_at(&path, r"D:\mpw\chip_a.gds").unwrap();
        assert_eq!(after_remove.len(), 1);
        assert_eq!(after_remove[0].display_name, "chip_b.gds");

        // Cap at MAX_OPENED_GDS (32).
        let many: Vec<OpenedGdsEntry> = (0..40)
            .map(|i| OpenedGdsEntry {
                path: format!(r"D:\mpw\g{i}.gds"),
                display_name: format!("g{i}.gds"),
                path_key: None,
                bytes: Some(i as u64),
                structures: None,
                layers: None,
                roots: None,
            })
            .collect();
        let capped = push_opened_gds_at(&path, many).unwrap();
        assert_eq!(capped.len(), MAX_OPENED_GDS);
        assert_eq!(capped.last().unwrap().display_name, "g39.gds");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vector_threshold_roundtrip_and_legacy_defaults() {
        let mut legacy = serde_json::to_value(PerformanceSettings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("vectorAutoThreshold");
        let old: PerformanceSettings = serde_json::from_value(legacy).unwrap();
        assert_eq!(old.vector_auto_threshold, 100_000);
        for (n, expected) in [(0, 1000), (321_000, 321_000), (90_000_000, 50_000_000)] {
            let settings =
                sanitize_performance_value(&serde_json::json!({"vectorAutoThreshold":n}));
            assert_eq!(settings.vector_auto_threshold, expected);
            let wire = serde_json::to_value(&settings).unwrap();
            assert_eq!(
                serde_json::from_value::<PerformanceSettings>(wire).unwrap(),
                settings
            );
        }
    }

    #[test]
    fn auto_workers_leave_compositor_headroom() {
        let mut perf = PerformanceSettings::default();
        perf.workers = 0;
        let cores = cpu_cores() as usize;
        let expected = match cores {
            6.. => 4,
            n @ 3.. => (n - 1).min(4),
            _ => 1,
        };
        assert_eq!(perf.effective_workers(), expected);
        perf.workers = 31;
        assert_eq!(perf.effective_workers(), 31);
    }

    #[test]
    fn performance_settings_clamp_bounds_and_llcache_stats_clear_safely() {
        let (dir, path) = temp_settings_path("perf-cache");

        assert_eq!(
            performance_from_values(&Values::new()).memory_limit_mb,
            1024
        );
        for mb in [512, 4096] {
            update_at(
                &path,
                "performance".into(),
                serde_json::json!({"memoryLimitMb": mb}),
            )
            .unwrap();
            assert_eq!(
                performance_from_values(&load_from(&path).unwrap()).memory_limit_mb,
                mb
            );
        }

        // Out-of-range values clamp safely.
        let raw = serde_json::json!({
            "memoryLimitMb": 16,
            "pageCacheMb": 9999,
            "workers": 999,
            "diskCacheEnabled": false,
            "diskCacheDir": "   ",
            "diskCacheMaxMb": 100
        });
        let clamped = sanitize_performance_value(&raw);
        assert_eq!(clamped.memory_limit_mb, MIN_MEMORY_LIMIT_MB);
        assert_eq!(clamped.page_cache_mb, MAX_PAGE_CACHE_MB);
        assert_eq!(clamped.workers, MAX_WORKERS);
        assert!(!clamped.disk_cache_enabled);
        assert_eq!(clamped.disk_cache_dir, None);
        assert_eq!(clamped.disk_cache_max_mb, MIN_DISK_CACHE_MAX_MB);

        update_at(
            &path,
            "performance".into(),
            serde_json::to_value(&clamped).unwrap(),
        )
        .unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(performance_from_values(&loaded), clamped);

        // Cache stats and clear delegate to laylark_serve::gds_cache_* (64-hex *.llcache only).
        let cache_dir = dir.join("gds-index");
        fs::create_dir_all(&cache_dir).unwrap();
        let h1 = format!("{}.llcache", "a".repeat(64));
        let h2 = format!("{}.llcache", "b".repeat(64));
        fs::write(cache_dir.join(&h1), vec![1u8; 4096]).unwrap();
        fs::write(cache_dir.join(&h2), vec![2u8; 8192]).unwrap();
        fs::write(cache_dir.join("keep-me.txt"), b"important").unwrap();

        let stats = cache_stats_at(&cache_dir, &cache_dir, 2048);
        assert_eq!(stats.entry_count, 2);
        assert_eq!(stats.used_bytes, 4096 + 8192);
        assert_eq!(stats.max_bytes, 2048 * 1024 * 1024);
        assert!(stats.cpu_cores >= 1);

        let removed = clear_cache_at(&cache_dir).unwrap();
        assert_eq!(removed, 2);
        assert!(!cache_dir.join(&h1).exists());
        assert!(!cache_dir.join(&h2).exists());
        assert!(
            cache_dir.join("keep-me.txt").exists(),
            "clear_cache_at must never delete non-.llcache user files"
        );
        let stats_after = cache_stats_at(&cache_dir, &cache_dir, 2048);
        assert_eq!(stats_after.entry_count, 0);
        assert_eq!(stats_after.used_bytes, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_r1_path_normalization_and_cache_dir_validation() {
        // P2 #11: Windows alias dedup vs POSIX case-sensitivity.
        let win_a = normalize_path_key_for(r"C:/Projects/Chip/../Chip/Top.GDS", true);
        let win_b = normalize_path_key_for(r"\\?\c:\projects\chip\top.gds", true);
        let win_c = normalize_path_key_for(r"C:\PROJECTS\.\Chip\top.gds", true);
        assert_eq!(win_a, r"c:\projects\chip\top.gds");
        assert_eq!(win_a, win_b);
        assert_eq!(win_a, win_c);

        let posix_upper = normalize_path_key_for("/tmp/work/../work/Chip.gds", false);
        let posix_lower = normalize_path_key_for("/tmp/work/chip.gds", false);
        assert_eq!(posix_upper, "/tmp/work/Chip.gds");
        assert_eq!(posix_lower, "/tmp/work/chip.gds");
        assert_ne!(
            posix_upper, posix_lower,
            "POSIX paths must remain case-sensitive"
        );

        // P2 #5: Windows Unicode case folding matches JS toLowerCase() & NTFS (e.g. Ä -> ä),
        // while POSIX remains strictly case-sensitive for Unicode too.
        let win_uni_upper = normalize_path_key_for(r"C:\Ä.gds", true);
        let win_uni_lower = normalize_path_key_for(r"C:/ä.GDS", true);
        assert_eq!(win_uni_upper, r"c:\ä.gds");
        assert_eq!(win_uni_upper, win_uni_lower);
        let posix_uni_upper = normalize_path_key_for("/tmp/Ä.gds", false);
        let posix_uni_lower = normalize_path_key_for("/tmp/ä.gds", false);
        assert_ne!(posix_uni_upper, posix_uni_lower);

        // P2 #9: validate_cache_dir rejects existing files and accepts writable directories.
        let (dir, _) = temp_settings_path("validate-cache-dir");
        let file_path = dir.join("not-a-dir.txt");
        fs::write(&file_path, b"hello").unwrap();
        let file_err = validate_cache_dir(Some(file_path.to_str().unwrap())).unwrap_err();
        assert!(
            file_err.contains("existing file"),
            "Expected existing-file error, got: {file_err}"
        );
        let good_sub = dir.join("nested").join("cache");
        validate_cache_dir(Some(good_sub.to_str().unwrap())).expect("writable nested cache dir ok");
        assert!(good_sub.is_dir());
        validate_cache_dir(None).expect("None (default) always valid");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resource_library_persistence_dedup_and_backward_compat() {
        let (dir, path) = temp_settings_path("resource-library");
        // Missing field in legacy settings.json defaults cleanly to empty library.
        update_at(&path, "uiTheme".into(), Value::String("dark".into())).unwrap();
        let legacy = load_from(&path).unwrap();
        assert_eq!(resource_library_from_values(&legacy), ResourceLibrary::default());

        let pdk_dir = dir.join("mock_pdk");
        let lib_dir = dir.join("demo_lib");
        let sp_dir = dir.join("netlists");
        fs::create_dir_all(&pdk_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();
        fs::create_dir_all(&sp_dir).unwrap();

        let lib = add_resource_root_at(
            &path,
            pdk_dir.to_str().unwrap(),
            Some("Mock PDK"),
            vec!["@pdk".into(), "pdk".into(), "invalid/slot".into()],
        )
        .unwrap();
        assert_eq!(lib.roots.len(), 1);
        assert_eq!(lib.roots[0].label, "Mock PDK");
        assert_eq!(lib.roots[0].slots, vec!["pdk"]);

        // Re-adding same path deduplicates and merges slot hints.
        let lib = add_resource_root_at(
            &path,
            pdk_dir.to_str().unwrap(),
            None,
            vec!["stdcell".into()],
        )
        .unwrap();
        assert_eq!(lib.roots.len(), 1);
        assert_eq!(lib.roots[0].slots, vec!["pdk", "stdcell"]);

        let lib = add_resource_root_at(&path, lib_dir.to_str().unwrap(), None, vec![]).unwrap();
        assert_eq!(lib.roots.len(), 2);

        let lib = add_search_path_at(&path, sp_dir.to_str().unwrap()).unwrap();
        assert_eq!(lib.search_paths.len(), 1);
        // Duplicate search path is ignored.
        let lib = add_search_path_at(&path, sp_dir.to_str().unwrap()).unwrap();
        assert_eq!(lib.search_paths.len(), 1);

        // Removing by id or path (including non-canonical forms like `..` / short paths / symlinks)
        // works and preserves unrelated settings keys; stale deleted paths can still be removed.
        let first_id = lib.roots[0].id.clone();
        let lib = remove_resource_root_at(&path, &first_id).unwrap();
        assert_eq!(lib.roots.len(), 1);
        let non_canon_sp = pdk_dir.join("..").join("netlists");
        let lib = remove_search_path_at(&path, non_canon_sp.to_str().unwrap()).unwrap();
        assert!(lib.search_paths.is_empty());

        // Stale (already-deleted) search path can still be removed by its stored string.
        let stale_dir = dir.join("ephemeral_sp");
        fs::create_dir_all(&stale_dir).unwrap();
        let lib = add_search_path_at(&path, stale_dir.to_str().unwrap()).unwrap();
        assert_eq!(lib.search_paths.len(), 1);
        let stored_stale = lib.search_paths[0].clone();
        fs::remove_dir_all(&stale_dir).unwrap();
        let lib = remove_search_path_at(&path, &stored_stale).unwrap();
        assert!(lib.search_paths.is_empty());

        // Removing a root by non-canonical path also matches its canonicalized stored path.
        let non_canon_lib = pdk_dir.join("..").join("demo_lib");
        let lib = remove_resource_root_at(&path, non_canon_lib.to_str().unwrap()).unwrap();
        assert!(lib.roots.is_empty());
        let lib = add_resource_root_at(&path, lib_dir.to_str().unwrap(), None, vec![]).unwrap();
        assert_eq!(lib.roots.len(), 1);

        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded["uiTheme"], "dark");
        assert_eq!(resource_library_from_values(&loaded).roots.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
