use crate::assembly::{Dependencies, ModuleId, physical};
use std::{cell::Cell, collections::BTreeMap, sync::Arc};

use laylark_diag::{Context, Diagnostic, Frame, Loc, RootId, VPath, codes};
use laylark_evidence::{Md5Digest, Md5State};
use laylark_host::{Blob, Host, HostError, HostErrorKind};
use laylark_syntax::{ParseOptions, ParsedFile, Resolution, Source, parse_v2, resolve};

use crate::value::{Bindings, Id, Module, Object};
use crate::{Budget, Config, EvalError, Evaluation, Result, Usage, engine, error, limit};

pub const PRELUDE: &[u8; 1191] = include_bytes!("prelude.lyk");
pub const PRELUDE_MD5: &str = "7095291bba5ab78d7a3f0021c7bbeb1b";

fn parse(source: Source) -> ParsedFile {
    parse_v2(source, &ParseOptions::default())
}

// Keep the declared version in failed-run inventories too. Only I-09
// decides whether this marker is valid and whether the body can execute.
fn declared_version(file: &ParsedFile) -> Option<String> {
    if file.ast.is_some() {
        return Some("0.2".into());
    }
    use laylark_syntax::TokenKind;
    let mut tokens = file.cst.as_ref()?.tokens().iter().filter(|t| !t.kind.is_trivia()).peekable();
    if tokens.peek()?.kind == TokenKind::String {
        tokens.next()?;
        if tokens.next()?.kind != TokenKind::LineBreak {
            return None;
        }
    }
    let mut words = tokens.map(|t| std::str::from_utf8(file.source.slice(t.span)?).ok());
    for word in ["from", "__future__", "import"] {
        if words.next()?? != word {
            return None;
        }
    }
    let (major, minor) = words.next()??.strip_prefix("laylark_")?.split_once('_')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    (digits(major) && digits(minor)).then(|| format!("{major}.{minor}"))
}
fn checked(mut file: ParsedFile, extensions: bool) -> Result<(ParsedFile, Resolution)> {
    if let Some(d) = file.diagnostic.take() {
        return Err(EvalError::Diagnostic(d));
    }
    let module = file.module().ok_or(EvalError::Internal("missing checked module"))?;
    let options = laylark_syntax::ResolveOptions {
        additional_predeclared: if extensions { &["sum", "isinstance"] } else { &[] },
        ..Default::default()
    };
    let resolution = resolve(module, &options).map_err(EvalError::Diagnostic)?;
    Ok((file, resolution))
}

fn load_prelude(run: &mut Run<'_>) -> Result<()> {
    let bad = EvalError::Internal("invalid embedded appendix I prelude");
    let digest = Md5State::new().and_then(|mut state| {
        state.update(PRELUDE)?;
        state.finish()
    });
    if digest.map_err(|_| EvalError::Internal("prelude digest"))?
        != Md5Digest::from_hex(PRELUDE_MD5)
            .map_err(|_| EvalError::Internal("prelude identifier"))?
    {
        return Err(bad);
    }
    let path = VPath::new(RootId(u32::MAX), "prelude.lyk").expect("static path");
    let (file, resolution) =
        checked(parse(Source::new(path.clone(), Arc::from(&PRELUDE[..]))), false)?;
    if !resolution.module_exports().map(|(_, name)| name).eq(["BaseTech"]) {
        return Err(bad);
    }
    run.stack.push(Frame::new(path.rel(), None));
    let module = run.initialize(&path, ("".into(), "prelude.lyk".into()), file, resolution)?;
    run.stack.pop();
    run.base_tech = Some(*module.exports.get("BaseTech").ok_or(bad)?);
    Ok(())
}

pub(crate) struct Loaded {
    pub(crate) env: usize,
    pub(crate) program: Arc<engine::Program>,
    pub(crate) globals: Bindings,
    pub(crate) exports: Bindings,
}

pub(crate) struct InternPool {
    pub(crate) none: Option<Id>,
    pub(crate) bools: [Option<Id>; 2],
    pub(crate) units: [Option<Id>; 3],
    pub(crate) small_ints: [Option<Id>; 273],
    pub(crate) builtins: BTreeMap<Arc<str>, Id>,
    pub(crate) types: BTreeMap<Arc<str>, Id>,
}
impl Default for InternPool {
    fn default() -> Self {
        Self {
            none: None,
            bools: [None; 2],
            units: [None; 3],
            small_ints: [None; 273],
            builtins: BTreeMap::new(),
            types: BTreeMap::new(),
        }
    }
}

