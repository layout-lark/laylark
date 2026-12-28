use super::*;
use delivery::{arr, int, layer, loc, obj, object, text};
use laylark_evidence::Value as V;
use laylark_gds::reader::{Input, ReadLimits};
use laylark_host::{HostError, HostErrorKind};

// I-08 counts mapped pairs over the mount. E.4 additionally groups them
// by original definition and element kind, even for explicitly dropped layers.
fn layer_details(
    budget: &mut crate::Budget<'_>,
    root: &l::FrozenCell,
    bytes: &[u8],
    limits: ReadLimits,
    opts: &l::MountOptions,
) -> Result<(V, V)> {
    use laylark_gds::{reader::RawReader, record::RecordKind as K};
    let mut used = Vec::new();
    let mut dropped = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = vec![root];
    let bad = || EvalError::Internal("validated external definition");
    while let Some(c) = stack.pop() {
        let src = c.external().ok_or_else(bad)?;
        if !seen.insert(src.original_name.as_ref()) {
            continue;
        }
        let mut reader = RawReader::new(Input::Slice(bytes), src.range, limits);
        let mut entries = BTreeMap::<_, BTreeMap<_, u64>>::new();
        let mut kind = "";
        let mut number = 0;
        while let Some(r) = reader.next_record().map_err(|_| bad())? {
            budget.step()?;
            let word = || {
                Ok::<_, EvalError>(u16::from_be_bytes(r.payload().try_into().map_err(|_| bad())?))
            };
            match r.kind().ok_or_else(bad)? {
                K::Boundary => kind = "BOUNDARY",
                K::Box => kind = "BOX",
                K::Node => kind = "NODE",
                K::Path => kind = "PATH",
                K::Text => kind = "TEXT",
                K::Layer => number = word()?,
                K::DataType | K::TextType | K::BoxType | K::NodeType => {
                    let counts = entries.entry((number, word()?)).or_default();
                    *counts.entry(kind).or_default() += 1;
                }
                _ => {}
            }
        }
        for ((x, y), counts) in entries {
            budget.reserve(512)?;
            let target = opts.layers.get(&(x, y)).ok_or_else(bad)?;
            let mut fields = object([
                ("source_strname", V::logical_bytes(&src.original_name)),
                ("source_ld", arr([int(x), int(y)])),
                ("target_ld", target.as_ref().map_or(V::Null, layer)),
                (
                    "element_counts",
                    V::Object(counts.into_iter().map(|(k, v)| (k.to_owned(), int(v))).collect()),
                ),
            ]);
            if target.is_some() {
                used.try_reserve(1).map_err(|_| limit("memory"))?;
                used.push(V::Object(fields));
            } else {
                fields.insert("reason".into(), text("explicit_none"));
                dropped.try_reserve(1).map_err(|_| limit("memory"))?;
                dropped.push(V::Object(fields));
            }
        }
        for child in c.instances().rev() {
            stack.try_reserve(1).map_err(|_| limit("memory"))?;
            stack.push(child.target())
        }
    }
    Ok((arr(used), arr(dropped)))
}

