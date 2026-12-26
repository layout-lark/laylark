use super::*;
use crate::engine::calls::Formal;
use laylark_diag::{Code, Diagnostic, ErrorCode};
use laylark_syntax::ParameterKind as Kind;

impl Engine<'_, '_> {
    pub(super) fn finalize(&mut self, id: Id, phase: Phase) -> Result<()> {
        let class = self.class(id);
        let count = class.mro.len();
        match phase {
            Phase::Initialize => {
                if !class.abstract_ {
                    for i in 0..count {
                        let base = self.class(self.class(id).mro[i]);
                        if let Some(init) = base.own.get(&base.name)
                            && let Data::Function { closure, .. } = self.data(init.raw)
                            && closure.role.bind_receiver()
                        {
                            self.initialize_class(closure.clone(), id)?;
                        }
                    }
                    self.run.objects[id].frozen = true;
                }
                return Ok(());
            }
            Phase::Complete if class.abstract_ => return Ok(()),
            Phase::Defaults => return self.defaults(id),
            _ => {}
        }
        // One list of declarations per name, in C3 order. No lookup can
        // select a later concrete implementation over an earlier placeholder.
        let mut members = BTreeMap::<String, Vec<Id>>::new();
        for i in 0..count {
            self.run.budget.step()?;
            let base = self.class(id).mro[i];
            let Data::Class(c) = &self.run.objects[base].data else { return Err(invalid()) };
            for name in c.own.keys() {
                self.run.budget.step()?;
                self.run.budget.reserve(96 + name.len() as u64)?;
                members.entry(name.clone()).or_default().push(base);
            }
        }
        for (name, mut chain) in members {
            let owner = chain[0];
            let member = &self.class(owner).own[&name];
            if matches!(phase, Phase::Complete) {
                self.require(id, &name, owner, member)?;
                continue;
            }
            let raw = member.raw;
            if matches!(phase, Phase::Attributes)
                && owner == id
                && let Data::Function { closure, .. } = self.data(raw)
                && closure.role.bind_receiver()
                && let Some(p) = closure.params.first()
                && p.kind == Kind::Normal
                && let Some(ty) = p.ty.clone()
            {
                let loc = member.loc.clone();
                self.check_type(&ty, id, None).map_err(|e| e.at(|| loc))?;
            }
            // render_pin has its own contract in §18.1.7.
            if name == self.class(owner).name
                || (name == "render_pin" && self.class(id).mro.contains(&self.base_tech()?))
            {
                continue;
            }
            chain.retain(|&base| base != owner && self.class(base).name != name);
            if chain.is_empty() {
                continue;
            }
            if matches!(phase, Phase::Attributes) {
                self.attributes(id, &name, owner, &chain)?;
            } else if let Some(closure) = self.override_callable(raw) {
                let size = closure.params.len() as u64;
                self.run.budget.reserve(256 + size * 128)?;
                let Data::Function { closure, name: function, .. } = self.data(raw) else {
                    return Err(invalid());
                };
                let mut effective = (**closure).clone();
                let function = function.clone();
                for base in chain {
                    let parent = self.class(base);
                    let target =
                        parent.effective.get(&name).copied().unwrap_or(parent.own[&name].raw);
                    let Data::Function { closure, .. } = self.data(target) else {
                        return Err(invalid());
                    };
                    if let Err(reason) = self.signature(&mut effective, closure) {
                        return Err(self.conflict(codes::E3_13, id, &name, owner, base, &reason));
                    }
                }
                let defaults = effective.params.iter().filter_map(|p| p.default).collect();
                let copy = self.alloc(Data::Function {
                    name: function,
                    defaults,
                    closure: Arc::new(effective),
                })?;
                self.class_mut(id).effective.insert(name, copy);
            }
        }
        Ok(())
    }

    fn conflict(
        &self,
        code: ErrorCode,
        id: Id,
        name: &str,
        owner: Id,
        base: Id,
        reason: &str,
    ) -> EvalError {
        let class = self.class(id);
        let implementation = self.class(owner).own[name].loc.clone();
        let ancestor = self.class(base);
        let mut d = Diagnostic::error(
            code,
            format!("{}.{} vs {}.{}: {reason}", class.name, name, ancestor.name, name),
        );
        d.loc = Some(if id == owner {
            implementation
        } else {
            d = d.with_related(implementation, "effective member");
            class.loc.clone()
        });
        EvalError::Diagnostic(Box::new(
            d.with_related(ancestor.own[name].loc.clone(), "ancestor contract"),
        ))
    }

