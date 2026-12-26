mod expr;
mod lists;
mod statement;
mod template;

use laylark_diag::{Code, Diagnostic, ErrorCode, LineIndex, Loc, OtherCode, Span, TextLoc, codes};
use unicode_normalization::UnicodeNormalization;

use crate::ast::text;
use crate::check::{self, Rule};
use crate::lex::{Rescan, rescan};
use crate::source::{Phase, offset};
use crate::{
    Ast, AstHead, AstNode, Cst, Expr, ExprId, Limits, Name, Source, Stmt, StmtId, TokenKind as K,
    parse_cst,
};

pub(crate) use template::template;

#[derive(Clone, Copy, Debug, Default)]
pub struct ParseOptions {
    pub limits: Limits,
}

#[derive(Debug)]
pub struct ParsedFile {
    pub source: Source,
    pub cst: Option<Cst>,
    pub ast: Option<Ast>,
    pub diagnostic: Option<Box<Diagnostic>>,
}

impl ParsedFile {
    pub fn module(&self) -> Option<crate::ModuleRef<'_>> {
        Some(crate::ModuleRef { cst: self.cst.as_ref()?, ast: self.ast.as_ref()? })
    }
}

pub use parse_v2 as parse;

/// Parse a Laylark 0.2 module. Run [`crate::resolve`] for static name checks.
pub fn parse_v2(source: Source, options: &ParseOptions) -> ParsedFile {
    let cst = match parse_cst(source.clone(), options.limits) {
        Ok(tree) => tree,
        Err(abort) => {
            return ParsedFile { source, cst: None, ast: None, diagnostic: Some(abort.diagnostic) };
        }
    };
    let result = module(&cst, options.limits.capped());
    let (ast, diagnostic) = match result {
        Ok(ast) => (Some(ast), None),
        Err(error) => (None, Some(error)),
    };
    ParsedFile { source, cst: Some(cst), ast, diagnostic }
}

fn module(cst: &Cst, limits: Limits) -> Result<Ast, Box<Diagnostic>> {
    let mut p = Parser::new(cst);
    let header = p.file_header();
    // A body scan failure can evict an earlier docstring or marker error
    // from the bounded CST diagnostics. Check every lexical phase in the
    // prefix, including f-string fields, even if the marker is malformed.
    if !cst.diagnostics().is_empty() {
        let prefix = &cst.source().bytes()[..header.end as usize];
        let issues = rescan(prefix, limits, Rescan::Header)
            .map_err(|limit| limit.abort(cst.source().clone()).diagnostic)?;
        if let Some(d) = issues.finish(cst.source()).pop() {
            return Err(Box::new(d));
        }
    }
    // Only a recognized version preempts body lexical errors (§1.5.2).
    if header.recognized
        && let Err(error) = header.marker
    {
        return Err(error.render(cst));
    }
    let mut phase = cst.primary_phase;
    let mut outer_errors = Vec::new();
    let mut lexical = cst.diagnostics().first();
    let formatted = cst.tokens().iter().any(|t| t.kind == K::FStringStart);
    if formatted && lexical.is_some() {
        let issues = rescan(cst.source().bytes(), limits, Rescan::OuterStrings)
            .map_err(|limit| limit.abort(cst.source().clone()).diagnostic)?;
        // This rescan selects the primary diagnostic only. It cannot validate
        // literals visible only in the expanded token stream: decoding remains fallible.
        phase = issues.first_phase();
        outer_errors = issues.finish(cst.source());
        lexical = outer_errors.first();
    }
    if let Some(d) = lexical.filter(|_| phase.is_some_and(|p| p <= Phase::Lexeme)) {
        return Err(Box::new(d.clone()));
    }
    let marker = header.marker.map_err(|e| e.render(cst))?;
    if let Some(d) = lexical {
        return Err(Box::new(d.clone()));
    }
    p.file(marker).map_err(|e| e.render(cst))?;
    let info = check::module(cst, &p.ast, marker, limits).map_err(|e| e.render(cst))?;
    if let Some(d) = cst.diagnostics().first().filter(|_| formatted && outer_errors.is_empty()) {
        return Err(Box::new(d.clone()));
    }
    p.ast.info = info;
    p.ast.index_members(cst);
    Ok(p.ast)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Problem {
    pub(crate) code: ErrorCode,
    pub(crate) span: Span,
    pub(crate) message: &'static str,
    pub(crate) hint: Option<&'static str>,
    pub(crate) resource: bool,
}

impl Problem {
    pub(crate) fn new(code: ErrorCode, span: Span, message: &'static str) -> Self {
        Self { code, span, message, hint: None, resource: false }
    }

    pub(crate) fn render(self, cst: &Cst) -> Box<Diagnostic> {
        // A marker diagnostic can precede invalid UTF-8 in the body.
        let bytes = cst.source().bytes();
        let input = std::str::from_utf8(bytes).unwrap_or_else(|error| {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).expect("valid UTF-8 prefix")
        });
        let index = LineIndex::new(input);
        let loc = TextLoc::of(cst.source().path().clone(), input, &index, self.span);
        let d = if self.resource {
            let code = OtherCode::from_parts("limit", "syntax-grammar").expect("static code");
            Diagnostic::resource_abort(code, self.message)
        } else {
            Diagnostic::error(self.code, self.message)
        }
        .at(loc);
        Box::new(if let Some(hint) = self.hint { d.with_suggestion(hint) } else { d })
    }
}

