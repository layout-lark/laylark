use super::{K, Parser, R, Rule};
use crate::{BinaryOp, Expr as E, ExprId, NumberLiteral, StringPart};

impl Parser<'_> {
    pub(super) fn expression(&mut self, min: u8) -> R<ExprId> {
        self.bounded(|p| p.pratt(min))
    }

    fn pratt(&mut self, min: u8) -> R<ExprId> {
        let first = self.pos;
        let mut left = self.prefix(min)?;
        while let Some((op, level)) = self.infix() {
            if level < min {
                break;
            }
            if op == "if" {
                self.bump();
                let test = self.expression(2)?;
                self.need("else")?;
                let otherwise = self.expression(1)?;
                left = self.ex(first, E::Conditional { test, then: left, otherwise });
            } else if level == 5 {
                let mut terms = Vec::new();
                while let Some((cmp, 5)) = self.infix() {
                    self.operator(cmp);
                    terms.push((cmp, self.expression(6)?));
                }
                left = self.ex(first, E::Compare(left, terms.into_boxed_slice()));
            } else if matches!(op, "and" | "or") {
                let mut terms = vec![left];
                while self.eat(op) {
                    terms.push(self.expression(level + 1)?);
                }
                left = self.ex(first, E::Logic(op, terms.into_boxed_slice()));
            } else {
                self.bump();
                let right = self.expression(level + u8::from(op != "**"))?;
                left = self.ex(first, E::Binary(op, left, right));
            }
        }
        Ok(left)
    }

    fn prefix(&mut self, min: u8) -> R<ExprId> {
        let first = self.pos;
        let unary = match self.txt() {
            "+" => Some(("+", 12)),
            "-" => Some(("-", 12)),
            "~" => Some(("~", 12)),
            "not" if min <= 4 => Some(("not", 4)),
            _ => None,
        };
        if let Some((op, level)) = unary {
            self.bump();
            let value = self.expression(level)?;
            return Ok(self.ex(first, E::Unary(op, value)));
        }
        if self.is("lambda") && min <= 1 {
            self.bump();
            let args = self.parameters(":", false)?;
            self.need(":")?;
            let body = self.expression(1)?;
            return Ok(self.ex(first, E::Lambda(args, body)));
        }
        if self.is("await") {
            self.bump();
            self.expression(14)?;
            return Ok(self.ex(first, E::Excluded(Rule::Async)));
        }
        if self.is("yield") && min <= 1 {
            return self.yield_expression();
        }
        let mut value = self.atom()?;
        loop {
            if self.take(K::Dot) {
                let name = self.name()?;
                value = self.ex(first, E::Attribute(value, name));
            } else if self.take(K::LParen) {
                let args = self.arguments()?;
                value = self.ex(first, E::Call { function: value, args });
            } else if self.take(K::LBracket) {
                let index = self.subscript()?;
                value = self.ex(first, E::Subscript(value, index));
            } else {
                break;
            }
        }
        Ok(value)
    }

    pub(super) fn yield_expression(&mut self) -> R<ExprId> {
        let first = self.pos;
        self.bump();
        if self.eat("from") {
            self.expression(1)?;
        } else if !self.end_expression() {
            self.sequence()?;
        }
        Ok(self.ex(first, E::Excluded(Rule::Yield)))
    }

    fn atom(&mut self) -> R<ExprId> {
        let first = self.pos;
        let e = match self.kind() {
            K::Name => match self.txt() {
                "None" => {
                    self.bump();
                    E::None
                }
                "True" | "False" => {
                    let b = self.is("True");
                    self.bump();
                    E::Bool(b)
                }
                _ => E::Name(self.take_name()),
            },
            K::Keyword if self.is("load") => E::Name(self.take_name()),
            K::Number => {
                let n = NumberLiteral(self.span());
                self.bump();
                E::Number(n)
            }
            K::String | K::Bytes | K::FStringStart => self.string_sequence()?,
            K::LParen | K::LBracket | K::LBrace => return self.display(),
            _ if self.eat("...") => {
                let id = self.ex(first, E::Excluded(Rule::Syntax));
                self.ast.review.ellipses.insert(id.0);
                return Ok(id);
            }
            _ => return Err(self.error("expected an expression")),
        };
        Ok(self.ex(first, e))
    }

    fn infix(&self) -> Option<(&'static str, u8)> {
        let spelling = match self.txt() {
            "if" => return Some(("if", 1)),
            "@" => return Some(("@", 11)),
            "is" if self.raw(self.next()) == "not" => "is not",
            "not" if self.raw(self.next()) == "in" => "not in",
            other => other,
        };
        let op = BinaryOp::from_spelling(spelling)?;
        Some((op.spelling(), op.power()))
    }

    fn operator(&mut self, op: &str) {
        self.bump();
        if matches!(op, "is not" | "not in") {
            self.bump();
        }
    }

    pub(super) fn end_expression(&self) -> bool {
        matches!(
            self.kind(),
            K::LineBreak
                | K::Eof
                | K::Semicolon
                | K::RParen
                | K::RBracket
                | K::RBrace
                | K::FieldEnd
                | K::Colon
        ) || matches!(self.txt(), "=" | "in")
    }

    pub(super) fn named(&mut self) -> R<ExprId> {
        let first = self.pos;
        let left = self.expression(1)?;
        if self.eat(":=") {
            self.expression(1)?;
            Ok(self.ex(first, E::Excluded(Rule::Walrus)))
        } else {
            Ok(left)
        }
    }

    fn string_sequence(&mut self) -> R<E> {
        let mut data = Vec::new();
        let mut parts = Vec::new();
        let mut pending = String::new();
        let bytes = self.kind() == K::Bytes;
        let mut format = false;
        loop {
            let invalid =
                || super::Problem::new(super::codes::E1_2, self.span(), "invalid string literal");
            match self.kind() {
                K::String | K::Bytes if (self.kind() == K::Bytes) == bytes => {
                    let decoded = crate::literals::quoted(self.txt(), bytes).ok_or_else(invalid)?;
                    if bytes {
                        data.extend(decoded);
                    } else {
                        pending.push_str(std::str::from_utf8(&decoded).map_err(|_| invalid())?);
                    }
                    self.bump();
                }
                K::FStringStart if !bytes => {
                    if let Some(problem) = self.formatted_problem() {
                        return Err(problem);
                    }
                    format = true;
                    self.bump();
                    while self.kind() != K::FStringEnd {
                        if self.kind() == K::FStringText {
                            let text = crate::literals::formatted(self.txt()).ok_or_else(|| {
                                super::Problem::new(
                                    super::codes::E1_2,
                                    self.span(),
                                    "invalid f-string literal",
                                )
                            })?;
                            pending.push_str(&text);
                            self.bump();
                        } else {
                            self.need_kind(K::FieldStart)?;
                            push_text(&mut parts, &mut pending);
                            let first = self.pos;
                            let mut field = self.sequence()?;
                            if matches!(self.txt(), ":" | "!" | "=") {
                                while !matches!(self.kind(), K::FieldEnd | K::FStringEnd | K::Eof) {
                                    self.bump();
                                }
                                field = self.ex(first, E::Excluded(Rule::FString));
                            }
                            self.need_kind(K::FieldEnd)?;
                            parts.push(StringPart::Field(field));
                        }
                    }
                    self.bump();
                }
                K::String | K::Bytes | K::FStringStart => {
                    return Err(self.error("mixed bytes and strings"));
                }
                _ => break,
            }
        }
        Ok(if bytes {
            E::Bytes(data.into_boxed_slice())
        } else if format {
            push_text(&mut parts, &mut pending);
            E::Formatted(parts.into_boxed_slice())
        } else {
            E::String(pending.into_boxed_str())
        })
    }
}

fn push_text(parts: &mut Vec<StringPart>, pending: &mut String) {
    if !pending.is_empty() {
        parts.push(StringPart::Text(std::mem::take(pending).into_boxed_str()));
    }
}
