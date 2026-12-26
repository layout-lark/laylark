//! Shared typed JSON operations over a host-bounded W25 JSON value.
use super::*;
use crate::{Error, Result};
use laylark_record::{Bounds, sidecar::Json};
use std::fmt::{self, Display};
mod transaction;
pub use transaction::{DecodedBegin, decode_begin, retained_page};

const BAD: Error = Error::Protocol("invalid I-07 control field");

fn digits(value: &str) -> bool {
    !value.is_empty()
        && (value == "0" || !value.starts_with('0'))
        && value.bytes().all(|b| b.is_ascii_digit())
}

pub fn unsigned(value: &Json) -> Result<u64> {
    let Json::String(s) = value else { return Err(BAD) };
    if !digits(s) {
        return Err(BAD);
    }
    s.parse().map_err(|_| BAD)
}
pub fn signed(value: &Json) -> Result<i64> {
    let Json::String(s) = value else { return Err(BAD) };
    if s == "-0" || !digits(s.strip_prefix('-').unwrap_or(s)) {
        return Err(BAD);
    }
    s.parse().map_err(|_| BAD)
}

fn small<T: std::str::FromStr>(value: &Json) -> Result<T> {
    let Json::Number(s) = value else { return Err(BAD) };
    s.parse().map_err(|_| BAD)
}
fn field<'a>(v: &'a Json, k: &str) -> Result<&'a Json> {
    let Json::Object(map) = v else { return Err(BAD) };
    map.get(k).ok_or(BAD)
}
fn array<const N: usize>(v: &Json) -> Result<&[Json; N]> {
    let Json::Array(a) = v else { return Err(BAD) };
    a.as_slice().try_into().map_err(|_| BAD)
}
fn ratio(v: &Json) -> Result<Ratio> {
    Ok(Ratio { num: signed(field(v, "num")?)?, den: small(field(v, "den")?)? })
}

pub fn key(v: &Json) -> Result<Key> {
    let read = |name| unsigned(field(v, name)?);
    Ok(Key {
        stamp: Stamp { revision: read("revision")?, view: read("view")? },
        request: read("request")?,
        tx_id: read("tx_id")?,
    })
}

pub fn viewport(v: &Json) -> Result<Viewport> {
    if operation(v)? != "view" {
        return Err(BAD);
    }
    let [a, b, c, d] = array(field(v, "device_box")?)?;
    let g = field(v, "grid")?;
    let Json::Object(fields) = g else { return Err(BAD) };
    let [x, y] = array(field(g, "center")?)?;
    let [dx, dy] = array(field(g, "offset")?)?;
    let Json::Bool(halo) = field(g, "halo")? else { return Err(BAD) };
    let grid = Grid {
        center: [ratio(x)?, ratio(y)?],
        dbu_per_pixel: ratio(field(g, "dbu_per_pixel")?)?,
        dpr: ratio(field(g, "dpr")?)?,
        offset: [small(dx)?, small(dy)?],
        cross_width: small(field(g, "cross_width")?)?,
        halo: *halo,
    };
    grid.check_k(fields.get("k").map(small).transpose()?)?;
    let view = Viewport {
        grid,
        device_box: Bounds { min: [signed(a)?, signed(b)?], max: [signed(c)?, signed(d)?] },
        credit: unsigned(field(v, "credit")?)?,
    };
    view.validate()?;
    Ok(view)
}

impl Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            r#"{{"revision":"{}","view":"{}","request":"{}","tx_id":"{}"}}"#,
            self.stamp.revision, self.stamp.view, self.request, self.tx_id
        )
    }
}
impl Display for Ratio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, r#"{{"num":"{}","den":{}}}"#, self.num, self.den)
    }
}

