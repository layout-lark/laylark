//! Source-only fallback session for `.lyk` files, `eval-config.json` workspaces, and
//! envelopes whose initial evaluation fails.
//!
//! Keeps source code visible, searchable, and (for local writable `.lyk` entries) editable
//! and saveable with full diagnostics even when no layout recording can be produced yet.
//! Whenever the user saves a fix, edits on disk, or selects a valid `@entry`, the session
//! transparently promotes to a full `Design` recording.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write as _};
use std::path::{Component, Path, PathBuf};

use laylark_record::Hash;
use laylark_record::sidecar::Json;
use laylark_serve::{DesignOptions, EntryError, PreparedDesign, Response};
use serde_json::Value;

use crate::assembly::{
    AssemblyPatch, ManifestAssembly, PathResolution, SessionAssembly, build_assembly_json,
    resolve_path_netlists, valid_library_gds_paths,
};
use laylark_serve::envelope::{ApprovedHttpsFetcher, OfflineFetcher};
use crate::core_thread::{CoreError, format_open_error};
use crate::settings::ResourceLibrary;

const MAX_SOURCE_BYTES: u64 = 16 << 20;
const MAX_MULTI_FOLDER_FILES: usize = 64;
const MAX_DIAGNOSTIC_MODULES: usize = 16;

#[derive(Debug, Clone)]
pub(crate) struct SourceModule {
    pub root: String,
    pub file: String,
    pub path: String,
    pub disk_path: Option<PathBuf>,
    pub readonly: bool,
    pub text: String,
    pub hash: Hash,
    pub exports: Vec<Value>,
}

#[derive(Clone)]
pub(crate) struct EnvelopeSessionCtx {
    pub bytes: Vec<u8>,
    pub env_opts: laylark_serve::envelope::EnvelopeOptions,
    pub approved_origins: BTreeSet<String>,
    pub entry_files: BTreeSet<String>,
}

#[derive(Clone)]
pub(crate) enum SourceOnlyOrigin {
    File {
        entry: PathBuf,
        workspace_root: Option<PathBuf>,
        entry_name: Option<String>,
        readonly_clipboard: bool,
    },
    Config {
        file: PathBuf,
        entry_name: Option<String>,
    },
    MultiFileFolder {
        folder: PathBuf,
    },
    Envelope(EnvelopeSessionCtx),
}

pub(crate) struct SourceOnlyDesign {
    pub origin: SourceOnlyOrigin,
    pub modules: Vec<SourceModule>,
    pub entry_index: usize,
    pub entry_name: Option<String>,
    pub single_cell: bool,
    pub base: Hash,
    pub diagnostics: Vec<Value>,
    pub error_message: String,
    pub generation: u64,
    pub readonly_clipboard: bool,
    pub readonly_envelope: bool,
    pub watched_files: Vec<(PathBuf, Hash)>,
    pub manifest: ManifestAssembly,
    pub assembly: SessionAssembly,
    pub path_res: PathResolution,
    pub library: ResourceLibrary,
}

pub(crate) enum PromoteOutcome {
    Unchanged,
    StillSourceOnly,
    Promoted(Box<PreparedDesign>, Option<String>),
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn read_utf8_source_file(path: &Path) -> io::Result<(String, Hash, bool)> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not a regular file",
        ));
    }
    if meta.len() > MAX_SOURCE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "source file exceeds maximum viewer limit",
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "source file exceeds maximum viewer limit",
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "source file is not valid UTF-8"))?;
    let hash = Hash::of(text.as_bytes());
    let readonly = meta.permissions().readonly();
    Ok((text, hash, readonly))
}

/// Read a regular UTF-8 file strictly bounded by `MAX_SOURCE_BYTES`, checking parent directory
/// grants and rejecting symlinks/reparse points along every hop.
pub(crate) fn read_regular_utf8_file(path: &Path) -> io::Result<(String, Hash, bool)> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let resolved_parent = laylark_serve::resolve_grant(parent)?;
    let leaf = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid file path"))?;
    let full = resolved_parent.join(leaf);
    let (text, hash, ro) = read_utf8_source_file(&full)?;
    let canon = fs::canonicalize(&full)?;
    if !canon.starts_with(&resolved_parent) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "path escapes granted parent directory",
        ));
    }
    Ok((text, hash, ro))
}

fn file_hash_if_regular(path: &Path) -> Option<Hash> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return None;
    }
    Some(Hash::of(&bytes))
}

/// Lightweight best-effort scanner for top-level `@entry` declarations so users can still
/// switch entries from the dropdown when a multi-`@entry` file has no `main`.
pub(crate) fn extract_entry_exports(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut saw_entry = false;
    let mut paren_depth: i32 = 0;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if paren_depth > 0 {
            for ch in line.chars() {
                if ch == '(' {
                    paren_depth += 1;
                } else if ch == ')' {
                    paren_depth -= 1;
                    if paren_depth <= 0 {
                        paren_depth = 0;
                        break;
                    }
                } else if ch == '#' {
                    break;
                }
            }
            continue;
        }
        if !raw_line.starts_with(' ') && !raw_line.starts_with('\t') {
            if let Some(rest) = line.strip_prefix("@entry") {
                if rest.is_empty()
                    || rest.starts_with('(')
                    || rest.starts_with('#')
                    || rest.starts_with(' ')
                    || rest.starts_with('\t')
                {
                    saw_entry = true;
                    if rest.starts_with('(') {
                        for ch in rest.chars() {
                            if ch == '(' {
                                paren_depth += 1;
                            } else if ch == ')' {
                                paren_depth -= 1;
                                if paren_depth <= 0 {
                                    paren_depth = 0;
                                    break;
                                }
                            } else if ch == '#' {
                                break;
                            }
                        }
                    }
                    continue;
                }
            }
            if saw_entry {
                if line.starts_with('@') {
                    // Another stacked decorator before `def`.
                    continue;
                }
                if let Some(after_def) = line.strip_prefix("def ") {
                    let ident: String = after_def
                        .trim_start()
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !ident.is_empty() && seen.insert(ident.clone()) {
                        out.push(serde_json::json!({
                            "name": ident,
                            "type": "function",
                            "kind": "entry",
                            "parameters": [],
                        }));
                    }
                }
                saw_entry = false;
            }
        } else if saw_entry {
            saw_entry = false;
        }
    }
    out
}

fn diagnostics_from_error(err: &CoreError, default_root: &str, default_file: &str) -> Vec<Value> {
    if let Some(list) = &err.diagnostics
        && !list.is_empty()
    {
        return list.clone();
    }
    vec![serde_json::json!({
        "kind": "error",
        "code": "eval",
        "message": err.message,
        "loc": {
            "root": default_root,
            "file": default_file,
        }
    })]
}

/// Resolve a relative file path strictly under `base_dir`, verifying `base_dir` via
/// `laylark_serve::resolve_grant` and checking every intermediate directory and the final
/// file against symlinks/reparse points and canonical containment.
pub(crate) fn resolve_relative_safe(base_dir: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\\') || rel.starts_with('/') {
        return None;
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return None;
    }
    let resolved_base = laylark_serve::resolve_grant(base_dir).ok()?;
    let mut parts = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s.eq_ignore_ascii_case(".git") || s.contains(':') {
                    return None;
                }
                parts.push(seg);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut cur = resolved_base.clone();
    let last_idx = parts.len() - 1;
    for (idx, seg) in parts.iter().enumerate() {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).ok()?;
        if is_symlink_or_reparse(&meta) {
            return None;
        }
        if idx < last_idx {
            if !meta.is_dir() {
                return None;
            }
        } else if !meta.is_file() {
            return None;
        }
    }
    let canon = fs::canonicalize(&cur).ok()?;
    canon.starts_with(&resolved_base).then_some(canon)
}

fn strip_plain_root_prefix(file: &str) -> &str {
    if let Some((prefix, rest)) = file.split_once(':')
        && !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_digit())
        && !rest.is_empty()
    {
        return rest;
    }
    file
}

