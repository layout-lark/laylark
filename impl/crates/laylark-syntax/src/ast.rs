//! Typed arenas and source coordinates shared by the validator and interpreter.

use laylark_diag::Span;
use laylark_num::{Num, NumError};

use crate::Cst;

mod review;
pub use review::Member;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExprId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StmtId(pub(crate) u32);

/// Half-open intervals in the original source and its concrete token array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AstHead {
    pub span: Span,
    pub first_token: u32,
    pub end_token: u32,
}

const _: () = assert!(std::mem::size_of::<AstHead>() == 16);

#[derive(Debug)]
pub struct AstNode<T> {
    pub head: AstHead,
    pub kind: T,
}

#[derive(Debug)]
pub struct Name {
    pub span: Span,
    pub(crate) canonical: Option<Box<str>>,
}

impl Name {
    pub fn text<'a>(&'a self, cst: &'a Cst) -> &'a str {
        self.canonical.as_deref().unwrap_or_else(|| text(cst, self.span))
    }
}

pub(crate) fn text(cst: &Cst, span: Span) -> &str {
    cst.source().slice(span).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or_default()
}

#[derive(Clone, Copy, Debug)]
pub struct NumberLiteral(pub(crate) Span);

impl NumberLiteral {
    pub fn spelling(self, cst: &Cst) -> &str {
        text(cst, self.0)
    }

    /// Whether this token spells an `int` (review §9.25, L2). Read the source
    /// category before conversion because `1`, `1.0` and `1e0` have the same exact value.
    pub fn is_int_literal(self, cst: &Cst) -> bool {
        let spelling = self.spelling(cst);
        // E is a digit in hexadecimal integers. Only decimal tokens have exponents.
        matches!(spelling.as_bytes(), [b'0', b'x' | b'X' | b'o' | b'O', ..])
            || !spelling.contains(['.', 'e', 'E'])
    }

    pub fn value(self, cst: &Cst, max_bits: u64) -> Result<Num, NumError> {
        Num::from_literal(self.spelling(cst), max_bits)
    }
}

