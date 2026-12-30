use super::*;
use laylark_syntax::Clause;

fn buffer<T>(count: u64) -> Result<Vec<T>> {
    let mut out = Vec::new();
    let size = usize::try_from(count).map_err(|_| limit("memory"))?;
    out.try_reserve_exact(size).map_err(|_| limit("memory"))?;
    Ok(out)
}

pub(super) fn join<T: Copy>(left: &[T], times: u64, right: &[T]) -> Result<Vec<T>> {
    let count = (left.len() as u64)
        .checked_mul(times)
        .and_then(|n| n.checked_add(right.len() as u64))
        .ok_or_else(|| limit("memory"))?;
    let mut out = buffer(count)?;
    if times > 0 && !left.is_empty() {
        out.extend_from_slice(left);
        let end = usize::try_from(count).map_err(|_| limit("memory"))? - right.len();
        while out.len() < end {
            out.extend_from_within(..out.len().min(end - out.len()));
        }
    }
    out.extend_from_slice(right);
    Ok(out)
}

pub(super) fn join_text(a: &str, times: u64, b: &str) -> Result<String> {
    String::from_utf8(join(a.as_bytes(), times, b.as_bytes())?)
        .map_err(|_| EvalError::Internal("joined UTF-8"))
}

impl Engine<'_, '_> {
    pub(super) fn number(&self, id: Id) -> Result<Num> {
        self.data(id).number().cloned().ok_or_else(|| {
            invalid_msg(format!("expected int or num, got {}", type_name(self.data(id).kind())))
        })
    }
    pub(super) fn integer(&self, id: Id) -> Result<Num> {
        if let Data::Int(n) = self.data(id) {
            Ok(n.clone())
        } else {
            Err(invalid_msg(format!("expected int, got {}", type_name(self.data(id).kind()))))
        }
    }
    pub(super) fn count(&self, id: Id) -> Result<i64> {
        let n = self.integer(id)?;
        Ok(n.to_i64().unwrap_or(if n.is_negative() { i64::MIN } else { i64::MAX }))
    }
    pub(super) fn index_value(&mut self, n: usize) -> Result<Id> {
        self.alloc(Data::Int(Num::from(n as u64)))
    }
    pub(super) fn range(&mut self, start: Num, stop: Num, step: Num) -> Result<Id> {
        if step.is_zero() {
            return Err(value_error());
        }
        let len = stop.sub(&start).div(&step)?.ceil().max(Num::ZERO);
        self.alloc(Data::Range(Box::new(crate::value::RangeData { start, stop, step, len })))
    }
    pub(super) fn items(&mut self, id: Id) -> Result<Vec<Id>> {
        if let Data::Domain(d) = self.data(id) {
            return self.domain_items(d.clone());
        }
        let count = match self.data(id) {
            Data::Range(r) => r.len.to_i64().ok_or_else(|| limit("memory"))?.unsigned_abs(),
            Data::Elems(base, _) => self.data(*base).length().ok_or_else(invalid)? as u64,
            Data::Pair(_) => 2,
            Data::Tuple(v) | Data::List(v) | Data::Set(v) => v.len() as u64,
            Data::Dict(v) => v.len() as u64,
            Data::EmptyLayerMap => 0,
            _ => {
                return Err(invalid_msg(format!(
                    "value of type {} is not iterable",
                    type_name(self.data(id).kind())
                )));
            }
        };
        self.run.budget.reserve(count.checked_mul(16).ok_or_else(|| limit("memory"))?)?;
        let mut out = buffer(count)?;
        match self.data(id) {
            Data::Pair(v) => out.extend_from_slice(v),
            Data::Tuple(v) | Data::List(v) | Data::Set(v) => out.extend_from_slice(v),
            Data::Dict(v) => out.extend(v.iter().map(|(k, _)| *k)),
            Data::EmptyLayerMap => {}
            Data::Range(r) => {
                let (mut n, step) = (r.start.clone(), r.step.clone());
                for _ in 0..count {
                    self.run.budget.step()?;
                    out.push(self.alloc(Data::Int(n.clone()))?);
                    n = n.add(&step);
                }
            }
            Data::Elems(base, _) => {
                let mut values = buffer(count)?;
                match self.data(*base) {
                    Data::Str(s) => values.extend(s.chars().map(u32::from)),
                    Data::Bytes(b) => values.extend(b.iter().copied().map(u32::from)),
                    _ => return Err(invalid()),
                }
                let string = matches!(self.data(*base), Data::Str(_));
                for x in values {
                    out.push(self.alloc(if string {
                        Data::Str(char::from_u32(x).ok_or_else(invalid)?.to_string())
                    } else {
                        Data::Int(Num::from(x))
                    })?);
                }
            }
            _ => return Err(invalid()),
        }
        Ok(out)
    }