type R<T> = Result<T, Problem>;

struct Parser<'a> {
    cst: &'a Cst,
    pos: usize,
    last: usize,
    depth: u16,
    ast: Ast,
}

impl<'a> Parser<'a> {
    fn new(cst: &'a Cst) -> Self {
        let ast = Ast::default();
        let mut p = Self { cst, pos: 0, last: 0, depth: 0, ast };
        p.skip_trivia();
        p
    }

    fn skip_trivia(&mut self) {
        while self.cst.tokens()[self.pos].kind.is_trivia() {
            self.pos += 1;
        }
    }

    fn kind(&self) -> K {
        self.cst.tokens()[self.pos].kind
    }
    fn txt(&self) -> &'a str {
        self.raw(self.pos)
    }
    fn raw(&self, at: usize) -> &'a str {
        text(self.cst, self.cst.tokens()[at].span)
    }
    fn span(&self) -> Span {
        self.cst.tokens()[self.pos].span
    }
    fn is(&self, word: &str) -> bool {
        self.txt() == word
    }

    fn next(&self) -> usize {
        let mut at = self.pos + usize::from(self.kind() != K::Eof);
        while self.cst.tokens()[at].kind.is_trivia() {
            at += 1;
        }
        at
    }

    fn bump(&mut self) {
        if self.kind() != K::Eof {
            self.last = self.pos;
            self.pos = self.next();
        }
    }

    fn eat(&mut self, word: &str) -> bool {
        let matches = self.is(word);
        if matches {
            self.bump();
        }
        matches
    }

    fn take(&mut self, kind: K) -> bool {
        let matches = self.kind() == kind;
        if matches {
            self.bump();
        }
        matches
    }

    fn need(&mut self, word: &'static str) -> R<()> {
        if self.eat(word) { Ok(()) } else { Err(self.error("unexpected token")) }
    }

    fn need_kind(&mut self, kind: K) -> R<()> {
        if self.take(kind) { Ok(()) } else { Err(self.error("unexpected token")) }
    }

    fn error(&self, message: &'static str) -> Problem {
        if self.kind() == K::Indent {
            Problem::new(codes::E1_2, self.span(), "unexpected indent")
        } else {
            grammar_error(self.span(), message)
        }
    }

    fn formatted_problem(&self) -> Option<Problem> {
        let tokens = self.cst.tokens();
        let start = tokens[self.pos].span.start;
        let end = tokens[self.pos + 1..]
            .iter()
            .find(|t| matches!(t.kind, K::FStringEnd | K::LineBreak | K::Eof))
            .map_or(start, |token| token.span.end);
        for d in self.cst.diagnostics() {
            if matches!(
                d.message.as_str(),
                "format specifier or debug expression in an f-string field"
                    | "conversion in an f-string replacement field"
            ) {
                continue;
            }
            if let (Some(Loc::Text(loc)), Code::Error(code)) = (&d.loc, &d.code)
                && loc.span.start >= start
                && loc.span.start < end
            {
                return Some(Problem::new(*code, loc.span, "invalid f-string"));
            }
        }
        None
    }

    fn name(&mut self) -> R<Name> {
        if !matches!(self.kind(), K::Name) || matches!(self.txt(), "None" | "True" | "False") {
            return Err(self.error("expected an identifier"));
        }
        Ok(self.take_name())
    }

    fn take_name(&mut self) -> Name {
        let span = self.span();
        let raw = self.txt();
        let canonical = (!raw.is_ascii() && !raw.nfkc().eq(raw.chars()))
            .then(|| raw.nfkc().collect::<String>().into_boxed_str());
        self.bump();
        Name { span, canonical }
    }

    fn head(&self, first: usize) -> AstHead {
        let last = self.last.max(first);
        let tokens = self.cst.tokens();
        AstHead {
            span: Span { start: tokens[first].span.start, end: tokens[last].span.end },
            first_token: offset(first),
            end_token: offset(last + 1),
        }
    }

    fn ex(&mut self, first: usize, kind: Expr) -> ExprId {
        let id = ExprId(offset(self.ast.expressions.len()));
        self.ast.expressions.push(AstNode { head: self.head(first), kind });
        id
    }

    fn st(&mut self, first: usize, kind: Stmt) -> StmtId {
        let id = StmtId(offset(self.ast.statements.len()));
        self.ast.statements.push(AstNode { head: self.head(first), kind });
        id
    }

    fn bounded<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        if self.depth >= 96 {
            return Err(Problem { resource: true, ..self.error("grammar nesting exceeds limit") });
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }
}

fn grammar_error(span: Span, message: &'static str) -> Problem {
    Problem::new(codes::E1_3, span, message)
}
