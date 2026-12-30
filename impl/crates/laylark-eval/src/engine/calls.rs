//! Operand evaluation precedes signature binding and type checking (§3.4.2).
use super::*;
use laylark_syntax::{Parameter, ParameterKind as Kind};

#[derive(Debug, Clone, Copy)]
pub(super) enum Body {
    Def(StmtId),
    Lambda(ExprId),
}

#[derive(Debug, Clone)]
pub(super) struct Formal {
    pub(super) source: Option<ExprId>,
    pub(super) span: Span,
    pub(super) name: String,
    pub(super) slot: usize,
    pub(super) kind: Kind,
    pub(super) default: Option<Id>,
    pub(super) ty: Option<Ty>,
}

#[derive(Debug, Clone)]
pub(crate) struct Closure {
    pub(super) program: Arc<Program>,
    pub(super) parent: usize,
    pub(super) scope: ScopeId,
    tree: TreeId,
    pub(super) role: Role,
    pub(super) body: Body,
    pub(super) params: Vec<Formal>,
    pub(super) returns: Option<Ty>,
}

#[derive(Clone, Copy)]
struct Actual {
    id: Id,
    source: Option<ExprId>,
}
impl Actual {
    fn plain(id: Id) -> Self {
        Self { id, source: None }
    }
}

#[derive(Default)]
struct Arguments<'a> {
    positional: Vec<Actual>,
    named: Vec<(Cow<'a, str>, Actual)>,
}