    // §3.7.3. A module cell never binds self, but its kind must be
    // compared with inherited methods in the signature phase.
    fn override_callable(&self, value: Id) -> Option<&Closure> {
        match self.data(value) {
            Data::Function { closure, .. } if !matches!(closure.role, Role::Entry(_)) => {
                Some(closure)
            }
            _ => None,
        }
    }

    fn attributes(&mut self, id: Id, name: &str, owner: Id, chain: &[Id]) -> Result<()> {
        let member = &self.class(owner).own[name];
        let raw = member.raw;
        let callable = self.override_callable(raw).is_some();
        let mut contracts = Vec::new();
        for &base in chain {
            let old = &self.class(base).own[name];
            if callable != self.override_callable(old.raw).is_some() {
                return Err(self.conflict(
                    codes::E2_2,
                    id,
                    name,
                    owner,
                    base,
                    "member kind changed",
                ));
            }
            if !callable && let Some(t) = &old.ty {
                if let Some(ty) = &member.ty
                    && !self.subtype(ty, t)
                {
                    return Err(self.conflict(
                        codes::E2_2,
                        id,
                        name,
                        owner,
                        base,
                        "incompatible attribute type",
                    ));
                }
                contracts.push((base, t.clone()));
            }
        }
        if member.placeholder {
            return Ok(());
        }
        let mut value = raw;
        // Recheck after promotion. Satisfying a later num contract must
        // not invalidate an earlier int contract.
        for pass in 0..2 {
            for (base, ty) in &contracts {
                match self.check_type(ty, value, None) {
                    Ok(v) if pass == 0 => value = v,
                    Ok(_) => {}
                    Err(EvalError::Diagnostic(d)) if d.code == Code::Error(codes::E2_2) => {
                        return Err(self.conflict(
                            codes::E2_2,
                            id,
                            name,
                            owner,
                            *base,
                            "attribute value violates contract",
                        ));
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        if value != raw {
            self.class_mut(id).effective.insert(name.into(), value);
        }
        Ok(())
    }

    fn subtype(&self, a: &Ty, b: &Ty) -> bool {
        if a == b {
            return true;
        }
        match (a, b) {
            (Ty::Union(xs), _) => xs.iter().all(|x| self.subtype(x, b)),
            (_, Ty::Union(xs)) => xs.iter().any(|x| self.subtype(a, x)),
            (Ty::Class(id), Ty::Class(base)) => self.class(*id).mro.contains(base),
            (_, Ty::Simple(_)) => {
                a.kind() == b.kind()
                    || matches!(
                        (a.kind(), b.kind()),
                        ("int", "num") | ("box" | "polygon" | "path" | "text" | "region", "Shape")
                    )
            }
            _ => false,
        }
    }

    fn format_signature(&self, closure: &Closure) -> String {
        let mut parts = Vec::with_capacity(closure.params.len() + 1);
        let has_varargs = closure.params.iter().any(|p| p.kind == Kind::VarArgs);
        let mut saw_kwonly = false;
        for p in &closure.params {
            if p.kind == Kind::KeywordOnly && !has_varargs && !saw_kwonly {
                parts.push("*".to_owned());
                saw_kwonly = true;
            }
            let mut item = match p.kind {
                Kind::Normal | Kind::KeywordOnly => p.name.clone(),
                Kind::VarArgs => format!("*{}", p.name),
                Kind::VarKeywords => format!("**{}", p.name),
            };
            if let Some(ty) = &p.ty {
                item.push_str(": ");
                item.push_str(&self.type_text(ty));
            }
            if p.default.is_some() {
                item.push_str(" = ...");
            }
            parts.push(item);
        }
        let prefix = match &closure.role {
            Role::Cell(_) => "@cell ",
            _ => "",
        };
        let mut out = format!("{prefix}({})", parts.join(", "));
        if let Some(ret) = &closure.returns {
            out.push_str(" -> ");
            out.push_str(&self.type_text(ret));
        }
        out
    }

    fn check_signature(
        &self,
        child: &Closure,
        parent: &Closure,
    ) -> std::result::Result<(), String> {
        if !child.role.compatible(&parent.role) {
            return Err(format!(
                "method kind mismatch: base declares {}, override declares {}",
                role_kind(&parent.role),
                role_kind(&child.role)
            ));
        }
        if !matches!(child.params.first().map(|p| p.kind), Some(Kind::Normal | Kind::VarArgs)) {
            return Err("missing receiver parameter (expected leading 'self' or '*args')".into());
        }
        let child_users = &child.params[receiver_slots(&child.params)..];
        let parent_users = &parent.params[receiver_slots(&parent.params)..];
        for kind in [Kind::Normal, Kind::KeywordOnly, Kind::VarArgs, Kind::VarKeywords] {
            let kind_label = match kind {
                Kind::Normal => "positional",
                Kind::KeywordOnly => "keyword-only",
                Kind::VarArgs => "variadic",
                Kind::VarKeywords => "variadic keyword",
            };
            let mut new = child_users.iter().filter(|p| p.kind == kind);
            for (idx, p) in parent_users.iter().filter(|p| p.kind == kind).enumerate() {
                let Some(q) = new.next() else {
                    if matches!(kind, Kind::Normal | Kind::KeywordOnly)
                        && let Some(moved) = child_users.iter().find(|c| {
                            matches!(c.kind, Kind::Normal | Kind::KeywordOnly) && c.name == p.name
                        })
                    {
                        let other_kind =
                            if moved.kind == Kind::Normal { "positional" } else { "keyword-only" };
                        return Err(format!(
                            "missing {kind_label} parameter '{}' (declared as {other_kind} parameter in override)",
                            p.name
                        ));
                    }
                    return Err(match kind {
                        Kind::Normal | Kind::KeywordOnly => {
                            format!("missing {kind_label} parameter '{}'", p.name)
                        }
                        Kind::VarArgs => format!("missing variadic parameter '*{}'", p.name),
                        Kind::VarKeywords => {
                            format!("missing variadic keyword parameter '**{}'", p.name)
                        }
                    });
                };
                if matches!(kind, Kind::Normal | Kind::KeywordOnly) && p.name != q.name {
                    let pos = idx + 1;
                    let in_child = child_users.iter().any(|c| c.kind == kind && c.name == p.name);
                    let q_later_in_parent = parent_users
                        .iter()
                        .filter(|x| x.kind == kind)
                        .skip(idx + 1)
                        .any(|x| x.name == q.name);
                    if in_child {
                        return Err(format!(
                            "parameter order changed at {kind_label} parameter #{pos}: expected '{}', got '{}'",
                            p.name, q.name
                        ));
                    } else if q_later_in_parent {
                        return Err(format!(
                            "missing {kind_label} parameter '{}' before '{}' (at {kind_label} parameter #{pos}: expected '{}', got '{}')",
                            p.name, q.name, p.name, q.name
                        ));
                    } else {
                        return Err(format!(
                            "parameter renamed at {kind_label} parameter #{pos}: expected '{}', got '{}'",
                            p.name, q.name
                        ));
                    }
                }
                if p.default.is_some() != q.default.is_some() {
                    let display = param_label(kind, &p.name, &q.name);
                    return Err(if p.default.is_some() {
                        format!(
                            "parameter '{display}' optionality changed: optional in base (has default), required in override (missing default)"
                        )
                    } else {
                        format!(
                            "parameter '{display}' optionality changed: required in base, optional in override (unexpected default)"
                        )
                    });
                }
                match (&p.ty, &q.ty) {
                    (_, None) => {}
                    (Some(t), Some(u)) if self.subtype(t, u) => {}
                    (None, Some(u)) => {
                        let display = param_label(kind, &p.name, &q.name);
                        return Err(format!(
                            "parameter '{display}' narrows type: untyped (any) in base, '{}' in override",
                            self.type_text(u)
                        ));
                    }
                    (Some(t), Some(u)) => {
                        let display = param_label(kind, &p.name, &q.name);
                        return Err(format!(
                            "parameter '{display}' has narrower or incompatible type: base accepts '{}', override requires '{}'",
                            self.type_text(t),
                            self.type_text(u)
                        ));
                    }
                }
            }
            if let Some(extra) = new.find(|p| p.default.is_none()) {
                return Err(match kind {
                    Kind::Normal | Kind::KeywordOnly => format!(
                        "extra required {kind_label} parameter '{}' (add a default value to make it optional)",
                        extra.name
                    ),
                    Kind::VarArgs => format!(
                        "unexpected variadic parameter '*{}' not present in base signature",
                        extra.name
                    ),
                    Kind::VarKeywords => format!(
                        "unexpected variadic keyword parameter '**{}' not present in base signature",
                        extra.name
                    ),
                });
            }
        }
        if let (Some(t), Some(u)) = (&child.returns, &parent.returns)
            && !self.subtype(t, u)
        {
            return Err(format!(
                "incompatible return type: override returns '{}', which is not a subtype of base return type '{}'",
                self.type_text(t),
                self.type_text(u)
            ));
        }
        Ok(())
    }

    fn signature(&self, child: &mut Closure, parent: &Closure) -> std::result::Result<(), String> {
        if let Err(detail) = self.check_signature(child, parent) {
            return Err(format!(
                "{detail} [override: {}; base: {}]",
                self.format_signature(child),
                self.format_signature(parent)
            ));
        }
        for kind in [Kind::Normal, Kind::KeywordOnly, Kind::VarArgs, Kind::VarKeywords] {
            let mut new = users(&mut child.params).iter_mut().filter(|p| p.kind == kind);
            let start = receiver_slots(&parent.params);
            for p in parent.params[start..].iter().filter(|p| p.kind == kind) {
                if let Some(q) = new.next()
                    && q.ty.is_none()
                {
                    q.ty = p.ty.clone();
                }
            }
        }
        if child.returns.is_none() {
            child.returns = parent.returns.clone();
        }
        Ok(())
    }

    fn defaults(&mut self, id: Id) -> Result<()> {
        let targets: Vec<_> =
            self.class(id).effective.iter().map(|(name, &v)| (name.clone(), v)).collect();
        for (name, target) in targets {
            let Data::Function { closure, .. } = self.data(target) else { continue };
            let (program, parent) = (closure.program.clone(), closure.parent);
            let (_, member) = self.find_member(id, &name).ok_or_else(invalid)?;
            let Data::Function { closure: original, .. } = self.data(member.raw) else {
                return Err(invalid());
            };
            let original = original.clone();
            let mut values = Vec::new();
            for (i, p) in original.params.iter().enumerate() {
                let Data::Function { closure, .. } = self.data(target) else {
                    return Err(invalid());
                };
                if p.ty.is_none()
                    && let Some(default) = p.default
                    && let Some(t) = closure.params[i].ty.clone()
                {
                    let mut vm = Engine::new(self.run, &program, parent);
                    let value = vm
                        .check_type(&t, default, p.source)
                        .map_err(|e| e.at(|| vm.location(p.span)))?;
                    values.push((i, value));
                }
            }
            let Data::Function { closure, defaults, .. } = &mut self.run.objects[target].data
            else {
                return Err(invalid());
            };
            let f = Arc::make_mut(closure);
            for (i, value) in values {
                f.params[i].default = Some(value);
            }
            *defaults = f.params.iter().filter_map(|p| p.default).collect();
        }
        Ok(())
    }
}

fn role_kind(role: &Role) -> &'static str {
    match role {
        Role::Plain => "method",
        Role::Cell(_) if role.bind_receiver() => "in-class @cell method",
        Role::Cell(_) => "module-level @cell",
        Role::Entry(_) => "@entry function",
    }
}

fn param_label(kind: Kind, parent_name: &str, child_name: &str) -> String {
    match kind {
        Kind::VarArgs => format!("*{child_name}"),
        Kind::VarKeywords => format!("**{child_name}"),
        _ => parent_name.to_owned(),
    }
}

fn receiver_slots(params: &[Formal]) -> usize {
    usize::from(params.first().is_some_and(|p| p.kind == Kind::Normal))
}

fn users(params: &mut [Formal]) -> &mut [Formal] {
    let start = receiver_slots(params);
    &mut params[start..]
}
