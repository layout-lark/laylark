use std::collections::{BTreeMap, BTreeSet};

use super::*;

/// A declaration site, independent of inheritance, overrides and the call receiver.
#[derive(Clone, Copy, Debug)]
pub struct Member {
    pub owner: StmtId,
    pub cell: bool,
    pub placeholder: Option<ExprId>,
}

#[derive(Default, Debug)]
pub(crate) struct Review {
    pub(crate) assignments: BTreeMap<StmtId, ExprId>,
    pub(crate) ellipses: BTreeSet<u32>,
    members: BTreeMap<StmtId, Member>,
    placeholders: BTreeSet<u32>,
}

impl Parameter {
    /// Keep this location beside the once-evaluated default, including when
    /// the effective parameter type is inherited later at class completion.
    pub fn default_span(&self, ast: &Ast) -> Option<Span> {
        Some(ast.expression(ast.ungroup(self.default?)).head.span)
    }

    pub fn annotation(&self) -> Option<ExprId> {
        self.annotation
    }
}

impl Definition {
    pub fn return_annotation(&self) -> Option<ExprId> {
        self.return_annotation
    }
}

impl Ast {
    /// All checked trees now use I-09 v2. See [`Self::language_version`] for the marker.
    pub fn is_v2(&self) -> bool {
        true
    }

    /// Language version of the checked source, independent of the I-09 revision.
    pub fn language_version(&self) -> (u32, u32) {
        (0, 2)
    }

    pub fn assignment_annotation(&self, id: StmtId) -> Option<ExprId> {
        self.review.assignments.get(&id).copied()
    }

    /// The only excluded expression admitted by a checked v2 tree is the
    /// non-value marker in the second slot of tuple[T, ...].
    pub fn is_ellipsis(&self, id: ExprId) -> bool {
        self.review.ellipses.contains(&id.0)
    }

    pub fn is_abstract_class(&self, id: StmtId) -> bool {
        matches!(&self.statement(id).kind, Stmt::Class { decorators, .. } if !decorators.is_empty())
    }

    pub fn member(&self, id: StmtId) -> Option<Member> {
        self.review.members.get(&id).copied()
    }

    /// W15 saves this span at each effective write, including external C.m = f.
    /// Decorators belong to the statement head, outside the keyword location.
    pub fn binding_span(&self, cst: &Cst, id: StmtId) -> Span {
        match self.statement(id).kind {
            Stmt::Class { .. } | Stmt::Def(_) => self.definition_span(cst, id),
            _ => self.statement(id).head.span,
        }
    }

    pub(crate) fn placeholder(&self, id: ExprId) -> bool {
        self.review.placeholders.contains(&id.0)
    }

    pub(crate) fn index_members(&mut self, cst: &Cst) {
        let mut review = std::mem::take(&mut self.review);
        for &owner in self.body() {
            let Stmt::Class { name, body, decorators, .. } = &self.statement(owner).kind else {
                continue;
            };
            for &id in body.iter() {
                let (cell, value) = match &self.statement(id).kind {
                    Stmt::Assign(_, rhs) => (false, Some(*rhs)),
                    Stmt::Def(def) => {
                        let candidate = (def.name.text(cst) != name.text(cst))
                            .then(|| self.sole_expression(&def.body))
                            .flatten();
                        (!def.decorators.is_empty(), candidate)
                    }
                    _ => continue,
                };
                let placeholder = value.map(|v| self.ungroup(v)).filter(|&v| {
                    !decorators.is_empty() &&
                    matches!(&self.expression(v).kind, Expr::Name(n) if n.text(cst) == "ABSTRACT")
                });
                if let Some(expr) = placeholder {
                    review.placeholders.insert(expr.0);
                }
                review.members.insert(id, Member { owner, cell, placeholder });
            }
        }
        self.review = review;
    }

    fn sole_expression(&self, body: &[StmtId]) -> Option<ExprId> {
        let id = match *body {
            [id] => id,
            [doc, id]
                if matches!(self.statement(doc).kind, Stmt::Expr(v)
                if matches!(self.expression(self.ungroup(v)).kind, Expr::String(_))) =>
            {
                id
            }
            _ => return None,
        };
        match self.statement(id).kind {
            Stmt::Expr(expr) => Some(expr),
            _ => None,
        }
    }
}
