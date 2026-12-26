use std::collections::BTreeSet;

use unicode_normalization::UnicodeNormalization;

use super::expressions::{Argument, Expression, copy_arguments};
use super::{
    BuildArgument, BuildError, BuildExpr, BuildStmt, BuildTarget, BuildType, Built,
    FragmentBuilder, check_identifier,
};
use crate::{BinaryOp, ParameterKind};

#[derive(Clone, Copy, Debug)]
pub struct BuildParameter<'a> {
    pub name: &'a str,
    pub kind: ParameterKind,
    pub default: Option<BuildExpr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecoratorKind {
    Cell,
    Entry,
}

#[derive(Clone, Copy, Debug)]
pub struct Decorator<'a> {
    pub kind: DecoratorKind,
    pub arguments: &'a [BuildArgument<'a>],
}

#[derive(Clone, Copy, Debug)]
pub struct AnnotatedParameter<'a> {
    pub parameter: BuildParameter<'a>,
    pub annotation: Option<BuildType>,
}

#[derive(Clone, Copy, Debug)]
pub enum FunctionStyle<'a> {
    Plain,
    TopLevel(Decorator<'a>),
    /// None prints bare @cell. Some prints the explicit argument list.
    ClassCell(Option<&'a [BuildArgument<'a>]>),
}

#[derive(Debug)]
pub(super) struct Parameter {
    pub(super) annotation: Option<BuildType>,
    pub(super) name: Box<str>,
    pub(super) kind: ParameterKind,
    pub(super) default: Option<BuildExpr>,
}

#[derive(Debug)]
pub(super) struct Definition {
    pub(super) returns: Option<BuildType>,
    pub(super) method: bool,
    pub(super) bare: bool,
    pub(super) name: Box<str>,
    pub(super) parameters: Box<[Parameter]>,
    pub(super) decorator: Option<(DecoratorKind, Box<[Argument]>)>,
    pub(super) body: Box<[BuildStmt]>,
}

#[derive(Debug)]
pub(super) enum Statement {
    Pass,
    Break,
    Continue,
    Return(Option<BuildExpr>),
    Expression(BuildExpr),
    Assign(BuildTarget, BuildExpr),
    Annotated(BuildTarget, BuildType, BuildExpr),
    AugAssign(BuildTarget, BinaryOp, BuildExpr),
    If(BuildExpr, Box<[BuildStmt]>, Box<[BuildStmt]>),
    For(BuildTarget, BuildExpr, Box<[BuildStmt]>),
    While(BuildExpr, Box<[BuildStmt]>),
    Def(Box<Definition>),
    Class(Box<str>, Box<[BuildExpr]>, Box<[BuildStmt]>, bool),
}

impl FragmentBuilder {
    pub fn pass(&mut self) -> Built<BuildStmt> {
        self.statement(0, || Statement::Pass)
    }

    pub fn break_loop(&mut self) -> Built<BuildStmt> {
        self.statement(0, || Statement::Break)
    }

    pub fn continue_loop(&mut self) -> Built<BuildStmt> {
        self.statement(0, || Statement::Continue)
    }

    pub fn return_value(&mut self, value: Option<BuildExpr>) -> Built<BuildStmt> {
        if let Some(id) = value {
            self.expr(id)?;
        }
        self.statement(0, || Statement::Return(value))
    }

    pub fn expression_statement(&mut self, expression: BuildExpr) -> Built<BuildStmt> {
        self.expr(expression)?;
        self.statement(0, || Statement::Expression(expression))
    }

    pub fn assign(&mut self, target: BuildTarget, value: BuildExpr) -> Built<BuildStmt> {
        self.target(target.0)?;
        self.expr(value)?;
        self.statement(0, || Statement::Assign(target, value))
    }

    pub fn annotated_assign(
        &mut self,
        target: BuildTarget,
        annotation: BuildType,
        value: BuildExpr,
    ) -> Built<BuildStmt> {
        if !matches!(self.expr(target.0)?, Expression::Name(_)) {
            return Err(BuildError::Invalid("annotate a single name"));
        }
        self.check_exprs(&[annotation.0, value])?;
        self.statement(0, || Statement::Annotated(target, annotation, value))
    }

    pub fn augment(
        &mut self,
        target: BuildTarget,
        op: BinaryOp,
        value: BuildExpr,
    ) -> Built<BuildStmt> {
        self.target(target.0)?;
        if op.power() <= 5
            || matches!(self.expr(target.0)?, Expression::Tuple(..) | Expression::List(..))
        {
            return Err(BuildError::Invalid("invalid augmented assignment"));
        }
        self.expr(value)?;
        self.statement(0, || Statement::AugAssign(target, op, value))
    }