fn push_diagnostic_modules_for_root(
    diagnostics: &[Value],
    root_id: &str,
    base_dir: &Path,
    modules: &mut Vec<SourceModule>,
    watched_files: &mut Vec<(PathBuf, Hash)>,
) {
    for diag in diagnostics {
        if modules.len() >= MAX_DIAGNOSTIC_MODULES {
            break;
        }
        let Some(loc) = diag.get("loc").and_then(|v| v.as_object()) else {
            continue;
        };
        if let Some(loc_root) = loc.get("root").and_then(|v| v.as_str())
            && loc_root != root_id
        {
            continue;
        }
        let Some(raw_file) = loc.get("file").and_then(|v| v.as_str()) else {
            continue;
        };
        let stripped = strip_plain_root_prefix(raw_file);
        let rel = stripped
            .strip_prefix(root_id)
            .and_then(|s| s.strip_prefix('/'))
            .unwrap_or(stripped);
        if modules.iter().any(|m| m.root == root_id && m.file == rel) {
            continue;
        }
        let Some(disk_path) = resolve_relative_safe(base_dir, rel) else {
            continue;
        };
        let Ok((text, hash, _)) = read_utf8_source_file(&disk_path) else {
            continue;
        };
        watched_files.push((disk_path.clone(), hash));
        modules.push(SourceModule {
            root: root_id.to_owned(),
            file: rel.to_owned(),
            path: rel.to_owned(),
            disk_path: Some(disk_path),
            readonly: true,
            text,
            hash,
            exports: Vec::new(),
        });
    }
}

pub(crate) fn valid_mount_slot(slot: &str) -> bool {
    !slot.is_empty()
        && slot != "workspace"
        && !slot.starts_with('-')
        && slot
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(crate) fn valid_mount_key(key: &str) -> bool {
    match key.split_once(':') {
        Some((caller, slot)) => !caller.is_empty() && valid_mount_slot(slot),
        None => valid_mount_slot(key),
    }
}

pub(crate) fn valid_netlist_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains(['/', '\\', '\0'])
        && name.trim() == name
}

pub(crate) fn resolve_netlist_file(path: &Path) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let resolved_dir = laylark_serve::resolve_grant(parent)?;
    let leaf = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid netlist file path"))?;
    let full = resolved_dir.join(leaf);
    let meta = fs::symlink_metadata(&full)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "netlist path must be a regular file",
        ));
    }
    Ok(full)
}

fn parse_quoted_str(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    let quote = *s.as_bytes().first()?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 1usize;
    let mut out = String::new();
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return Some((out, &s[i + 1..]));
        }
        let ch = s[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeclaredNetlist {
    pub name: String,
    pub path: String,
    pub roots: Vec<String>,
    pub format: Option<String>,
    pub section: Option<String>,
    pub md5: Option<String>,
}

fn scan_balanced_block(s: &str, open: u8, close: u8) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    if b.first() != Some(&open) {
        return None;
    }
    let mut depth = 1i32;
    let mut in_q: Option<u8> = None;
    let mut idx = 1usize;
    while idx < b.len() && depth > 0 {
        if let Some(q) = in_q {
            if b[idx] == b'\\' && idx + 1 < b.len() {
                idx += 2;
                continue;
            }
            if b[idx] == q {
                in_q = None;
            }
        } else if b[idx] == b'"' || b[idx] == b'\'' {
            in_q = Some(b[idx]);
        } else if b[idx] == open {
            depth += 1;
        } else if b[idx] == close {
            depth -= 1;
            if depth == 0 {
                return Some((&s[1..idx], &s[idx + 1..]));
            }
        }
        idx += 1;
    }
    None
}

fn skip_expr_value(s: &str) -> &str {
    let trimmed = s.trim_start();
    if let Some((_, tail)) = parse_quoted_str(trimmed) {
        return tail;
    }
    if let Some((_, tail)) = scan_balanced_block(trimmed, b'{', b'}')
        .or_else(|| scan_balanced_block(trimmed, b'[', b']'))
        .or_else(|| scan_balanced_block(trimmed, b'(', b')'))
    {
        return tail;
    }
    let b = trimmed.as_bytes();
    let mut i = 0usize;
    while i < b.len() && !matches!(b[i], b',' | b'}' | b']' | b')') {
        i += 1;
    }
    &trimmed[i..]
}

fn parse_string_list(s: &str) -> Option<(Vec<String>, &str)> {
    let trimmed = s.trim_start();
    if let Some((single, tail)) = parse_quoted_str(trimmed) {
        return Some((vec![single], tail));
    }
    let (inner, tail) = scan_balanced_block(trimmed, b'[', b']')
        .or_else(|| scan_balanced_block(trimmed, b'(', b')'))?;
    let mut items = Vec::new();
    let mut cur = inner;
    while !cur.trim().is_empty() {
        let Some((val, after_v)) = parse_quoted_str(cur) else {
            break;
        };
        items.push(val);
        let after_ws = after_v.trim_start();
        cur = after_ws.strip_prefix(',').unwrap_or("");
    }
    Some((items, tail))
}

fn parse_netlist_dict_value(inner: &str) -> DeclaredNetlist {
    let mut decl = DeclaredNetlist::default();
    let mut cur = inner;
    while !cur.trim().is_empty() {
        let Some((k, after_k)) = parse_quoted_str(cur) else {
            break;
        };
        let Some(after_colon) = after_k.trim_start().strip_prefix(':') else {
            break;
        };
        let val_s = after_colon.trim_start();
        let next_cur = match k.as_str() {
            "path" => {
                if let Some((p, tail)) = parse_quoted_str(val_s) {
                    decl.path = p;
                    tail
                } else {
                    skip_expr_value(val_s)
                }
            }
            "roots" => {
                if let Some((roots, tail)) = parse_string_list(val_s) {
                    decl.roots = roots;
                    tail
                } else {
                    skip_expr_value(val_s)
                }
            }
            "format" => {
                if let Some((fmt, tail)) = parse_quoted_str(val_s) {
                    if !fmt.is_empty() {
                        decl.format = Some(fmt);
                    }
                    tail
                } else {
                    skip_expr_value(val_s)
                }
            }
            "section" => {
                if let Some((sec, tail)) = parse_quoted_str(val_s) {
                    if !sec.is_empty() {
                        decl.section = Some(sec);
                    }
                    tail
                } else {
                    skip_expr_value(val_s)
                }
            }
            "md5" => {
                if let Some((md5, tail)) = parse_quoted_str(val_s) {
                    if !md5.is_empty() {
                        decl.md5 = Some(md5);
                    }
                    tail
                } else {
                    skip_expr_value(val_s)
                }
            }
            _ => skip_expr_value(val_s),
        };
        let tail = next_cur.trim_start();
        cur = tail.strip_prefix(',').unwrap_or("");
    }
    decl
}

fn strip_lyk_comments(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    for raw_line in text.lines() {
        // Strip `#` comments outside quotes, preserving column-0 alignment and newlines.
        let mut in_q: Option<u8> = None;
        let bytes = raw_line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = in_q {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == q {
                    in_q = None;
                }
                i += 1;
            } else if b == b'"' || b == b'\'' {
                in_q = Some(b);
                i += 1;
            } else if b == b'#' {
                break;
            } else {
                i += 1;
            }
        }
        stripped.push_str(&raw_line[..i]);
        stripped.push('\n');
    }
    stripped
}

fn parse_netlist_map_inner(
    inner: &str,
    out: &mut Vec<DeclaredNetlist>,
    seen: &mut BTreeSet<String>,
) {
    let mut cur = inner;
    while !cur.trim().is_empty() {
        let Some((key, after_k)) = parse_quoted_str(cur) else {
            break;
        };
        let Some(after_colon) = after_k.trim_start().strip_prefix(':') else {
            break;
        };
        let val_s = after_colon.trim_start();
        let (mut decl, next_cur) = if let Some((p, vtail)) = parse_quoted_str(val_s) {
            (
                DeclaredNetlist {
                    path: p,
                    ..Default::default()
                },
                vtail,
            )
        } else if let Some((obj_inner, vtail)) = scan_balanced_block(val_s, b'{', b'}') {
            (parse_netlist_dict_value(obj_inner), vtail)
        } else {
            break;
        };
        if valid_netlist_name(&key) && seen.insert(key.clone()) {
            decl.name = key;
            out.push(decl);
        }
        let vtail = next_cur.trim_start();
        cur = vtail.strip_prefix(',').unwrap_or("");
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn extract_top_level_dict_constants(cleaned: &str) -> BTreeMap<String, &str> {
    let mut consts: BTreeMap<String, &str> = BTreeMap::new();
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (idx, b) in cleaned.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, idx));
            start = idx + 1;
        }
    }
    if start < cleaned.len() {
        lines.push((start, cleaned.len()));
    }

    let mut li = 0usize;
    while li < lines.len() {
        let (ls, le) = lines[li];
        let line = &cleaned[ls..le];
        let bytes = line.as_bytes();
        if bytes.is_empty() || !is_ident_start(bytes[0]) {
            li += 1;
            continue;
        }
        let mut i = 1usize;
        while i < bytes.len() && is_ident_continue(bytes[i]) {
            i += 1;
        }
        let ident = &line[..i];
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' || bytes.get(i + 1) == Some(&b'=') {
            li += 1;
            continue;
        }
        i += 1;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        let rhs_start = ls + i;
        let rhs_trimmed = line[i..].trim();
        if rhs_trimmed.starts_with('{') {
            if let Some((inner, tail)) = scan_balanced_block(&cleaned[rhs_start..], b'{', b'}') {
                consts.insert(ident.to_owned(), inner);
                let after = cleaned.len() - tail.len();
                while li < lines.len() && lines[li].1 < after {
                    li += 1;
                }
                li += 1;
                continue;
            }
        } else if rhs_trimmed.starts_with('(') {
            if let Some((paren_inner, tail)) = scan_balanced_block(&cleaned[rhs_start..], b'(', b')')
            {
                let trimmed_inner = paren_inner.trim();
                if let Some((dict_inner, dict_tail)) =
                    scan_balanced_block(trimmed_inner, b'{', b'}')
                    && dict_tail.trim().is_empty()
                {
                    consts.insert(ident.to_owned(), dict_inner);
                }
                let after = cleaned.len() - tail.len();
                while li < lines.len() && lines[li].1 < after {
                    li += 1;
                }
                li += 1;
                continue;
            }
        } else if !rhs_trimmed.is_empty()
            && is_ident_start(rhs_trimmed.as_bytes()[0])
            && rhs_trimmed.bytes().all(is_ident_continue)
            && let Some(&existing) = consts.get(rhs_trimmed)
        {
            consts.insert(ident.to_owned(), existing);
        }
        li += 1;
    }
    consts
}

