use super::*;
use laylark_syntax::{Definition, ParameterKind as Kind};

fn bad_tech() -> EvalError {
    error(codes::E18_7, "expected a BaseTech declaration")
}
fn no_root() -> EvalError {
    error(codes::E5_5, "select one entry and submit at least one structure")
}
fn method_error() -> EvalError {
    error(codes::E18_9, "invalid standard technology member")
}

impl Engine<'_, '_> {
    pub(in crate::engine) fn decorator(&mut self, stmt: StmtId, def: &Definition) -> Result<Role> {
        let node = def.decorators[0];
        let site = self.location(self.ast.expression(node).head.span);
        let (head, args) = match ungroup(self.ast, node) {
            Expr::Call { function, args } => (*function, args.as_ref()),
            _ => (node, &[][..]),
        };
        let Expr::Name(n) = ungroup(self.ast, head) else { return Err(invalid()) };
        let cell = n.text(self.cst) == "cell";
        let bad = || if cell { signature() } else { bad_entry() };
        if args.iter().any(|a| matches!(a, Argument::Positional(_) | Argument::Star(_))) {
            return Err(bad().at(|| site));
        }
        self.with_roots(|vm| {
            let mut values = BTreeMap::new();
            for arg in args {
                // In particular, ** never evaluates its operand. The decoded
                // name template alone cannot tell us about duplicate keywords.
                let Argument::Named(k, x) = arg else { return Err(bad().at(|| site)) };
                let key = k.text(vm.cst);
                let valid = if cell {
                    matches!(key, "name" | "tech" | "check_flatten")
                } else {
                    matches!(
                        key,
                        "tech" | "dbu" | "grid" | "libname" | "gds_header" | "netlists" | "units"
                    )
                };
                if !valid || values.contains_key(key) {
                    return Err(bad().at(|| site));
                }
                let value = if key == "name" {
                    None
                } else {
                    let id = vm.expr(*x)?;
                    vm.root_temp(id);
                    Some(id)
                };
                values.insert(key, value);
            }
            let get = |k: &str| values.get(k).copied().flatten();
            let checked = || -> Result<Role> {
                let base = vm.base_tech()?;
                let owner = vm.run.envs[vm.env].class;
                if owner.is_some() && get("tech").is_some() {
                    return Err(bad_tech());
                }
                let tech = owner.or_else(|| get("tech")).ok_or_else(bad_tech)?;
                let name = def.name.text(vm.cst);
                if cell {
                    let decls = match vm.data(tech).tuple_slice() {
                        Some(xs) => xs.to_vec(),
                        None => vec![tech],
                    };
                    if decls.is_empty() || decls.iter().any(|&c| !vm.satisfies(c, base)) {
                        return Err(bad_tech());
                    }
                    let flat = vm.flag(get("check_flatten"))?;
                    let definition = if let Some(id) = owner {
                        format!("{}.{name}", vm.class(id).name)
                    } else {
                        name.into()
                    };
                    let source =
                        Arc::new(layout::CellSource { definition, ..vm.program.source.clone() });
                    Ok(Role::Cell(Arc::new(Cell {
                        identity: vm.run.next_born,
                        stmt,
                        tech: decls.into(),
                        owner,
                        source,
                        flat,
                        site: site.clone(),
                    })))
                } else {
                    if !vm.satisfies(tech, base) {
                        return Err(bad_tech());
                    }
                    if !def.parameters.is_empty() {
                        return Err(bad_entry());
                    }
                    let num =
                        |key| vm.number(get(key).ok_or_else(bad_entry)?).map_err(|_| bad_entry());
                    let field =
                        |name| get(name).map(|id| declarations::Field::Live(&vm.run.objects, id));
                    let Prepared { grid, header, nets, .. } = declarations::prepare(
                        name,
                        num("dbu")?,
                        num("grid")?,
                        field("units"),
                        field("libname"),
                        field("gds_header"),
                        field("netlists"),
                    )
                    .map_err(declarations::Failure::source)?;
                    Ok(Role::Entry(Arc::new(Entry {
                        name: name.into(),
                        tech,
                        grid,
                        header,
                        nets,
                        site: site.clone(),
                    })))
                }
            };
            checked().map_err(|e| e.at(|| site.clone()))
        })
    }