    pub fn if_then(
        &mut self,
        test: BuildExpr,
        body: &[BuildStmt],
        otherwise: &[BuildStmt],
    ) -> Built<BuildStmt> {
        self.expr(test)?;
        let bytes = self.block(body)?.saturating_add(self.block(otherwise)?);
        self.statement(bytes, || Statement::If(test, body.into(), otherwise.into()))
    }

    pub fn for_loop(
        &mut self,
        target: BuildTarget,
        iter: BuildExpr,
        body: &[BuildStmt],
    ) -> Built<BuildStmt> {
        self.target(target.0)?;
        self.expr(iter)?;
        let bytes = self.block(body)?;
        self.statement(bytes, || Statement::For(target, iter, body.into()))
    }

    pub fn while_loop(&mut self, test: BuildExpr, body: &[BuildStmt]) -> Built<BuildStmt> {
        self.expr(test)?;
        let bytes = self.block(body)?;
        self.statement(bytes, || Statement::While(test, body.into()))
    }

    pub fn define(
        &mut self,
        name: &str,
        parameters: &[BuildParameter<'_>],
        decorator: Option<Decorator<'_>>,
        body: &[BuildStmt],
    ) -> Built<BuildStmt> {
        let style = decorator.map_or(FunctionStyle::Plain, FunctionStyle::TopLevel);
        self.definition(name, parameters, &[], None, style, body)
    }

    pub fn define_v2(
        &mut self,
        name: &str,
        parameters: &[AnnotatedParameter<'_>],
        returns: Option<BuildType>,
        style: FunctionStyle<'_>,
        body: &[BuildStmt],
    ) -> Built<BuildStmt> {
        if parameters.len().saturating_mul(40) > self.limits.payload_bytes as usize - self.payload {
            return Err(BuildError::Limit("parameter payload bytes"));
        }
        let mut plain = Vec::with_capacity(parameters.len());
        for p in parameters {
            if let Some(t) = p.annotation {
                self.expr(t.0)?;
            }
            plain.push(p.parameter);
        }
        if let Some(t) = returns {
            self.expr(t.0)?;
        }
        self.definition(name, &plain, parameters, returns, style, body)
    }

    fn definition(
        &mut self,
        name: &str,
        parameters: &[BuildParameter<'_>],
        typed: &[AnnotatedParameter<'_>],
        returns: Option<BuildType>,
        style: FunctionStyle<'_>,
        body: &[BuildStmt],
    ) -> Built<BuildStmt> {
        check_identifier(name)?;
        let method = matches!(style, FunctionStyle::ClassCell(_));
        let bare = matches!(style, FunctionStyle::ClassCell(None));
        let decorator = match style {
            FunctionStyle::Plain => None,
            FunctionStyle::TopLevel(d) => Some(d),
            FunctionStyle::ClassCell(args) => {
                if !matches!(parameters.first(), Some(p) if p.kind == ParameterKind::Normal && p.default.is_none())
                {
                    return Err(BuildError::Invalid("cell method requires a receiver"));
                }
                Some(Decorator { kind: DecoratorKind::Cell, arguments: args.unwrap_or_default() })
            }
        };
        let mut bytes = name.len().saturating_add(self.block(body)?);
        bytes = bytes.saturating_add(self.check_parameters(parameters)?);
        bytes = bytes.saturating_add(typed.len().saturating_mul(8));
        if let Some(decorator) = decorator {
            bytes = bytes.saturating_add(self.check_arguments(decorator.arguments)?);
            self.check_decorator(decorator, parameters, method)?;
        }
        self.statement(bytes, || {
            Statement::Def(Box::new(Definition {
                returns,
                method,
                bare,
                name: name.into(),
                parameters: parameters
                    .iter()
                    .enumerate()
                    .map(|(i, p)| Parameter {
                        annotation: typed.get(i).and_then(|a| a.annotation),
                        name: p.name.into(),
                        kind: p.kind,
                        default: p.default,
                    })
                    .collect(),
                decorator: decorator.map(|d| (d.kind, copy_arguments(d.arguments))),
                body: body.into(),
            }))
        })
    }

    pub fn class(
        &mut self,
        name: &str,
        bases: &[BuildExpr],
        body: &[BuildStmt],
    ) -> Built<BuildStmt> {
        self.class_declaration(name, bases, body, false)
    }

    pub fn abstract_class(
        &mut self,
        name: &str,
        bases: &[BuildExpr],
        body: &[BuildStmt],
    ) -> Built<BuildStmt> {
        self.class_declaration(name, bases, body, true)
    }

    fn class_declaration(
        &mut self,
        name: &str,
        bases: &[BuildExpr],
        body: &[BuildStmt],
        abstract_class: bool,
    ) -> Built<BuildStmt> {
        check_identifier(name)?;
        self.check_exprs(bases)?;
        let bytes = body.len().saturating_mul(4);
        for (index, &id) in body.iter().enumerate() {
            let valid = match self.stmt(id)? {
                Statement::Pass | Statement::Annotated(..) => true,
                Statement::Assign(BuildTarget(target), _) => {
                    matches!(self.expr(*target)?, Expression::Name(_))
                }
                Statement::Def(def) => {
                    if def.decorator.is_some() && !def.method {
                        return Err(BuildError::Invalid("decorator requires module top level"));
                    }
                    !name.nfkc().eq(def.name.nfkc())
                        || (!def.method
                            && matches!(def.parameters.as_ref(), [p] if p.kind == ParameterKind::Normal && p.default.is_none()))
                }
                Statement::Expression(expr) if index == 0 => {
                    matches!(self.expr(*expr)?, Expression::String(_))
                }
                _ => false,
            };
            if !valid {
                return Err(BuildError::Invalid("invalid class body"));
            }
        }
        let bytes = bytes.saturating_add(name.len()).saturating_add(bases.len().saturating_mul(4));
        self.statement(bytes, || {
            Statement::Class(name.into(), bases.into(), body.into(), abstract_class)
        })
    }

    fn block(&self, body: &[BuildStmt]) -> Built<usize> {
        for &id in body {
            match self.stmt(id)? {
                Statement::Class(..) => {
                    return Err(BuildError::Invalid("class requires module top level"));
                }
                Statement::Def(def) if def.decorator.is_some() => {
                    return Err(BuildError::Invalid("decorator requires module top level"));
                }
                _ => {}
            }
        }
        Ok(body.len().saturating_mul(4))
    }

    fn check_decorator(
        &self,
        decorator: Decorator<'_>,
        parameters: &[BuildParameter<'_>],
        method: bool,
    ) -> Built<()> {
        let mut has_tech = false;
        for &arg in decorator.arguments {
            if method
                && !matches!(arg, BuildArgument::Named(name, _) if name.nfkc().eq("name".chars())
                    || name.nfkc().eq("check_flatten".chars()))
            {
                return Err(BuildError::Invalid(
                    "only name= and check_flatten= are available on cell methods",
                ));
            }
            let BuildArgument::Named(name, value) = arg else {
                continue;
            };
            has_tech |= name.nfkc().eq("tech".chars());
            if decorator.kind == DecoratorKind::Cell
                && name.nfkc().eq("name".chars())
                && !matches!(self.expr(value)?, Expression::String(_))
            {
                return Err(BuildError::Invalid("cell name template requires a string"));
            }
        }
        if !method && !has_tech {
            return Err(BuildError::Invalid("decorator requires tech="));
        }
        if decorator.kind == DecoratorKind::Entry && !parameters.is_empty() {
            return Err(BuildError::Invalid("entry takes no parameters"));
        }
        if decorator.kind == DecoratorKind::Cell
            && parameters.iter().any(|p| p.name.nfkc().eq("name".chars()))
        {
            return Err(BuildError::Invalid("cell parameter name is reserved"));
        }
        Ok(())
    }

    fn check_parameters(&self, parameters: &[BuildParameter<'_>]) -> Built<usize> {
        let mut names = BTreeSet::new();
        let mut order = 0;
        let mut has_default = false;
        let mut bytes = parameters.len().saturating_mul(32);
        for p in parameters {
            bytes = bytes.saturating_add(p.name.len());
            if bytes > self.limits.payload_bytes as usize - self.payload {
                return Err(BuildError::Limit("parameter payload bytes"));
            }
            check_identifier(p.name)?;
            if !names.insert(p.name.nfkc().collect::<String>()) {
                return Err(BuildError::Invalid("duplicate parameter"));
            }
            if let Some(id) = p.default {
                self.expr(id)?;
            }
            order = match p.kind {
                ParameterKind::Normal if order == 0 && (p.default.is_some() || !has_default) => {
                    has_default |= p.default.is_some();
                    0
                }
                ParameterKind::VarArgs if order == 0 && p.default.is_none() => 1,
                ParameterKind::KeywordOnly if order <= 1 => 1,
                ParameterKind::VarKeywords if order <= 1 && p.default.is_none() => 2,
                _ => return Err(BuildError::Invalid("invalid parameter order or default")),
            };
        }
        Ok(bytes)
    }
}
