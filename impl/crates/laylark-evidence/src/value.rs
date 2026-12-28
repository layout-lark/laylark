use std::{collections::BTreeMap, fmt};

use laylark_num::Num;

use crate::{
    ByteField, ExactFields, ExactLimits, Md5Digest, Md5State, SchemaError, SchemaResult,
    decode_logical_bytes,
    exact::decode_fields,
    logical_bytes::{readable, write_escaped},
};

pub type Object = BTreeMap<String, Value>;

/// Delivery JSON has no inexact numeric type. Integer lexemes include arbitrarily
/// large negative special layer numbers, even on wasm32.
#[derive(Eq)]
pub enum Value {
    Null,
    Bool(bool),
    Integer(String),
    String(String),
    Array(Vec<Value>),
    Object(Object),
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Self::String(s.into())
    }
}
impl From<&Num> for Value {
    fn from(value: &Num) -> Self {
        let exact = value.to_exact();
        Self::Object(Object::from([
            ("num".into(), Self::String(exact.num)),
            ("den".into(), Self::String(exact.den)),
            ("text".into(), Self::String(exact.text)),
        ]))
    }
}

impl Value {
    pub fn logical_bytes(bytes: &[u8]) -> Self {
        let (key, value) = if let Some(text) = readable(bytes) {
            ("utf8", text.to_owned())
        } else {
            let mut hex = String::new();
            crate::hex::write(&mut hex, bytes).expect("string sink");
            ("bytes_hex", hex)
        };
        Self::Object(Object::from([(key.into(), Self::String(value))]))
    }

    pub fn as_object(&self) -> Option<&Object> {
        if let Self::Object(v) = self { Some(v) } else { None }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        if let Self::Array(v) = self { Some(v) } else { None }
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Self::String(v) = self { Some(v) } else { None }
    }

    pub fn as_u64(&self) -> Option<u64> {
        if let Self::Integer(v) = self { v.parse().ok() } else { None }
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object()?.get(key)
    }

    pub fn exact(&self, limits: ExactLimits) -> SchemaResult<Num> {
        const BAD: SchemaError = SchemaError::Invalid("expected an exact number");
        let o = self.as_object().ok_or(BAD)?;
        if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "num" | "den" | "text")) {
            return Err(BAD.at(k));
        }
        let field = |k: &str| o.get(k).and_then(Self::as_str).ok_or_else(|| BAD.at(k));
        decode_fields(
            ExactFields { num: field("num")?, den: field("den")?, text: field("text")? },
            limits,
        )
        .map_err(|(key, error)| SchemaError::scalar(error).at(key))
    }

    pub fn bytes(&self, limit: u64) -> SchemaResult<std::borrow::Cow<'_, [u8]>> {
        const BAD: SchemaError = SchemaError::Invalid("expected a logical byte string");
        let o = self.as_object().filter(|o| o.len() == 1).ok_or(BAD)?;
        let field = if let Some(v) = o.get("utf8") {
            ByteField::Utf8(v.as_str().ok_or(BAD)?)
        } else {
            ByteField::BytesHex(o.get("bytes_hex").and_then(Self::as_str).ok_or(BAD)?)
        };
        decode_logical_bytes(field, limit).map_err(SchemaError::scalar)
    }

    // Only the current path is retained, including for very wide objects.
    pub(crate) fn tokens(&self) -> impl Iterator<Item = Token<'_>> {
        let mut stack = vec![Frame::Visit(self)];
        std::iter::from_fn(move || {
            Some(match stack.pop()? {
                Frame::Visit(v) => match v {
                    Self::Null => Token::Null,
                    Self::Bool(v) => Token::Bool(*v),
                    Self::Integer(s) => Token::Integer(s),
                    Self::String(s) => Token::String(s),
                    Self::Array(a) => {
                        stack.push(Frame::Array(a.iter(), true));
                        Token::OpenArray
                    }
                    Self::Object(o) => {
                        stack.push(Frame::Object(o.iter(), true));
                        Token::OpenObject
                    }
                },
                Frame::Array(mut it, first) => match it.next() {
                    None => Token::CloseArray,
                    Some(v) => {
                        stack.push(Frame::Array(it, false));
                        stack.push(Frame::Visit(v));
                        Token::Item(first)
                    }
                },
                Frame::Object(mut it, first) => match it.next() {
                    None => Token::CloseObject,
                    Some((k, v)) => {
                        stack.push(Frame::Object(it, false));
                        stack.push(Frame::Visit(v));
                        Token::Key(first, k)
                    }
                },
            })
        })
    }

    pub(crate) fn write(&self, out: &mut (impl fmt::Write + ?Sized)) -> fmt::Result {
        for token in self.tokens() {
            match token {
                Token::Null => out.write_str("null")?,
                Token::Bool(b) => out.write_str(if b { "true" } else { "false" })?,
                Token::Integer(n) => out.write_str(n)?,
                Token::String(s) => quoted(out, s)?,
                Token::OpenArray => out.write_char('[')?,
                Token::CloseArray => out.write_char(']')?,
                Token::OpenObject => out.write_char('{')?,
                Token::CloseObject => out.write_char('}')?,
                Token::Item(first) => {
                    if !first {
                        out.write_char(',')?
                    }
                }
                Token::Key(first, k) => {
                    if !first {
                        out.write_char(',')?
                    }
                    quoted(out, k)?;
                    out.write_char(':')?;
                }
            }
        }
        Ok(())
    }

    /// Hash the compact, sorted UTF-8 encoding including the final LF.
    pub(crate) fn digest(&self) -> SchemaResult<Md5Digest> {
        struct Sink(Md5State);
        impl fmt::Write for Sink {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                self.0.update(text.as_bytes()).map_err(|_| fmt::Error)
            }
        }
        let mut sink = Sink(Md5State::new().map_err(SchemaError::scalar)?);
        self.write(&mut sink)?;
        sink.0.update(b"\n").map_err(SchemaError::scalar)?;
        sink.0.finish().map_err(SchemaError::scalar)
    }
}

