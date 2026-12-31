use super::*;
use std::collections::VecDeque;
fn forbidden() -> EvalError {
    error(codes::E5_1, "forbidden value in cell arguments")
}
fn not_hashable() -> EvalError {
    error(codes::E11_9, "argument cannot be hashed")
}
pub(in crate::engine) fn part(key: &mut Vec<u8>, part: &[u8]) -> Result<()> {
    key.try_reserve(part.len().checked_add(8).ok_or_else(|| limit("memory"))?)
        .map_err(|_| limit("memory"))?;
    key.extend_from_slice(&(part.len() as u64).to_le_bytes());
    key.extend_from_slice(part);
    Ok(())
}
// Account for both the pending traversal and the copied edge before growing
// either buffer. Each edge has one fixed-width arena index in each.
fn reserve_edges(budget: &mut crate::Budget<'_>, queue: &mut VecDeque<Id>, n: usize) -> Result<()> {
    budget.reserve((n as u64).checked_mul(16).ok_or_else(|| limit("memory"))?)?;
    queue.try_reserve(n).map_err(|_| limit("memory"))
}

pub(in crate::engine) fn key_part(
    budget: &mut crate::Budget<'_>,
    key: &mut Vec<u8>,
    value: &[u8],
) -> Result<()> {
    budget.reserve((value.len() as u64).checked_add(8).ok_or_else(|| limit("memory"))?)?;
    part(key, value)
}