fn extract_netlists_from_chunk(
    decorator_args: &str,
    body: &str,
    top_level_dicts: &BTreeMap<String, &str>,
) -> Vec<DeclaredNetlist> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    // Scan `netlists={...}` and `netlists=IDENT` outside string literals in `decorator_args`.
    let bytes = decorator_args.as_bytes();
    let mut i = 0usize;
    let mut in_q: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_q {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_q = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_q = Some(b);
            i += 1;
            continue;
        }
        if decorator_args[i..].starts_with("netlists") {
            let before_ok = i == 0
                || !decorator_args[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            let after = &decorator_args[i + 8..];
            let trimmed = after.trim_start();
            if before_ok
                && let Some(after_eq) = trimmed.strip_prefix('=')
                && !after_eq.starts_with('=')
            {
                let val_s = after_eq.trim_start();
                if let Some((inner, tail)) = scan_balanced_block(val_s, b'{', b'}') {
                    parse_netlist_map_inner(inner, &mut out, &mut seen);
                    i = decorator_args.len() - tail.len();
                    continue;
                }
                let val_bytes = val_s.as_bytes();
                if !val_bytes.is_empty() && is_ident_start(val_bytes[0]) {
                    let mut end = 1usize;
                    while end < val_bytes.len() && is_ident_continue(val_bytes[end]) {
                        end += 1;
                    }
                    let ident = &val_s[..end];
                    let tail = &val_s[end..];
                    let next_ch = tail.trim_start().as_bytes().first().copied();
                    if matches!(next_ch, None | Some(b',' | b')'))
                        && let Some(&inner) = top_level_dicts.get(ident)
                    {
                        parse_netlist_map_inner(inner, &mut out, &mut seen);
                    }
                    i = decorator_args.len() - tail.len();
                    continue;
                }
            }
            i += 8;
            continue;
        }
        i += 1;
    }

    // Fallback: also capture direct `netlist("name")` calls in `body` if not already listed.
    let mut call_rest = body;
    while let Some(pos) = call_rest.find("netlist(") {
        let before_ok = pos == 0
            || !call_rest[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = &call_rest[pos + 8..];
        if before_ok
            && let Some((name, _)) = parse_quoted_str(after)
            && valid_netlist_name(&name)
            && seen.insert(name.clone())
        {
            out.push(DeclaredNetlist {
                name,
                ..Default::default()
            });
        }
        call_rest = after;
    }
    out
}

fn is_at_entry_prefix(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("@entry") else {
        return false;
    };
    rest.is_empty() || rest.starts_with('(') || rest.starts_with(' ') || rest.starts_with('\t')
}

fn scan_entry_netlist_groups(
    cleaned: &str,
    top_level_dicts: &BTreeMap<String, &str>,
) -> Vec<(String, Vec<DeclaredNetlist>)> {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (idx, b) in cleaned.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, idx));
            start = idx + 1;
        }
    }
    if start < cleaned.len() {
        lines.push((start, cleaned.len()));
    }

    let mut entries: Vec<(String, Vec<DeclaredNetlist>)> = Vec::new();
    let mut li = 0usize;
    while li < lines.len() {
        let (ls, le) = lines[li];
        let line = &cleaned[ls..le];
        if line.starts_with(' ') || line.starts_with('\t') || !is_at_entry_prefix(line) {
            li += 1;
            continue;
        }
        let mut pos = ls + "@entry".len();
        while pos < le && matches!(cleaned.as_bytes()[pos], b' ' | b'\t') {
            pos += 1;
        }
        let decorator_args = if pos < le && cleaned.as_bytes()[pos] == b'(' {
            let Some((inner, tail)) = scan_balanced_block(&cleaned[pos..], b'(', b')') else {
                li += 1;
                continue;
            };
            let after_dec = cleaned.len() - tail.len();
            while li < lines.len() && lines[li].1 < after_dec {
                li += 1;
            }
            li += 1;
            inner
        } else {
            li += 1;
            ""
        };

        // Skip blank lines and any stacked decorators between `@entry(...)` and `def <name>(`.
        while li < lines.len() {
            let (ds, de) = lines[li];
            let dl = &cleaned[ds..de];
            if dl.trim().is_empty() {
                li += 1;
                continue;
            }
            if !dl.starts_with(' ') && !dl.starts_with('\t') && dl.starts_with('@') {
                if is_at_entry_prefix(dl) {
                    break;
                }
                if let Some(paren_rel) = dl.find('(')
                    && let Some((_, tail)) =
                        scan_balanced_block(&cleaned[ds + paren_rel..], b'(', b')')
                {
                    let after_stacked = cleaned.len() - tail.len();
                    while li < lines.len() && lines[li].1 < after_stacked {
                        li += 1;
                    }
                    li += 1;
                } else {
                    li += 1;
                }
                continue;
            }
            break;
        }

        if li >= lines.len() {
            break;
        }
        let (def_s, def_e) = lines[li];
        let def_line = &cleaned[def_s..def_e];
        if def_line.starts_with(' ') || def_line.starts_with('\t') {
            continue;
        }
        let Some(after_def) = def_line
            .strip_prefix("def ")
            .or_else(|| def_line.strip_prefix("def\t"))
        else {
            continue;
        };
        let fn_name: String = after_def
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if fn_name.is_empty() {
            li += 1;
            continue;
        }
        let body_start = def_s;
        li += 1;
        while li < lines.len() {
            let (bs, be) = lines[li];
            let bl = &cleaned[bs..be];
            if !bl.trim().is_empty() && !bl.starts_with(' ') && !bl.starts_with('\t') {
                break;
            }
            li += 1;
        }
        let body_end = if li < lines.len() {
            lines[li].0
        } else {
            cleaned.len()
        };
        let decls = extract_netlists_from_chunk(
            decorator_args,
            &cleaned[body_start..body_end],
            top_level_dicts,
        );
        entries.push((fn_name, decls));
    }
    entries
}

/// Best-effort scan for `netlists={...}` (and top-level constant `netlists=IDENT`) declarations
/// scoped to the active `@entry` (preserving `path`, `roots`, `format`, `section`, `md5`) and
/// fallback `netlist("name")` calls.
///
/// - When `entry_name` is `Some(target)` (non-empty), extracts only `def <target>`'s declarations.
/// - When `entry_name` is `None`:
///   - single `@entry`: returns its declarations;
///   - multiple `@entry`s: omits any logical name whose declarations conflict across entries
///     so PATH never auto-guesses across ambiguous entries;
///   - zero `@entry`s: falls back to file-wide scanning.
pub(crate) fn extract_entry_netlists_for(
    text: &str,
    entry_name: Option<&str>,
) -> Vec<DeclaredNetlist> {
    let cleaned = strip_lyk_comments(text);
    let top_level_dicts = extract_top_level_dict_constants(&cleaned);
    let entries = scan_entry_netlist_groups(&cleaned, &top_level_dicts);
    let target = entry_name.map(str::trim).filter(|s| !s.is_empty());

    if let Some(target_name) = target {
        return entries
            .into_iter()
            .rev()
            .find(|(name, _)| name == target_name)
            .map(|(_, decls)| decls)
            .unwrap_or_default();
    }

    if entries.is_empty() {
        return extract_netlists_from_chunk(&cleaned, &cleaned, &top_level_dicts);
    }
    if entries.len() == 1 {
        return entries.into_iter().next().unwrap().1;
    }

    let mut order: Vec<String> = Vec::new();
    let mut by_name: BTreeMap<String, Option<DeclaredNetlist>> = BTreeMap::new();
    for (_, decls) in entries {
        for decl in decls {
            if !by_name.contains_key(&decl.name) {
                order.push(decl.name.clone());
                by_name.insert(decl.name.clone(), Some(decl));
            } else if let Some(slot) = by_name.get_mut(&decl.name)
                && let Some(existing) = slot
                && *existing != decl
            {
                // Conflicting declarations for the same logical name across multiple entries.
                *slot = None;
            }
        }
    }
    order
        .into_iter()
        .filter_map(|name| by_name.remove(&name).flatten())
        .collect()
}

