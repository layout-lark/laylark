use super::state::{Builder, R, View};
use super::{BindingKind, ScopeId, ScopeKind, ScopeOwner};
use crate::{Argument, Expr, ExprId, Parameter, StringPart};

impl<'a> Builder<'a> {
    pub(super) fn expression(&mut self, view: View<'a>, scope: ScopeId, id: ExprId) -> R<'a> {
        let node = view.ast.expression(id);
        let at = view.span(node.head.span);
        match &node.kind {
            Expr::Name(name) => self.read(view, scope, id, name.text(view.cst), at),
            Expr::None | Expr::Bool(_) | Expr::Number(_) | Expr::String(_) | Expr::Bytes(_) => {
                Ok(())
            }
            Expr::Group(inner)
            | Expr::Unary(_, inner)
            | Expr::Attribute(inner, _)
            | Expr::Star(inner) => self.expression(view, scope, *inner),
            Expr::Binary(_, left, right) | Expr::Subscript(left, right) => {
                self.expressions(view, scope, &[*left, *right])
            }
            Expr::Tuple(ids) | Expr::List(ids) | Expr::Logic(_, ids) => {
                self.expressions(view, scope, ids)
            }
            Expr::Dict(items) => {
                for key in items.iter().filter_map(|(key, _)| *key) {
                    self.expression(view, scope, key)?;
                }
                for &(_, value) in items {
                    self.expression(view, scope, value)?;
                }
                Ok(())
            }
            Expr::Compare(left, terms) => {
                self.expression(view, scope, *left)?;
                for &(_, right) in terms {
                    self.expression(view, scope, right)?;
                }
                Ok(())
            }
            Expr::Conditional { test, then, otherwise } => {
                self.expressions(view, scope, &[*test, *then, *otherwise])
            }
            Expr::Call { function, args } => {
                self.expression(view, scope, *function)?;
                self.arguments(view, scope, args)
            }
            Expr::Slice(a, b, c) => {
                for &part in [a, b, c].into_iter().flatten() {
                    self.expression(view, scope, part)?;
                }
                Ok(())
            }
            Expr::Lambda(params, body) => {
                self.defaults(view, scope, params)?;
                let owner = ScopeOwner::Expression(view.id, id);
                let lambda = self.scope(ScopeKind::Lambda, owner, Some(scope), at)?;
                self.parameters(view, lambda, params)?;
                self.in_scope(lambda, |b| b.expression(view, lambda, *body))
            }
            Expr::Comprehension { element, value, clauses } => {
                let first = clauses.first().expect("checked comprehension");
                self.expression(view, scope, first.iter)?;
                let owner = ScopeOwner::Expression(view.id, id);
                let comp = self.scope(ScopeKind::Comprehension, owner, Some(scope), at)?;
                self.in_scope(comp, |b| {
                    for (i, clause) in clauses.iter().enumerate() {
                        if i != 0 {
                            b.expression(view, comp, clause.iter)?;
                        }
                        b.target(view, comp, clause.target, BindingKind::Variable)?;
                        b.expressions(view, comp, &clause.filters)?;
                    }
                    b.expression(view, comp, *element)?;
                    if let Some(value) = value {
                        b.expression(view, comp, *value)?;
                    }
                    Ok(())
                })
            }
            Expr::Formatted(parts) => {
                for part in parts {
                    if let StringPart::Field(expr) = part {
                        self.expression(view, scope, *expr)?;
                    }
                }
                Ok(())
            }
            Expr::Excluded(_) if view.ast.is_ellipsis(id) => Ok(()),
            Expr::Excluded(_) => unreachable!("checked expression"),
        }
    }

    pub(super) fn expressions(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        exprs: &[ExprId],
    ) -> R<'a> {
        for &expr in exprs {
            self.expression(view, scope, expr)?;
        }
        Ok(())
    }

    pub(super) fn arguments(&mut self, view: View<'a>, scope: ScopeId, args: &[Argument]) -> R<'a> {
        // Match the diagnostic order of the reference parser's AST.
        for named in [false, true] {
            for arg in args {
                if matches!(arg, Argument::Named(..) | Argument::DoubleStar(_)) == named {
                    self.expression(view, scope, arg.value())?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn defaults(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        params: &[Parameter],
    ) -> R<'a> {
        for expr in params.iter().filter_map(|param| param.default) {
            self.expression(view, scope, expr)?;
        }
        Ok(())
    }

    pub(super) fn parameters(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        params: &'a [Parameter],
    ) -> R<'a> {
        for p in params {
            self.bind(view, scope, BindingKind::Parameter, p.name.text(view.cst), p.name.span)?;
        }
        Ok(())
    }
}
