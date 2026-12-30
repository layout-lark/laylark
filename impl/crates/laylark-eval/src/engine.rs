use laylark_syntax::Argument;
mod builtins;
mod calls;
mod classes;
pub(crate) use classes::{Class, finish_classes};
mod assertions;
mod containers;
pub(crate) mod delivery;
pub(crate) mod domain;
mod sites;
use domain::{Domain, Role};
mod expressions;
mod fast_geom;
pub(crate) mod gc;
mod geometry;
mod layers;
pub(crate) mod load;
mod net;
mod operations;
mod physical;
mod sequences;
mod strings;
mod types;

use crate::loader::{Loaded, Run};
use crate::value::{Bindings, Data, Id, Object};
use crate::{EvalError, Result, error, limit};
use calls::Body;
pub(crate) use calls::Closure;
use laylark_diag::{LineIndex, Loc, Span, TextLoc, VPath, codes};
use laylark_num::{Num, NumError};
use laylark_syntax::{Ast, Cst, Expr, ExprId, Import, Resolution, ScopeId, Stmt, StmtId, TreeId};
use std::{borrow::Cow, collections::BTreeMap, sync::Arc};
pub(crate) use types::Ty;

pub(super) type Kw<'a> = (Cow<'a, str>, Id);

#[derive(Debug)]
pub(crate) struct Program {
    module_id: usize,
    source: laylark_layout::CellSource,
    root: VPath,
    ast: Ast,
    cst: Cst,
    resolution: Resolution,
    lines: LineIndex,
    imports: BTreeMap<StmtId, usize>,
    named_calls: BTreeMap<u32, ExprId>,
    scope_slots: Vec<BTreeMap<String, usize>>,
    lit_slots: Vec<u32>,
}
impl Program {
    pub(crate) fn path(&self) -> &VPath {
        self.cst.source().path()
    }
    fn host_dir(&self) -> Option<VPath> {
        self.root.join(&self.source.module).ok()?.parent()
    }
    fn lit_slot(&self, first_token: u32) -> Option<usize> {
        let slot = *self.lit_slots.get(first_token as usize)?;
        (slot < u32::MAX - 1).then_some(slot as usize)
    }
}

// A function captures the lexical frame index, not the current contents.
// Frame edges are arena indices even when a closure captures its own slot.
pub(crate) struct Env {
    pub(super) scope: ScopeId,
    pub(super) module_env: usize,
    pub(super) class: Option<Id>,
    pub(super) parent: Option<usize>,
    pub(super) slots: Vec<Option<Id>>,
    pub(super) types: Vec<Option<Ty>>,
    pub(super) live: bool,
}
impl Env {
    fn type_at(&self, slot: usize) -> Option<&Ty> {
        self.types.get(slot).and_then(|t| t.as_ref())
    }
    fn set_type(&mut self, budget: &mut crate::Budget<'_>, slot: usize, ty: Ty) -> Result<()> {
        if self.types.len() <= slot {
            let need = self.slots.len().saturating_sub(self.types.len());
            let bytes = (need as u64).checked_mul(32).ok_or_else(|| limit("memory"))?;
            budget.reserve(bytes)?;
            self.types.try_reserve_exact(need).map_err(|_| limit("memory"))?;
            self.types.resize(self.slots.len(), None);
        }
        self.types[slot] = Some(ty);
        Ok(())
    }
}

struct Engine<'a, 'host> {
    run: &'a mut Run<'host>,
    program: &'a Arc<Program>,
    ast: &'a Ast,
    cst: &'a Cst,
    resolution: &'a Resolution,
    env: usize,
    tree: TreeId,
    anchor: Option<Span>,
    current: Span,
    in_data_root: bool,
}

#[derive(Clone, Copy)]
enum Flow {
    Next,
    Break,
    Continue,
    Return(Id, Span),
}

fn type_name(kind: &str) -> &str {
    match kind {
        "string" => "str",
        "NoneType" => "None",
        other => other,
    }
}
fn invalid() -> EvalError {
    error(codes::E2_2, "invalid operand types")
}
fn invalid_msg(msg: impl Into<String>) -> EvalError {
    error(codes::E2_2, msg)
}
fn with_e2_2_context(mut err: EvalError, label: impl FnOnce() -> String) -> EvalError {
    if let EvalError::Diagnostic(d) = &mut err
        && d.code == laylark_diag::Code::Error(codes::E2_2)
    {
        d.message = format!("{}: {}", label(), d.message);
    }
    err
}
fn value_error() -> EvalError {
    error(codes::E2_10, "invalid argument value")
}
fn signature() -> EvalError {
    error(codes::E3_8, "invalid arguments")
}
fn bounds() -> EvalError {
    error(codes::E2_7, "index out of range or key not found")
}