    pub(super) fn iterating<T>(
        &mut self,
        source: Id,
        f: impl FnOnce(&mut Self, Vec<Id>) -> Result<T>,
    ) -> Result<T> {
        let items = self.items(source)?;
        self.run.objects[source].iterators += 1;
        let root_mark = self.run.gc_roots_temp.len();
        self.run.gc_roots_temp.extend_from_slice(&items);
        let result = f(self, items);
        self.run.gc_roots_temp.truncate(root_mark);
        self.run.objects[source].iterators -= 1;
        result
    }

    pub(super) fn for_each_iter<T>(
        &mut self,
        source: Id,
        default: T,
        mut f: impl FnMut(&mut Self, u64, Id) -> Result<std::ops::ControlFlow<T>>,
    ) -> Result<T> {
        if let Data::Range(r) = self.data(source) {
            if r.len.is_zero() {
                return Ok(default);
            }
            let (start, step, len) = (r.start.clone(), r.step.clone(), r.len.clone());
            self.run.objects[source].iterators += 1;
            let result = (|| -> Result<T> {
                if let (Some(start_i), Some(step_i), Some(count)) =
                    (start.to_i64(), step.to_i64(), len.to_i64())
                    && count > 0
                    && let Some(span) = i128::from(step_i).checked_mul(i128::from(count - 1))
                    && let Some(last) = i128::from(start_i).checked_add(span)
                    && i64::try_from(last).is_ok()
                {
                    let mut cur = start_i;
                    for index in 0..count.cast_unsigned() {
                        self.run.budget.step()?;
                        let value = self.alloc_int_i64(cur)?;
                        let root_mark = self.run.gc_roots_temp.len();
                        self.run.gc_roots_temp.push(value);
                        let step = f(self, index, value);
                        self.run.gc_roots_temp.truncate(root_mark);
                        match step? {
                            std::ops::ControlFlow::Continue(()) => {}
                            std::ops::ControlFlow::Break(out) => return Ok(out),
                        }
                        cur = cur.wrapping_add(step_i);
                    }
                    return Ok(default);
                }
                let mut cur = start;
                let mut remaining = len;
                let mut index = 0u64;
                while remaining.is_positive() {
                    self.run.budget.step()?;
                    let value = self.alloc(Data::Int(cur.clone()))?;
                    let root_mark = self.run.gc_roots_temp.len();
                    self.run.gc_roots_temp.push(value);
                    let step_res = f(self, index, value);
                    self.run.gc_roots_temp.truncate(root_mark);
                    match step_res? {
                        std::ops::ControlFlow::Continue(()) => {}
                        std::ops::ControlFlow::Break(out) => return Ok(out),
                    }
                    cur = cur.add(&step);
                    remaining = remaining.sub(&Num::ONE);
                    index = index.checked_add(1).ok_or_else(|| limit("steps"))?;
                }
                Ok(default)
            })();
            self.run.objects[source].iterators -= 1;
            return result;
        }
        self.iterating(source, |vm, items| {
            for (index, value) in items.into_iter().enumerate() {
                match f(vm, index as u64, value)? {
                    std::ops::ControlFlow::Continue(()) => {}
                    std::ops::ControlFlow::Break(out) => return Ok(out),
                }
            }
            Ok(default)
        })
    }

