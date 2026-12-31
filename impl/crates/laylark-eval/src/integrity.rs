//! Keep run-specific observations verifiable without putting local counters,
//! raw host IDs or cache-dependent debug events in the portable record.
use super::*;
use laylark_evidence::{Md5Digest, Md5State};
use std::{
    fmt::{self, Write},
    sync::Arc,
};

struct Digest(Md5State);
impl Write for Digest {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.update(s.as_bytes()).map_err(|_| fmt::Error)
    }
}
fn digest(write: impl FnOnce(&mut Digest) -> fmt::Result) -> Result<Md5Digest> {
    let mut out = Digest(Md5State::new().map_err(|_| limit("memory"))?);
    write(&mut out).map_err(|_| limit("memory"))?;
    out.0.finish().map_err(|_| limit("memory"))
}

pub(crate) fn policy(
    host: &dyn Host,
    cfg: &Config,
    opts: &GenerateOptions,
    roots: &mut std::collections::BTreeMap<u32, u32>,
) -> Result<Md5Digest> {
    digest(|out| {
        write!(
            out,
            "v2 {:?} {} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
            cfg.limits,
            cfg.extra_builtins,
            cfg.entry_root,
            cfg.entry_file,
            cfg.entry_name,
            cfg.load_overrides,
            opts.measurement_default,
            opts.netlist_rounding,
            opts.single_cell.as_ref().map(|s| (&s.root, &s.file, &s.cell, &s.tech))
        )?;
        let mut mounts = Vec::new();
        for (name, root) in &cfg.roots {
            write!(out, "{name:?} {:?} {:?}", root.mounts, root.gds_names)?;
            mounts.push(root.host_root.clone());
        }
        for (name, net) in &cfg.netlist_map {
            write!(
                out,
                "{name:?} {:?} {:?} {:?} {:?} {:?}",
                net.path,
                net.format,
                net.section,
                net.md5,
                net.roots.as_ref().map(Vec::len)
            )?;
            mounts.extend(net.roots.iter().flatten().cloned());
        }
        // Number roots on first use across all roles. Remounting preserves
        // this sequence, but two aliases must not become independent roots.
        for (role, paths) in
            [("mounts", mounts.as_slice()), ("gds", opts.gds_search_paths.as_slice())]
        {
            write!(out, " {role} {}", paths.len())?;
            for path in paths {
                let root = host.roots().iter().find(|r| r.id == path.root()).map(|r| r.kind);
                let next = u32::try_from(roots.len()).map_err(|_| fmt::Error)?;
                let ordinal = roots.entry(path.root().0).or_insert(next);
                write!(out, " {ordinal} {root:?} {:?}", path.rel())?;
            }
        }
        if opts.lenient {
            write!(out, " lenient")?;
        }
        if opts.allow_missing_netlists {
            write!(out, " allow_missing_netlists")?;
        }
        if let Some(binding) = opts.single_cell.as_ref().and_then(|s| s.netlist_binding.as_ref()) {
            write!(
                out,
                " binding {:?} {:?} {:?} {:?}",
                binding.netlist, binding.subckt, binding.netmap, binding.devmap
            )?;
        }
        Ok(())
    })
}

#[derive(Debug)]
pub(super) struct Integrity {
    module: Arc<()>,
    policy: Md5Digest,
    local: Md5Digest,
    pub(super) streamed: bool,
    pub(super) spill: Option<SpillConfig>,
    pub(super) skip_placements: bool,
    pub(super) artifacts: ArtifactMask,
}

impl Integrity {
    fn local(g: &Generated) -> Result<Md5Digest> {
        let Evaluation { module: _, warnings, events, usage, active_overrides } = &g.evaluation;
        digest(|out| {
            write!(out, "{} {usage:?} {events:?} {warnings:?} {active_overrides:?}", g.cache_hits)
        })
    }
    pub(super) fn new(
        g: &Generated,
        policy: Md5Digest,
        streamed: bool,
        spill: Option<SpillConfig>,
        skip_placements: bool,
        artifacts: ArtifactMask,
    ) -> Result<Self> {
        Ok(Self {
            module: g.evaluation.module.identity.clone(),
            policy,
            local: Self::local(g)?,
            streamed,
            spill,
            skip_placements,
            artifacts,
        })
    }
    pub(super) fn check(
        &self,
        g: &Generated,
        host: &dyn Host,
        cfg: &Config,
        opts: &GenerateOptions,
    ) -> std::result::Result<(), ReplayError> {
        if !Arc::ptr_eq(&self.module, &g.evaluation.module.identity)
            || (!self.streamed && g.gds.len() as u64 != g.gds_length)
            || self.policy
                != policy(host, cfg, opts, &mut Default::default())
                    .map_err(ReplayError::Evaluation)?
            || self.local != Self::local(g).map_err(ReplayError::Evaluation)?
        {
            return Err(ReplayError::Mismatch);
        }
        Ok(())
    }
}