/// Convenience wrapper for single/unspecified-entry scanning.
#[allow(dead_code)]
pub(crate) fn extract_entry_netlists(text: &str) -> Vec<DeclaredNetlist> {
    extract_entry_netlists_for(text, None)
}

/// Best-effort scan for `load("@<slot>/<rel_path>", ...)` references in a `.lyk` source file.
pub(crate) fn extract_load_refs(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut rest = trimmed;
        while let Some(pos) = rest.find("load(") {
            let boundary_ok = pos == 0
                || !rest[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            let after = &rest[pos + 5..];
            if boundary_ok {
                let arg = after.trim_start();
                let quote = arg.as_bytes().first().copied();
                if matches!(quote, Some(b'"' | b'\'')) {
                    let q = quote.unwrap() as char;
                    if let Some(after_at) = arg[1..].strip_prefix('@')
                        && let Some((slot, tail)) = after_at.split_once('/')
                        && let Some((rel, _)) = tail.split_once(q)
                        && valid_mount_slot(slot)
                    {
                        let key = (slot.to_owned(), rel.to_owned());
                        if seen.insert(key.clone()) {
                            out.push(key);
                        }
                    }
                }
            }
            rest = after;
        }
    }
    out
}

/// Extract the entry `.lyk` text and the set of relative file paths sealed inside the
/// envelope's entry root directory (for accurate PATH precedence without disk access).
pub(crate) fn extract_envelope_entry_info(bytes: &[u8]) -> (Option<String>, BTreeSet<String>) {
    let Ok(parsed) = serde_json::from_slice::<Value>(bytes) else {
        return (None, BTreeSet::new());
    };
    let eval_cfg = match parsed.get("eval_config") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v @ Value::Object(_)) => Some(v.clone()),
        _ => None,
    };
    let Some(cfg) = eval_cfg else {
        return (None, BTreeSet::new());
    };
    let single_cell = cfg.get("single_cell").and_then(Value::as_object);
    let entry_root = single_cell
        .and_then(|sc| sc.get("root").and_then(Value::as_str))
        .or_else(|| cfg.get("entry_root").and_then(Value::as_str));
    let entry_file = single_cell
        .and_then(|sc| sc.get("file").and_then(Value::as_str))
        .or_else(|| cfg.get("entry_file").and_then(Value::as_str));
    let Some(dir_key) = entry_root
        .and_then(|er| cfg.get("roots")?.get(er)?.get("path")?.as_str())
    else {
        return (None, BTreeSet::new());
    };
    let Some(files) = parsed
        .get("directories")
        .and_then(|d| d.get(dir_key))
        .and_then(|d| d.get("files"))
        .and_then(Value::as_object)
    else {
        return (None, BTreeSet::new());
    };
    let mut entry_files = BTreeSet::new();
    let mut entry_text = None;
    for (rel, fval) in files {
        entry_files.insert(rel.clone());
        if entry_file == Some(rel.as_str())
            && let Some(text) = fval.get("text").and_then(Value::as_str)
        {
            entry_text = Some(text.to_owned());
        }
    }
    (entry_text, entry_files)
}

fn parse_hash_hex(s: &str) -> Option<Hash> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return None;
    }
    let mut h = [0u8; 32];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(Hash(h))
}

fn parse_json_body(body: &[u8]) -> Result<Json, u16> {
    Json::parse(std::str::from_utf8(body).map_err(|_| 400u16)?).map_err(|_| 400)
}

impl SourceOnlyDesign {
    pub(crate) fn from_file(
        entry: PathBuf,
        workspace_root: Option<PathBuf>,
        entry_name: Option<String>,
        readonly_clipboard: bool,
        manifest: ManifestAssembly,
        assembly: SessionAssembly,
        library: ResourceLibrary,
        err: CoreError,
    ) -> Result<Self, CoreError> {
        let (text, hash, disk_readonly) =
            read_regular_utf8_file(&entry).map_err(|_| err.clone())?;
        let rel = workspace_root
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
        let exports = extract_entry_exports(&text);
        let diagnostics = diagnostics_from_error(&err, "workspace", &rel);
        let path_res = resolve_path_netlists(
            &manifest,
            &assembly,
            &library,
            Some(&text),
            None,
            entry_name.as_deref(),
        );
        let module = SourceModule {
            root: "workspace".to_owned(),
            file: rel.clone(),
            path: rel,
            disk_path: Some(entry.clone()),
            readonly: readonly_clipboard || disk_readonly,
            text,
            hash,
            exports,
        };
        let mut modules = vec![module];
        let mut watched_files = vec![(entry.clone(), hash)];
        if !readonly_clipboard
            && let Some(base_dir) = workspace_root.as_deref().or_else(|| entry.parent())
        {
            push_diagnostic_modules_for_root(
                &diagnostics,
                "workspace",
                base_dir,
                &mut modules,
                &mut watched_files,
            );
            for (raw_slot, dir) in &assembly.manual_mounts {
                let slot = raw_slot.split_once(':').map_or(raw_slot.as_str(), |(_, s)| s);
                push_diagnostic_modules_for_root(
                    &diagnostics,
                    slot,
                    dir,
                    &mut modules,
                    &mut watched_files,
                );
            }
        }
        Ok(Self {
            origin: SourceOnlyOrigin::File {
                entry,
                workspace_root,
                entry_name: entry_name.clone(),
                readonly_clipboard,
            },
            modules,
            entry_index: 0,
            entry_name,
            single_cell: false,
            base: hash,
            diagnostics,
            error_message: err.message,
            generation: 1,
            readonly_clipboard,
            readonly_envelope: false,
            watched_files,
            manifest,
            assembly,
            path_res,
            library,
        })
    }

    pub(crate) fn from_config(
        config_file: PathBuf,
        entry_name: Option<String>,
        manifest: ManifestAssembly,
        assembly: SessionAssembly,
        library: ResourceLibrary,
        err: CoreError,
    ) -> Result<Self, CoreError> {
        let (cfg_text, cfg_hash, _) =
            read_regular_utf8_file(&config_file).map_err(|_| err.clone())?;
        let parsed: Value = serde_json::from_str(&cfg_text).map_err(|_| err.clone())?;
        if parsed.get("schema").and_then(|v| v.as_str()) != Some("laylark.eval_config") {
            return Err(err);
        }

        let cfg_name = config_file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "eval-config.json".to_owned());
        let cfg_dir = config_file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        let single_cell = parsed.get("single_cell").and_then(|v| v.as_object());
        let is_single_cell = single_cell.is_some();
        let entry_root = single_cell
            .and_then(|sc| sc.get("root").and_then(|v| v.as_str()))
            .or_else(|| parsed.get("entry_root").and_then(|v| v.as_str()));
        let entry_file = single_cell
            .and_then(|sc| sc.get("file").and_then(|v| v.as_str()))
            .or_else(|| parsed.get("entry_file").and_then(|v| v.as_str()));

        let mut modules = Vec::new();
        let mut watched_files = Vec::new();
        let mut primary_base = cfg_hash;
        let mut primary_root = "config".to_owned();
        let mut primary_file = cfg_name.clone();
        let mut entry_text: Option<String> = None;

