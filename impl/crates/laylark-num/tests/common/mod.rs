//! Evaluates number expressions (see `expr.rs`) with `laylark-num`, the way the language does:
//! left to right, the first error wins, results printed as `print` prints them. The Python
//! driver `impl/tools/difftest/drivers/num/driver.py` does the same with the prototype, so the
//! two can be compared text for text.

#![allow(dead_code, unreachable_pub)]

pub mod expr;

use expr::Expr;
use laylark_diag::Code;
use laylark_num::{Num, NumError};

/// Explicit wide limit for the differential corpus, shared with driver.py.
pub const MAX_BITS: u64 = 200_000;

#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Num(Num),
    Bool(bool),
    Str(String),
    List(Vec<Value>),
}

/// What `print(expr)` prints, or `error <code>`.
pub fn run(src: &str) -> String {
    let e = expr::parse(src).unwrap_or_else(|e| panic!("bad test expression {src:?}: {e}"));
    match eval(&e) {
        Ok(v) => text(&v),
        Err(code) => format!("error {code}"),
    }
}

pub fn text(v: &Value) -> String {
    match v {
        Value::Num(n) => n.to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Str(s) => s.clone(),
        Value::List(items) => {
            let inner: Vec<String> = items.iter().map(text).collect();
            format!("[{}]", inner.join(", "))
        }
    }
}

fn code(e: NumError) -> String {
    match e.code() {
        Code::Error(c) => c.id().to_string(),
        other => other.as_str().to_string(),
    }
}

/// A type error, `E2-2`.
fn type_error() -> String {
    "E2-2".to_string()
}

fn num(v: Value) -> Result<Num, String> {
    match v {
        Value::Num(n) => Ok(n),
        _ => Err(type_error()),
    }
}

/// Also checks the size of every result, like the prototype's evaluator (3.6.2).
fn checked(r: Result<Num, NumError>) -> Result<Value, String> {
    let n = r.map_err(code)?;
    if n.bit_size() > MAX_BITS {
        return Err(code(NumError::TooLarge));
    }
    Ok(Value::Num(n))
}

pub fn eval(e: &Expr) -> Result<Value, String> {
    match e {
        Expr::Num(t) => checked(Num::from_literal(t, MAX_BITS)),
        Expr::Str(s) => Ok(Value::Str(s.clone())),
        Expr::Name(n) => match n.as_str() {
            "um" => Ok(Value::Num(Num::ONE)),
            "nm" => checked(Num::ratio(1, 1000)),
            "mm" => Ok(Value::Num(Num::from(1000))),
            "True" => Ok(Value::Bool(true)),
            "False" => Ok(Value::Bool(false)),
            _ => Err("E3-1".to_string()),
        },
        Expr::List(items) => Ok(Value::List(items.iter().map(eval).collect::<Result<_, _>>()?)),
        Expr::Unary(op, x) => {
            let x = num(eval(x)?)?;
            checked(match *op {
                "-" => Ok(x.neg()),
                "+" => Ok(x),
                _ => x.bit_not(),
            })
        }
        Expr::Binary(op, a, b) => {
            let (a, b) = (num(eval(a)?)?, num(eval(b)?)?);
            let cmp = |want: bool| Ok(Value::Bool(want));
            match *op {
                "==" => cmp(a == b),
                "!=" => cmp(a != b),
                "<" => cmp(a < b),
                "<=" => cmp(a <= b),
                ">" => cmp(a > b),
                ">=" => cmp(a >= b),
                "+" => checked(Ok(a.add(&b))),
                "-" => checked(Ok(a.sub(&b))),
                "*" => checked(Ok(a.mul(&b))),
                "/" => checked(a.div(&b)),
                "//" => checked(a.floor_div(&b)),
                "%" => checked(a.rem(&b)),
                "**" => checked(a.pow(&b, MAX_BITS)),
                "&" => checked(a.bit_and(&b)),
                "|" => checked(a.bit_or(&b)),
                "^" => checked(a.bit_xor(&b)),
                "<<" => checked(a.shl(&b, MAX_BITS)),
                ">>" => checked(a.shr(&b)),
                other => panic!("no operator {other}"),
            }
        }
        Expr::Call(f, args, kwargs) => call(f, args, kwargs),
    }
}

fn call(f: &str, args: &[Expr], kwargs: &[(String, Expr)]) -> Result<Value, String> {
    let mut vals = args.iter().map(eval).collect::<Result<Vec<_>, _>>()?;
    for (k, e) in kwargs {
        assert_eq!(k, "grid", "only grid= is supported");
        vals.push(eval(e)?);
    }
    let grid = |vals: &[Value]| vals.get(1).cloned().map_or(Ok(Num::ONE), num);
    let x = || vals.first().cloned().map_or_else(|| Err("E3-8".to_string()), Ok);
    match f {
        "floor" | "ceil" | "round" | "sqrt_floor" | "sqrt_ceil" => {
            let (x, g) = (num(x()?)?, grid(&vals)?);
            let no_grid = vals.len() == 1;
            checked(match (f, no_grid) {
                ("floor", true) => Ok(x.floor()),
                ("ceil", true) => Ok(x.ceil()),
                ("round", true) => Ok(x.round_half_up()),
                ("floor", false) => x.floor_to(&g),
                ("ceil", false) => x.ceil_to(&g),
                ("round", false) => x.round_to(&g),
                ("sqrt_floor", _) => x.sqrt_floor_to(&g),
                _ => x.sqrt_ceil_to(&g),
            })
        }
        "abs" => checked(Ok(num(x()?)?.abs())),
        "min" | "max" => {
            let items = match vals.as_slice() {
                [Value::List(items)] => items.clone(),
                _ => vals.clone(),
            };
            let nums = items.into_iter().map(num).collect::<Result<Vec<_>, _>>()?;
            // The first of equal values wins, as in the prototype.
            let best = nums.into_iter().reduce(|best, n| {
                let better = if f == "min" { n < best } else { n > best };
                if better { n } else { best }
            });
            best.map(Value::Num).ok_or_else(|| "E2-10".to_string())
        }
        "int" => match (x()?, vals.get(1)) {
            (Value::Num(n), None) if n.is_integer() => Ok(Value::Num(n)),
            (Value::Num(_), None) => Err(code(NumError::NotIntegerArgument)),
            (Value::Bool(b), None) => Ok(Value::Num(Num::from(i64::from(b)))),
            (Value::Str(s), None) => checked(Num::parse_int(&s, 10)),
            (Value::Str(s), Some(Value::Num(base))) => {
                let base = base.to_i64().ok_or_else(|| "E2-10".to_string())?;
                checked(Num::parse_int(&s, base))
            }
            _ => Err(type_error()),
        },
        other => panic!("no function {other}"),
    }
}