pub(crate) struct Run<'a> {
    pub(crate) host: &'a dyn Host,
    pub(crate) job: engine::domain::Job,
    extensions: bool,
    pub(crate) envs: Vec<engine::Env>,
    pub(crate) events: Vec<crate::Event>,
    observe: &'a mut dyn FnMut(&crate::Event, &[Diagnostic]),
    pub(crate) budget: Budget<'a>,
    pub(crate) objects: Vec<Object>,
    pub(crate) born: Vec<u64>,
    pub(crate) charged: Vec<u64>,
    pub(crate) next_born: u64,
    pub(crate) free_head: Option<Id>,
    pub(crate) env_free: Vec<usize>,
    pub(crate) gc_alloc_bytes: u64,
    pub(crate) gc_threshold_bytes: u64,
    pub(crate) pin_fence_born: Vec<u64>,
    pub(crate) active_envs: Vec<usize>,
    pub(crate) gc_roots_temp: Vec<Id>,
    #[cfg(test)]
    pub(crate) gc_runs: u64,
    #[cfg(test)]
    pub(crate) gc_swept_objects: u64,
    pub(crate) intern: InternPool,
    pub(crate) lit_cache: Vec<Vec<Option<(bool, laylark_num::Num)>>>,
    pub(crate) predeclared_cache: Vec<Vec<Option<Id>>>,
    pub(crate) programs: Vec<Arc<engine::Program>>,
    pub(crate) warnings: Vec<Diagnostic>,
    pub(crate) modules: Vec<Loaded>,
    pub(crate) stack: Vec<Frame>,
    pub(crate) classes: Vec<Id>,
    pub(crate) base_tech: Option<Id>,
    pub(crate) loading: Option<usize>,
    active: Vec<ModuleId>,
    cache: BTreeMap<ModuleId, usize>,
    pub(crate) config: &'a Config,
    pub(crate) dependencies: Arc<Dependencies>,
    pub(crate) tech_module: Option<usize>,
    pub(crate) entry_root: String,
    logical: bool,
    pub(crate) pending: Option<crate::config::Deferred<'a>>,
    pub(crate) decoded_netlist_map: Option<BTreeMap<String, crate::NetlistOverride>>,
}