        if let (Some(root_id), Some(rel_file)) = (entry_root, entry_file)
            && let Some(root_obj) = parsed
                .get("roots")
                .and_then(|r| r.get(root_id))
                .and_then(|v| v.as_object())
            && let Some(root_rel) = root_obj.get("path").and_then(|v| v.as_str())
        {
            let root_readonly = root_obj
                .get("readonly")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let candidate_root = cfg_dir.join(root_rel);
            if let Ok(resolved_root) = laylark_serve::resolve_grant(&candidate_root)
                && let Some(entry_path) = resolve_relative_safe(&resolved_root, rel_file)
                && let Ok((text, hash, disk_readonly)) = read_utf8_source_file(&entry_path)
            {
                let exports = if is_single_cell {
                    Vec::new()
                } else {
                    extract_entry_exports(&text)
                };
                primary_base = hash;
                primary_root = root_id.to_owned();
                primary_file = rel_file.to_owned();
                entry_text = Some(text.clone());
                watched_files.push((entry_path.clone(), hash));
                modules.push(SourceModule {
                    root: root_id.to_owned(),
                    file: rel_file.to_owned(),
                    path: rel_file.to_owned(),
                    disk_path: Some(entry_path),
                    readonly: is_single_cell || root_readonly || disk_readonly,
                    text,
                    hash,
                    exports,
                });
            }
        }

        let diagnostics = diagnostics_from_error(&err, &primary_root, &primary_file);
        if let Some(roots_obj) = parsed.get("roots").and_then(|v| v.as_object()) {
            for (root_id, root_val) in roots_obj {
                let Some(root_rel) = root_val.get("path").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Ok(resolved_root) = laylark_serve::resolve_grant(&cfg_dir.join(root_rel)) else {
                    continue;
                };
                push_diagnostic_modules_for_root(
                    &diagnostics,
                    root_id,
                    &resolved_root,
                    &mut modules,
                    &mut watched_files,
                );
            }
        }
        for (raw_slot, dir) in &assembly.manual_mounts {
            let slot = raw_slot.split_once(':').map_or(raw_slot.as_str(), |(_, s)| s);
            push_diagnostic_modules_for_root(
                &diagnostics,
                slot,
                dir,
                &mut modules,
                &mut watched_files,
            );
        }

        watched_files.push((config_file.clone(), cfg_hash));
        modules.push(SourceModule {
            root: "config".to_owned(),
            file: cfg_name.clone(),
            path: cfg_name,
            disk_path: Some(config_file.clone()),
            readonly: true,
            text: cfg_text,
            hash: cfg_hash,
            exports: Vec::new(),
        });

        let path_res = resolve_path_netlists(
            &manifest,
            &assembly,
            &library,
            entry_text.as_deref(),
            None,
            entry_name.as_deref(),
        );

