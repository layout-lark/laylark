//! Number expressions in the language's own syntax, for tests: literals, `+ - * / // % **`,
//! the bit operators, one comparison, parentheses, list displays, strings, the unit constants
//! and calls with keyword arguments. Precedence is the language's (Starlark's, with `**` as
//! in spec 2.2.5). Only what the tests and the difference vectors need.

#[derive(Clone, Debug)]
pub enum Expr {
    Num(String),
    Str(String),
    Name(String),
    List(Vec<Expr>),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>, Vec<(String, Expr)>),
}

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    Num(String),
    Str(String),
    Name(String),
    Op(&'static str),
}

const OPS: [&str; 26] = [
    "**", "//", "<<", ">>", "<=", ">=", "==", "!=", "+", "-", "*", "/", "%", "&", "|", "^", "~",
    "<", ">", "(", ")", "[", "]", ",", "=", ".",
];

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let starts_number =
            c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit));
        if c == b' ' {
            i += 1;
        } else if starts_number {
            let start = i;
            let hex = b[i..].starts_with(b"0x") || b[i..].starts_with(b"0X");
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') {
                let exponent = !hex && (b[i] == b'e' || b[i] == b'E');
                i += 1;
                if exponent && i < b.len() && (b[i] == b'+' || b[i] == b'-') {
                    i += 1;
                }
            }
            out.push(Tok::Num(src[start..i].to_string()));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Name(src[start..i].to_string()));
        } else if c == b'"' {
            let end = src[i + 1..].find('"').ok_or("unterminated string")? + i + 1;
            out.push(Tok::Str(src[i + 1..end].to_string()));
            i = end + 1;
        } else {
            let op = OPS.iter().find(|op| b[i..].starts_with(op.as_bytes()));
            let op = op.ok_or_else(|| format!("unexpected {:?}", &src[i..]))?;
            out.push(Tok::Op(op));
            i += op.len();
        }
    }
    Ok(out)
}

pub fn parse(src: &str) -> Result<Expr, String> {
    let mut p = Parser { toks: lex(src)?, at: 0 };
    let e = p.comparison()?;
    match p.toks.get(p.at) {
        None => Ok(e),
        Some(t) => Err(format!("unexpected {t:?} in {src:?}")),
    }
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
}

/// Binary levels from the loosest, below comparisons.
const LEVELS: [&[&str]; 6] =
    [&["|"], &["^"], &["&"], &["<<", ">>"], &["+", "-"], &["*", "/", "//", "%"]];

impl Parser {
    fn peek_op(&self) -> Option<&'static str> {
        match self.toks.get(self.at) {
            Some(Tok::Op(op)) => Some(op),
            _ => None,
        }
    }

    fn eat(&mut self, op: &str) -> bool {
        let yes = self.peek_op() == Some(op);
        if yes {
            self.at += 1;
        }
        yes
    }

    fn expect(&mut self, op: &str) -> Result<(), String> {
        if self.eat(op) { Ok(()) } else { Err(format!("expected {op} at token {}", self.at)) }
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let left = self.level(0)?;
        match self.peek_op() {
            Some(op @ ("==" | "!=" | "<" | "<=" | ">" | ">=")) => {
                self.at += 1;
                Ok(Expr::Binary(op, Box::new(left), Box::new(self.level(0)?)))
            }
            _ => Ok(left),
        }
    }

    fn level(&mut self, n: usize) -> Result<Expr, String> {
        if n == LEVELS.len() {
            return self.factor();
        }
        let mut left = self.level(n + 1)?;
        while let Some(op) = self.peek_op().filter(|op| LEVELS[n].contains(op)) {
            self.at += 1;
            left = Expr::Binary(op, Box::new(left), Box::new(self.level(n + 1)?));
        }
        Ok(left)
    }

    fn factor(&mut self) -> Result<Expr, String> {
        match self.peek_op() {
            Some(op @ ("+" | "-" | "~")) => {
                self.at += 1;
                Ok(Expr::Unary(op, Box::new(self.factor()?)))
            }
            _ => self.power(),
        }
    }

    /// `**` binds tighter than a unary operator on its left and is right-associative; its
    /// right side may start with a unary operator (`2 ** -3`).
    fn power(&mut self) -> Result<Expr, String> {
        let base = self.primary()?;
        if self.eat("**") {
            return Ok(Expr::Binary("**", Box::new(base), Box::new(self.factor()?)));
        }
        Ok(base)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let tok = self.toks.get(self.at).cloned().ok_or("unexpected end")?;
        self.at += 1;
        match tok {
            Tok::Num(t) => Ok(Expr::Num(t)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::Name(name) if self.eat("(") => {
                let (mut args, mut kwargs) = (Vec::new(), Vec::new());
                while !self.eat(")") {
                    if let (Some(Tok::Name(k)), Some(Tok::Op("="))) =
                        (self.toks.get(self.at), self.toks.get(self.at + 1))
                    {
                        let k = k.clone();
                        self.at += 2;
                        kwargs.push((k, self.comparison()?));
                    } else {
                        args.push(self.comparison()?);
                    }
                    if !self.eat(",") {
                        self.expect(")")?;
                        break;
                    }
                }
                Ok(Expr::Call(name, args, kwargs))
            }
            Tok::Name(name) => Ok(Expr::Name(name)),
            Tok::Op("(") => {
                let e = self.comparison()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Op("[") => {
                let mut items = Vec::new();
                while !self.eat("]") {
                    items.push(self.comparison()?);
                    if !self.eat(",") {
                        self.expect("]")?;
                        break;
                    }
                }
                Ok(Expr::List(items))
            }
            other => Err(format!("unexpected {other:?}")),
        }
    }
}
