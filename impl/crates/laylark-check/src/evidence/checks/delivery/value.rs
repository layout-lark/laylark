use super::*;
use laylark_evidence::Md5State;
use std::fmt::{self, Write};

pub(super) fn map(v: &mut Value) -> Result<&mut Object> {
    if let Value::Object(o) = v { Ok(o) } else { Err(Invalid("expected object")) }
}
pub(super) fn set(v: &mut Value, key: &str, x: Value) -> Result<()> {
    map(v)?.insert(text(key)?, x);
    Ok(())
}
pub(super) fn list<const N: usize>(items: [Value; N]) -> Result<Value> {
    let mut out = vec_for(N)?;
    out.extend(items);
    Ok(Value::Array(out))
}
pub(super) fn int(n: u64) -> Value {
    Value::Integer(n.to_string())
}
pub(super) fn exact(n: u64) -> Value {
    Value::from(&Num::from(n))
}
pub(super) fn checked(n: u64, m: u64) -> Result<u64> {
    n.checked_add(m).ok_or(Error::limit("limit:report"))
}
pub(in crate::evidence::checks) fn sort_work(c: &mut GeomContext, n: usize) -> Result<()> {
    let n = n as u64;
    c.work(
        n.checked_mul(1 + u64::from(64 - n.leading_zeros()))
            .ok_or(Error::limit("limit:report-sort"))?,
    )?;
    Ok(())
}
pub(super) fn unique(c: &mut GeomContext, mut words: Vec<String>) -> Result<Value> {
    sort_work(c, words.len())?;
    words.sort_unstable();
    words.dedup();
    let mut out = vec_for(words.len())?;
    for s in words {
        out.push(Value::String(s))
    }
    Ok(Value::Array(out))
}
pub(in crate::evidence::checks) fn copy_value(c: &mut GeomContext, v: &Value) -> Result<Value> {
    account(c, v)?;
    Ok(v.clone())
}
pub(super) fn account(c: &mut GeomContext, v: &Value) -> Result<()> {
    let mut todo = Vec::new();
    c.work(1)?;
    push(&mut todo, v)?;
    while let Some(v) = todo.pop() {
        match v {
            Value::Array(a) => {
                c.work(a.len() as u64)?;
                for item in a {
                    push(&mut todo, item)?
                }
            }
            Value::Object(o) => {
                c.work(o.len() as u64)?;
                for (k, item) in o {
                    c.work(k.len() as u64)?;
                    push(&mut todo, item)?
                }
            }
            Value::String(s) | Value::Integer(s) => c.work(s.len() as u64)?,
            _ => {}
        }
    }
    Ok(())
}
pub(super) struct Sink(pub String);
impl Write for Sink {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.try_reserve(s.len()).map_err(|_| fmt::Error)?;
        self.0.push_str(s);
        Ok(())
    }
}
pub(in crate::evidence::checks) fn append(
    dst: &mut String,
    args: fmt::Arguments<'_>,
) -> Result<()> {
    let mut sink = Sink(std::mem::take(dst));
    sink.write_fmt(args).map_err(|_| Error::limit("limit:report-memory"))?;
    *dst = sink.0;
    Ok(())
}
pub(super) fn hex(d: laylark_evidence::Md5Digest) -> Result<String> {
    let mut s = Sink(String::new());
    d.write_hex(&mut s).map_err(|_| Error::limit("limit:digest"))?;
    Ok(s.0)
}
pub(super) fn digest(bytes: &[u8]) -> Result<String> {
    hex(raw_digest(bytes)?)
}
pub(super) fn raw_digest(bytes: &[u8]) -> Result<laylark_evidence::Md5Digest> {
    let err = |_| Error::limit("limit:digest");
    let mut md = Md5State::new().map_err(err)?;
    md.update(bytes).map_err(err)?;
    md.finish().map_err(err)
}
// E.1 uses compact sorted UTF-8 JSON with a final line feed for identity hashes.
// Only path and unit tuples are hashed here. E.3 and E.4 use I-05 directly.
fn quote(s: &mut String, t: &str) -> Result<()> {
    append(s, format_args!("\""))?;
    for ch in t.chars() {
        let escape = match ch {
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            '\u{8}' => "\\b",
            '\u{c}' => "\\f",
            '"' => "\\\"",
            '\\' => "\\\\",
            x if x < ' ' => {
                append(s, format_args!("\\u{:04x}", x as u32))?;
                continue;
            }
            x => {
                append(s, format_args!("{x}"))?;
                continue;
            }
        };
        append(s, format_args!("{escape}"))?;
    }
    append(s, format_args!("\""))
}
pub(super) fn json(c: &mut GeomContext, v: &Value) -> Result<String> {
    enum Part<'a> {
        V(&'a Value),
        Key(&'a str),
        Raw(&'static str),
    }
    use Part::*;
    account(c, v)?;
    let mut todo = Vec::new();
    push(&mut todo, V(v))?;
    let mut s = String::new();
    while let Some(p) = todo.pop() {
        match p {
            V(Value::Array(a)) => {
                append(&mut s, format_args!("["))?;
                push(&mut todo, Raw("]"))?;
                for (i, x) in a.iter().enumerate().rev() {
                    push(&mut todo, V(x))?;
                    if i != 0 {
                        push(&mut todo, Raw(","))?
                    }
                }
            }
            V(Value::Object(o)) => {
                append(&mut s, format_args!("{{"))?;
                push(&mut todo, Raw("}"))?;
                for (i, (k, x)) in o.iter().enumerate().rev() {
                    push(&mut todo, V(x))?;
                    push(&mut todo, Raw(":"))?;
                    push(&mut todo, Key(k))?;
                    if i != 0 {
                        push(&mut todo, Raw(","))?
                    }
                }
            }
            V(Value::String(t)) => quote(&mut s, t)?,
            Key(k) => quote(&mut s, k)?,
            V(Value::Integer(n)) => append(&mut s, format_args!("{n}"))?,
            V(Value::Null) => append(&mut s, format_args!("null"))?,
            V(Value::Bool(b)) => append(&mut s, format_args!("{b}"))?,
            Raw(t) => append(&mut s, format_args!("{t}"))?,
        }
    }
    Ok(s)
}
pub(super) fn identity(c: &mut GeomContext, kind: &str, v: &Value) -> Result<String> {
    let mut s = json(c, v)?;
    append(&mut s, format_args!("\n"))?;
    c.work(s.len() as u64)?;
    let mut id = text(kind)?;
    append(&mut id, format_args!(":{}", digest(s.as_bytes())?))?;
    Ok(id)
}

// Explicit end markers give lexicographic tuple ordering, including prefixes.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Token {
    End,
    Start,
    Number(Num),
    Word(String),
}
pub(super) fn order(c: &mut GeomContext, v: &Value) -> Result<Vec<Token>> {
    let mut out = Vec::new();
    let mut todo = Vec::new();
    push(&mut todo, Some(v))?;
    while let Some(part) = todo.pop() {
        c.work(1)?;
        let t = match part {
            Some(Value::Array(a)) => {
                c.work(a.len() as u64)?;
                push(&mut todo, None)?;
                for x in a.iter().rev() {
                    push(&mut todo, Some(x))?
                }
                Token::Start
            }
            Some(Value::String(s)) => {
                c.work(s.len() as u64)?;
                Token::Word(text(s)?)
            }
            Some(v) => Token::Number(number(v)?),
            None => Token::End,
        };
        push(&mut out, t)?;
    }
    Ok(out)
}
