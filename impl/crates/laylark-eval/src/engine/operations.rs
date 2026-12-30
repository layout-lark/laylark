use super::*;
use Data::*;
use laylark_num::Num;

fn opaque(v: &Data) -> bool {
    matches!(v,Domain(d) if matches!(d.kind(),"selection"|"selection_namespace"|"connectivity"|"tech"|"netlist_view"|"placement"|"structure"))
        || matches!(
            v,
            Function(_)
                | Builtin(_)
                | Method(..)
                | Type(_)
                | Constructor(_)
                | Class(_)
                | Bound(_)
                | Free { .. }
        )
}
fn incomparable() -> EvalError {
    error(codes::E2_5, "value is not comparable or hashable")
}

pub(super) fn offset(index: &Data, len: usize) -> Result<usize> {
    let Int(n) = index else {
        return Err(invalid_msg(format!("index must be int, got {}", type_name(index.kind()))));
    };
    let signed = n.to_i64().ok_or_else(bounds)?;
    let i = if signed < 0 { i64::try_from(len).map_err(|_| bounds())? + signed } else { signed };
    usize::try_from(i).ok().filter(|&i| i < len).ok_or_else(bounds)
}

impl Engine<'_, '_> {
    pub(super) fn binary(&mut self, op: &str, a: Id, b: Id) -> Result<Id> {
        if matches!(op, "|" | "&" | "-")
            && [a, b].iter().any(|&v| self.data(v).kind() == "selection")
        {
            return self.select(op, &[a, b], &[]);
        }
        if matches!(op, "|" | "&" | "-")
            && [a, b].iter().any(|&id| self.data(id).kind() == "derived_layer")
            && [a, b].iter().all(|&id| matches!(self.data(id).kind(), "layer" | "derived_layer"))
        {
            return self.rule(
                match op {
                    "|" => "layer_or",
                    "&" => "layer_and",
                    _ => "layer_not",
                },
                &[a, b],
                &[],
            );
        }
        if matches!(self.data(a), Domain(_)) && matches!(op, "|" | "&" | "-")
            || op == "|" && matches!(self.data(b),Domain(d) if d.kind()=="layer_map")
        {
            return self.domain_binary(op, a, b);
        }
        let (x, y) = (self.data(a), self.data(b));
        let (Some(left), Some(right)) = (x.number(), y.number()) else {
            if op == "+" {
                return self.concat(a, b);
            }
            let sequence = |v: &Data| matches!(v, Str(_) | Bytes(_) | Pair(_) | Tuple(_) | List(_));
            if op == "*"
                && ((sequence(x) && matches!(y, Int(_))) || (sequence(y) && matches!(x, Int(_))))
            {
                return if sequence(x) { self.repeat(a, b) } else { self.repeat(b, a) };
            }
            if op == "%" && matches!(x, Str(_)) {
                return self.interpolate(a, b);
            }
            if op == "|" && matches!((x, y), (EmptyLayerMap, EmptyLayerMap)) {
                return Ok(a);
            }
            if op == "|" && matches!((x, y), (Dict(_), Dict(_))) {
                let out = self.construct(&Ty::Simple("dict".into()), Some(a))?;
                self.update_dict(out, Some(b), &[])?;
                return Ok(self.merge_tag(a, b, out));
            }
            if matches!((x, y), (Set(_), Set(_))) && matches!(op, "|" | "&" | "-" | "^") {
                return self.set_binary(a, b, op, false);
            }
            return Err(invalid_msg(format!(
                "invalid operand types for `{op}`: {} and {}",
                type_name(x.kind()),
                type_name(y.kind())
            )));
        };
        let ints = matches!((x, y), (Int(_), Int(_)));
        let numeric = |n| if ints { Int(n) } else { Num(n) };
        let bits = self.run.budget.limits.number_bits;
        let data = match op {
            "+" => numeric(left.add(right)),
            "-" => numeric(left.sub(right)),
            "*" => numeric(left.mul(right)),
            "/" => Num(left.div(right)?),
            "//" => Int(left.floor_div(right)?),
            "%" => numeric(left.rem(right)?),
            "**" if matches!(y, Int(_)) => {
                let n = left.pow(right, bits)?;
                if ints && !right.is_negative() { Int(n) } else { Num(n) }
            }
            "&" if ints => Int(left.bit_and(right)?),
            "|" if ints => Int(left.bit_or(right)?),
            "^" if ints => Int(left.bit_xor(right)?),
            "<<" if ints => Int(left.shl(right, bits)?),
            ">>" if ints => Int(left.shr(right)?),
            _ => {
                return Err(invalid_msg(format!(
                    "invalid operand types for `{op}`: {} and {}",
                    type_name(x.kind()),
                    type_name(y.kind())
                )));
            }
        };
        self.alloc(data)
    }

