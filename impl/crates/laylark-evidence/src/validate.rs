//! Interpret only the vocabulary used by the embedded Appendix E schemas.
//! No user-provided schemas, URI resolution, or regular-expression engine.
pub(crate) mod assembly;
mod checks;
mod delivery;
mod evidence;
mod expressions;
mod region;
mod rules;

use std::sync::OnceLock;

use laylark_num::Num;

use crate::{
    DEFINITIONS, Limits, Md5Digest, Object, Schema, SchemaError, SchemaResult, Value, json,
};
use SchemaError::{Invalid, Limit};
type Result<T = ()> = SchemaResult<T>;

trait At<T> {
    fn at(self, key: impl std::fmt::Display) -> Result<T>;
}
impl<T> At<T> for Result<T> {
    fn at(self, key: impl std::fmt::Display) -> Result<T> {
        self.map_err(|e| e.at(key))
    }
}

enum Segment<'a> {
    Key(&'a str),
    Index(usize),
}
fn located(mut error: SchemaError, path: &[Segment<'_>]) -> SchemaError {
    for segment in path.iter().rev() {
        error = match segment {
            Segment::Key(k) => error.at(k),
            Segment::Index(i) => error.at(i),
        };
    }
    error
}

fn definitions() -> &'static Object {
    static DEFINITIONS_TREE: OnceLock<Value> = OnceLock::new();
    DEFINITIONS_TREE
        .get_or_init(|| json::parse(DEFINITIONS, 100_000).expect("embedded schema"))
        .get("$defs")
        .and_then(Value::as_object)
        .expect("definitions")
}

pub(crate) fn document(schema: Schema, value: &Value, limits: Limits) -> Result {
    let mut nodes = limits.max_nodes;
    let mut bytes = limits.max_bytes.checked_sub(1).ok_or(Limit)?;
    measure(value, schema.max_depth(), &mut nodes, &mut bytes)?;
    rules::validate(value, &definitions()[schema.definition()], limits)?;
    let fields = object(value)?;
    match schema {
        Schema::CheckEvidence => evidence::validate(fields, limits),
        Schema::CheckReport => checks::validate(fields, limits),
        Schema::EvalReport => delivery::evaluation(fields, limits),
        Schema::StructureManifest => delivery::manifest(fields, limits),
        Schema::EvalConfig => delivery::config(fields, limits),
    }
}

// Check producer-built trees too. Include exact JSON escaping costs and final LF.
fn measure(value: &Value, depth: usize, nodes: &mut usize, bytes: &mut usize) -> Result {
    use crate::value::Token;
    fn quoted(s: &str) -> usize {
        s.bytes()
            .map(|b| match b {
                b'"' | b'\\' | 8 | 9 | 10 | 12 | 13 => 2,
                0..=31 => 6,
                _ => 1,
            })
            .fold(2usize, usize::saturating_add)
    }
    let mut path = Vec::new();
    for token in value.tokens() {
        if !matches!(
            token,
            Token::CloseArray | Token::CloseObject | Token::Item(_) | Token::Key(..)
        ) {
            if path.len() > depth {
                return Err(Limit);
            }
            *nodes = nodes.checked_sub(1).ok_or(Limit)?;
        }
        let size = match token {
            Token::Null | Token::Bool(true) => 4,
            Token::Bool(false) => 5,
            Token::String(s) => quoted(s),
            Token::Integer(n) if json::valid_integer(n) => n.len(),
            Token::Integer(_) => return Err(located(Invalid("invalid integer"), &path)),
            Token::OpenArray | Token::OpenObject => {
                path.push(Segment::Index(0));
                1
            }
            Token::CloseArray | Token::CloseObject => {
                path.pop();
                1
            }
            Token::Item(first) => {
                if let Some(Segment::Index(index)) = path.last_mut() {
                    *index += usize::from(!first);
                }
                usize::from(!first)
            }
            Token::Key(first, k) => {
                *path.last_mut().expect("object key") = Segment::Key(k);
                quoted(k).saturating_add(1 + usize::from(!first))
            }
        };
        *bytes = bytes.checked_sub(size).ok_or(Limit)?;
    }
    Ok(())
}

fn object(v: &Value) -> Result<&Object> {
    v.as_object().ok_or(Invalid("expected object"))
}
fn array(v: &Value) -> Result<&[Value]> {
    v.as_array().ok_or(Invalid("expected array"))
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or(Invalid("expected string"))
}
fn number(v: &Value) -> Result<u64> {
    v.as_u64().ok_or(Invalid("expected nonnegative count"))
}
fn flag(v: &Value) -> bool {
    matches!(v, Value::Bool(true))
}
fn present(v: &Value) -> bool {
    !matches!(v, Value::Null)
}
fn required<'a>(o: &'a Object, k: &'static str) -> Result<&'a Value> {
    o.get(k).ok_or(Invalid(k))
}
fn ensure(ok: bool, reason: &'static str) -> Result {
    if ok { Ok(()) } else { Err(Invalid(reason)) }
}
pub(crate) fn digest(v: &Value) -> Result<Md5Digest> {
    Md5Digest::from_hex(text(v)?).map_err(SchemaError::scalar)
}
fn units(dbu: &Value, grid: &Value, limits: Limits) -> Result {
    let dbu = dbu.exact(limits.exact)?;
    let grid = grid.exact(limits.exact)?;
    ensure(
        dbu.is_positive() && grid.is_positive() && grid.div(&dbu).is_ok_and(|n| n.is_integer()),
        "GRID must be a positive multiple of DBU",
    )
    .at(if dbu.is_positive() { "grid" } else { "dbu" })
}

fn bounds(value: &Value, limits: Limits, positive: bool) -> Result<[Num; 4]> {
    let [a, b, c, d] = match array(value)? {
        [a, b, c, d] => [a, b, c, d],
        [p, q] => {
            let ([a, b], [c, d]) = (array(p)?, array(q)?) else {
                return Err(Invalid("expected points"));
            };
            [a, b, c, d]
        }
        _ => return Err(Invalid("expected bounds")),
    };
    let values = [
        a.exact(limits.exact)?,
        b.exact(limits.exact)?,
        c.exact(limits.exact)?,
        d.exact(limits.exact)?,
    ];
    let [x, y, u, v] = &values;
    ensure(if positive { x < u && y < v } else { x <= u && y <= v }, "invalid box extents")?;
    Ok(values)
}
