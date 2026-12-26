use super::{Context, Problem, R, Validator, codes};
use crate::{Argument, Expr, ExprId, Import, LoadSymbol, Stmt, StmtId};

impl<'a> Validator<'a> {
    pub(super) fn expr_name(&self, id: ExprId) -> Option<&'a str> {
        if let Expr::Name(n) = &self.ast.expression(self.ast.ungroup(id)).kind {
            Some(n.text(self.cst))
        } else {
            None
        }
    }

    pub(super) fn string(&self, id: ExprId) -> Option<&'a str> {
        if let Expr::String(s) = &self.ast.expression(self.ast.ungroup(id)).kind {
            Some(s)
        } else {
            None
        }
    }

    fn load_literal(&self, id: ExprId) -> R<&'a str> {
        let node = self.ast.expression(id);
        if let Expr::String(value) = &node.kind
            && node.head.end_token == node.head.first_token + 1
        {
            return Ok(value);
        }
        Err(self.bad_expr(id, "load requires a direct string literal"))
    }

    pub(super) fn import(&mut self, statement: StmtId, ctx: Context) -> R<bool> {
        let Stmt::Expr(call) = self.ast.statement(statement).kind else { return Ok(false) };
        let Expr::Call { function, args } = &self.ast.expression(self.ast.ungroup(call)).kind
        else {
            return Ok(false);
        };
        if self.expr_name(*function) != Some("load") {
            return Ok(false);
        }
        if !ctx.top {
            return Err(self.bad_import(call));
        }
        if self.ast.ungroup(call) != call || self.ast.ungroup(*function) != *function {
            return Err(self.bad_expr(call, "load must be a direct statement"));
        }
        // The call grammar already enforces positional items before aliases.
        for arg in args {
            if let Argument::Star(id) | Argument::DoubleStar(id) = arg {
                return Err(Problem::new(
                    codes::E1_3,
                    self.starred_span(*id),
                    "load forbids argument unpacking",
                ));
            }
        }
        let Some((Argument::Positional(path), bindings)) = args.split_first() else {
            return Err(self.bad_expr(call, "load requires a path literal"));
        };
        // The loader validates and normalizes the decoded path when execution
        // reaches this statement (§4.3.3 step 1).
        self.load_literal(*path)?;
        if bindings.is_empty() {
            return Err(Problem::new(
                codes::E4_1,
                self.ast.expression(call).head.span,
                "load requires at least one symbol",
            ));
        }
        let mut symbols = Vec::with_capacity(bindings.len());
        for item in bindings {
            let symbol = item.value();
            let text = self.load_literal(symbol)?;
            // Only bare strings introduce a local name. Aliased target spellings
            // are checked against exports after overrides (§4.3.3, step 6).
            let alias = if let Argument::Named(name, _) = item {
                if name.text(self.cst) == "load" {
                    return Err(Problem::new(codes::E1_3, name.span, "load is reserved"));
                }
                Some(name.span)
            } else if crate::lex::identifier::valid(text) {
                None
            } else {
                return Err(self.bad_expr(symbol, "invalid bare load symbol"));
            };
            symbols.push(LoadSymbol { alias, symbol });
        }
        self.info.imports.push(Import::Load { statement, path: *path, symbols });
        Ok(true)
    }
}