pub(crate) enum Mode<'a> {
    Evaluate,
    Load(&'a mut Vec<crate::LoadedSource>),
    Generate(&'a crate::GenerateOptions),
    Configured(&'a crate::GenerateOptions, Result<crate::config::Deferred<'a>>),
}
pub(crate) fn run(
    host: &dyn Host,
    config: &Config,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&crate::Event, &[Diagnostic]),
    mode: Mode<'_>,
    docs: Option<&mut engine::delivery::Documents>,
    writer: Option<&mut dyn std::io::Write>,
    spill: Option<&crate::SpillConfig>,
) -> Result<(Evaluation, engine::domain::Output)> {
    let (options, pending, sources) = match mode {
        Mode::Generate(o) => (Some(o), None, None),
        Mode::Configured(o, p) => (Some(o), Some(p), None),
        Mode::Load(s) => (None, None, Some(s)),
        Mode::Evaluate => (None, None, None),
    };
    let depth = Cell::new(0);
    let budget = Budget::new(config.limits, accept, &depth);
    let spill = spill.or_else(|| docs.as_deref().and_then(|d| d.spill.as_ref()));
    let mut run = Run {
        host,
        job: engine::domain::Job::new(options, config, budget.shared.clone(), spill)?,
        extensions: config.extra_builtins,
        envs: Vec::new(),
        events: Vec::new(),
        observe,
        budget,
        objects: Vec::new(),
        born: Vec::new(),
        charged: Vec::new(),
        next_born: 1,
        free_head: None,
        env_free: Vec::new(),
        gc_alloc_bytes: 0,
        gc_threshold_bytes: initial_gc_threshold(),
        pin_fence_born: Vec::new(),
        active_envs: Vec::new(),
        gc_roots_temp: Vec::new(),
        #[cfg(test)]
        gc_runs: 0,
        #[cfg(test)]
        gc_swept_objects: 0,
        intern: InternPool::default(),
        lit_cache: Vec::new(),
        predeclared_cache: Vec::new(),
        programs: Vec::new(),
        warnings: Vec::new(),
        modules: Vec::new(),
        stack: Vec::new(),
        classes: Vec::new(),
        base_tech: None,
        loading: None,
        active: Vec::new(),
        cache: BTreeMap::new(),
        config,
        dependencies: Default::default(),
        tech_module: None,
        entry_root: String::new(),
        logical: options.is_some(),
        pending: None,
        decoded_netlist_map: None,
    };
    if sources.is_some() {
        run.job.enabled = true;
    }
    run.job.recording = docs.as_ref().is_some_and(|d| d.recording);
    run.job.light_trace = docs.as_ref().is_some_and(|d| !d.recording && d.artifacts.is_empty());
    run.job.skip_placements = docs.as_ref().is_some_and(|d| d.skip_placements);
    let mut docs = docs;
    if let (Some(d), Some(opts)) = (docs.as_mut(), options)
        && d.recording
    {
        let paths = config
            .roots
            .len()
            .checked_add(opts.gds_search_paths.len())
            .and_then(|n| n.checked_add(2))
            .ok_or_else(|| limit("memory"))?;
        run.budget.reserve((paths as u64).checked_mul(48).ok_or_else(|| limit("memory"))?)?;
        d.policy = Some(crate::integrity::policy(host, config, opts, &mut d.logical_roots)?);
        d.extra_builtins = config.extra_builtins;
    }
    run.job.query = docs.as_mut().and_then(|d| d.query.take());
    if let Some(q) = &mut run.job.query {
        q.prepare(&mut run.budget)?;
        run.job.options.cache = false;
    }
    let evaluated = (|| {
        run.pending = pending.transpose()?;
        if options.and_then(|o| o.netlist_rounding.as_ref()).is_some_and(|g| !g.is_positive()) {
            return Err(crate::assembly::precheck(
                codes::E4_10,
                "/lenient/sqrt_floor_to",
                "expected a positive rounding grid",
            ));
        }
        let single = options.and_then(|o| o.single_cell.as_ref());
        config.charge_overrides(&mut run.budget)?;
        let (deps, entry, tech) = config.preflight(host, single)?;
        if let Some(err) = run.pending.as_mut().and_then(|input| input.declaration_error.take()) {
            return Err(err);
        }
        if let Some(doc) = docs.as_mut() {
            doc.capture_overrides(&deps.overrides, &mut run.budget)?;
        }
        run.dependencies = Arc::new(deps);
        run.entry_root = entry.0.clone();
        run.job.workspace = config.roots[&entry.0].host_root.clone();
        if let Some(target) = single {
            engine::domain::preflight_single(&mut run, target)?;
        }
        load_prelude(&mut run)?;
        let index = run.load(&entry, None)?;
        if let Some(tech) = tech {
            run.tech_module = Some(run.load(&tech, None)?);
        }
        debug_assert_eq!(depth.get(), 0, "unbalanced evaluation depth");
        let path = run.modules[index].program.path().clone();
        engine::finish_classes(&mut run).map_err(|e| at_root(e, &path))?;
        let output = if let Some(options) = options {
            engine::domain::start(&mut run, index, options.single_cell.as_ref(), writer)
                .map_err(|e| at_root(e, &path))?
        } else {
            Default::default()
        };
        Ok((index, output))
    })();
    if let (Some(docs), Some(options)) = (docs, options) {
        if evaluated.is_ok()
            && docs.recording
            && let Some(netlist_map) = run.decoded_netlist_map.take()
            && !netlist_map.is_empty()
        {
            let net_paths: usize =
                netlist_map.values().map(|n| n.roots.as_ref().map_or(0, Vec::len)).sum();
            run.budget
                .reserve((net_paths as u64).checked_mul(48).ok_or_else(|| limit("memory"))?)?;
            let mut full_cfg = config.clone();
            full_cfg.netlist_map = netlist_map;
            docs.logical_roots.clear();
            docs.policy =
                Some(crate::integrity::policy(host, &full_cfg, options, &mut docs.logical_roots)?);
        }
        run.budget.sync_peak();
        engine::delivery::publish(&mut run, config, options, &evaluated, docs)?;
    }
    let (index, output) = evaluated?;
    if let Some(sources) = sources {
        run.budget
            .reserve((run.modules.len() as u64).checked_mul(64).ok_or_else(|| limit("memory"))?)?;
        sources.try_reserve(run.modules.len()).map_err(|_| limit("memory"))?;
        for m in &mut run.modules {
            sources.push(crate::LoadedSource {
                program: m.program.clone(),
                exports: std::mem::take(&mut m.exports),
            });
        }
    }
    run.budget.sync_peak();
    #[cfg(test)]
    record_test_gc_stats(run.gc_runs, run.gc_swept_objects);
    let globals = std::mem::take(&mut run.modules[index].globals);
    let active_overrides = run.dependencies.active_overrides();
    Ok((
        Evaluation {
            module: Module { objects: run.objects, globals, identity: Default::default() },
            warnings: run.warnings,
            events: run.events,
            usage: run.budget.usage,
            active_overrides,
        },
        output,
    ))
}