    pub(in crate::engine) fn decorate(&mut self, id: Id, role: Role, stmt: StmtId) -> Result<()> {
        let Data::Function(f) = &mut self.run.objects[id].data else {
            return Err(invalid());
        };
        match &role {
            Role::Cell(c) => {
                if let Some(t) = &f.closure.returns
                    && !matches!(t,Ty::Union(ts) if ts.iter().any(|x|x.kind()=="structure"))
                    && t.kind() != "structure"
                {
                    return Err(
                        invalid().at(|| self.location(self.ast.binding_span(self.cst, stmt)))
                    );
                }
                if c.owner.is_none() {
                    self.run.job.cells.push(c.clone())
                }
            }
            Role::Entry(_) => self.run.job.entries.push((self.env, id)),
            _ => return Err(invalid()),
        }
        Arc::make_mut(&mut f.closure).role = role;
        Ok(())
    }
    fn entry(&self, id: Id) -> Result<(Arc<Closure>, Arc<Entry>)> {
        if let Data::Function(f) = self.data(id)
            && let Role::Entry(e) = &f.closure.role
        {
            return Ok((f.closure.clone(), e.clone()));
        }
        Err(no_root())
    }
    pub(super) fn reference(&mut self, name: &str) -> Result<Id> {
        let mut path = name.split('.');
        let first = path.next().ok_or_else(no_root)?;
        let mut id = match self.module_slot(first) {
            Ok(v) => v,
            Err(_) if first == "BaseTech" => self.base_tech()?,
            Err(_) if laylark_syntax::predeclared_v2().any(|n| n == first) => {
                return Err(bad_tech());
            }
            Err(_) => return Err(no_root()),
        };
        for attr in path {
            id = self.get_attr(id, attr)?
        }
        Ok(id)
    }
    fn standard(&mut self, tech: Id) -> Result<()> {
        let layer = self.class_read(tech, "layer_map")?;
        let conn = self.class_read(tech, "connectivity")?;
        if self.data(layer).kind() != "layer_map"
            || !matches!(self.data(conn).kind(), "NoneType" | "connectivity")
        {
            return Err(method_error());
        }
        let tools = self.class_type_member(tech, "tool_config")?;
        if !matches!(self.data(tools), Data::None) {
            let owner = self
                .class(tech)
                .mro
                .iter()
                .find(|&&id| self.class(id).declares_here("tool_config"))
                .ok_or_else(method_error)?;
            let module = &self.class(*owner).program;
            let dir = module.host_dir().ok_or_else(method_error)?;
            let host = self.run.host;
            let real_root =
                host.canonical(&module.root).map_err(EvalError::Host)?.ok_or_else(method_error)?;
            for (name, id) in self.named(tools).map_err(|_| method_error())? {
                let raw = self.string(id).map_err(|_| method_error())?;
                if name.is_empty()
                    || raw.is_empty()
                    || raw.contains([':', '\\'])
                    || raw.starts_with('/')
                {
                    return Err(method_error());
                }
                let path = dir.resolve(raw).map_err(|_| method_error())?;
                if path.touches_git() || !path.starts_with(&module.root) {
                    return Err(method_error());
                }
                let real =
                    host.canonical(&path).map_err(|_| method_error())?.ok_or_else(method_error)?;
                if !real.starts_with(&real_root)
                    || !matches!(
                        host.stat(&real).map_err(EvalError::Host)?,
                        Some(laylark_host::Entry::File { .. })
                    )
                {
                    return Err(method_error());
                }
            }
        }
        let renderer = self.class_type_member(tech, "render_pin")?;
        let Data::Function(f) = self.data(renderer) else {
            return Err(method_error());
        };
        let closure = &f.closure;
        let Some((first, rest)) = closure.params.split_first() else { return Err(method_error()) };
        if !matches!(closure.role, Role::Plain)
            || first.kind != Kind::Normal
            || !rest.iter().any(|p| matches!(p.kind, Kind::Normal | Kind::VarArgs))
            || rest.iter().filter(|p| p.kind == Kind::Normal && p.default.is_none()).count() > 1
            || rest.iter().any(|p| p.kind == Kind::KeywordOnly && p.default.is_none())
        {
            return Err(method_error());
        }
        Ok(())
    }