// Report the physical UNITS field before §10.2.6 identifies the grid
// used by I-08 for coordinate conversion.
fn source_dbu(bytes: &[u8], limits: ReadLimits) -> Result<V> {
    use laylark_gds::{ByteRange, reader::RawReader, record::RecordKind, units::Units};
    let mut reader = RawReader::new(
        Input::Slice(bytes),
        ByteRange { start: 0, end: bytes.len() as u64 },
        limits,
    );
    while let Some(r) = reader.next_record().map_err(|_| config())? {
        if r.kind() == Some(RecordKind::Units) {
            let units = Units::from_bytes(r.payload().try_into().map_err(|_| config())?)
                .map_err(|_| config())?;
            let (_, meters) = units.values().map_err(|_| config())?;
            return Ok(V::from(&(&meters * &Num::from(1_000_000))));
        }
    }
    Err(config())
}
fn config() -> EvalError {
    error(codes::E12_9, "invalid GDS config")
}
fn missing_file() -> EvalError {
    error(codes::E12_1, "missing or forbidden GDS file")
}
fn failure(e: HostError) -> EvalError {
    match e.kind {
        HostErrorKind::Io | HostErrorKind::NoSuchRoot => EvalError::Host(e),
        _ => missing_file(),
    }
}
// §12.2.2 treats a link outside the boundary or into .git as a miss.
fn candidate(result: std::result::Result<Option<VPath>, HostError>) -> Result<Option<VPath>> {
    match result {
        Err(e) if matches!(e.kind, HostErrorKind::Escapes | HostErrorKind::Git) => Ok(None),
        other => other.map_err(failure),
    }
}
impl Engine<'_, '_> {
    fn external_file(&mut self, name: &str) -> Result<(VPath, Arc<[u8]>, V)> {
        if name.is_empty()
            || name.starts_with('/')
            || name.contains('\\')
            || name.contains(':')
            || name.split('/').any(|p| p == ".git")
        {
            return Err(missing_file());
        }
        let dir = self.program.host_dir().ok_or_else(missing_file)?;
        let dirs = std::iter::once((&dir, &self.program.root))
            .chain(self.run.job.options.gds_search_paths.iter().map(|p| (p, p)));
        for (index, (dir, boundary)) in dirs.enumerate() {
            let Ok(file) = dir.resolve(name) else { continue };
            if !file.starts_with(boundary) {
                continue;
            }
            let Some(real) = candidate(self.run.host.canonical(&file))? else { continue };
            let Some(root) = candidate(self.run.host.canonical(boundary))? else { continue };
            if !real.starts_with(&root) {
                continue;
            }
            let found = if index == 0 {
                obj([("kind", text("caller_dir"))])
            } else {
                obj([("kind", text("search_path")), ("index", int(index - 1))])
            };
            if let Some(bytes) = self.run.job.snapshots.get(&real) {
                return Ok((real, bytes.clone(), found));
            }
            let Some(laylark_host::Entry::File { len }) =
                self.run.host.stat(&real).map_err(failure)?
            else {
                continue;
            };
            self.run.budget.reserve(len)?;
            let bytes = self.run.host.read(&real).map_err(failure)?.ok_or_else(missing_file)?;
            self.run.job.snapshots.insert(real.clone(), bytes.clone());
            return Ok((real, bytes, found));
        }
        Err(missing_file())
    }
    pub(super) fn mount(&mut self, a: &[Id], kw: &[Kw<'_>], span: Span) -> Result<Id> {
        let [path, cfg, root, rename, prefix, layers, dbu, md5] = bind(
            ["path", "config?", "root?", "rename?", "prefix?", "layers?", "dbu?", "md5?"],
            1,
            a,
            kw,
        )?;
        let grid = self
            .run
            .job
            .grid
            .clone()
            .ok_or_else(|| error(codes::E3_7, "gds_file during loading"))?;
        let name = self.string(path.ok_or_else(signature)?)?.to_owned();
        let cfg = self
            .opt(cfg)
            .map(|i| self.named(i))
            .transpose()
            .map_err(|_| config())?
            .unwrap_or_default();
        if cfg.iter().any(|(n, _)| {
            !matches!(n.as_str(), "root" | "rename" | "prefix" | "layers" | "dbu" | "md5")
        }) {
            return Err(config());
        }
        let field = |k: &str, v| {
            self.opt(v).or_else(|| self.opt(cfg.iter().find(|x| x.0 == k).map(|x| x.1)))
        };
        let mut opts = l::MountOptions::default();
        let bytes = |i| self.string(i).map(|s| s.as_bytes().to_vec());
        opts.root = field("root", root).map(bytes).transpose()?;
        opts.prefix = field("prefix", prefix).map(bytes).transpose()?.unwrap_or_default();
        opts.declared_dbu = self.optional_number(field("dbu", dbu))?;
        if let Some(i) = field("rename", rename) {
            for &(k, v) in self.dict(i).map_err(|_| config())? {
                opts.rename
                    .insert(bytes(k).map_err(|_| config())?, bytes(v).map_err(|_| config())?);
            }
        }
        if let Some(i) = field("layers", layers) {
            opts.layers = self.mapping(i)?
        }
        let expect = field("md5", md5)
            .map(|i| self.string(i).map(str::to_ascii_lowercase))
            .transpose()
            .map_err(|_| config())?;
        if let Some(s) = &expect {
            laylark_evidence::Md5Digest::from_config_hex(s).map_err(|_| config())?;
        }
        opts.validate()?;
        let (path, bytes, found) = self.external_file(&name)?;
        let md5 = domain::digest(&bytes)?;
        if expect.as_ref().is_some_and(|s| s != &md5) {
            return Err(error(codes::E12_7, format!("GDS MD5 mismatch, read {md5}")));
        }
        // Within one job the canonical input and entry grid are immutable.
        let mut key = vec![];
        for p in [
            path.root().0.to_le_bytes().as_slice(),
            path.rel().as_bytes(),
            md5.as_bytes(),
            opts.root.as_deref().unwrap_or_default(),
            &opts.prefix,
        ] {
            domain::key_part(&mut self.run.budget, &mut key, p)?
        }
        domain::key_part(
            &mut self.run.budget,
            &mut key,
            opts.declared_dbu.as_ref().map(ToString::to_string).unwrap_or_default().as_bytes(),
        )?;
        domain::key_part(
            &mut self.run.budget,
            &mut key,
            &(opts.rename.len() as u64).to_le_bytes(),
        )?;
        for (k, v) in &opts.rename {
            domain::key_part(&mut self.run.budget, &mut key, k)?;
            domain::key_part(&mut self.run.budget, &mut key, v)?
        }
        for ((x, y), v) in &opts.layers {
            domain::key_part(&mut self.run.budget, &mut key, &x.to_le_bytes())?;
            domain::key_part(&mut self.run.budget, &mut key, &y.to_le_bytes())?;
            domain::key_part(
                &mut self.run.budget,
                &mut key,
                v.as_ref().map(ToString::to_string).unwrap_or_default().as_bytes(),
            )?
        }
        let site = self.location(span);
        let argument = delivery::Mount {
            site: obj([("loc", loc(&site)), ("path_argument", text(&name))]),
            path: path.clone(),
            found,
            check: expect.map(|expected| {
                obj([
                    ("expected", text(expected)),
                    ("actual", text(&md5)),
                    ("matched", V::Bool(true)),
                    ("loc", loc(&site)),
                ])
            }),
        };
        if self.run.job.options.cache
            && let Some(cell) = self.run.job.external.get(&key)
        {
            // A reused mount still incurs the cold validation and layer-scan work.
            let total = self
                .run
                .budget
                .usage
                .steps
                .checked_add(cell.work)
                .filter(|&n| n <= self.run.budget.limits.steps)
                .ok_or_else(|| crate::limit("steps"))?;
            self.run.job.geom.work(cell.geometry_work)?;
            self.run.budget.usage.steps = total;
            let (cell, index) = (cell.root.clone(), cell.index);
            let id = self.structure(cell.clone())?;
            if self.run.job.recording {
                self.run.job.trace.imports.insert(self.run.job.next, (cell, site));
            }
            let job = &mut self.run.job;
            job.trace.mount(job.next, index, Arc::new(argument), &mut self.run.budget)?;
            return Ok(id);
        }
        let limit = self.run.budget.limits;
        let limits = ReadLimits {
            max_bytes: limit.memory_bytes,
            max_records: limit.steps,
            max_structures: limit.steps,
            max_reference_depth: limit.depth.into(),
            max_record_bytes: 65534,
        };
        let source = l::ExternalSource { path: path.clone(), input: Input::Slice(&bytes), limits };
        let job = &mut self.run.job;
        let start = self.run.budget.usage.steps;
        let geometry_start = job.geom.usage().work;
        let mounted = opts.mount(&mut job.geom, &grid, source, &job.blobs, |h, b| {
            let charge = if job.pages.is_spilled() { 64 } else { b.len() as u64 };
            self.run.budget.reserve(charge).map_err(|_| laylark_record::RecordError::Capacity)?;
            domain::save_page(&job.pages, h, b)
        })?;
        let root = mounted.root;
        let result = self.structure(root.clone())?;
        let job = &mut self.run.job;
        if job.recording {
            job.trace.imports.insert(job.next, (root.clone(), site));
        }
        let source_root = root.external().ok_or_else(invalid)?.original_name.clone();
        let rename = arr(opts
            .rename
            .iter()
            .map(|(k, v)| obj([("from", V::logical_bytes(k)), ("to", V::logical_bytes(v))])));
        let layers = arr(opts.layers.iter().map(|(&(x, y), l)| {
            obj([
                ("source_ld", arr([int(x), int(y)])),
                ("target_ld", l.as_ref().map_or(V::Null, layer)),
            ])
        }));
        let (used, dropped) = layer_details(&mut self.run.budget, &root, &bytes, limits, &opts)?;
        // §17.2.4 groups by the resolved root. The mount cache separately
        // includes the caller's DBU validation and requested root.
        let group = format!("{path:?}|{source_root:?}|{:?}|{rename:?}|{layers:?}", opts.prefix);
        let context = obj([
            ("path", text(path.rel())),
            ("root", V::logical_bytes(&source_root)),
            ("rename", rename),
            ("prefix", V::logical_bytes(&opts.prefix)),
            ("layers", layers),
            ("call_sites", arr([])),
            ("reuse_count", int(0)),
            ("used_entries", used),
            ("dropped_entries", dropped),
        ]);
        if let std::collections::btree_map::Entry::Vacant(entry) =
            job.trace.gds_files.entry(path.clone())
        {
            entry.insert(obj([
                ("path", text(path.rel())),
                ("md5", text(md5)),
                ("src_dbu", source_dbu(&bytes, limits)?),
                ("found_in", arr([])),
                ("md5_checks", arr([])),
            ]));
        }
        let index = if let Some(i) = job.trace.context_keys.get(&group) {
            *i
        } else {
            let i = job.trace.contexts.len();
            job.trace.contexts.try_reserve(1).map_err(|_| crate::limit("memory"))?;
            job.trace.contexts.push(context);
            job.trace.context_keys.insert(group, i);
            i
        };
        job.trace.mount(job.next, index, Arc::new(argument), &mut self.run.budget)?;
        if job.options.cache {
            job.external.insert(
                key,
                domain::CachedMount {
                    root,
                    index,
                    work: self.run.budget.usage.steps - start,
                    geometry_work: job.geom.usage().work - geometry_start,
                },
            );
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_excluded_candidates_are_skipped() {
        let path = VPath::root_dir(laylark_diag::RootId(0));
        let failure = |kind| candidate(Err(HostError::new(kind, &path, "probe")));
        assert!(matches!(failure(HostErrorKind::Git), Ok(None)));
        assert!(
            matches!(failure(HostErrorKind::Io),Err(EvalError::Host(e)) if e.kind==HostErrorKind::Io)
        );
    }
}
