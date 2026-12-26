use std::collections::BTreeSet;

use laylark_num::Num;
use unicode_normalization::UnicodeNormalization;

use super::{BuildError, BuildExpr, BuildTarget, Built, FragmentBuilder, check_identifier};
use crate::{BinaryOp, UnaryOp};

#[derive(Clone, Copy, Debug)]
pub enum BuildArgument<'a> {
    Positional(BuildExpr),
    Named(&'a str, BuildExpr),
    Star(BuildExpr),
    DoubleStar(BuildExpr),
}

#[derive(Clone, Copy, Debug)]
pub enum Subscript {
    Index(BuildExpr),
    Slice { start: Option<BuildExpr>, stop: Option<BuildExpr>, step: Option<BuildExpr> },
}

#[derive(Debug)]
pub(super) enum Argument {
    Positional(BuildExpr),
    Named(Box<str>, BuildExpr),
    Star(BuildExpr),
    DoubleStar(BuildExpr),
}

#[derive(Debug)]
pub(super) enum Expression {
    Name(Box<str>),
    Generic(&'static str, Box<[BuildExpr]>, bool),
    None,
    Bool(bool),
    Number(Box<str>),
    String(Box<str>),
    Bytes(Box<[u8]>),
    Tuple(Box<[BuildExpr]>, bool),
    List(Box<[BuildExpr]>, bool),
    Dict(Box<[(BuildExpr, BuildExpr)]>),
    Unary(UnaryOp, BuildExpr),
    Binary(BinaryOp, BuildExpr, BuildExpr),
    Conditional(BuildExpr, BuildExpr, BuildExpr),
    Call(BuildExpr, Box<[Argument]>),
    Attribute(BuildExpr, Box<str>),
    Subscript(BuildExpr, Subscript),
}

impl FragmentBuilder {
    pub fn name(&mut self, name: &str) -> Built<BuildExpr> {
        check_identifier(name)?;
        self.expression(name.len(), || Expression::Name(name.into()))
    }

    pub fn none(&mut self) -> Built<BuildExpr> {
        self.expression(0, || Expression::None)
    }

    pub fn boolean(&mut self, value: bool) -> Built<BuildExpr> {
        self.expression(0, || Expression::Bool(value))
    }

    /// Generate the canonical I-02 spelling, including a plain integer for an
    /// integral value. Use [`Self::num`] to preserve an explicit `num` category.
    pub fn number(&mut self, value: &Num) -> Built<BuildExpr> {
        self.exact_number(value, false)
    }

    /// Generate an `int` expression. The caller supplies the intended category.
    pub fn int(&mut self, value: &Num) -> Built<BuildExpr> {
        if !value.is_integer() {
            return Err(BuildError::Invalid("an int literal requires an integral value"));
        }
        self.number(value)
    }

    /// Generate a `num` expression, retaining the decimal point for integral
    /// values. Non-terminating rationals use the printer's parenthesized division.
    pub fn num(&mut self, value: &Num) -> Built<BuildExpr> {
        self.exact_number(value, true)
    }

    fn exact_number(&mut self, value: &Num, explicit_num: bool) -> Built<BuildExpr> {
        if value.bit_size() > u64::from(self.limits.number_bits) {
            return Err(BuildError::Limit("number bits"));
        }
        let mut text = value.to_string();
        if explicit_num && value.is_integer() {
            text.push_str(".0");
        }
        self.expression(text.len(), || Expression::Number(text.into_boxed_str()))
    }

    pub fn string(&mut self, value: &str) -> Built<BuildExpr> {
        self.expression(value.len(), || Expression::String(value.into()))
    }

    pub fn bytes(&mut self, value: &[u8]) -> Built<BuildExpr> {
        self.expression(value.len(), || Expression::Bytes(value.into()))
    }

    pub fn tuple(&mut self, items: &[BuildExpr]) -> Built<BuildExpr> {
        self.sequence(items, Expression::Tuple)
    }

    pub fn list(&mut self, items: &[BuildExpr]) -> Built<BuildExpr> {
        self.sequence(items, Expression::List)
    }

    fn sequence(
        &mut self,
        items: &[BuildExpr],
        make: impl FnOnce(Box<[BuildExpr]>, bool) -> Expression,
    ) -> Built<BuildExpr> {
        let mut target = !items.is_empty();
        for &item in items {
            target &= self.expr(item)?.is_target();
        }
        self.expression(items.len().saturating_mul(4), || make(items.into(), target))
    }