#[derive(Debug)]
pub enum Expr {
    Name(Name),
    None,
    Bool(bool),
    Number(NumberLiteral),
    String(Box<str>),
    Bytes(Box<[u8]>),
    Formatted(Box<[StringPart]>),
    Group(ExprId),
    Tuple(Box<[ExprId]>),
    List(Box<[ExprId]>),
    Dict(Box<[(Option<ExprId>, ExprId)]>),
    Unary(&'static str, ExprId),
    Binary(&'static str, ExprId, ExprId),
    Logic(&'static str, Box<[ExprId]>),
    Compare(ExprId, Box<[(&'static str, ExprId)]>),
    Conditional { test: ExprId, then: ExprId, otherwise: ExprId },
    Call { function: ExprId, args: Box<[Argument]> },
    Attribute(ExprId, Name),
    Subscript(ExprId, ExprId),
    Slice(Option<ExprId>, Option<ExprId>, Option<ExprId>),
    Lambda(Box<[Parameter]>, ExprId),
    Comprehension { element: ExprId, value: Option<ExprId>, clauses: Box<[Clause]> },
    Star(ExprId),
    Excluded(crate::check::Rule),
}

#[derive(Debug)]
pub enum StringPart {
    Text(Box<str>),
    Field(ExprId),
}

#[derive(Debug)]
pub struct Clause {
    pub target: ExprId,
    pub iter: ExprId,
    pub filters: Box<[ExprId]>,
}

#[derive(Debug)]
pub enum Argument {
    Positional(ExprId),
    Named(Name, ExprId),
    Star(ExprId),
    DoubleStar(ExprId),
}

/// Fresh source at one argument or nested literal edge. Children are expression
/// IDs in the same tree. A comprehension's IDs are reused for every iteration.
#[derive(Clone, Copy, Debug)]
pub enum DirectContainer<'a> {
    /// A tuple passes context to direct children without acquiring a mutable label.
    Tuple(&'a [ExprId]),
    List(&'a [ExprId]),
    Dict(&'a [(Option<ExprId>, ExprId)]),
    ListComprehension {
        element: ExprId,
    },
    DictComprehension {
        key: ExprId,
        value: ExprId,
    },
}

impl Ast {
    /// Inspect only the current edge. Do not follow aliases, calls or conditionals.
    pub fn direct_container(&self, id: ExprId) -> Option<DirectContainer<'_>> {
        Some(match &self.expression(self.ungroup(id)).kind {
            Expr::Tuple(items) => DirectContainer::Tuple(items),
            Expr::List(items) => DirectContainer::List(items),
            Expr::Dict(items) => DirectContainer::Dict(items),
            Expr::Comprehension { element, value: None, .. } => {
                DirectContainer::ListComprehension { element: *element }
            }
            Expr::Comprehension { element, value: Some(value), .. } => {
                DirectContainer::DictComprehension { key: *element, value: *value }
            }
            _ => return None,
        })
    }
}

impl Argument {
    /// Range from the keyword through its value in the owning AST, including
    /// intervening trivia and grouping but excluding the comma. Each repeated
    /// keyword has its own range. Other argument forms return None.
    pub fn named_span(&self, ast: &Ast) -> Option<Span> {
        let Self::Named(name, value) = self else { return None };
        Some(Span { start: name.span.start, end: ast.expression(*value).head.span.end })
    }

    /// Keep this origin with the evaluated argument until its formal is known.
    pub fn direct_container<'a>(&self, ast: &'a Ast) -> Option<DirectContainer<'a>> {
        match *self {
            Self::Positional(id) | Self::Named(_, id) => ast.direct_container(id),
            Self::Star(_) | Self::DoubleStar(_) => None,
        }
    }

    pub fn value(&self) -> ExprId {
        match *self {
            Self::Positional(id) | Self::Named(_, id) | Self::Star(id) | Self::DoubleStar(id) => id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterKind {
    Normal,
    KeywordOnly,
    VarArgs,
    VarKeywords,
}

#[derive(Debug)]
pub struct Parameter {
    pub name: Name,
    pub kind: ParameterKind,
    pub default: Option<ExprId>,
    pub(crate) annotation: Option<ExprId>,
}

#[derive(Debug)]
pub enum Stmt {
    Marker,
    Expr(ExprId),
    Assign(Box<[ExprId]>, ExprId),
    AugAssign(&'static str, ExprId, ExprId),
    If { test: ExprId, body: Block, otherwise: Block },
    For { target: ExprId, iter: ExprId, body: Block, otherwise: Block },
    While { test: ExprId, body: Block, otherwise: Block },
    Def(Box<Definition>),
    Class { name: Name, bases: Box<[Argument]>, decorators: Box<[ExprId]>, body: Block },
    Return(Option<ExprId>),
    Break,
    Continue,
    Pass,
    Excluded(crate::check::Rule),
}

pub type Block = Box<[StmtId]>;

#[derive(Debug)]
pub struct Definition {
    pub name: Name,
    pub parameters: Box<[Parameter]>,
    pub decorators: Box<[ExprId]>,
    pub body: Block,
    pub(crate) return_annotation: Option<ExprId>,
}

#[derive(Default, Debug)]
pub struct Ast {
    pub(crate) expressions: Vec<AstNode<Expr>>,
    pub(crate) statements: Vec<AstNode<Stmt>>,
    pub(crate) body: Block,
    pub(crate) info: ModuleInfo,
    pub(crate) review: Box<review::Review>,
}

impl Ast {
    pub fn expression(&self, id: ExprId) -> &AstNode<Expr> {
        &self.expressions[id.0 as usize]
    }

    pub fn expressions(&self) -> impl ExactSizeIterator<Item = (ExprId, &AstNode<Expr>)> {
        self.expressions
            .iter()
            .enumerate()
            .map(|(i, node)| (ExprId(crate::source::offset(i)), node))
    }

    pub fn statement(&self, id: StmtId) -> &AstNode<Stmt> {
        &self.statements[id.0 as usize]
    }

    pub fn body(&self) -> &[StmtId] {
        &self.body
    }

    pub fn info(&self) -> &ModuleInfo {
        &self.info
    }

    pub(crate) fn ungroup(&self, mut id: ExprId) -> ExprId {
        while let Expr::Group(inner) = self.expression(id).kind {
            id = inner;
        }
        id
    }

    pub(crate) fn definition_span(&self, cst: &Cst, id: StmtId) -> Span {
        let node = self.statement(id);
        let head = node.head;
        let keyword = match node.kind {
            Stmt::Class { .. } => b"class".as_slice(),
            _ => b"def",
        };
        cst.tokens()[head.first_token as usize..head.end_token as usize]
            .iter()
            .find(|t| cst.source().slice(t.span) == Some(keyword))
            .map_or(head.span, |t| t.span)
    }
}

#[derive(Default, Debug)]
pub struct ModuleInfo {
    pub imports: Vec<Import>,
    pub cell_templates: Vec<CellTemplate>,
}

/// A decoded cell-name template, anchored at the original `name=` literal.
#[derive(Debug)]
pub struct CellTemplate {
    pub definition: StmtId,
    pub anchor: Span,
    pub parts: Box<[TemplatePart]>,
}

#[derive(Debug)]
pub enum TemplatePart {
    Text(Box<str>),
    Field(Box<TemplateField>),
}

/// A template field parsed from decoded text. Its node spans address this field's snapshot.
#[derive(Debug)]
pub struct TemplateField {
    pub cst: Cst,
    pub ast: Ast,
    pub root: ExprId,
}

#[derive(Debug)]
pub enum Import {
    /// Direct module-level load. Path and symbol IDs refer to single string literals.
    /// The decoded path is unvalidated until the loader executes this statement.
    Load { statement: StmtId, path: ExprId, symbols: Vec<LoadSymbol> },
}

#[derive(Debug)]
pub struct LoadSymbol {
    pub alias: Option<Span>,
    pub symbol: ExprId,
}