fn ungroup_id(ast: &Ast, mut id: ExprId) -> ExprId {
    while let Expr::Group(inner) = ast.expression(id).kind {
        id = inner;
    }
    id
}

fn ungroup(ast: &Ast, id: ExprId) -> &Expr {
    &ast.expression(ungroup_id(ast, id)).kind
}

pub(crate) fn literal(ast: &Ast, id: ExprId) -> Result<&str> {
    match ungroup(ast, id) {
        Expr::String(s) => Ok(s),
        _ => Err(EvalError::Internal("checked string literal expected")),
    }
}

pub(super) fn execute(
    run: &mut Run<'_>,
    root: &VPath,
    source: laylark_layout::CellSource,
    ast: Ast,
    cst: Cst,
    resolution: Resolution,
) -> Result<Loaded> {
    let text = std::str::from_utf8(cst.source().bytes())
        .map_err(|_| EvalError::Internal("checked UTF-8 expected"))?;
    let imports = ast
        .info()
        .imports
        .iter()
        .enumerate()
        .map(|(i, import)| {
            let Import::Load { statement, .. } = import;
            (*statement, i)
        })
        .collect();
    let lines = LineIndex::new(text);
    let mut named_calls = BTreeMap::new();
    let mut lit_slots = vec![u32::MAX; cst.tokens().len()];
    let mut lit_count = 0usize;
    for (id, node) in ast.expressions() {
        if run.job.enabled
            && let Expr::Call { function, .. } = &node.kind
            && matches!(ungroup(&ast, *function), Expr::Name(_))
        {
            run.budget.reserve(32)?;
            named_calls.insert(node.head.span.start, id);
        }
        if matches!(node.kind, Expr::Number(_))
            && let Some(entry) = lit_slots.get_mut(node.head.first_token as usize)
        {
            if *entry == u32::MAX {
                if let Ok(slot) = u32::try_from(lit_count) {
                    *entry = slot;
                    lit_count += 1;
                }
            } else {
                *entry = u32::MAX - 1;
            }
        }
    }
    let scope_slots: Vec<BTreeMap<String, usize>> = resolution
        .scopes
        .iter()
        .map(|scope| {
            scope
                .bindings
                .iter()
                .enumerate()
                .map(|(slot, binding)| (resolution.symbol(binding.symbol).to_owned(), slot))
                .collect()
        })
        .collect();
    let module_id = run.lit_cache.len();
    run.lit_cache.push(vec![None; lit_count]);
    run.predeclared_cache.push(vec![None; resolution.predeclared.len()]);
    let slot_count = resolution.scopes[ScopeId::MODULE.index()].bindings.len();
    let program = Arc::new(Program {
        module_id,
        source,
        root: root.clone(),
        ast,
        cst,
        resolution,
        lines,
        imports,
        named_calls,
        scope_slots,
        lit_slots,
    });
    run.programs.push(program.clone());
    let env = run.envs.len();
    let slot_bytes = (slot_count as u64).checked_mul(16).ok_or_else(|| limit("memory"))?;
    run.budget.reserve(slot_bytes)?;
    let mut slots = Vec::new();
    slots.try_reserve_exact(slot_count).map_err(|_| limit("memory"))?;
    slots.resize(slot_count, None);
    run.envs.try_reserve(1).map_err(|_| limit("memory"))?;
    run.envs.push(Env {
        scope: ScopeId::MODULE,
        module_env: env,
        class: None,
        parent: None,
        slots,
        types: Vec::new(),
        live: true,
    });
    let previous = run.loading.replace(env);
    let mut vm = Engine::new(run, &program, env);
    let is_data_root = vm.in_data_root;
    if is_data_root {
        vm.check_pure_data_ast()?;
    }
    let ast = vm.ast;
    vm.block(ast.body())?;
    if is_data_root {
        vm.check_pure_data_bindings(env)?;
    }
    let env_slots = &vm.run.envs[env].slots;
    let globals: Bindings = program.scope_slots[ScopeId::MODULE.index()]
        .iter()
        .filter_map(|(name, &slot)| env_slots[slot].map(|id| (name.clone(), id)))
        .collect();
    let exports: Bindings = vm
        .resolution
        .module_exports()
        .filter_map(|(slot, name)| {
            let id = env_slots[slot.index()]?;
            Some((name.to_owned(), id))
        })
        .collect();
    vm.run.loading = previous;
    Ok(Loaded { env, program: program.clone(), globals, exports })
}