    pub(super) fn comprehension(
        &mut self,
        id: ExprId,
        element: ExprId,
        value: Option<ExprId>,
        clauses: &[Clause],
    ) -> Result<Id> {
        let scope = self
            .resolution
            .tree(self.tree)
            .expression_scope(id)
            .ok_or(EvalError::Internal("comprehension scope"))?;
        self.with_roots(|vm| {
            let first = vm.expr(clauses.first().ok_or_else(invalid)?.iter)?;
            vm.root_temp(first);
            let out =
                vm.alloc(if value.is_some() { Data::Dict(vec![]) } else { Data::List(vec![]) })?;
            vm.root_temp(out);
            let parent = vm.env;
            let child_env = vm.child(scope, parent)?;
            vm.env = child_env;
            vm.run.active_envs.push(child_env);
            let result = vm.clause(first, clauses, element, value, out);
            vm.run.active_envs.pop();
            vm.env = parent;
            result.map(|()| out)
        })
    }
    fn clause(
        &mut self,
        source: Id,
        clauses: &[Clause],
        element: ExprId,
        value: Option<ExprId>,
        out: Id,
    ) -> Result<()> {
        let _depth = self.run.budget.enter()?;
        let (first, rest) = clauses.split_first().ok_or_else(invalid)?;
        self.for_each_iter(source, (), |vm, index, v| {
            vm.run.budget.step()?;
            let captured = vm.capture_iteration(index)?;
            vm.assign(first.target, v, None, vm.ast.expression(first.target).head.span, captured)?;
            let result = (|| -> Result<()> {
                for &filter in &first.filters {
                    let test = vm.expr(filter)?;
                    if !vm.truth(test)? {
                        return Ok(());
                    }
                }
                if let Some(next) = rest.first() {
                    let seq = vm.expr(next.iter)?;
                    vm.clause(seq, rest, element, value, out)?;
                } else if let Some(expr) = value {
                    vm.dict_entry(out, element, expr, false)?;
                } else {
                    let item = vm.expr(element)?;
                    vm.append(out, item)?;
                }
                Ok(())
            })();
            if captured && let Some(q) = &mut vm.run.job.query {
                q.end_iteration();
            }
            result?;
            Ok(std::ops::ControlFlow::Continue(()))
        })
    }

    pub(super) fn repeat(&mut self, seq: Id, n: Id) -> Result<Id> {
        let bytes = match self.data(seq) {
            Data::Str(s) => s.len() as u64,
            Data::Bytes(s) => s.len() as u64,
            Data::Pair(_) => 16,
            Data::Tuple(v) | Data::List(v) => v.len() as u64 * 8,
            _ => return Err(invalid()),
        };
        let times = if bytes == 0 { 0 } else { self.count(n)?.max(0).unsigned_abs() };
        self.run.budget.reserve(bytes.checked_mul(times).ok_or_else(|| limit("memory"))?)?;
        let data = match self.data(seq) {
            Data::Str(s) => Data::Str(join_text(s, times, "")?),
            Data::Bytes(s) => Data::Bytes(join(s, times, &[])?),
            Data::Pair(v) => Data::tuple_from_vec(join(v, times, &[])?),
            Data::Tuple(v) => Data::tuple_from_vec(join(v, times, &[])?),
            Data::List(v) => Data::List(join(v, times, &[])?),
            _ => return Err(invalid()),
        };
        self.copy_tag(seq, data)
    }

    pub(super) fn copy_tag(&mut self, from: Id, data: Data) -> Result<Id> {
        let out = self.alloc(data)?;
        self.run.objects[out].tag = self.run.objects[from].tag.clone();
        Ok(out)
    }