    pub fn dict(&mut self, items: &[(BuildExpr, BuildExpr)]) -> Built<BuildExpr> {
        for &(key, value) in items {
            self.check_exprs(&[key, value])?;
        }
        self.expression(items.len().saturating_mul(8), || Expression::Dict(items.into()))
    }

    pub fn unary(&mut self, op: UnaryOp, argument: BuildExpr) -> Built<BuildExpr> {
        self.expr(argument)?;
        self.expression(0, || Expression::Unary(op, argument))
    }

    pub fn binary(&mut self, op: BinaryOp, left: BuildExpr, right: BuildExpr) -> Built<BuildExpr> {
        self.expr(left)?;
        let rhs = self.expr(right)?;
        if matches!(op, BinaryOp::Is | BinaryOp::IsNot) && !matches!(rhs, Expression::None) {
            return Err(BuildError::Invalid("is tests require a bare None on the right"));
        }
        self.expression(0, || Expression::Binary(op, left, right))
    }

    pub fn conditional(
        &mut self,
        test: BuildExpr,
        then: BuildExpr,
        otherwise: BuildExpr,
    ) -> Built<BuildExpr> {
        self.check_exprs(&[test, then, otherwise])?;
        self.expression(0, || Expression::Conditional(test, then, otherwise))
    }

    pub fn attribute(&mut self, base: BuildExpr, name: &str) -> Built<BuildExpr> {
        self.expr(base)?;
        check_identifier(name)?;
        self.expression(name.len(), || Expression::Attribute(base, name.into()))
    }

    pub fn subscript(&mut self, base: BuildExpr, index: Subscript) -> Built<BuildExpr> {
        self.expr(base)?;
        match index {
            Subscript::Index(id) => {
                self.expr(id)?;
            }
            Subscript::Slice { start, stop, step } => {
                for id in [start, stop, step].into_iter().flatten() {
                    self.expr(id)?;
                }
            }
        }
        self.expression(0, || Expression::Subscript(base, index))
    }

    pub fn call(&mut self, callee: BuildExpr, arguments: &[BuildArgument<'_>]) -> Built<BuildExpr> {
        self.expr(callee)?;
        let bytes = self.check_arguments(arguments)?;
        self.expression(bytes, || Expression::Call(callee, copy_arguments(arguments)))
    }

    pub fn target(&self, expression: BuildExpr) -> Built<BuildTarget> {
        if !self.expr(expression)?.is_target() {
            return Err(BuildError::Invalid(
                "expected a binding, attribute, index or destructuring target",
            ));
        }
        Ok(BuildTarget(expression))
    }

    pub(super) fn check_arguments(&self, arguments: &[BuildArgument<'_>]) -> Built<usize> {
        let mut names = BTreeSet::new();
        let mut order = 0;
        let mut bytes = arguments.len().saturating_mul(24);
        for &argument in arguments {
            let id = match argument {
                BuildArgument::Positional(id) if order == 0 => id,
                BuildArgument::Named(name, id) if order <= 2 => {
                    order = order.max(1);
                    check_identifier(name)?;
                    bytes = bytes.saturating_add(name.len());
                    if bytes > self.limits.payload_bytes as usize - self.payload {
                        return Err(BuildError::Limit("argument payload bytes"));
                    }
                    if !names.insert(name.nfkc().collect::<String>()) {
                        return Err(BuildError::Invalid("duplicate named argument"));
                    }
                    id
                }
                BuildArgument::Star(id) if order < 2 => {
                    order = 2;
                    id
                }
                BuildArgument::DoubleStar(id) if order < 3 => {
                    order = 3;
                    id
                }
                _ => return Err(BuildError::Invalid("invalid argument order")),
            };
            self.expr(id)?;
        }
        Ok(bytes)
    }
}

impl Expression {
    pub(super) fn is_target(&self) -> bool {
        matches!(
            self,
            Self::Name(_)
                | Self::Attribute(..)
                | Self::Subscript(_, Subscript::Index(_))
                | Self::Tuple(_, true)
                | Self::List(_, true)
        )
    }
}

pub(super) fn copy_arguments(args: &[BuildArgument<'_>]) -> Box<[Argument]> {
    args.iter()
        .map(|arg| match *arg {
            BuildArgument::Positional(id) => Argument::Positional(id),
            BuildArgument::Named(name, id) => Argument::Named(name.into(), id),
            BuildArgument::Star(id) => Argument::Star(id),
            BuildArgument::DoubleStar(id) => Argument::DoubleStar(id),
        })
        .collect()
}
