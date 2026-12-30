//! Ordinary classes (§3.7). Arena identity is shared across imports. Only
//! member names and source order, never object IDs, determine traversal order.
use super::*;
use laylark_diag::{Context, Frame};
use laylark_syntax::{ClassAccessId, ClassFallback};

mod contracts;

#[derive(Debug)]
pub(super) struct Member {
    pub(super) raw: Id,
    placeholder: bool,
    pub(super) ty: Option<Ty>,
    pub(super) loc: Loc,
}

#[derive(Debug)]
pub(crate) struct Class {
    pub(super) name: String,
    pub(super) mro: Vec<Id>,
    pub(super) abstract_: bool,
    pub(super) module: usize,
    pub(super) program: Arc<Program>,
    pub(super) loc: Loc,
    stack: Vec<Frame>,
    pub(super) own: BTreeMap<String, Member>,
    // Promotions and inherited method contracts belong to the receiver.
    pub(super) effective: Bindings,
}

impl Class {
    pub(super) fn contract(&self, objects: &[Object], name: &str) -> Option<Id> {
        self.find(objects, name).map(|(_, m)| self.effective.get(name).copied().unwrap_or(m.raw))
    }
    pub(super) fn declares_here(&self, n: &str) -> bool {
        self.own.contains_key(n)
    }
    pub(super) fn declares(&self, objects: &[Object], name: &str) -> bool {
        self.find(objects, name).is_some()
    }
    fn find<'a>(&self, objects: &'a [Object], name: &str) -> Option<(Id, &'a Member)> {
        self.mro.iter().find_map(|&id| {
            let Data::Class(base) = &objects[id].data else { unreachable!("class edge") };
            base.own.get(name).map(|m| (id, m))
        })
    }

    pub(crate) fn resolved(&self, objects: &[Object], name: &str) -> Option<(Id, Id)> {
        let (_, member) = self.find(objects, name)?;
        (!member.placeholder)
            .then(|| (member.raw, self.effective.get(name).copied().unwrap_or(member.raw)))
    }
}

impl Engine<'_, '_> {
    pub(super) fn base_tech(&self) -> Result<Id> {
        self.run.base_tech.ok_or(EvalError::Internal("missing prelude"))
    }

    pub(super) fn class(&self, id: Id) -> &Class {
        let Data::Class(c) = self.data(id) else { unreachable!("class edge") };
        c
    }

    fn class_mut(&mut self, id: Id) -> &mut Class {
        let Data::Class(c) = &mut self.run.objects[id].data else { unreachable!("class edge") };
        c
    }

    pub(super) fn module_slot(&self, name: &str) -> Result<Id> {
        let module_env = self.run.envs[self.env].module_env;
        let slot = self.program.scope_slots[ScopeId::MODULE.index()]
            .get(name)
            .copied()
            .ok_or_else(|| error(codes::E3_2, format!("{name} used before assignment")))?;
        self.run.envs[module_env].slots[slot]
            .ok_or_else(|| error(codes::E3_2, format!("{name} used before assignment")))
    }

    // Class-body reads are unbound, with no implicit inheritance lookup.
    // None selects the predeclared fallback identified by I-09.
    pub(super) fn class_local(&self, access: ClassAccessId, name: &str) -> Result<Option<Id>> {
        let id = self.run.envs[self.env].class.ok_or(EvalError::Internal("missing class scope"))?;
        if let Some(m) = self.class(id).own.get(name) {
            self.require(id, name, id, m)?;
            return Ok(Some(m.raw));
        }
        match self.resolution.class_accesses[access.index()].fallback {
            Some(ClassFallback::Predeclared(_)) => Ok(None),
            _ => self.module_slot(name).map(Some),
        }
    }

