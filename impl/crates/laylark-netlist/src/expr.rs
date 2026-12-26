//! Exact literals, expression compilation and lazy evaluation. Names are resolved only on demand.
use super::*;
use laylark_num::NumError;
pub(super) const BITS: u64 = 65536;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Token {
    Number(Num),
    Name(String),
    Unary(&'static str),
    Binary(&'static str),
    Call(String, u32),
    Branch(u32),
    Jump(u32),
    Short(bool, u32),
}

fn multiplier(d: Dialect, tail: &str, mega: bool) -> Option<Num> {
    let exp = if d == Dialect::Spectre {
        let units = ["", "F", "H", "V", "A", "s", "m", "Ohm", "Hz"];
        if tail != "m" && units.contains(&tail) {
            return Some(1.into());
        }
        if !units.contains(&tail.get(1..)?) {
            return None;
        }
        match tail.as_bytes()[0] {
            b'T' => 12,
            b'G' => 9,
            b'M' => 6,
            b'k' | b'K' => 3,
            b'c' | b'%' => -2,
            b'm' => -3,
            b'u' => -6,
            b'n' => -9,
            b'p' => -12,
            b'f' => -15,
            b'a' => -18,
            _ => return None,
        }
    } else {
        let t = tail.to_ascii_lowercase();
        if t.contains('%') {
            return None;
        }
        if t.starts_with("mil") {
            return Num::ratio(254, 10_000_000).ok();
        }
        if t.starts_with("meg") {
            6
        } else {
            match t.as_bytes().first() {
                Some(b't') => 12,
                Some(b'g') => 9,
                Some(b'k') => 3,
                Some(b'm') if mega => 6,
                Some(b'm') => -3,
                Some(b'u') => -6,
                Some(b'n') => -9,
                Some(b'p') => -12,
                Some(b'f') => -15,
                Some(b'a') => -18,
                _ => 0,
            }
        }
    };
    Num::from(10).pow(&Num::from(exp), BITS).ok()
}

fn number(s: &str, d: Dialect, mega: bool, loc: &TextLoc) -> Result<(Num, usize)> {
    let bad = || d.error(loc, "bad-number", format!("invalid numeric literal in {s}"));
    let b = s.as_bytes();
    let mut i = 0;
    while b.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !b.get(i).is_some_and(u8::is_ascii_digit) {
            return Err(bad());
        }
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    let raw = &s[..i];
    let normalized = raw.trim_start_matches('0');
    let literal = if normalized.is_empty() || normalized.starts_with(['.', 'e', 'E']) {
        format!("0{normalized}")
    } else {
        normalized.to_owned()
    };
    let n = Num::from_literal(&literal, BITS).map_err(|e| match e {
        NumError::TooLarge => limit(loc, "limit:number-size"),
        _ => bad(),
    })?;
    let start = i;
    while b.get(i).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'%') {
        i += 1;
    }
    if matches!(b.get(i), Some(b'.' | b'_' | b'0'..=b'9')) {
        return Err(d.error(loc, "bad-expression", "missing operator after number"));
    }
    Ok((&n * &multiplier(d, &s[start..i], mega).ok_or_else(bad)?, i))
}

/// G.7.1: bare identifiers and hyphenated model names are not values.
/// Before a separate model, a token such as 3_sub may be a third terminal.
pub(super) fn passive(
    text: &str,
    d: Dialect,
    mega: bool,
    loc: &TextLoc,
    before_model: bool,
) -> Result<Option<Vec<Token>>> {
    if identifier_or_model(text) {
        return Ok(None);
    }
    match compile(text, d, mega, loc) {
        Ok(tokens) => Ok(Some(tokens)),
        Err(e) if e.kind == laylark_diag::Kind::ResourceAbort => Err(e),
        Err(_) if before_model && !text.starts_with(['\'', '"', '{', '(']) => Ok(None),
        Err(e) => Err(e),
    }
}

fn identifier_or_model(text: &str) -> bool {
    text.split('-').all(|part| {
        part.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
    })
}

fn starts_number(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || s.starts_with('.') && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
}

pub(super) fn compile(text: &str, d: Dialect, mega: bool, loc: &TextLoc) -> Result<Vec<Token>> {
    let mut s = text.trim();
    for (left, right) in [('\'', '\''), ('"', '"'), ('{', '}')] {
        if let Some(inner) = s.strip_prefix(left).and_then(|t| t.strip_suffix(right)) {
            s = inner.trim();
            break;
        }
    }
    let mut parser = Parser { rest: s, d, mega, loc, code: Vec::new() };
    parser.expression(0, 0)?;
    if !parser.rest.is_empty() {
        return Err(parser.bad());
    }
    Ok(parser.code)
}

/// Precedence climbing emits a flat program. Branch targets skip both the
/// computation and all name lookups in an unselected operand (G.5.4).
struct Parser<'a> {
    rest: &'a str,
    d: Dialect,
    mega: bool,
    loc: &'a TextLoc,
    code: Vec<Token>,
}

