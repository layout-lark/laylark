//! Native, single-entry workspace previews. Parsing and inspection perform no I/O.
#![forbid(unsafe_code)]
use laylark_host::{Host, MemHost, RootKind, VPath};
use laylark_record::sidecar::Json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
mod fetch;
mod inspect;
pub(crate) mod sha256;
#[cfg(test)]
mod tests;
pub use fetch::{ApprovedHttpsFetcher, OfflineFetcher, RemoteFetcher};
pub use inspect::{
    EntrySummary, EnvelopeInspection, InlineFile, LocalDirectory, LocalFile, RemoteFile,
};

const SCHEMA: &str = "laylark.workspace_envelope";
pub const MAX_DOCUMENT_BYTES: u64 = 64 << 20;
type Map = BTreeMap<String, Json>;
fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}
fn object(v: &Json) -> io::Result<&Map> {
    if let Json::Object(m) = v { Ok(m) } else { Err(bad("expected envelope object")) }
}
fn string(v: &Json) -> io::Result<&str> {
    if let Json::String(s) = v { Ok(s) } else { Err(bad("expected string")) }
}
fn get<'a>(m: &'a Map, k: &str) -> io::Result<&'a Json> {
    m.get(k).ok_or_else(|| bad(&format!("missing {k}")))
}
fn field<'a>(m: &'a Map, k: &str) -> io::Result<&'a str> {
    string(get(m, k)?)
}
fn exact(m: &Map, n: usize) -> io::Result<()> {
    if m.len() != n {
        return Err(bad("unknown or missing envelope field"));
    }
    Ok(())
}
fn document(bytes: &[u8]) -> io::Result<Json> {
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(bad("workspace envelope too large"));
    }
    // I-06 checks decoded keys recursively, including escaped equivalents,
    // and keeps numbers as lexemes.
    Json::parse(std::str::from_utf8(bytes).map_err(|_| bad("invalid UTF-8"))?)
        .map_err(io::Error::other)
}
pub fn is_envelope_json(bytes: &[u8]) -> bool {
    matches!(document(bytes), Ok(Json::Object(m)) if field(&m, "schema").ok() == Some(SCHEMA))
}

#[derive(Clone, Debug)]
pub struct EnvelopeOptions {
    pub allow_remote: bool,
    pub allowed_origins: Vec<String>,
    pub max_remote_bytes: u64,
}
impl Default for EnvelopeOptions {
    fn default() -> Self {
        Self { allow_remote: false, allowed_origins: vec![], max_remote_bytes: 8 << 20 }
    }
}
enum Source {
    Local,
    Text(String),
    Remote { url: String, origin: String },
}
struct Item {
    size: u64,
    sha256: String,
    source: Source,
}
struct Directory {
    path: Option<PathBuf>,
    files: BTreeMap<String, Item>,
}
pub struct WorkspaceEnvelope {
    config: String,
    grants: Vec<(String, RootKind)>,
    directories: BTreeMap<String, Directory>,
    digest: String,
}

fn references(config: &str) -> io::Result<Vec<(String, RootKind)>> {
    let doc = crate::config::fields(config.as_bytes()).ok_or_else(|| {
        // Ask the E.5 decoder to diagnose malformed input (including duplicate
        // keys) with no grants. No malformed document can request a snapshot.
        let cfg = laylark_eval::Config::default();
        let err = laylark_eval::deliver_config(&MemHost::new(), config.as_bytes(), &|_| None)
            .and_then(|d| d.outcome)
            .err();
        err.map_or_else(|| bad("invalid E.5 config"), |e| crate::snapshot::evaluation(e, &cfg))
    })?;
    let m = object(&doc)?;
    let mut refs = Vec::new();
    for row in object(get(m, "roots")?)?.values() {
        refs.push((field(object(row)?, "path")?.to_owned(), RootKind::Mounted));
    }
    let mut search = |v: &Json, net: bool| -> io::Result<()> {
        let Json::Array(a) = v else { return Err(bad("invalid search list")) };
        if a.len() > 64 || (net && a.is_empty()) {
            return Err(bad("invalid directory search count"));
        }
        for v in a {
            refs.push((
                string(v)?.to_owned(),
                if net { RootKind::NetlistSearch } else { RootKind::GdsSearch },
            ));
        }
        Ok(())
    };
    if let Some(v) = m.get("gds_search_paths") {
        search(v, false)?;
    }
    if let Some(v) = m.get("netlist_map") {
        for row in object(v)?.values() {
            if let Some(v) = object(row)?.get("roots").filter(|v| **v != Json::Null) {
                search(v, true)?;
            }
        }
    }
    Ok(refs)
}

