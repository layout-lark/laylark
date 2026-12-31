//! The only filesystem visible to the evaluator is this immutable MemHost.
use super::*;
use laylark_host::Host;
use laylark_record::Hash;
use laylark_view::session::SourceFile;
use std::collections::{BTreeMap, BTreeSet};

mod config;
mod load;
pub(super) use load::LoadHost;
mod single;

pub(crate) struct Source<'a> {
    pub(super) host: MemHost,
    pub(super) config: Config,
    pub(super) options: GenerateOptions,
    pub(super) session_limit: u64,
    pub(super) level: laylark_check::CheckLevel,
    pub(super) vertices: u64,
    pub(super) occurrences: u64,
    pub(super) tops: Vec<String>,
    policy: BTreeMap<String, Hash>,
    _input: Lease<'a>,
}

fn file(base: &VPath, name: &str) -> Result<VPath> {
    if name.is_empty() || name.len() > 1024 || name.split('/').count() > 64 {
        return Err(Failure::Invalid);
    }
    base.join(name).ok().filter(|p| !p.touches_git()).ok_or(Failure::Invalid)
}

fn digest(j: &Json) -> Result<Hash> {
    Ok(Hash::of(j.encode().map_err(|_| Failure::Invalid)?.as_bytes()))
}

impl<'a> Source<'a> {
    pub(super) fn new(j: &Json, data: Input, b: &'a Budget<'a>, share: u64) -> Job<Self> {
        if data.len > 8 * MIB {
            return Err(Failure::Buffer.into());
        }
        let Json::Object(fields) = j else { return Err(Failure::Invalid.into()) };
        let Json::Array(files) = field(j, "files")? else { return Err(Failure::Invalid.into()) };
        if files.is_empty() || files.len() > 512 {
            return Err(Failure::Invalid.into());
        }
        let mut host = MemHost::new();
        let base = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let lease = b
            .reserve(Class::Pinned, u64::from(data.len) + files.len() as u64 * 2048)
            .map_err(Failure::from)?;
        // Reject aliases and file/directory conflicts before inserting a file.
        data.read(|bytes| {
            let mut start = 0usize;
            let mut seen = Vec::<VPath>::new();
            seen.try_reserve_exact(files.len()).map_err(|_| Failure::Reduce)?;
            for f in files {
                if !matches!(f, Json::Object(row) if row.len() == 2) {
                    return Err(Failure::Invalid);
                }
                let p = file(&base, text(field(f, "path")?)?)?;
                if seen.iter().any(|q| p.starts_with(q) || q.starts_with(&p)) {
                    return Err(Failure::Invalid);
                }
                let n: u32 = small(field(f, "length")?)?;
                let end = start
                    .checked_add(usize::try_from(n).map_err(|_| Failure::Invalid)?)
                    .ok_or(Failure::Invalid)?;
                let content = bytes.get(start..end).ok_or(Failure::Invalid)?;
                host.insert_file(&p, content).map_err(|_| Failure::Invalid)?;
                seen.push(p);
                start = end;
            }
            if start != bytes.len() {
                return Err(Failure::Invalid);
            }
            Ok(())
        })?;

        let mut policy = BTreeMap::new();
        for (key, value) in fields {
            if !matches!(key.as_str(), "op" | "revision" | "files") {
                policy.insert(key.clone(), digest(value)?);
            }
        }
        let mut source = Self {
            host,
            config: Config::default(),
            options: GenerateOptions::default(),
            session_limit: b.usage().limit,
            level: laylark_check::CheckLevel::Auto,
            vertices: u64::MAX,
            occurrences: u64::MAX,
            tops: Vec::new(),
            policy,
            _input: lease,
        };
        source.config.limits.memory_bytes = share;
        if let Some(v) = fields.get("steps") {
            let steps = control::unsigned(v).map_err(Failure::from)?;
            source.config.limits.steps = steps.min(source.config.limits.steps);
        }
        if let Some(v) = fields.get("cache") {
            let Json::Bool(value) = v else { return Err(Failure::Invalid.into()) };
            source.options.cache = *value;
        }
        if let Some(v) = fields.get("allow_missing_netlists") {
            let Json::Bool(value) = v else { return Err(Failure::Invalid.into()) };
            source.options.allow_missing_netlists = *value;
        }
        let recording = op(j)? == "record";
        let envelope = |k: &str| {
            matches!(k, "op" | "revision" | "files" | "cache" | "steps" | "allow_missing_netlists")
        };
        if let Some(doc) = fields.get("eval_config") {
            if fields.keys().any(|k| !envelope(k) && k != "eval_config") {
                return Err(Failure::Invalid.into());
            }
            if let Json::String(name) = doc {
                let path = file(&base, name)?;
                let bytes = source.host.read(&path).ok().flatten().ok_or(Failure::Invalid)?;
                if bytes.len() > FRAME as usize {
                    return Err(Failure::Invalid.into());
                }
                let doc = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|s| Json::parse(s).ok())
                    .ok_or_else(|| {
                        duplicate::diagnostic(&bytes)
                            .map(Problem::Diagnostic)
                            .unwrap_or_else(|| config::invalid("", "invalid configuration JSON"))
                    })?;
                config::decode(
                    &mut source,
                    &doc,
                    &path.parent().ok_or(Failure::Invalid)?,
                    true,
                    recording,
                )?;
            } else {
                config::decode(&mut source, doc, &base, true, recording)?;
            }
        } else {
            let mut direct = BTreeMap::new();
            for (k, v) in fields {
                if !envelope(k) {
                    direct.insert(k.clone(), v.clone());
                }
            }
            // ABI 1 also accepted these two names on direct requests.
            for (old, current) in [("entry", "entry_name"), ("gds_paths", "gds_search_paths")] {
                if let Some(v) = direct.remove(old)
                    && direct.insert(current.into(), v).is_some()
                {
                    return Err(Failure::Invalid.into());
                }
            }
            config::decode(&mut source, &Json::Object(direct), &base, false, recording)?;
        }
        Ok(source)
    }

    // A replay may assert the original policy but may never supply replacement inputs.
    pub(super) fn verify(&self, j: &Json) -> Result<()> {
        let Json::Object(fields) = j else { return Err(Failure::Invalid) };
        for (k, v) in fields {
            if matches!(k.as_str(), "op" | "revision")
                || op(j)? == "replay_interval"
                    && matches!(
                        k.as_str(),
                        "cold" | "start" | "end" | "node" | "segment" | "default_provenance"
                    )
            {
                continue;
            }
            if self.policy.get(k) != Some(&digest(v)?) {
                return Err(Failure::Stale);
            }
        }
        Ok(())
    }
}

impl Snapshot<'_> {
    /// Match canonical module notifications against the actual E.3 input inventory.
    /// Mount aliases of one physical file must invalidate the same snapshot.
    pub(crate) fn changed(&self, rows: &[SourceFile<'_>]) -> laylark_view::Result<bool> {
        use laylark_view::Error;
        const MISSING: Error = Error::Unavailable("invalid source inventory");
        let SnapshotBody::Eval { source, record, .. } = &self.body else {
            return Ok(false);
        };
        let path = |src: SourceFile<'_>| {
            let root = source
                .config
                .roots
                .get(src.root)
                .ok_or(Error::Protocol("unknown source root"))?;
            root.host_root.join(src.file).map_err(|_| Error::Protocol("invalid source file"))
        };
        let mut changed = BTreeSet::new();
        for row in rows {
            changed.insert(path(*row)?);
        }
        let sources = record
            .evidence
            .fields()
            .get("source_inputs")
            .and_then(|v| v.get("sources"))
            .and_then(|v| v.as_array())
            .ok_or(MISSING)?;
        for source in sources {
            let get = |k| source.get(k).and_then(|v| v.as_str()).ok_or(MISSING);
            if changed.contains(&path(SourceFile::new(get("root")?, get("file")?)?)?) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