impl Parser<'_> {
    fn bad(&self) -> Box<Diagnostic> {
        self.d.error(
            self.loc,
            "bad-expression",
            format!(
                "expected a valid expression near {:?}",
                self.rest.chars().take(32).collect::<String>()
            ),
        )
    }
    fn address(&self) -> Result<u32> {
        u32::try_from(self.code.len()).map_err(|_| limit(self.loc, "limit:netlist-memory"))
    }
    fn emit(&mut self, t: Token) -> Result<()> {
        reserve(&mut self.code, 1, self.loc)?;
        self.code.push(t);
        Ok(())
    }
    fn take(&mut self, op: &str) -> bool {
        let Some(rest) = self.rest.strip_prefix(op) else { return false };
        self.rest = rest.trim_start();
        true
    }
    fn expression(&mut self, min: u8, depth: u32) -> Result<()> {
        if depth >= 64 {
            return Err(limit(self.loc, "limit:netlist-expression-depth"));
        }
        self.atom(depth + 1)?;
        // Longest spelling first. Powers and conditionals associate right.
        const OPS: [(&str, u8); 15] = [
            ("**", 9),
            ("^", 9),
            ("*", 7),
            ("/", 7),
            ("+", 6),
            ("-", 6),
            ("<=", 5),
            (">=", 5),
            ("<", 5),
            (">", 5),
            ("==", 4),
            ("!=", 4),
            ("&&", 3),
            ("||", 2),
            ("?", 1),
        ];
        while let Some(&(op, prec)) = OPS.iter().find(|(op, _)| self.rest.starts_with(op)) {
            if prec < min {
                break;
            }
            self.take(op);
            let at = self.code.len();
            match op {
                "?" => {
                    self.emit(Token::Branch(0))?;
                    self.expression(0, depth + 1)?;
                    if !self.take(":") {
                        return Err(self.bad());
                    }
                    let end = self.code.len();
                    self.emit(Token::Jump(0))?;
                    self.code[at] = Token::Branch(self.address()?);
                    self.expression(prec, depth + 1)?;
                    self.code[end] = Token::Jump(self.address()?);
                }
                "&&" | "||" => {
                    self.emit(Token::Short(false, 0))?;
                    self.expression(prec + 1, depth + 1)?;
                    self.emit(Token::Unary("bool"))?;
                    self.code[at] = Token::Short(op == "||", self.address()?);
                }
                _ => {
                    let power = prec == 9;
                    self.expression(if power { prec } else { prec + 1 }, depth + 1)?;
                    self.emit(Token::Binary(if power { "^" } else { op }))?;
                }
            }
        }
        Ok(())
    }

    fn atom(&mut self, depth: u32) -> Result<()> {
        for op in ["+", "-", "!"] {
            if self.take(op) {
                self.expression(8, depth)?;
                if op != "+" {
                    self.emit(Token::Unary(op))?
                }
                return Ok(());
            }
        }
        if self.take("(") {
            self.expression(0, depth)?;
            if !self.take(")") {
                return Err(self.bad());
            }
            return Ok(());
        }
        if starts_number(self.rest) {
            let (value, len) = number(self.rest, self.d, self.mega, self.loc)?;
            self.rest = self.rest[len..].trim_start();
            return self.emit(Token::Number(value));
        }
        if !self.rest.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return Err(self.bad());
        }
        let end = self
            .rest
            .find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.'))
            .unwrap_or(self.rest.len());
        let name = self.d.key(&self.rest[..end]);
        self.rest = self.rest[end..].trim_start();
        if !self.take("(") {
            return self.emit(Token::Name(name));
        }
        let mut argc = 0;
        if !self.take(")") {
            loop {
                self.expression(0, depth)?;
                argc += 1;
                if self.take(")") {
                    break;
                }
                if !self.take(",") {
                    return Err(self.bad());
                }
            }
        }
        self.emit(Token::Call(name, argc))
    }
}

