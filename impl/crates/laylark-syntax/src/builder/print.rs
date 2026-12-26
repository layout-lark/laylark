mod expressions;
mod statements;

use laylark_diag::Span;

use super::declarations::ModuleItem;
use super::statements::Statement;
use super::{BuildId, BuildTarget, BuiltFragment, BuiltModule, Fragment, FragmentBuilder};
use crate::{BinaryOp, Limits, UnaryOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperandSide {
    Left,
    Right,
}

/// Surrounding expression grammar at the insertion site.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExpressionContext {
    #[default]
    Root,
    Operand(BinaryOp, OperandSide),
    UnaryOperand(UnaryOp),
    Callee,
    MemberBase,
    ConditionalTest,
    ConditionalThen,
    ConditionalElse,
}

impl ExpressionContext {
    fn minimum(self) -> u8 {
        match self {
            Self::Root | Self::ConditionalElse => 1,
            Self::Operand(op, OperandSide::Left) => op.left_min(),
            Self::Operand(op, OperandSide::Right) => op.right_min(),
            Self::UnaryOperand(op) => op.power(),
            Self::Callee | Self::MemberBase => 14,
            Self::ConditionalTest | Self::ConditionalThen => 2,
        }
    }
}

/// Characters immediately adjacent to a replacement, including existing whitespace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adjacent {
    pub before: Option<char>,
    pub after: Option<char>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FragmentPosition {
    Expression {
        context: ExpressionContext,
        adjacent: Adjacent,
    },
    Target {
        adjacent: Adjacent,
    },
    /// A whole statement, with room for its first indentation and final line break.
    Statement {
        indent: u16,
    },
}

