//! Code-point indexing and language text forms (§2.3).
use super::*;
use std::fmt::Write;

pub(super) fn quote(values: impl Iterator<Item = u32>, bytes: bool) -> String {
    let mut out = String::from(if bytes { "b\"" } else { "\"" });
    for c in values {
        match c {
            34 => out.push_str("\\\""),
            92 => out.push_str("\\\\"),
            10 => out.push_str("\\n"),
            13 => out.push_str("\\r"),
            9 => out.push_str("\\t"),
            32..=126 => out.push(char::from_u32(c).expect("ASCII")),
            _ if bytes || c < 128 => write!(&mut out, "\\x{c:02x}").expect("writing to a string"),
            _ if c <= 65535 => write!(&mut out, "\\u{c:04x}").expect("writing to a string"),
            _ => write!(&mut out, "\\U{c:08x}").expect("writing to a string"),
        }
    }
    out.push('"');
    out
}

fn radix(mut n: Num, conv: char) -> Result<String> {
    if conv == 'd' || n.is_zero() {
        return Ok(n.to_string());
    }
    let base = if conv == 'o' { 8 } else { 16 };
    let negative = n.is_negative();
    n = n.abs();
    let mut result = Vec::new();
    while !n.is_zero() {
        let digit = n.rem(&Num::from(base))?.to_i64().ok_or_else(invalid)?;
        let c = char::from_digit(
            u32::try_from(digit).map_err(|_| invalid())?,
            u32::try_from(base).map_err(|_| invalid())?,
        )
        .ok_or_else(invalid)?;
        result.push(if conv == 'X' { c.to_ascii_uppercase() } else { c });
        n = n.floor_div(&Num::from(base))?;
    }
    if negative {
        result.push('-')
    }
    Ok(result.into_iter().rev().collect())
}

impl Engine<'_, '_> {
    pub(super) fn string(&self, id: Id) -> Result<&str> {
        if let Data::Str(s) = self.data(id) {
            Ok(s)
        } else {
            Err(invalid_msg(format!("expected str, got {}", type_name(self.data(id).kind()))))
        }
    }
    pub(super) fn display(&mut self, id: Id, repr: bool) -> Result<String> {
        self.format_value(id, repr, &mut vec![])
    }
    fn format_value(&mut self, id: Id, repr: bool, active: &mut Vec<Id>) -> Result<String> {
        let _depth = self.run.budget.enter()?;
        self.run.budget.step()?;
        self.resolve_entry(id)?;
        let scratch = match self.data(id) {
            Data::Str(s) => s.len() as u64 * if repr { 6 } else { 1 },
            Data::Bytes(b) => b.len() as u64 * 4,
            _ => 0,
        };
        if scratch > 0 {
            self.run.budget.reserve(scratch)?;
        }
        let out = match self.data(id) {
            Data::None => "None".to_owned(),
            Data::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
            Data::Int(n) | Data::Num(n) => n.to_string(),
            Data::Str(s) if !repr => s.clone(),
            Data::Str(s) => quote(s.chars().map(u32::from), false),
            Data::Bytes(b) if !repr => {
                let mut out = String::new();
                for chunk in b.utf8_chunks() {
                    out.push_str(chunk.valid());
                    out.extend(std::iter::repeat_n('\u{fffd}', chunk.invalid().len()));
                }
                out
            }
            Data::Bytes(b) => quote(b.iter().copied().map(u32::from), true),
            Data::Function(f) => format!("<function {}>", f.name),
            Data::Builtin(n) => format!("<built-in function {n}>"),
            Data::Method(v, n) => format!("<built-in method {n} of {}>", self.data(*v).kind()),
            Data::Elems(v, _) => format!("{}.elems()", self.format_value(*v, true, active)?),
            Data::Domain(d) => self.domain_text(d.clone(), repr)?,
            Data::Class(c) => format!("<class {}>", c.name),
            Data::Bound(b) => return self.format_value(b.raw, repr, active),
            Data::EmptyLayerMap => "layer_map({})".to_owned(),
            Data::Abstract => unreachable!("placeholder read"),
            Data::Free { .. } => return Err(EvalError::Internal("dangling object id")),
            Data::Type(name) => format!("<type {name}>"),
            Data::Constructor(t) => format!("<type {}>", self.type_text(t)),
            Data::Range(r) => {
                if r.step == Num::ONE {
                    format!("range({}, {})", r.start, r.stop)
                } else {
                    format!("range({}, {}, {})", r.start, r.stop, r.step)
                }
            }
            value => {
                let (open, close) = match value {
                    Data::Pair(_) | Data::Tuple(_) => ("(", ")"),
                    Data::List(_) => ("[", "]"),
                    Data::Dict(_) => ("{", "}"),
                    _ => ("set([", "])"),
                };
                if active.contains(&id) {
                    return Ok(format!("{open}...{close}"));
                }
                active.push(id);
                let n = value.length().ok_or_else(invalid)?;
                self.run.budget.reserve(n as u64 * 4)?;
                let mut text = String::from(open);
                for i in 0..n {
                    if i > 0 {
                        text.push_str(", ")
                    }
                    let (k, v) = match self.data(id) {
                        Data::Pair(xs) => (None, xs[i]),
                        Data::List(xs) | Data::Tuple(xs) | Data::Set(xs) => (None, xs[i]),
                        Data::Dict(pairs) => (Some(pairs[i].0), pairs[i].1),
                        _ => return Err(invalid()),
                    };
                    if let Some(k) = k {
                        text.push_str(&self.format_value(k, true, active)?);
                        text.push_str(": ");
                    }
                    text.push_str(&self.format_value(v, true, active)?);
                }
                if open == "(" && n == 1 {
                    text.push(',')
                }
                text.push_str(close);
                active.pop();
                return Ok(text);
            }
        };
        self.run.budget.reserve(out.len() as u64)?;
        Ok(out)
    }

