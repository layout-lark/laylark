mod display;

use super::{K, Parser, R, Rule, grammar_error};
use crate::{Argument, Clause, Expr as E, ExprId, Parameter, ParameterKind as P};

/// Repeated labels are binding errors. Keep each occurrence in the tree.
#[derive(Default)]
struct ArgumentOrder {
    named: bool,
    star: bool,
    double_star: bool,
}

impl ArgumentOrder {
    fn accept(&mut self, arg: &Argument) -> bool {
        if self.double_star {
            return false;
        }
        match arg {
            Argument::Positional(_) => return !self.named && !self.star,
            Argument::Named(..) => self.named = true,
            Argument::Star(_) if self.star => return false,
            Argument::Star(_) => self.star = true,
            Argument::DoubleStar(_) => self.double_star = true,
        }
        true
    }
}

impl Parser<'_> {
    pub(super) fn sequence(&mut self) -> R<ExprId> {
        self.sequence_at(1)
    }

    pub(super) fn sequence_at(&mut self, min: u8) -> R<ExprId> {
        let first = self.pos;
        let id = self.item(min)?;
        if self.kind() != K::Comma {
            return Ok(id);
        }
        let mut items = vec![id];
        while self.take(K::Comma) && !self.end_expression() {
            items.push(self.item(min)?);
        }
        Ok(self.ex(first, E::Tuple(items.into_boxed_slice())))
    }

    fn item(&mut self, min: u8) -> R<ExprId> {
        let first = self.pos;
        if self.eat("*") {
            let value = self.expression(min.max(6))?;
            Ok(self.ex(first, E::Star(value)))
        } else if min == 1 {
            self.named()
        } else {
            self.expression(min)
        }
    }

    pub(super) fn arguments(&mut self) -> R<Box<[Argument]>> {
        let mut args = Vec::new();
        let mut order = ArgumentOrder::default();
        let mut misplaced_positional = false;
        while !self.take(K::RParen) {
            let first = self.pos;
            let arg = if self.eat("**") {
                Argument::DoubleStar(self.expression(1)?)
            } else if self.eat("*") {
                Argument::Star(self.expression(1)?)
            } else if matches!(self.kind(), K::Name | K::Keyword) && self.raw(self.next()) == "=" {
                let name = self.name()?;
                self.need("=")?;
                Argument::Named(name, self.expression(1)?)
            } else {
                let value = self.named()?;
                if self.is("for") || self.is("async") {
                    self.clauses()?;
                    Argument::Positional(self.ex(first, E::Excluded(Rule::Syntax)))
                } else {
                    Argument::Positional(value)
                }
            };
            // Check here, before class, decorator or import validation can
            // consume the arguments. The Python parser points at the closing
            // parenthesis for a positional argument following a keyword.
            if !misplaced_positional && !order.accept(&arg) {
                if matches!(arg, Argument::Positional(_)) && (order.named || order.double_star) {
                    misplaced_positional = true;
                } else {
                    let span = match arg {
                        Argument::Star(_) => self.cst.tokens()[first].span,
                        _ => self.ast.expression(arg.value()).head.span,
                    };
                    return Err(grammar_error(span, "invalid argument order"));
                }
            }
            args.push(arg);
            if !self.take(K::Comma) {
                self.need_kind(K::RParen)?;
                break;
            }
        }
        if misplaced_positional {
            return Err(grammar_error(self.cst.tokens()[self.last].span, "invalid argument order"));
        }
        Ok(args.into_boxed_slice())
    }

    pub(super) fn parameters(&mut self, close: &str, annotations: bool) -> R<Box<[Parameter]>> {
        let mut params = Vec::new();
        let mut keyword_only = false;
        let mut bare = None;
        let mut has_default = false;
        while !self.is(close) {
            let start = self.span();
            let kind = if self.eat("**") {
                P::VarKeywords
            } else if self.eat("*") {
                if keyword_only {
                    return Err(self.error("duplicate star in parameter list"));
                }
                keyword_only = true;
                if self.take(K::Comma) {
                    bare = Some(start);
                    continue;
                }
                P::VarArgs
            } else if keyword_only {
                P::KeywordOnly
            } else {
                P::Normal
            };
            let name = if self.is("load") { self.take_name() } else { self.name()? };
            let annotation =
                (annotations && self.take(K::Colon)).then(|| self.expression(1)).transpose()?;
            let default = if self.eat("=") { Some(self.expression(1)?) } else { None };
            if matches!(kind, P::VarArgs | P::VarKeywords) && default.is_some() {
                return Err(self.error("variadic parameter cannot have a default"));
            }
            if kind == P::Normal {
                if has_default && default.is_none() {
                    return Err(super::grammar_error(
                        name.span,
                        "required parameter after a default",
                    ));
                }
                has_default |= default.is_some();
            }
            if kind == P::KeywordOnly {
                bare = None;
            }
            params.push(Parameter { name, kind, default, annotation });
            if !self.take(K::Comma) {
                break;
            }
            if kind == P::VarKeywords && !self.is(close) {
                return Err(self.error("unexpected parameter after **kwargs"));
            }
            if self.eat("/") {
                return Err(super::grammar_error(
                    params[0].name.span,
                    "positional-only parameters are unavailable",
                ));
            }
        }
        if let Some(at) = bare {
            return Err(super::grammar_error(at, "expected a keyword-only parameter"));
        }
        Ok(params.into_boxed_slice())
    }

    fn clauses(&mut self) -> R<(Box<[Clause]>, bool)> {
        let mut clauses = Vec::new();
        let mut asynchronous = false;
        loop {
            asynchronous |= self.eat("async");
            self.need("for")?;
            let target = self.sequence_at(6)?;
            self.need("in")?;
            let iter = self.expression(2)?;
            let mut filters = Vec::new();
            while self.eat("if") {
                filters.push(self.expression(2)?);
            }
            clauses.push(Clause { target, iter, filters: filters.into_boxed_slice() });
            if !self.is("for") && !self.is("async") {
                break;
            }
        }
        Ok((clauses.into_boxed_slice(), asynchronous))
    }

    pub(super) fn subscript(&mut self) -> R<ExprId> {
        let first = self.pos;
        let id = self.slice_item()?;
        if !self.take(K::Comma) {
            self.need_kind(K::RBracket)?;
            return Ok(id);
        }
        let mut items = vec![id];
        while self.kind() != K::RBracket {
            items.push(self.slice_item()?);
            if !self.take(K::Comma) {
                break;
            }
        }
        let tuple = self.ex(first, E::Tuple(items.into_boxed_slice()));
        self.need_kind(K::RBracket)?;
        Ok(tuple)
    }

    fn slice_item(&mut self) -> R<ExprId> {
        let first = self.pos;
        let low = self.slice_bound()?;
        if !self.take(K::Colon) {
            return low.ok_or_else(|| self.error("expected a subscript"));
        }
        let high = self.slice_bound()?;
        let stride = if self.take(K::Colon) { self.slice_bound()? } else { None };
        Ok(self.ex(first, E::Slice(low, high, stride)))
    }

    fn slice_bound(&mut self) -> R<Option<ExprId>> {
        if matches!(self.kind(), K::Colon | K::Comma | K::RBracket) {
            Ok(None)
        } else {
            self.expression(1).map(Some)
        }
    }
}