    fn concat(&mut self, a: Id, b: Id) -> Result<Id> {
        let bytes = match (self.data(a), self.data(b)) {
            (List(x), List(y)) => (x.len() as u64 + y.len() as u64) * 8,
            (x, y) if x.is_tuple() && y.is_tuple() => {
                let x = x.tuple_slice().expect("tuple");
                let y = y.tuple_slice().expect("tuple");
                (x.len() as u64 + y.len() as u64) * 8
            }
            (Str(x), Str(y)) => x.len() as u64 + y.len() as u64,
            (Bytes(x), Bytes(y)) => x.len() as u64 + y.len() as u64,
            _ => {
                return Err(invalid_msg(format!(
                    "invalid operand types for `+`: {} and {}",
                    type_name(self.data(a).kind()),
                    type_name(self.data(b).kind())
                )));
            }
        };
        self.run.budget.reserve(bytes)?;
        let built = (|| -> Result<Data> {
            match (self.data(a), self.data(b)) {
                (List(x), List(y)) => Ok(List(sequences::join(x, 1, y)?)),
                (x, y) if x.is_tuple() && y.is_tuple() => {
                    let x = x.tuple_slice().expect("tuple");
                    let y = y.tuple_slice().expect("tuple");
                    Ok(Data::tuple_from_vec(sequences::join(x, 1, y)?))
                }
                (Str(x), Str(y)) => Ok(Str(sequences::join_text(x, 1, y)?)),
                (Bytes(x), Bytes(y)) => Ok(Bytes(sequences::join(x, 1, y)?)),
                _ => Err(invalid()),
            }
        })();
        self.run.budget.release(bytes);
        let data = built?;
        let out = self.alloc(data)?;
        Ok(self.merge_tag(a, b, out))
    }

    fn merge_tag(&mut self, a: Id, b: Id, out: Id) -> Id {
        if self.run.objects[a].tag == self.run.objects[b].tag {
            self.run.objects[out].tag = self.run.objects[a].tag.clone();
        }
        out
    }

    pub(super) fn augment(&mut self, op: &str, a: Id, b: Id) -> Result<Id> {
        if op == "+" && matches!(self.data(a), List(_)) {
            self.mutable(a)?;
            self.extend(a, b)?;
            return Ok(a);
        }
        if op == "|" && matches!(self.data(a), Dict(_)) {
            self.mutable(a)?;
            if !matches!(self.data(b), Dict(_)) {
                return Err(invalid_msg(format!(
                    "invalid operand types for `|=`: dict and {}",
                    type_name(self.data(b).kind())
                )));
            }
            self.update_dict(a, Some(b), &[])?;
            return Ok(a);
        }
        if matches!(self.data(a), Set(_)) && matches!(op, "|" | "&" | "-" | "^") {
            self.mutable(a)?;
            if !matches!(self.data(b), Set(_)) {
                return Err(invalid_msg(format!(
                    "invalid operand types for `{op}=`: set and {}",
                    type_name(self.data(b).kind())
                )));
            }
            return self.set_binary(a, b, op, true);
        }
        self.binary(op, a, b)
    }

    // Check at the language mutation site. Constructors, comprehensions and
    // argument binding populate fresh containers through the same low-level helpers.
    pub(super) fn mutable(&self, id: Id) -> Result<()> {
        if matches!(self.run.objects[id].data, Data::Free { .. }) {
            return Err(EvalError::Internal("dangling object id"));
        }
        if self.run.objects[id].frozen {
            return Err(error(codes::E2_6, "cannot mutate frozen container"));
        }
        if self.run.job.naming.is_some() {
            return Err(error(codes::E3_6, "cannot mutate a container in a name template"));
        }
        if self.run.job.read_only_before.is_some_and(|limit| self.run.born[id] < limit) {
            return Err(error(
                codes::E16_1,
                "assertion arguments cannot mutate existing containers",
            ));
        }
        if self.run.objects[id].iterators > 0 {
            return Err(error(codes::E3_5, "mutation during iteration"));
        }
        Ok(())
    }

    pub(super) fn append(&mut self, list: Id, item: Id) -> Result<()> {
        let item = self.element(list, 0, item)?;
        self.charge_object(list, 16)?;
        let List(v) = &mut self.run.objects[list].data else {
            return Err(invalid());
        };
        v.push(item);
        Ok(())
    }