impl Engine<'_, '_> {
    pub(super) fn input_value(&mut self, v: &ArgumentValue) -> Result<Id> {
        let _depth = self.run.budget.enter()?;
        let data = match v {
            ArgumentValue::None => Data::None,
            ArgumentValue::Bool(v) => Data::Bool(*v),
            ArgumentValue::Int(n) if n.is_integer() => Data::Int(n.clone()),
            ArgumentValue::Int(_) => return Err(invalid()),
            ArgumentValue::Num(n) => Data::Num(n.clone()),
            ArgumentValue::String(s) => Data::Str(s.clone()),
            ArgumentValue::Bytes(b) => Data::Bytes(b.clone()),
            ArgumentValue::Tuple(a) | ArgumentValue::List(a) => {
                self.run.budget.reserve(a.len() as u64 * 8)?;
                let items = a.iter().map(|v| self.input_value(v)).collect::<Result<Vec<_>>>()?;
                if matches!(v, ArgumentValue::List(_)) {
                    Data::List(items)
                } else {
                    Data::tuple_from_vec(items)
                }
            }
            ArgumentValue::Set(items) => {
                let out = self.alloc(Data::Set(Vec::new()))?;
                for v in items {
                    let x = self.input_value(v)?;
                    self.add_set(out, x)?;
                }
                return Ok(out);
            }
            ArgumentValue::Layer(l, d) => {
                if !l.is_integer() || !d.is_integer() {
                    return Err(invalid());
                }
                return self.domain(Domain::Layer(layout::Layer::new(l.clone(), d.clone())?));
            }
            ArgumentValue::Tagged { tags, value } => {
                let source = self.input_value(value)?;
                let kind = match self.data(source) {
                    Data::Set(_) if tags.len() == 1 => "set",
                    Data::List(_) if tags.len() == 1 => "list",
                    Data::Dict(_) if tags.len() == 2 => "dict",
                    _ => return Err(invalid()),
                };
                let mut types = vec![];
                for name in tags {
                    let ty = match name.as_str() {
                        "str" => Ty::Simple("string".into()),
                        "None" => Ty::Simple("NoneType".into()),
                        "bool" | "int" | "num" | "bytes" | "tuple" | "list" | "dict" | "set"
                        | "Layer" | "Box" | "Region" | "Pin" | "Shape" | "Structure"
                        | "Polygon" | "Text" | "Path" | "NetlistView" => Ty::Simple(name.clone()),
                        _ => {
                            let id = self.reference(name)?;
                            if !matches!(self.data(id), Data::Class(_)) {
                                return Err(invalid());
                            }
                            Ty::Class(id)
                        }
                    };
                    types.push(ty);
                }
                return self.construct(&Ty::Generic(kind, types.into()), Some(source));
            }
            ArgumentValue::Netlist { name, path } => {
                let net = self
                    .run
                    .job
                    .nets
                    .get(name)
                    .ok_or_else(|| error(codes::E14_4, "unknown configured netlist"))?
                    .clone();
                let mut id = self.domain(Domain::Net(Box::new(net)))?;
                for step in path {
                    self.run.budget.step()?;
                    id = match step {
                        ViewStep::Field(field) => self.get_attr(id, field)?,
                        ViewStep::Key(k) => {
                            let key = self.alloc(Data::Str(k.clone()))?;
                            self.read(id, key)?
                        }
                        ViewStep::Index(n) if n.is_integer() => {
                            let key = self.alloc(Data::Int(n.clone()))?;
                            self.read(id, key)?
                        }
                        _ => return Err(invalid()),
                    }
                }
                if self.data(id).kind() != "netlist_view" {
                    return Err(invalid());
                }
                return Ok(id);
            }
            ArgumentValue::Dict(pairs) => {
                let d = self.alloc(Data::Dict(vec![]))?;
                for (k, v) in pairs {
                    let key = self.input_value(k)?;
                    let val = self.input_value(v)?;
                    self.insert(d, key, val, true)?
                }
                return Ok(d);
            }
        };
        self.alloc(data)
    }
    // One memo for every formal, including variadics. Reserve a slot before
    // following any edge. Final object IDs are independent of traversal depth.
    pub(super) fn snapshot(
        &mut self,
        params: &mut [(String, Id)],
        key: &mut Vec<u8>,
        nets: &mut Vec<Keys>,
        cache: bool,
        slots: &mut BTreeMap<u64, u32>,
    ) -> Result<Vec<Id>> {
        let mut net_views = Vec::new();
        let mut queue = VecDeque::new();
        let mut memo = BTreeMap::new();
        let mut order = BTreeMap::new();
        reserve_edges(&mut self.run.budget, &mut queue, params.len())?;
        for (_, v) in params.iter() {
            queue.push_back(*v)
        }
        while let Some(id) = queue.pop_front() {
            self.run.budget.step()?;
            if let Some(n) = order.get(&id).copied() {
                key_part(&mut self.run.budget, key, b"ref")?;
                key_part(&mut self.run.budget, key, &u64::to_le_bytes(n))?;
                continue;
            }
            self.run.budget.reserve(128)?;
            self.resolve_entry(id)?;
            order.insert(id, order.len() as u64);
            key_part(&mut self.run.budget, key, self.run.objects[id].data.kind().as_bytes())?;
            let tag = self.run.objects[id].tag.clone();
            if let Some(t) = &tag {
                key_part(
                    &mut self.run.budget,
                    key,
                    Self::type_spelling(t, &|id| format!("class({id})")).as_bytes(),
                )?
            } else {
                key_part(&mut self.run.budget, key, b"")?
            }
            let copy = match &self.run.objects[id].data {
                Data::Function(_)
                | Data::Builtin(_)
                | Data::Method(..)
                | Data::Type(_)
                | Data::Constructor(_)
                | Data::Bound(_)
                | Data::Abstract
                | Data::Free { .. } => return Err(forbidden()),
                Data::Pair(xs) => {
                    key_part(&mut self.run.budget, key, &2u64.to_le_bytes())?;
                    reserve_edges(&mut self.run.budget, &mut queue, 2)?;
                    queue.extend(xs);
                    self.alloc_slot(Data::None)?
                }
                Data::List(xs) | Data::Tuple(xs) | Data::Set(xs) => {
                    key_part(&mut self.run.budget, key, &(xs.len() as u64).to_le_bytes())?;
                    reserve_edges(&mut self.run.budget, &mut queue, xs.len())?;
                    queue.extend(xs);
                    self.alloc_slot(Data::None)?
                }
                Data::Dict(xs) => {
                    key_part(&mut self.run.budget, key, &(xs.len() as u64).to_le_bytes())?;
                    reserve_edges(
                        &mut self.run.budget,
                        &mut queue,
                        xs.len().checked_mul(2).ok_or_else(|| limit("memory"))?,
                    )?;
                    for &(k, v) in xs {
                        queue.push_back(k);
                        queue.push_back(v)
                    }
                    self.alloc_slot(Data::None)?
                }
                Data::Domain(d) => match d.as_ref() {
                    Domain::Sel
                    | Domain::Selection(..)
                    | Domain::Rule(..)
                    | Domain::Derived(_)
                    | Domain::Placement(_)
                    | Domain::Tech(..) => return Err(forbidden()),
                    Domain::Net(view) => {
                        if view.root_owned() {
                            return Err(forbidden());
                        }
                        if cache {
                            // One relative I-11 key vector and one frozen view
                            // index per unique view, in argument graph order.
                            self.run.budget.reserve(32)?;
                            if view.is_missing() {
                                key_part(&mut self.run.budget, key, &view.identity()?)?;
                            }
                            nets.try_reserve(1).map_err(|_| limit("memory"))?;
                            net_views.try_reserve(1).map_err(|_| limit("memory"))?;
                            nets.push(view.keys()?);
                        }
                        let copy = self.domain(Domain::Net(Box::new(view.relative())))?;
                        if cache {
                            net_views.push(copy);
                        }
                        copy
                    }
                    Domain::Structure(_, n) => {
                        if self.run.job.recording {
                            let slot = u32::try_from(slots.len()).map_err(|_| limit("memory"))?;
                            slots.entry(*n).or_insert(slot);
                        }
                        key_part(&mut self.run.budget, key, &n.to_le_bytes())?;
                        id
                    }
                    _ => {
                        key_part(&mut self.run.budget, key, &self.run.born[id].to_le_bytes())?;
                        id
                    }
                },
                Data::Class(_) => {
                    key_part(&mut self.run.budget, key, &self.run.born[id].to_le_bytes())?;
                    id
                }
                Data::Bytes(b) => {
                    key_part(&mut self.run.budget, key, b)?;
                    id
                }
                Data::Str(s) => {
                    key_part(&mut self.run.budget, key, s.as_bytes())?;
                    id
                }
                _ => {
                    let value = self.display(id, true)?;
                    key_part(&mut self.run.budget, key, value.as_bytes())?;
                    id
                }
            };
            memo.insert(id, copy);
            if copy != id {
                self.run.objects[copy].tag = tag;
                self.run.objects[copy].frozen = true;
            }
        }
        for (&id, &copy) in &memo {
            if copy == id {
                continue;
            }
            let edges = |xs: &[Id]| -> Result<Vec<Id>> {
                let mut out = Vec::new();
                out.try_reserve_exact(xs.len()).map_err(|_| limit("memory"))?;
                out.extend(xs.iter().map(|v| memo[v]));
                Ok(out)
            };
            let data = match self.data(id) {
                Data::Pair([a, b]) => Data::Pair([memo[a], memo[b]]),
                Data::Tuple(v) => Data::tuple_from_vec(edges(v)?),
                Data::List(v) => Data::List(edges(v)?),
                Data::Set(v) => Data::Set(edges(v)?),
                Data::Dict(xs) => {
                    let mut pairs = Vec::new();
                    pairs.try_reserve_exact(xs.len()).map_err(|_| limit("memory"))?;
                    pairs.extend(xs.iter().map(|(k, v)| (memo[k], memo[v])));
                    Data::Dict(pairs)
                }
                _ => continue,
            };
            self.set_object_data(copy, data)?;
        }
        for (_, id) in params {
            *id = memo[id];
        }
        Ok(net_views)
    }