    pub(super) fn class_description(&self, id: Id) -> String {
        let class = self.class(id);
        let src = &class.program.source;
        format!("{} ({}, {})", class.name, src.root.0, src.module)
    }
    pub(super) fn check_cell_tech(&self, cell: &Cell, bound: Id) -> Result<()> {
        if let Some(&required) = cell.tech.iter().find(|&&t| !self.satisfies(bound, t)) {
            let src = &cell.source;
            let bases = self
                .class(bound)
                .mro
                .iter()
                .skip(1)
                .map(|&id| self.class(id).name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let mro_note =
                if bases.is_empty() { String::new() } else { format!(" (inherits {bases})") };
            return Err(error(
                codes::E18_4,
                format!(
                    "Cell {} ({}, {}) requires {}. Bound implementation {}{} does not inherit it.",
                    src.definition,
                    src.root.0,
                    src.module,
                    self.class_description(required),
                    self.class_description(bound),
                    mro_note
                ),
            ));
        }
        Ok(())
    }
    fn single_target(&self, target: &SingleCell) -> Result<Id> {
        let module = self.run.modules.iter().find(|m| m.env == self.env).ok_or_else(no_root)?;
        let id = own(module, &target.cell)?;
        if !matches!(self.data(id), Data::Function(f) if matches!(&f.closure.role, Role::Cell(c) if c.owner.is_none()) && f.name == target.cell && f.closure.parent == self.env)
        {
            return Err(no_root());
        }
        Ok(id)
    }
    fn run_target(
        &mut self,
        single: Option<&SingleCell>,
        writer: Option<&mut dyn std::io::Write>,
    ) -> Result<Output> {
        let mut default_libname = false;
        let mut selected = None;
        for &(module, id) in &self.run.job.entries {
            let (f, e) = self.entry(id)?;
            if single.is_none()
                && module == self.env
                && self.run.config.entry_name.as_ref().is_none_or(|name| name == &e.name)
            {
                if selected.is_some() {
                    return Err(no_root());
                }
                selected = Some((f, e));
            }
        }
        let (func, entry, cell_id) = if let Some(target) = single {
            let id = self.single_target(target)?;
            let module = &self.run.modules[self.run.tech_module.ok_or_else(bad_tech)?];
            let tech = own(module, &target.tech.class)?;
            if !self.satisfies(tech, self.base_tech()?) {
                return Err(bad_tech());
            }
            let prepared = self.run.job.single.take().ok_or_else(bad_entry)?;
            default_libname = prepared.default_libname;
            let Prepared { grid, header, nets, .. } = prepared;
            (
                None,
                Arc::new(Entry {
                    name: target.cell.clone(),
                    tech,
                    grid,
                    site: Loc::File(self.cst.source().path().clone()),
                    nets,
                    header,
                }),
                Some(id),
            )
        } else {
            let (f, e) = selected.ok_or_else(no_root)?;
            (Some(f), e, None)
        };
        for &(_, id) in &self.run.job.entries {
            let (_, e) = self.entry(id)?;
            if self.class(e.tech).abstract_ {
                return Err(error(codes::E18_11, "abstract entry technology").at(|| e.site.clone()));
            }
        }
        if self.class(entry.tech).abstract_ {
            return Err(error(codes::E18_11, "abstract implementation"));
        }
        for cell in &self.run.job.cells {
            if cell.tech.iter().all(|&id| self.class(id).abstract_) {
                self.check_cell_tech(cell, entry.tech).map_err(|e| e.at(|| cell.site.clone()))?;
            }
        }
        self.standard(entry.tech).map_err(|e| e.at(|| entry.site.clone()))?;
        self.run.job.trace.entry = Some((entry.name.clone(), entry.site.clone()));
        self.run.job.bound = Some(entry.tech);
        self.run.job.grid = Some(Arc::new(entry.grid.clone()));
        if let Ok(member) = self.class_type_member(entry.tech, "connectivity")
            && let Ok(d) = self.dv(member)
            && let Domain::Rule("connectivity", rules) = d.as_ref()
        {
            self.run.job.covered_connectivity = Some(covered_connectivity_layers(rules));
        }
        self.run.job.frames.push(Frame::new(&entry.name, Some(entry.site.clone())));
        self.open_nets(&entry.nets).map_err(|e| e.at(|| entry.site.clone()))?;
        if let Some(target) = single {
            let id = cell_id.ok_or_else(no_root)?;
            let pos =
                target.args.iter().map(|v| self.input_value(v)).collect::<Result<Vec<_>>>()?;
            let mut kw = target
                .kwargs
                .iter()
                .map(|(n, v)| Ok((n.clone(), self.input_value(v)?)))
                .collect::<Result<Vec<_>>>()?;
            if let Some(name) = &target.name {
                kw.push(("name".into(), self.alloc(Data::Str(name.clone()))?));
            }
            let root = self.direct(id, pos, kw, Span { start: 0, end: 0 })?;
            let mut binding = Vec::new();
            if let Some(b) = &target.netlist_binding {
                let sub = self
                    .input_value(&ArgumentValue::Netlist {
                        name: b.netlist.clone(),
                        path: vec![
                            ViewStep::Field("subckts".into()),
                            ViewStep::Key(b.subckt.clone()),
                        ],
                    })
                    .map_err(|e| match e {
                        EvalError::Diagnostic(d) if d.kind != laylark_diag::Kind::ResourceAbort => {
                            error(codes::E14_4, "invalid netlist binding")
                        }
                        other => other,
                    })?;
                binding.push(("subckt".into(), sub));
                for (key, map) in [("netmap", &b.netmap), ("devmap", &b.devmap)] {
                    if let Some(map) = map {
                        let pairs = map
                            .iter()
                            .map(|(k, v)| {
                                (ArgumentValue::String(k.clone()), ArgumentValue::String(v.clone()))
                            })
                            .collect();
                        binding.push((key.into(), self.input_value(&ArgumentValue::Dict(pairs))?));
                    }
                }
            }
            self.submit(root, &binding)?;
        } else {
            self.entry_call(func.ok_or_else(no_root)?)?;
        }
        let (gds, gds_length, gds_md5, hits, structures, root_names, placements) = {
            let job = &mut self.run.job;
            if job.roots.is_empty() {
                return Err(no_root().at(|| entry.site.clone()));
            }
            if let Some(loc) = &job.invalid_trial {
                return Err(error(codes::E11_3, "invalid structure name").at(|| loc.clone()));
            }
            let roots = job
                .roots
                .iter()
                .map(|(id, cell, b)| layout::Root {
                    id: *id,
                    cell,
                    binding: b.as_ref().map(|b| b.key.as_ref()),
                })
                .collect::<Vec<_>>();
            let mut load = |h| load_page(&job.pages, &job.blobs, h);
            let plan = layout::Assembly::new(
                &mut layout::ReadContext::new(&mut job.geom, &mut load),
                &roots,
            )
            .map_err(|e| job.trace.placement_error(e.into(), &roots, &self.run.programs))?;
            job.check_hcells()?;
            let mut header = entry.header.view(&entry.grid);
            if default_libname {
                header.name = roots[0].cell.name_bytes();
            }
            if job.recording {
                self.run.budget.reserve(header.name.len() as u64)?;
                job.trace.libname = Some(header.name.to_vec());
            }
            let (mut sink, offsets) = plan.write(
                Sink {
                    writer,
                    length: 0,
                    digest: laylark_evidence::Md5State::new()
                        .map_err(|_| EvalError::Internal("digest"))?,
                    bytes: Vec::new(),
                    budget: &mut self.run.budget,
                },
                header,
                &job.blobs,
                load,
            )?;
            std::io::Write::flush(&mut sink).map_err(|_| EvalError::Internal("GDS flush"))?;
            let gds = sink.bytes;
            let gds_length = sink.length;
            let gds_md5 = sink.digest.finish().map_err(|_| EvalError::Internal("digest"))?.bytes();
            let mut placements = Vec::new();
            placements.try_reserve_exact(plan.structures().len()).map_err(|_| limit("memory"))?;
            for (cell, offsets) in plan.structures().iter().zip(offsets) {
                if job.recording
                    && let Some(first) = offsets.first()
                {
                    self.run.budget.reserve(
                        (offsets.len() as u64).checked_mul(32).ok_or_else(|| limit("memory"))?,
                    )?;
                    let mut pages = Vec::new();
                    if cell.virtual_flattens().is_empty() {
                        pages.try_reserve(offsets.len()).map_err(|_| limit("memory"))?;
                        for page in &offsets {
                            pages.push(
                                page.source_offset
                                    ..page
                                        .source_offset
                                        .checked_add(page.source_length)
                                        .ok_or_else(|| limit("memory"))?,
                            );
                        }
                    }
                    let segment = cell.segment().hash();
                    job.trace.output.insert(
                        cell.name_bytes().to_vec(),
                        laylark_record::sidecar::GdsStructure {
                            segment,
                            bgnstr: first.structure_offset,
                            pages,
                        },
                    );
                }
                if !job.skip_placements {
                    let mut ids = PlacementList::default();
                    for run in cell.event_runs() {
                        match run {
                            layout::EventRun::PlainBoxes { first_seq, count, .. }
                            | layout::EventRun::ExternalSpan { first_seq, count, .. } => {
                                self.run.budget.reserve(40)?;
                                ids.push_single_range(*first_seq, *count)?;
                            }
                            layout::EventRun::PlainBoxMixed { first_seq, layers, .. } => {
                                self.run.budget.reserve(40)?;
                                ids.push_single_range(*first_seq, layers.len() as u64)?;
                            }
                            layout::EventRun::PinReg { place_seq, .. }
                            | layout::EventRun::PinRender { place_seq, .. } => {
                                self.run.budget.reserve(40)?;
                                ids.push_single(layout::PlacementId {
                                    place_seq: *place_seq,
                                    flatten_copy: None,
                                    member: None,
                                })?;
                            }
                            layout::EventRun::PlainRef { place_seq, .. } => {
                                self.run.budget.reserve(40)?;
                                ids.push_single(layout::PlacementId {
                                    place_seq: u64::from(*place_seq),
                                    flatten_copy: None,
                                    member: None,
                                })?;
                            }
                            layout::EventRun::Full(evt) => {
                                if let Some(span_idx) = evt.virtual_span {
                                    let span = &cell.virtual_flattens()[span_idx];
                                    self.run.budget.reserve(40)?;
                                    ids.push_flatten_span(span.place_seq, span.copy_count)?;
                                } else if evt.kind == layout::EventKind::Flatten {
                                    self.run.budget.reserve(
                                        (evt.copies.len() as u64)
                                            .checked_mul(40)
                                            .ok_or_else(|| limit("memory"))?,
                                    )?;
                                    for copy in &evt.copies {
                                        ids.push_single(copy.id())?;
                                    }
                                } else {
                                    self.run.budget.reserve(40)?;
                                    ids.push_single(evt.id())?;
                                }
                            }
                        }
                    }
                    placements.push(ids);
                }
            }
            let structures =
                plan.structures().iter().map(|c| c.name_bytes().to_vec()).collect::<Vec<_>>();
            let root_names = roots.iter().map(|r| r.cell.name_bytes().to_vec()).collect::<Vec<_>>();
            (gds, gds_length, gds_md5, job.hits, structures, root_names, placements)
        };
        self.warn_unmodeled_connectivity_layers(entry.tech)?;
        Ok(Output { placements, gds, gds_md5, gds_length, hits, structures, roots: root_names })
    }
}
impl Job {
    fn check_hcells(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        let mut names = BTreeMap::new();
        let mut stack = self
            .roots
            .iter()
            .rev()
            .map(|(id, c, b)| (*id, c.as_ref(), b.as_ref()))
            .collect::<Vec<_>>();
        while let Some((id, cell, bind)) = stack.pop() {
            if let Some((sub, loc)) = bind.and_then(|b| b.hcell.as_ref())
                && let Some((old, site)) = names.insert(cell.name_bytes(), (sub, loc))
                && old != sub
            {
                return Err(EvalError::Diagnostic(Box::new(
                    laylark_diag::Diagnostic::error(
                        codes::E11_7,
                        format!("{} corresponds to {old} and {sub}", cell.info().name),
                    )
                    .at(loc.clone())
                    .with_related(site.clone(), "earlier binding"),
                )));
            }
            if seen.insert(id) {
                let call = self.trace.calls.get(&id);
                for p in cell.instances().rev() {
                    if p.occurrence().is_some() {
                        let binding = call.and_then(|g| g.marks.bindings.get(&p.id()));
                        stack.push((self.trace.target(id, p), p.target(), binding));
                    }
                }
            }
        }
        Ok(())
    }
}
struct Sink<'a, 'h, 'w> {
    writer: Option<&'w mut dyn std::io::Write>,
    length: u64,
    digest: laylark_evidence::Md5State,
    bytes: Vec<u8>,
    budget: &'a mut crate::Budget<'h>,
}

