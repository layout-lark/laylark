use super::{Block, K, Parser, R, Rule, S};
use crate::Definition;

impl Parser<'_> {
    pub(super) fn conditional_statement(&mut self) -> R<S> {
        self.bump();
        let test = self.named()?;
        let body = self.suite()?;
        let otherwise = if self.is("elif") {
            let first = self.pos;
            let nested = self.bounded(Self::conditional_statement)?;
            Box::new([self.st(first, nested)]) as Block
        } else if self.eat("else") {
            self.suite()?
        } else {
            Box::new([])
        };
        Ok(S::If { test, body, otherwise })
    }

    pub(super) fn loop_statement(&mut self) -> R<S> {
        let is_for = self.eat("for");
        let target = if is_for {
            let target = self.sequence_at(6)?;
            self.need("in")?;
            Some(target)
        } else {
            self.need("while")?;
            None
        };
        let value = if is_for { self.sequence()? } else { self.named()? };
        let body = self.suite()?;
        let otherwise = if self.eat("else") { self.suite()? } else { Box::new([]) };
        Ok(if let Some(target) = target {
            S::For { target, iter: value, body, otherwise }
        } else {
            S::While { test: value, body, otherwise }
        })
    }

    pub(super) fn definition(&mut self) -> R<S> {
        let mut decorators = Vec::new();
        while self.eat("@") {
            decorators.push(self.expression(1)?);
            self.need_kind(K::LineBreak)?;
        }
        if self.eat("class") {
            let name = self.name()?;
            let bases = if self.take(K::LParen) { self.arguments()? } else { Box::new([]) };
            let body = self.suite()?;
            Ok(S::Class { name, bases, body, decorators: decorators.into_boxed_slice() })
        } else {
            let asynchronous = self.eat("async");
            self.need("def")?;
            let name = if self.is("load") { self.take_name() } else { self.name()? };
            self.need_kind(K::LParen)?;
            let parameters = self.parameters(")", true)?;
            self.need_kind(K::RParen)?;
            let return_annotation = self.eat("->").then(|| self.expression(1)).transpose()?;
            let body = self.suite()?;
            if asynchronous {
                return Ok(S::Excluded(Rule::Async));
            }
            Ok(S::Def(Box::new(Definition {
                name,
                parameters,
                decorators: decorators.into_boxed_slice(),
                return_annotation,
                body,
            })))
        }
    }

    pub(super) fn excluded_compound(&mut self) -> R<S> {
        if self.eat("try") {
            self.suite()?;
            let mut handlers = false;
            while self.eat("except") {
                self.skip_head()?;
                self.suite()?;
                handlers = true;
            }
            if handlers && self.eat("else") {
                self.suite()?;
            }
            let finally = self.eat("finally");
            if finally {
                self.suite()?;
            }
            if !handlers && !finally {
                return Err(self.error("expected except or finally"));
            }
            return Ok(S::Excluded(Rule::Try));
        }
        let rule = if self.eat("async") {
            if self.is("def") {
                self.definition()?;
                return Ok(S::Excluded(Rule::Async));
            }
            if self.is("for") {
                self.loop_statement()?;
                return Ok(S::Excluded(Rule::Async));
            }
            Rule::Async
        } else {
            Rule::With
        };
        self.need("with")?;
        self.skip_head()?;
        self.suite()?;
        Ok(S::Excluded(rule))
    }

    pub(super) fn is_match(&self) -> bool {
        let mut pos = self.next();
        if matches!(self.raw(pos), ":" | "=" | "." | "(") {
            return false;
        }
        let mut depth = 0u32;
        loop {
            match self.cst.tokens()[pos].kind {
                K::Eof | K::LineBreak | K::Semicolon => return false,
                K::Colon if depth == 0 => return true,
                K::LParen | K::LBracket | K::LBrace | K::FieldStart => depth += 1,
                K::RParen | K::RBracket | K::RBrace | K::FieldEnd => {
                    depth = depth.saturating_sub(1)
                }
                _ => {}
            }
            pos += 1;
        }
    }

    pub(super) fn match_statement(&mut self) -> R<S> {
        self.bump();
        self.skip_head()?;
        self.need_kind(K::Colon)?;
        self.need_kind(K::LineBreak)?;
        self.need_kind(K::Indent)?;
        while !self.take(K::Dedent) {
            self.need("case")?;
            self.skip_head()?;
            self.suite()?;
        }
        Ok(S::Excluded(Rule::Match))
    }

    fn skip_head(&mut self) -> R<()> {
        let mut depth = 0u32;
        loop {
            match self.kind() {
                K::Colon if depth == 0 => return Ok(()),
                K::Eof | K::LineBreak => {
                    return Err(self.error("expected a compound statement body"));
                }
                K::LParen | K::LBracket | K::LBrace => depth += 1,
                K::RParen | K::RBracket | K::RBrace => depth = depth.saturating_sub(1),
                _ => {}
            }
            self.bump();
        }
    }
}
