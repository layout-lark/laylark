use super::*;

impl Engine<'_, '_> {
    pub(super) fn has_method(kind: &str, name: &str) -> bool {
        match kind {
            "list" => matches!(
                name,
                "append" | "clear" | "extend" | "index" | "insert" | "pop" | "remove"
            ),
            "layer_map" => matches!(name, "keys" | "values" | "items"),
            "dict" => matches!(
                name,
                "clear"
                    | "get"
                    | "items"
                    | "keys"
                    | "values"
                    | "pop"
                    | "popitem"
                    | "setdefault"
                    | "update"
            ),
            "set" => matches!(
                name,
                "add"
                    | "clear"
                    | "discard"
                    | "remove"
                    | "pop"
                    | "difference"
                    | "intersection"
                    | "union"
                    | "symmetric_difference"
                    | "difference_update"
                    | "intersection_update"
                    | "update"
                    | "symmetric_difference_update"
                    | "isdisjoint"
                    | "issubset"
                    | "issuperset"
            ),
            "string" => matches!(
                name,
                "elems"
                    | "capitalize"
                    | "lower"
                    | "upper"
                    | "title"
                    | "isalnum"
                    | "isalpha"
                    | "isdigit"
                    | "islower"
                    | "isspace"
                    | "isupper"
                    | "istitle"
                    | "count"
                    | "find"
                    | "rfind"
                    | "index"
                    | "rindex"
                    | "startswith"
                    | "endswith"
                    | "format"
                    | "join"
                    | "strip"
                    | "lstrip"
                    | "rstrip"
                    | "partition"
                    | "rpartition"
                    | "removeprefix"
                    | "removesuffix"
                    | "replace"
                    | "split"
                    | "rsplit"
                    | "splitlines"
            ),
            "bytes" => name == "elems",
            _ => false,
        }
    }
    pub(super) fn method(
        &mut self,
        base: Id,
        name: &str,
        args: &[Id],
        kw: &[Kw<'_>],
        span: Span,
    ) -> Result<Id> {
        if let Data::Domain(v) = self.data(base) {
            if matches!(v.as_ref(), Domain::Derived(_)) {
                let [dx, dy] = domain::bind(["dx", "dy?"], 2, args, kw)?;
                let dx = dx.ok_or_else(signature)?;
                let op = if name == "grow" { "layer_grow" } else { "layer_shrink" };
                return match dy {
                    Some(y) => self.rule(op, &[base, dx, y], &[]),
                    None => self.rule(op, &[base, dx], &[]),
                };
            }
            return self.domain_method(v.clone(), name, args, kw, span);
        }
        if !(kw.is_empty()
            || name == "format"
            || (name == "update" && matches!(self.data(base), Data::Dict(_))))
        {
            return Err(signature());
        }
        match self.data(base) {
            Data::List(_) => self.list_method(base, name, args),
            Data::EmptyLayerMap if args.is_empty() => self.alloc(Data::List(Vec::new())),
            Data::EmptyLayerMap => Err(signature()),
            Data::Dict(_) => self.dict_method(base, name, args, kw),
            Data::Set(_) => self.set_method(base, name, args),
            Data::Str(_) | Data::Bytes(_) => self.string_method(base, name, args, kw),
            _ => Err(invalid()),
        }
    }
    pub(super) fn extend(&mut self, base: Id, other: Id) -> Result<()> {
        self.mutable(base)?;
        let mut items = self.items(other)?;
        for x in &mut items {
            *x = self.element(base, 0, *x)?;
        }
        self.charge_object(base, (items.len() as u64).saturating_mul(16))?;
        let Data::List(v) = &mut self.run.objects[base].data else { return Err(invalid()) };
        v.extend(items);
        Ok(())
    }

    fn list_method(&mut self, base: Id, name: &str, args: &[Id]) -> Result<Id> {
        let Data::List(v) = self.data(base) else { return Err(invalid()) };
        let len = v.len();
        match (name, args) {
            ("append", [x]) => {
                self.mutable(base)?;
                self.append(base, *x)?;
            }
            ("extend", [x]) => self.extend(base, *x)?,
            ("clear", []) => {
                self.mutable(base)?;
                self.set_object_data(base, Data::List(vec![]))?;
            }
            ("insert", [index, x]) => {
                self.mutable(base)?;
                let i = self.clip(*index, len)?;
                let x = self.element(base, 0, *x)?;
                self.charge_object(base, 16)?;
                if let Data::List(v) = &mut self.run.objects[base].data {
                    v.insert(i, x);
                }
            }
            ("pop", [] | [_]) => {
                self.mutable(base)?;
                let i = match args.first() {
                    Some(id) => operations::offset(self.data(*id), len)?,
                    None => len.checked_sub(1).ok_or_else(bounds)?,
                };
                if let Data::List(v) = &mut self.run.objects[base].data {
                    let removed = v.remove(i);
                    self.release_object_payload(base, 16);
                    return Ok(removed);
                }
            }
            ("index", [_, ..]) if args.len() <= 3 => return self.list_search(base, args, false),
            ("remove", [_]) => return self.list_search(base, args, true),
            _ => return Err(signature()),
        }
        self.alloc(Data::None)
    }
    pub(super) fn clip(&self, x: Id, len: usize) -> Result<usize> {
        let n = self.count(x)?;
        let len = i64::try_from(len).map_err(|_| bounds())?;
        usize::try_from(if n < 0 { (len + n).max(0) } else { n.min(len) }).map_err(|_| bounds())
    }
    pub(super) fn limits(&self, args: &[Id], n: usize) -> Result<(usize, usize)> {
        let bound = |i, default| match args.get(i) {
            Some(&x) if !matches!(self.data(x), Data::None) => self.clip(x, n),
            _ => Ok(default),
        };
        Ok((bound(0, 0)?, bound(1, n)?))
    }
    fn list_search(&mut self, base: Id, args: &[Id], remove: bool) -> Result<Id> {
        if remove {
            self.mutable(base)?
        }
        let (start, end) =
            self.limits(&args[1..], self.data(base).length().ok_or_else(invalid)?)?;
        for i in start..end {
            let Data::List(v) = self.data(base) else { return Err(invalid()) };
            if self.compare("==", v[i], args[0])? {
                if !remove {
                    return self.index_value(i);
                }
                if let Data::List(v) = &mut self.run.objects[base].data {
                    v.remove(i);
                }
                self.release_object_payload(base, 16);
                return self.alloc(Data::None);
            }
        }
        Err(value_error())
    }

    pub(super) fn update_dict(
        &mut self,
        base: Id,
        source: Option<Id>,
        named: &[Kw<'_>],
    ) -> Result<()> {
        let mut pairs = Vec::new();
        let mut staged_bytes = 0u64;
        let res = (|| -> Result<()> {
            if let Some(src) = source {
                if let Data::Dict(v) = self.data(src) {
                    let n = v.len() as u64 * 16;
                    self.run.budget.reserve(n)?;
                    staged_bytes = n;
                    if let Data::Dict(v) = self.data(src) {
                        pairs.extend_from_slice(v);
                    }
                } else {
                    for item in self.items(src)? {
                        let Some(xs) = self.data(item).seq_slice() else {
                            return Err(invalid());
                        };
                        let [k, v] = xs else { return Err(value_error()) };
                        pairs.push((*k, *v));
                    }
                }
            }
            for &(_, v) in &pairs {
                self.resolve_entry(v)?;
            }
            for (name, v) in named {
                pairs.push((self.alloc(Data::Str(name.as_ref().to_owned()))?, *v));
            }
            // Stage typed writes before modifying the original dictionary.
            if self.run.objects[base].tag.is_some() {
                for (k, v) in &mut pairs {
                    *k = self.element(base, 0, *k)?;
                    *v = self.element(base, 1, *v)?;
                    self.hashable(*k)?;
                }
            }
            for (k, v) in pairs {
                self.insert(base, k, v, false)?;
            }
            Ok(())
        })();
        if staged_bytes > 0 {
            self.run.budget.release(staged_bytes);
        }
        res
    }
    fn dict_method(&mut self, base: Id, name: &str, args: &[Id], kw: &[Kw<'_>]) -> Result<Id> {
        match (name, args) {
            ("clear", []) => {
                self.mutable(base)?;
                self.set_object_data(base, Data::Dict(vec![]))?;
            }
            ("update", [] | [_]) => {
                self.mutable(base)?;
                self.update_dict(base, args.first().copied(), kw)?;
            }
            ("popitem", []) => {
                self.mutable(base)?;
                let Data::Dict(entries) = &mut self.run.objects[base].data else {
                    return Err(invalid());
                };
                if entries.is_empty() {
                    return Err(value_error());
                }
                let (k, v) = entries.remove(0);
                self.release_object_payload(base, 32);
                return self.alloc(Data::pair(k, v));
            }
            ("keys" | "items" | "values", []) => {
                let n = self.data(base).length().ok_or_else(invalid)?;
                let pre = n as u64 * 24;
                self.run.budget.reserve(pre)?;
                let built = (|| -> Result<Vec<Id>> {
                    let mut out = Vec::new();
                    for i in 0..n {
                        let Data::Dict(v) = self.data(base) else { return Err(invalid()) };
                        let (k, x) = v[i];
                        if name != "keys" {
                            self.resolve_entry(x)?;
                        }
                        out.push(match name {
                            "keys" => k,
                            "values" => x,
                            _ => self.alloc(Data::pair(k, x))?,
                        });
                    }
                    Ok(out)
                })();
                self.run.budget.release(pre);
                return self.alloc(Data::List(built?));
            }
            ("pop" | "setdefault" | "get", [key] | [key, _]) => {
                if name != "get" {
                    self.mutable(base)?;
                }
                if let Some(i) = self.find(base, *key)? {
                    let Data::Dict(entries) = &mut self.run.objects[base].data else {
                        return Err(invalid());
                    };
                    let v = if name == "pop" {
                        let removed = entries.remove(i).1;
                        self.release_object_payload(base, 32);
                        removed
                    } else {
                        entries[i].1
                    };
                    return self.resolve_entry(v);
                }
                let default = match args.get(1) {
                    Some(&v) => v,
                    None if name == "pop" => return Err(bounds()),
                    None => self.alloc(Data::None)?,
                };
                if name == "setdefault" {
                    self.insert(base, *key, default, false)?;
                    return self.read(base, *key);
                }
                return Ok(default);
            }
            _ => return Err(signature()),
        }
        self.alloc(Data::None)
    }
    pub(super) fn set_find(&mut self, base: Id, key: Id) -> Result<Option<usize>> {
        self.hashable(key)?;
        let Data::Set(xs) = self.data(base) else { return Err(invalid()) };
        for i in 0..xs.len() {
            let Data::Set(xs) = self.data(base) else { return Err(invalid()) };
            if self.compare("==", xs[i], key)? {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }
    pub(super) fn add_set(&mut self, base: Id, key: Id) -> Result<()> {
        let key = self.element(base, 0, key)?;
        if self.set_find(base, key)?.is_none() {
            self.charge_object(base, 16)?;
            if let Data::Set(v) = &mut self.run.objects[base].data {
                v.push(key);
            }
        }
        Ok(())
    }
    pub(super) fn set_binary(&mut self, a: Id, b: Id, op: &str, in_place: bool) -> Result<Id> {
        let out = self.alloc(Data::Set(vec![]))?;
        if in_place || self.run.objects[a].tag == self.run.objects[b].tag {
            self.run.objects[out].tag = self.run.objects[a].tag.clone();
        }
        for x in self.items(a)? {
            if op == "|" || self.set_find(b, x)?.is_some() == (op == "&") {
                self.add_set(out, x)?;
            }
        }
        if matches!(op, "|" | "^") {
            for x in self.items(b)? {
                let x = self.element(out, 0, x)?;
                if self.set_find(a, x)?.is_none() {
                    self.add_set(out, x)?;
                }
            }
        }
        if in_place {
            self.run.objects.swap(a, out);
            self.run.charged.swap(a, out);
            Ok(a)
        } else {
            Ok(out)
        }
    }
    fn set_method(&mut self, base: Id, name: &str, args: &[Id]) -> Result<Id> {
        match (name, args) {
            ("add", [x]) => {
                self.mutable(base)?;
                self.add_set(base, *x)?;
            }
            ("clear", []) => {
                self.mutable(base)?;
                self.set_object_data(base, Data::Set(vec![]))?;
            }
            ("pop", []) => {
                self.mutable(base)?;
                let Data::Set(v) = &mut self.run.objects[base].data else { return Err(invalid()) };
                if v.is_empty() {
                    return Err(value_error());
                }
                let removed = v.remove(0);
                self.release_object_payload(base, 16);
                return Ok(removed);
            }
            ("remove" | "discard", [x]) => {
                self.mutable(base)?;
                if let Some(i) = self.set_find(base, *x)? {
                    if let Data::Set(v) = &mut self.run.objects[base].data {
                        v.remove(i);
                    }
                    self.release_object_payload(base, 16);
                } else if name == "remove" {
                    return Err(value_error());
                }
            }
            ("isdisjoint" | "issubset" | "issuperset", [x]) => {
                let other = self.construct(&Ty::Simple("set".into()), Some(*x))?;
                let (a, b) = if name == "issuperset" { (other, base) } else { (base, other) };
                for x in self.items(a)? {
                    if self.set_find(b, x)?.is_some() == (name == "isdisjoint") {
                        return self.alloc(Data::Bool(false));
                    }
                }
                return self.alloc(Data::Bool(true));
            }
            (
                "isdisjoint" | "issubset" | "issuperset" | "add" | "clear" | "pop" | "remove"
                | "discard",
                _,
            ) => return Err(signature()),
            _ => {
                let update = name.ends_with("update");
                let op = match name.trim_end_matches("_update") {
                    "difference" => "-",
                    "intersection" => "&",
                    "symmetric_difference" => "^",
                    _ => "|",
                };
                if op == "^" && args.len() != 1 {
                    return Err(signature());
                }
                if update {
                    self.mutable(base)?;
                }
                let values = self.items(base)?;
                let mut work = self.alloc(Data::Set(values))?;
                if update {
                    self.run.objects[work].tag = self.run.objects[base].tag.clone();
                }
                for &x in args {
                    let other = self.construct(&Ty::Simple("set".into()), Some(x))?;
                    work = self.set_binary(work, other, op, true)?;
                }
                if !update {
                    return Ok(work);
                }
                self.run.objects.swap(base, work);
                self.run.charged.swap(base, work);
            }
        }
        self.alloc(Data::None)
    }
}