        Ok(Self {
            origin: SourceOnlyOrigin::Config {
                file: config_file,
                entry_name: entry_name.clone(),
            },
            modules,
            entry_index: 0,
            entry_name,
            single_cell: is_single_cell,
            base: primary_base,
            diagnostics,
            error_message: err.message,
            generation: 1,
            readonly_clipboard: false,
            readonly_envelope: false,
            watched_files,
            manifest,
            assembly,
            path_res,
            library,
        })
    }

    pub(crate) fn from_multi_lyk_folder(
        folder: PathBuf,
        lyk_files: &[PathBuf],
        library: ResourceLibrary,
    ) -> Result<Self, CoreError> {
        let mut modules = Vec::new();
        let mut watched_files = Vec::new();
        for path in lyk_files.iter().take(MAX_MULTI_FOLDER_FILES) {
            let Ok((text, hash, _)) = read_utf8_source_file(path) else {
                continue;
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file.lyk".to_owned());
            let exports = extract_entry_exports(&text);
            watched_files.push((path.clone(), hash));
            modules.push(SourceModule {
                root: "workspace".to_owned(),
                file: name.clone(),
                path: name,
                disk_path: Some(path.clone()),
                readonly: true,
                text,
                hash,
                exports,
            });
        }
        if modules.is_empty() {
            return Err(CoreError::simple(
                400,
                format!(
                    "Folder {} contains no readable UTF-8 .lyk files.",
                    folder.display()
                ),
            ));
        }
        let msg = format!(
            "Folder {} contains multiple .lyk files and no eval-config.json or main.lyk. Showing sources read-only; open a specific .lyk file to evaluate, or add main.lyk / eval-config.json.",
            folder.display()
        );
        let first_file = modules[0].file.clone();
        let base = modules[0].hash;
        let diagnostics = vec![serde_json::json!({
            "kind": "error",
            "code": "workspace",
            "message": msg,
            "loc": {
                "root": "workspace",
                "file": first_file,
            }
        })];
        let manifest = ManifestAssembly::for_multi_folder(&folder);
        Ok(Self {
            origin: SourceOnlyOrigin::MultiFileFolder { folder },
            modules,
            entry_index: 0,
            entry_name: None,
            single_cell: false,
            base,
            diagnostics,
            error_message: msg,
            generation: 1,
            readonly_clipboard: false,
            readonly_envelope: false,
            watched_files,
            manifest,
            assembly: SessionAssembly::default(),
            path_res: PathResolution::default(),
            library,
        })
    }

    pub(crate) fn from_envelope(
        ctx: EnvelopeSessionCtx,
        manifest: ManifestAssembly,
        assembly: SessionAssembly,
        library: ResourceLibrary,
        err: CoreError,
    ) -> Result<Self, CoreError> {
        let parsed: Value = serde_json::from_slice(&ctx.bytes).map_err(|_| err.clone())?;
        let (eval_cfg_str, eval_cfg) = match parsed.get("eval_config") {
            Some(Value::String(s)) => (s.clone(), serde_json::from_str::<Value>(s).ok()),
            Some(v @ Value::Object(_)) => (
                serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string()),
                Some(v.clone()),
            ),
            _ => return Err(err),
        };
        let entry_root = eval_cfg
            .as_ref()
            .and_then(|c| c.get("entry_root").and_then(|v| v.as_str()))
            .map(str::to_owned);
        let entry_file = eval_cfg
            .as_ref()
            .and_then(|c| c.get("entry_file").and_then(|v| v.as_str()))
            .map(str::to_owned);
        let entry_dir_key = eval_cfg
            .as_ref()
            .and_then(|c| {
                let er = entry_root.as_deref()?;
                c.get("roots")?.get(er)?.get("path")?.as_str()
            })
            .map(str::to_owned);

        let mut modules = Vec::new();
        let mut entry_text: Option<String> = None;
        if let Some(dirs) = parsed.get("directories").and_then(|v| v.as_object()) {
            for (dir_id, dir_val) in dirs {
                let root_label = eval_cfg
                    .as_ref()
                    .and_then(|c| c.get("roots")?.as_object())
                    .and_then(|roots| {
                        roots.iter().find_map(|(rid, rval)| {
                            (rval.get("path").and_then(|p| p.as_str()) == Some(dir_id.as_str()))
                                .then(|| rid.clone())
                        })
                    })
                    .unwrap_or_else(|| dir_id.clone());
                let Some(files) = dir_val.get("files").and_then(|v| v.as_object()) else {
                    continue;
                };
                for (rel, fval) in files {
                    if !rel.to_ascii_lowercase().ends_with(".lyk") {
                        continue;
                    }
                    let Some(text) = fval.get("text").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let hash = Hash::of(text.as_bytes());
                    let is_entry = entry_dir_key.as_deref() == Some(dir_id.as_str())
                        && entry_file.as_deref() == Some(rel.as_str());
                    if is_entry {
                        entry_text = Some(text.to_owned());
                    }
                    let module = SourceModule {
                        root: root_label.clone(),
                        file: rel.clone(),
                        path: rel.clone(),
                        disk_path: None,
                        readonly: true,
                        text: text.to_owned(),
                        hash,
                        exports: Vec::new(),
                    };
                    if is_entry {
                        modules.insert(0, module);
                    } else {
                        modules.push(module);
                    }
                }
            }
        }
        let cfg_hash = Hash::of(eval_cfg_str.as_bytes());
        modules.push(SourceModule {
            root: "config".to_owned(),
            file: "eval-config.json".to_owned(),
            path: "eval-config.json".to_owned(),
            disk_path: None,
            readonly: true,
            text: eval_cfg_str,
            hash: cfg_hash,
            exports: Vec::new(),
        });
        if modules.is_empty() {
            return Err(err);
        }
        let primary_root = modules[0].root.clone();
        let primary_file = modules[0].file.clone();
        let base = modules[0].hash;
        let diagnostics = diagnostics_from_error(&err, &primary_root, &primary_file);
        let path_res = resolve_path_netlists(
            &manifest,
            &assembly,
            &library,
            entry_text.as_deref(),
            Some(&ctx.entry_files),
            manifest.entry_name.as_deref(),
        );
        let entry_name = manifest.entry_name.clone();
        let single_cell = manifest.single_cell;
        Ok(Self {
            origin: SourceOnlyOrigin::Envelope(ctx),
            modules,
            entry_index: 0,
            entry_name,
            single_cell,
            base,
            diagnostics,
            error_message: err.message,
            generation: 1,
            readonly_clipboard: false,
            readonly_envelope: true,
            watched_files: Vec::new(),
            manifest,
            assembly,
            path_res,
            library,
        })
    }

    pub(crate) fn effective_netlist_map(&self) -> BTreeMap<String, PathBuf> {
        let mut map = self.path_res.unique_netlists.clone();
        for (k, v) in &self.assembly.manual_netlists {
            map.insert(k.clone(), v.clone());
        }
        map
    }

    pub(crate) fn effective_netlist_constraints(
        &self,
    ) -> BTreeMap<String, laylark_serve::NetlistConstraint> {
        let mut out = self.path_res.unique_constraints.clone();
        for k in self.assembly.manual_netlists.keys() {
            out.remove(k);
        }
        out
    }

    fn recompute_path_resolution(&mut self) {
        let active = self.entry_name.clone();
        self.recompute_path_resolution_for(active.as_deref());
    }

    fn recompute_path_resolution_for(&mut self, entry_override: Option<&str>) {
        let entry_text = self
            .modules
            .get(self.entry_index)
            .filter(|m| m.file.to_ascii_lowercase().ends_with(".lyk"))
            .map(|m| m.text.as_str());
        let env_files = match &self.origin {
            SourceOnlyOrigin::Envelope(ctx) => Some(&ctx.entry_files),
            _ => None,
        };
        self.path_res = resolve_path_netlists(
            &self.manifest,
            &self.assembly,
            &self.library,
            entry_text,
            env_files,
            entry_override,
        );
    }

    pub(crate) fn assembly_json(&self, library: &ResourceLibrary) -> Value {
        let mods_text: Vec<(String, String, String)> = self
            .modules
            .iter()
            .map(|m| (m.root.clone(), m.file.clone(), m.text.clone()))
            .collect();
        build_assembly_json(
            &self.manifest,
            &self.assembly,
            library,
            &self.path_res,
            &mods_text,
            &self.diagnostics,
            &[],
            self.entry_name.as_deref(),
        )
    }

    pub(crate) fn status_json_with_library(&self, library: &ResourceLibrary) -> String {
        let assembly = self.assembly_json(library);
        let mut obj = serde_json::Map::new();
        obj.insert("generation".into(), Value::String(format!("source:{}", self.generation)));
        obj.insert("base".into(), Value::String(self.base.to_string()));
        obj.insert("recorded_base".into(), Value::Null);
        obj.insert("stale".into(), Value::Bool(true));
        obj.insert("no_recording".into(), Value::Bool(true));
        obj.insert("diagnostics".into(), Value::Array(self.diagnostics.clone()));
        obj.insert(
            "content".into(),
            Value::String(
                "0000000000000000000000000000000000000000000000000000000000000000".into(),
            ),
        );
        obj.insert("invalidation".into(), Value::Null);
        if let Some(missing) = assembly
            .get("missing_netlists")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            obj.insert("missing_netlists".into(), Value::Array(missing.clone()));
        }
        obj.insert("assembly".into(), assembly);
        Value::Object(obj).to_string()
    }

    pub(crate) fn status_json(&self) -> String {
        self.status_json_with_library(&self.library)
    }

    pub(crate) fn load_json_with_library(&self, library: &ResourceLibrary) -> String {
        let assembly = self.assembly_json(library);
        let mods: Vec<Value> = self
            .modules
            .iter()
            .map(|m| {
                serde_json::json!({
                    "root": m.root,
                    "file": m.file,
                    "path": m.path,
                    "readonly": m.readonly,
                    "exports": m.exports,
                })
            })
            .collect();
        let mut obj = serde_json::Map::new();
        obj.insert(
            "entry_name".into(),
            if self.single_cell {
                Value::Null
            } else {
                Value::String(self.entry_name.clone().unwrap_or_default())
            },
        );
        obj.insert("entry".into(), Value::from(self.entry_index));
        obj.insert("modules".into(), Value::Array(mods));
        obj.insert("no_recording".into(), Value::Bool(true));
        if let Some(missing) = assembly
            .get("missing_netlists")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            obj.insert("missing_netlists".into(), Value::Array(missing.clone()));
        }
        obj.insert("assembly".into(), assembly);
        if self.readonly_clipboard {
            obj.insert("readonly_clipboard".into(), Value::Bool(true));
        }
        if self.readonly_envelope {
            obj.insert("readonly_envelope".into(), Value::Bool(true));
        }
        Value::Object(obj).to_string()
    }

    pub(crate) fn load_json(&self) -> String {
        self.load_json_with_library(&self.library)
    }

    pub(crate) fn handle_request(&mut self, path: &str, body: &[u8]) -> Result<Response<'_>, u16> {
        match path {
            "/status" if body.is_empty() => Ok(Response::Json(self.status_json())),
            "/load" if body.is_empty() => Ok(Response::Json(self.load_json())),
            "/file" => {
                let Json::Object(fields) = parse_json_body(body)? else {
                    return Err(400);
                };
                let (Some(Json::String(root)), Some(Json::String(file))) =
                    (fields.get("root"), fields.get("file"))
                else {
                    return Err(400);
                };
                if fields.len() != 2 {
                    return Err(400);
                }
                let m = self
                    .modules
                    .iter()
                    .find(|m| m.root == *root && m.file == *file)
                    .ok_or(404u16)?;
                let reply = serde_json::json!({
                    "root": m.root,
                    "file": m.file,
                    "readonly": m.readonly,
                    "text": m.text,
                });
                Ok(Response::Json(reply.to_string()))
            }
            "/source" if body.is_empty() => {
                let m = self.modules.get(self.entry_index).ok_or(404u16)?;
                Ok(Response::Data(std::borrow::Cow::Owned(
                    m.text.as_bytes().to_vec(),
                )))
            }
            "/save" => {
                if self.readonly_clipboard || self.readonly_envelope {
                    return Err(403);
                }
                let Json::Object(m) = parse_json_body(body)? else {
                    return Err(400);
                };
                let (Some(Json::String(base_str)), Some(Json::String(text))) =
                    (m.get("base"), m.get("text"))
                else {
                    return Err(400);
                };
                if m.len() != 2 {
                    return Err(400);
                }
                let expected = parse_hash_hex(base_str).ok_or(400u16)?;
                let saved = self.save_entry(expected, text).map_err(|e| match e.kind() {
                    io::ErrorKind::AlreadyExists => 409u16,
                    io::ErrorKind::PermissionDenied => 403,
                    _ => 503,
                })?;
                Ok(Response::Json(format!(r#"{{"saved":"{saved}"}}"#)))
            }
            "/check" | "/gds" | "/manifest" | "/evidence" | "/report" | "/record"
            | "/inventory" | "/node_refs" | "/replay" | "/replay_interval" => Err(409),
            _ => Err(404),
        }
    }

    fn save_entry(&mut self, expected: Hash, text: &str) -> io::Result<Hash> {
        let entry = self
            .modules
            .get(self.entry_index)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        if entry.readonly {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let disk_path = entry
            .disk_path
            .clone()
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let parent = disk_path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        laylark_serve::resolve_grant(parent)?;

        let verify = || -> io::Result<fs::Permissions> {
            let meta = fs::symlink_metadata(&disk_path)?;
            if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.permissions().readonly() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if expected != self.base {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let cur_hash = file_hash_if_regular(&disk_path).ok_or(io::ErrorKind::PermissionDenied)?;
            if cur_hash != expected {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Ok(meta.permissions())
        };

        let perms = verify()?;
        let temp = disk_path.with_file_name(format!(".laylark-save-{}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.create_new(true).write(true).open(&temp)?;
        let result = (|| {
            f.write_all(text.as_bytes())?;
            f.flush()?;
            f.set_permissions(perms)?;
            drop(f);
            verify()?;
            fs::rename(&temp, &disk_path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result?;

        let new_hash = Hash::of(text.as_bytes());
        self.base = new_hash;
        if let Some(m) = self.modules.get_mut(self.entry_index) {
            m.text = text.to_owned();
            m.hash = new_hash;
            m.exports = extract_entry_exports(text);
        }
        // Keep `watched_files` at the last-evaluated hashes so the next `refresh(false)`
        // sees the change and immediately attempts to evaluate and promote to a full Design.
        Ok(new_hash)
    }

    fn disk_changed(&self) -> bool {
        match &self.origin {
            SourceOnlyOrigin::Envelope(_) => false,
            SourceOnlyOrigin::MultiFileFolder { folder } => {
                if folder.join("eval-config.json").is_file() || folder.join("main.lyk").is_file() {
                    return true;
                }
                self.watched_files
                    .iter()
                    .any(|(p, h)| file_hash_if_regular(p) != Some(*h))
            }
            SourceOnlyOrigin::File { .. } | SourceOnlyOrigin::Config { .. } => self
                .watched_files
                .iter()
                .any(|(p, h)| file_hash_if_regular(p) != Some(*h)),
        }
    }

    fn try_open_prepared(
        &self,
        entry_override: Option<String>,
        library: &ResourceLibrary,
    ) -> Result<Option<(PreparedDesign, Option<String>)>, CoreError> {
        let effective_netlists = self.effective_netlist_map();
        let effective_constraints = self.effective_netlist_constraints();
        let extra_gds_search_paths = valid_library_gds_paths(&self.manifest, library);
        match &self.origin {
            SourceOnlyOrigin::File {
                entry,
                workspace_root,
                entry_name,
                ..
            } => {
                let effective = entry_override.or_else(|| entry_name.clone());
                let options = DesignOptions {
                    entry_name: effective.clone(),
                    workspace_root: workspace_root.clone(),
                    mounts: self.assembly.manual_mounts.clone(),
                    netlist_map: effective_netlists,
                    netlist_constraints: effective_constraints,
                    extra_gds_search_paths,
                    allow_missing_netlists: true,
                    checker: Some(laylark_serve::offline_checker!(laylark_check)),
                    ..DesignOptions::default()
                };
                PreparedDesign::open(entry.clone(), options)
                    .map(|d| Some((d, effective)))
                    .map_err(format_open_error)
            }
            SourceOnlyOrigin::Config { file, entry_name } => {
                let effective = entry_override.or_else(|| entry_name.clone());
                let options = DesignOptions {
                    entry_name: effective.clone(),
                    mounts: self.assembly.manual_mounts.clone(),
                    netlist_map: effective_netlists,
                    netlist_constraints: effective_constraints,
                    extra_gds_search_paths,
                    allow_missing_netlists: true,
                    checker: Some(laylark_serve::offline_checker!(laylark_check)),
                    ..DesignOptions::default()
                };
                PreparedDesign::open_config(file.clone(), options)
                    .map(|d| Some((d, effective)))
                    .map_err(format_open_error)
            }
            SourceOnlyOrigin::MultiFileFolder { folder } => {
                let cfg = folder.join("eval-config.json");
                if cfg.is_file() {
                    let options = DesignOptions {
                        entry_name: entry_override.clone(),
                        extra_gds_search_paths,
                        allow_missing_netlists: true,
                        checker: Some(laylark_serve::offline_checker!(laylark_check)),
                        ..DesignOptions::default()
                    };
                    return PreparedDesign::open_config(cfg, options)
                        .map(|d| Some((d, entry_override)))
                        .map_err(format_open_error);
                }
                let main = folder.join("main.lyk");
                if main.is_file() {
                    let options = DesignOptions {
                        entry_name: entry_override.clone(),
                        workspace_root: Some(folder.clone()),
                        extra_gds_search_paths,
                        allow_missing_netlists: true,
                        checker: Some(laylark_serve::offline_checker!(laylark_check)),
                        ..DesignOptions::default()
                    };
                    return PreparedDesign::open(main, options)
                        .map(|d| Some((d, entry_override)))
                        .map_err(format_open_error);
                }
                Ok(None)
            }
            SourceOnlyOrigin::Envelope(ctx) => {
                let options = DesignOptions {
                    mounts: self.assembly.manual_mounts.clone(),
                    netlist_map: effective_netlists,
                    netlist_constraints: effective_constraints,
                    allow_missing_netlists: true,
                    checker: Some(laylark_serve::offline_checker!(laylark_check)),
                    ..DesignOptions::default()
                };
                let res = if ctx.env_opts.allow_remote {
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
                };
                res.map(|d| Some((d, None))).map_err(format_open_error)
            }
        }
    }

    fn reload_sources_after_failure(&mut self, err: CoreError, library: &ResourceLibrary) {
        self.library = library.clone();
        match self.origin.clone() {
            SourceOnlyOrigin::File {
                entry,
                workspace_root,
                entry_name,
                readonly_clipboard,
            } => {
                let manifest = ManifestAssembly::for_file(
                    &entry,
                    workspace_root.as_deref(),
                    entry_name.clone(),
                    readonly_clipboard,
                );
                if let Ok(next) = Self::from_file(
                    entry,
                    workspace_root,
                    entry_name,
                    readonly_clipboard,
                    manifest,
                    self.assembly.clone(),
                    library.clone(),
                    err.clone(),
                ) {
                    self.modules = next.modules;
                    self.entry_index = next.entry_index;
                    self.base = next.base;
                    self.diagnostics = next.diagnostics;
                    self.error_message = next.error_message;
                    self.watched_files = next.watched_files;
                    self.manifest = next.manifest;
                    self.path_res = next.path_res;
                } else {
                    self.diagnostics = diagnostics_from_error(&err, "workspace", "main.lyk");
                    self.error_message = err.message;
                }
            }
            SourceOnlyOrigin::Config { file, entry_name } => {
                let manifest = ManifestAssembly::from_config_file(&file, entry_name.clone());
                if let Ok(next) = Self::from_config(
                    file,
                    entry_name,
                    manifest,
                    self.assembly.clone(),
                    library.clone(),
                    err.clone(),
                ) {
                    self.modules = next.modules;
                    self.entry_index = next.entry_index;
                    self.base = next.base;
                    self.diagnostics = next.diagnostics;
                    self.error_message = next.error_message;
                    self.watched_files = next.watched_files;
                    self.manifest = next.manifest;
                    self.path_res = next.path_res;
                } else {
                    self.diagnostics = diagnostics_from_error(&err, "config", "eval-config.json");
                    self.error_message = err.message;
                }
            }
            SourceOnlyOrigin::MultiFileFolder { folder } => {
                let mut lyk_files: Vec<PathBuf> = fs::read_dir(&folder)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_file()
                            && p.extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("lyk"))
                    })
                    .collect();
                lyk_files.sort();
                if let Ok(next) = Self::from_multi_lyk_folder(folder, &lyk_files, library.clone()) {
                    self.modules = next.modules;
                    self.entry_index = next.entry_index;
                    self.base = next.base;
                    self.watched_files = next.watched_files;
                    self.manifest = next.manifest;
                    self.path_res = next.path_res;
                }
                self.diagnostics = diagnostics_from_error(&err, "workspace", "main.lyk");
                self.error_message = err.message;
            }
            SourceOnlyOrigin::Envelope(_) => {
                let primary_root = self
                    .modules
                    .get(self.entry_index)
                    .map(|m| m.root.clone())
                    .unwrap_or_else(|| self.manifest.entry_root.clone());
                let primary_file = self
                    .modules
                    .get(self.entry_index)
                    .map(|m| m.file.clone())
                    .unwrap_or_else(|| self.manifest.entry_file.clone());
                self.diagnostics = diagnostics_from_error(&err, &primary_root, &primary_file);
                self.error_message = err.message;
                self.recompute_path_resolution();
            }
        }
        self.generation = self.generation.saturating_add(1);
    }

    pub(crate) fn refresh_with_library(
        &mut self,
        force: bool,
        library: &ResourceLibrary,
    ) -> PromoteOutcome {
        let lib_changed = self.library != *library;
        if lib_changed {
            self.library = library.clone();
            self.recompute_path_resolution();
        }
        if !force && !lib_changed && !self.disk_changed() {
            return PromoteOutcome::Unchanged;
        }
        // Re-sync entry text from disk before recomputing PATH so edits adding/changing netlists
        // are picked up on the first open attempt.
        if let SourceOnlyOrigin::File { entry, .. } = &self.origin
            && let Ok((text, _, _)) = read_regular_utf8_file(entry)
        {
            self.path_res = resolve_path_netlists(
                &self.manifest,
                &self.assembly,
                library,
                Some(&text),
                None,
                self.entry_name.as_deref(),
            );
        } else if let SourceOnlyOrigin::Config { file, entry_name } = &self.origin {
            self.manifest = ManifestAssembly::from_config_file(file, entry_name.clone());
            if let Some(dir) = self.manifest.entry_root_disk_dir()
                && let Some(entry_path) = resolve_relative_safe(&dir, &self.manifest.entry_file)
                && let Ok((text, _, _)) = read_utf8_source_file(&entry_path)
            {
                self.path_res = resolve_path_netlists(
                    &self.manifest,
                    &self.assembly,
                    library,
                    Some(&text),
                    None,
                    self.entry_name.as_deref(),
                );
            }
        }
        match self.try_open_prepared(None, library) {
            Ok(Some((prepared, effective_entry))) => {
                PromoteOutcome::Promoted(Box::new(prepared), effective_entry)
            }
            Ok(None) => {
                if !force && !lib_changed && !self.disk_changed() {
                    return PromoteOutcome::Unchanged;
                }
                let err = CoreError::simple(400, self.error_message.clone());
                self.reload_sources_after_failure(err, library);
                PromoteOutcome::StillSourceOnly
            }
            Err(err) => {
                self.reload_sources_after_failure(err, library);
                PromoteOutcome::StillSourceOnly
            }
        }
    }

    pub(crate) fn try_select_entry(
        &mut self,
        body: &[u8],
        library: &ResourceLibrary,
    ) -> Result<(Box<PreparedDesign>, Option<String>), EntryError> {
        use EntryError::Rejected;
        if self.readonly_clipboard || self.readonly_envelope {
            return Err(Rejected(403));
        }
        if matches!(self.origin, SourceOnlyOrigin::MultiFileFolder { .. }) {
            return Err(Rejected(403));
        }
        let Json::Object(mut fields) = parse_json_body(body).map_err(Rejected)? else {
            return Err(Rejected(400));
        };
        if fields.len() != 1 {
            return Err(Rejected(400));
        }
        let requested = match fields.remove("entry_name") {
            Some(Json::Null) => None,
            Some(Json::String(name)) if !name.is_empty() => Some(name),
            _ => return Err(Rejected(400)),
        };
        self.library = library.clone();
        let prev_path_res = self.path_res.clone();
        self.recompute_path_resolution_for(requested.as_deref());
        match self.try_open_prepared(requested.clone(), library) {
            Ok(Some((prepared, effective))) => Ok((Box::new(prepared), effective)),
            Ok(None) => {
                self.path_res = prev_path_res;
                Err(Rejected(400))
            }
            Err(err) => {
                self.path_res = prev_path_res;
                let diag = err
                    .diagnostics
                    .as_ref()
                    .and_then(|list| list.first())
                    .map(|v| v.to_string());
                self.reload_sources_after_failure(err, library);
                Err(EntryError::Evaluation(diag))
            }
        }
    }

    pub(crate) fn apply_assembly(
        &mut self,
        patch: &AssemblyPatch,
        library: &ResourceLibrary,
    ) -> Result<PromoteOutcome, CoreError> {
        let prev_assembly = self.assembly.clone();
        let prev_path_res = self.path_res.clone();
        let prev_library = self.library.clone();

        let next_assembly = self.assembly.apply_patch(&self.manifest, patch)?;
        self.library = library.clone();
        self.assembly = next_assembly;
        self.recompute_path_resolution();

        match self.try_open_prepared(None, library) {
            Ok(Some((prepared, effective))) => {
                Ok(PromoteOutcome::Promoted(Box::new(prepared), effective))
            }
            Ok(None) => Ok(PromoteOutcome::StillSourceOnly),
            Err(err) => {
                // Reject invalid envelope/config patch attempts (e.g. InvalidInput -> 400) without mutating state.
                if err.status == 400 && matches!(self.origin, SourceOnlyOrigin::Envelope(_)) {
                    self.assembly = prev_assembly;
                    self.path_res = prev_path_res;
                    self.library = prev_library;
                    return Err(err);
                }
                self.reload_sources_after_failure(err, library);
                Ok(PromoteOutcome::StillSourceOnly)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::{ManifestAssembly, SessionAssembly, resolve_path_netlists};
    use crate::settings::ResourceLibrary;

    #[test]
    fn extract_entry_netlists_resolves_top_level_schematic_constant_and_local_hit() {
        let src = r#"from __future__ import laylark_0_2

load("@cells/sky130.lyk", "Sky130")

SCHEMATIC = {"sch": {"path": "ota.spi", "format": "spice"}}
MULTILINE_NETS = {
    "sch": {
        "path": "nested/ota.spi",  # inline comment
        "roots": ["local", "shared"],
        "format": "spice",
        "section": "tt",
        "md5": "0123456789abcdef0123456789abcdef",
    },
    "aux": "aux.cdl",
}
ALIASED = MULTILINE_NETS
PAREN_NETS = (
    {"bias": {"path": "bias.sp", "format": "spectre"}}
)

@entry(tech=Sky130, dbu=Sky130.dbu, grid=Sky130.grid)
def sky():
    pass

@entry(tech=Sky130, dbu=Sky130.dbu, grid=Sky130.grid, netlists=SCHEMATIC)
def sky_ota2():
    sch = netlist("sch").subckts["ota"]

@entry(netlists=ALIASED)
def multi_entry():
    sch = netlist("sch")

@entry(netlists=PAREN_NETS)
def paren_entry():
    b = netlist("bias")
"#;

        assert!(extract_entry_netlists_for(src, Some("sky")).is_empty());
        assert_eq!(
            extract_entry_netlists_for(src, Some("sky_ota2")),
            vec![DeclaredNetlist {
                name: "sch".to_owned(),
                path: "ota.spi".to_owned(),
                roots: Vec::new(),
                format: Some("spice".to_owned()),
                section: None,
                md5: None,
            }]
        );
        assert_eq!(
            extract_entry_netlists_for(src, Some("multi_entry")),
            vec![
                DeclaredNetlist {
                    name: "sch".to_owned(),
                    path: "nested/ota.spi".to_owned(),
                    roots: vec!["local".to_owned(), "shared".to_owned()],
                    format: Some("spice".to_owned()),
                    section: Some("tt".to_owned()),
                    md5: Some("0123456789abcdef0123456789abcdef".to_owned()),
                },
                DeclaredNetlist {
                    name: "aux".to_owned(),
                    path: "aux.cdl".to_owned(),
                    roots: Vec::new(),
                    format: None,
                    section: None,
                    md5: None,
                },
            ]
        );
        assert_eq!(
            extract_entry_netlists_for(src, Some("paren_entry")),
            vec![DeclaredNetlist {
                name: "bias".to_owned(),
                path: "bias.sp".to_owned(),
                roots: Vec::new(),
                format: Some("spectre".to_owned()),
                section: None,
                md5: None,
            }]
        );

        // Verify local app/ota.spi hit prevents false PATH override / false missing_netlists.
        let tmp = std::env::temp_dir().join(format!(
            "laylark_schematic_const_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let app_dir = tmp.join("app");
        let path_dir = tmp.join("search_path");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&path_dir).unwrap();
        fs::write(app_dir.join("main.lyk"), src).unwrap();
        fs::write(app_dir.join("ota.spi"), "* local ota\n.subckt ota a b\n.ends\n").unwrap();
        fs::write(path_dir.join("ota.spi"), "* search path decoy\n.subckt ota a b\n.ends\n").unwrap();
        let cfg_path = tmp.join("eval-config.json");
        fs::write(
            &cfg_path,
            r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "entry_root": "app",
  "entry_file": "main.lyk",
  "entry_name": "sky_ota2",
  "roots": { "app": { "path": "app" } }
}"#,
        )
        .unwrap();

        let manifest = ManifestAssembly::from_config_file(&cfg_path, Some("sky_ota2".to_owned()));
        let library = ResourceLibrary {
            roots: Vec::new(),
            search_paths: vec![path_dir.to_string_lossy().into_owned()],
        };
        let res = resolve_path_netlists(
            &manifest,
            &SessionAssembly::default(),
            &library,
            Some(src),
            None,
            Some("sky_ota2"),
        );
        assert!(
            res.local_netlists.contains_key("sch"),
            "local app/ota.spi must be detected in local_netlists: {:?}",
            res.local_netlists
        );
        assert!(
            res.unique_netlists.is_empty(),
            "local app/ota.spi hit must not be overridden by PATH: {:?}",
            res.unique_netlists
        );
        assert!(
            res.ambiguous_netlists.is_empty(),
            "local app/ota.spi hit must not report ambiguous PATH netlists: {:?}",
            res.ambiguous_netlists
        );

        // Removing local app/ota.spi falls back to PATH while preserving `format: "spice"` from SCHEMATIC.
        fs::remove_file(app_dir.join("ota.spi")).unwrap();
        let res_path = resolve_path_netlists(
            &manifest,
            &SessionAssembly::default(),
            &library,
            Some(src),
            None,
            Some("sky_ota2"),
        );
        assert!(res_path.local_netlists.is_empty());
        assert!(res_path.unique_netlists.contains_key("sch"));
        assert_eq!(
            res_path
                .unique_constraints
                .get("sch")
                .and_then(|c| c.format.as_deref()),
            Some("spice")
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
