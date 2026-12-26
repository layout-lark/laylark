//! Translate editor URIs to caller-granted host paths and overlay open documents.
use crate::{PARAMS, Result, document::Document, wire::Buffer};
use laylark_diag::{Diagnostic, RootId, VPath, render};
use laylark_eval::{EvalError, Project};
use laylark_host::{Host, HostError, HostErrorKind, MemHost, Overlay, RootKind};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Arc;

mod config;
mod inputs;
use config::Assembly;

/// A caller-granted workspace at root zero. Additional mounted host roots
/// use their absolute directory names. Only these grants can back logical roots.
pub struct Workspace {
    host: Arc<dyn Host>,
    grants: BTreeMap<RootId, String>,
    assembly: std::result::Result<Assembly, Box<Diagnostic>>,
}

fn decode(uri: &str) -> Option<String> {
    let raw = uri.strip_prefix("file:///")?;
    if raw.contains(['?', '#']) || raw.starts_with(['/', '\\']) || raw.len() > 8192 {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(raw.len()).ok()?;
    let mut iter = raw.bytes();
    while let Some(b) = iter.next() {
        let b = if b == b'%' {
            let hi = char::from(iter.next()?).to_digit(16)?;
            let lo = char::from(iter.next()?).to_digit(16)?;
            let decoded = u8::try_from(hi * 16 + lo).ok()?;
            if matches!(decoded, b'/' | b'\\') {
                return None;
            }
            decoded
        } else {
            b
        };
        if b.is_ascii_control() {
            return None;
        }
        bytes.push(b);
    }
    if bytes.get(1) == Some(&b':')
        && let Some(drive) = bytes.first_mut()
    {
        drive.make_ascii_lowercase();
        for b in &mut bytes {
            if *b == b'\\' {
                *b = b'/';
            }
        }
    } else if bytes.contains(&b'\\') {
        return None;
    }
    String::from_utf8(bytes).ok()
}

// Standalone diagnostics use a logical filename without acquiring a disk capability.
pub(crate) fn standalone_path(uri: &str) -> Option<VPath> {
    decode(uri)
        .and_then(|path| {
            let leaf = path.rsplit('/').next()?;
            if leaf.is_empty() {
                return None;
            }
            VPath::new(RootId(0), leaf).ok()
        })
        .or_else(|| VPath::new(RootId(0), "buffer.lyk").ok())
}

/// URI equivalence is also useful in single-file mode, without an OS grant.
pub(crate) fn same_file_uri(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (decode(a), decode(b)) else { return false };
    a == b || (a.as_bytes().get(1) == Some(&b':') && a.eq_ignore_ascii_case(&b))
}

pub(crate) fn encode(path: &str) -> Result<String> {
    let mut out = Buffer::default();
    out.write_str("file:///")?;
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.write_char(char::from(b))?;
        } else {
            write!(out, "%{b:02X}")?;
        }
    }
    Ok(out.0)
}

fn relative<'a>(base: &str, decoded: &'a str) -> Option<&'a str> {
    let prefix = decoded.get(..base.len())?;
    if prefix == base
        || (base.as_bytes().get(1) == Some(&b':') && prefix.eq_ignore_ascii_case(base))
    {
        decoded.get(base.len()..)
    } else {
        None
    }
}

impl Workspace {
    pub fn new(host: Arc<dyn Host>, root_uri: &str) -> Result<Self> {
        if !host.roots().iter().any(|r| r.id == RootId(0) && r.kind == RootKind::Workspace) {
            return Err(PARAMS);
        }
        let mut root = decode(root_uri).ok_or(PARAMS)?;
        if root.split('/').any(|s| matches!(s, "." | ".." | ".git")) {
            return Err(PARAMS);
        }
        if !root.is_empty() && !root.ends_with('/') {
            root.try_reserve(1)?;
            root.push('/');
        }
        let mut grants = BTreeMap::from([(RootId(0), root)]);
        for r in host.roots().iter().filter(|r| r.kind == RootKind::Mounted) {
            let absolute = r.name.replace('\\', "/");
            if !absolute.starts_with('/') && absolute.as_bytes().get(1) != Some(&b':') {
                continue;
            }
            let mut dir = absolute.trim_start_matches('/').trim_end_matches('/').to_owned();
            if dir.split('/').any(|s| matches!(s, "." | ".." | ".git")) {
                return Err(PARAMS);
            }
            if !dir.is_empty() {
                dir.push('/');
            }
            grants.insert(r.id, dir);
        }
        let mut ws = Self { host, grants, assembly: Ok(Assembly::default()) };
        ws.refresh(&[]);
        Ok(ws)
    }