    pub(super) fn slice(
        &mut self,
        seq: Id,
        lo: Option<ExprId>,
        hi: Option<ExprId>,
        stride: Option<ExprId>,
    ) -> Result<Id> {
        // Evaluate the bounds before validating operand types.
        self.with_roots(|vm| {
            vm.root_temp(seq);
            let lo = lo.map(|x| vm.expr(x)).transpose()?;
            if let Some(id) = lo {
                vm.root_temp(id);
            }
            let hi = hi.map(|x| vm.expr(x)).transpose()?;
            if let Some(id) = hi {
                vm.root_temp(id);
            }
            let stride = stride.map(|x| vm.expr(x)).transpose()?;
            if let Some(id) = stride {
                vm.root_temp(id);
            }
            vm.slice_eval(seq, lo, hi, stride)
        })
    }

    fn slice_eval(
        &mut self,
        seq: Id,
        lo: Option<Id>,
        hi: Option<Id>,
        stride: Option<Id>,
    ) -> Result<Id> {
        let bound = |x: Option<Id>| {
            x.filter(|&id| !matches!(self.data(id), Data::None))
                .map(|id| self.integer(id))
                .transpose()
        };
        let lo = bound(lo)?;
        let hi = bound(hi)?;
        let stride = bound(stride)?.unwrap_or(Num::ONE);
        if stride.is_zero() {
            return Err(value_error());
        }
        let n = match self.data(seq) {
            Data::Range(r) => r.len.clone(),
            Data::List(_) | Data::Pair(_) | Data::Tuple(_) | Data::Bytes(_) | Data::Str(_) => {
                Num::from(self.data(seq).length().ok_or_else(invalid)? as u64)
            }
            _ => return Err(invalid()),
        };
        let back = stride.is_negative();
        let lower = if back { Num::from(-1) } else { Num::ZERO };
        let upper = n.add(&lower);
        let clip = |x: Option<Num>, start: bool| {
            if let Some(x) = x {
                let x = if x.is_negative() { x.add(&n) } else { x };
                x.clamp(lower.clone(), upper.clone())
            } else if start == back {
                upper.clone()
            } else {
                lower.clone()
            }
        };
        let first = clip(lo, true);
        let stop = clip(hi, false);
        if let Data::Range(r) = self.data(seq) {
            return self.range(
                r.start.add(&r.step.mul(&first)),
                r.start.add(&r.step.mul(&stop)),
                r.step.mul(&stride),
            );
        }
        let len =
            stop.sub(&first).div(&stride)?.ceil().max(Num::ZERO).to_i64().ok_or_else(bounds)?;
        self.run.budget.reserve(len.unsigned_abs() * 16)?;
        let mut i = first.to_i64().ok_or_else(bounds)?;
        let delta = stride.to_i64().unwrap_or(0);
        let mut indices = Vec::new();
        for _ in 0..len {
            indices.push(usize::try_from(i).map_err(|_| bounds())?);
            i = i.saturating_add(delta);
        }
        if let Data::Str(s) = self.data(seq) {
            self.run.budget.reserve(4 * s.len() as u64)?;
        }
        let data = match self.data(seq) {
            Data::List(v) => Data::List(indices.iter().map(|&i| v[i]).collect()),
            Data::Pair(v) => Data::tuple_from_vec(indices.iter().map(|&i| v[i]).collect()),
            Data::Tuple(v) => Data::tuple_from_vec(indices.iter().map(|&i| v[i]).collect()),
            Data::Bytes(v) => Data::Bytes(indices.iter().map(|&i| v[i]).collect()),
            Data::Str(s) => {
                let chars: Vec<_> = s.chars().collect();
                Data::Str(indices.iter().map(|&i| chars[i]).collect())
            }
            _ => return Err(invalid()),
        };
        self.copy_tag(seq, data)
    }
}