    pub(super) fn read(&mut self, base: Id, key: Id) -> Result<Id> {
        if let Domain(v) = self.data(base) {
            return self.domain_read(v.clone(), key);
        }
        let index = self.data(key);
        match self.data(base) {
            v if v.seq_slice().is_some() => {
                let v = v.seq_slice().expect("seq");
                Ok(v[offset(index, v.len())?])
            }
            Str(s) => {
                let i = offset(index, s.chars().count())?;
                let c = s.chars().nth(i).ok_or_else(bounds)?;
                self.alloc(Str(c.to_string()))
            }
            Bytes(b) => self.alloc(Int(Num::from(u32::from(b[offset(index, b.len())?])))),
            EmptyLayerMap => Err(bounds()),
            Dict(_) => {
                let i = self.find(base, key)?.ok_or_else(bounds)?;
                let Dict(v) = self.data(base) else {
                    return Err(invalid());
                };
                self.resolve_entry(v[i].1)
            }
            Range(r) => {
                let n = self.integer(key)?;
                let n = if n.is_negative() { r.len.add(&n) } else { n };
                if n.is_negative() || n >= r.len {
                    return Err(bounds());
                }
                self.alloc(Int(r.start.add(&r.step.mul(&n))))
            }
            _ => Err(invalid_msg(format!(
                "value of type {} is not subscriptable",
                type_name(self.data(base).kind())
            ))),
        }
    }

    pub(super) fn write(&mut self, base: Id, key: Id, value: Id) -> Result<Id> {
        match self.data(base) {
            Dict(_) => {
                self.hashable(key)?;
                self.mutable(base)?;
                self.insert_value(base, key, value, false)
            }
            List(v) => {
                if !matches!(self.data(key), Int(_)) {
                    return Err(invalid_msg(format!(
                        "list index must be int, got {}",
                        type_name(self.data(key).kind())
                    )));
                }
                self.mutable(base)?;
                let i = offset(self.data(key), v.len())?;
                let value = self.element(base, 0, value)?;
                if let List(v) = &mut self.run.objects[base].data {
                    v[i] = value;
                }
                Ok(value)
            }
            _ => Err(invalid_msg(format!(
                "value of type {} does not support item assignment",
                type_name(self.data(base).kind())
            ))),
        }
    }

    pub(super) fn insert(&mut self, dict: Id, key: Id, value: Id, literal: bool) -> Result<()> {
        self.insert_value(dict, key, value, literal).map(|_| ())
    }

    fn insert_value(&mut self, dict: Id, key: Id, value: Id, literal: bool) -> Result<Id> {
        let key = self.element(dict, 0, key)?;
        let value = self.element(dict, 1, value)?;
        let existing = self.find(dict, key)?;
        match existing {
            Some(_) if literal => return Err(error(codes::E2_10, "duplicate dictionary key")),
            Some(i) => {
                let Dict(v) = &mut self.run.objects[dict].data else {
                    return Err(invalid());
                };
                v[i].1 = value;
            }
            Option::None => {
                self.charge_object(dict, 32)?;
                let Dict(v) = &mut self.run.objects[dict].data else {
                    return Err(invalid());
                };
                v.push((key, value));
            }
        }
        Ok(value)
    }

    pub(super) fn hashable(&mut self, key: Id) -> Result<()> {
        match self.data(key) {
            None | Int(_) | Num(_) | Bool(_) | Str(_) | Bytes(_) => Ok(()),
            Domain(v) if matches!(v.as_ref(),super::Domain::Derived(id) if self.run.job.layers.named(*id)) => {
                Ok(())
            }
            Domain(v)
                if matches!(
                    v.kind(),
                    "box"
                        | "layer"
                        | "polygon"
                        | "path"
                        | "text"
                        | "region"
                        | "record_shape"
                        | "pin"
                ) =>
            {
                Ok(())
            }
            v if v.tuple_slice().is_some() => {
                let len = v.tuple_slice().expect("tuple").len();
                let _depth = self.run.budget.enter()?;
                for i in 0..len {
                    self.run.budget.step()?;
                    let Some(v) = self.data(key).tuple_slice() else {
                        return Err(invalid());
                    };
                    self.hashable(v[i])?;
                }
                Ok(())
            }
            _ => Err(incomparable()),
        }
    }

