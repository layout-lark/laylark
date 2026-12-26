//! Bind one complete assembly, then replay only from the frozen I-01 host.
use crate::{
    check::Policy,
    config::{EntrySource, Setup},
};
use laylark_eval::{Config, GenerateOptions, Recording};
use laylark_host::{Blob, Entry, Host, HostError, HostErrorKind, VPath};
use laylark_host_fs::FsHost;
use laylark_record::Hash;
use laylark_view::session::SourceFile;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const CAP: u64 = 256 << 20;
mod capture;
mod modules;
pub(crate) use capture::Capture;
use capture::Frozen;

#[derive(Debug)]
pub struct EvaluationFailure(pub laylark_eval::EvalError, pub(crate) Option<String>);
impl std::fmt::Display for EvaluationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            laylark_eval::EvalError::Diagnostic(d) => write!(f, "evaluation failed ({})", d.code),
            _ => f.write_str("evaluation failed"),
        }
    }
}
impl std::error::Error for EvaluationFailure {}
pub(crate) fn evaluation(e: laylark_eval::EvalError, cfg: &Config) -> io::Error {
    let diagnostic = e.diagnostic_json(cfg);
    io::Error::other(EvaluationFailure(e, diagnostic))
}
fn invalid(p: &VPath) -> HostError {
    HostError::new(HostErrorKind::Io, p, "viewer input limit or changed file")
}
fn disk(fs: &FsHost, p: &VPath, cap: u64) -> Result<Blob, HostError> {
    let Some(Entry::File { len }) = fs.stat(p)? else { return Err(invalid(p)) };
    if len > cap {
        return Err(invalid(p));
    }
    let data = fs.read_range(p, 0, len.saturating_add(1))?.ok_or_else(|| invalid(p))?;
    if data.len() as u64 != len {
        return Err(invalid(p));
    }
    Ok(data)
}
pub(crate) struct Snapshot {
    host: Frozen,
    memory: Option<laylark_host::MemHost>,
    pub(crate) cfg: Config,
    pub(crate) policy: Policy,
    pub(crate) entry_path: Option<VPath>,
    sources: Vec<VPath>,
    source_names: BTreeSet<PathBuf>,
    config_digest: Option<Hash>,
    pub(crate) opts: GenerateOptions,
    pub(crate) spill: laylark_eval::SpillConfig,
    pub(crate) recording: std::sync::Arc<Recording>,
    pub(crate) digest: Hash,
    pub(crate) saved: Hash,
    // Keep the caller's .lyk spelling across reloads even on case-folding volumes.
    pub(crate) logical_entry: Option<EntrySource>,
    entry: Option<PathBuf>,
    roots: Vec<PathBuf>,
    fs: FsHost,
    watched: BTreeMap<VPath, Hash>,
}
fn io_error(_: HostError) -> io::Error {
    io::Error::other("cannot read viewer input")
}

fn native(roots: &[PathBuf], path: &VPath) -> PathBuf {
    path.segments().fold(roots[path.root().0 as usize].clone(), |dir, s| dir.join(s))
}

fn source_path(cfg: &Config, row: SourceFile<'_>) -> laylark_view::Result<VPath> {
    use laylark_view::Error;
    let root = cfg.roots.get(row.root).ok_or(Error::Protocol("unknown source root"))?;
    root.host_root.join(row.file).map_err(|_| Error::Protocol("invalid source file"))
}

pub(crate) struct HashWriter(blake3::Hasher);

impl HashWriter {
    pub(crate) fn new() -> Self {
        Self(blake3::Hasher::new())
    }
    pub(crate) fn finish(self) -> Hash {
        Hash(*self.0.finalize().as_bytes())
    }
}

impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Snapshot {
    pub(crate) fn gds_bytes(&self) -> std::result::Result<std::borrow::Cow<'_, [u8]>, u16> {
        let g = &self.recording.generated;
        if !g.gds.is_empty() || g.gds_length == 0 {
            return Ok(std::borrow::Cow::Borrowed(&g.gds));
        }
        let mut out = Vec::new();
        let cap = usize::try_from(g.gds_length).map_err(|_| 503u16)?;
        out.try_reserve_exact(cap).map_err(|_| 503u16)?;
        let regenerated = laylark_eval::generate_spilled_to(
            self.host(),
            &self.cfg,
            &self.opts,
            self.spill.clone(),
            &mut out,
        )
        .map_err(|_| 503u16)?;
        if regenerated.gds_md5 != g.gds_md5
            || regenerated.gds_length != g.gds_length
            || out.len() as u64 != g.gds_length
        {
            return Err(409);
        }
        Ok(std::borrow::Cow::Owned(out))
    }
    pub(crate) fn workspace_root(&self) -> Option<PathBuf> {
        let root = &self.cfg.roots.get(&self.cfg.entry_root)?.host_root;
        (!self.readonly()).then(|| native(&self.roots, root))
    }
    pub(crate) fn resource(&self, path: &VPath) -> io::Result<Vec<u8>> {
        let host: &dyn Host = if let Some(memory) = &self.memory { memory } else { &self.fs };
        let real = host.canonical(path).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
        let root = self
            .cfg
            .roots
            .values()
            .find(|r| path.starts_with(&r.host_root))
            .ok_or(io::ErrorKind::PermissionDenied)?;
        if !real.starts_with(&root.host_root) || real.touches_git() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(host.read(&real).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?.to_vec())
    }
    pub(crate) fn readonly(&self) -> bool {
        self.memory.is_some()
    }
    pub(crate) fn host(&self) -> &dyn Host {
        if let Some(h) = &self.memory { h } else { &self.host }
    }
    fn source_paths(recording: &Recording, cfg: &Config) -> io::Result<Vec<VPath>> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let mut sources = Vec::new();
        let inputs = recording
            .evidence
            .fields()
            .get("source_inputs")
            .and_then(|v| v.get("sources"))
            .and_then(|v| v.as_array())
            .ok_or_else(bad)?;
        for row in inputs {
            let field = |k| row.get(k).and_then(|v| v.as_str()).ok_or_else(bad);
            let logical = SourceFile::new(field("root")?, field("file")?).map_err(|_| bad())?;
            sources.push(source_path(cfg, logical).map_err(|_| bad())?);
        }
        Ok(sources)
    }
    pub(crate) fn workspace_cancellable(
        w: crate::envelope::Workspace,
        spill: laylark_eval::SpillConfig,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> io::Result<Self> {
        let cancelled = || {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"))
            } else {
                Ok(())
            }
        };
        cancelled()?;
        let expected = w.generate_gds_hash(&spill)?;
        cancelled()?;
        let Setup { cfg, opts, policy, .. } = Setup::workspace(&w)?;
        cancelled()?;
        let mut gds_hasher = HashWriter::new();
        let recording =
            laylark_eval::record_spilled_to(&w.host, &cfg, &opts, spill.clone(), &mut gds_hasher)
                .map_err(|e| evaluation(e, &cfg))?;
        cancelled()?;
        if expected != gds_hasher.finish() {
            return Err(io::Error::other("recording differs from E.5 delivery"));
        }
        let entry_path = cfg.entry_path();
        let digest = if let Some(p) = &entry_path {
            Hash::of(&w.host.read(p).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?)
        } else {
            Hash::of(w.config.as_bytes())
        };
        let sources = Self::source_paths(&recording, &cfg)?;
        Ok(Self {
            host: Frozen::default(),
            memory: Some(w.host),
            cfg,
            opts,
            spill,
            policy,
            recording: recording.into(),
            entry_path,
            digest,
            saved: digest,
            sources,
            source_names: Default::default(),
            config_digest: None,
            logical_entry: None,
            entry: None,
            roots: Vec::new(),
            fs: FsHost::new(),
            watched: Default::default(),
        })
    }

    pub(crate) fn open(
        mut logical_entry: EntrySource,
        options: &mut crate::DesignOptions,
        assets: Option<&Path>,
    ) -> io::Result<Self> {
        let mut setup = Setup::new(&mut logical_entry, options, assets)?;
        let spill = options.spill.clone().unwrap_or_else(laylark_eval::SpillConfig::from_env);
        options.spill = Some(spill.clone());
        let fs = std::mem::take(&mut setup.fs);
        let roots = std::mem::take(&mut setup.roots);
        let planned = setup.document.as_ref().map_or(&[][..], |doc| doc.roots.as_slice());
        let capture = Capture::new(fs, roots, planned);
        let expected = setup
            .document
            .as_ref()
            .map(|doc| doc.validate(&capture, assets, &setup.cfg, &spill))
            .transpose()?;
        setup.decode()?;
        let Setup { cfg, opts, policy, document, .. } = setup;
        let mut gds_hasher = HashWriter::new();
        let recording =
            laylark_eval::record_spilled_to(&capture, &cfg, &opts, spill.clone(), &mut gds_hasher)
                .map_err(|e| evaluation(e, &cfg))?;
        if expected.is_some_and(|digest| digest != gds_hasher.finish()) {
            return Err(io::Error::other("recording differs from E.5 delivery"));
        }
        let entry_path = cfg.entry_path();
        let (entry, digest) = if let Some(p) = &entry_path {
            let real = capture.canonical(p).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
            let bytes = capture.read(p).map_err(io_error)?.ok_or(io::ErrorKind::NotFound)?;
            (Some(real), Hash::of(&bytes))
        } else {
            // Route 1 has no editable entry. Bind its status to the config.
            (None, document.as_ref().ok_or(io::ErrorKind::InvalidData)?.digest)
        };
        let sources = Self::source_paths(&recording, &cfg)?;
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let (host, fs, roots) = capture.finish()?;
        let entry = entry.map(|path| native(&roots, &path));
        // Keep both spellings from the successful revision. After a deletion
        // neither canonicalization nor a file-ID query can recover the leaf.
        let mut source_names = BTreeSet::new();
        for p in &sources {
            let real = host.canonical(p).map_err(io_error)?.ok_or_else(bad)?;
            source_names.insert(native(&roots, p));
            source_names.insert(native(&roots, &real));
        }
        let watched = host.files.iter().map(|(p, b)| (p.clone(), Hash::of(b))).collect();
        Ok(Self {
            host,
            cfg,
            opts,
            spill,
            policy,
            recording: recording.into(),
            digest,
            entry_path,
            sources,
            source_names,
            config_digest: document.map(|d| d.digest),
            logical_entry: Some(logical_entry),
            memory: None,
            roots,
            entry,
            fs,
            saved: digest,
            watched,
        })
    }

    pub(crate) fn affects(&self, rows: &[SourceFile<'_>]) -> laylark_view::Result<bool> {
        if self.readonly() {
            return Ok(false);
        }
        // Resolve every root before matching. A late invalid row rejects
        // the entire batch even if an earlier row was a hit.
        let denied = |_| laylark_view::Error::Protocol("invalid source lookup");
        let mut hit = false;
        let mut live = BTreeSet::new();
        for row in rows {
            let p = source_path(&self.cfg, *row)?;
            let real = self.fs.canonical(&p).map_err(denied)?;
            hit |= self.source_names.contains(&native(&self.roots, &p));
            if let Some(real) = real {
                hit |= self.source_names.contains(&native(&self.roots, &real));
                live.insert(p);
            } else if let Some(dir) = p.parent()
                && let Some(parent) = self.fs.canonical(&dir).map_err(denied)?
                && let Some(leaf) = p.file_name()
            {
                // A live junction can still identify a removed child.
                hit |= self.source_names.contains(&native(&self.roots, &parent).join(leaf));
            }
        }
        if hit {
            return Ok(true);
        }
        for p in live {
            for watched in &self.sources {
                if self.fs.same_file(&p, watched).map_err(denied)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn config_changed(&self) -> bool {
        matches!((&self.logical_entry,self.config_digest), (Some(EntrySource::Config(file)),Some(digest))
            if crate::config::changed(file,digest))
    }

    pub(crate) fn changed(&self) -> bool {
        self.config_changed()
            || self.roots.iter().any(|p| crate::files::root(p).is_err())
            || self.host.relisted(&self.fs, &self.roots)
            || self
                .watched
                .iter()
                .any(|(p, h)| disk(&self.fs, p, CAP).ok().is_none_or(|b| Hash::of(&b) != *h))
    }
    fn editable_entry(&self) -> bool {
        let (Some(entry), Some(p)) = (&self.entry, &self.entry_path) else { return false };
        self.opts.single_cell.is_none()
            && fs::symlink_metadata(entry).is_ok_and(|m| m.is_file() && !m.permissions().readonly())
            && !self
                .roots
                .iter()
                .enumerate()
                .any(|(i, root)| i != p.root().0 as usize && entry.starts_with(root))
    }

    fn verify(&self, expected: Hash) -> io::Result<()> {
        let entry = self.entry.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        let parent = entry.parent().ok_or(io::ErrorKind::InvalidInput)?;
        crate::files::root(parent)?;
        let p = self.entry_path.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        if !self.editable_entry()
            || self.config_changed()
            || self.fs.canonical(p).map_err(io_error)?
                != self.host.canonical(p).map_err(io_error)?
            || !matches!(self.fs.stat(p), Ok(Some(Entry::File { .. })))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if expected != self.saved
            || Hash::of(&disk(&self.fs, p, CAP).map_err(io_error)?) != expected
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }
    pub(crate) fn save(&mut self, expected: Hash, bytes: &[u8]) -> io::Result<()> {
        self.verify(expected)?;
        let entry = self.entry.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        let temp = entry.with_file_name(format!(".laylark-save-{}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.create_new(true).write(true).open(&temp)?;
        let result = (|| {
            f.write_all(bytes)?;
            f.flush()?;
            let perms = fs::symlink_metadata(entry)?.permissions();
            if perms.readonly() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            f.set_permissions(perms)?;
            drop(f);
            self.verify(expected)?;
            fs::rename(&temp, entry)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        self.saved = Hash::of(bytes);
        Ok(())
    }
}