impl std::io::Write for Sink<'_, '_, '_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if let Some(w) = &mut self.writer {
            w.write_all(b)?;
        } else {
            self.budget.reserve(b.len() as u64).map_err(|_| std::io::ErrorKind::OutOfMemory)?;
            self.bytes.try_reserve(b.len()).map_err(|_| std::io::ErrorKind::OutOfMemory)?;
            self.bytes.extend_from_slice(b);
        }
        self.digest.update(b).map_err(|_| std::io::Error::other("digest"))?;
        self.length = self
            .length
            .checked_add(b.len() as u64)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::OutOfMemory))?;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(w) = &mut self.writer {
            return w.flush();
        }
        Ok(())
    }
}

pub(crate) fn start(
    run: &mut Run<'_>,
    index: usize,
    single: Option<&SingleCell>,
    writer: Option<&mut dyn std::io::Write>,
) -> Result<Output> {
    let program = run.modules[index].program.clone();
    let env = run.modules[index].env;
    let mut vm = Engine::new(run, &program, env);
    vm.run_target(single, writer).map_err(|mut e| {
        if let EvalError::Diagnostic(d) = &mut e
            && d.context.is_none()
            && !vm.run.job.frames.is_empty()
        {
            d.context = Some(vm.run.job.context())
        }
        e
    })
}