impl<'a> Engine<'a, '_> {
    pub(super) fn function(
        &mut self,
        name: &str,
        body: Body,
        params: &[Parameter],
        returns: Option<ExprId>,
    ) -> Result<Id> {
        let scope = match body {
            Body::Def(id) => self.resolution.statement_scope(id),
            Body::Lambda(id) => self.resolution.tree(self.tree).expression_scope(id),
        }
        .ok_or(EvalError::Internal("missing function scope"))?;
        self.run.budget.reserve(128 + params.len() as u64 * 128)?;
        let mut formals = Vec::new();
        let mut defaults = Vec::new();
        self.with_roots(|vm| {
            for p in params {
                let ty = p.annotation().map(|x| vm.annotation(x)).transpose()?;
                let default = if let Some(x) = p.default {
                    vm.run.job.defaults += 1;
                    let result = vm.expr(x);
                    vm.run.job.defaults -= 1;
                    let mut id = result?;
                    if let Some(t) = &ty {
                        let param_name = p.name.text(vm.cst);
                        id = vm.check_type(t, id, Some(x)).map_err(|e| {
                            with_e2_2_context(e, || format!("default for parameter `{param_name}`"))
                                .at(|| vm.location(p.default_span(vm.ast).unwrap_or(p.name.span)))
                        })?;
                    }
                    vm.root_temp(id);
                    defaults.push(id);
                    Some(id)
                } else {
                    None
                };
                let p_name = p.name.text(vm.cst);
                let slot = vm.slot_by_name(scope, p_name)?;
                formals.push(Formal {
                    source: p.default,
                    span: p.default_span(vm.ast).unwrap_or(p.name.span),
                    name: p_name.into(),
                    slot,
                    kind: p.kind,
                    default,
                    ty,
                });
            }
            let returns = returns.map(|x| vm.annotation(x)).transpose()?;
            let closure = Arc::new(Closure {
                program: vm.program.clone(),
                parent: vm.env,
                scope,
                tree: vm.tree,
                role: Role::Plain,
                body,
                params: formals,
                returns,
            });
            vm.alloc(Data::Function(Box::new(crate::value::FunctionData {
                name: name.into(),
                defaults,
                closure,
            })))
        })
    }

    pub(super) fn call_expr_mode(
        &mut self,
        callee: Id,
        args: &'a [Argument],
        span: Span,
        discard: bool,
    ) -> Result<Id> {
        let builtin_name = match self.data(callee) {
            Data::Builtin(n) => Some(Arc::clone(n)),
            _ => None,
        };
        let restricted = builtin_name.as_deref().is_some_and(assertions::annotation);
        if restricted
            && builtin_name.as_deref().is_some_and(|n| n.starts_with("assert_"))
            && let Some(active) = self.run.job.active.last_mut()
        {
            active
                .marks
                .executed
                .entry((self.cst.source().path().clone(), span.start))
                .or_default();
        }
        let outer = self.run.job.read_only_before;
        if restricted {
            self.run.job.read_only_before = Some(self.run.next_born);
        }
        // Stack fast path for simple builtin calls (no *args/**kwargs, <= 8 args):
        // avoids Vec<Actual>, Vec<Id>, Vec<(String, Id)>, and kwarg String heap allocations.
        if let Some(name) = builtin_name
            && args.len() <= 8
            && args.iter().all(|a| matches!(a, Argument::Positional(_) | Argument::Named(..)))
        {
            return self.with_roots(|vm| {
                let eval_res = (|| -> Result<([Id; 8], usize, [Kw<'_>; 8], usize)> {
                    let mut pos = [0usize; 8];
                    let mut pos_len = 0usize;
                    let mut kw: [Kw<'_>; 8] = [const { (Cow::Borrowed(""), 0) }; 8];
                    let mut kw_len = 0usize;
                    let cst = vm.cst;
                    for arg in args {
                        let id = vm.expr(arg.value())?;
                        vm.root_temp(id);
                        match arg {
                            Argument::Positional(_) => {
                                pos[pos_len] = id;
                                pos_len += 1;
                            }
                            Argument::Named(n, _) => {
                                kw[kw_len] = (Cow::Borrowed(n.text(cst)), id);
                                kw_len += 1;
                            }
                            Argument::Star(_) | Argument::DoubleStar(_) => unreachable!(),
                        }
                    }
                    Ok((pos, pos_len, kw, kw_len))
                })();
                vm.run.job.read_only_before = outer;
                let (pos, pos_len, kw, kw_len) = eval_res?;
                vm.run.budget.step()?;
                for i in 1..kw_len {
                    for j in 0..i {
                        if kw[j].0 == kw[i].0 {
                            return Err(signature());
                        }
                    }
                }
                vm.builtin_mode(&name, &pos[..pos_len], &kw[..kw_len], span, discard)
            });
        }
        self.with_roots(|vm| {
            let args = vm.actuals(args);
            vm.run.job.read_only_before = outer;
            vm.invoke_mode(callee, args?, span, discard)
        })
    }
    fn actuals(&mut self, args: &'a [Argument]) -> Result<Arguments<'a>> {
        let mut actual = Arguments::default();
        let cst = self.cst;
        for arg in args {
            let id = self.expr(arg.value())?;
            self.root_temp(id);
            let value = Actual { id, source: Some(arg.value()) };
            match arg {
                Argument::Positional(_) => actual.positional.push(value),
                Argument::Named(n, _) => actual.named.push((Cow::Borrowed(n.text(cst)), value)),
                Argument::Star(_) => {
                    let items = self.items(id)?;
                    self.run.budget.reserve(items.len() as u64 * 24)?;
                    for &item in &items {
                        self.root_temp(item);
                    }
                    actual.positional.extend(items.into_iter().map(Actual::plain));
                }
                Argument::DoubleStar(_) => {
                    let Data::Dict(entries) = self.data(id) else {
                        return Err(invalid_msg(format!(
                            "**kwargs mapping must be dict, got {}",
                            type_name(self.data(id).kind())
                        )));
                    };
                    let count = entries.len();
                    self.run.budget.reserve(count as u64 * 64)?;
                    for i in 0..count {
                        let Data::Dict(entries) = self.data(id) else { return Err(invalid()) };
                        let (key, v) = entries[i];
                        self.resolve_entry(v)?;
                        self.root_temp(v);
                        let Data::Str(s) = self.data(key) else {
                            return Err(invalid_msg(format!(
                                "**kwargs keys must be str, got {}",
                                type_name(self.data(key).kind())
                            )));
                        };
                        let len = s.len();
                        self.run.budget.reserve(len as u64)?;
                        actual
                            .named
                            .push((Cow::Owned(self.string(key)?.to_owned()), Actual::plain(v)));
                    }
                }
            }
        }
        Ok(actual)
    }

    pub(super) fn initialize_class(&mut self, closure: Arc<Closure>, receiver: Id) -> Result<()> {
        self.run.budget.step()?;
        let args = Arguments { positional: vec![Actual::plain(receiver)], named: Vec::new() };
        self.user_call(closure, args, None)?;
        Ok(())
    }

    pub(super) fn callback(&mut self, callee: Id, item: Id, span: Span) -> Result<Id> {
        self.invoke(
            callee,
            Arguments { positional: vec![Actual::plain(item)], named: Vec::new() },
            span,
        )
    }

    pub(super) fn entry_call(&mut self, f: Arc<Closure>) -> Result<Id> {
        self.user_call(f, Arguments::default(), None)
    }
    pub(super) fn direct(
        &mut self,
        id: Id,
        pos: Vec<Id>,
        kw: Vec<(String, Id)>,
        span: Span,
    ) -> Result<Id> {
        self.invoke(
            id,
            Arguments {
                positional: pos.into_iter().map(Actual::plain).collect(),
                named: kw.into_iter().map(|(k, v)| (Cow::Owned(k), Actual::plain(v))).collect(),
            },
            span,
        )
    }
    fn invoke(&mut self, callee: Id, args: Arguments<'_>, span: Span) -> Result<Id> {
        self.invoke_mode(callee, args, span, false)
    }

    fn invoke_mode(
        &mut self,
        callee: Id,
        mut args: Arguments<'_>,
        span: Span,
        discard: bool,
    ) -> Result<Id> {
        self.run.budget.step()?;
        if args.named.len() <= 8 {
            for i in 1..args.named.len() {
                for j in 0..i {
                    if args.named[j].0 == args.named[i].0 {
                        return Err(signature());
                    }
                }
            }
        } else {
            let mut keys = std::collections::BTreeSet::new();
            for (key, _) in &args.named {
                if !keys.insert(key.as_ref()) {
                    return Err(signature());
                }
            }
        }
        let original = callee;
        let callee =
            if let Some((receiver, target)) = self.data(callee).bound_target(&self.run.objects) {
                args.positional.insert(0, Actual::plain(receiver));
                target
            } else {
                callee
            };
        if let Data::Function(f) = self.data(callee) {
            if let Some(gates) = self.run.job.gates.get(&original) {
                check_gate(gates, &f.closure, &args)?
            }
            let name = f.name.clone();
            let closure = f.closure.clone();
            let site = self.location(span);
            let trace = self.run.job.grid.is_some() && matches!(closure.role, Role::Plain);
            if trace {
                self.run.job.frames.push(laylark_diag::Frame::new(name, Some(site.clone())))
            }
            let result = self.user_call(closure, args, Some(site)).map_err(|mut e| {
                if trace
                    && let EvalError::Diagnostic(d) = &mut e
                    && d.context.is_none()
                {
                    d.context = Some(self.run.job.context())
                }
                e
            });
            if trace {
                self.run.job.frames.pop();
            }
            return result;
        }
        let positional: Vec<_> = args.positional.into_iter().map(|x| x.id).collect();
        let named: Vec<_> = args.named.into_iter().map(|(k, x)| (k, x.id)).collect();
        match self.data(callee) {
            Data::Class(_) => Err(error(codes::E2_2, "Laylark classes cannot be instantiated")),
            Data::Builtin(name) => {
                let name = Arc::clone(name);
                self.builtin_mode(&name, &positional, &named, span, discard)
            }
            Data::Method(receiver, name) => {
                self.method(*receiver, &Arc::clone(name), &positional, &named, span)
            }
            Data::Constructor(t) => {
                if !named.is_empty() || positional.len() > 1 {
                    return Err(signature());
                }
                self.construct(&(**t).clone(), positional.first().copied())
            }
            _ => Err(error(codes::E2_2, "value is not callable")),
        }
    }

    fn user_call(
        &mut self,
        f: Arc<Closure>,
        mut args: Arguments<'_>,
        site: Option<Loc>,
    ) -> Result<Id> {
        let mut explicit = None;
        if matches!(f.role, Role::Entry(_)) && site.is_some() {
            return Err(error(codes::E5_5, "entry cannot be called"));
        }
        if matches!(f.role, Role::Cell(_)) {
            if self.run.job.grid.is_none() {
                return Err(error(codes::E3_7, "cell during loading"));
            }
            if let Some(i) = args.named.iter().position(|(n, _)| n == "name") {
                explicit = Some(args.named.remove(i).1.id)
            }
        }
        if let Role::Cell(meta) = &f.role {
            let bound = self.bind_slots(&f, args)?;
            let mut child = Engine::new(self.run, &f.program, f.parent);
            if f.tree != TreeId::MODULE {
                child.use_template_tree(f.tree)?;
            }
            return child.generate_cell(&f, meta, bound, explicit, site);
        }
        let env = self.bind_user(&f, args)?;
        let mut child = Engine::new(self.run, &f.program, env);
        if f.tree != TreeId::MODULE {
            child.use_template_tree(f.tree)?;
        }
        let (value, at) = match f.body {
            Body::Def(id) => {
                let Stmt::Def(def) = &child.ast.statement(id).kind else {
                    return Err(EvalError::Internal("expected def"));
                };
                child.observe_sites(&def.body)?;
                match child.block(&def.body)? {
                    Flow::Return(value, span) => (value, span),
                    _ => (child.alloc(Data::None)?, child.ast.binding_span(child.cst, id)),
                }
            }
            Body::Lambda(id) => {
                let Expr::Lambda(_, body) = child.ast.expression(id).kind else {
                    return Err(EvalError::Internal("expected lambda"));
                };
                child.observe_lambda(body)?;
                (child.expr(body)?, child.ast.expression(body).head.span)
            }
        };
        if matches!(f.role, Role::Entry(_)) && !matches!(child.data(value), Data::None) {
            return Err(error(codes::E5_5, "entry returned a value").at(|| child.location(at)));
        }
        if let Some(t) = &f.returns {
            child.check_type(t, value, None).map_err(|e| {
                with_e2_2_context(e, || "return value".into()).at(|| child.location(at))
            })
        } else {
            Ok(value)
        }
    }

    // Binding temporaries do not live across a recursive body call.
    fn bind_slots(
        &mut self,
        f: &Closure,
        args: Arguments<'_>,
    ) -> Result<Vec<(usize, Id, Option<Ty>)>> {
        let transient = 96 * f.params.len() as u64;
        self.run.budget.reserve(transient)?;
        let res = self.bind_slots_inner(f, args);
        self.run.budget.release(transient);
        res
    }

    fn bind_slots_inner(
        &mut self,
        f: &Closure,
        args: Arguments<'_>,
    ) -> Result<Vec<(usize, Id, Option<Ty>)>> {
        let params = &f.params;
        let mut slots = vec![None; params.len()];
        let mut positional = args.positional.into_iter();
        let mut rest = None;
        let mut kwrest = None;
        for (i, p) in params.iter().enumerate() {
            match p.kind {
                Kind::Normal => slots[i] = positional.next(),
                Kind::VarArgs => rest = Some(i),
                Kind::VarKeywords => kwrest = Some(i),
                Kind::KeywordOnly => {}
            }
        }
        if rest.is_none() && positional.len() != 0 {
            return Err(signature());
        }
        let mut extras = Vec::new();
        for (key, v) in args.named {
            if let Some(i) = params
                .iter()
                .position(|p| matches!(p.kind, Kind::Normal | Kind::KeywordOnly) && p.name == key)
            {
                if slots[i].replace(v).is_some() {
                    return Err(signature());
                }
            } else if kwrest.is_some() {
                extras.push((key, v))
            } else {
                return Err(signature());
            }
        }
        for (slot, p) in slots.iter_mut().zip(params) {
            if slot.is_none() && matches!(p.kind, Kind::Normal | Kind::KeywordOnly) {
                *slot = Some(Actual::plain(p.default.ok_or_else(signature)?));
            }
        }
        // Keep the literal origin in the caller's tree through the last
        // binding error. Expansion and references deliberately break it.
        let mut bound = Vec::with_capacity(params.len());
        for (p, slot) in params.iter().zip(slots) {
            let mut ty = p.ty.clone();
            let checked = |vm: &mut Self, a: Actual| match &p.ty {
                Some(t) => vm
                    .check_type(t, a.id, a.source)
                    .map_err(|e| with_e2_2_context(e, || format!("parameter `{}`", p.name))),
                None => Ok(a.id),
            };
            let value = match p.kind {
                Kind::VarArgs => {
                    let items = positional
                        .by_ref()
                        .map(|a| checked(self, a))
                        .collect::<Result<Vec<_>>>()?;
                    ty = ty.map(Ty::variadic);
                    self.alloc(Data::tuple_from_vec(items))?
                }
                Kind::VarKeywords => {
                    let dict = self.alloc(Data::Dict(Vec::new()))?;
                    for (k, v) in extras.drain(..) {
                        let key = self.alloc(Data::Str(k.into_owned()))?;
                        let value = checked(self, v)?;
                        self.insert(dict, key, value, false)?;
                    }
                    ty = ty.map(Ty::keywords);
                    self.run.objects[dict].tag = ty.clone().map(Arc::new);
                    dict
                }
                _ => checked(self, slot.ok_or_else(signature)?)?,
            };
            bound.push((p.slot, value, ty));
        }
        Ok(bound)
    }

    fn bind_user(&mut self, f: &Closure, args: Arguments<'_>) -> Result<usize> {
        let bound = self.bind_slots(f, args)?;
        let env = self.child_in(&f.program, f.scope, f.parent)?;
        let frame = &mut self.run.envs[env];
        for (slot, value, ty) in bound {
            frame.slots[slot] = Some(value);
            if let Some(t) = ty {
                frame.set_type(&mut self.run.budget, slot, t)?;
            }
        }
        Ok(env)
    }
}

fn check_gate(gates: &[Arc<Closure>], target: &Closure, args: &Arguments<'_>) -> Result<()> {
    // Compatible public signatures are prefixes of the implementation.
    // A variadic public slot cannot expose an implementation-only option.
    if gates.is_empty() {
        return Ok(());
    }
    let public = |name: &str| {
        gates.iter().any(|g| {
            g.params
                .iter()
                .skip(1)
                .any(|p| p.name == name && matches!(p.kind, Kind::Normal | Kind::KeywordOnly))
        })
    };
    let var = |kind| gates.iter().any(|g| g.params.iter().any(|p| p.kind == kind));
    let normals = |g: &Closure| g.params.iter().filter(|p| p.kind == Kind::Normal).count();
    let shared = gates.iter().map(|g| normals(g)).max().unwrap_or(0);
    if args.positional.len() > shared && (!var(Kind::VarArgs) || normals(target) > shared) {
        return Err(signature());
    }
    for (key, _) in &args.named {
        if matches!(target.role, Role::Cell(_)) && key == "name" {
            continue;
        }
        if !public(key.as_ref())
            && (!var(Kind::VarKeywords)
                || target
                    .params
                    .iter()
                    .any(|p| p.name == *key && matches!(p.kind, Kind::Normal | Kind::KeywordOnly)))
        {
            return Err(signature());
        }
    }
    Ok(())
}