    pub(super) fn define_class(
        &mut self,
        stmt: StmtId,
        name: &str,
        args: &[Argument],
        body: &[StmtId],
    ) -> Result<()> {
        let loc = self.location(self.ast.binding_span(self.cst, stmt));
        self.with_roots(|vm| {
            let mut bases = Vec::with_capacity(args.len());
            for a in args {
                let b = vm.expr(a.value())?;
                vm.root_temp(b);
                bases.push(b);
            }
            for (&base, arg) in bases.iter().zip(args) {
                if !matches!(vm.data(base), Data::Class(_)) {
                    return Err(error(codes::E2_2, "base must be a class")
                        .at(|| vm.location(vm.ast.expression(arg.value()).head.span)));
                }
            }
            let id = vm.alloc_slot(Data::None)?;
            vm.root_temp(id);
            let mro = vm.linearize(id, bases).map_err(|e| e.at(|| loc.clone()))?;
            vm.charge_object(id, 256 + vm.run.stack.len() as u64 * 128)?;
            let class = Class {
                name: name.into(),
                mro,
                abstract_: vm.ast.is_abstract_class(stmt),
                module: vm.env,
                program: vm.program.clone(),
                loc,
                stack: vm.run.stack.clone(),
                own: BTreeMap::new(),
                effective: Bindings::new(),
            };
            vm.run.objects[id].data = Data::Class(Box::new(class));
            let scope = vm
                .resolution
                .statement_scope(stmt)
                .ok_or(EvalError::Internal("missing class scope"))?;
            let module = vm.env;
            let class_env = vm.child(scope, module)?;
            vm.run.envs[class_env].class = Some(id);
            vm.env = class_env;
            vm.run.active_envs.push(class_env);
            let body_res = (|| -> Result<()> {
                for &s in body {
                    vm.block(&[s])?;
                    let Some(info) = vm.ast.member(s) else { continue };
                    let name = match &vm.ast.statement(s).kind {
                        Stmt::Def(def) => def.name.text(vm.cst),
                        Stmt::Assign(targets, _) => {
                            let Expr::Name(n) = ungroup(vm.ast, targets[0]) else {
                                return Err(invalid());
                            };
                            n.text(vm.cst)
                        }
                        _ => return Err(EvalError::Internal("unexpected class member")),
                    };
                    vm.run.budget.reserve(192 + name.len() as u64)?;
                    let slot = vm.slot_by_name(scope, name)?;
                    let env = &vm.run.envs[vm.env];
                    let member = Member {
                        raw: env.slots[slot]
                            .ok_or(EvalError::Internal("missing class member slot"))?,
                        placeholder: info.placeholder.is_some(),
                        ty: env.type_at(slot).cloned(),
                        loc: vm.location(vm.ast.binding_span(vm.cst, s)),
                    };
                    vm.class_mut(id).own.insert(name.into(), member);
                }
                Ok(())
            })();
            vm.run.active_envs.pop();
            vm.env = module;
            body_res?;
            vm.run.classes.push(id);
            vm.bind(name, id)
        })
    }

    // Each remaining tail excludes its members from head selection. A
    // repeated direct base excludes itself until the merge stalls.
    fn linearize(&mut self, id: Id, bases: Vec<Id>) -> Result<Vec<Id>> {
        let mut result = vec![id];
        let mut tails = BTreeMap::<Id, u64>::new();
        let mut sequences = Vec::new();
        for &base in &bases {
            self.run.budget.reserve(48 + self.class(base).mro.len() as u64 * 64)?;
            sequences.push(self.class(base).mro.clone().into_iter());
        }
        sequences.push(bases.into_iter());
        for seq in &sequences {
            for &item in seq.as_slice().iter().skip(1) {
                *tails.entry(item).or_default() += 1;
            }
        }
        loop {
            sequences.retain(|s| s.len() != 0);
            if sequences.is_empty() {
                return Ok(result);
            }
            let mut candidate = None;
            for seq in &sequences {
                self.run.budget.step()?;
                let head = seq.as_slice()[0];
                if tails.get(&head).copied().unwrap_or(0) == 0 {
                    candidate = Some(head);
                    break;
                }
            }
            let head = candidate
                .ok_or_else(|| error(codes::E3_9, "duplicate base or inconsistent C3 order"))?;
            result.push(head);
            for seq in &mut sequences {
                self.run.budget.step()?;
                if seq.as_slice()[0] == head {
                    seq.next();
                    if let Some(next) = seq.as_slice().first() {
                        *tails.get_mut(next).expect("former tail") -= 1;
                    }
                }
            }
        }
    }