    pub(crate) fn config_error(&self) -> Option<&Diagnostic> {
        self.assembly.as_ref().err().map(AsRef::as_ref)
    }

    fn windows(&self, root: RootId) -> bool {
        self.grants.get(&root).is_some_and(|s| s.as_bytes().get(1) == Some(&b':'))
    }

    fn same(&self, a: &VPath, b: &VPath) -> bool {
        a == b
            || (self.windows(a.root())
                && a.root() == b.root()
                && a.rel().eq_ignore_ascii_case(b.rel()))
    }

    // An absent directory may later be materialized by an open buffer.
    pub(crate) fn affects(&self, input: &VPath, changed: &VPath) -> bool {
        if changed.starts_with(input) || self.same(input, changed) {
            return true;
        }
        let n = input.rel().len();
        self.windows(input.root())
            && input.root() == changed.root()
            && changed.rel().as_bytes().get(n) == Some(&b'/')
            && changed.rel().get(..n).is_some_and(|prefix| prefix.eq_ignore_ascii_case(input.rel()))
    }

    // Canonicalize the existing prefix in the lower host, even if the
    // overlay has already created directories for the missing suffix.
    fn missing_path(&self, path: &VPath) -> std::result::Result<VPath, HostError> {
        let mut parent = path.parent();
        while let Some(dir) = parent {
            if let Some(real) = self.host.canonical(&dir)? {
                let suffix = path.rel().strip_prefix(dir.rel()).ok_or_else(|| {
                    HostError::new(HostErrorKind::Escapes, path, "invalid parent")
                })?;
                let suffix = suffix.trim_start_matches('/');
                // MemHost is case-sensitive. Give siblings one key for each
                // missing Windows directory, preserving the real prefix and leaf.
                let mut folded = String::new();
                let suffix = if self.windows(path.root())
                    && let Some((dirs, leaf)) = suffix.rsplit_once('/')
                {
                    folded.try_reserve_exact(suffix.len()).map_err(|_| {
                        HostError::new(HostErrorKind::Io, path, "path allocation failed")
                    })?;
                    folded.push_str(dirs);
                    folded.make_ascii_lowercase();
                    folded.push('/');
                    folded.push_str(leaf);
                    folded.as_str()
                } else {
                    suffix
                };
                return real.join(suffix).map_err(|_| {
                    HostError::new(HostErrorKind::Escapes, path, "invalid path suffix")
                });
            }
            parent = dir.parent();
        }
        Ok(path.clone())
    }

    fn granted(&self, decoded: &str) -> Option<VPath> {
        self.grants
            .keys()
            .filter_map(|&id| self.in_grant(id, decoded))
            .min_by_key(|p| p.rel().len())
    }

    fn in_grant(&self, id: RootId, decoded: &str) -> Option<VPath> {
        let rel = relative(self.grants.get(&id)?, decoded)?;
        if rel.contains(':') {
            return None;
        }
        let path = VPath::new(id, rel).ok()?;
        if path.touches_git()
            || self.windows(id)
                && path
                    .segments()
                    .any(|s| s.eq_ignore_ascii_case(".git") || s.ends_with([' ', '.']))
        {
            return None;
        }
        Some(path)
    }

    fn physical_in(&self, id: RootId, decoded: &str) -> Option<VPath> {
        let path = self.in_grant(id, decoded)?;
        if path.is_root() {
            return None;
        }
        // Never turn a host refusal into a new file in the upper layer.
        self.host.canonical(&path).ok()?.or_else(|| self.missing_path(&path).ok())
    }

    pub(crate) fn paths(&self, uri: &str) -> Vec<VPath> {
        let Some(decoded) = decode(uri) else { return Vec::new() };
        // Host root numbers are capabilities. The same absolute pathname can
        // have a different authorized spelling in each overlapping grant.
        let mut paths: Vec<_> =
            self.grants.keys().filter_map(|&id| self.physical_in(id, &decoded)).collect();
        // A link outside a nested grant can also point into that grant.
        for i in 0..paths.len() {
            if paths.len() == self.grants.len() {
                break;
            }
            let path = &paths[i];
            let Some(base) = self.grants.get(&path.root()) else { continue };
            let real = format!("{base}{}", path.rel());
            if real == decoded {
                continue;
            }
            for &id in self.grants.keys() {
                if !paths.iter().any(|p| p.root() == id)
                    && let Some(other) = self.physical_in(id, &real)
                {
                    paths.push(other);
                }
            }
        }
        paths
    }