fn validate_path(
    key: &str,
    rel: &str,
    seen: &mut BTreeMap<String, (String, bool)>,
) -> io::Result<()> {
    if key.len() + 1 + rel.len() > 1024
        || rel.split('/').count() >= 64
        || rel.contains(['\\', ':'])
        || rel.bytes().any(|b| b < 32 || b == 127)
    {
        return Err(bad("invalid virtual path"));
    }
    let mut path = String::new();
    for part in rel.split('/') {
        if matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git") {
            return Err(bad("invalid virtual path segment"));
        }
        if !path.is_empty() {
            path.push('/')
        }
        path.push_str(part);
        let leaf = path == rel;
        if let Some((prior, file)) = seen.insert(path.to_lowercase(), (path.clone(), leaf))
            && (prior != path || file || leaf)
        {
            return Err(bad("file or directory name conflict"));
        }
    }
    Ok(())
}
fn item(m: &Map, local: bool) -> io::Result<Item> {
    if m.contains_key("blob") {
        return Err(bad("blob attachments are not supported in native JSON envelopes"));
    }
    exact(m, if local { 2 } else { 3 })?;
    let sha = field(m, "sha256")?;
    if sha.len() != 64 || !sha.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
        return Err(bad("invalid sha256"));
    }
    let Json::Number(n) = get(m, "size")? else { return Err(bad("expected size integer")) };
    let size = n
        .parse::<u64>()
        .ok()
        .filter(|n| *n <= 9_007_199_254_740_991)
        .ok_or_else(|| bad("invalid size"))?;
    let source = if local {
        Source::Local
    } else if let Some(v) = m.get("src") {
        let url = string(v)?;
        Source::Remote { origin: fetch::origin(url)?.into(), url: url.into() }
    } else {
        Source::Text(field(m, "text")?.into())
    };
    Ok(Item { size, sha256: sha.into(), source })
}
impl WorkspaceEnvelope {
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        let doc = document(bytes)?;
        let m = object(&doc)?;
        exact(m, 4)?;
        if field(m, "schema")? != SCHEMA || field(m, "schema_version")? != "0.1" {
            return Err(bad("unsupported workspace envelope schema or version"));
        }
        let config = field(m, "eval_config")?;
        if config.len() > 65536 {
            return Err(bad("eval_config exceeds 65536 bytes"));
        }
        let grants = references(config)?;
        let mut refs: BTreeSet<_> = grants.iter().map(|(s, _)| s.as_str()).collect();
        let mut directories = BTreeMap::new();
        let mut keys = BTreeSet::new();
        let mut total = 0u64;
        for (key, v) in object(get(m, "directories")?)? {
            if key.is_empty()
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                || !keys.insert(key.to_ascii_lowercase())
                || !refs.remove(key.as_str())
            {
                return Err(bad("invalid, conflicting or unused directory key"));
            }
            let row = object(v)?;
            let (path, items) = if let Some(f) = row.get("files") {
                exact(row, 1)?;
                (None, object(f)?)
            } else {
                exact(row, 2)?;
                let path = field(row, "path")?;
                if path.is_empty() || path.contains('\0') {
                    return Err(bad("invalid local directory"));
                }
                (Some(PathBuf::from(path)), object(get(row, "allow")?)?)
            };
            if items.is_empty() {
                return Err(bad("empty directory"));
            }
            let mut files = BTreeMap::new();
            let mut seen = BTreeMap::new();
            for (rel, v) in items {
                validate_path(key, rel, &mut seen)?;
                let f = item(object(v)?, path.is_some())?;
                total = total.checked_add(f.size).ok_or_else(|| bad("workspace size overflow"))?;
                files.insert(rel.clone(), f);
            }
            directories.insert(key.clone(), Directory { path, files });
        }
        if directories.is_empty() || !refs.is_empty() {
            return Err(bad("missing virtual directory"));
        }
        Ok(Self { config: config.into(), grants, directories, digest: sha256::digest(bytes) })
    }
    pub fn eval_config(&self) -> &str {
        &self.config
    }
}