impl Default for FragmentPosition {
    fn default() -> Self {
        Self::Expression { context: ExpressionContext::Root, adjacent: Adjacent::default() }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PrintOptions {
    pub max_bytes: u32,
    pub max_depth: u16,
    pub record_ranges: bool,
}

impl Default for PrintOptions {
    fn default() -> Self {
        Self { max_bytes: Limits::DEFAULT.source_bytes, max_depth: 128, record_ranges: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmittedRange {
    pub id: BuildId,
    pub span: Span,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PrintOutput {
    pub bytes: u32,
    /// Ranges relative to the emitted text. Shared children have one entry per occurrence.
    pub ranges: Vec<EmittedRange>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PrintError<E> {
    InvalidPosition,
    Limit(&'static str),
    Sink(E),
}

impl<E: std::fmt::Display> std::fmt::Display for PrintError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPosition => f.write_str("fragment does not fit this position"),
            Self::Limit(kind) => write!(f, "printer limit exceeded ({kind})"),
            Self::Sink(error) => write!(f, "text sink failed: {error}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PrintError<E> {}

/// Stream a complete UTF-8 module. The caller owns any partially written output on failure.
pub fn write_module<E>(
    module: &BuiltModule,
    options: &PrintOptions,
    sink: impl FnMut(&str) -> Result<(), E>,
) -> Result<PrintOutput, PrintError<E>> {
    let mut p = Printer::new(&module.arena, *options, Adjacent::default(), sink);
    p.emit(module.marker)?;
    p.record(BuildId::Marker, 0);
    p.emit("\n")?;
    for item in &module.body {
        match *item {
            ModuleItem::Statement(id) => p.statement(id, 0)?,
            ModuleItem::Declaration(id) => p.declaration(id)?,
        }
    }
    p.finish()
}

/// Stream a checked fragment, adding parentheses or separating whitespace for its position.
pub fn write_fragment<E>(
    fragment: BuiltFragment<'_>,
    position: FragmentPosition,
    options: &PrintOptions,
    sink: impl FnMut(&str) -> Result<(), E>,
) -> Result<PrintOutput, PrintError<E>> {
    let adjacent = match position {
        FragmentPosition::Expression { adjacent, .. } | FragmentPosition::Target { adjacent } => {
            adjacent
        }
        FragmentPosition::Statement { .. } => Adjacent::default(),
    };
    let mut p = Printer::new(fragment.arena, *options, adjacent, sink);
    match (fragment.root, position) {
        (Fragment::Expression(id), FragmentPosition::Expression { context, .. }) => {
            p.expression(id, context.minimum(), context == ExpressionContext::MemberBase)?;
        }
        (Fragment::Target(BuildTarget(id)), FragmentPosition::Target { .. }) => p.expr(id)?,
        (Fragment::Statement(id), FragmentPosition::Statement { indent }) => {
            let statement = &fragment.arena.statements[id.0 as usize];
            if indent != 0
                && (matches!(statement, Statement::Class(..))
                    || matches!(statement, Statement::Def(def) if def.decorator.is_some()))
            {
                return Err(PrintError::InvalidPosition);
            }
            p.statement(id, indent)?;
        }
        _ => return Err(PrintError::InvalidPosition),
    }
    p.finish()
}

type Printed<E> = Result<(), PrintError<E>>;

struct Printer<'a, F> {
    arena: &'a FragmentBuilder,
    sink: F,
    options: PrintOptions,
    out: PrintOutput,
    adjacent: Adjacent,
    last: Option<char>,
    prefix: u32,
    depth: u16,
}

fn separates(left: Option<char>, right: Option<char>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return false;
    };
    let word = crate::lex::identifier::rest;
    (word(left) && (word(right) || matches!(right, '\'' | '"')))
        || (left.is_ascii_digit() && right == '.')
        || (left == '.' && (right.is_ascii_digit() || right == '.'))
        || matches!(
            (left, right),
            ('*', '*')
                | ('/', '/')
                | ('<', '<')
                | ('>', '>')
                | ('-', '>')
                | (
                    '+' | '-'
                        | '*'
                        | '/'
                        | '%'
                        | '<'
                        | '>'
                        | '='
                        | '!'
                        | '&'
                        | '|'
                        | '^'
                        | ':'
                        | '@',
                    '='
                )
        )
}

impl<'a, E, F: FnMut(&str) -> Result<(), E>> Printer<'a, F> {
    fn new(
        arena: &'a FragmentBuilder,
        mut options: PrintOptions,
        adjacent: Adjacent,
        sink: F,
    ) -> Self {
        let max = PrintOptions::default();
        options.max_bytes = options.max_bytes.min(max.max_bytes);
        options.max_depth = options.max_depth.min(max.max_depth);
        Self {
            arena,
            sink,
            options,
            out: PrintOutput::default(),
            adjacent,
            last: None,
            prefix: 0,
            depth: 0,
        }
    }

    fn finish(mut self) -> Result<PrintOutput, PrintError<E>> {
        if separates(self.last, self.adjacent.after) {
            self.raw(" ")?;
        }
        Ok(self.out)
    }

    fn emit(&mut self, text: &str) -> Printed<E> {
        if text.is_empty() {
            return Ok(());
        }
        if self.out.bytes == 0 && separates(self.adjacent.before, text.chars().next()) {
            self.raw(" ")?;
            self.prefix = 1;
        }
        self.last = text.chars().next_back();
        self.raw(text)
    }

    fn raw(&mut self, text: &str) -> Printed<E> {
        if text.len() > (self.options.max_bytes - self.out.bytes) as usize {
            return Err(PrintError::Limit("output bytes"));
        }
        (self.sink)(text).map_err(PrintError::Sink)?;
        self.out.bytes += crate::source::offset(text.len());
        Ok(())
    }

    fn record(&mut self, id: BuildId, start: u32) {
        if self.options.record_ranges {
            self.out.ranges.push(EmittedRange {
                id,
                span: Span { start: start.max(self.prefix), end: self.out.bytes },
            });
        }
    }

    fn nested(&mut self, print: impl FnOnce(&mut Self) -> Printed<E>) -> Printed<E> {
        if self.depth >= self.options.max_depth {
            return Err(PrintError::Limit("nesting"));
        }
        self.depth += 1;
        let result = print(self);
        self.depth -= 1;
        result
    }

    fn comma_list<T>(
        &mut self,
        items: &[T],
        mut item: impl FnMut(&mut Self, &T) -> Printed<E>,
    ) -> Printed<E> {
        for (i, value) in items.iter().enumerate() {
            if i != 0 {
                self.emit(", ")?;
            }
            item(self, value)?;
        }
        Ok(())
    }
}
