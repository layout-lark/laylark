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
use std::{collections::BTreeMap, sync::Arc};
pub(crate) use types::Ty;

#[derive(Debug)]
pub(crate) struct Program {
    source: laylark_layout::CellSource,
    root: VPath,
    ast: Ast,
    cst: Cst,
    resolution: Resolution,
    lines: LineIndex,
    imports: BTreeMap<StmtId, usize>,
    named_calls: BTreeMap<u32, ExprId>,
}
impl Program {
    pub(crate) fn path(&self) -> &VPath {
        self.cst.source().path()
    }
    fn host_dir(&self) -> Option<VPath> {
        self.root.join(&self.source.module).ok()?.parent()
    }
}

// A function captures the lexical frame index, not the current contents.
// Frame edges are arena indices even when a closure captures its own slot.
pub(crate) struct Env {
    scope: ScopeId,
    class: Option<Id>,
    parent: Option<usize>,
    slots: Bindings,
    types: BTreeMap<String, Ty>,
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

fn invalid() -> EvalError {
    error(codes::E2_2, "invalid operand types")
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

fn ungroup(ast: &Ast, mut id: ExprId) -> &Expr {
    while let Expr::Group(inner) = ast.expression(id).kind {
        id = inner;
    }
    &ast.expression(id).kind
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
    if run.job.enabled {
        for (id, node) in ast.expressions() {
            if let Expr::Call { function, .. } = &node.kind
                && matches!(ungroup(&ast, *function), Expr::Name(_))
            {
                run.budget.reserve(32)?;
                named_calls.insert(node.head.span.start, id);
            }
        }
    }
    let program = Arc::new(Program {
        source,
        root: root.clone(),
        ast,
        cst,
        resolution,
        lines,
        imports,
        named_calls,
    });
    let env = run.envs.len();
    run.envs.push(Env {
        scope: ScopeId::MODULE,
        class: None,
        parent: None,
        slots: Bindings::new(),
        types: BTreeMap::new(),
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
    let globals = &vm.run.envs[env].slots;
    let exports: Bindings = vm
        .resolution
        .module_exports()
        .filter_map(|(_, name)| {
            let &id = globals.get(name)?;
            Some((name.to_owned(), id))
        })
        .collect();
    vm.run.loading = previous;
    Ok(Loaded { env, program: program.clone(), globals: globals.clone(), exports })
}

impl<'a, 'host> Engine<'a, 'host> {
    fn new(run: &'a mut Run<'host>, program: &'a Arc<Program>, env: usize) -> Self {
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
    fn child(&mut self, scope: ScopeId, parent: usize) -> Result<usize> {
        self.run.budget.reserve(128)?;
        let id = self.run.envs.len();
        self.run.envs.push(Env {
            scope,
            parent: Some(parent),
            class: None,
            slots: Bindings::new(),
            types: BTreeMap::new(),
        });
        Ok(id)
    }
    fn lookup(&self, id: ExprId, name: &str) -> Result<Id> {
        let owner = self
            .resolution
            .target_binding(self.tree, id)
            .ok_or(EvalError::Internal("missing lexical binding"))?
            .scope;
        let mut env = &self.run.envs[self.env];
        while env.scope != owner {
            if matches!(
                self.resolution.scopes[owner.index()].owner,
                laylark_syntax::ScopeOwner::Template(_)
            ) && env.slots.contains_key(name)
            {
                break;
            }
            env =
                &self.run.envs[env.parent.ok_or(EvalError::Internal("missing lexical parent"))?];
        }
        env.slots
            .get(name)
            .copied()
            .ok_or_else(|| error(codes::E3_2, format!("{name} used before assignment")))
    }
    fn data(&self, id: Id) -> &Data {
        &self.run.objects[id].data
    }

    /// Allocate a fresh, non-interned arena slot (for placeholders mutated in place).
    fn alloc_slot(&mut self, data: Data) -> Result<Id> {
        self.run.budget.reserve(64)?;
        let id = self.run.objects.len();
        self.run.objects.try_reserve(1).map_err(|_| limit("memory"))?;
        self.run.objects.push(Object { data, frozen: false, iterators: 0, tag: None });
        Ok(id)
    }

    fn alloc(&mut self, data: Data) -> Result<Id> {
        // Reuse immutable scalar/builtin singletons so tight placement loops do not
        // bloat the monotonic arena with duplicate None/bool/builtin/small-int objects.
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
                    && let Some(id) = self.run.intern.small_ints[(n + 16) as usize]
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
        let bytes = match &data {
            Data::Num(x) | Data::Int(x) => {
                if x.bit_size() > self.run.budget.limits.number_bits {
                    return Err(NumError::TooLarge.into());
                }
                2 * x.bit_size().div_ceil(8)
            }
            Data::Range { start, stop, step, .. } => {
                let bits = start.bit_size().max(stop.bit_size()).max(step.bit_size());
                if bits > self.run.budget.limits.number_bits {
                    return Err(NumError::TooLarge.into());
                }
                bits.div_ceil(8) * 4
            }
            Data::Str(s) | Data::Builtin(s) | Data::Method(_, s) | Data::Type(s) => s.len() as u64,
            Data::Bytes(b) => b.len() as u64,
            Data::Bound { member, .. } => member.len() as u64,
            _ => 0,
        };
        self.run.budget.reserve(64 + bytes)?;
        let id = self.run.objects.len();
        self.run.objects.try_reserve(1).map_err(|_| limit("memory"))?;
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
        self.run.objects.push(Object { data, frozen, iterators: 0, tag: None });
        match intern_key {
            Some(0) => self.run.intern.none = Some(id),
            Some(1) => self.run.intern.bools[0] = Some(id),
            Some(2) => self.run.intern.bools[1] = Some(id),
            Some(3) => {
                if let Data::Int(x) = &self.run.objects[id].data
                    && let Some(n) = x.to_i64()
                {
                    self.run.intern.small_ints[(n + 16) as usize] = Some(id);
                }
            }
            Some(4) => {
                if let Data::Builtin(s) = &self.run.objects[id].data {
                    self.run.intern.builtins.insert(s.clone(), id);
                }
            }
            Some(5) => {
                if let Data::Type(s) = &self.run.objects[id].data {
                    self.run.intern.types.insert(s.clone(), id);
                }
            }
            _ => {}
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
            let Expr::Name(name) = ungroup(self.ast, targets[0]) else {
                return Err(EvalError::Internal("annotated target"));
            };
            let name = name.text(self.cst);
            if *self.run.envs[self.env].types.entry(name.into()).or_insert_with(|| kind.clone())
                != kind
            {
                return Err(error(codes::E2_2, format!("conflicting annotation for {name}")));
            }
        }

        if let Some(&i) = self.program.imports.get(&id) {
            self.import(&self.ast.info().imports[i], self.location(span))?;
            return Ok(Flow::Next);
        }
        match stmt {
            Stmt::Marker | Stmt::Pass => {}
            Stmt::Expr(x) => {
                self.expr(*x)?;
            }
            Stmt::Assign(targets, rhs) => {
                if self.ast.member(id).is_some_and(|m| m.placeholder.is_some()) {
                    let Expr::Name(n) = ungroup(self.ast, targets[0]) else {
                        return Err(invalid());
                    };
                    let placeholder = self.alloc(Data::Abstract)?;
                    self.store(n.text(self.cst), placeholder)?;
                    return Ok(Flow::Next);
                }
                let value = self.expr(*rhs)?;
                for &target in targets {
                    self.assign(target, value, Some(*rhs), span, false)?;
                }
            }
            Stmt::AugAssign(op, target, rhs) => match ungroup(self.ast, *target) {
                Expr::Name(name) => {
                    let left = self.expr(*target)?;
                    let right = self.expr(*rhs)?;
                    let value = self.augment(op, left, right)?;
                    self.bind(name.text(self.cst), value)?;
                }
                Expr::Subscript(base, key) => {
                    let base = self.expr(*base)?;
                    let key = self.expr(*key)?;
                    let left = self.read(base, key)?;
                    let right = self.expr(*rhs)?;
                    let value = self.augment(op, left, right)?;
                    self.write(base, key, value)?;
                }
                Expr::Attribute(base, name) => {
                    let base = self.expr(*base)?;
                    let name = name.text(self.cst);
                    let left = self.get_attr(base, name)?;
                    let right = self.expr(*rhs)?;
                    let value = self.augment(op, left, right)?;
                    self.class_write(base, name, value, None, span)?;
                }
                _ => return Err(invalid()),
            },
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
                }
            }
            Stmt::For { target, iter, body, otherwise } => {
                let source = self.expr(*iter)?;
                let flow = self.iterating(source, |vm, items| {
                    for (index, value) in items.into_iter().enumerate() {
                        vm.run.budget.step()?;
                        let captured = vm.capture_iteration(index as u64)?;
                        vm.assign(*target, value, None, span, captured)?;
                        let flow = vm.block(body);
                        if captured && let Some(q) = &mut vm.run.job.query {
                            q.end_iteration();
                        }
                        match flow? {
                            Flow::Continue | Flow::Next => {}
                            f => return Ok(f),
                        }
                    }
                    Ok(Flow::Next)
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
        let (site, assigned) = match ungroup(self.ast, target) {
            Expr::Name(name) => {
                let target_span = name.span;
                let name = name.text(self.cst);
                let value = if let Some(ty) = self.run.envs[self.env].types.get(name).cloned() {
                    self.check_type(&ty, value, origin)?
                } else {
                    value
                };
                self.store(name, value)?;
                (target_span, value)
            }
            Expr::Subscript(base, key) => {
                let base = self.expr(*base)?;
                let key = self.expr(*key)?;
                let value = self.write(base, key, value)?;
                (self.ast.expression(target).head.span, value)
            }
            Expr::Tuple(xs) | Expr::List(xs) => {
                let items = self.items(value)?;
                if items.len() != xs.len() {
                    return Err(value_error());
                }
                for (&x, v) in xs.iter().zip(items) {
                    self.assign(x, v, None, span, capture)?;
                }
                return Ok(());
            }
            Expr::Attribute(base, name) => {
                let base = self.expr(*base)?;
                let value = self.class_write(base, name.text(self.cst), value, origin, span)?;
                (self.ast.expression(target).head.span, value)
            }
            _ => return Err(invalid()),
        };
        if capture {
            self.capture_loop_slot(site, assigned)?;
        }
        Ok(())
    }
    fn store(&mut self, name: &str, val: Id) -> Result<()> {
        let slots = &mut self.run.envs[self.env].slots;
        if let Some(slot) = slots.get_mut(name) {
            *slot = val;
        } else {
            self.run.budget.reserve(96 + name.len() as u64)?;
            slots.insert(name.into(), val);
        }
        Ok(())
    }
    fn bind(&mut self, name: &str, value: Id) -> Result<()> {
        let value = if let Some(ty) = self.run.envs[self.env].types.get(name).cloned() {
            self.check_type(&ty, value, None)?
        } else {
            value
        };
        self.store(name, value)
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
            let alias =
                s.local_name(self.resolution).ok_or(EvalError::Internal("missing load binding"))?;
            let value = self.run.modules[loaded[key]]
                .exports
                .get(name)
                .ok_or_else(|| error(codes::E4_2, format!("module does not export {name}")))?;
            self.bind(alias, *value)?;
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
        let slots = &self.run.envs[env].slots;
        for (name, &id) in slots {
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
