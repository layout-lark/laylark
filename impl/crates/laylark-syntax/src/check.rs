mod expressions;
mod imports;

use laylark_diag::{Span, codes};

use crate::grammar::Problem;
use crate::{
    Argument, Ast, Cst, Definition, Expr, ExprId, Limits, ModuleInfo, ParameterKind, Stmt, StmtId,
};

/// A recognized construction outside the Laylark whitelist.
#[derive(Clone, Copy, Debug)]
pub enum Rule {
    Syntax,
    FString,
    Import,
    Try,
    With,
    Async,
    Yield,
    Scope,
    Delete,
    Assert,
    Match,
    Annotation,
    Walrus,
    Matrix,
}

impl Rule {
    pub(crate) fn hint(self) -> Option<&'static str> {
        Some(match self {
            Self::Syntax | Self::FString => return None,
            Self::Import => {
                "builtins need no import. Use load(\"./rel.lyk\", ...) or load(\"@slot/rel.lyk\", ...)"
            }
            Self::Try => "check the condition with if and report an error with fail(...)",
            Self::With => "use ordinary statements or a helper function",
            Self::Async => "use an ordinary def or @cell",
            Self::Yield => "construct and return a list",
            Self::Scope => "return the new value or update an unfrozen container in place",
            Self::Delete => "use .pop(), .remove(), .clear(), or a negative layer for geometry",
            Self::Assert => "use a layout assertion or fail(...) to stop immediately",
            Self::Match => "use if, elif and else",
            Self::Annotation => "use an unannotated definition or assignment",
            Self::Walrus => "write a separate assignment statement",
            Self::Matrix => "use an ordinary function for the intended operation",
        })
    }

    fn problem(self, span: Span) -> Problem {
        let hint = self.hint();
        let code = match self {
            Self::FString => codes::E1_2,
            Self::Syntax => codes::E1_3,
            _ => codes::E1_5,
        };
        Problem { hint, ..Problem::new(code, span, "construction is outside the Laylark grammar") }
    }
}

type R<T> = Result<T, Problem>;

#[derive(Clone, Copy, Default)]
struct Context {
    top: bool,
    function: bool,
    class: bool,
    loop_body: bool,
    cell: bool,
}

struct Validator<'a> {
    cst: &'a Cst,
    ast: &'a Ast,
    info: ModuleInfo,
    depth: u16,
    template_limits: Limits,
}

pub(crate) fn module(cst: &Cst, ast: &Ast, marker: usize, limits: Limits) -> R<ModuleInfo> {
    let mut v =
        Validator { cst, ast, info: ModuleInfo::default(), depth: 0, template_limits: limits };
    // Assignment annotations are checked before the ordinary whitelist,
    // including class bodies and import-like statements.
    for (index, stmt) in ast.statements.iter().enumerate() {
        if matches!(stmt.kind, Stmt::Excluded(Rule::Annotation)) {
            return Err(Problem {
                hint: Some(
                    "use x: T = ABSTRACT in an abstract class or an initial value such as x: T | None = None",
                ),
                ..Problem::new(
                    codes::E1_5,
                    stmt.head.span,
                    "annotate one name and supply its value",
                )
            });
        }
        let id = StmtId(crate::source::offset(index));
        v.annotation(ast.assignment_annotation(id))?;
    }
    for &id in ast.body() {
        if ast.statement(id).head.first_token as usize > marker {
            v.statement(id, Context { top: true, ..Context::default() })?;
        }
    }
    Ok(v.info)
}

pub(crate) fn fragment(cst: &Cst, ast: &Ast, expr: ExprId) -> R<()> {
    let mut v = Validator {
        cst,
        ast,
        info: ModuleInfo::default(),
        depth: 0,
        template_limits: Limits::default(),
    };
    v.expression(expr, false)
}