    fn class_identity(&self, id: Id) -> String {
        let c = self.class(id);
        let source = &c.program.source;
        let mut names = Vec::new();
        if Some(id) != self.run.base_tech {
            names.push(&source.module);
        }
        names.push(&c.name);
        let parts = names
            .into_iter()
            .map(|s| strings::quote(s.chars().map(u32::from), false))
            .collect::<Vec<_>>();
        format!("class({})", parts.join(", "))
    }

    fn hash_value(&mut self, id: Id, stack: &mut Vec<Id>) -> Result<String> {
        let _depth = self.run.budget.enter()?;
        if stack.contains(&id) {
            return Err(not_hashable());
        }
        stack.push(id);
        let tag = self.run.objects[id]
            .tag
            .as_ref()
            .map(|t| Self::type_spelling(t, &|id| self.class_identity(id)))
            .unwrap_or_default();
        let value = match self.data(id) {
            Data::Num(n) => format!("num({n})"),
            Data::Elems(..) | Data::EmptyLayerMap => return Err(not_hashable()),
            Data::Domain(d) if matches!(d.as_ref(), Domain::Map(_) | Domain::Net(_)) => {
                return Err(not_hashable());
            }
            Data::Class(_) => self.class_identity(id),
            Data::Pair(a) => {
                let items = *a;
                let body = items
                    .iter()
                    .map(|&v| self.hash_value(v, stack))
                    .collect::<Result<Vec<_>>>()?
                    .join(", ");
                format!("({body})")
            }
            Data::List(a) | Data::Tuple(a) | Data::Set(a) => {
                let items = a.clone();
                let kind = self.data(id).kind();
                let body = items
                    .iter()
                    .map(|&v| self.hash_value(v, stack))
                    .collect::<Result<Vec<_>>>()?
                    .join(", ");
                match kind {
                    "tuple" if items.len() == 1 => format!("({body},)"),
                    "tuple" => format!("({body})"),
                    "set" if tag.is_empty() => format!("set([{body}])"),
                    _ if tag.is_empty() => format!("[{body}]"),
                    _ => format!("{tag}([{body}])"),
                }
            }
            Data::Dict(pairs) => {
                let mut parts = vec![];
                for (k, v) in pairs.clone() {
                    parts.push(format!(
                        "{}: {}",
                        self.hash_value(k, stack)?,
                        self.hash_value(v, stack)?
                    ))
                }
                let body = format!("{{{}}}", parts.join(", "));
                if tag.is_empty() { body } else { format!("{tag}({body})") }
            }
            _ => self.display(id, true)?,
        };
        self.run.budget.reserve(value.len() as u64)?;
        stack.pop();
        Ok(value)
    }
    pub(in crate::engine) fn arg_hash(&mut self) -> Result<Id> {
        let Some((source, args)) = self
            .run
            .job
            .naming
            .clone()
            .filter(|_| self.run.job.defaults == 0 && self.run.job.read_only_before.is_none())
        else {
            return Err(error(codes::E11_8, "arg_hash outside name template"));
        };
        let names = [source.module.clone(), source.definition.clone()];
        let mut parts = vec![];
        for name in names {
            let n = self.alloc(Data::Str(name))?;
            parts.push(self.display(n, true)?)
        }
        let mut values = vec![];
        for (name, id) in args {
            values.push(format!("{name}={}", self.hash_value(id, &mut vec![])?))
        }
        self.alloc(Data::Str(h2(&parts, &values)?[..12].into()))
    }
}

