use super::*;
use delivery::{arr, int, layer, loc, obj, object, text};
use laylark_evidence::{Md5State, Value as V};
use laylark_gds::reader::{ByteSource, ExternalLibraryIndex, ReadLimits};
use laylark_host::{FileSnapshot, HostError, HostErrorKind};

const KIND_NAMES: [&str; 5] = ["BOUNDARY", "BOX", "NODE", "PATH", "TEXT"];

struct HostSnapshotSource(Arc<dyn FileSnapshot>);

impl ByteSource for HostSnapshotSource {
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read_at(offset, buffer).map_err(|e| std::io::Error::other(e.to_string()))
    }
}

fn snapshot_md5(snap: &dyn FileSnapshot) -> Result<String> {
    if let Some(hex) = snap.md5_hex() {
        return Ok(hex.to_owned());
    }
    if let Some(slice) = snap.as_slice() {
        return domain::digest(slice);
    }
    let mut state = Md5State::new().map_err(|_| EvalError::Internal("MD5 state"))?;
    let mut buf = vec![0u8; 4 << 20];
    let mut offset = 0u64;
    loop {
        let n = snap.read_at(offset, &mut buf).map_err(failure)?;
        if n == 0 {
            break;
        }
        state.update(&buf[..n]).map_err(|_| EvalError::Internal("MD5 update"))?;
        offset = offset.saturating_add(n as u64);
    }
    let digest = state.finish().map_err(|_| EvalError::Internal("MD5 finish"))?;
    let mut out = String::with_capacity(32);
    digest.write_hex(&mut out).map_err(|_| EvalError::Internal("MD5 hex"))?;
    Ok(out)
}

