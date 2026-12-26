use super::{Printed, Printer};
use crate::builder::expressions::{Argument, Expression};
use crate::{BuildExpr, BuildId, Subscript, UnaryOp};

impl<E, F: FnMut(&str) -> Result<(), E>> Printer<'_, F> {
    pub(super) fn expr(&mut self, id: BuildExpr) -> Printed<E> {
        self.expression(id, 1, false)
    }

    pub(super) fn expression(&mut self, id: BuildExpr, min: u8, member_base: bool) -> Printed<E> {
        let root = &self.arena.expressions[id.0 as usize];
        let start = self.out.bytes;
        let group = min > power(root)
            || member_base && matches!(root, Expression::Number(n) if !n.contains('/'));
        self.nested(|p| {
            if group {
                p.emit("(")?;
            }
            p.expression_body(root)?;
            if group {
                p.emit(")")?;
            }
            p.record(BuildId::Expression(id), start);
            Ok(())
        })
    }

    fn expression_body(&mut self, root: &Expression) -> Printed<E> {
        match root {
            Expression::Name(name) => self.emit(name),
            Expression::Generic(name, items, variadic) => {
                self.emit(name)?;
                self.emit("[")?;
                if items.is_empty() {
                    self.emit("()")?;
                } else {
                    self.expr_list(items)?;
                }
                if *variadic {
                    self.emit(", ...")?;
                }
                self.emit("]")
            }
            Expression::None => self.emit("None"),
            Expression::Bool(value) => self.emit(if *value { "True" } else { "False" }),
            Expression::Number(text) => {
                if let Some((numerator, denominator)) = text.split_once('/') {
                    self.emit("(")?;
                    self.emit(numerator)?;
                    self.emit(" / ")?;
                    self.emit(denominator)?;
                    self.emit(")")
                } else {
                    self.emit(text)
                }
            }
            Expression::String(value) => self.string(value),
            Expression::Bytes(value) => self.bytes(value),
            Expression::List(items, _) => {
                self.emit("[")?;
                self.expr_list(items)?;
                self.emit("]")
            }
            Expression::Tuple(items, _) => {
                self.emit("(")?;
                self.expr_list(items)?;
                if items.len() == 1 {
                    self.emit(",")?;
                }
                self.emit(")")
            }
            Expression::Dict(items) => {
                self.emit("{")?;
                self.comma_list(items, |p, &(key, value)| {
                    p.expr(key)?;
                    p.emit(": ")?;
                    p.expr(value)
                })?;
                self.emit("}")
            }
            Expression::Unary(op, value) => {
                self.emit(op.spelling())?;
                if *op == UnaryOp::Not {
                    self.emit(" ")?;
                }
                self.expression(*value, op.power(), false)
            }
            Expression::Binary(op, left, right) => {
                self.expression(*left, op.left_min(), false)?;
                self.emit(" ")?;
                self.emit(op.spelling())?;
                self.emit(" ")?;
                self.expression(*right, op.right_min(), false)
            }
            Expression::Conditional(test, then, otherwise) => {
                self.expression(*then, 2, false)?;
                self.emit(" if ")?;
                self.expression(*test, 2, false)?;
                self.emit(" else ")?;
                self.expr(*otherwise)
            }
            Expression::Call(function, args) => {
                self.expression(*function, 14, false)?;
                self.arguments(args)
            }
            Expression::Attribute(base, name) => {
                self.expression(*base, 14, true)?;
                self.emit(".")?;
                self.emit(name)
            }
            Expression::Subscript(base, index) => {
                self.expression(*base, 14, false)?;
                self.emit("[")?;
                match *index {
                    Subscript::Index(id) => self.expr(id)?,
                    Subscript::Slice { start, stop, step } => {
                        self.optional(start)?;
                        self.emit(":")?;
                        self.optional(stop)?;
                        if let Some(step) = step {
                            self.emit(":")?;
                            self.expr(step)?;
                        }
                    }
                }
                self.emit("]")
            }
        }
    }

    fn optional(&mut self, id: Option<BuildExpr>) -> Printed<E> {
        id.map_or(Ok(()), |id| self.expr(id))
    }

    pub(super) fn expr_list(&mut self, items: &[BuildExpr]) -> Printed<E> {
        self.comma_list(items, |p, &id| p.expr(id))
    }

    pub(super) fn arguments(&mut self, arguments: &[Argument]) -> Printed<E> {
        self.emit("(")?;
        self.comma_list(arguments, |p, arg| {
            let id = match arg {
                Argument::Positional(id) => id,
                Argument::Named(name, id) => {
                    p.emit(name)?;
                    p.emit("=")?;
                    id
                }
                Argument::Star(id) => {
                    p.emit("*")?;
                    id
                }
                Argument::DoubleStar(id) => {
                    p.emit("**")?;
                    id
                }
            };
            p.expr(*id)
        })?;
        self.emit(")")
    }

    pub(super) fn string(&mut self, text: &str) -> Printed<E> {
        self.emit("\"")?;
        let mut start = 0;
        for (at, ch) in text.char_indices() {
            if ch.is_control() || matches!(ch, '"' | '\\') {
                self.emit(&text[start..at])?;
                if ch.is_ascii() {
                    self.escape_byte(ch as u8)?;
                } else {
                    let code = u32::from(ch);
                    let buf =
                        [b'\\', b'u', hex(code >> 12), hex(code >> 8), hex(code >> 4), hex(code)];
                    self.emit(std::str::from_utf8(&buf).expect("ASCII Unicode escape"))?;
                }
                start = at + ch.len_utf8();
            }
        }
        self.emit(&text[start..])?;
        self.emit("\"")
    }

    fn bytes(&mut self, bytes: &[u8]) -> Printed<E> {
        self.emit("b\"")?;
        let ascii = |b: u8| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\') || b == b' ';
        let mut start = 0;
        for (at, &b) in bytes.iter().enumerate() {
            if !ascii(b) {
                self.emit(std::str::from_utf8(&bytes[start..at]).expect("printable ASCII bytes"))?;
                self.escape_byte(b)?;
                start = at + 1;
            }
        }
        self.emit(std::str::from_utf8(&bytes[start..]).expect("printable ASCII bytes"))?;
        self.emit("\"")
    }

    fn escape_byte(&mut self, byte: u8) -> Printed<E> {
        let text = match byte {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\r' => "\\r",
            b'\n' => "\\n",
            b'\t' => "\\t",
            _ => {
                let buf = [b'\\', b'x', hex(u32::from(byte) >> 4), hex(u32::from(byte))];
                return self.emit(std::str::from_utf8(&buf).expect("ASCII byte escape"));
            }
        };
        self.emit(text)
    }
}

fn power(expression: &Expression) -> u8 {
    match expression {
        Expression::Unary(op, _) => op.power(),
        Expression::Binary(op, ..) => op.power(),
        Expression::Conditional(..) => 1,
        Expression::Call(..) | Expression::Attribute(..) | Expression::Subscript(..) => 14,
        Expression::Number(text) if text.starts_with('-') && !text.contains('/') => 12,
        _ => 15,
    }
}

fn hex(value: u32) -> u8 {
    b"0123456789abcdef"[(value & 0xf) as usize]
}
