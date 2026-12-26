mod compound;

use laylark_diag::codes;

use super::{K, Parser, Problem, R, Rule};
use crate::{Block, Stmt as S, StmtId};

pub(super) struct FileHeader {
    pub(super) marker: R<usize>,
    pub(super) recognized: bool,
    /// Includes a malformed leading docstring or invalid tokens on the marker line.
    pub(super) end: u32,
}

impl Parser<'_> {
    pub(super) fn file_header(&mut self) -> FileHeader {
        let start = self.pos;
        self.skip_docstring();
        let marker = self.pos;
        let at = self.span();
        let recognized = self.eat("from")
            && self.eat("__future__")
            && self.eat("import")
            && self.txt().starts_with("laylark_");
        let marker = if recognized && self.eat("laylark_0_2") && self.kind() == K::LineBreak {
            Ok(marker)
        } else {
            while !matches!(self.kind(), K::LineBreak | K::Eof) {
                self.bump();
            }
            Err(Problem {
                hint: Some(crate::FILE_MARKER),
                ..Problem::new(codes::E1_1, at, "expected the Laylark 0.2 file marker laylark_0_2")
            })
        };
        let end = self.span().end;
        self.pos = start;
        FileHeader { marker, recognized, end }
    }

    fn skip_docstring(&mut self) {
        if self.kind() == K::String && self.cst.tokens()[self.next()].kind == K::LineBreak {
            self.bump();
            self.bump();
        }
    }

    pub(super) fn file(&mut self, marker: usize) -> R<()> {
        let mut body = Vec::new();
        if self.pos != marker {
            self.simple_line(&mut body)?;
        }
        for _ in 0..4 {
            self.bump();
        }
        body.push(self.st(marker, S::Marker));
        self.need_kind(K::LineBreak)?;
        while self.kind() != K::Eof {
            self.statement(&mut body)?;
        }
        self.ast.body = body.into_boxed_slice();
        Ok(())
    }

    fn statement(&mut self, out: &mut Vec<StmtId>) -> R<()> {
        let first = self.pos;
        let item = match self.txt() {
            "if" => self.bounded(Self::conditional_statement)?,
            "while" | "for" => self.bounded(Self::loop_statement)?,
            "def" | "class" | "@" => self.bounded(Self::definition)?,
            "try" | "with" | "async" => self.bounded(Self::excluded_compound)?,
            "match" if self.is_match() => self.bounded(Self::match_statement)?,
            _ => return self.simple_line(out),
        };
        out.push(self.st(first, item));
        Ok(())
    }

    fn simple_line(&mut self, out: &mut Vec<StmtId>) -> R<()> {
        let line_start = self.pos;
        loop {
            let first = self.pos;
            let statement = self.simple()?;
            // LoadStmt ends in NEWLINE and cannot share a simple-statement list.
            if (first != line_start || self.kind() == K::Semicolon)
                && matches!(self.cst.tokens()[first].kind, K::Keyword | K::Name)
                && crate::lex::identifier::is_load(self.raw(first))
            {
                return Err(self.error("load requires its own logical line"));
            }
            out.push(self.st(first, statement));
            if !self.take(K::Semicolon) || self.kind() == K::LineBreak {
                break;
            }
        }
        self.need_kind(K::LineBreak)
    }

    fn suite(&mut self) -> R<Block> {
        self.need_kind(K::Colon)?;
        let mut body = Vec::new();
        if self.take(K::LineBreak) {
            self.need_kind(K::Indent)?;
            while self.kind() != K::Dedent {
                self.statement(&mut body)?;
            }
            self.bump();
        } else {
            self.simple_line(&mut body)?;
        }
        Ok(body.into_boxed_slice())
    }

    fn simple(&mut self) -> R<S> {
        let simple = match self.txt() {
            "pass" => Some(S::Pass),
            "break" => Some(S::Break),
            "continue" => Some(S::Continue),
            _ => None,
        };
        if let Some(simple) = simple {
            self.bump();
            return Ok(simple);
        }
        if self.eat("return") {
            let value = if self.end_expression() { None } else { Some(self.sequence()?) };
            return Ok(S::Return(value));
        }
        if let Some(rule) = match self.txt() {
            "import" | "from" => Some(Rule::Import),
            "raise" => Some(Rule::Try),
            "del" => Some(Rule::Delete),
            "assert" => Some(Rule::Assert),
            "global" | "nonlocal" => Some(Rule::Scope),
            _ => None,
        } {
            self.bump();
            self.skip_to_line_end();
            return Ok(S::Excluded(rule));
        }
        let lhs = self.sequence()?;
        if self.take(K::Colon) {
            let annotation = self.expression(1)?;
            let value = self.eat("=").then(|| self.sequence()).transpose()?;
            let target = &self.ast.expressions[lhs.0 as usize];
            let Some(value) = value.filter(|_| matches!(target.kind, crate::Expr::Name(_))) else {
                // Finish the file grammar first. A colon in a malformed display
                // must not preempt the primary syntax diagnostic.
                return Ok(S::Excluded(Rule::Annotation));
            };
            // A simple line appends this statement immediately after its RHS.
            let id = StmtId(crate::source::offset(self.ast.statements.len()));
            self.ast.review.assignments.insert(id, annotation);
            return Ok(S::Assign(Box::new([lhs]), value));
        }
        let augmented = match self.txt() {
            "+=" => Some("+"),
            "-=" => Some("-"),
            "*=" => Some("*"),
            "/=" => Some("/"),
            "//=" => Some("//"),
            "%=" => Some("%"),
            "**=" => Some("**"),
            "@=" => Some("@"),
            "&=" => Some("&"),
            "|=" => Some("|"),
            "^=" => Some("^"),
            "<<=" => Some("<<"),
            ">>=" => Some(">>"),
            _ => None,
        };
        if let Some(op) = augmented {
            self.bump();
            return Ok(S::AugAssign(op, lhs, self.sequence()?));
        }
        if self.eat("=") {
            let mut targets = vec![lhs];
            loop {
                let rhs = self.sequence()?;
                if !self.eat("=") {
                    return Ok(S::Assign(targets.into_boxed_slice(), rhs));
                }
                targets.push(rhs);
            }
        }
        Ok(S::Expr(lhs))
    }

    fn skip_to_line_end(&mut self) {
        while !matches!(self.kind(), K::LineBreak | K::Semicolon | K::Eof) {
            self.bump();
        }
    }
}