impl Validator<'_> {
    /// A starred argument stores the operand ID. Include its prefix for
    /// diagnostics even if comments or a continuation separate the tokens.
    fn starred_span(&self, value: ExprId) -> Span {
        let head = self.ast.expression(value).head;
        let prefix = self.cst.tokens()[..head.first_token as usize]
            .iter()
            .rfind(|t| !t.kind.is_trivia())
            .expect("star before operand");
        Span { start: prefix.span.start, end: head.span.end }
    }

    fn statements(&mut self, body: &[StmtId], ctx: Context) -> R<()> {
        for &id in body {
            self.statement(id, ctx)?;
        }
        Ok(())
    }

    fn statement(&mut self, id: StmtId, ctx: Context) -> R<()> {
        let stmt = self.ast.statement(id);
        let at = stmt.head.span;
        if self.import(id, ctx)? {
            return Ok(());
        }
        let nested = Context { top: false, ..ctx };
        match &stmt.kind {
            Stmt::Marker | Stmt::Pass => Ok(()),
            Stmt::Expr(expr) => self.expression(*expr, false),
            Stmt::Assign(targets, expr) => {
                if targets.len() != 1 {
                    return Err(Problem::new(codes::E1_3, at, "chained assignment is unavailable"));
                }
                self.expression(*expr, false)?;
                self.target(targets[0], false, 0)
            }
            Stmt::AugAssign(op, target, expr) => {
                if *op == "@" {
                    return Err(Rule::Matrix.problem(at));
                }
                self.target(*target, true, 0)?;
                self.expression(*expr, false)
            }
            Stmt::If { test, body, otherwise } => {
                self.expression(*test, false)?;
                self.statements(body, nested)?;
                self.statements(otherwise, nested)
            }
            Stmt::While { test, body, otherwise }
            | Stmt::For { iter: test, body, otherwise, .. } => {
                if !otherwise.is_empty() {
                    return Err(Problem::new(codes::E1_3, at, "loop else clauses are unavailable"));
                }
                if let Stmt::For { target, .. } = stmt.kind {
                    self.target(target, false, 0)?;
                }
                self.expression(*test, false)?;
                self.statements(body, Context { loop_body: true, ..nested })
            }
            Stmt::Def(def) => self.definition(id, def, ctx),
            Stmt::Class { name, bases, body, decorators } => {
                if !ctx.top
                    || !(decorators.is_empty()
                        || matches!(decorators.as_ref(), [d] if self.expr_name(*d) == Some("abstract")))
                    || bases.iter().any(|a| !matches!(a, Argument::Positional(_)))
                {
                    if !bases
                        .iter()
                        .any(|a| matches!(a, Argument::Named(..) | Argument::DoubleStar(_)))
                        && let Some(Argument::Star(value)) =
                            bases.iter().find(|a| matches!(a, Argument::Star(_)))
                    {
                        return Err(Problem::new(
                            codes::E1_6,
                            self.starred_span(*value),
                            "invalid class base",
                        ));
                    }
                    return Err(Problem::new(
                        codes::E1_6,
                        self.definition_span(id),
                        "invalid class declaration",
                    ));
                }
                if name.text(self.cst) == "load" {
                    return Err(Problem::new(codes::E1_3, name.span, "load is reserved"));
                }
                for base in bases {
                    self.expression(base.value(), false)?;
                }
                self.class_body(name.text(self.cst), body)
            }
            Stmt::Return(value) => {
                if !ctx.function {
                    return Err(Problem::new(codes::E3_4, at, "return outside a function"));
                }
                if let Some(value) = value {
                    if ctx.cell {
                        return Err(Problem::new(
                            codes::E5_2,
                            at,
                            "a cell may only use bare return",
                        ));
                    }
                    self.expression(*value, false)?;
                }
                Ok(())
            }
            Stmt::Break | Stmt::Continue if ctx.loop_body => Ok(()),
            Stmt::Break | Stmt::Continue => {
                Err(Problem::new(codes::E3_4, at, "loop control outside a loop"))
            }
            Stmt::Excluded(rule) => Err(rule.problem(at)),
        }
    }

    fn definition_span(&self, id: StmtId) -> Span {
        self.ast.definition_span(self.cst, id)
    }

    fn definition(&mut self, id: StmtId, def: &Definition, ctx: Context) -> R<()> {
        let at = self.definition_span(id);
        self.annotation(def.return_annotation)?;
        if def.name.text(self.cst) == "load" {
            return Err(Problem::new(codes::E1_3, at, "load is reserved"));
        }
        let mut cell = false;
        if let Some(&d) = def.decorators.first() {
            if ctx.class && def.decorators.len() != 1 {
                return Err(Problem::new(codes::E1_6, at, "invalid method decorator"));
            }
            if !ctx.class && (!ctx.top || def.decorators.len() > 1) {
                return Err(Problem::new(
                    codes::E1_4,
                    at,
                    "decorator needs a single top-level definition",
                ));
            }
            let deco = self.ast.expression(self.ast.ungroup(d));
            let (callee, args) = match &deco.kind {
                Expr::Call { function, args } => (*function, Some(args.as_ref())),
                _ => (d, None),
            };
            let name = self.expr_name(callee);
            cell = name == Some("cell");
            if ctx.class
                && (!cell
                    || !def
                        .parameters
                        .first()
                        .is_some_and(|p| p.kind == ParameterKind::Normal && p.default.is_none()))
            {
                return Err(Problem::new(
                    codes::E1_6,
                    at,
                    "only @cell on a method with a required receiver is allowed",
                ));
            }
            if !cell && name != Some("entry") {
                return Err(Problem::new(codes::E1_4, deco.head.span, "expected @cell or @entry"));
            }
            let Some(args) = args.or_else(|| ctx.class.then_some(&[][..])) else {
                return Err(Problem::new(codes::E18_7, deco.head.span, "decorator requires tech="));
            };
            for a in args {
                if let Argument::Star(value) = a {
                    return Err(Problem::new(
                        codes::E1_3,
                        self.starred_span(*value),
                        "decorators do not allow *args",
                    ));
                }
                self.expression(a.value(), false)?;
            }
            if cell {
                self.cell_template(id, args)?;
                if let Some(p) = def.parameters.iter().find(|p| p.name.text(self.cst) == "name") {
                    return Err(Problem::new(
                        codes::E5_3,
                        p.name.span,
                        "cell parameter name is reserved",
                    ));
                }
            } else if !def.parameters.is_empty() {
                return Err(Problem::new(codes::E5_4, at, "entry takes no parameters"));
            }
        }
        self.parameters(&def.parameters)?;
        self.statements(&def.body, Context { function: true, cell, ..Context::default() })
    }

    fn class_body(&mut self, class: &str, body: &[StmtId]) -> R<()> {
        let ctx = Context { class: true, ..Context::default() };
        for (index, &id) in body.iter().enumerate() {
            if self.import(id, ctx)? {
                continue;
            }
            let stmt = self.ast.statement(id);
            match &stmt.kind {
                Stmt::Pass => {}
                Stmt::Expr(x) if index == 0 && self.string(*x).is_some() => {}
                Stmt::Assign(targets, value)
                    if targets.len() == 1 && self.expr_name(targets[0]).is_some() =>
                {
                    self.expression(*value, false)?;
                }
                Stmt::Def(def) => {
                    if def.name.text(self.cst) == class
                        && ((!def.decorators.is_empty())
                            || def.parameters.len() != 1
                            || def.parameters[0].default.is_some()
                            || def.parameters[0].kind != ParameterKind::Normal)
                    {
                        return Err(Problem::new(
                            codes::E1_6,
                            self.definition_span(id),
                            "initializer takes only self",
                        ));
                    }
                    self.definition(id, def, ctx)?;
                }
                _ => {
                    return Err(Problem::new(
                        codes::E1_6,
                        stmt.head.span,
                        "invalid class body statement",
                    ));
                }
            }
        }
        Ok(())
    }
}
