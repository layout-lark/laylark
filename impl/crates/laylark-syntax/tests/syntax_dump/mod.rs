mod expressions;

use laylark_syntax::{Argument, Ast, Cst, ExprId, Parameter, ParameterKind, Stmt, StmtId};

pub(super) fn dump(cst: &Cst, ast: &Ast) -> String {
    let d = Dump { cst, ast };
    let terms = ast.body().iter().map(|&id| format!(" {}", d.statement(id))).collect::<String>();
    format!("(M{terms})")
}

struct Dump<'a> {
    cst: &'a Cst,
    ast: &'a Ast,
}

impl Dump<'_> {
    fn statement(&self, id: StmtId) -> String {
        match &self.ast.statement(id).kind {
            Stmt::Marker => "(ImportFrom __future__ 0 (laylark_0_2:-))".into(),
            Stmt::Expr(x) => format!("(Expr {})", self.expr(*x)),
            Stmt::Assign(lhs, rhs) => format!("(Assign {} {})", self.list(lhs), self.expr(*rhs)),
            Stmt::AugAssign(op, x, y) => format!("(Aug {op} {} {})", self.expr(*x), self.expr(*y)),
            Stmt::If { test, body, otherwise } => {
                format!("(If {} {} {})", self.expr(*test), self.block(body), self.block(otherwise))
            }
            Stmt::For { target, iter, body, otherwise } => format!(
                "(For {} {} {} {})",
                self.expr(*target),
                self.expr(*iter),
                self.block(body),
                self.block(otherwise)
            ),
            Stmt::While { test, body, otherwise } => format!(
                "(While {} {} {})",
                self.expr(*test),
                self.block(body),
                self.block(otherwise)
            ),
            Stmt::Def(d) => format!(
                "(Def {} {} {} {} {})",
                d.name.text(self.cst),
                self.list(&d.decorators),
                self.params(&d.parameters),
                if d.return_annotation().is_some() { "ret" } else { "-" },
                self.block(&d.body)
            ),
            Stmt::Class { name, bases, decorators, body } => format!(
                "(Class {} {} {} {})",
                name.text(self.cst),
                self.list(decorators),
                self.args(bases),
                self.block(body)
            ),
            Stmt::Return(x) => format!("(Return {})", self.optional(*x)),
            Stmt::Break => "Break".into(),
            Stmt::Continue => "Continue".into(),
            Stmt::Pass => "Pass".into(),
            Stmt::Excluded(rule) => unreachable!("validated statement {rule:?}"),
        }
    }

    fn block(&self, ids: &[StmtId]) -> String {
        list(ids.iter().map(|&id| self.statement(id)))
    }
    fn list(&self, ids: &[ExprId]) -> String {
        list(ids.iter().map(|&id| self.expr(id)))
    }
    fn optional(&self, id: Option<ExprId>) -> String {
        id.map_or_else(|| "-".into(), |id| self.expr(id))
    }

    fn args(&self, args: &[Argument]) -> String {
        let pos = args.iter().filter_map(|a| match a {
            Argument::Positional(id) => Some(self.expr(*id)),
            Argument::Star(id) => Some(format!("(St {})", self.expr(*id))),
            _ => None,
        });
        let named = args.iter().filter_map(|a| match a {
            Argument::Named(n, id) => Some(format!("(kw {} {})", n.text(self.cst), self.expr(*id))),
            Argument::DoubleStar(id) => Some(format!("(kw ** {})", self.expr(*id))),
            _ => None,
        });
        format!("{} {}", list(pos), list(named))
    }

    fn params(&self, params: &[Parameter]) -> String {
        let names = |kind| {
            list(params.iter().filter(|p| p.kind == kind).map(|p| p.name.text(self.cst).to_owned()))
        };
        let one =
            |kind| params.iter().find(|p| p.kind == kind).map_or("-", |p| p.name.text(self.cst));
        let defaults = list(
            params
                .iter()
                .filter(|p| p.kind == ParameterKind::Normal)
                .filter_map(|p| p.default)
                .map(|id| self.expr(id)),
        );
        let kw_defaults = list(
            params
                .iter()
                .filter(|p| p.kind == ParameterKind::KeywordOnly)
                .map(|p| self.optional(p.default)),
        );
        format!(
            "(P () {} {} {} {} {defaults} {kw_defaults})",
            names(ParameterKind::Normal),
            one(ParameterKind::VarArgs),
            names(ParameterKind::KeywordOnly),
            one(ParameterKind::VarKeywords)
        )
    }
}

fn list(values: impl Iterator<Item = String>) -> String {
    format!("({})", values.collect::<Vec<_>>().join(" "))
}
