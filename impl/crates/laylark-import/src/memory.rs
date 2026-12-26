//! Immutable caller inputs and job-local virtual paths.
use super::*;
use laylark_eval::{Config, EvalError, GdsName, LoadOverride, MountedRoot};
use laylark_host::{Blob, MemHost, RootId, RootKind, VPath};

pub type Files = BTreeMap<String, Blob>;

/// A separate immutable module tree. Slots are local to this root.
#[derive(Debug, Default)]
pub struct RootSnapshot {
    pub files: Files,
    pub mounts: BTreeMap<String, String>,
    /// Optional display name. Absolute host paths are omitted from the job.
    pub label: Option<String>,
    pub gds_names: Vec<GdsName>,
}

/// The generated entry lives in `workspace`. Other roots are addressable
/// through explicit slots or one-hop symbol overrides only.
#[derive(Debug)]
pub struct Environment {
    /// Caller-supplied files in the workspace.
    pub files: Files,
    /// Workspace slots, keyed by the name following `@`.
    pub mounts: BTreeMap<String, String>,
    /// Additional snapshots by logical root ID. `workspace` is reserved.
    pub roots: BTreeMap<String, RootSnapshot>,
    pub load_overrides: Vec<LoadOverride>,
    pub evaluation: laylark_eval::Limits,
    pub geometry: laylark_geom::GeomLimits,
    pub max_model_bytes: u64,
    pub max_staged_bytes: u64,
    /// Maximum number of eligible interface layer members.
    pub max_candidates: u64,
    /// Discovery uses one binding probe. Zero disables it.
    pub max_probe_runs: u64,
}
impl Default for Environment {
    fn default() -> Self {
        Self {
            files: Files::new(),
            mounts: BTreeMap::new(),
            roots: BTreeMap::new(),
            load_overrides: Vec::new(),
            evaluation: Default::default(),
            geometry: Default::default(),
            max_model_bytes: 256 << 20,
            max_staged_bytes: 256 << 20,
            max_candidates: 256,
            max_probe_runs: 256,
        }
    }
}
pub(super) struct Job {
    pub host: MemHost,
    pub config: Config,
    pub(super) workspace: RootId,
    paths: BTreeMap<RootId, BTreeSet<String>>,
    remaining: u64,
}
impl Job {
    pub(super) fn new(env: &Environment) -> Result<Self> {
        let mut host = MemHost::new();
        let workspace = host.add_root(RootKind::Workspace, "workspace");
        let mut config =
            Config::new(VPath::new(workspace, "main.lyk").map_err(|_| Error::Snapshot)?);
        config.limits = env.evaluation;
        config.roots.get_mut(&config.entry_root).ok_or(Error::Snapshot)?.mounts =
            env.mounts.clone();
        config.load_overrides.clone_from(&env.load_overrides);
        let mut job = Self {
            host,
            config,
            workspace,
            remaining: env.max_staged_bytes,
            paths: BTreeMap::new(),
        };
        for (name, blob) in &env.files {
            job.insert(name, blob.clone())?;
        }
        for (id, snapshot) in &env.roots {
            if id == &job.config.entry_root {
                return Err(Error::Snapshot);
            }
            let root = job.host.add_root(RootKind::Mounted, id);
            let mut mounted = MountedRoot::new(VPath::root_dir(root));
            mounted.mounts.clone_from(&snapshot.mounts);
            mounted.label = snapshot.label.as_ref().filter(|s| !host_absolute(s)).cloned();
            mounted.gds_names.clone_from(&snapshot.gds_names);
            job.config.roots.insert(id.clone(), mounted);
            for (name, blob) in &snapshot.files {
                job.insert_at(root, name, blob.clone())?;
            }
        }
        Ok(job)
    }
    pub(super) fn insert(&mut self, name: &str, blob: Blob) -> Result {
        self.insert_at(self.workspace, name, blob)
    }
    fn insert_at(&mut self, root: RootId, name: &str, blob: Blob) -> Result {
        let path = VPath::new(root, name).map_err(|_| Error::Snapshot)?;
        let paths = self.paths.entry(root).or_default();
        let name = name.to_ascii_lowercase();
        let mut prefix = name.clone();
        prefix.push('/');
        if path.is_root()
            || path.touches_git()
            || name.match_indices('/').any(|(i, _)| paths.contains(&name[..i]))
            || paths.range(prefix.clone()..).next().is_some_and(|x| x.starts_with(&prefix))
            || !paths.insert(name)
        {
            return Err(Error::Snapshot);
        }
        self.remaining = self.remaining.checked_sub(blob.len() as u64).ok_or(Error::Limit)?;
        self.host.insert_blob(&path, blob).map_err(|_| Error::Snapshot)
    }
}

// Snapshot metadata may come from a different OS, including on WASM.
pub(super) fn host_absolute(value: &str) -> bool {
    let value = value.trim_start();
    value.starts_with(['/', '\\'])
        || matches!(value.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

pub(super) fn md5(bytes: &[u8]) -> Result<String> {
    let mut state = Md5State::new()?;
    state.update(bytes)?;
    let mut out = String::new();
    out.try_reserve(32).map_err(|_| Error::Limit)?;
    state.finish()?.write_hex(&mut out)?;
    Ok(out)
}
pub(super) fn quoted(s: &str) -> String {
    let mut text = String::new();
    laylark_diag::render::string(&mut text, s);
    text
}

pub(super) fn eval_message(e: &EvalError) -> String {
    match e {
        EvalError::Diagnostic(d) => format!("{}: {}", d.code.as_str(), d.message),
        EvalError::Host(e) => e.to_string(),
        EvalError::Internal(s) | EvalError::NotImplemented(s) => (*s).to_owned(),
        _ => "evaluation failed".into(),
    }
}