// I-08 counts mapped pairs over the mount. E.4 additionally groups them by original
// definition and element kind, using pre-aggregated single-pass stats with zero re-scan.
fn layer_details(
    budget: &mut crate::Budget<'_>,
    root: &l::FrozenCell,
    opts: &l::MountOptions,
) -> Result<(V, V)> {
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
        let stats = c.external_layer_stats().ok_or_else(bad)?;
        for (&(x, y), entry) in stats {
            budget.reserve(512)?;
            let target = opts.layers.get(&(x, y)).ok_or_else(bad)?;
            let counts = KIND_NAMES
                .iter()
                .zip(entry.kind_counts)
                .filter(|&(_, n)| n > 0)
                .map(|(&k, n)| (k.to_owned(), int(n)))
                .collect();
            let mut fields = object([
                ("source_strname", V::logical_bytes(&src.original_name)),
                ("source_ld", arr([int(x), int(y)])),
                ("target_ld", target.as_ref().map_or(V::Null, layer)),
                ("element_counts", V::Object(counts)),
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

// Report the physical UNITS field directly from the cached single-pass index.
fn source_dbu(index: &ExternalLibraryIndex) -> Result<V> {
    let (_, meters) = index.units.values().map_err(|_| config())?;
    Ok(V::from(&(&meters * &Num::from(1_000_000))))
}

fn materialize_external_dag(
    root: &l::FrozenCell,
    job: &domain::Job,
    budget: &mut crate::Budget<'_>,
) -> Result<()> {
    let mut seen = std::collections::BTreeSet::<*const l::FrozenCell>::new();
    let mut stack = vec![root];
    let mut budget_err = None;
    while let Some(c) = stack.pop() {
        if !seen.insert(std::ptr::from_ref(c)) {
            continue;
        }
        c.materialize_segment(&job.blobs, |h, b| {
            domain::save_page_budgeted(&job.pages, budget, h, b, &mut budget_err)
        })
        .map_err(|err| budget_err.take().unwrap_or_else(|| EvalError::from(err)))?;
        for child in c.instances().rev() {
            stack.try_reserve(1).map_err(|_| limit("memory"))?;
            stack.push(child.target());
        }
    }
    Ok(())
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
    fn external_file(
        &mut self,
        name: &str,
    ) -> Result<(VPath, Arc<l::ExternalSnapshot>, String, V)> {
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
            if let Some(existing) = self.run.job.snapshots.get(&real) {
                return Ok((real, existing.snapshot.clone(), existing.md5_hex.clone(), found));
            }
            let Some(laylark_host::Entry::File { len }) =
                self.run.host.stat(&real).map_err(failure)?
            else {
                continue;
            };
            // Pre-check memory budget BEFORE reading or hashing non-spilled inputs
            // (--no-spill, check --deep, in-memory hosts, wasm32).
            let pre_reserved = !self.run.host.spills_snapshot(len);
            if pre_reserved {
                self.run.budget.reserve(len)?;
            }
            let snap = self.run.host.snapshot(&real).map_err(failure)?.ok_or_else(missing_file)?;
            let md5_hex = snapshot_md5(snap.as_ref())?;
            let ext_snap = if let Some(blob) = snap.as_blob() {
                let actual = blob.len() as u64;
                if pre_reserved {
                    if actual > len {
                        self.run.budget.reserve(actual - len)?;
                    }
                } else {
                    self.run.budget.reserve(actual)?;
                }
                Arc::new(l::ExternalSnapshot::from_bytes(real.clone(), blob))
            } else {
                // Spilled input snapshot stays on disk with bounded streaming windows.
                if !pre_reserved {
                    self.run.budget.reserve(4096)?;
                }
                Arc::new(l::ExternalSnapshot::from_source(
                    real.clone(),
                    Arc::new(HostSnapshotSource(snap)),
                ))
            };
            self.run.job.snapshots.insert(
                real.clone(),
                domain::ExternalSnap { snapshot: ext_snap.clone(), md5_hex: md5_hex.clone() },
            );
            return Ok((real, ext_snap, md5_hex, found));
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
        let (path, snapshot, md5, found) = self.external_file(&name)?;
        if expect.as_ref().is_some_and(|s| s != &md5) {
            return Err(error(codes::E12_7, format!("GDS MD5 mismatch, read {md5}")));
        }
        // Within one job the canonical input and entry grid are immutable.
        // Distinguish `root = None` from `root = Some(b"")` explicitly.
        let root_present = [u8::from(opts.root.is_some())];
        let mut key = vec![];
        for p in [
            path.root().0.to_le_bytes().as_slice(),
            path.rel().as_bytes(),
            md5.as_bytes(),
            root_present.as_slice(),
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
        // Decouple external GDS record/structure counts and byte size from Laylark
        // interpreter step and RAM limits so multi-100 MiB external macros stream cleanly.
        let limits = ReadLimits {
            max_bytes: u64::MAX,
            max_records: u64::MAX,
            max_structures: u64::MAX,
            max_reference_depth: limit.depth.into(),
            max_record_bytes: 65534,
        };
        let job = &mut self.run.job;
        let start = self.run.budget.usage.steps;
        let geometry_start = job.geom.usage().work;
        let mut budget_err: Option<EvalError> = None;
        let mounted = opts
            .mount_snapshot_budgeted(&mut job.geom, &grid, snapshot.clone(), limits, |bytes| {
                if let Err(err) = self.run.budget.reserve(bytes) {
                    budget_err = Some(err);
                    Err(l::LayoutError::from(laylark_record::RecordError::Capacity))
                } else {
                    Ok(())
                }
            })
            .map_err(|err| budget_err.take().unwrap_or_else(|| EvalError::from(err)))?;
        let root = mounted.root;
        if job.recording {
            materialize_external_dag(&root, job, &mut self.run.budget)?;
        }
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
        let (used, dropped) = layer_details(&mut self.run.budget, &root, &opts)?;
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
            let lib_index = snapshot.index(limits).map_err(EvalError::from)?;
            entry.insert(obj([
                ("path", text(path.rel())),
                ("md5", text(md5)),
                ("src_dbu", source_dbu(lib_index)?),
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

    #[test]
    fn non_spilling_host_prechecks_memory_budget_before_snapshot_or_read() {
        use laylark_diag::RootId;
        use laylark_host::{Blob, Entry, FileSnapshot, Host, Root, RootKind};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingHost {
            roots: Vec<Root>,
            src: Blob,
            huge_reads: AtomicUsize,
        }

        impl Host for CountingHost {
            fn roots(&self) -> &[Root] {
                &self.roots
            }
            fn stat(&self, p: &VPath) -> std::result::Result<Option<Entry>, HostError> {
                match p.rel() {
                    "" => Ok(Some(Entry::Dir)),
                    "top.lyk" => Ok(Some(Entry::File { len: self.src.len() as u64 })),
                    "huge.gds" => Ok(Some(Entry::File { len: 4 << 20 })),
                    _ => Ok(None),
                }
            }
            fn canonical(&self, p: &VPath) -> std::result::Result<Option<VPath>, HostError> {
                if self.stat(p)?.is_some() { Ok(Some(p.clone())) } else { Ok(None) }
            }
            fn read(&self, p: &VPath) -> std::result::Result<Option<Blob>, HostError> {
                match p.rel() {
                    "top.lyk" => Ok(Some(self.src.clone())),
                    "huge.gds" => {
                        self.huge_reads.fetch_add(1, Ordering::SeqCst);
                        panic!("budget precheck failed to abort before Host::read");
                    }
                    _ => Ok(None),
                }
            }
            fn snapshot(
                &self,
                p: &VPath,
            ) -> std::result::Result<Option<Arc<dyn FileSnapshot>>, HostError> {
                if p.rel() == "huge.gds" {
                    self.huge_reads.fetch_add(1, Ordering::SeqCst);
                    panic!("budget precheck failed to abort before Host::snapshot");
                }
                let Some(blob) = self.read(p)? else { return Ok(None) };
                Ok(Some(Arc::new(laylark_host::BlobSnapshot::new(blob))))
            }
            fn list(
                &self,
                _: &VPath,
            ) -> std::result::Result<Option<Vec<(String, Entry)>>, HostError> {
                Ok(Some(Vec::new()))
            }
        }

        let src = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    M1 = layer(1, 0)
    def render_pin(self, p): pass
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(gds_file("huge.gds", layers={(1, 0): T.M1}))
"#;
        let host = CountingHost {
            roots: vec![Root::new(RootId(0), RootKind::Workspace, "ws")],
            src: Blob::from(src.as_bytes()),
            huge_reads: AtomicUsize::new(0),
        };
        let entry = VPath::root_dir(RootId(0)).join("top.lyk").unwrap();
        let mut cfg = crate::Config::new(entry);
        cfg.limits.memory_bytes = 1 << 20; // 1 MiB < 4 MiB huge.gds
        let err = crate::generate(&host, &cfg, &crate::GenerateOptions::default()).unwrap_err();
        assert_eq!(host.huge_reads.load(Ordering::SeqCst), 0);
        match err {
            EvalError::Diagnostic(d) => assert_eq!(d.code.to_string(), "limit:memory"),
            other => panic!("expected limit:memory diagnostic, got {other:?}"),
        }
    }
}
