use super::{E, ExprId, K, Parser, R, Rule};

impl Parser<'_> {
    pub(in crate::grammar) fn display(&mut self) -> R<ExprId> {
        let start = self.pos;
        let open = self.kind();
        self.bump();
        let close = match open {
            K::LParen => K::RParen,
            K::LBracket => K::RBracket,
            _ => K::RBrace,
        };
        if self.take(close) {
            let value = match open {
                K::LParen => E::Tuple(Box::new([])),
                K::LBracket => E::List(Box::new([])),
                _ => E::Dict(Box::new([])),
            };
            return Ok(self.ex(start, value));
        }
        let unpack = open == K::LBrace && self.eat("**");
        let element = self.item(1)?;
        let value =
            if open == K::LBrace && self.take(K::Colon) { Some(self.expression(1)?) } else { None };
        let node = if self.is("for") || self.is("async") {
            let (clauses, asynchronous) = self.clauses()?;
            if asynchronous {
                E::Excluded(Rule::Async)
            } else if open == K::LParen || (open == K::LBrace && value.is_none()) {
                E::Excluded(Rule::Syntax)
            } else {
                E::Comprehension { element, value, clauses }
            }
        } else {
            match (open, value, unpack) {
                (K::LBrace, Some(v), _) => self.dictionary(Some(element), v)?,
                (K::LBrace, None, true) => self.dictionary(None, element)?,
                (K::LBrace, None, false) => {
                    self.items(element, close)?;
                    E::Excluded(Rule::Syntax)
                }
                (K::LParen, _, _) if self.kind() != K::Comma => E::Group(element),
                (K::LParen, _, _) => E::Tuple(self.items(element, close)?),
                _ => E::List(self.items(element, close)?),
            }
        };
        self.need_kind(close)?;
        Ok(self.ex(start, node))
    }

    fn items(&mut self, first: ExprId, close: K) -> R<Box<[ExprId]>> {
        let mut items = vec![first];
        while self.take(K::Comma) && self.kind() != close {
            items.push(self.item(1)?);
        }
        Ok(items.into_boxed_slice())
    }

    fn dictionary(&mut self, key: Option<ExprId>, value: ExprId) -> R<E> {
        let mut pairs = vec![(key, value)];
        while self.take(K::Comma) && self.kind() != K::RBrace {
            if self.eat("**") {
                pairs.push((None, self.expression(1)?));
            } else {
                let k = self.expression(1)?;
                self.need_kind(K::Colon)?;
                pairs.push((Some(k), self.expression(1)?));
            }
        }
        Ok(E::Dict(pairs.into_boxed_slice()))
    }
}
