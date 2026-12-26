use super::{PrintError, Printed, Printer};
use crate::builder::declarations::Declaration;
use crate::builder::statements::{DecoratorKind, Parameter, Statement};
use crate::{BuildDecl, BuildId, BuildStmt, ParameterKind};

impl<E, F: FnMut(&str) -> Result<(), E>> Printer<'_, F> {
    pub(super) fn statement(&mut self, id: BuildStmt, indent: u16) -> Printed<E> {
        let stmt = &self.arena.statements[id.0 as usize];
        let start = self.out.bytes;
        self.nested(|p| {
            p.statement_body(stmt, indent)?;
            p.record(BuildId::Statement(id), start);
            Ok(())
        })
    }

    fn statement_body(&mut self, stmt: &Statement, indent: u16) -> Printed<E> {
        self.indent(indent)?;
        match stmt {
            Statement::Pass => self.emit("pass")?,
            Statement::Break => self.emit("break")?,
            Statement::Continue => self.emit("continue")?,
            Statement::Return(value) => {
                self.emit("return")?;
                if let Some(value) = value {
                    self.emit(" ")?;
                    self.expr(*value)?;
                }
            }
            Statement::Expression(value) => self.expr(*value)?,
            Statement::Assign(target, value) | Statement::Annotated(target, _, value) => {
                self.expr(target.0)?;
                if let Statement::Annotated(_, ty, _) = stmt {
                    self.emit(": ")?;
                    self.expr(ty.0)?;
                }
                self.emit(" = ")?;
                self.expr(*value)?;
            }
            Statement::AugAssign(target, op, value) => {
                self.expr(target.0)?;
                self.emit(" ")?;
                self.emit(op.spelling())?;
                self.emit("= ")?;
                self.expr(*value)?;
            }
            Statement::If(test, body, otherwise) => {
                self.emit("if ")?;
                self.expr(*test)?;
                self.suite(body, indent + 1)?;
                if !otherwise.is_empty() {
                    self.indent(indent)?;
                    self.emit("else")?;
                    self.suite(otherwise, indent + 1)?;
                }
                return Ok(());
            }
            Statement::For(target, iterable, body) => {
                self.emit("for ")?;
                self.expr(target.0)?;
                self.emit(" in ")?;
                self.expr(*iterable)?;
                return self.suite(body, indent + 1);
            }
            Statement::While(test, body) => {
                self.emit("while ")?;
                self.expr(*test)?;
                return self.suite(body, indent + 1);
            }
            Statement::Def(def) => {
                if let Some((kind, args)) = &def.decorator {
                    self.emit(match kind {
                        DecoratorKind::Cell => "@cell",
                        DecoratorKind::Entry => "@entry",
                    })?;
                    if !def.bare {
                        self.arguments(args)?;
                    }
                    self.emit("\n")?;
                    self.indent(indent)?;
                }
                self.emit("def ")?;
                self.emit(&def.name)?;
                self.parameters(&def.parameters)?;
                if let Some(ty) = def.returns {
                    self.emit(" -> ")?;
                    self.expr(ty.0)?;
                }
                return self.suite(&def.body, indent + 1);
            }
            Statement::Class(name, bases, body, abstract_class) => {
                if *abstract_class {
                    self.emit("@abstract\n")?;
                    self.indent(indent)?;
                }
                self.emit("class ")?;
                self.emit(name)?;
                if !bases.is_empty() {
                    self.emit("(")?;
                    self.expr_list(bases)?;
                    self.emit(")")?;
                }
                return self.suite(body, indent + 1);
            }
        }
        self.emit("\n")
    }

    fn parameters(&mut self, parameters: &[Parameter]) -> Printed<E> {
        self.emit("(")?;
        let mut saw_star = false;
        self.comma_list(parameters, |p, param| {
            match param.kind {
                ParameterKind::VarArgs => {
                    saw_star = true;
                    p.emit("*")?;
                }
                ParameterKind::VarKeywords => p.emit("**")?,
                ParameterKind::KeywordOnly if !saw_star => {
                    saw_star = true;
                    p.emit("*, ")?;
                }
                _ => {}
            }
            p.emit(&param.name)?;
            if let Some(ty) = param.annotation {
                p.emit(": ")?;
                p.expr(ty.0)?;
            }
            if let Some(value) = param.default {
                p.emit(if param.annotation.is_some() { " = " } else { "=" })?;
                p.expr(value)?;
            }
            Ok(())
        })?;
        self.emit(")")
    }

    fn suite(&mut self, body: &[BuildStmt], indent: u16) -> Printed<E> {
        self.emit(":\n")?;
        if body.is_empty() {
            self.indent(indent)?;
            return self.emit("pass\n");
        }
        for &id in body {
            self.statement(id, indent)?;
        }
        Ok(())
    }

    fn indent(&mut self, indent: u16) -> Printed<E> {
        let spaces = "                                                                ";
        if indent > self.options.max_depth {
            return Err(PrintError::Limit("indentation"));
        }
        let bytes = usize::from(indent) * 4;
        for _ in 0..bytes / spaces.len() {
            self.emit(spaces)?;
        }
        self.emit(&spaces[..bytes % spaces.len()])
    }

    pub(super) fn declaration(&mut self, id: BuildDecl) -> Printed<E> {
        let start = self.out.bytes;
        let Declaration { path, items } = &self.arena.declarations[id.0 as usize];
        self.emit("load(")?;
        self.string(path)?;
        for (alias, symbol) in items.iter() {
            self.emit(", ")?;
            if let Some(alias) = alias {
                self.emit(alias)?;
                self.emit("=")?;
            }
            self.string(symbol)?;
        }
        self.emit(")\n")?;
        self.record(BuildId::Declaration(id), start);
        Ok(())
    }
}
