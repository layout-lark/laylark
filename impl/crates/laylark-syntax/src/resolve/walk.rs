use super::state::{Builder, R, View};
use super::{BindingKind, ScopeId, ScopeKind, ScopeOwner};
use crate::{Argument, Definition, Expr, ExprId, Import, Stmt, StmtId};

impl<'a> Builder<'a> {
    pub(super) fn module(&mut self, view: View<'a>) -> R<'a> {
        let scope = self.scope(
            ScopeKind::Module,
            ScopeOwner::Module,
            None,
            laylark_diag::Span { start: 0, end: 0 },
        )?;
        let mut body = view
            .ast
            .body()
            .iter()
            .copied()
            .skip_while(|&id| !matches!(view.ast.statement(id).kind, Stmt::Marker));
        body.next();
        let mut imports = view.ast.info().imports.iter().peekable();
        for id in body {
            let stmt = view.ast.statement(id);
            if imports.next_if(|Import::Load { statement, .. }| *statement == id).is_some() {
                let Stmt::Expr(call) = stmt.kind else { unreachable!("checked load") };
                let Expr::Call { args, .. } = &view.ast.expression(view.ast.ungroup(call)).kind
                else {
                    unreachable!("checked load")
                };
                for arg in &args[1..] {
                    let name = match arg {
                        Argument::Named(alias, _) => alias.text(view.cst),
                        _ => {
                            let node = view.ast.expression(view.ast.ungroup(arg.value()));
                            let Expr::String(name) = &node.kind else {
                                unreachable!("checked load")
                            };
                            name
                        }
                    };
                    if let Some(slot) =
                        self.bind(view, scope, BindingKind::Load, name, stmt.head.span)?
                    {
                        self.output.loads.push((arg.value(), slot));
                    }
                }
            } else {
                self.statement(view, scope, id)?;
            }
        }
        Ok(())
    }

    fn statements(&mut self, view: View<'a>, scope: ScopeId, ids: &[StmtId]) -> R<'a> {
        for &id in ids {
            self.statement(view, scope, id)?;
        }
        Ok(())
    }

    fn statement(&mut self, view: View<'a>, scope: ScopeId, id: StmtId) -> R<'a> {
        let node = view.ast.statement(id);
        match &node.kind {
            Stmt::Expr(expr) | Stmt::Return(Some(expr)) => self.expression(view, scope, *expr),
            Stmt::Assign(targets, value) => {
                self.annotation(view, scope, view.ast.assignment_annotation(id))?;
                let value = view.ast.ungroup(*value);
                self.expression(view, scope, value)?;
                for &target in targets {
                    self.target(view, scope, target, BindingKind::Variable)?;
                }
                Ok(())
            }
            Stmt::AugAssign(_, target, value) => {
                self.target(view, scope, *target, BindingKind::Variable)?;
                self.expression(view, scope, *value)
            }
            Stmt::If { test, body, otherwise } | Stmt::While { test, body, otherwise } => {
                self.expression(view, scope, *test)?;
                self.statements(view, scope, body)?;
                self.statements(view, scope, otherwise)
            }
            Stmt::For { target, iter, body, otherwise } => {
                self.expression(view, scope, *iter)?;
                self.target(view, scope, *target, BindingKind::Variable)?;
                self.statements(view, scope, body)?;
                self.statements(view, scope, otherwise)
            }
            Stmt::Def(def) => self.function(view, scope, id, def),
            Stmt::Class { name, bases, body, .. } => {
                let at = view.ast.definition_span(view.cst, id);
                self.bind(view, scope, BindingKind::Definition, name.text(view.cst), at)?;
                self.arguments(view, scope, bases)?;
                let class =
                    self.scope(ScopeKind::Class, ScopeOwner::Statement(id), Some(scope), at)?;
                self.definition_binding(class, scope, name.text(view.cst));
                self.statements(view, class, body)
            }
            Stmt::Marker | Stmt::Return(None) | Stmt::Pass | Stmt::Break | Stmt::Continue => Ok(()),
            Stmt::Excluded(_) => unreachable!("checked statement"),
        }
    }

    fn function(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        id: StmtId,
        def: &'a Definition,
    ) -> R<'a> {
        let at = view.ast.definition_span(view.cst, id);
        self.bind(view, scope, BindingKind::Definition, def.name.text(view.cst), at)?;
        for &decorator in &def.decorators {
            let Expr::Call { args, .. } = &view.ast.expression(view.ast.ungroup(decorator)).kind
            else {
                continue; // Bare class @cell has no arguments.
            };
            // Decorator spellings belong to the grammar. Only arguments are expressions.
            self.arguments(view, scope, args)?;
        }
        // Walk names in the defining scope, in signature order. This does
        // not evaluate defaults or check their values against annotations.
        for param in &def.parameters {
            self.annotation(view, scope, param.annotation())?;
            if let Some(default) = param.default {
                self.expression(view, scope, default)?;
            }
        }
        self.annotation(view, scope, def.return_annotation())?;
        let function =
            self.scope(ScopeKind::Function, ScopeOwner::Statement(id), Some(scope), at)?;
        self.definition_binding(function, scope, def.name.text(view.cst));
        self.parameters(view, function, &def.parameters)?;
        self.in_scope(function, |b| b.statements(view, function, &def.body))?;
        if let Some(fields) = self.templates.get(&id) {
            let count = fields.len();
            let template =
                self.scope(ScopeKind::Template, ScopeOwner::Template(id), Some(scope), at)?;
            self.parameters(view, template, &def.parameters)?;
            self.in_scope(template, |b| {
                for i in 0..count {
                    let (tree, root) = b.templates[&id][i];
                    b.expression(b.views[tree.index()], template, root)?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) fn target(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        id: ExprId,
        kind: BindingKind,
    ) -> R<'a> {
        let id = view.ast.ungroup(id);
        let node = view.ast.expression(id);
        match &node.kind {
            Expr::Name(name) => {
                let name = name.text(view.cst);
                self.bind(view, scope, kind, name, node.head.span)?;
                self.write(view, scope, id, name);
                Ok(())
            }
            Expr::Tuple(ids) | Expr::List(ids) => {
                for &id in ids {
                    self.target(view, scope, id, kind)?;
                }
                Ok(())
            }
            Expr::Attribute(base, name) => {
                let at = if view.anchor.is_some() { name.span } else { node.head.span };
                self.check_system(view, name.text(view.cst), at);
                self.expression(view, scope, *base)
            }
            Expr::Subscript(base, index) => self.expressions(view, scope, &[*base, *index]),
            _ => unreachable!("checked target"),
        }
    }
}