fn at_root(mut e: EvalError, path: &VPath) -> EvalError {
    if let EvalError::Diagnostic(d) = &mut e
        && d.context.is_none()
    {
        let file = d.loc.as_ref().and_then(Loc::path).unwrap_or(path);
        d.context = Some(Context::ModuleLoad(vec![Frame::new(file.rel(), None)]));
    }
    e.at(|| Loc::File(path.clone()))
}

fn host_error(e: HostError) -> EvalError {
    match e.kind {
        HostErrorKind::Io | HostErrorKind::NoSuchRoot => EvalError::Host(e),
        _ => missing(&e.path),
    }
}

fn missing(path: &VPath) -> EvalError {
    error(codes::E4_1, format!("missing or invalid module {}", path.rel()))
}

impl Run<'_> {
    pub(crate) fn emit(&mut self, event: crate::Event) {
        (self.observe)(&event, &self.warnings);
        self.events.push(event);
    }
    fn source(&mut self, path: &VPath, len: u64) -> Result<Blob> {
        // Reserve logical input and syntax storage before asking the host for a blob.
        if len > u64::from(laylark_syntax::Limits::DEFAULT.source_bytes) {
            return Err(limit("syntax-source-bytes"));
        }
        self.budget.reserve(1024 + 64 * len)?;
        let blob = self
            .host
            .read(path)
            .map_err(host_error)?
            .filter(|b| b.len() as u64 == len)
            .ok_or_else(|| missing(path))?;
        Ok(blob)
    }

    pub(crate) fn load(&mut self, key: &ModuleId, caller: Option<Loc>) -> Result<usize> {
        let (id, file) = key;
        let root_cfg = &self.config.roots[id];
        let root = root_cfg.host_root.clone();
        let label = format!("{id}/{file}");
        let path = if self.logical { VPath::new(root.root(), &label) } else { root.join(file) }
            .map_err(|_| error(codes::E4_1, "invalid module path"))?;
        let lookup = physical(self.host, &root, file).ok_or_else(|| missing(&path))?;
        if self.config.production && root_cfg.maturity == crate::MountMaturity::Placeholder {
            let chain = self
                .active
                .iter()
                .chain([key])
                .map(|(r, f)| format!("{r}/{f}"))
                .collect::<Vec<_>>()
                .join(" -> ");
            let mut d = Diagnostic::error(
                codes::E4_10,
                format!(
                    "production mode rejects placeholder root '{id}' (dependency chain: {chain})"
                ),
            );
            d.context = Some(Context::ModuleLoad(self.stack.clone()));
            if let Some(loc) = caller {
                d = d.at(loc);
            } else {
                d = d.at(Loc::File(path));
            }
            return Err(EvalError::Diagnostic(Box::new(d)));
        }
        if self.active.contains(key) {
            let chain = self
                .active
                .iter()
                .chain([key])
                .map(|(r, f)| format!("{r}/{f}"))
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(error(codes::E4_5, format!("circular import: {chain}")));
        }
        if let Some(index) = self.cache.get(key) {
            return Ok(*index);
        }
        let _depth = self.budget.enter()?;
        self.stack.push(Frame::new(label, caller));
        self.active.push(key.clone());
        let mut result = self.read_module(&root, &path, lookup, key);
        if let Err(EvalError::Diagnostic(d)) = &mut result {
            if d.context.is_none() {
                d.context = Some(Context::ModuleLoad(self.stack.clone()));
            }
            if d.loc.is_none() {
                d.loc = self
                    .stack
                    .last()
                    .and_then(|f| f.loc.clone())
                    .or_else(|| Some(Loc::File(path.clone())));
            }
        }
        self.active.pop();
        self.stack.pop();
        let loaded = result?;
        let index = self.modules.len();
        self.cache.insert(key.clone(), index);
        self.modules.push(loaded);
        self.budget.usage.modules += 1;
        Ok(index)
    }

    fn read_module(
        &mut self,
        root: &VPath,
        path: &VPath,
        (lookup, len): (VPath, u64),
        key: &ModuleId,
    ) -> Result<Loaded> {
        let bytes = self.source(&lookup, len)?;
        Arc::make_mut(&mut self.dependencies).files.insert(key.clone(), bytes.clone());
        let file = parse(Source::new(path.clone(), bytes.clone()));
        if self.job.enabled {
            self.job.sources.push((
                identity(key.clone()),
                engine::domain::digest(&bytes)?,
                declared_version(&file),
            ));
        }
        let (file, resolution) = checked(file, self.extensions)?;
        self.initialize(root, key.clone(), file, resolution)
    }

    fn initialize(
        &mut self,
        root: &VPath,
        key: ModuleId,
        file: ParsedFile,
        resolution: Resolution,
    ) -> Result<Loaded> {
        let ast = file.ast.ok_or(EvalError::Internal("missing AST"))?;
        let cst = file.cst.ok_or(EvalError::Internal("missing CST"))?;
        let first_born = self.next_born;
        let source = identity(key);
        let module = engine::execute(self, root, source, ast, cst, resolution)?;
        // All edges lead to this module's allocations or earlier frozen imports.
        // A child cannot reference its unfinished parent (cycle check above).
        // Freezing by monotonic birth serial covers defaults, bound receivers and
        // cyclic containers even if earlier slots were recycled by GC.
        for (i, obj) in self.objects.iter_mut().enumerate() {
            if self.born[i] >= first_born
                && !matches!(
                    obj.data,
                    crate::value::Data::Free { .. } | crate::value::Data::Class(_)
                )
            {
                obj.frozen = true;
            }
        }
        Ok(module)
    }
}