    pub(super) fn find(&mut self, dict: Id, key: Id) -> Result<Option<usize>> {
        self.hashable(key)?;
        let Dict(v) = self.data(dict) else {
            return Err(invalid());
        };
        for i in 0..v.len() {
            let Dict(v) = self.data(dict) else {
                return Err(invalid());
            };
            if self.equal(key, v[i].0, &mut Vec::new())? {
                return Ok(Some(i));
            }
        }
        Ok(Option::None)
    }

    pub(super) fn equal(&mut self, a: Id, b: Id, ancestors: &mut Vec<(Id, Id)>) -> Result<bool> {
        self.run.budget.step()?;
        self.resolve_entry(a)?;
        self.resolve_entry(b)?;
        let (x, y) = (self.data(a), self.data(b));
        if opaque(x) || opaque(y) || ancestors.iter().any(|&(l, r)| l == a || r == b) {
            return Err(incomparable());
        }
        if let (Domain(l), Domain(r)) = (x, y) {
            return self.domain_equal(l.clone(), r.clone());
        }
        if let (Some(x), Some(y)) = (x.number(), y.number()) {
            return Ok(x == y);
        }
        match (x, y) {
            (None, None) | (EmptyLayerMap, EmptyLayerMap) => Ok(true),
            (Elems(left, _), Elems(right, _)) => self.equal(*left, *right, ancestors),
            (Range(a), Range(b)) => Ok(a.len == b.len
                && (a.len.is_zero()
                    || (a.start == b.start && (a.len == Num::ONE || a.step == b.step)))),
            (Set(xs), Set(ys)) => {
                if xs.len() != ys.len() {
                    return Ok(false);
                }
                for i in 0..xs.len() {
                    let Set(values) = self.data(a) else { return Err(invalid()) };
                    if self.set_find(b, values[i])?.is_none() {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Bool(x), Bool(y)) => Ok(x == y),
            (Str(x), Str(y)) => Ok(x == y),
            (Bytes(x), Bytes(y)) => Ok(x == y),
            (List(_), List(_)) | (Dict(_), Dict(_)) => {
                if x.length() != y.length() {
                    return Ok(false);
                }
                let len = x.length().unwrap_or_default();
                let _depth = self.run.budget.enter()?;
                ancestors.push((a, b));
                let mut same = true;
                for i in 0..len {
                    let (left, right) = match (self.data(a), self.data(b)) {
                        (List(x), List(y)) => (x[i], y[i]),
                        (Dict(x), Dict(_)) => {
                            let (k, v) = x[i];
                            let Some(j) = self.find(b, k)? else {
                                same = false;
                                break;
                            };
                            let Dict(y) = self.data(b) else {
                                return Err(invalid());
                            };
                            (v, y[j].1)
                        }
                        _ => return Err(invalid()),
                    };
                    if !self.equal(left, right, ancestors)? {
                        same = false;
                        break;
                    }
                }
                ancestors.pop();
                Ok(same)
            }
            (x, y) if x.is_tuple() && y.is_tuple() => {
                if x.length() != y.length() {
                    return Ok(false);
                }
                let len = x.length().unwrap_or_default();
                let _depth = self.run.budget.enter()?;
                ancestors.push((a, b));
                let mut same = true;
                for i in 0..len {
                    let (Some(x), Some(y)) =
                        (self.data(a).tuple_slice(), self.data(b).tuple_slice())
                    else {
                        return Err(invalid());
                    };
                    if !self.equal(x[i], y[i], ancestors)? {
                        same = false;
                        break;
                    }
                }
                ancestors.pop();
                Ok(same)
            }
            _ => Ok(false),
        }
    }

    pub(super) fn compare(&mut self, op: &str, a: Id, b: Id) -> Result<bool> {
        if matches!(op, "is" | "is not") {
            return Ok(matches!(self.data(a), None) == (op == "is"));
        }
        if matches!(op, "==" | "!=") {
            return Ok(self.equal(a, b, &mut Vec::new())? == (op == "=="));
        }
        if matches!(op, "in" | "not in") {
            let found = match self.data(b) {
                Domain(v) => self.domain_has(v.clone(), a)?,
                Set(_) => self.set_find(b, a)?.is_some(),
                Range(r) => {
                    let n = self.number(a)?;
                    n.is_integer()
                        && (if r.step.is_negative() {
                            n <= r.start && n > r.stop
                        } else {
                            n >= r.start && n < r.stop
                        })
                        && n.sub(&r.start).rem(&r.step)?.is_zero()
                }
                EmptyLayerMap => false,
                Dict(_) => self.find(b, a)?.is_some(),
                v if v.seq_slice().is_some() => {
                    let len = v.seq_slice().expect("seq").len();
                    let mut found = false;
                    for i in 0..len {
                        let Some(v) = self.data(b).seq_slice() else {
                            return Err(invalid());
                        };
                        if self.equal(a, v[i], &mut Vec::new())? {
                            found = true;
                            break;
                        }
                    }
                    found
                }
                Str(s) => {
                    if let Str(x) = self.data(a) {
                        s.contains(x)
                    } else {
                        return Err(invalid_msg(format!(
                            "invalid operand types for `{op}`: {} and str (expected str)",
                            type_name(self.data(a).kind())
                        )));
                    }
                }
                Bytes(bytes) => match self.data(a) {
                    Int(n) => {
                        let byte = n
                            .to_i64()
                            .and_then(|n| u8::try_from(n).ok())
                            .ok_or_else(|| error(codes::E2_10, "byte outside 0..255"))?;
                        bytes.contains(&byte)
                    }
                    Bytes(b) => b.is_empty() || bytes.windows(b.len()).any(|w| w == b),
                    _ => {
                        return Err(invalid_msg(format!(
                            "invalid operand types for `{op}`: {} and bytes (expected int or bytes)",
                            type_name(self.data(a).kind())
                        )));
                    }
                },
                _ => {
                    return Err(invalid_msg(format!(
                        "invalid operand types for `{op}`: {} and {}",
                        type_name(self.data(a).kind()),
                        type_name(self.data(b).kind())
                    )));
                }
            };
            return Ok(found == (op == "in"));
        }
        self.compare_with(op, a, b, &mut Vec::new())
    }

    fn compare_with(
        &mut self,
        op: &str,
        a: Id,
        b: Id,
        ancestors: &mut Vec<(Id, Id)>,
    ) -> Result<bool> {
        let (x, y) = (self.data(a), self.data(b));
        if opaque(x) || opaque(y) || ancestors.iter().any(|&(l, r)| l == a || r == b) {
            return Err(incomparable());
        }
        let order = match (x, y) {
            (Int(x) | Num(x), Int(y) | Num(y)) => x.cmp(y),
            (Str(x), Str(y)) => x.cmp(y),
            (Bool(x), Bool(y)) => x.cmp(y),
            (Bytes(x), Bytes(y)) => x.cmp(y),
            (List(x), List(y)) => {
                let _depth = self.run.budget.enter()?;
                let order = x.len().cmp(&y.len());
                let mark = ancestors.len();
                for i in 0..x.len().min(y.len()) {
                    let List(x) = self.data(a) else { return Err(invalid()) };
                    let List(y) = self.data(b) else { return Err(invalid()) };
                    let (l, r) = (x[i], y[i]);
                    ancestors.push((a, b));
                    let result = match self.equal(l, r, ancestors) {
                        Ok(true) => Option::None,
                        Ok(false) => Some(self.compare_with(op, l, r, ancestors)),
                        Err(e) => Some(Err(e)),
                    };
                    ancestors.truncate(mark);
                    if let Some(result) = result {
                        return result;
                    }
                }
                order
            }
            (x, y) if x.is_tuple() && y.is_tuple() => {
                let _depth = self.run.budget.enter()?;
                let (xs, ys) = (x.tuple_slice().expect("tuple"), y.tuple_slice().expect("tuple"));
                let order = xs.len().cmp(&ys.len());
                let mark = ancestors.len();
                for i in 0..xs.len().min(ys.len()) {
                    let (Some(x), Some(y)) =
                        (self.data(a).tuple_slice(), self.data(b).tuple_slice())
                    else {
                        return Err(invalid());
                    };
                    let (l, r) = (x[i], y[i]);
                    ancestors.push((a, b));
                    let result = match self.equal(l, r, ancestors) {
                        Ok(true) => Option::None,
                        Ok(false) => Some(self.compare_with(op, l, r, ancestors)),
                        Err(e) => Some(Err(e)),
                    };
                    // An equality probe can also leave nested frames on error.
                    ancestors.truncate(mark);
                    if let Some(result) = result {
                        return result;
                    }
                }
                order
            }
            _ if x.kind() == y.kind() => return Err(incomparable()),
            _ => {
                return Err(invalid_msg(format!(
                    "invalid operand types for `{op}`: {} and {}",
                    type_name(x.kind()),
                    type_name(y.kind())
                )));
            }
        };
        Ok(match op {
            "<" => order.is_lt(),
            "<=" => order.is_le(),
            ">" => order.is_gt(),
            ">=" => order.is_ge(),
            _ => return Err(invalid()),
        })
    }
}