fn h2(parts: &[String], values: &[String]) -> Result<String> {
    let text = format!("cell({})({})", parts.join(", "), values.join(", "));
    digest(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normative_h2_digests() {
        let parts = [r#""cells/match.lyk""#.into(), r#""MATCH""#.into()];
        for (w, rows, expected) in [
            ("3", r#"["ABBA", "BAAB"]"#, "f3f1ae471e9ab0efab0c34b55b0c3ac8"),
            ("num(3)", r#"list[str](["ABBA", "BAAB"])"#, "bcbb42744e7e170c42fe67c690a548c3"),
        ] {
            let values = [
                r#"kind="nmos""#.into(),
                format!("w={w}"),
                "l=num(0.5)".into(),
                "nf=2".into(),
                format!("rows={rows}"),
                "dummy=1".into(),
                r#"gates="split""#.into(),
            ];
            assert_eq!(h2(&parts, &values).unwrap(), expected);
        }
    }

    #[test]
    fn denied_reservations_leave_snapshot_buffers_unallocated() {
        let depth = std::cell::Cell::new(0);
        let mut veto = |_| false;
        let mut budget = crate::Budget::new(crate::Limits::default(), &mut veto, &depth);
        let mut queue = VecDeque::new();
        let mut key = vec![];
        for result in [
            reserve_edges(&mut budget, &mut queue, 128),
            key_part(&mut budget, &mut key, &[0; 256]),
        ] {
            assert!(
                matches!(result, Err(EvalError::Diagnostic(d)) if d.code.as_str() == "limit:memory")
            );
        }
        assert_eq!((queue.capacity(), key.capacity(), budget.usage.memory_bytes), (0, 0, 0));
    }
}