fn boolean(value: bool) -> Num {
    if value { Num::ONE } else { Num::ZERO }
}
pub(super) fn read<'a>(view: &View<'a>, key: &str, mode: &mut ReadMode<'a, '_>) -> Result<Num> {
    let mut memo = Memo { values: BTreeMap::new(), active: Vec::new(), mode };
    resolve(view, view.frames.len(), key, None, &mut memo)
}
struct Memo<'a, 'b, 'c> {
    values: BTreeMap<(usize, String), Num>,
    active: Vec<(usize, &'a str)>,
    mode: &'b mut ReadMode<'a, 'c>,
}
fn resolve<'a>(
    view: &View<'a>,
    depth: usize,
    key: &str,
    source: Option<(&Parameter, usize)>,
    memo: &mut Memo<'a, '_, '_>,
) -> Result<Num> {
    let (base, args) = view.tables(depth);
    let arg = args.iter().find(|p| p.name == key);
    let Some(p) = arg.or_else(|| base.iter().find(|p| p.name == key)) else {
        let Some((from, owner)) = source else { return Err(missing(view.loc(), key)) };
        if depth > 0 && view.nl.params.iter().any(|p| p.name == key) {
            return resolve(view, 0, key, source, memo);
        }
        return Err(view.annotate(
            Box::new(
                Diagnostic::error(
                    codes::E14_6,
                    format!("undefined {key} (caller scopes are not searched)"),
                )
                .at(from.loc.clone()),
            ),
            owner,
            &from.name,
        ));
    };
    let fail = |msg: &str| {
        let loc = if p.value.is_none() && depth > 0 {
            view.frames[depth - 1].binding.map_or(&p.loc, |(m, _)| &m.loc)
        } else {
            &p.loc
        };
        view.annotate(Box::new(Diagnostic::error(codes::E14_6, msg).at(loc.clone())), depth, key)
    };
    let id = (depth, key.to_owned());
    if let Some(v) = memo.values.get(&id) {
        return Ok(v.clone());
    }
    if let ReadMode::Probe(trace) = memo.mode {
        reserve(trace, 1, &p.loc)?;
        trace.push(p);
    }
    if let Some(start) = memo.active.iter().position(|&(level, k)| level == depth && k == key) {
        let cycle = memo.active[start..]
            .iter()
            .map(|&(_, k)| k)
            .chain([key])
            .collect::<Vec<_>>()
            .join(" -> ");
        return Err(fail(&format!("parameter dependency cycle: {cycle}")));
    }
    if memo.active.len() >= 64 {
        return Err(limit(&p.loc, "limit:netlist-depth"));
    }
    memo.active.push((depth, &p.name));
    let scope = if arg.is_some() {
        depth - 1
    } else {
        if p.dialect != Dialect::Spectre
            && (0..depth).any(|i| view.tables(i).0.iter().any(|p| p.name == key))
        {
            return Err(view.annotate(
                p.dialect.error(&p.loc, "variant-divergence", "ambiguous binding across scopes"),
                depth,
                key,
            ));
        }
        depth
    };
    let program = p.value.as_ref().ok_or_else(|| fail("missing required parameter"))?;
    let mut pc = 0;
    let mut stack = Vec::<Num>::new();
    let invalid = || fail("invalid expression program");
    while let Some(token) = program.get(pc) {
        pc += 1;
        let n = match token {
            Token::Name(name) => resolve(view, scope, name, Some((p, depth)), memo)?,
            Token::Number(n) => n.clone(),
            Token::Unary(op) => {
                let x = stack.pop().ok_or_else(invalid)?;
                match *op {
                    "-" => -&x,
                    "!" => boolean(x.is_zero()),
                    "bool" => boolean(!x.is_zero()),
                    _ => return Err(invalid()),
                }
            }
            Token::Branch(target) => {
                if stack.pop().ok_or_else(invalid)?.is_zero() {
                    pc = usize::try_from(*target).map_err(|_| invalid())?
                }
                continue;
            }
            Token::Jump(target) => {
                pc = usize::try_from(*target).map_err(|_| invalid())?;
                continue;
            }
            Token::Short(on, target) => {
                let x = stack.pop().ok_or_else(invalid)?;
                if x.is_zero() == *on {
                    continue;
                }
                pc = usize::try_from(*target).map_err(|_| invalid())?;
                boolean(*on)
            }
            Token::Binary(op) => {
                let b = stack.pop().ok_or_else(invalid)?;
                let a = stack.pop().ok_or_else(invalid)?;
                match *op {
                    "+" => &a + &b,
                    "-" => &a - &b,
                    "*" => &a * &b,
                    "/" => a.div(&b).map_err(|_| fail("division by zero"))?,
                    "^" => math::power(&a, &b).map_err(|e| e.diagnostic(&p.loc, fail))?,
                    "<" => boolean(a < b),
                    "<=" => boolean(a <= b),
                    ">" => boolean(a > b),
                    ">=" => boolean(a >= b),
                    "==" => boolean(a == b),
                    "!=" => boolean(a != b),
                    _ => return Err(invalid()),
                }
            }
            Token::Call(name, argc) => {
                let start = stack
                    .len()
                    .checked_sub(usize::try_from(*argc).map_err(|_| invalid())?)
                    .ok_or_else(invalid)?;
                let (result, rounded) =
                    math::call(name, &stack[start..], p.dialect, view.nl.rounding.as_ref())
                        .map_err(|e| {
                            e.diagnostic(&p.loc, |reason| fail(&format!("{name}(): {reason}")))
                        })?;
                if rounded && let ReadMode::Record(events) = memo.mode {
                    reserve(events, 1, &p.loc)?;
                    events.push(RoundingEvent {
                        file: p.loc.path.clone(),
                        line: p.loc.start.line,
                        instance_path: view.instance_path(depth),
                        param: p.name.clone(),
                        rounded: result.clone(),
                    });
                }
                stack.truncate(start);
                result
            }
        };
        if n.bit_size() > BITS {
            return Err(limit(&p.loc, "limit:number-size"));
        }
        reserve(&mut stack, 1, &p.loc)?;
        stack.push(n);
    }
    if stack.len() != 1 {
        return Err(invalid());
    }
    let v = stack.pop().ok_or_else(invalid)?;
    memo.active.pop();
    memo.values.insert(id, v.clone());
    Ok(v)
}