    pub(crate) fn overlaps(&self, a: &[VPath], b: &[VPath]) -> bool {
        a.iter().any(|p| b.iter().any(|q| self.same(p, q)))
    }

    pub(crate) fn uri(&self, path: &VPath, docs: &[Document]) -> Result<String> {
        let real = match self.host.canonical(path) {
            Ok(None) => self.missing_path(path).ok(),
            result => result.ok().flatten(),
        };
        let path = real.as_ref().unwrap_or(path);
        if let Some(doc) = docs.iter().find(|d| d.paths.iter().any(|p| self.same(p, path))) {
            return Ok(doc.uri.clone());
        }
        let mut text = Buffer::default();
        write!(text, "{}{}", self.grants.get(&path.root()).ok_or(PARAMS)?, path.rel())?;
        encode(&text.0)
    }

    // A partial load item can fail the caller before I-10 returns a
    // Project. Load just the routed module against the unchanged snapshot.
    pub(crate) fn completion_module(
        &self,
        docs: &[Document],
        snapshot: &Snapshot,
        path: &VPath,
    ) -> Option<Project> {
        let assembly = self.assembly.as_ref().ok()?;
        let inputs = inputs::Inputs::new(&snapshot.host, self, assembly, docs);
        assembly.load_module(&inputs, path).ok()
    }

    pub(crate) fn load(
        &self,
        docs: &mut [Document],
        index: usize,
        member: Option<std::ops::Range<usize>>,
    ) -> Result<Option<Snapshot>> {
        // A save can materialize a shared directory with a different spelling.
        // Refresh every key once for the entry, overlay, Inputs and URI lookup.
        for doc in docs.iter_mut() {
            doc.paths = self.paths(&doc.uri);
            self.locate(doc);
        }
        let Some(entry) = docs.get(index).and_then(|d| d.paths.first()).cloned() else {
            return Ok(None);
        };
        let mut upper = MemHost::new();
        for root in self.host.roots() {
            if upper.add_root(root.kind, "") != root.id {
                return Err(PARAMS);
            }
        }
        for i in 0..docs.len() {
            let doc = docs.get(i).ok_or(PARAMS)?;
            if doc.paths.is_empty() {
                continue;
            }
            // A new link can make formerly distinct buffers aliases. Prefer
            // the entry, otherwise keep the first buffer and its URI together.
            if i != index
                && (self.overlaps(&doc.paths, &docs[index].paths)
                    || docs[..i].iter().any(|prior| self.overlaps(&doc.paths, &prior.paths)))
            {
                docs[i].paths.clear();
                continue;
            }
            let mut blob = doc.blob.clone();
            // Complete a dangling member access without moving any byte offset.
            if i == index
                && let Some(range) = &member
            {
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(blob.len())?;
                bytes.extend_from_slice(&blob);
                bytes.get_mut(range.clone()).ok_or(PARAMS)?.fill(b' ');
                blob = bytes.into();
            }
            for path in &doc.paths {
                // An earlier buffer may have materialized a directory here.
                if i != index && upper.stat(path).map_err(|_| PARAMS)?.is_some() {
                    continue;
                }
                upper.insert_blob(path, blob.clone()).map_err(|_| PARAMS)?;
            }
        }
        let host = Overlay::new(Arc::new(upper), self.host.clone());
        let assembly = match &self.assembly {
            Ok(a) => a,
            Err(d) => {
                return Ok(Some(Snapshot {
                    host,
                    entry,
                    loaded: Err(EvalError::Diagnostic(d.clone())),
                    paths: BTreeMap::new(),
                }));
            }
        };
        let Some(caller) = assembly.owner(&docs[index]) else { return Ok(None) };
        let inputs = inputs::Inputs::new(&host, self, assembly, docs);
        let loaded = assembly.load_module(&inputs, &caller);
        let paths = inputs.finish()?;
        Ok(Some(Snapshot { host, entry, loaded, paths }))
    }
}

pub(crate) struct Snapshot {
    pub host: Overlay,
    pub entry: VPath,
    pub paths: BTreeMap<VPath, VPath>,
    pub loaded: std::result::Result<Project, EvalError>,
}

impl Snapshot {
    pub(crate) fn physical(&self, path: &VPath) -> Result<&VPath> {
        self.paths.get(path).ok_or(PARAMS)
    }
}

impl render::Sources for Workspace {
    fn root_id(&self, root: RootId) -> Option<&str> {
        self.assembly.as_ref().ok()?.roots.get(root.0 as usize).map(|r| r.name.as_str())
    }

    fn display(&self, path: &VPath) -> String {
        path.rel().to_owned()
    }
}