impl Drop for Engine<'_, '_> {
    fn drop(&mut self) {
        self.run.active_envs.pop();
    }
}

impl<'a, 'host> Engine<'a, 'host> {
    fn new(run: &'a mut Run<'host>, program: &'a Arc<Program>, env: usize) -> Self {
        run.active_envs.push(env);
        let in_data_root = !program.source.root.0.is_empty()
            && run
                .config
                .roots
                .get(&program.source.root.0)
                .is_some_and(|r| r.kind == crate::MountKind::Data);
        Self {
            run,
            program,
            ast: &program.ast,
            cst: &program.cst,
            resolution: &program.resolution,
            env,
            tree: TreeId::MODULE,
            anchor: None,
            current: Span { start: 0, end: 0 },
            in_data_root,
        }
    }
    pub(super) fn with_roots<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let mark = self.run.gc_roots_temp.len();
        let res = f(self);
        self.run.gc_roots_temp.truncate(mark);
        res
    }
    pub(super) fn with_pin_fence<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let fence = self.run.next_born;
        self.run.pin_fence_born.push(fence);
        let res = f(self);
        self.run.pin_fence_born.pop();
        res
    }
    #[inline]
    pub(super) fn root_temp(&mut self, id: Id) {
        self.run.gc_roots_temp.push(id);
    }
    #[inline]
    pub(super) fn maybe_gc(&mut self) {
        if self.run.gc_alloc_bytes >= self.run.gc_threshold_bytes {
            gc::collect(self.run, self.env);
        }
    }
    fn child(&mut self, scope: ScopeId, parent: usize) -> Result<usize> {
        self.child_in(self.program, scope, parent)
    }
    fn child_in(&mut self, program: &Program, scope: ScopeId, parent: usize) -> Result<usize> {
        let slot_count = program.resolution.scopes[scope.index()].bindings.len();
        let slot_bytes = (slot_count as u64).checked_mul(16).ok_or_else(|| limit("memory"))?;
        let charge = 80u64.checked_add(slot_bytes).ok_or_else(|| limit("memory"))?;
        self.run.budget.reserve(charge)?;
        self.run.gc_alloc_bytes = self.run.gc_alloc_bytes.saturating_add(charge);
        let mut slots = Vec::new();
        slots.try_reserve_exact(slot_count).map_err(|_| limit("memory"))?;
        slots.resize(slot_count, None);
        let module_env = self.run.envs[parent].module_env;
        let fresh = Env {
            scope,
            module_env,
            parent: Some(parent),
            class: None,
            slots,
            types: Vec::new(),
            live: true,
        };
        if let Some(id) = self.run.env_free.pop() {
            self.run.envs[id] = fresh;
            return Ok(id);
        }
        self.run.envs.try_reserve(1).map_err(|_| limit("memory"))?;
        let id = self.run.envs.len();
        self.run.envs.push(fresh);
        Ok(id)
    }
    fn slot_by_name(&self, scope: ScopeId, name: &str) -> Result<usize> {
        self.program.scope_slots[scope.index()]
            .get(name)
            .copied()
            .ok_or(EvalError::Internal("missing lexical slot"))
    }
    fn target_slot(&self, id: ExprId, name: &str) -> Result<usize> {
        match self.resolution.tree(self.tree).reference(id) {
            Some(
                laylark_syntax::Reference::Local(slot) | laylark_syntax::Reference::Module(slot),
            ) => Ok(slot.index()),
            Some(laylark_syntax::Reference::Class(access)) => {
                Ok(self.resolution.class_accesses[access.index()].slot.slot.index())
            }
            _ => self.slot_by_name(self.run.envs[self.env].scope, name),
        }
    }
    pub(super) fn lookup_captured(&self, cap: laylark_syntax::CaptureId, name: &str) -> Result<Id> {
        let cur_scope = self.run.envs[self.env].scope;
        let owner = self.resolution.scopes[cur_scope.index()].captures[cap.index()].owner;
        let mut env = &self.run.envs[self.env];
        while env.scope != owner.scope {
            env =
                &self.run.envs[env.parent.ok_or(EvalError::Internal("missing lexical parent"))?];
        }
        env.slots[owner.slot.index()]
            .ok_or_else(|| error(codes::E3_2, format!("{name} used before assignment")))
    }
    fn lookup(&self, id: ExprId, name: &str) -> Result<Id> {
        let binding = self
            .resolution
            .target_binding(self.tree, id)
            .ok_or(EvalError::Internal("missing lexical binding"))?;
        let owner = binding.scope;
        let is_template = matches!(
            self.resolution.scopes[owner.index()].owner,
            laylark_syntax::ScopeOwner::Template(_)
        );
        let mut env = &self.run.envs[self.env];
        while env.scope != owner {
            if is_template
                && let Some(&slot) = self.program.scope_slots[env.scope.index()].get(name)
                && let Some(v) = env.slots[slot]
            {
                return Ok(v);
            }
            env =
                &self.run.envs[env.parent.ok_or(EvalError::Internal("missing lexical parent"))?];
        }
        env.slots[binding.slot.index()]
            .ok_or_else(|| error(codes::E3_2, format!("{name} used before assignment")))
    }
    fn alloc_int_i64(&mut self, n: i64) -> Result<Id> {
        if (-16..=256).contains(&n)
            && let Ok(idx) = usize::try_from(n + 16)
            && let Some(id) = self.run.intern.small_ints[idx]
        {
            return Ok(id);
        }
        self.alloc(Data::Int(Num::from(n)))
    }
    fn data(&self, id: Id) -> &Data {
        let data = &self.run.objects[id].data;
        debug_assert!(!matches!(data, Data::Free { .. }), "dangling object id {id}");
        data
    }

    fn charge_object(&mut self, id: Id, bytes: u64) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        self.run.budget.reserve(bytes)?;
        self.run.charged[id] = self.run.charged[id].saturating_add(bytes);
        self.run.gc_alloc_bytes = self.run.gc_alloc_bytes.saturating_add(bytes);
        Ok(())
    }

    fn release_object_payload(&mut self, id: Id, bytes: u64) {
        let payload = self.run.charged[id].saturating_sub(48);
        let rel = bytes.min(payload);
        if rel > 0 {
            self.run.charged[id] -= rel;
            self.run.budget.release(rel);
        }
    }

    fn set_object_data(&mut self, id: Id, data: Data) -> Result<()> {
        let target = 48u64.saturating_add(gc::data_payload_bytes(&data));
        let current = self.run.charged[id];
        if target > current {
            self.charge_object(id, target - current)?;
        } else if current > target {
            let rel = current - target;
            self.run.charged[id] = target;
            self.run.budget.release(rel);
        }
        self.run.objects[id].data = data;
        Ok(())
    }

    fn alloc_raw(&mut self, data: Data, frozen: bool, bytes: u64) -> Result<Id> {
        let charge = 48u64.saturating_add(bytes);
        self.run.budget.reserve(charge)?;
        self.run.gc_alloc_bytes = self.run.gc_alloc_bytes.saturating_add(charge);
        let serial = self.run.next_born;
        self.run.next_born = self.run.next_born.checked_add(1).ok_or_else(|| limit("steps"))?;
        let obj = Object { data, frozen, iterators: 0, tag: None };
        if let Some(id) = self.run.free_head {
            let Data::Free { next } = self.run.objects[id].data else {
                return Err(EvalError::Internal("corrupt gc free list"));
            };
            self.run.free_head = next;
            self.run.objects[id] = obj;
            self.run.born[id] = serial;
            self.run.charged[id] = charge;
            return Ok(id);
        }
        let id = self.run.objects.len();
        self.run.objects.try_reserve(1).map_err(|_| limit("memory"))?;
        self.run.born.try_reserve(1).map_err(|_| limit("memory"))?;
        self.run.charged.try_reserve(1).map_err(|_| limit("memory"))?;
        self.run.objects.push(obj);
        self.run.born.push(serial);
        self.run.charged.push(charge);
        Ok(id)
    }

    /// Allocate a fresh, non-interned arena slot (for placeholders mutated in place).
    fn alloc_slot(&mut self, data: Data) -> Result<Id> {
        self.alloc_raw(data, false, 0)
    }

    fn alloc(&mut self, data: Data) -> Result<Id> {
        // Reuse immutable scalar/builtin singletons so tight placement loops do not
        // bloat the arena with duplicate None/bool/builtin/small-int objects.
        match &data {
            Data::None => {
                if let Some(id) = self.run.intern.none {
                    return Ok(id);
                }
            }
            Data::Bool(b) => {
                if let Some(id) = self.run.intern.bools[usize::from(*b)] {
                    return Ok(id);
                }
            }
            Data::Int(x) => {
                if let Some(n) = x.to_i64()
                    && (-16..=256).contains(&n)
                    && let Ok(idx) = usize::try_from(n + 16)
                    && let Some(id) = self.run.intern.small_ints[idx]
                {
                    return Ok(id);
                }
            }
            Data::Builtin(s) => {
                if let Some(&id) = self.run.intern.builtins.get(s) {
                    return Ok(id);
                }
            }
            Data::Type(s) => {
                if let Some(&id) = self.run.intern.types.get(s) {
                    return Ok(id);
                }
            }
            _ => {}
        }
        match &data {
            Data::Num(x) | Data::Int(x) if x.bit_size() > self.run.budget.limits.number_bits => {
                return Err(NumError::TooLarge.into());
            }
            Data::Range(r)
                if r.start.bit_size().max(r.stop.bit_size()).max(r.step.bit_size())
                    > self.run.budget.limits.number_bits =>
            {
                return Err(NumError::TooLarge.into());
            }
            _ => {}
        }
        let bytes = gc::data_payload_bytes(&data);
        let intern_key = match &data {
            Data::None => Some(0u8),
            Data::Bool(false) => Some(1),
            Data::Bool(true) => Some(2),
            Data::Int(x) if x.to_i64().is_some_and(|n| (-16..=256).contains(&n)) => Some(3),
            Data::Builtin(_) => Some(4),
            Data::Type(_) => Some(5),
            _ => None,
        };
        let frozen = intern_key.is_some();
        let id = self.alloc_raw(data, frozen, bytes)?;
        if let Some(key) = intern_key {
            match key {
                0 => self.run.intern.none = Some(id),
                1 => self.run.intern.bools[0] = Some(id),
                2 => self.run.intern.bools[1] = Some(id),
                3 => {
                    if let Data::Int(x) = &self.run.objects[id].data
                        && let Some(n) = x.to_i64()
                        && let Ok(idx) = usize::try_from(n + 16)
                    {
                        self.run.intern.small_ints[idx] = Some(id);
                    }
                }
                4 => {
                    if let Data::Builtin(s) = &self.run.objects[id].data {
                        self.run.intern.builtins.insert(Arc::clone(s), id);
                    }
                }
                5 => {
                    if let Data::Type(s) = &self.run.objects[id].data {
                        self.run.intern.types.insert(Arc::clone(s), id);
                    }
                }
                _ => {}
            }
        }
        Ok(id)
    }

    fn location(&self, span: Span) -> Loc {
        let span = self.anchor.unwrap_or(span);
        let source = self.program.cst.source();
        let text = std::str::from_utf8(source.bytes()).expect("checked UTF-8");
        let path = self.program.path().clone();
        TextLoc::of(path, text, &self.program.lines, span).into()
    }

    fn block(&mut self, body: &[StmtId]) -> Result<Flow> {
        let _depth = self.run.budget.enter()?;
        for &id in body {
            let node = self.ast.statement(id);
            let flow = self
                .run
                .budget
                .step()
                .and_then(|()| self.statement(id, &node.kind))
                .map_err(|e| e.at(|| self.location(node.head.span)))?;
            if !matches!(flow, Flow::Next) {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    fn statement(&mut self, id: StmtId, stmt: &Stmt) -> Result<Flow> {
        let span = self.ast.statement(id).head.span;
        if self.run.job.recording && self.run.job.bound.is_some() {
            let job = &mut self.run.job;
            let sites = if let Some(active) = job.active.last_mut() {
                &mut active.marks.statements
            } else {
                &mut job.trace.entry_statements
            };
            let key = (self.cst.source().path().clone(), span.start);
            if !sites.contains(&key) {
                self.run.budget.reserve(48)?;
                sites.insert(key);
            }
        }
        if let Some(annotation) = self.ast.assignment_annotation(id) {
            let kind = self.annotation(annotation)?;
            let Stmt::Assign(targets, _) = stmt else {
                return Err(EvalError::Internal("annotated statement"));
            };
            let target_id = ungroup_id(self.ast, targets[0]);
            let Expr::Name(name) = &self.ast.expression(target_id).kind else {
                return Err(EvalError::Internal("annotated target"));
            };
            let name = name.text(self.cst);
            let slot = self.target_slot(target_id, name)?;
            let env = &mut self.run.envs[self.env];
            if let Some(existing) = env.type_at(slot) {
                if *existing != kind {
                    return Err(error(codes::E2_2, format!("conflicting annotation for {name}")));
                }
            } else {
                env.set_type(&mut self.run.budget, slot, kind)?;
            }
        }

        if let Some(&i) = self.program.imports.get(&id) {
            self.import(&self.ast.info().imports[i], self.location(span))?;
            return Ok(Flow::Next);
        }
        match stmt {
            Stmt::Marker | Stmt::Pass => {}
            Stmt::Expr(x) => {
                self.expr_discard(*x)?;
            }
            Stmt::Assign(targets, rhs) => {
                if self.ast.member(id).is_some_and(|m| m.placeholder.is_some()) {
                    let target_id = ungroup_id(self.ast, targets[0]);
                    let Expr::Name(n) = &self.ast.expression(target_id).kind else {
                        return Err(invalid());
                    };
                    let placeholder = self.alloc(Data::Abstract)?;
                    let name = n.text(self.cst);
                    let slot = self.target_slot(target_id, name)?;
                    self.store_slot(slot, placeholder);
                    return Ok(Flow::Next);
                }
                let value = self.expr(*rhs)?;
                self.with_roots(|vm| {
                    vm.root_temp(value);
                    for &target in targets {
                        vm.assign(target, value, Some(*rhs), span, false)?;
                    }
                    Ok(())
                })?;
            }
            Stmt::AugAssign(op, target, rhs) => {
                let target_id = ungroup_id(self.ast, *target);
                self.with_roots(|vm| {
                    match &vm.ast.expression(target_id).kind {
                        Expr::Name(name) => {
                            let left = vm.expr(*target)?;
                            vm.root_temp(left);
                            let right = vm.expr(*rhs)?;
                            vm.root_temp(right);
                            let value = vm.augment(op, left, right)?;
                            let name = name.text(vm.cst);
                            let slot = vm.target_slot(target_id, name)?;
                            vm.bind_slot_named(slot, name, value)?;
                        }
                        Expr::Subscript(base, key) => {
                            let base = vm.expr(*base)?;
                            vm.root_temp(base);
                            let key = vm.expr(*key)?;
                            vm.root_temp(key);
                            let left = vm.read(base, key)?;
                            vm.root_temp(left);
                            let right = vm.expr(*rhs)?;
                            vm.root_temp(right);
                            let value = vm.augment(op, left, right)?;
                            vm.write(base, key, value)?;
                        }
                        Expr::Attribute(base, name) => {
                            let base = vm.expr(*base)?;
                            vm.root_temp(base);
                            let name = name.text(vm.cst);
                            let left = vm.get_attr(base, name)?;
                            vm.root_temp(left);
                            let right = vm.expr(*rhs)?;
                            vm.root_temp(right);
                            let value = vm.augment(op, left, right)?;
                            vm.class_write(base, name, value, None, span)?;
                        }
                        _ => return Err(invalid()),
                    }
                    Ok(())
                })?;
            }
            Stmt::If { test, body, otherwise } => {
                let v = self.expr(*test)?;
                let branch = if self.truth(v)? { body } else { otherwise };
                return self.block(branch);
            }
            Stmt::While { test, body, otherwise } => {
                let mut iteration = 0u64;
                loop {
                    let v = self.expr(*test)?;
                    if !self.truth(v)? {
                        return self.block(otherwise);
                    }
                    let captured = self.capture_iteration(iteration)?;
                    let flow = self.block(body);
                    if captured && let Some(q) = &mut self.run.job.query {
                        q.end_iteration();
                    }
                    iteration = iteration.checked_add(1).ok_or_else(|| limit("steps"))?;
                    match flow? {
                        Flow::Break => break,
                        f @ Flow::Return(..) => return Ok(f),
                        _ => {}
                    }
                    self.maybe_gc();
                }
            }
            Stmt::For { target, iter, body, otherwise } => {
                let source = self.expr(*iter)?;
                let flow = self.with_roots(|vm| {
                    vm.root_temp(source);
                    vm.for_each_iter(source, Flow::Next, |vm, index, value| {
                        vm.run.budget.step()?;
                        let captured = vm.capture_iteration(index)?;
                        vm.assign(*target, value, None, span, captured)?;
                        let flow = vm.block(body);
                        if captured && let Some(q) = &mut vm.run.job.query {
                            q.end_iteration();
                        }
                        let flow = flow?;
                        match flow {
                            Flow::Continue | Flow::Next => {
                                vm.maybe_gc();
                                Ok(std::ops::ControlFlow::Continue(()))
                            }
                            f => Ok(std::ops::ControlFlow::Break(f)),
                        }
                    })
                })?;
                match flow {
                    Flow::Break => {}
                    Flow::Next => return self.block(otherwise),
                    _ => return Ok(flow),
                }
            }
            Stmt::Break => return Ok(Flow::Break),
            Stmt::Continue => return Ok(Flow::Continue),
            Stmt::Return(x) => {
                let value = if let Some(x) = x { self.expr(*x)? } else { self.alloc(Data::None)? };
                return Ok(Flow::Return(value, span));
            }
            Stmt::Def(def) if def.decorators.is_empty() => {
                let name = def.name.text(self.cst);
                let value =
                    self.function(name, Body::Def(id), &def.parameters, def.return_annotation())?;
                self.bind(name, value)?;
            }
            Stmt::Def(def) if self.run.job.enabled => {
                let role = self.decorator(id, def)?;
                let name = def.name.text(self.cst);
                let value =
                    self.function(name, Body::Def(id), &def.parameters, def.return_annotation())?;
                self.decorate(value, role, id)?;
                self.bind(name, value)?;
            }
            Stmt::Class { name, bases, body, .. } => {
                self.define_class(id, name.text(self.cst), bases, body)?;
            }
            _ => return Err(EvalError::NotImplemented("decorated definition")),
        }
        Ok(Flow::Next)
    }

    fn assign(
        &mut self,
        target: ExprId,
        value: Id,
        origin: Option<ExprId>,
        span: Span,
        capture: bool,
    ) -> Result<()> {
        let _depth = self.run.budget.enter()?;
        self.with_roots(|vm| {
            vm.root_temp(value);
            let target_id = ungroup_id(vm.ast, target);
            let (site, assigned) = match &vm.ast.expression(target_id).kind {
                Expr::Name(name) => {
                    let target_span = name.span;
                    let name = name.text(vm.cst);
                    let slot = vm.target_slot(target_id, name)?;
                    let value = if let Some(ty) = vm.run.envs[vm.env].type_at(slot).cloned() {
                        vm.check_type(&ty, value, origin).map_err(|e| {
                            with_e2_2_context(e, || format!("assignment to `{name}`"))
                        })?
                    } else {
                        value
                    };
                    vm.store_slot(slot, value);
                    (target_span, value)
                }
                Expr::Subscript(base, key) => {
                    let base = vm.expr(*base)?;
                    vm.root_temp(base);
                    let key = vm.expr(*key)?;
                    vm.root_temp(key);
                    let value = vm.write(base, key, value)?;
                    (vm.ast.expression(target).head.span, value)
                }
                Expr::Tuple(xs) | Expr::List(xs) => {
                    let items = vm.items(value)?;
                    if items.len() != xs.len() {
                        return Err(value_error());
                    }
                    for &v in &items {
                        vm.root_temp(v);
                    }
                    for (&x, v) in xs.iter().zip(items) {
                        vm.assign(x, v, None, span, capture)?;
                    }
                    return Ok(());
                }
                Expr::Attribute(base, name) => {
                    let base = vm.expr(*base)?;
                    vm.root_temp(base);
                    let value = vm.class_write(base, name.text(vm.cst), value, origin, span)?;
                    (vm.ast.expression(target).head.span, value)
                }
                _ => return Err(invalid()),
            };
            if capture {
                vm.capture_loop_slot(site, assigned)?;
            }
            Ok(())
        })
    }
    fn store_slot(&mut self, slot: usize, val: Id) {
        self.run.envs[self.env].slots[slot] = Some(val);
    }
    fn bind_slot(&mut self, slot: usize, value: Id) -> Result<()> {
        let value = if let Some(ty) = self.run.envs[self.env].type_at(slot).cloned() {
            self.check_type(&ty, value, None)?
        } else {
            value
        };
        self.store_slot(slot, value);
        Ok(())
    }
    fn bind_slot_named(&mut self, slot: usize, name: &str, value: Id) -> Result<()> {
        let value = if let Some(ty) = self.run.envs[self.env].type_at(slot).cloned() {
            self.check_type(&ty, value, None)
                .map_err(|e| with_e2_2_context(e, || format!("assignment to `{name}`")))?
        } else {
            value
        };
        self.store_slot(slot, value);
        Ok(())
    }
    fn bind(&mut self, name: &str, value: Id) -> Result<()> {
        let slot = self.slot_by_name(self.run.envs[self.env].scope, name)?;
        self.bind_slot(slot, value)
    }

    fn import(&mut self, import: &Import, caller: Loc) -> Result<()> {
        let Import::Load { path, symbols, .. } = import;
        let source = &self.program.source;
        let path = crate::assembly::canonical(literal(self.ast, *path)?, &source.module)
            .ok_or_else(|| error(codes::E4_1, "invalid load path"))?;
        let mut targets = Vec::new();
        for s in symbols {
            let requested = literal(self.ast, s.symbol)?;
            let target =
                self.run.dependencies.resolve(&source.root.0, &source.module, &path, requested)?;
            let key = (
                source.root.0.clone(),
                Some(source.module.clone()),
                path.clone(),
                requested.to_owned(),
            );
            Arc::make_mut(&mut self.run.dependencies).edges.insert(key, target.clone());
            targets.push(target);
        }
        // Decide all routes before touching any target. DFS order is the
        // first occurrence of each module, regardless of map key order.
        let mut loaded = BTreeMap::new();
        for (key, _) in &targets {
            if self.in_data_root
                && !self
                    .run
                    .config
                    .roots
                    .get(&key.0)
                    .is_some_and(|r| r.kind == crate::MountKind::Data)
            {
                return Err(error(
                    codes::E4_10,
                    format!(
                        "data root '{}' cannot load from non-data root '{}'",
                        source.root.0, key.0
                    ),
                )
                .at(|| caller.clone()));
            }
            if let std::collections::btree_map::Entry::Vacant(e) = loaded.entry(key) {
                e.insert(self.run.load(key, Some(caller.clone()))?);
            }
        }
        for (s, (key, name)) in symbols.iter().zip(&targets) {
            if s.local_name(self.resolution).is_none() {
                return Err(EvalError::Internal("missing load binding"));
            }
            let slot =
                s.slot(self.resolution).ok_or(EvalError::Internal("missing load slot"))?.index();
            let value = self.run.modules[loaded[key]]
                .exports
                .get(name)
                .ok_or_else(|| error(codes::E4_2, format!("module does not export {name}")))?;
            self.bind_slot(slot, *value)?;
        }
        Ok(())
    }

    fn check_pure_data_ast(&self) -> Result<()> {
        let root_id = &self.program.source.root.0;
        let mut stack: Vec<&[StmtId]> = vec![self.ast.body()];
        while let Some(stmts) = stack.pop() {
            for &sid in stmts {
                let node = self.ast.statement(sid);
                match &node.kind {
                    Stmt::Def(def) => {
                        let name = def.name.text(self.cst);
                        let kind_label = if def.decorators.is_empty() {
                            "function definition"
                        } else {
                            "@cell/@entry definition"
                        };
                        return Err(error(
                            codes::E4_10,
                            format!(
                                "data root '{root_id}' forbids {kind_label} '{name}' (only pure data definitions are allowed)"
                            ),
                        )
                        .at(|| self.location(node.head.span)));
                    }
                    Stmt::Class { name, .. } => {
                        let cls_name = name.text(self.cst);
                        return Err(error(
                            codes::E4_10,
                            format!(
                                "data root '{root_id}' forbids class definition '{cls_name}' (only pure data definitions are allowed)"
                            ),
                        )
                        .at(|| self.location(node.head.span)));
                    }
                    Stmt::While { .. } => {
                        return Err(error(
                            codes::E4_10,
                            format!(
                                "data root '{root_id}' forbids while loops (only pure data definitions are allowed)"
                            ),
                        )
                        .at(|| self.location(node.head.span)));
                    }
                    Stmt::If { body, otherwise, .. } => {
                        stack.push(otherwise);
                        stack.push(body);
                    }
                    Stmt::For { body, otherwise, .. } => {
                        stack.push(otherwise);
                        stack.push(body);
                    }
                    _ => {}
                }
            }
        }
        for (_eid, expr_node) in self.ast.expressions() {
            if matches!(expr_node.kind, Expr::Lambda(..)) {
                return Err(error(
                    codes::E4_10,
                    format!(
                        "data root '{root_id}' forbids lambda expressions (only pure data definitions are allowed)"
                    ),
                )
                .at(|| self.location(expr_node.head.span)));
            }
        }
        Ok(())
    }

    fn check_pure_data_bindings(&self, env: usize) -> Result<()> {
        let root_id = &self.program.source.root.0;
        let frame = &self.run.envs[env];
        for (name, &slot) in &self.program.scope_slots[frame.scope.index()] {
            let Some(id) = frame.slots[slot] else {
                continue;
            };
            let mut seen = std::collections::BTreeSet::new();
            let mut pending = vec![id];
            while let Some(cur) = pending.pop() {
                if !seen.insert(cur) {
                    continue;
                }
                match self.data(cur) {
                    Data::None
                    | Data::Bool(_)
                    | Data::Int(_)
                    | Data::Num(_)
                    | Data::Str(_)
                    | Data::Bytes(_) => {}
                    Data::Pair(xs) => pending.extend(xs),
                    Data::Tuple(xs) | Data::List(xs) | Data::Set(xs) => pending.extend(xs),
                    Data::Dict(pairs) => {
                        for &(k, v) in pairs {
                            pending.push(k);
                            pending.push(v);
                        }
                    }
                    other => {
                        return Err(error(
                            codes::E4_10,
                            format!(
                                "data root '{root_id}' binding '{name}' must evaluate to pure data, got {}",
                                other.kind()
                            ),
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
