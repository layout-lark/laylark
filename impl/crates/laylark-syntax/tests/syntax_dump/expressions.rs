use std::fmt::Write as _;

use super::{Dump, list};
use laylark_syntax::{Expr, ExprId, StringPart};

impl Dump<'_> {
    pub(super) fn expr(&self, id: ExprId) -> String {
        match &self.ast.expression(id).kind {
            Expr::Name(n) => format!("(N {})", n.text(self.cst)),
            Expr::None => "None".into(),
            Expr::Bool(b) => {
                if *b {
                    "True".into()
                } else {
                    "False".into()
                }
            }
            Expr::Number(n) => {
                let text = n.value(self.cst, 200_000).unwrap().to_string();
                if !n.is_int_literal(self.cst) && !text.contains('.') {
                    // The S3 Python normalizer drops all trailing zeros, even the
                    // last zero of decimal zero. Keep that convention only here.
                    let digits = text.trim_end_matches('0');
                    format!("(#D{digits}e{})", text.len() - digits.len())
                } else {
                    format!("(#{})", normalize(&text))
                }
            }
            Expr::String(s) => format!("(S {})", hex(s.as_bytes())),
            Expr::Bytes(s) => format!("(B {})", hex(s)),
            Expr::Group(x) => self.expr(*x),
            Expr::Tuple(xs) => format!("(Tuple {})", self.list(xs)),
            Expr::List(xs) => format!("(List {})", self.list(xs)),
            Expr::Dict(xs) => {
                let pairs = xs
                    .iter()
                    .map(|&(k, v)| format!(" ({} {})", self.optional(k), self.expr(v)))
                    .collect::<String>();
                format!("(Dict{pairs})")
            }
            Expr::Unary(op, x) => format!("(U {op} {})", self.expr(*x)),
            Expr::Binary(op, x, y) => format!("(Bin {op} {} {})", self.expr(*x), self.expr(*y)),
            Expr::Logic(op, xs) => format!("(Bool {op} {})", self.list(xs)),
            Expr::Compare(x, items) => {
                let items = items
                    .iter()
                    .map(|&(op, y)| format!(" ({op} {})", self.expr(y)))
                    .collect::<String>();
                format!("(Cmp {}{items})", self.expr(*x))
            }
            Expr::Conditional { test, then, otherwise } => {
                format!("(IfE {} {} {})", self.expr(*test), self.expr(*then), self.expr(*otherwise))
            }
            Expr::Call { function, args } => {
                format!("(Call {} {})", self.expr(*function), self.args(args))
            }
            Expr::Attribute(value, n) => format!("(A {} {})", self.expr(*value), n.text(self.cst)),
            Expr::Subscript(value, index) => {
                format!("(Sub {} {})", self.expr(*value), self.expr(*index))
            }
            Expr::Slice(a, b, c) => {
                format!("(Slice {} {} {})", self.optional(*a), self.optional(*b), self.optional(*c))
            }
            Expr::Lambda(p, body) => format!("(Lam {} {})", self.params(p), self.expr(*body)),
            Expr::Comprehension { element, value, clauses } => {
                let generators = list(clauses.iter().map(|c| {
                    format!(
                        "(G {} {} {} 0)",
                        self.expr(c.target),
                        self.expr(c.iter),
                        self.list(&c.filters)
                    )
                }));
                if let Some(v) = value {
                    format!("(DC {} {} {generators})", self.expr(*element), self.expr(*v))
                } else {
                    format!("(LC {} {generators})", self.expr(*element))
                }
            }
            Expr::Formatted(parts) => {
                let parts = parts
                    .iter()
                    .map(|p| match p {
                        StringPart::Text(s) => format!(" (L {})", hex(s.as_bytes())),
                        StringPart::Field(x) => format!(" (V {} 0 0)", self.expr(*x)),
                    })
                    .collect::<String>();
                format!("(J{parts})")
            }
            Expr::Star(x) => format!("(St {})", self.expr(*x)),
            Expr::Excluded(_) if self.ast.is_ellipsis(id) => "Ellipsis".into(),
            Expr::Excluded(rule) => unreachable!("validated expression {rule:?}"),
        }
    }
}

fn normalize(text: &str) -> String {
    let Some((whole, frac)) = text.split_once('.') else {
        return format!("I{text}");
    };
    let digits = format!("{whole}{frac}");
    format!("D{}e-{}", digits.trim_start_matches('0'), frac.len())
}

fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(result, "{byte:02x}").unwrap();
    }
    result
}
