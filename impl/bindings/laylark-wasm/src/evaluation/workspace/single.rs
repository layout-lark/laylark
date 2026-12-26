//! Route 1 uses exact E.1 values. No decimal passes through a floating-point type.
use super::*;
use config::Field;
use eval::ArgumentValue as Arg;
use laylark_view::query::Num;

pub(super) fn exact(field: &Field<'_>) -> Job<Num> {
    field.only(&["num", "den", "text"])?;
    let n = field.name("num")?;
    let d = field.name("den")?;
    let parse = |s: &str| Num::parse_int(s, 10).map_err(|_| field.bad());
    let (numerator, denominator) = (parse(&n)?, parse(&d)?);
    // Match the I-05 exact input ceiling before canonical formatting.
    if numerator.bit_size().max(denominator.bit_size()) > 65_536 {
        return Err(field.bad());
    }
    let value = numerator.div(&denominator).map_err(|_| field.bad())?;
    let canonical = value.to_exact();
    if (canonical.num, canonical.den, canonical.text) != (n, d, field.name("text")?) {
        return Err(field.bad());
    }
    Ok(value)
}

fn binding(v: Field<'_>) -> Job<eval::NetlistBinding> {
    v.only(&["netlist", "subckt", "netmap", "devmap"])?;
    Ok(eval::NetlistBinding {
        netlist: v.name("netlist")?,
        subckt: v.name("subckt")?,
        netmap: v.strings("netmap")?,
        devmap: v.strings("devmap")?,
    })
}

pub(super) fn decode(cell: &Field<'_>) -> Job<eval::SingleCell> {
    cell.only(&[
        "root",
        "file",
        "cell",
        "tech",
        "name",
        "dbu",
        "grid",
        "libname",
        "pos_args",
        "args",
        "units",
        "gds_header",
        "netlists",
        "netlist_binding",
    ])?;
    let tech = cell.required("tech")?;
    tech.only(&["root", "file", "class"])?;
    let arg = |v| argument(v, true, 0);
    let decl = |v: Field<'_>| {
        let map = v.map(|x| argument(x, false, 0))?;
        Ok::<_, Problem>(Arg::Dict(map.into_iter().map(|(k, v)| (Arg::String(k), v)).collect()))
    };
    let units = match cell.get("units") {
        None => None,
        Some(v) if matches!(v.value, Json::Array(_)) => {
            Some(Arg::Tuple(v.list(|x| exact(&x).map(Arg::Num))?))
        }
        Some(v) => Some(bytes(&v)?),
    };
    Ok(eval::SingleCell {
        root: cell.name("root")?,
        file: cell.name("file")?,
        cell: cell.name("cell")?,
        tech: eval::Tech {
            root: tech.name("root")?,
            file: tech.name("file")?,
            class: tech.name("class")?,
        },
        dbu: exact(&cell.required("dbu")?)?,
        grid: exact(&cell.required("grid")?)?,
        name: cell.get("name").map(|v| v.string()).transpose()?,
        libname: cell.get("libname").map(|v| v.string().map(Arg::String)).transpose()?,
        units,
        gds_header: cell.get("gds_header").map(decl).transpose()?,
        netlists: cell.get("netlists").map(decl).transpose()?,
        netlist_binding: cell.nullable("netlist_binding").map(binding).transpose()?,
        args: cell.get("pos_args").map(|v| v.list(arg)).transpose()?.unwrap_or_default(),
        kwargs: cell
            .get("args")
            .map(|v| v.map(arg))
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .collect(),
    })
}

fn bytes(v: &Field<'_>) -> Job<Arg> {
    if v.object()?.len() != 1 {
        return Err(v.bad());
    }
    if let Some(value) = v.get("utf8") {
        let s = value.string()?;
        if s.contains('\0') {
            return Err(value.bad());
        }
        return Ok(Arg::Bytes(s.into_bytes()));
    }
    let s = v.name("bytes_hex")?;
    if !s.len().is_multiple_of(2)
        || !s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(v.bad());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| v.bad()))
        .collect::<Job<_>>()
        .map(Arg::Bytes)
}

fn integer(v: &Field<'_>) -> Job<Num> {
    let Json::Number(n) = v.value else { return Err(v.bad()) };
    Num::parse_int(n, 10).map_err(|_| v.bad())
}

fn argument(v: Field<'_>, tagged: bool, depth: u32) -> Job<Arg> {
    if depth > 50 {
        return Err(v.bad());
    }
    let child = |x| argument(x, tagged, depth + 1);
    Ok(match v.value {
        Json::Null => Arg::None,
        Json::Bool(b) => Arg::Bool(*b),
        Json::String(s) => Arg::String(s.clone()),
        Json::Number(_) => Arg::Int(integer(&v)?),
        Json::Array(_) => Arg::List(v.list(child)?),
        Json::Object(m) if m.contains_key("num") && m.contains_key("den") => Arg::Num(exact(&v)?),
        Json::Object(m)
            if m.len() == 1 && (m.contains_key("bytes_hex") || m.contains_key("utf8")) =>
        {
            bytes(&v)?
        }
        Json::Object(_) if !tagged => {
            let rows = v.map(child)?;
            Arg::Dict(rows.into_iter().map(|(k, v)| (Arg::String(k), v)).collect())
        }
        // Only the outer E.5 arg may have an explicit numeric kind.
        // Nested members use the structural_value schema.
        Json::Object(m) if depth == 0 && m.contains_key("kind") => {
            v.only(&["kind", "value"])?;
            let value = v.required("value")?;
            match v.name("kind")?.as_str() {
                "int" => Arg::Int(integer(&value)?),
                "num" => Arg::Num(
                    Num::from_literal(&value.string()?, eval::Limits::default().number_bits)
                        .map_err(|_| value.bad())?,
                ),
                _ => return Err(v.bad()),
            }
        }
        Json::Object(m)
            if m.len() == 2 && m.contains_key("type") && m.contains_key("description") =>
        {
            if v.name("type")?.is_empty() {
                return Err(v.bad());
            }
            let fields = v.map(|x| x.string().map(Arg::String))?;
            Arg::Dict(fields.into_iter().map(|(k, v)| (Arg::String(k), v)).collect())
        }
        Json::Object(m) if m.len() == 1 => {
            let key = m.keys().next().ok_or_else(|| v.bad())?;
            let items = v.required(key)?;
            match key.as_str() {
                "list" => Arg::List(items.list(child)?),
                "set" => Arg::Set(items.list(child)?),
                "layer" => {
                    let pair = items.list(|n| integer(&n))?;
                    let [l, d] = pair.try_into().map_err(|_| items.bad())?;
                    if l > Num::from(65535)
                        || d > Num::from(65535)
                        || d < Num::from(-65536)
                        || (d.is_negative() && l.is_negative())
                    {
                        return Err(items.bad());
                    }
                    Arg::Layer(l, d)
                }
                // Unknown shapes and valid but unsupported forms (entries,
                // polygon, etc.) have different native diagnostics.
                _ => return Err(v.bad()),
            }
        }
        Json::Object(_) => return Err(v.bad()),
    })
}
