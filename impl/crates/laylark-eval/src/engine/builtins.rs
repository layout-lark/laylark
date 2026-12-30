use super::*;
use crate::Event;
use laylark_diag::{Context, Diagnostic, OtherCode};

fn named_arg(named: &[Kw<'_>], key: &str) -> Option<Id> {
    named.iter().find_map(|(k, id)| (k == key).then_some(*id))
}

// Bind x and an optional second parameter without filling an omitted grid.
fn numeric_args(args: &[Id], named: &[Kw<'_>], second: &str) -> Result<(Id, Option<Id>)> {
    let mut slots = [None, None];
    if args.len() > 2 || (second.is_empty() && args.len() > 1) {
        return Err(signature());
    }
    for (s, &v) in slots.iter_mut().zip(args) {
        *s = Some(v);
    }
    for (key, v) in named {
        let i = if key == "x" {
            0
        } else if key == second && !second.is_empty() {
            1
        } else {
            return Err(signature());
        };
        if slots[i].replace(*v).is_some() {
            return Err(signature());
        }
    }
    Ok((slots[0].ok_or_else(signature)?, slots[1]))
}

fn parse_num(s: &str, bits: u64) -> Result<Num> {
    let s = s.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b');
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let n = if let Some((a, b)) = body.split_once('/') {
        if !digits(a) || !digits(b) {
            return Err(value_error());
        }
        let den = Num::parse_int(b, 10)?;
        if den.is_zero() {
            return Err(value_error());
        }
        Num::parse_int(a, 10)?.div(&den)?
    } else if digits(body) {
        Num::parse_int(body, 10)?
    } else {
        if !body
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
        {
            return Err(value_error());
        }
        Num::from_literal(body, bits)
            .map_err(|e| if e == NumError::BadLiteral { value_error() } else { e.into() })?
    };
    Ok(if s.starts_with('-') { n.neg() } else { n })
}

impl Engine<'_, '_> {
    pub(super) fn builtin_mode(
        &mut self,
        name: &str,
        args: &[Id],
        kw: &[Kw<'_>],
        span: Span,
        discard: bool,
    ) -> Result<Id> {
        if self.in_data_root
            && !matches!(
                name,
                "num"
                    | "int"
                    | "bool"
                    | "str"
                    | "repr"
                    | "bytes"
                    | "abs"
                    | "floor"
                    | "ceil"
                    | "round"
                    | "trunc"
                    | "sqrt_floor"
                    | "sqrt_ceil"
                    | "fixed_num_str"
                    | "name_num"
                    | "min"
                    | "max"
                    | "sorted"
                    | "sum"
                    | "len"
                    | "any"
                    | "all"
                    | "range"
                    | "enumerate"
                    | "zip"
                    | "reversed"
                    | "hash"
                    | "isinstance"
                    | "tuple"
                    | "list"
                    | "dict"
                    | "set"
            )
        {
            return Err(error(
                codes::E4_10,
                format!(
                    "data root '{}' forbids builtin '{}': only pure data definitions and exact numeric expressions are allowed",
                    self.program.source.root.0, name
                ),
            ));
        }
        if self.run.job.enabled || name == "netlist" {
            if let Some(op) = name.strip_prefix("sel.") {
                return self.select(op, args, kw);
            }
            match name {
                "waiver" | "assert_keepout" | "assert_width" | "assert_space"
                | "assert_enclosure" | "assert_area" | "assert_symmetric"
                | "assert_inside_ring" | "assert_isolated" | "assert_connected"
                | "assert_param_match" | "assert_count" => {
                    return self.annotate(name, args, kw, span);
                }
                "connectivity" | "derive_layer" | "connect" | "layer_and" | "layer_or"
                | "layer_not" | "layer_grow" | "layer_shrink" | "chip_bounds" => {
                    return self.rule(name, args, kw);
                }
                "place" | "set_bbox" | "gds_file" | "pin" | "device" | "anchor" | "obstruction"
                | "texts" | "netlist" | "tech" | "arg_hash" => {
                    return self.layout_call_mode(name, args, kw, span, discard);
                }
                "layer" | "layer_map" | "name_layer" | "box" | "polygon" | "path" | "text"
                | "region" | "grid_sites" | "encloses" | "boundary_rec" | "path_rec"
                | "text_rec" | "node_rec" | "box_rec" => {
                    return self.geometry_call(name, args, kw, span);
                }
                "len"
                    if kw.is_empty()
                        && args.len() == 1
                        && matches!(self.data(args[0]), Data::Domain(_)) =>
                {
                    let n = self.domain_len(args[0])?;
                    return self.index_value(n);
                }
                _ => {}
            }
        }
        match name {
            "place" | "set_bbox" | "gds_file" => {
                let required = match name {
                    "place" => "obj",
                    "set_bbox" => "box",
                    _ => "path",
                };
                if args.len() + usize::from(named_arg(kw, required).is_some()) != 1
                    || kw.iter().any(|(k, _)| {
                        k != required
                            && name != "place"
                            && !(name == "gds_file"
                                && matches!(
                                    k.as_ref(),
                                    "config"
                                        | "root"
                                        | "rename"
                                        | "prefix"
                                        | "layers"
                                        | "dbu"
                                        | "md5"
                                ))
                    })
                {
                    return Err(signature());
                }
                return Err(if name == "gds_file" {
                    error(codes::E3_7, "gds_file during module loading")
                } else {
                    error(codes::E3_6, "placement during module loading")
                });
            }
            "floor" | "ceil" | "round" | "trunc" | "sqrt_floor" | "sqrt_ceil" | "num"
            | "fixed_num_str" | "name_num" => return self.numeric_builtin(name, args, kw),
            "min" | "max" | "sorted" => {
                if args.is_empty()
                    || (name == "sorted" && args.len() != 1)
                    || kw.iter().any(|(k, _)| k != "key" && !(name == "sorted" && k == "reverse"))
                {
                    return Err(signature());
                }
                let key = named_arg(kw, "key").filter(|&x| !matches!(self.data(x), Data::None));
                let reverse =
                    named_arg(kw, "reverse").map(|x| self.truth(x)).transpose()?.unwrap_or(false);
                if args.len() == 1 {
                    return self
                        .iterating(args[0], |vm, items| vm.order(name, items, key, reverse, span));
                }
                return self.order(name, args.to_vec(), key, false, span);
            }
            "layer_map"
                if kw.is_empty()
                    && matches!(args, [v] if matches!(self.data(*v), Data::Dict(xs) if xs.is_empty())) =>
            {
                return self.alloc(Data::EmptyLayerMap);
            }
            "dict" => {
                if args.len() > 1 {
                    return Err(signature());
                }
                let d = self.alloc(Data::Dict(vec![]))?;
                self.update_dict(d, args.first().copied(), kw)?;
                return Ok(d);
            }
            "list" | "set" | "tuple" | "str" | "repr" | "abs" | "int" | "bool" | "type"
            | "hash" | "any" | "all" | "len" | "bytes" | "range" | "enumerate" | "zip"
            | "reversed" | "print" | "fail" | "tech" | "arg_hash" | "isinstance" | "sum" => {
                if !kw.is_empty() {
                    return Err(signature());
                }
            }
            _ => return Err(EvalError::NotImplemented("domain builtin")),
        }
        let value = match (name, args) {
            ("print" | "fail", _) => {
                let mut message = String::new();
                for (i, &x) in args.iter().enumerate() {
                    if i > 0 {
                        message.push(' ')
                    }
                    message.push_str(&self.display(x, false)?);
                }
                if name == "fail" {
                    return Err(error(codes::E2_9, format!("fail: {message}")));
                }
                self.run.budget.reserve(32 + message.len() as u64)?;
                self.run.emit(Event::Print(message));
                Data::None
            }
            ("str" | "repr", [x]) => Data::Str(self.display(*x, name == "repr")?),
            ("type", [x]) => Data::Str(self.data(*x).kind().into()),
            ("bool", []) => Data::Bool(false),
            ("bool", [x]) => Data::Bool(self.truth(*x)?),
            ("len", [x]) => match self.data(*x) {
                Data::Range(r) => Data::Int(r.len.clone()),
                v => Data::Int(Num::from(v.length().ok_or_else(|| {
                    invalid_msg(format!(
                        "len(): value of type {} has no length",
                        type_name(v.kind())
                    ))
                })? as u64)),
            },
            ("abs", [x]) => match self.data(*x) {
                Data::Int(n) => Data::Int(n.abs()),
                Data::Num(n) => Data::Num(n.abs()),
                _ => {
                    return Err(invalid_msg(format!(
                        "abs(): expected int or num, got {}",
                        type_name(self.data(*x).kind())
                    )));
                }
            },
            ("int", [x]) => match self.data(*x) {
                Data::Int(_) => return Ok(*x),
                Data::Bool(b) => Data::Int(Num::from(i32::from(*b))),
                Data::Str(s) => Data::Int(Num::parse_int(s, 10)?),
                Data::Num(n) if n.is_integer() => {
                    let n = n.clone();
                    self.run.budget.reserve(256)?;
                    let index = self.run.warnings.len();
                    self.run.warnings.push(
                        Diagnostic::warning(
                            OtherCode::INT_FROM_NUM,
                            "explicit conversion from num to int",
                        )
                        .with_suggestion("Use floor, ceil or round for explicit rounding")
                        .with_extra("value", &n)
                        .at(self.location(span))
                        .with_context(if self.run.job.grid.is_some() {
                            self.run.job.context()
                        } else {
                            Context::ModuleLoad(self.run.stack.clone())
                        }),
                    );
                    self.run.emit(Event::Warning(index));
                    Data::Int(n)
                }
                Data::Num(_) => return Err(NumError::NotIntegerArgument.into()),
                _ => {
                    return Err(invalid_msg(format!(
                        "int(): cannot convert {} to int",
                        type_name(self.data(*x).kind())
                    )));
                }
            },
            ("int", [x, b]) => Data::Int(Num::parse_int(self.string(*x)?, self.count(*b)?)?),
            ("hash", [x]) => {
                let bits = match self.data(*x) {
                    Data::Str(s) => s
                        .encode_utf16()
                        .fold(0u32, |h, x| h.wrapping_mul(31).wrapping_add(u32::from(x))),
                    Data::Bytes(b) => b
                        .iter()
                        .fold(2166136261u32, |h, &x| (h ^ u32::from(x)).wrapping_mul(16777619)),
                    _ => {
                        return Err(invalid_msg(format!(
                            "hash(): expected str or bytes, got {}",
                            type_name(self.data(*x).kind())
                        )));
                    }
                };
                Data::Int(Num::from(i32::from_le_bytes(bits.to_le_bytes())))
            }
            ("any" | "all", [x]) => {
                let want = name == "any";
                let mut result = !want;
                for item in self.items(*x)? {
                    if self.truth(item)? == want {
                        result = want;
                        break;
                    }
                }
                Data::Bool(result)
            }
            ("list" | "tuple" | "set", [] | [_]) => {
                return self.construct(&Ty::Simple(name.into()), args.first().copied());
            }
            ("bytes", [x]) => match self.data(*x) {
                Data::Str(s) => Data::Bytes(s.as_bytes().to_vec()),
                Data::Bytes(_) => return Ok(*x),
                _ => Data::Bytes(
                    self.items(*x)?
                        .into_iter()
                        .map(|id| u8::try_from(self.count(id)?).map_err(|_| value_error()))
                        .collect::<Result<_>>()?,
                ),
            },
            ("range", [a]) => return self.range(Num::ZERO, self.integer(*a)?, Num::ONE),
            ("range", [a, b] | [a, b, _]) => {
                return self.range(
                    self.integer(*a)?,
                    self.integer(*b)?,
                    args.get(2).map(|&x| self.integer(x)).transpose()?.unwrap_or(Num::ONE),
                );
            }
            ("reversed", [x]) => {
                let mut items = self.items(*x)?;
                items.reverse();
                Data::List(items)
            }
            ("enumerate", [x] | [x, _]) => {
                let mut n =
                    args.get(1).map(|&id| self.integer(id)).transpose()?.unwrap_or(Num::ZERO);
                let mut out = Vec::new();
                for v in self.items(*x)? {
                    let i = self.alloc(Data::Int(n.clone()))?;
                    out.push(self.alloc(Data::pair(i, v))?);
                    n = n.add(&Num::ONE);
                }
                Data::List(out)
            }
            ("zip", _) => {
                let columns = args.iter().map(|&x| self.items(x)).collect::<Result<Vec<_>>>()?;
                let mut out = Vec::new();
                for i in 0..columns.iter().map(Vec::len).min().unwrap_or(0) {
                    out.push(
                        self.alloc(Data::tuple_from_vec(columns.iter().map(|v| v[i]).collect()))?,
                    );
                }
                Data::List(out)
            }
            ("isinstance", [v, t]) => {
                let kind = self.data(*v).kind();
                Data::Bool(match self.data(*t) {
                    Data::Builtin(n) if n.as_ref() == "str" => kind == "string",
                    Data::Builtin(n)
                        if matches!(
                            n.as_ref(),
                            "int"
                                | "num"
                                | "bool"
                                | "bytes"
                                | "range"
                                | "list"
                                | "tuple"
                                | "dict"
                                | "set"
                        ) =>
                    {
                        n.as_ref() == kind
                    }
                    Data::Class(_) => matches!(self.data(*v), Data::Class(c) if c.mro.contains(t)),
                    _ => {
                        return Err(invalid_msg(format!(
                            "isinstance(): expected type or class, got {}",
                            type_name(self.data(*t).kind())
                        )));
                    }
                })
            }
            ("sum", [x] | [x, _]) => {
                let mut acc = if let Some(&start) = args.get(1) {
                    start
                } else {
                    self.alloc(Data::Int(Num::ZERO))?
                };
                for item in self.items(*x)? {
                    acc = self.binary("+", acc, item)?
                }
                return Ok(acc);
            }
            ("tech", []) => {
                return Err(error(codes::E3_11, "cannot access tech() during module loading"));
            }
            ("arg_hash", []) => {
                return Err(error(codes::E11_8, "arg_hash outside a cell template"));
            }
            _ => return Err(signature()),
        };
        self.alloc(value)
    }

    fn numeric_builtin(&mut self, name: &str, args: &[Id], kw: &[Kw<'_>]) -> Result<Id> {
        let second = match name {
            "num" | "name_num" => "",
            "fixed_num_str" => "digits",
            _ => "grid",
        };
        let (x, g) = numeric_args(args, kw, second)?;
        if name == "fixed_num_str" && g.is_none() {
            return Err(signature());
        }
        if name == "num"
            && let Data::Str(s) = self.data(x)
        {
            return self.alloc(Data::Num(parse_num(s, self.run.budget.limits.number_bits)?));
        }
        let n = self.number(x)?;
        let grid = g.map(|x| self.number(x)).transpose()?.unwrap_or(Num::ONE);
        let result = match name {
            "num" => return self.alloc(Data::Num(n)),
            "name_num" => {
                return self.alloc(Data::Str(
                    n.to_string().replace('-', "m").replace('.', "p").replace('/', "_"),
                ));
            }
            "fixed_num_str" => {
                let digits = self.count(g.ok_or_else(signature)?)?;
                let digits = u32::try_from(digits).map_err(|_| NumError::TooManyDecimalDigits)?;
                return self.alloc(Data::Str(n.fixed_decimal_string(digits)?));
            }
            "floor" => n.floor_to(&grid)?,
            "ceil" => n.ceil_to(&grid)?,
            "round" => n.round_to(&grid)?,
            "trunc" => n.trunc_to(&grid)?,
            "sqrt_floor" => n.sqrt_floor_to(&grid)?,
            _ => n.sqrt_ceil_to(&grid)?,
        };
        self.alloc(if g.is_none() { Data::Int(result) } else { Data::Num(result) })
    }

    fn order(
        &mut self,
        name: &str,
        items: Vec<Id>,
        key: Option<Id>,
        reverse: bool,
        span: Span,
    ) -> Result<Id> {
        self.run.budget.reserve(items.len() as u64 * 48)?;
        self.with_roots(|vm| {
            if let Some(k) = key {
                vm.root_temp(k);
            }
            vm.run.gc_roots_temp.extend_from_slice(&items);
            vm.with_pin_fence(|vm| {
                let mut pairs = Vec::new();
                for item in items {
                    let k = if let Some(key) = key { vm.callback(key, item, span)? } else { item };
                    vm.root_temp(k);
                    pairs.push((k, item));
                }
                if name != "sorted" {
                    let mut best = *pairs.first().ok_or_else(value_error)?;
                    for p in pairs.into_iter().skip(1) {
                        if vm.compare(if name == "min" { "<" } else { ">" }, p.0, best.0)? {
                            best = p
                        }
                    }
                    return Ok(best.1);
                }
                // Stable bottom-up merge. A comparison can return a language error.
                let mut width = 1;
                let mut buf = Vec::with_capacity(pairs.len());
                while width < pairs.len() {
                    buf.clear();
                    for chunk in pairs.chunks(2 * width) {
                        let (mut left, mut right) = chunk.split_at(width.min(chunk.len()));
                        while !left.is_empty() && !right.is_empty() {
                            vm.run.budget.step()?;
                            let src = if vm.compare(
                                if reverse { ">" } else { "<" },
                                right[0].0,
                                left[0].0,
                            )? {
                                &mut right
                            } else {
                                &mut left
                            };
                            buf.push(src[0]);
                            *src = &src[1..];
                        }
                        buf.extend_from_slice(left);
                        buf.extend_from_slice(right);
                    }
                    std::mem::swap(&mut buf, &mut pairs);
                    width *= 2;
                }
                vm.alloc(Data::List(pairs.into_iter().map(|(_, item)| item).collect()))
            })
        })
    }
}