pub struct Workspace {
    pub(crate) host: MemHost,
    pub(crate) paths: BTreeMap<String, VPath>,
    pub(crate) config: String,
}
fn verify(key: &str, name: &str, f: &Item, data: &[u8]) -> io::Result<()> {
    if data.len() as u64 != f.size {
        return Err(bad(&format!("size mismatch for {key}/{name}")));
    }
    if sha256::digest(data) != f.sha256 {
        return Err(bad(&format!("sha256 mismatch for {key}/{name}")));
    }
    Ok(())
}
fn check_cancel(cancel: Option<&AtomicBool>) -> io::Result<()> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"));
    }
    Ok(())
}
pub fn materialize(
    env: &WorkspaceEnvelope,
    opts: &EnvelopeOptions,
    fetcher: &dyn RemoteFetcher,
) -> io::Result<Workspace> {
    freeze_cancellable(env, opts, fetcher, None, None)
}
pub fn materialize_cancellable(
    env: &WorkspaceEnvelope,
    opts: &EnvelopeOptions,
    fetcher: &dyn RemoteFetcher,
    cancel: Option<&AtomicBool>,
) -> io::Result<Workspace> {
    freeze_cancellable(env, opts, fetcher, None, cancel)
}
pub(crate) fn freeze_cancellable(
    env: &WorkspaceEnvelope,
    opts: &EnvelopeOptions,
    fetcher: &dyn RemoteFetcher,
    assets: Option<&Path>,
    cancel: Option<&AtomicBool>,
) -> io::Result<Workspace> {
    check_cancel(cancel)?;
    let mut remote = 0;
    for dir in env.directories.values() {
        for f in dir.files.values() {
            if let Source::Remote { origin, .. } = &f.source {
                if !opts.allow_remote
                    || (!opts.allowed_origins.is_empty() && !opts.allowed_origins.contains(origin))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "offline or unapproved origin: src requires --allow-remote and a permitted origin",
                    ));
                }
                remote += f.size;
                if remote > opts.max_remote_bytes {
                    return Err(bad("remote byte limit exceeded"));
                }
            }
        }
    }
    let mut host = MemHost::new();
    let mut paths = BTreeMap::new();
    // Match native W15 grant order so source locations, LLRC and packet
    // hashes remain stable when the transport renames directories.
    for (key, kind) in &env.grants {
        let id = paths.len();
        paths
            .entry(key.clone())
            .or_insert_with(|| VPath::root_dir(host.add_root(*kind, format!("grant_{id}"))));
    }
    let mut native = Vec::<PathBuf>::new();
    for (key, dir) in &env.directories {
        check_cancel(cancel)?;
        let root = &paths[key];
        let Some(local) = &dir.path else { continue };
        let base = crate::files::root(local)?;
        let overlaps = |a: &Path| a.starts_with(&base) || base.starts_with(a);
        if assets.is_some_and(overlaps) || native.iter().any(|p| overlaps(p)) {
            return Err(bad("overlapping directory grants"));
        }
        let mut fs = laylark_host_fs::FsHost::new();
        let disk = VPath::root_dir(
            fs.add_root(RootKind::Mounted, &base).map_err(|_| bad("invalid local root"))?,
        );
        for (rel, f) in &dir.files {
            check_cancel(cancel)?;
            let mut p = base.clone();
            for part in rel.split('/') {
                p.push(part);
                crate::files::inspect(&p)?;
            }
            let file = disk.join(rel).map_err(|_| bad("invalid allow path"))?;
            if !matches!(fs.stat(&file),Ok(Some(laylark_host::Entry::File{len})) if len==f.size && len<=256<<20)
            {
                return Err(bad("local file missing, too large or size mismatch"));
            }
            let data = fs
                .read_range(&file, 0, f.size + 1)
                .map_err(|_| bad("local snapshot read failed"))?
                .ok_or_else(|| bad("missing local file"))?;
            check_cancel(cancel)?;
            verify(key, rel, f, &data)?;
            host.insert_blob(&root.join(rel).map_err(|_| bad("invalid virtual path"))?, data)
                .map_err(|_| bad("virtual file conflict"))?;
        }
        native.push(base);
    }
    for download in [false, true] {
        for (key, dir) in &env.directories {
            for (rel, f) in &dir.files {
                check_cancel(cancel)?;
                let data = match &f.source {
                    Source::Text(s) if !download => s.as_bytes().to_vec(),
                    Source::Remote { url, .. } if download => {
                        fetcher.fetch_cancellable(url, f.size, cancel)?
                    }
                    _ => continue,
                };
                check_cancel(cancel)?;
                verify(key, rel, f, &data)?;
                host.insert_blob(
                    &paths[key].join(rel).map_err(|_| bad("invalid virtual path"))?,
                    data.into(),
                )
                .map_err(|_| bad("virtual file conflict"))?;
            }
        }
    }
    check_cancel(cancel)?;
    Ok(Workspace { host, paths, config: env.config.clone() })
}