#[cfg(test)]
std::thread_local! {
    static TEST_GC_THRESHOLD: Cell<Option<u64>> = const { Cell::new(None) };
    static TEST_GC_STATS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

#[cfg(test)]
pub(crate) fn set_test_gc_threshold(threshold: Option<u64>) {
    TEST_GC_THRESHOLD.with(|c| c.set(threshold));
}

#[cfg(test)]
pub(crate) fn reset_test_gc_stats() {
    TEST_GC_STATS.with(|c| c.set((0, 0)));
}

#[cfg(test)]
pub(crate) fn test_gc_stats() -> (u64, u64) {
    TEST_GC_STATS.with(Cell::get)
}

#[cfg(test)]
fn record_test_gc_stats(runs: u64, swept: u64) {
    TEST_GC_STATS.with(|c| {
        let (r, s) = c.get();
        c.set((r + runs, s + swept));
    });
}

fn initial_gc_threshold() -> u64 {
    next_gc_threshold(0)
}

pub(crate) fn next_gc_threshold(live_gc_bytes: u64) -> u64 {
    #[cfg(test)]
    if let Some(t) = TEST_GC_THRESHOLD.with(Cell::get) {
        return t;
    }
    engine::gc::DEFAULT_GC_THRESHOLD_BYTES.max(live_gc_bytes)
}

fn identity((id, module): ModuleId) -> laylark_layout::CellSource {
    laylark_layout::CellSource {
        root: laylark_layout::DefinitionRoot(id),
        module,
        definition: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn appendix_i_bytes() {
        assert_eq!(PRELUDE.len(), 1191);
        assert_eq!(engine::domain::digest(PRELUDE).unwrap(), "7095291bba5ab78d7a3f0021c7bbeb1b");
    }
}