fn own(module: &Loaded, name: &str) -> Result<Id> {
    let imported = module.program.ast.info().imports.iter().any(|import| {
        let Import::Load { symbols, .. } = import;
        symbols.iter().any(|s| s.local_name(&module.program.resolution) == Some(name))
    });
    module
        .globals
        .get(name)
        .copied()
        .filter(|_| !imported)
        .ok_or_else(|| error(codes::E4_2, "missing local definition"))
}

struct UnmodeledLayerInfo {
    first_loc: Option<Loc>,
    first_cell: String,
    nets: BTreeSet<String>,
    pins: BTreeSet<String>,
    net_count: u64,
    pin_count: u64,
}

fn decode_rule_layer(v: &laylark_evidence::Value) -> Option<(Num, i32)> {
    let [laylark_evidence::Value::Integer(l), d] = v.as_array()? else { return None };
    let layer_num = Num::parse_int(l, 10).ok()?;
    let dt = i32::try_from(d.as_u64()?).ok()?;
    Some((layer_num, dt))
}

fn positive_expr_layers(
    expr: &laylark_evidence::Value,
    derived: &BTreeMap<String, BTreeSet<(Num, i32)>>,
) -> BTreeSet<(Num, i32)> {
    let mut pending = vec![(expr, false)];
    let mut done: Vec<BTreeSet<(Num, i32)>> = Vec::new();
    let mut stack: Vec<BTreeSet<(Num, i32)>> = Vec::new();
    while let Some((item, finish)) = pending.pop() {
        if let Some(i) = item.get("expr_ref").and_then(laylark_evidence::Value::as_u64) {
            let set =
                usize::try_from(i).ok().and_then(|idx| done.get(idx)).cloned().unwrap_or_default();
            stack.push(set);
        } else if let Some(op) = item.get("op").and_then(laylark_evidence::Value::as_str) {
            let args =
                item.get("args").and_then(laylark_evidence::Value::as_array).unwrap_or_default();
            if !finish {
                pending.push((item, true));
                for arg in args.iter().rev() {
                    pending.push((arg, false));
                }
                continue;
            }
            let start = stack.len().saturating_sub(args.len());
            let mut operands = stack.split_off(start);
            let set = match op {
                "chip" => BTreeSet::new(),
                "grow" | "shrink" | "not" => {
                    if operands.is_empty() {
                        BTreeSet::new()
                    } else {
                        operands.swap_remove(0)
                    }
                }
                "and" | "or" => {
                    let mut out = BTreeSet::new();
                    for s in operands {
                        out.extend(s);
                    }
                    out
                }
                _ => BTreeSet::new(),
            };
            done.push(set.clone());
            stack.push(set);
        } else if let Some(name) = item.get("derived").and_then(laylark_evidence::Value::as_str) {
            stack.push(derived.get(name).cloned().unwrap_or_default());
        } else if let Some(pair) = decode_rule_layer(item) {
            stack.push(BTreeSet::from([pair]));
        } else {
            stack.push(BTreeSet::new());
        }
    }
    stack.pop().unwrap_or_default()
}