/// Read a bounded native JSON document through the workspace file checks.
pub fn read(file: &Path) -> io::Result<Vec<u8>> {
    use io::Read;
    crate::files::root(
        file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")),
    )?;
    let meta = crate::files::inspect(file)?;
    if !meta.is_file() || meta.len() > MAX_DOCUMENT_BYTES {
        return Err(bad("expected a bounded workspace envelope file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)?.take(MAX_DOCUMENT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(bad("workspace envelope changed"));
    }
    Ok(bytes)
}
impl Workspace {
    pub fn host(&self) -> &dyn Host {
        &self.host
    }
    pub fn resolve(&self, key: &str) -> Option<VPath> {
        self.paths.get(key).cloned()
    }
    pub fn generate(&self) -> io::Result<laylark_eval::Generated> {
        laylark_eval::deliver_config(&self.host, self.config.as_bytes(), &|s| self.resolve(s))
            .and_then(|d| d.outcome)
            .map_err(|e| crate::snapshot::evaluation(e, &Default::default()))
    }
    pub(crate) fn generate_gds_hash(
        &self,
        spill: &laylark_eval::SpillConfig,
    ) -> io::Result<laylark_record::Hash> {
        let mut hasher = crate::snapshot::HashWriter::new();
        let delivery = laylark_eval::deliver_config_spilled_to(
            &self.host,
            self.config.as_bytes(),
            &|s| self.resolve(s),
            spill.clone(),
            Some(&mut hasher),
        )
        .map_err(|e| crate::snapshot::evaluation(e, &Default::default()))?;
        let _ = delivery.outcome.map_err(|e| crate::snapshot::evaluation(e, &Default::default()))?;
        Ok(hasher.finish())
    }
}
impl WorkspaceEnvelope {
    pub fn materialize(&self, options: &EnvelopeOptions) -> io::Result<Workspace> {
        materialize(self, options, &ApprovedHttpsFetcher::approved(self, options))
    }
}
pub fn is_public_origin(value: &str) -> bool {
    fetch::origin(value).is_ok_and(|s| s == value)
}
