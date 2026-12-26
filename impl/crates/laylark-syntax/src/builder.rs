//! Typed construction of generated syntax. Parsed trees keep their independent source spans.

mod declarations;
mod expressions;
mod print;
mod statements;
mod types;

use crate::lex::identifier;
use crate::source::offset;

pub use declarations::*;
pub use expressions::{BuildArgument, Subscript};
pub use print::*;
pub use statements::{AnnotatedParameter, BuildParameter, Decorator, DecoratorKind, FunctionStyle};
pub use types::{BuildType, ContainerType};

use declarations::Declaration;
use expressions::Expression;
use statements::Statement;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildExpr(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildStmt(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildDecl(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildTarget(BuildExpr);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildId {
    Expression(BuildExpr),
    Statement(BuildStmt),
    Declaration(BuildDecl),
    Marker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fragment {
    Expression(BuildExpr),
    Statement(BuildStmt),
    Target(BuildTarget),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    Invalid(&'static str),
    Limit(&'static str),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::Limit(reason) => write!(f, "builder limit exceeded ({reason})"),
        }
    }
}

impl std::error::Error for BuildError {}

type Built<T> = Result<T, BuildError>;

#[derive(Clone, Copy, Debug)]
pub struct BuildLimits {
    /// Total expression, statement and declaration count.
    pub nodes: u32,
    /// Combined stored text and list payload, using target-independent charges.
    pub payload_bytes: u32,
    /// I-02 bit size of each generated exact number.
    pub number_bits: u32,
}

impl Default for BuildLimits {
    fn default() -> Self {
        Self { nodes: 1_000_000, payload_bytes: 16 * 1024 * 1024, number_bits: 65_536 }
    }
}

/// An arena for statements, expressions and targets. Handles belong to the issuing builder.
/// Reusing a child emits it at each use. Construction only links to existing nodes.
#[derive(Debug)]
pub struct FragmentBuilder {
    limits: BuildLimits,
    payload: usize,
    expressions: Vec<Expression>,
    statements: Vec<Statement>,
    declarations: Vec<Declaration>,
}

impl Default for FragmentBuilder {
    fn default() -> Self {
        Self::new(BuildLimits::default())
    }
}

impl FragmentBuilder {
    pub fn new(limits: BuildLimits) -> Self {
        let max = BuildLimits::default();
        Self {
            limits: BuildLimits {
                nodes: limits.nodes.min(max.nodes),
                payload_bytes: limits.payload_bytes.min(max.payload_bytes),
                number_bits: limits.number_bits.min(max.number_bits),
            },
            payload: 0,
            expressions: Vec::new(),
            statements: Vec::new(),
            declarations: Vec::new(),
        }
    }

    pub fn fragment(&self, root: Fragment) -> Built<BuiltFragment<'_>> {
        match root {
            Fragment::Expression(id) => {
                self.expr(id)?;
            }
            Fragment::Target(BuildTarget(id)) => {
                self.target(id)?;
            }
            Fragment::Statement(id) => {
                self.stmt(id)?;
            }
        }
        Ok(BuiltFragment { arena: self, root })
    }

    fn expr(&self, id: BuildExpr) -> Built<&Expression> {
        self.expressions.get(id.0 as usize).ok_or(BuildError::Invalid("unknown expression ID"))
    }

    fn stmt(&self, id: BuildStmt) -> Built<&Statement> {
        self.statements.get(id.0 as usize).ok_or(BuildError::Invalid("unknown statement ID"))
    }

    fn admit(&mut self, bytes: usize) -> Built<()> {
        let nodes = self.expressions.len() + self.statements.len() + self.declarations.len();
        if nodes >= self.limits.nodes as usize {
            return Err(BuildError::Limit("nodes"));
        }
        self.charge(bytes)
    }

    fn charge(&mut self, bytes: usize) -> Built<()> {
        let total = self.payload.saturating_add(bytes);
        if total > self.limits.payload_bytes as usize {
            return Err(BuildError::Limit("payload bytes"));
        }
        self.payload = total;
        Ok(())
    }

    fn expression(&mut self, bytes: usize, make: impl FnOnce() -> Expression) -> Built<BuildExpr> {
        self.admit(bytes)?;
        let id = BuildExpr(offset(self.expressions.len()));
        self.expressions.push(make());
        Ok(id)
    }

    fn statement(&mut self, bytes: usize, make: impl FnOnce() -> Statement) -> Built<BuildStmt> {
        self.admit(bytes)?;
        let id = BuildStmt(offset(self.statements.len()));
        self.statements.push(make());
        Ok(id)
    }

    fn check_exprs(&self, ids: &[BuildExpr]) -> Built<()> {
        for &id in ids {
            self.expr(id)?;
        }
        Ok(())
    }
}

pub struct BuiltFragment<'a> {
    arena: &'a FragmentBuilder,
    root: Fragment,
}

fn check_identifier(name: &str) -> Built<()> {
    if !identifier::valid(name) {
        return Err(BuildError::Invalid("invalid identifier"));
    }
    Ok(())
}