fn covered_connectivity_layers(rules: &laylark_evidence::Value) -> BTreeSet<(Num, i32)> {
    let mut derived: BTreeMap<String, BTreeSet<(Num, i32)>> = BTreeMap::new();
    for d in rules.get("derive").and_then(laylark_evidence::Value::as_array).unwrap_or_default() {
        if let (Some(name), Some(expr)) =
            (d.get("name").and_then(laylark_evidence::Value::as_str), d.get("expr"))
        {
            let set = positive_expr_layers(expr, &derived);
            derived.insert(name.to_owned(), set);
        }
    }
    let mut covered = BTreeSet::new();
    for c in rules.get("conductors").and_then(laylark_evidence::Value::as_array).unwrap_or_default()
    {
        if let Some(name) = c.get("derived").and_then(laylark_evidence::Value::as_str) {
            if let Some(set) = derived.get(name) {
                covered.extend(set.iter().cloned());
            }
        } else if let Some(pair) = decode_rule_layer(c) {
            covered.insert(pair);
        }
    }
    for entry in
        rules.get("pin_map").and_then(laylark_evidence::Value::as_array).unwrap_or_default()
    {
        if let Some([pin_layer, _]) = entry.as_array()
            && let Some(pair) = decode_rule_layer(pin_layer)
        {
            covered.insert(pair);
        }
    }
    covered
}