impl Viewport {
    pub fn write_json(self, out: &mut impl fmt::Write) -> Result<()> {
        self.validate()?;
        let g = self.grid;
        let b = self.device_box;
        write!(out,r#"{{"op":"view","device_box":["{}","{}","{}","{}"],"credit":"{}","grid":{{"center":[{},{}],"dbu_per_pixel":{},"dpr":{},"offset":[{},{}],"cross_width":{},"halo":{},"k":{}}}}}"#,
            b.min[0],b.min[1],b.max[0],b.max[1],self.credit,g.center[0],g.center[1],g.dbu_per_pixel,g.dpr,g.offset[0],g.offset[1],g.cross_width,g.halo,g.style_pixel()?).map_err(|_|Error::Capacity)
    }
}
pub fn operation(value: &Json) -> Result<&str> {
    let Json::String(op) = field(value, "op")? else { return Err(BAD) };
    match op.as_str() {
        "open" | "view" | "invalidate" | "budget" | "tx_begin" | "frame" | "tx_commit"
        | "cancel" | "run:cancelled" | "report" | "pick" | "source" | "search" | "exact"
        | "delta" | "reply" => Ok(op),
        _ => Err(BAD),
    }
}

pub fn ticket(value: &Json) -> Result<crate::query::Ticket> {
    let stamp = Stamp {
        revision: unsigned(field(value, "revision")?)?,
        view: unsigned(field(value, "view")?)?,
    };
    Ok(crate::query::Ticket {
        stamp,
        request: unsigned(field(value, "request")?)?,
        group: small(field(value, "group")?)?,
    })
}

#[derive(Debug, Eq, PartialEq)]
pub enum Command<'a> {
    Open(Offer),
    Begin(Begin, &'a [Json]),
    CancelQuery(crate::query::Ticket),
    View(Viewport),
    Frame(Key, u64),
    Commit(Key, End),
    Cancel(Key),
    Budget(crate::budget::Usage, u64),
    Query(&'a str, crate::query::Ticket),
}
pub fn decode(value: &Json) -> Result<Command<'_>> {
    let read = |k| unsigned(field(value, k)?);
    Ok(match operation(value)? {
        "open" => Command::Open(transaction::offer(value)?),
        "tx_begin" => {
            let decoded = decode_begin(value)?;
            Command::Begin(decoded.begin, decoded.retained_pages)
        }
        "view" => Command::View(viewport(value)?),
        "cancel" if matches!(value,Json::Object(fields) if !fields.contains_key("tx_id")) => {
            Command::CancelQuery(ticket(value)?)
        }
        "cancel" => Command::Cancel(key(value)?),
        "frame" => Command::Frame(key(value)?, read("sequence")?),
        "tx_commit" => {
            let Json::Bool(complete) = field(value, "complete")? else { return Err(BAD) };
            Command::Commit(key(value)?, End { count: read("count")?, complete: *complete })
        }
        "budget" => Command::Budget(
            crate::budget::Usage {
                limit: read("limit")?,
                kernel: read("kernel")?,
                evaluator: read("evaluator")?,
                serial_minimum: read("serial_minimum")?,
                cpu: read("cpu")?,
                gpu: read("gpu")?,
            },
            read("credit")?,
        ),
        op @ ("pick" | "source" | "search" | "exact" | "delta") => {
            Command::Query(op, ticket(value)?)
        }
        _ => return Err(BAD),
    })
}

/// Stream an I-05 byte-safe string without an intermediate allocation.
pub struct Name<'a>(pub &'a [u8]);
impl Display for Name<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.0.contains(&0)
            && let Ok(text) = std::str::from_utf8(self.0)
        {
            f.write_str("{\"utf8\":\"")?;
            for c in text.chars() {
                match c {
                    '"' => f.write_str("\\\"")?,
                    '\\' => f.write_str("\\\\")?,
                    c if c < ' ' => write!(f, "\\u{:04x}", u32::from(c))?,
                    c => write!(f, "{c}")?,
                }
            }
        } else {
            f.write_str("{\"bytes_hex\":\"")?;
            for byte in self.0 {
                write!(f, "{byte:02x}")?;
            }
        }
        f.write_str("\"}")
    }
}
