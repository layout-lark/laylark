//! Unified Viewer assembly state isomorphic to `laylark.eval_config` 0.2.
//!
//! Enforces the three core assembly invariants:
//! 1. Explicit manifests (`eval-config.json` and `workspace-envelope.json`) always win and
//!    their bound `@slot` mounts, `netlist_map` entries, and sealed directories are immutable.
//! 2. `@slot` mounts (e.g. `@pdk`) are NEVER auto-bound from the global Resource Library;
//!    registered roots are surfaced solely as manual one-click candidates.
//! 3. `PATH` search paths append after explicit `gds_search_paths` for external GDS and
//!    resolve unmapped logical netlists via Spec 14.6.1 physical-file deduplication
//!    (1 unique hit -> source `"path"`, 0 hits -> non-blocking missing-netlist tolerance,
//!    >=2 distinct physical files -> candidate disambiguation without silent guessing).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use laylark_host::{Entry, Host, RootKind, VPath};
use laylark_host_fs::FsHost;
use serde_json::{Map, Value, json};

use crate::core_thread::CoreError;
use crate::settings::{ResourceLibrary, same_path};
use crate::source_only::{
    DeclaredNetlist, extract_entry_netlists_for, extract_load_refs, read_regular_utf8_file,
    resolve_netlist_file, resolve_relative_safe, valid_mount_key, valid_mount_slot,
    valid_netlist_name,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssemblyKind {
    File,
    Config,
    Envelope,
    MultiFileFolder,
    Clipboard,
}

impl AssemblyKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Config => "config",
            Self::Envelope => "envelope",
            Self::MultiFileFolder => "folder",
            Self::Clipboard => "clipboard",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ManifestNetlist {
    pub path: String,
    pub roots: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ManifestAssembly {
    pub kind: AssemblyKind,
    pub base_dir: Option<PathBuf>,
    pub entry_root: String,
    pub entry_file: String,
    pub entry_name: Option<String>,
    pub single_cell: bool,
    pub manifest_roots: BTreeMap<String, String>,
    pub manifest_mounts: BTreeMap<String, BTreeMap<String, String>>,
    pub manifest_netlists: BTreeMap<String, ManifestNetlist>,
    pub manifest_gds_search_paths: Vec<String>,
    pub raw_config: Option<Value>,
}

impl ManifestAssembly {
    pub(crate) fn for_file(
        entry: &Path,
        workspace_root: Option<&Path>,
        entry_name: Option<String>,
        clipboard: bool,
    ) -> Self {
        let base_dir = workspace_root
            .map(Path::to_path_buf)
            .or_else(|| entry.parent().map(Path::to_path_buf));
        let entry_file = base_dir
            .as_ref()
            .and_then(|root| entry.strip_prefix(root).ok())
            .and_then(|p| p.to_str())
            .map(|s| s.replace(std::path::MAIN_SEPARATOR, "/"))
            .unwrap_or_else(|| {
                entry
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "main.lyk".to_owned())
            });
        let mut manifest_roots = BTreeMap::new();
        if let Some(dir) = &base_dir {
            manifest_roots.insert("workspace".into(), dir.to_string_lossy().into_owned());
        }
        Self {
            kind: if clipboard {
                AssemblyKind::Clipboard
            } else {
                AssemblyKind::File
            },
            base_dir,
            entry_root: "workspace".into(),
            entry_file,
            entry_name,
            single_cell: false,
            manifest_roots,
            manifest_mounts: BTreeMap::new(),
            manifest_netlists: BTreeMap::new(),
            manifest_gds_search_paths: Vec::new(),
            raw_config: None,
        }
    }

    pub(crate) fn for_multi_folder(folder: &Path) -> Self {
        Self {
            kind: AssemblyKind::MultiFileFolder,
            base_dir: Some(folder.to_path_buf()),
            entry_root: "workspace".into(),
            entry_file: String::new(),
            entry_name: None,
            single_cell: false,
            manifest_roots: BTreeMap::new(),
            manifest_mounts: BTreeMap::new(),
            manifest_netlists: BTreeMap::new(),
            manifest_gds_search_paths: Vec::new(),
            raw_config: None,
        }
    }

    pub(crate) fn from_eval_config_value(
        kind: AssemblyKind,
        base_dir: Option<PathBuf>,
        parsed: &Value,
        entry_override: Option<String>,
    ) -> Self {
        let single_cell_obj = parsed.get("single_cell").and_then(Value::as_object);
        let single_cell = single_cell_obj.is_some();
        let entry_root = single_cell_obj
            .and_then(|sc| sc.get("root").and_then(Value::as_str))
            .or_else(|| parsed.get("entry_root").and_then(Value::as_str))
            .unwrap_or("workspace")
            .to_owned();
        let entry_file = single_cell_obj
            .and_then(|sc| sc.get("file").and_then(Value::as_str))
            .or_else(|| parsed.get("entry_file").and_then(Value::as_str))
            .unwrap_or("")
            .to_owned();
        let entry_name = entry_override.or_else(|| {
            if single_cell {
                None
            } else {
                parsed
                    .get("entry_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }
        });

        let mut manifest_roots = BTreeMap::new();
        let mut manifest_mounts: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        if let Some(roots) = parsed.get("roots").and_then(Value::as_object) {
            for (rid, rval) in roots {
                if let Some(p) = rval.get("path").and_then(Value::as_str) {
                    manifest_roots.insert(rid.clone(), p.to_owned());
                }
                if let Some(mounts) = rval.get("mounts").and_then(Value::as_object) {
                    let mut slots = BTreeMap::new();
                    for (slot, target) in mounts {
                        if let Some(t) = target.as_str() {
                            slots.insert(slot.clone(), t.to_owned());
                        }
                    }
                    if !slots.is_empty() {
                        manifest_mounts.insert(rid.clone(), slots);
                    }
                }
            }
        }

        let mut manifest_netlists = BTreeMap::new();
        if let Some(nm) = parsed.get("netlist_map").and_then(Value::as_object) {
            for (name, val) in nm {
                let path = val
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let roots = val
                    .get("roots")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                manifest_netlists.insert(name.clone(), ManifestNetlist { path, roots });
            }
        }

        let manifest_gds_search_paths = parsed
            .get("gds_search_paths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        Self {
            kind,
            base_dir,
            entry_root,
            entry_file,
            entry_name,
            single_cell,
            manifest_roots,
            manifest_mounts,
            manifest_netlists,
            manifest_gds_search_paths,
            raw_config: Some(parsed.clone()),
        }
    }

    pub(crate) fn from_config_file(
        file: &Path,
        entry_override: Option<String>,
    ) -> Self {
        let base_dir = file.parent().map(Path::to_path_buf);
        if let Ok((text, _, _)) = read_regular_utf8_file(file)
            && let Ok(parsed) = serde_json::from_str::<Value>(&text)
        {
            return Self::from_eval_config_value(
                AssemblyKind::Config,
                base_dir,
                &parsed,
                entry_override,
            );
        }
        Self {
            kind: AssemblyKind::Config,
            base_dir,
            entry_root: "workspace".into(),
            entry_file: String::new(),
            entry_name: entry_override,
            single_cell: false,
            manifest_roots: BTreeMap::new(),
            manifest_mounts: BTreeMap::new(),
            manifest_netlists: BTreeMap::new(),
            manifest_gds_search_paths: Vec::new(),
            raw_config: None,
        }
    }

    pub(crate) fn from_envelope_bytes(bytes: &[u8]) -> Self {
        if let Ok(parsed) = serde_json::from_slice::<Value>(bytes) {
            let eval_cfg = match parsed.get("eval_config") {
                Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
                Some(v @ Value::Object(_)) => Some(v.clone()),
                _ => None,
            };
            if let Some(cfg) = eval_cfg {
                return Self::from_eval_config_value(AssemblyKind::Envelope, None, &cfg, None);
            }
        }
        Self {
            kind: AssemblyKind::Envelope,
            base_dir: None,
            entry_root: "workspace".into(),
            entry_file: String::new(),
            entry_name: None,
            single_cell: false,
            manifest_roots: BTreeMap::new(),
            manifest_mounts: BTreeMap::new(),
            manifest_netlists: BTreeMap::new(),
            manifest_gds_search_paths: Vec::new(),
            raw_config: None,
        }
    }

    pub(crate) fn can_patch_mounts(&self) -> bool {
        matches!(
            self.kind,
            AssemblyKind::File | AssemblyKind::Config | AssemblyKind::Envelope
        )
    }

    pub(crate) fn can_patch_netlists(&self) -> bool {
        matches!(
            self.kind,
            AssemblyKind::File | AssemblyKind::Config | AssemblyKind::Envelope
        )
    }

    pub(crate) fn can_export_config(&self) -> bool {
        matches!(self.kind, AssemblyKind::File | AssemblyKind::Config)
    }

    pub(crate) fn resolve_slot_key<'a>(&'a self, key: &'a str) -> (&'a str, &'a str) {
        match key.split_once(':') {
            Some((caller, slot)) => (caller, slot),
            None => (self.entry_root.as_str(), key),
        }
    }

    pub(crate) fn is_slot_manifest_bound(&self, caller_root: &str, slot: &str) -> bool {
        self.manifest_mounts
            .get(caller_root)
            .is_some_and(|m| m.contains_key(slot))
    }

    pub(crate) fn is_netlist_manifest_bound(&self, name: &str) -> bool {
        self.manifest_netlists.contains_key(name)
    }

    /// Directory containing the entry root's workspace files on disk (for checking whether
    /// a declared netlist already exists locally before consulting `PATH`).
    pub(crate) fn entry_root_disk_dir(&self) -> Option<PathBuf> {
        match self.kind {
            AssemblyKind::File | AssemblyKind::Clipboard => self.base_dir.clone(),
            AssemblyKind::Config => {
                let cfg_dir = self.base_dir.as_ref()?;
                let raw = self.manifest_roots.get(&self.entry_root)?;
                let joined = if Path::new(raw).is_absolute() {
                    PathBuf::from(raw)
                } else {
                    cfg_dir.join(raw)
                };
                laylark_serve::resolve_grant(&joined).ok()
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SessionAssembly {
    pub manual_mounts: BTreeMap<String, PathBuf>,
    pub manual_netlists: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AssemblyPatch {
    pub mounts: BTreeMap<String, Option<PathBuf>>,
    pub netlist_map: BTreeMap<String, Option<PathBuf>>,
    pub refresh_library: bool,
}

impl AssemblyPatch {
    pub(crate) fn parse(body: &[u8]) -> Result<Self, CoreError> {
        let parsed: Value = serde_json::from_slice(body)
            .map_err(|_| CoreError::simple(400, "Invalid assembly patch JSON."))?;
        let obj = parsed
            .as_object()
            .ok_or_else(|| CoreError::simple(400, "Assembly patch must be a JSON object."))?;
        let mut out = Self::default();
        if let Some(v) = obj.get("refresh_library") {
            out.refresh_library = v.as_bool().ok_or_else(|| {
                CoreError::simple(400, "refresh_library must be a boolean.")
            })?;
        }
        if let Some(mounts_val) = obj.get("mounts") {
            let map = mounts_val
                .as_object()
                .ok_or_else(|| CoreError::simple(400, "mounts must be a JSON object."))?;
            for (slot, val) in map {
                if !valid_mount_key(slot) {
                    return Err(CoreError::simple(400, format!("Invalid mount slot: {slot}")));
                }
                let dir = match val {
                    Value::Null => None,
                    Value::String(s) if !s.trim().is_empty() => Some(PathBuf::from(s.trim())),
                    _ => {
                        return Err(CoreError::simple(
                            400,
                            format!("Mount path for '{slot}' must be a non-empty string or null."),
                        ));
                    }
                };
                out.mounts.insert(slot.clone(), dir);
            }
        }
        if let Some(nl_val) = obj.get("netlist_map") {
            let map = nl_val
                .as_object()
                .ok_or_else(|| CoreError::simple(400, "netlist_map must be a JSON object."))?;
            for (name, val) in map {
                if !valid_netlist_name(name) {
                    return Err(CoreError::simple(400, format!("Invalid netlist name: {name}")));
                }
                let file = match val {
                    Value::Null => None,
                    Value::String(s) if !s.trim().is_empty() => Some(PathBuf::from(s.trim())),
                    _ => {
                        return Err(CoreError::simple(
                            400,
                            format!(
                                "Netlist path for '{name}' must be a non-empty string or null."
                            ),
                        ));
                    }
                };
                out.netlist_map.insert(name.clone(), file);
            }
        }
        Ok(out)
    }
}

impl SessionAssembly {
    pub(crate) fn apply_patch(
        &self,
        manifest: &ManifestAssembly,
        patch: &AssemblyPatch,
    ) -> Result<Self, CoreError> {
        if !patch.mounts.is_empty() && !manifest.can_patch_mounts() {
            return Err(CoreError::simple(
                403,
                "Mounting directories is not supported for this read-only session.",
            ));
        }
        if !patch.netlist_map.is_empty() && !manifest.can_patch_netlists() {
            return Err(CoreError::simple(
                403,
                "Mapping netlist files is not supported for this read-only session.",
            ));
        }

        let mut next = self.clone();
        for (key, dir_opt) in &patch.mounts {
            let (caller, slot) = manifest.resolve_slot_key(key);
            if !valid_mount_slot(slot) {
                return Err(CoreError::simple(400, format!("Invalid mount slot: {key}")));
            }
            if manifest.is_slot_manifest_bound(caller, slot) {
                return Err(CoreError::simple(
                    400,
                    format!("Cannot override manifest-bound slot '{caller}:{slot}'."),
                ));
            }
            let normalized_key = if caller == manifest.entry_root {
                slot.to_owned()
            } else {
                format!("{caller}:{slot}")
            };
            if let Some(dir) = dir_opt {
                let resolved = laylark_serve::resolve_grant(dir).map_err(|e| {
                    CoreError::simple(
                        400,
                        format!("Cannot mount directory {}: {e}", dir.display()),
                    )
                })?;
                // Avoid duplicate unqualified vs qualified entries for entry_root.
                if caller == manifest.entry_root {
                    next.manual_mounts.remove(&format!("{caller}:{slot}"));
                }
                next.manual_mounts.insert(normalized_key, resolved);
            } else {
                next.manual_mounts.remove(&normalized_key);
                if caller == manifest.entry_root {
                    next.manual_mounts.remove(&format!("{caller}:{slot}"));
                }
            }
        }

        for (name, file_opt) in &patch.netlist_map {
            if manifest.is_netlist_manifest_bound(name) {
                return Err(CoreError::simple(
                    400,
                    format!("Cannot override manifest-bound netlist '{name}'."),
                ));
            }
            if let Some(file) = file_opt {
                let resolved = resolve_netlist_file(file).map_err(|e| {
                    CoreError::simple(
                        400,
                        format!("Cannot map netlist file {}: {e}", file.display()),
                    )
                })?;
                next.manual_netlists.insert(name.clone(), resolved);
            } else {
                next.manual_netlists.remove(name);
            }
        }
        Ok(next)
    }

    pub(crate) fn is_slot_manually_mounted(
        &self,
        manifest: &ManifestAssembly,
        caller_root: &str,
        slot: &str,
    ) -> Option<&PathBuf> {
        let qualified = format!("{caller_root}:{slot}");
        if let Some(p) = self.manual_mounts.get(&qualified) {
            return Some(p);
        }
        if caller_root == manifest.entry_root {
            return self.manual_mounts.get(slot);
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PathNetlistMatch {
    None,
    Unique(PathBuf),
    Ambiguous(Vec<PathBuf>),
}

fn safe_relative_segments(rel: &str) -> Option<Vec<&str>> {
    if rel.is_empty() || rel.contains('\\') || rel.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.eq_ignore_ascii_case(".git") || seg.contains(':') {
            return None;
        }
        parts.push(seg);
    }
    (!parts.is_empty()).then_some(parts)
}

/// Resolve an unmapped logical netlist's declared relative path across `search_paths`
/// following Spec 14.6.1 physical-file deduplication rules.
pub(crate) fn resolve_netlist_in_search_paths(
    declared_path: &str,
    search_paths: &[String],
) -> PathNetlistMatch {
    let Some(segments) = safe_relative_segments(declared_path) else {
        return PathNetlistMatch::None;
    };
    let clean_rel = segments.join("/");
    let mut fs = FsHost::new();
    let mut unique_hits: Vec<(VPath, PathBuf)> = Vec::new();

    for raw_dir in search_paths {
        let Ok(dir) = laylark_serve::resolve_grant(Path::new(raw_dir.trim())) else {
            continue;
        };
        let Ok(root_id) = fs.add_root(RootKind::NetlistSearch, &dir) else {
            continue;
        };
        let root_vp = VPath::root_dir(root_id);
        let Ok(candidate_vp) = root_vp.join(&clean_rel) else {
            continue;
        };
        let Ok(Some((real_vp, Entry::File { .. }))) = fs.resolve_entry(&candidate_vp) else {
            continue;
        };
        if real_vp.touches_git() || !real_vp.starts_with(&root_vp) {
            continue;
        }
        let native_path = real_vp
            .segments()
            .fold(dir.clone(), |acc, seg| acc.join(seg));
        let duplicate = unique_hits
            .iter()
            .any(|(prev_vp, _)| fs.same_file(prev_vp, &candidate_vp).unwrap_or(false));
        if !duplicate {
            unique_hits.push((candidate_vp, native_path));
        }
    }

    match unique_hits.len() {
        0 => PathNetlistMatch::None,
        1 => PathNetlistMatch::Unique(unique_hits.into_iter().next().unwrap().1),
        _ => PathNetlistMatch::Ambiguous(unique_hits.into_iter().map(|(_, p)| p).collect()),
    }
}

/// Resolve all accessible `search_paths` directories for appending after explicit `gds_search_paths`.
pub(crate) fn valid_library_gds_paths(
    manifest: &ManifestAssembly,
    library: &ResourceLibrary,
) -> Vec<PathBuf> {
    if matches!(
        manifest.kind,
        AssemblyKind::Envelope | AssemblyKind::Clipboard | AssemblyKind::MultiFileFolder
    ) {
        return Vec::new();
    }
    let mut existing: Vec<PathBuf> = Vec::new();
    if let Some(base) = &manifest.base_dir {
        for raw in &manifest.manifest_gds_search_paths {
            let p = if Path::new(raw).is_absolute() {
                PathBuf::from(raw)
            } else {
                base.join(raw)
            };
            if let Ok(resolved) = laylark_serve::resolve_grant(&p) {
                existing.push(resolved);
            }
        }
    }
    let mut out = Vec::new();
    for raw in &library.search_paths {
        let Ok(resolved) = laylark_serve::resolve_grant(Path::new(raw.trim())) else {
            continue;
        };
        let resolved_s = resolved.to_string_lossy();
        let already = existing
            .iter()
            .chain(out.iter())
            .any(|p| same_path(&p.to_string_lossy(), &resolved_s));
        if !already {
            out.push(resolved);
        }
    }
    out
}

fn safe_relative_dir_segments(dir: &str) -> Option<Vec<&str>> {
    if dir.contains('\\') || dir.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for seg in dir.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.eq_ignore_ascii_case(".git") || seg.contains(':') {
            return None;
        }
        parts.push(seg);
    }
    Some(parts)
}

fn join_declared_rel(root_dir: &str, declared_path: &str) -> Option<String> {
    let mut parts = safe_relative_dir_segments(root_dir)?;
    let file_parts = safe_relative_segments(declared_path)?;
    parts.extend(file_parts);
    Some(parts.join("/"))
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PathResolution {
    pub unique_netlists: BTreeMap<String, PathBuf>,
    pub unique_constraints: BTreeMap<String, laylark_serve::NetlistConstraint>,
    pub ambiguous_netlists: BTreeMap<String, Vec<PathBuf>>,
    pub declared_netlists: Vec<DeclaredNetlist>,
    pub local_netlists: BTreeMap<String, String>,
}

/// Scan declared entry netlists and resolve unmapped, locally-absent netlists against `PATH`.
pub(crate) fn resolve_path_netlists(
    manifest: &ManifestAssembly,
    session: &SessionAssembly,
    library: &ResourceLibrary,
    entry_source: Option<&str>,
    envelope_entry_files: Option<&BTreeSet<String>>,
    active_entry_name: Option<&str>,
) -> PathResolution {
    let mut res = PathResolution::default();
    let Some(text) = entry_source else {
        return res;
    };
    let target_entry = active_entry_name.or(manifest.entry_name.as_deref());
    let declared = extract_entry_netlists_for(text, target_entry);
    res.declared_netlists = declared.clone();
    let local_base = manifest.entry_root_disk_dir();
    for decl in declared {
        if decl.path.is_empty() {
            continue;
        }
        // Strict Priority 1: manifest-bound or manual netlists always win.
        if manifest.is_netlist_manifest_bound(&decl.name)
            || session.manual_netlists.contains_key(&decl.name)
        {
            continue;
        }
        // Local workspace/envelope file (honoring declared `roots`, defaulting to entry root)
        // takes precedence over PATH.
        let search_roots: Vec<&str> = if decl.roots.is_empty() {
            vec![""]
        } else {
            decl.roots.iter().map(String::as_str).collect()
        };
        let mut found_local = None;
        for r in &search_roots {
            let Some(candidate_rel) = join_declared_rel(r, &decl.path) else {
                continue;
            };
            if let Some(env_files) = envelope_entry_files {
                if env_files.contains(&candidate_rel) {
                    found_local = Some(candidate_rel);
                    break;
                }
            } else if let Some(base) = &local_base
                && let Some(local_file) = resolve_relative_safe(base, &candidate_rel)
            {
                found_local = Some(local_file.to_string_lossy().into_owned());
                break;
            }
        }
        if let Some(local_display) = found_local {
            res.local_netlists.insert(decl.name, local_display);
            continue;
        }
        if library.search_paths.is_empty() {
            continue;
        }
        match resolve_netlist_in_search_paths(&decl.path, &library.search_paths) {
            PathNetlistMatch::None => {}
            PathNetlistMatch::Unique(path) => {
                if decl.format.is_some() || decl.section.is_some() || decl.md5.is_some() {
                    res.unique_constraints.insert(
                        decl.name.clone(),
                        laylark_serve::NetlistConstraint {
                            format: decl.format.clone(),
                            section: decl.section.clone(),
                            md5: decl.md5.clone(),
                        },
                    );
                }
                res.unique_netlists.insert(decl.name, path);
            }
            PathNetlistMatch::Ambiguous(candidates) => {
                res.ambiguous_netlists.insert(decl.name, candidates);
            }
        }
    }
    res
}

fn check_root_contains_rel_file(root_dir: &Path, rel: &str) -> bool {
    resolve_relative_safe(root_dir, rel).is_some()
}

#[derive(Debug, Clone)]
pub(crate) struct MountCandidateView {
    pub id: String,
    pub label: String,
    pub path: String,
    pub matched: bool,
    pub matched_files: Vec<String>,
}

pub(crate) fn rank_mount_candidates(
    slot: &str,
    requested_files: &[String],
    library: &ResourceLibrary,
) -> Vec<MountCandidateView> {
    let mut items: Vec<(usize, bool, usize, MountCandidateView)> = library
        .roots
        .iter()
        .enumerate()
        .map(|(idx, root)| {
            let root_path = Path::new(&root.path);
            let matched_files: Vec<String> = requested_files
                .iter()
                .filter(|rel| check_root_contains_rel_file(root_path, rel))
                .cloned()
                .collect();
            let slot_hint = root.slots.iter().any(|s| s == slot);
            let matched = !matched_files.is_empty() || slot_hint;
            let file_hits = matched_files.len();
            (
                file_hits,
                slot_hint,
                idx,
                MountCandidateView {
                    id: root.id.clone(),
                    label: root.label.clone(),
                    path: root.path.clone(),
                    matched,
                    matched_files,
                },
            )
        })
        .collect();
    items.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    items.into_iter().map(|(_, _, _, v)| v).collect()
}

/// Build the unified `assembly` JSON payload exposed on `/load` and `/status` for both
/// live `Design` and `SourceOnlyDesign` sessions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_assembly_json(
    manifest: &ManifestAssembly,
    session: &SessionAssembly,
    library: &ResourceLibrary,
    path_res: &PathResolution,
    modules_text: &[(String, String, String)], // (root, file, text)
    diagnostics: &[Value],
    runtime_missing_netlists: &[laylark_eval::MissingNetlist],
    active_entry_name: Option<&str>,
) -> Value {
    // 1. Active mounts (manifest first, then manual).
    let mut mounts_json: Vec<Value> = Vec::new();
    for (caller, slots) in &manifest.manifest_mounts {
        for (slot, target_root) in slots {
            let raw_path = manifest
                .manifest_roots
                .get(target_root)
                .cloned()
                .unwrap_or_default();
            let key = if caller == &manifest.entry_root {
                slot.clone()
            } else {
                format!("{caller}:{slot}")
            };
            mounts_json.push(json!({
                "root": caller,
                "slot": slot,
                "key": key,
                "target_root": target_root,
                "path": raw_path,
                "source": "manifest",
            }));
        }
    }
    for (key, dir) in &session.manual_mounts {
        let (caller, slot) = manifest.resolve_slot_key(key);
        mounts_json.push(json!({
            "root": caller,
            "slot": slot,
            "key": key,
            "target_root": slot,
            "path": dir.to_string_lossy(),
            "source": "manual",
        }));
    }

    // 2. Collect requested @slot/<rel_path> references across all modules.
    let mut requested_by_slot: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (root, file, text) in modules_text {
        if !file.to_ascii_lowercase().ends_with(".lyk") {
            continue;
        }
        for (slot, rel_path) in extract_load_refs(text) {
            let list = requested_by_slot
                .entry((root.clone(), slot))
                .or_default();
            if !rel_path.is_empty() && !list.contains(&rel_path) {
                list.push(rel_path);
            }
        }
    }

    // 3. Missing (unbound) @slots (from E4-9 diagnostics first, then scanned load() refs).
    let mut missing_mounts_json: Vec<Value> = Vec::new();
    let mut seen_missing_slots: BTreeSet<(String, String)> = BTreeSet::new();
    let push_missing_slot = |caller: String,
                             slot: String,
                             from_diagnostic: bool,
                             seen: &mut BTreeSet<(String, String)>,
                             out: &mut Vec<Value>| {
        if manifest.is_slot_manifest_bound(&caller, &slot)
            || session
                .is_slot_manually_mounted(manifest, &caller, &slot)
                .is_some()
        {
            return;
        }
        if !seen.insert((caller.clone(), slot.clone())) {
            return;
        }
        let key = if caller == manifest.entry_root {
            slot.clone()
        } else {
            format!("{caller}:{slot}")
        };
        let requested_files = requested_by_slot
            .get(&(caller.clone(), slot.clone()))
            .cloned()
            .unwrap_or_default();
        let candidates: Vec<Value> = rank_mount_candidates(&slot, &requested_files, library)
            .into_iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "label": c.label,
                    "path": c.path,
                    "matched": c.matched,
                    "matched_files": c.matched_files,
                })
            })
            .collect();
        out.push(json!({
            "root": caller,
            "slot": slot,
            "key": key,
            "from_diagnostic": from_diagnostic,
            "requested_files": requested_files,
            "candidates": candidates,
        }));
    };

    for diag in diagnostics {
        if diag.get("code").and_then(Value::as_str) != Some("E4-9") {
            continue;
        }
        let Some(msg) = diag.get("message").and_then(Value::as_str) else {
            continue;
        };
        let raw_slot = msg.strip_prefix("unmounted slot ").unwrap_or(msg).trim();
        let slot: String = raw_slot
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .collect();
        if !valid_mount_slot(&slot) {
            continue;
        }
        let caller = diag
            .get("loc")
            .and_then(|l| l.get("root"))
            .and_then(Value::as_str)
            .or_else(|| {
                diag.get("context")
                    .and_then(|c| c.get("stack"))
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.last())
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .and_then(|name| name.split_once('/').map(|(r, _)| r))
            })
            .unwrap_or(manifest.entry_root.as_str())
            .to_owned();
        push_missing_slot(caller, slot, true, &mut seen_missing_slots, &mut missing_mounts_json);
    }
    for (caller, slot) in requested_by_slot.keys() {
        push_missing_slot(
            caller.clone(),
            slot.clone(),
            false,
            &mut seen_missing_slots,
            &mut missing_mounts_json,
        );
    }

    // 4. Netlists status table (manifest / manual / path / missing + disambiguation candidates).
    let mut netlist_order: Vec<String> = Vec::new();
    let mut declared_map: BTreeMap<String, String> = BTreeMap::new();
    let mut add_nl_name = |name: &str, declared: &str| {
        if !netlist_order.iter().any(|n| n == name) {
            netlist_order.push(name.to_owned());
        }
        if !declared.is_empty() {
            declared_map
                .entry(name.to_owned())
                .or_insert_with(|| declared.to_owned());
        }
    };
    for (name, mn) in &manifest.manifest_netlists {
        add_nl_name(name, &mn.path);
    }
    for decl in &path_res.declared_netlists {
        add_nl_name(&decl.name, &decl.path);
    }
    for m in runtime_missing_netlists {
        add_nl_name(&m.name, &m.declared_path);
    }
    for name in session.manual_netlists.keys() {
        add_nl_name(name, "");
    }

    let has_e14_1 = diagnostics
        .iter()
        .any(|d| d.get("code").and_then(Value::as_str) == Some("E14-1"));
    let local_base = manifest.entry_root_disk_dir();
    let mut netlists_json: Vec<Value> = Vec::new();
    let mut missing_netlists_enriched: Vec<Value> = Vec::new();

    for name in netlist_order {
        let declared_path = declared_map.get(&name).cloned().unwrap_or_default();
        let runtime_missing = runtime_missing_netlists.iter().any(|m| m.name == name);
        let candidates: Vec<String> = path_res
            .ambiguous_netlists
            .get(&name)
            .map(|list| {
                list.iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();

        if let Some(mn) = manifest.manifest_netlists.get(&name) {
            let resolved_display = if mn.roots.is_empty() {
                mn.path.clone()
            } else {
                format!("{}/{}", mn.roots[0].trim_end_matches('/'), mn.path)
            };
            let source = if runtime_missing { "missing" } else { "manifest" };
            netlists_json.push(json!({
                "name": name,
                "declared_path": if declared_path.is_empty() { &mn.path } else { &declared_path },
                "resolved_path": resolved_display,
                "source": source,
                "candidates": candidates,
            }));
            if runtime_missing {
                missing_netlists_enriched.push(json!({
                    "name": name,
                    "declared_path": if declared_path.is_empty() { mn.path.clone() } else { declared_path },
                    "candidates": candidates,
                    "manifest_bound": true,
                }));
            }
        } else if let Some(manual_path) = session.manual_netlists.get(&name) {
            netlists_json.push(json!({
                "name": name,
                "declared_path": declared_path,
                "resolved_path": manual_path.to_string_lossy(),
                "source": "manual",
                "candidates": [],
            }));
        } else if let Some(path_hit) = path_res.unique_netlists.get(&name) {
            netlists_json.push(json!({
                "name": name,
                "declared_path": declared_path,
                "resolved_path": path_hit.to_string_lossy(),
                "source": "path",
                "candidates": [],
            }));
        } else {
            let local_resolved = if !runtime_missing {
                path_res.local_netlists.get(&name).cloned().or_else(|| {
                    (!declared_path.is_empty())
                        .then(|| {
                            local_base
                                .as_deref()
                                .and_then(|dir| resolve_relative_safe(dir, &declared_path))
                                .map(|p| p.to_string_lossy().into_owned())
                        })
                        .flatten()
                })
            } else {
                None
            };
            if let Some(resolved_display) = local_resolved
                && !has_e14_1
            {
                netlists_json.push(json!({
                    "name": name,
                    "declared_path": declared_path,
                    "resolved_path": resolved_display,
                    "source": "workspace",
                    "candidates": [],
                }));
            } else {
                netlists_json.push(json!({
                    "name": name,
                    "declared_path": declared_path,
                    "resolved_path": Value::Null,
                    "source": "missing",
                    "candidates": candidates,
                }));
                missing_netlists_enriched.push(json!({
                    "name": name,
                    "declared_path": declared_path,
                    "candidates": candidates,
                    "from_diagnostic": runtime_missing || has_e14_1,
                    "manifest_bound": false,
                }));
            }
        }
    }

    // 5. Effective GDS search paths (explicit manifest first, then library PATH).
    let mut gds_paths_json: Vec<Value> = Vec::new();
    for p in &manifest.manifest_gds_search_paths {
        gds_paths_json.push(json!({ "path": p, "source": "manifest" }));
    }
    for p in valid_library_gds_paths(manifest, library) {
        gds_paths_json.push(json!({
            "path": p.to_string_lossy(),
            "source": "library",
        }));
    }

    json!({
        "schema": "laylark.eval_config",
        "schema_version": "0.2",
        "kind": manifest.kind.as_str(),
        "can_patch_mounts": manifest.can_patch_mounts(),
        "can_patch_netlists": manifest.can_patch_netlists(),
        "can_export_config": manifest.can_export_config(),
        "entry": {
            "root": manifest.entry_root,
            "file": manifest.entry_file,
            "entry_name": active_entry_name.or(manifest.entry_name.as_deref()),
            "single_cell": manifest.single_cell,
        },
        "mounts": mounts_json,
        "missing_mounts": missing_mounts_json,
        "netlists": netlists_json,
        "missing_netlists": missing_netlists_enriched,
        "gds_search_paths": gds_paths_json,
    })
}

fn path_relative_to(target: &Path, base: &Path) -> String {
    let norm = |p: &Path| {
        let s = p.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        PathBuf::from(stripped)
    };
    let t = norm(target);
    let b = norm(base);
    let t_comps: Vec<Component<'_>> = t.components().collect();
    let b_comps: Vec<Component<'_>> = b.components().collect();

    // Must share the same prefix/root to compute a relative path cleanly.
    if t_comps.first() != b_comps.first() {
        return t.to_string_lossy().replace('\\', "/");
    }
    let mut common = 0usize;
    while common < t_comps.len() && common < b_comps.len() && t_comps[common] == b_comps[common] {
        common += 1;
    }
    let mut rel = Vec::new();
    for comp in &b_comps[common..] {
        if matches!(comp, Component::Normal(_)) {
            rel.push("..".to_owned());
        }
    }
    for comp in &t_comps[common..] {
        if let Component::Normal(s) = comp {
            rel.push(s.to_string_lossy().into_owned());
        }
    }
    if rel.is_empty() {
        ".".to_owned()
    } else {
        rel.join("/")
    }
}

/// Produce a compliant `laylark.eval_config` 0.2 JSON string representing the current
/// effective assembly (manifest + manual mounts/netlists + PATH hits + library GDS paths).
pub(crate) fn export_eval_config_json(
    manifest: &ManifestAssembly,
    session: &SessionAssembly,
    library: &ResourceLibrary,
    path_res: &PathResolution,
    active_entry_name: Option<&str>,
    dest_dir: Option<&Path>,
) -> Result<String, CoreError> {
    if !manifest.can_export_config() {
        return Err(CoreError::simple(
            409,
            "Exporting eval-config.json is only supported for local .lyk files and eval-config.json workspaces.",
        ));
    }

    let anchor_dir = dest_dir
        .map(Path::to_path_buf)
        .or_else(|| manifest.base_dir.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let anchor_dir = laylark_serve::resolve_grant(&anchor_dir).unwrap_or(anchor_dir);
    let fmt_dir = |dir: &Path| -> String {
        let resolved = laylark_serve::resolve_grant(dir).unwrap_or_else(|_| dir.to_path_buf());
        path_relative_to(&resolved, &anchor_dir)
    };

    let mut doc: Map<String, Value> = match &manifest.raw_config {
        Some(Value::Object(existing)) => existing.clone(),
        _ => Map::new(),
    };
    doc.insert("schema".into(), Value::String("laylark.eval_config".into()));
    doc.insert("schema_version".into(), Value::String("0.2".into()));

    if !manifest.single_cell {
        doc.insert("entry_root".into(), Value::String(manifest.entry_root.clone()));
        doc.insert("entry_file".into(), Value::String(manifest.entry_file.clone()));
        if let Some(en) = active_entry_name
            .or(manifest.entry_name.as_deref())
            .filter(|s| !s.is_empty())
        {
            doc.insert("entry_name".into(), Value::String(en.to_owned()));
        }
    }

    // Rebase existing manifest roots if exporting to a different destination directory.
    let mut roots_obj = doc
        .remove("roots")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Some(orig_base) = &manifest.base_dir {
        for rval in roots_obj.values_mut() {
            if let Some(obj) = rval.as_object_mut()
                && let Some(raw_p) = obj.get("path").and_then(Value::as_str).map(str::to_owned)
            {
                let abs = if Path::new(&raw_p).is_absolute() {
                    PathBuf::from(&raw_p)
                } else {
                    orig_base.join(&raw_p)
                };
                obj.insert("path".into(), Value::String(fmt_dir(&abs)));
            }
        }
    }
    if !roots_obj.contains_key(&manifest.entry_root) {
        let entry_path = manifest
            .base_dir
            .as_deref()
            .map(fmt_dir)
            .unwrap_or_else(|| ".".to_owned());
        roots_obj.insert(
            manifest.entry_root.clone(),
            json!({ "path": entry_path }),
        );
    }

    // Merge manual mounts onto unbound slots.
    let mut edges: Vec<(String, String, String)> = Vec::new();
    for (key, dir) in &session.manual_mounts {
        let (caller, slot) = manifest.resolve_slot_key(key);
        if manifest.is_slot_manifest_bound(caller, slot) {
            continue;
        }
        let mut target_id = slot.to_owned();
        if roots_obj.contains_key(&target_id) {
            let mut n = 1u32;
            loop {
                let candidate = format!("mount_{slot}_{n}");
                if !roots_obj.contains_key(&candidate) {
                    target_id = candidate;
                    break;
                }
                n += 1;
            }
        }
        roots_obj.insert(target_id.clone(), json!({ "path": fmt_dir(dir) }));
        edges.push((caller.to_owned(), slot.to_owned(), target_id));
    }
    for (caller, slot, target_id) in edges {
        if let Some(caller_obj) = roots_obj.get_mut(&caller).and_then(Value::as_object_mut) {
            if !caller_obj.get("mounts").is_some_and(Value::is_object) {
                caller_obj.insert("mounts".into(), Value::Object(Map::new()));
            }
            if let Some(m) = caller_obj.get_mut("mounts").and_then(Value::as_object_mut) {
                m.insert(slot, Value::String(target_id));
            }
        }
    }
    doc.insert("roots".into(), Value::Object(roots_obj));

    // Rebase manifest netlist_map roots and merge manual + PATH-resolved netlists.
    let mut nl_obj = doc
        .remove("netlist_map")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Some(orig_base) = &manifest.base_dir {
        for val in nl_obj.values_mut() {
            if let Some(obj) = val.as_object_mut()
                && let Some(arr) = obj.get_mut("roots").and_then(Value::as_array_mut)
            {
                for item in arr.iter_mut() {
                    if let Some(raw_p) = item.as_str().map(str::to_owned) {
                        let abs = if Path::new(&raw_p).is_absolute() {
                            PathBuf::from(&raw_p)
                        } else {
                            orig_base.join(&raw_p)
                        };
                        *item = Value::String(fmt_dir(&abs));
                    }
                }
            }
        }
    }
    for (name, file_path) in path_res
        .unique_netlists
        .iter()
        .chain(session.manual_netlists.iter())
    {
        if manifest.is_netlist_manifest_bound(name) {
            continue;
        }
        let Some(parent_dir) = file_path.parent() else {
            continue;
        };
        let Some(leaf) = file_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let mut entry = Map::new();
        entry.insert("path".into(), Value::String(leaf.to_owned()));
        entry.insert("roots".into(), json!([fmt_dir(parent_dir)]));
        if !session.manual_netlists.contains_key(name)
            && let Some(meta) = path_res.unique_constraints.get(name)
        {
            if let Some(fmt) = &meta.format {
                entry.insert("format".into(), Value::String(fmt.clone()));
            }
            if let Some(sec) = &meta.section {
                entry.insert("section".into(), Value::String(sec.clone()));
            }
            if let Some(md5) = &meta.md5 {
                entry.insert("md5".into(), Value::String(md5.clone()));
            }
        }
        nl_obj.insert(name.clone(), Value::Object(entry));
    }
    if !nl_obj.is_empty() {
        doc.insert("netlist_map".into(), Value::Object(nl_obj));
    }

    // Rebase manifest gds_search_paths and append library PATH dirs.
    let mut gds_paths: Vec<Value> = Vec::new();
    if let Some(orig_base) = &manifest.base_dir {
        for raw in &manifest.manifest_gds_search_paths {
            let abs = if Path::new(raw).is_absolute() {
                PathBuf::from(raw)
            } else {
                orig_base.join(raw)
            };
            gds_paths.push(Value::String(fmt_dir(&abs)));
        }
    }
    for extra in valid_library_gds_paths(manifest, library) {
        let rel = fmt_dir(&extra);
        if !gds_paths.iter().any(|v| v.as_str() == Some(rel.as_str())) {
            gds_paths.push(Value::String(rel));
        }
    }
    if !gds_paths.is_empty() {
        doc.insert("gds_search_paths".into(), Value::Array(gds_paths));
    }

    serde_json::to_string_pretty(&Value::Object(doc))
        .map_err(|e| CoreError::simple(500, format!("Failed to serialize eval-config.json: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use crate::settings::RegisteredRoot;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "laylark-assembly-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn path_netlist_resolution_dedups_physical_files_and_detects_ambiguity() {
        let dir = temp_dir("path-dedup");
        let sp1 = dir.join("sp1");
        let sp2 = dir.join("sp2");
        fs::create_dir_all(&sp1).unwrap();
        fs::create_dir_all(&sp2).unwrap();

        // 0 hits -> None
        let sp1_s = sp1.to_string_lossy().into_owned();
        let sp2_s = sp2.to_string_lossy().into_owned();
        assert_eq!(
            resolve_netlist_in_search_paths("ota.sp", &[sp1_s.clone(), sp2_s.clone()]),
            PathNetlistMatch::None
        );

        // 1 unique hit (even if same directory listed twice!) -> Unique
        let nl1 = sp1.join("ota.sp");
        fs::write(&nl1, ".subckt ota a b\n.ends\n").unwrap();
        let hit = resolve_netlist_in_search_paths("ota.sp", &[sp1_s.clone(), sp1_s.clone()]);
        assert!(matches!(hit, PathNetlistMatch::Unique(_)), "expected Unique, got {hit:?}");

        // 2 distinct physical files -> Ambiguous (never silently guess!)
        let nl2 = sp2.join("ota.sp");
        fs::write(&nl2, ".subckt ota a b\n.ends\n").unwrap();
        let ambig = resolve_netlist_in_search_paths("ota.sp", &[sp1_s, sp2_s]);
        match ambig {
            PathNetlistMatch::Ambiguous(list) => assert_eq!(list.len(), 2),
            other => panic!("expected Ambiguous with 2 candidates, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn registered_root_candidates_highlight_matching_slot_files_without_auto_binding() {
        let dir = temp_dir("mount-candidates");
        let pdk_good = dir.join("mock_pdk_a");
        let pdk_other = dir.join("demo_lib_b");
        fs::create_dir_all(pdk_good.join("native")).unwrap();
        fs::create_dir_all(&pdk_other).unwrap();
        fs::write(pdk_good.join("native").join("tech.lyk"), "from __future__ import laylark_0_2\n")
            .unwrap();

        let library = ResourceLibrary {
            roots: vec![
                RegisteredRoot {
                    id: "demo_lib_b".into(),
                    label: "Demo Lib B".into(),
                    path: pdk_other.to_string_lossy().into_owned(),
                    slots: vec![],
                },
                RegisteredRoot {
                    id: "mock_pdk_a".into(),
                    label: "Mock PDK A".into(),
                    path: pdk_good.to_string_lossy().into_owned(),
                    slots: vec!["pdk".into()],
                },
            ],
            search_paths: vec![],
        };

        let ranked = rank_mount_candidates("pdk", &["native/tech.lyk".into()], &library);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].id, "mock_pdk_a");
        assert!(ranked[0].matched);
        assert_eq!(ranked[0].matched_files, vec!["native/tech.lyk"]);
        assert_eq!(ranked[1].id, "demo_lib_b");
        assert!(!ranked[1].matched);

        let _ = fs::remove_dir_all(&dir);
    }
}