pub fn write_value(value: &Value, out: &mut (impl fmt::Write + ?Sized)) -> fmt::Result {
    value.write(out)
}

pub fn write_json_string(out: &mut (impl fmt::Write + ?Sized), text: &str) -> fmt::Result {
    quoted(out, text)
}

fn quoted(out: &mut (impl fmt::Write + ?Sized), text: &str) -> fmt::Result {
    out.write_char('"')?;
    write_escaped(out, text)?;
    out.write_char('"')
}

enum Frame<'a> {
    Visit(&'a Value),
    Array(std::slice::Iter<'a, Value>, bool),
    Object(std::collections::btree_map::Iter<'a, String, Value>, bool),
}

#[derive(PartialEq)]
pub(crate) enum Token<'a> {
    Null,
    Bool(bool),
    Integer(&'a str),
    String(&'a str),
    OpenArray,
    CloseArray,
    OpenObject,
    CloseObject,
    Item(bool),
    Key(bool, &'a str),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.tokens().eq(other.tokens())
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f)
    }
}

impl Clone for Value {
    fn clone(&self) -> Self {
        enum Step<'a, 'b> {
            Array(std::slice::Iter<'a, Value>, std::slice::IterMut<'b, Value>),
            Object(
                std::collections::btree_map::Values<'a, String, Value>,
                std::collections::btree_map::ValuesMut<'b, String, Value>,
            ),
        }
        fn assign<'a, 'b>(src: &'a Value, dst: &'b mut Value, stack: &mut Vec<Step<'a, 'b>>) {
            match src {
                Value::Null => *dst = Value::Null,
                Value::Bool(b) => *dst = Value::Bool(*b),
                Value::String(s) => *dst = Value::String(s.clone()),
                Value::Integer(n) => *dst = Value::Integer(n.clone()),
                Value::Array(a) => {
                    *dst = Value::Array((0..a.len()).map(|_| Value::Null).collect());
                    let Value::Array(copy) = dst else { unreachable!() };
                    stack.push(Step::Array(a.iter(), copy.iter_mut()));
                }
                Value::Object(o) => {
                    *dst = Value::Object(o.keys().map(|k| (k.clone(), Value::Null)).collect());
                    let Value::Object(copy) = dst else { unreachable!() };
                    stack.push(Step::Object(o.values(), copy.values_mut()));
                }
            }
        }
        let mut result = Self::Null;
        let mut stack = Vec::new();
        assign(self, &mut result, &mut stack);
        while let Some(step) = stack.last_mut() {
            let next = match step {
                Step::Array(src, dst) => src.next().zip(dst.next()),
                Step::Object(src, dst) => src.next().zip(dst.next()),
            };
            if let Some((s, d)) = next {
                assign(s, d, &mut stack);
            } else {
                stack.pop();
            }
        }
        result
    }
}

impl Drop for Value {
    fn drop(&mut self) {
        // Detach before each local value drops. Its own drop sees no children.
        fn detach(v: &mut Value, pending: &mut Vec<Value>) {
            match v {
                Value::Array(items) => pending.append(items),
                Value::Object(fields) if !fields.is_empty() => {
                    pending.extend(std::mem::take(fields).into_values())
                }
                _ => {}
            }
        }
        let mut pending = Vec::new();
        detach(self, &mut pending);
        while let Some(mut value) = pending.pop() {
            detach(&mut value, &mut pending)
        }
    }
}
