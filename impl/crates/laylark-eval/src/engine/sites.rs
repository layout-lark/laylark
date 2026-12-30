//! Discover unexecuted sites only in entered functions. Resolve aliases in
//! statement order, joining only bindings common to both unknown branches.
use super::*;
use delivery::{loc, obj, text};
use laylark_evidence::Value as V;

type Aliases = BTreeMap<String, String>;
impl Engine<'_, '_> {
    pub(super) fn observe_sites(&mut self, body: &[StmtId]) -> Result<()> {
        if self.run.job.active.is_empty() || self.run.job.light_trace {
            return Ok(());
        }
        self.scan_sites(body, &mut Aliases::new())
    }
    pub(super) fn observe_lambda(&mut self, body: ExprId) -> Result<()> {
        if self.run.job.active.is_empty() || self.run.job.light_trace {
            return Ok(());
        }
        self.observe_span(self.ast.expression(body).head.span, &Aliases::new())
    }
    fn scan_sites(&mut self, body: &[StmtId], aliases: &mut Aliases) -> Result<()> {
        let _depth = self.run.budget.enter()?;
        for &id in body {
            let stmt = self.ast.statement(id);
            match &stmt.kind {
                Stmt::Def(d) => {
                    aliases.remove(d.name.text(self.cst));
                }
                Stmt::Class { name, .. } => {
                    aliases.remove(name.text(self.cst));
                }
                Stmt::If { test, body, otherwise } => {
                    self.observe_span(self.ast.expression(*test).head.span, aliases)?;
                    let mut no = aliases.clone();
                    self.scan_sites(body, aliases)?;
                    self.scan_sites(otherwise, &mut no)?;
                    match ungroup(self.ast, *test) {
                        Expr::Bool(true) => {}
                        Expr::Bool(false) => *aliases = no,
                        _ => aliases.retain(|k, v| no.get(k) == Some(v)),
                    }
                }
                Stmt::For { iter, body, otherwise, .. }
                | Stmt::While { test: iter, body, otherwise } => {
                    self.observe_span(self.ast.expression(*iter).head.span, aliases)?;
                    self.forget_loop_writes(id, aliases);
                    let mut inner = aliases.clone();
                    self.scan_sites(body, &mut inner)?;
                    aliases.retain(|k, v| inner.get(k) == Some(v));
                    self.scan_sites(otherwise, aliases)?;
                }
                _ => {
                    self.observe_span(stmt.head.span, aliases)?;
                    let (targets, rhs) = match &stmt.kind {
                        Stmt::Assign(targets, rhs) => (targets.as_ref(), Some(*rhs)),
                        Stmt::AugAssign(_, target, _) => (std::slice::from_ref(target), None),
                        _ => continue,
                    };
                    let alias = rhs.and_then(|x| self.assertion_name(x, aliases));
                    for &target in targets {
                        if let Expr::Name(t) = ungroup(self.ast, target) {
                            let name = t.text(self.cst);
                            aliases.remove(name);
                            if let Some(a) = &alias {
                                aliases.insert(name.into(), a.clone());
                            }
                        } else {
                            self.forget_targets(vec![target], aliases);
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn forget_loop_writes(&self, id: StmtId, aliases: &mut Aliases) {
        let mut pending = vec![id];
        let mut targets = vec![];
        while let Some(id) = pending.pop() {
            match &self.ast.statement(id).kind {
                Stmt::Def(d) => {
                    aliases.remove(d.name.text(self.cst));
                }
                Stmt::Class { name, .. } => {
                    aliases.remove(name.text(self.cst));
                }
                Stmt::For { target, body, otherwise, .. } => {
                    targets.push(*target);
                    pending.extend(body.iter().chain(otherwise.iter()));
                }
                Stmt::While { body, otherwise, .. } | Stmt::If { body, otherwise, .. } => {
                    pending.extend(body.iter().chain(otherwise.iter()))
                }
                Stmt::Assign(xs, _) => targets.extend(xs.iter()),
                Stmt::AugAssign(_, x, _) => targets.push(*x),
                _ => {}
            }
        }
        self.forget_targets(targets, aliases);
    }
    fn forget_targets(&self, mut targets: Vec<ExprId>, aliases: &mut Aliases) {
        while let Some(id) = targets.pop() {
            match ungroup(self.ast, id) {
                Expr::Name(n) => {
                    aliases.remove(n.text(self.cst));
                }
                Expr::List(xs) | Expr::Tuple(xs) => targets.extend(xs.iter()),
                Expr::Star(target) => targets.push(*target),
                _ => {}
            }
        }
    }
    fn assertion_name(&self, id: ExprId, aliases: &Aliases) -> Option<String> {
        let Expr::Name(n) = ungroup(self.ast, id) else { return None };
        let name = n.text(self.cst);
        let value = match self.resolution.tree(self.tree).reference(id) {
            Some(laylark_syntax::Reference::Predeclared(_)) => name,
            // The first iterable belongs to the enclosing scope. Comprehension
            // targets and captures have their own lexical binding environment.
            Some(laylark_syntax::Reference::Local(_)) => {
                if self.resolution.tree(self.tree).name_scope(id)
                    != Some(self.run.envs[self.env].scope)
                {
                    return None;
                }
                aliases.get(name)?.as_str()
            }
            Some(laylark_syntax::Reference::Captured(_)) => return None,
            _ => match self.data(self.module_slot(name).ok()?) {
                Data::Builtin(n) => n,
                _ => return None,
            },
        };
        value.starts_with("assert_").then(|| value.into())
    }
    fn observe_span(&mut self, range: Span, aliases: &Aliases) -> Result<()> {
        let scope = self.run.envs[self.env].scope;
        for (_, id) in self.program.named_calls.range(range.start..range.end) {
            let node = self.ast.expression(*id);
            let span = node.head.span;
            let Expr::Call { function, args } = &node.kind else { continue };
            let tree = self.resolution.tree(self.tree);
            let mut owner = tree.name_scope(*function);
            while let Some(s) = owner
                && self.resolution.scopes[s.index()].kind
                    == laylark_syntax::ScopeKind::Comprehension
            {
                owner = self.resolution.scopes[s.index()].parent;
            }
            if owner != Some(scope) {
                continue;
            }
            let Some(name) = self.assertion_name(*function, aliases) else { continue };
            let Some(cls) = name.strip_prefix("assert_") else { continue };
            let key = (self.cst.source().path().clone(), span.start);
            if self.run.job.active.last().is_some_and(|ac| ac.marks.candidates.contains_key(&key)) {
                continue;
            }
            let label = args.iter().find_map(|a| {
                if let Argument::Named(k, x) = a
                    && k.text(self.cst) == "name"
                    && let Expr::String(s) = ungroup(self.ast, *x)
                {
                    Some(s.as_ref())
                } else {
                    None
                }
            });
            // The site key shares its VPath. The evidence row owns its strings.
            let site = self.location(span);
            let file_len = site.path().map_or(0, |p| p.rel().len());
            let bytes = [label.map_or(0, str::len), cls.len(), file_len]
                .into_iter()
                .try_fold(256u64, |n, len| n.checked_add(len as u64))
                .ok_or_else(|| limit("memory"))?;
            self.run.budget.reserve(bytes)?;
            let row = obj([
                ("cls", text(cls)),
                ("loc", loc(&site)),
                ("name", label.map_or(V::Null, text)),
            ]);
            self.run
                .job
                .active
                .last_mut()
                .ok_or_else(domain::phase)?
                .marks
                .candidates
                .insert(key, row);
        }
        Ok(())
    }
}