    fn find_member(&self, receiver: Id, name: &str) -> Option<(Id, &Member)> {
        self.class(receiver).find(&self.run.objects, name)
    }

    fn require(&self, receiver: Id, name: &str, owner: Id, member: &Member) -> Result<()> {
        if member.placeholder {
            return Err(error(
                codes::E2_12,
                format!(
                    "{}.{} is ABSTRACT in {}",
                    self.class(owner).name,
                    name,
                    self.class(receiver).name
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn class_type_member(&self, id: Id, name: &str) -> Result<Id> {
        let (owner, m) = self
            .find_member(id, name)
            .ok_or_else(|| error(codes::E2_11, format!("missing member {name}")))?;
        self.require(id, name, owner, m)?;
        Ok(self.class(id).effective.get(name).copied().unwrap_or(m.raw))
    }

    pub(super) fn class_read(&mut self, receiver: Id, name: &str) -> Result<Id> {
        let Data::Class(c) = self.data(receiver) else { return Err(invalid()) };
        let (owner, m) = self
            .find_member(receiver, name)
            .ok_or_else(|| error(codes::E2_11, format!("{} has no member {name}", c.name)))?;
        self.require(receiver, name, owner, m)?;
        if matches!(self.data(m.raw), Data::Function(f) if f.closure.role.bind_receiver()) {
            self.alloc(Data::Bound(Box::new(crate::value::BoundData {
                receiver,
                raw: m.raw,
                member: name.into(),
            })))
        } else {
            Ok(c.effective.get(name).copied().unwrap_or(m.raw))
        }
    }

    pub(super) fn class_write(
        &mut self,
        id: Id,
        name: &str,
        value: Id,
        source: Option<ExprId>,
        span: Span,
    ) -> Result<Id> {
        if self.data(id).kind() == "tech" {
            return Err(error(codes::E2_6, "technology view is read only"));
        }
        let Data::Class(c) = self.data(id) else { return Err(invalid()) };
        if self.run.job.grid.is_some() {
            return Err(error(codes::E2_6, "class is frozen"));
        }
        if self.run.loading != Some(c.module) {
            return Err(error(codes::E3_10, "class write outside its defining module's load"));
        }
        let ty = c.own.get(name).and_then(|m| m.ty.clone());
        let raw = if let Some(t) = &ty { self.check_type(t, value, source)? } else { value };
        self.run.budget.reserve(192 + name.len() as u64)?;
        let member = Member { raw, placeholder: false, ty, loc: self.location(span) };
        self.class_mut(id).own.insert(name.into(), member);
        Ok(raw)
    }
}

// The barriers are global, including classes in imports that are never used.
// Finish all signatures before checking inherited defaults or running user code.
pub(crate) fn finish_classes(run: &mut Run<'_>) -> Result<()> {
    let classes = run.classes.clone();
    for phase in
        [Phase::Complete, Phase::Attributes, Phase::Methods, Phase::Defaults, Phase::Initialize]
    {
        for &id in &classes {
            let Data::Class(c) = &run.objects[id].data else { return Err(invalid()) };
            let (program, module) = (c.program.clone(), c.module);
            let mut vm = Engine::new(run, &program, module);
            vm.finalize(id, phase).map_err(|mut e| {
                let c = vm.class(id);
                if let EvalError::Diagnostic(d) = &mut e {
                    d.context.get_or_insert_with(|| Context::ModuleLoad(c.stack.clone()));
                }
                e.at(|| c.loc.clone())
            })?;
        }
        if matches!(phase, Phase::Defaults) {
            // Promotions may create new typed containers, including nested
            // direct literals. Freeze them before the first initializer.
            for obj in &mut run.objects {
                if !matches!(obj.data, Data::Class(_)) {
                    obj.frozen = true;
                }
            }
        }
    }
    for id in classes {
        run.objects[id].frozen = true;
    }
    run.classes.clear();
    Ok(())
}

#[derive(Clone, Copy)]
enum Phase {
    Complete,
    Attributes,
    Methods,
    Defaults,
    Initialize,
}