fn format_sample_names(prefix: &str, names: &BTreeSet<String>) -> String {
    const LIMIT: usize = 3;
    let shown = names.iter().take(LIMIT).map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
    if names.len() > LIMIT {
        format!("{prefix} {shown} (+{} more)", names.len() - LIMIT)
    } else {
        format!("{prefix} {shown}")
    }
}

impl Engine<'_, '_> {
    fn warn_unmodeled_connectivity_layers(&mut self, tech: Id) -> Result<()> {
        let member = self.class_type_member(tech, "connectivity")?;
        let Ok(d) = self.dv(member) else { return Ok(()) };
        let Domain::Rule("connectivity", rules) = d.as_ref() else { return Ok(()) };
        let covered = covered_connectivity_layers(rules);

        let mut findings: BTreeMap<layout::Layer, UnmodeledLayerInfo> = BTreeMap::new();
        {
            let job = &self.run.job;
            let mut seen_gens = BTreeSet::new();
            let mut order = Vec::new();
            let mut pending: Vec<(u64, &layout::FrozenCell)> =
                job.roots.iter().rev().map(|(id, c, _)| (*id, c.as_ref())).collect();
            while let Some((id, c)) = pending.pop() {
                let key = (id, c.name_bytes());
                if !seen_gens.insert(key) {
                    continue;
                }
                order.push((id, c));
                for p in c.instances().rev() {
                    let child_id = job.trace.target(id, p);
                    pending.push((child_id, p.target()));
                }
            }

            for (gen_id, cell) in order {
                let call = job.trace.calls.get(&gen_id);
                let site_of = |seq: u64| {
                    call.and_then(|g| usize::try_from(seq).ok().and_then(|i| g.marks.sites.get(i)))
                        .cloned()
                };
                for run in cell.event_runs() {
                    match run {
                        layout::EventRun::PinReg { place_seq, group_idx, pin_idx, .. } => {
                            if let Some(pin_name) = cell.pin_group_name(*group_idx)
                                && let Some(p) =
                                    cell.pins(pin_name).and_then(|ps| ps.get(*pin_idx as usize))
                            {
                                let layer = p.layer();
                                let key = (layer.number().clone(), layer.datatype());
                                if !covered.contains(&key) {
                                    let info = findings.entry(layer.clone()).or_insert_with(|| {
                                        UnmodeledLayerInfo {
                                            first_loc: site_of(*place_seq),
                                            first_cell: cell.info().name.clone(),
                                            nets: BTreeSet::new(),
                                            pins: BTreeSet::new(),
                                            net_count: 0,
                                            pin_count: 0,
                                        }
                                    });
                                    if info.first_loc.is_none() {
                                        info.first_loc = site_of(*place_seq);
                                    }
                                    info.pins.insert(pin_name.to_owned());
                                    info.pin_count += 1;
                                }
                            }
                        }
                        layout::EventRun::Full(evt) => {
                            let items = if evt.kind == layout::EventKind::Flatten {
                                evt.copies.as_slice()
                            } else {
                                std::slice::from_ref(evt.as_ref())
                            };
                            for e in items {
                                if let (Some(net), Some(layer)) = (&e.net, &e.layer)
                                    && layer.datatype() >= 0
                                    && (!e.physical.is_empty() || e.special.is_some())
                                {
                                    let key = (layer.number().clone(), layer.datatype());
                                    if !covered.contains(&key) {
                                        let info =
                                            findings.entry(layer.clone()).or_insert_with(|| {
                                                UnmodeledLayerInfo {
                                                    first_loc: site_of(e.place_seq),
                                                    first_cell: cell.info().name.clone(),
                                                    nets: BTreeSet::new(),
                                                    pins: BTreeSet::new(),
                                                    net_count: 0,
                                                    pin_count: 0,
                                                }
                                            });
                                        if info.first_loc.is_none() {
                                            info.first_loc = site_of(e.place_seq);
                                        }
                                        info.nets.insert(net.clone());
                                        info.net_count += 1;
                                    }
                                }
                                if let Some((pin_name, idx)) = &e.access
                                    && let Some(p) = usize::try_from(*idx)
                                        .ok()
                                        .and_then(|i| cell.pins(pin_name).and_then(|ps| ps.get(i)))
                                {
                                    let layer = p.layer();
                                    let key = (layer.number().clone(), layer.datatype());
                                    if !covered.contains(&key) {
                                        let info =
                                            findings.entry(layer.clone()).or_insert_with(|| {
                                                UnmodeledLayerInfo {
                                                    first_loc: site_of(e.place_seq),
                                                    first_cell: cell.info().name.clone(),
                                                    nets: BTreeSet::new(),
                                                    pins: BTreeSet::new(),
                                                    net_count: 0,
                                                    pin_count: 0,
                                                }
                                            });
                                        if info.first_loc.is_none() {
                                            info.first_loc = site_of(e.place_seq);
                                        }
                                        info.pins.insert(pin_name.clone());
                                        info.pin_count += 1;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        for (layer, info) in findings {
            self.run.budget.reserve(256)?;
            let mut details = Vec::new();
            if !info.nets.is_empty() {
                details.push(format_sample_names(
                    if info.nets.len() == 1 { "net" } else { "nets" },
                    &info.nets,
                ));
            }
            if !info.pins.is_empty() {
                details.push(format_sample_names(
                    if info.pins.len() == 1 { "pin" } else { "pins" },
                    &info.pins,
                ));
            }
            let message = format!(
                "{layer} carries electrical declarations ({}) in cell '{}' but is not defined in connectivity rules (neither a conductor layer nor mapped in pin_map)",
                details.join("; "),
                info.first_cell
            );
            let mut diag = laylark_diag::Diagnostic::warning(
                laylark_diag::OtherCode::UNMODELED_CONNECTIVITY_LAYER,
                message,
            )
            .with_extra("layer", layer.to_string())
            .with_extra("net_count", &Num::from(info.net_count))
            .with_extra("pin_count", &Num::from(info.pin_count));
            if let Some(loc) = info.first_loc {
                diag = diag.at(loc);
            }
            self.warn(diag);
        }
        Ok(())
    }
}
