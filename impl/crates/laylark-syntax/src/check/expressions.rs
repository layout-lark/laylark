use std::collections::BTreeSet;

use super::{Expr, ExprId, Problem, R, Rule, Validator, codes};
use crate::{Argument, Parameter, StringPart};

impl Validator<'_> {
    pub(super) fn expression(&mut self, id: ExprId, after_star: bool) -> R<()> {
        if self.depth >= 128 {
            return Err(Problem {
                resource: true,
                ..self.bad_expr(id, "expression depth exceeds limit")
            });
        }
        self.depth += 1;
        let result = self.expression_inner(id, after_star);
        self.depth -= 1;
        result
    }

    fn expression_inner(&mut self, id: ExprId, after_star: bool) -> R<()> {
        let node = self.ast.expression(id);
        match &node.kind {
            Expr::Name(name) if name.text(self.cst) == "load" => {
                Err(self.bad_expr(id, "load is reserved"))
            }
            Expr::Name(_) => Ok(()),
            Expr::None | Expr::Bool(_) | Expr::Number(_) | Expr::String(_) | Expr::Bytes(_) => {
                Ok(())
            }
            Expr::Group(x) | Expr::Unary(_, x) | Expr::Attribute(x, _) => {
                self.expression(*x, false)
            }
            Expr::Star(x) if after_star => self.expression(*x, false),
            Expr::Star(_) => {
                Err(self.bad_expr(id, "starred expressions are allowed only in calls"))
            }
            Expr::Binary("@", ..) => Err(Rule::Matrix.problem(node.head.span)),
            Expr::Subscript(a, b)
                if self.expr_name(*a) == Some("tuple")
                    && let Expr::Tuple(items) = &self.ast.expression(self.ast.ungroup(*b)).kind
                    && let [item, marker] = items.as_ref()
                    && self.ast.is_ellipsis(self.ast.ungroup(*marker)) =>
            {
                self.expressions(&[*a, *item])
            }
            Expr::Binary(_, a, b) | Expr::Subscript(a, b) => self.expressions(&[*a, *b]),
            Expr::Logic(_, xs) | Expr::Tuple(xs) | Expr::List(xs) => self.expressions(xs),
            Expr::Compare(left, items) => {
                let [(op, rhs)] = items.as_ref() else {
                    return Err(self.bad_expr(id, "chained comparisons are unavailable"));
                };
                if matches!(*op, "is" | "is not")
                    && !matches!(self.ast.expression(*rhs).kind, Expr::None)
                {
                    return Err(self.bad_expr(id, "is tests require a bare None on the right"));
                }
                self.expressions(&[*left, *rhs])
            }
            Expr::Conditional { test, then, otherwise } => {
                self.expressions(&[*test, *then, *otherwise])
            }
            Expr::Call { function, args } => {
                if self.expr_name(*function) == Some("load") {
                    return Err(self.bad_import(id));
                }
                self.expression(*function, false)?;
                self.arguments(args)
            }
            Expr::Slice(a, b, c) => {
                for &x in [a, b, c].into_iter().flatten() {
                    self.expression(x, false)?;
                }
                Ok(())
            }
            Expr::Dict(pairs) => {
                for &(key, value) in pairs {
                    let Some(key) = key else {
                        return Err(self.bad_expr(value, "dictionary unpacking is unavailable"));
                    };
                    self.expressions(&[key, value])?;
                }
                Ok(())
            }
            Expr::Lambda(params, body) => {
                self.parameters(params)?;
                self.expression(*body, false)
            }
            Expr::Comprehension { element, value, clauses } => {
                for c in clauses {
                    self.target(c.target, false, 0)?;
                    self.expression(c.iter, false)?;
                    self.expressions(&c.filters)?;
                }
                self.expression(*element, false)?;
                if let Some(v) = value {
                    self.expression(*v, false)?;
                }
                Ok(())
            }
            Expr::Formatted(parts) => {
                for part in parts {
                    if let StringPart::Field(x) = part {
                        self.expression(*x, false)?;
                    }
                }
                Ok(())
            }
            Expr::Excluded(_) if self.ast.is_ellipsis(id) => Err(Problem {
                hint: Some("write ABSTRACT for an abstract method, or pass for an empty body"),
                ..Problem::new(codes::E1_5, node.head.span, "ellipsis requires tuple[T, ...]")
            }),
            Expr::Excluded(rule) => Err(rule.problem(node.head.span)),
        }
    }

    pub(super) fn annotation(&self, annotation: Option<ExprId>) -> R<()> {
        let Some(id) = annotation else { return Ok(()) };
        self.type_expr(id, 0)
    }

    fn type_expr(&self, id: ExprId, depth: u16) -> R<()> {
        if depth >= 128 {
            return Err(Problem {
                resource: true,
                ..self.bad_expr(id, "type depth exceeds limit")
            });
        }
        let node = self.ast.expression(self.ast.ungroup(id));
        let bad = || Problem {
            hint: Some("use a type name, union or container type, with ... only in tuple[T, ...]"),
            ..Problem::new(codes::E1_5, node.head.span, "invalid type expression")
        };
        match &node.kind {
            Expr::Name(_) | Expr::None => Ok(()),
            Expr::Attribute(base, _) => {
                let mut root = self.ast.ungroup(*base);
                while let Expr::Attribute(base, _) = self.ast.expression(root).kind {
                    root = self.ast.ungroup(base);
                }
                self.expr_name(root).map(|_| ()).ok_or_else(bad)
            }
            Expr::Binary("|", left, right) => {
                self.type_expr(*left, depth + 1)?;
                self.type_expr(*right, depth + 1)
            }
            Expr::Subscript(base, args) => {
                let name = self.expr_name(*base).ok_or_else(bad)?;
                let Expr::Tuple(items) = &self.ast.expression(self.ast.ungroup(*args)).kind else {
                    return self.type_expr(*args, depth + 1);
                };
                for (i, &arg) in items.iter().enumerate() {
                    if name == "tuple"
                        && items.len() == 2
                        && i == 1
                        && self.ast.is_ellipsis(self.ast.ungroup(arg))
                    {
                        continue;
                    }
                    self.type_expr(arg, depth + 1)?;
                }
                Ok(())
            }
            _ => Err(bad()),
        }
    }

    fn expressions(&mut self, ids: &[ExprId]) -> R<()> {
        for &id in ids {
            self.expression(id, false)?;
        }
        Ok(())
    }

    pub(super) fn target(&mut self, id: ExprId, augmented: bool, depth: u16) -> R<()> {
        if depth >= 128 {
            return Err(Problem {
                resource: true,
                ..self.bad_expr(id, "target depth exceeds limit")
            });
        }
        match &self.ast.expression(self.ast.ungroup(id)).kind {
            Expr::Name(name) if name.text(self.cst) != "load" => Ok(()),
            Expr::Attribute(x, _) => self.expression(*x, false),
            Expr::Subscript(x, index) => {
                if matches!(self.ast.expression(*index).kind, Expr::Slice(..)) {
                    return Err(Rule::Delete.problem(self.ast.expression(id).head.span));
                }
                self.expressions(&[*x, *index])
            }
            Expr::Tuple(xs) | Expr::List(xs) if !augmented => {
                for &x in xs {
                    self.target(x, false, depth + 1)?;
                }
                Ok(())
            }
            _ => Err(self.bad_expr(id, "invalid assignment target")),
        }
    }

    pub(super) fn parameters(&mut self, params: &[Parameter]) -> R<()> {
        let mut names = BTreeSet::new();
        for p in params {
            if !names.insert(p.name.text(self.cst)) {
                return Err(Problem::new(codes::E1_3, p.name.span, "duplicate parameter"));
            }
        }
        for p in params {
            self.annotation(p.annotation)?;
            if p.name.text(self.cst) == "load" {
                return Err(Problem::new(codes::E1_3, p.name.span, "load is reserved"));
            }
            if let Some(default) = p.default {
                self.expression(default, false)?;
            }
        }
        Ok(())
    }

    fn arguments(&mut self, args: &[Argument]) -> R<()> {
        for arg in args {
            self.expression(arg.value(), false)?;
        }
        Ok(())
    }

    pub(super) fn bad_expr(&self, id: ExprId, text: &'static str) -> Problem {
        Problem::new(codes::E1_3, self.ast.expression(id).head.span, text)
    }

    pub(super) fn bad_import(&self, id: ExprId) -> Problem {
        Problem::new(
            codes::E4_1,
            self.ast.expression(id).head.span,
            "import must appear directly at module top level",
        )
    }

    pub(super) fn cell_template(&mut self, definition: crate::StmtId, args: &[Argument]) -> R<()> {
        let mut template = None;
        for arg in args {
            if let Argument::Named(name, value) = arg
                && name.text(self.cst) == "name"
            {
                let literal = self.ast.ungroup(*value);
                let anchor = self.ast.expression(literal).head.span;
                let text = self.string(*value).ok_or_else(|| {
                    Problem::new(codes::E5_3, anchor, "invalid cell name template")
                })?;
                let parts =
                    crate::grammar::template(self.cst, text, anchor, &mut self.template_limits)?;
                template = Some(crate::CellTemplate { definition, anchor, parts });
            }
        }
        self.info.cell_templates.extend(template);
        Ok(())
    }
}