    pub(super) fn interpolate(&mut self, fmt: Id, rhs: Id) -> Result<Id> {
        let args = if let Some(v) = self.data(rhs).tuple_slice() { v.to_vec() } else { vec![rhs] };
        let mut args = args.into_iter();
        let fmt = self.string(fmt)?.to_owned();
        let mut out = String::new();
        let mut chars = fmt.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            let conv = chars.next().ok_or_else(value_error)?;
            match conv {
                '%' => out.push('%'),
                's' | 'r' => {
                    out.push_str(&self.display(args.next().ok_or_else(value_error)?, conv == 'r')?)
                }
                'd' | 'x' | 'X' | 'o' => {
                    let n = self.integer(args.next().ok_or_else(value_error)?)?;
                    self.run.budget.reserve(n.bit_size() + 2)?;
                    out.push_str(&radix(n, conv)?);
                }
                'e' | 'E' | 'f' | 'F' | 'g' | 'G' => {
                    return Err(EvalError::Diagnostic(Box::new(
                        laylark_diag::Diagnostic::error(
                            codes::E2_8,
                            "unsupported floating-point conversion",
                        )
                        .with_suggestion("Use %s or fixed_num_str"),
                    )));
                }
                _ => return Err(value_error()),
            }
        }
        if args.next().is_some() {
            return Err(value_error());
        }
        self.alloc(Data::Str(out))
    }

    fn fields(&mut self, s: &str, args: &[Id], kw: &[Kw<'_>]) -> Result<String> {
        let mut chars = s.chars().peekable();
        let mut out = String::new();
        let mut index = 0;
        let mut manual = false;
        while let Some(c) = chars.next() {
            if !matches!(c, '{' | '}') {
                out.push(c);
                continue;
            }
            if chars.next_if_eq(&c).is_some() {
                out.push(c);
                continue;
            }
            if c == '}' {
                return Err(value_error());
            }
            let mut key = String::new();
            loop {
                match chars.next() {
                    Some('}') => break,
                    None | Some('!' | ':' | '{') => return Err(value_error()),
                    Some(c) => key.push(c),
                }
            }
            let id = if key.is_empty() {
                if manual {
                    return Err(value_error());
                }
                index += 1;
                args.get(index - 1).copied()
            } else if key.bytes().all(|x| x.is_ascii_digit()) {
                if index != 0 {
                    return Err(value_error());
                }
                manual = true;
                key.parse::<usize>().ok().and_then(|i| args.get(i).copied())
            } else {
                kw.iter().find_map(|(k, v)| (k.as_ref() == key).then_some(*v))
            };
            out.push_str(&self.display(id.ok_or_else(value_error)?, false)?);
        }
        Ok(out)
    }

    pub(super) fn string_method(
        &mut self,
        base: Id,
        name: &str,
        args: &[Id],
        kw: &[Kw<'_>],
    ) -> Result<Id> {
        if name == "elems" {
            if !args.is_empty() {
                return Err(signature());
            }
            let kind = if matches!(self.data(base), Data::Bytes(_)) {
                "bytes.elems"
            } else {
                "string.elems"
            };
            return self.alloc(Data::Elems(base, kind));
        }
        // A split can produce one field per byte. Reserve its temporary
        // slice table before collecting fields, not after it has grown.
        let size = self.string(base)?.len() as u64;
        let scratch =
            if matches!(name, "split" | "rsplit" | "splitlines") { 32 * (size + 1) } else { size };
        self.run.budget.reserve(scratch)?;
        let s = self.string(base)?.to_owned();
        let data = match (name, args) {
            ("format", _) => Data::Str(self.fields(&s, args, kw)?),
            ("lower", []) => Data::Str(s.to_lowercase()),
            ("upper", []) => Data::Str(s.to_uppercase()),
            ("capitalize" | "title", []) => Data::Str(title(&s, name == "capitalize")),
            ("isalpha", []) => Data::Bool(!s.is_empty() && s.chars().all(char::is_alphabetic)),
            ("isalnum", []) => Data::Bool(!s.is_empty() && s.chars().all(char::is_alphanumeric)),
            ("isdigit", []) => Data::Bool(!s.is_empty() && s.chars().all(is_digit)),
            ("isspace", []) => Data::Bool(!s.is_empty() && s.chars().all(space)),
            ("istitle", []) => Data::Bool(s.chars().any(cased) && title(&s, false) == s),
            ("islower" | "isupper", []) => {
                let mut cs = s.chars().filter(|&c| cased(c)).peekable();
                Data::Bool(
                    cs.peek().is_some()
                        && cs.all(|c| {
                            if name == "islower" { c.is_lowercase() } else { c.is_uppercase() }
                        }),
                )
            }
            ("strip" | "lstrip" | "rstrip", [] | [_]) => {
                let set = args
                    .first()
                    .filter(|&&x| !matches!(self.data(x), Data::None))
                    .map(|&x| self.string(x))
                    .transpose()?;
                let strip = |c: char| set.map_or_else(|| space(c), |t| t.contains(c));
                Data::Str(
                    match name {
                        "strip" => s.trim_matches(strip),
                        "lstrip" => s.trim_start_matches(strip),
                        _ => s.trim_end_matches(strip),
                    }
                    .into(),
                )
            }
            ("removeprefix" | "removesuffix", [x]) => {
                let part = self.string(*x)?;
                Data::Str(
                    if name == "removeprefix" {
                        s.strip_prefix(part)
                    } else {
                        s.strip_suffix(part)
                    }
                    .unwrap_or(&s)
                    .into(),
                )
            }
            ("join", [x]) => {
                let items = self.items(*x)?;
                let mut out = String::new();
                for (i, x) in items.into_iter().enumerate() {
                    let len = self.string(x)?.len();
                    self.run.budget.reserve(len as u64 + if i > 0 { s.len() as u64 } else { 0 })?;
                    if i > 0 {
                        out.push_str(&s)
                    }
                    out.push_str(self.string(x)?);
                }
                Data::Str(out)
            }
            ("replace", [a, b] | [a, b, _]) => {
                let count = self.split_count(args.get(2))?;
                let hits = s.matches(self.string(*a)?).take(count).count();
                self.run.budget.reserve(hits as u64 * self.string(*b)?.len() as u64)?;
                Data::Str(s.replacen(self.string(*a)?, self.string(*b)?, count))
            }
            ("split" | "rsplit", [] | [_] | [_, _]) => {
                let count = self.split_count(args.get(1))?;
                let sep = args
                    .first()
                    .filter(|&&x| !matches!(self.data(x), Data::None))
                    .map(|&x| self.string(x))
                    .transpose()?;
                let parts = if let Some(sep) = sep {
                    if sep.is_empty() {
                        return Err(value_error());
                    }
                    if name == "split" {
                        s.splitn(count.saturating_add(1), sep).collect()
                    } else {
                        let mut v: Vec<_> = s.rsplitn(count.saturating_add(1), sep).collect();
                        v.reverse();
                        v
                    }
                } else {
                    whitespace_split(&s, name == "rsplit", count)
                };
                self.strings(parts, false)?
            }
            ("splitlines", [] | [_]) => {
                let keep = args.first().is_some_and(|&x| matches!(self.data(x), Data::Bool(true)));
                let mut start = 0;
                let mut it = s.char_indices().peekable();
                let mut parts = Vec::new();
                while let Some((i, c)) = it.next() {
                    if "\n\r\u{b}\u{c}\u{1c}\u{1d}\u{1e}\u{85}\u{2028}\u{2029}".contains(c) {
                        let mut end = i + c.len_utf8();
                        if c == '\r' && it.next_if(|&(_, ch)| ch == '\n').is_some() {
                            end += 1;
                        }
                        parts.push(&s[start..if keep { end } else { i }]);
                        start = end;
                    }
                }
                if start < s.len() {
                    parts.push(&s[start..])
                }
                self.strings(parts, false)?
            }
            ("partition" | "rpartition", [x]) => {
                let sep = self.string(*x)?.to_owned();
                if sep.is_empty() {
                    return Err(value_error());
                }
                let split =
                    if name == "partition" { s.split_once(&sep) } else { s.rsplit_once(&sep) };
                let parts = match split {
                    Some((a, b)) => vec![a, sep.as_str(), b],
                    None if name == "partition" => vec![s.as_str(), "", ""],
                    _ => vec!["", "", s.as_str()],
                };
                self.strings(parts, true)?
            }
            (
                "count" | "index" | "rindex" | "find" | "rfind" | "startswith" | "endswith",
                [x, ..],
            ) if args.len() <= 3 => {
                let n = s.chars().count();
                let (a, b) = self.limits(&args[1..], n)?;
                let empty = a > b
                    || args.get(1).is_some_and(|&id| {
                        self.count(id).is_ok_and(|x| x > 0 && x.unsigned_abs() > n as u64)
                    });
                let sub: String = s.chars().skip(a).take(b.saturating_sub(a)).collect();
                if matches!(name, "startswith" | "endswith") {
                    let parts = self.data(*x).tuple_slice().unwrap_or(std::slice::from_ref(x));
                    let mut found = false;
                    for &p in parts {
                        let part = self.string(p)?;
                        found |= if name == "startswith" {
                            sub.starts_with(part)
                        } else {
                            sub.ends_with(part)
                        };
                    }
                    Data::Bool(!empty && found)
                } else {
                    let needle = self.string(*x)?;
                    if name == "count" {
                        return self.index_value(if empty {
                            0
                        } else {
                            sub.matches(needle).count()
                        });
                    }
                    let at = if empty {
                        None
                    } else if name.starts_with('r') {
                        sub.rfind(needle)
                    } else {
                        sub.find(needle)
                    };
                    if let Some(i) = at {
                        return self.index_value(a + sub[..i].chars().count());
                    }
                    if name.ends_with("index") {
                        return Err(value_error());
                    }
                    Data::Int(Num::from(-1))
                }
            }
            _ => return Err(signature()),
        };
        self.alloc(data)
    }

    fn split_count(&self, id: Option<&Id>) -> Result<usize> {
        let n = id.map(|&x| self.count(x)).transpose()?.unwrap_or(-1);
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }

    fn strings(&mut self, parts: Vec<&str>, tuple: bool) -> Result<Data> {
        self.run.budget.reserve(parts.len() as u64 * 16)?;
        let ids =
            parts.into_iter().map(|s| self.alloc(Data::Str(s.into()))).collect::<Result<_>>()?;
        Ok(if tuple { Data::tuple_from_vec(ids) } else { Data::List(ids) })
    }
}

fn space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

// Unicode Numeric_Type=Decimal or Digit. Numeric alone includes fractions.
// Ranges from Python unicodedata 14, plus Kawi and Nag Mundari (15.0).
fn is_digit(c: char) -> bool {
    matches!(
        u32::from(c),
        0x30..=0x39
            | 0xb2..=0xb3
            | 0xb9
            | 0x660..=0x669
            | 0x6f0..=0x6f9
            | 0x7c0..=0x7c9
            | 0x966..=0x96f
            | 0x9e6..=0x9ef
            | 0xa66..=0xa6f
            | 0xae6..=0xaef
            | 0xb66..=0xb6f
            | 0xbe6..=0xbef
            | 0xc66..=0xc6f
            | 0xce6..=0xcef
            | 0xd66..=0xd6f
            | 0xde6..=0xdef
            | 0xe50..=0xe59
            | 0xed0..=0xed9
            | 0xf20..=0xf29
            | 0x1040..=0x1049
            | 0x1090..=0x1099
            | 0x1369..=0x1371
            | 0x17e0..=0x17e9
            | 0x1810..=0x1819
            | 0x1946..=0x194f
            | 0x19d0..=0x19da
            | 0x1a80..=0x1a89
            | 0x1a90..=0x1a99
            | 0x1b50..=0x1b59
            | 0x1bb0..=0x1bb9
            | 0x1c40..=0x1c49
            | 0x1c50..=0x1c59
            | 0x2070
            | 0x2074..=0x2079
            | 0x2080..=0x2089
            | 0x2460..=0x2468
            | 0x2474..=0x247c
            | 0x2488..=0x2490
            | 0x24ea
            | 0x24f5..=0x24fd
            | 0x24ff
            | 0x2776..=0x277e
            | 0x2780..=0x2788
            | 0x278a..=0x2792
            | 0xa620..=0xa629
            | 0xa8d0..=0xa8d9
            | 0xa900..=0xa909
            | 0xa9d0..=0xa9d9
            | 0xa9f0..=0xa9f9
            | 0xaa50..=0xaa59
            | 0xabf0..=0xabf9
            | 0xff10..=0xff19
            | 0x104a0..=0x104a9
            | 0x10a40..=0x10a43
            | 0x10d30..=0x10d39
            | 0x10e60..=0x10e68
            | 0x11052..=0x1105a
            | 0x11066..=0x1106f
            | 0x110f0..=0x110f9
            | 0x11136..=0x1113f
            | 0x111d0..=0x111d9
            | 0x112f0..=0x112f9
            | 0x11450..=0x11459
            | 0x114d0..=0x114d9
            | 0x11650..=0x11659
            | 0x116c0..=0x116c9
            | 0x11730..=0x11739
            | 0x118e0..=0x118e9
            | 0x11950..=0x11959
            | 0x11c50..=0x11c59
            | 0x11d50..=0x11d59
            | 0x11da0..=0x11da9
            | 0x11f50..=0x11f59
            | 0x16a60..=0x16a69
            | 0x16ac0..=0x16ac9
            | 0x16b50..=0x16b59
            | 0x1d7ce..=0x1d7ff
            | 0x1e140..=0x1e149
            | 0x1e2f0..=0x1e2f9
            | 0x1e4f0..=0x1e4f9
            | 0x1e950..=0x1e959
            | 0x1f100..=0x1f10a
            | 0x1fbf0..=0x1fbf9
    )
}

fn whitespace_split(mut s: &str, back: bool, count: usize) -> Vec<&str> {
    let mut out = Vec::new();
    loop {
        s = if back { s.trim_end_matches(space) } else { s.trim_start_matches(space) };
        if s.is_empty() {
            break;
        }
        let next = if back { s.rfind(space) } else { s.find(space) };
        if out.len() == count || next.is_none() {
            out.push(s);
            break;
        }
        let i = next.unwrap_or(0);
        if back {
            out.push(s[i..].trim_start_matches(space));
            s = &s[..i];
        } else {
            out.push(&s[..i]);
            s = &s[i..];
        }
    }
    if back {
        out.reverse()
    }
    out
}

fn cased(c: char) -> bool {
    c.is_lowercase() || c.is_uppercase() || matches!(c, 'ǅ' | 'ǈ' | 'ǋ' | 'ǲ')
}
fn title(s: &str, once: bool) -> String {
    let mut first = true;
    let mut out = String::new();
    for c in s.chars() {
        if first {
            match c {
                'Ǆ' | 'ǅ' | 'ǆ' => out.push('ǅ'),
                'Ǉ' | 'ǈ' | 'ǉ' => out.push('ǈ'),
                'Ǌ' | 'ǋ' | 'ǌ' => out.push('ǋ'),
                'Ǳ' | 'ǲ' | 'ǳ' => out.push('ǲ'),
                _ => {
                    let mut cs = c.to_uppercase();
                    if let Some(head) = cs.next() {
                        out.push(head)
                    }
                    out.extend(cs.flat_map(char::to_lowercase));
                }
            }
        } else {
            out.extend(c.to_lowercase())
        }
        first = !once && !cased(c);
    }
    out
}
