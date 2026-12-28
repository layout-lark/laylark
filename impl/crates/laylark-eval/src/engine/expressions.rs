use super::*;
use laylark_num::Num;
use laylark_syntax::Reference;
use laylark_syntax::StringPart;

impl Engine<'_, '_> {
    pub(super) fn expr(&mut self, id: ExprId) -> Result<Id> {
        self.expr_mode(id, false)
    }

    pub(super) fn expr_discard(&mut self, id: ExprId) -> Result<()> {
        self.expr_mode(id, true).map(|_| ())
    }

    fn is_ephemeral_expr(&self, id: ExprId) -> bool {
        match &self.ast.expression(id).kind {
            Expr::None
            | Expr::Bool(_)
            | Expr::Number(_)
            | Expr::String(_)
            | Expr::Bytes(_)
            | Expr::Name(_) => true,
            Expr::Group(x) | Expr::Unary(_, x) => self.is_ephemeral_expr(*x),
            Expr::Binary(op, a, b) => {
                matches!(*op, "+" | "-" | "*" | "/" | "//")
                    && self.is_ephemeral_expr(*a)
                    && self.is_ephemeral_expr(*b)
            }
            Expr::Tuple(xs) => xs.iter().all(|&x| self.is_ephemeral_expr(x)),
            Expr::Call { function, args } => {
                let func_id = ungroup_id(self.ast, *function);
                let Expr::Name(n) = &self.ast.expression(func_id).kind else {
                    return false;
                };
                if !matches!(
                    self.resolution.tree(self.tree).reference(func_id),
                    Some(Reference::Predeclared(_))
                ) || n.text(self.cst) != "box"
                {
                    return false;
                }
                args.iter().all(|a| match a {
                    Argument::Positional(x) | Argument::Named(_, x) => self.is_ephemeral_expr(*x),
                    Argument::Star(_) | Argument::DoubleStar(_) => false,
                })
            }
            _ => false,
        }
    }

    fn expr_mode(&mut self, id: ExprId, discard: bool) -> Result<Id> {
        let node = self.ast.expression(id);
        let _depth = self.run.budget.enter().map_err(|e| e.at(|| self.location(node.head.span)))?;
        let previous = std::mem::replace(&mut self.current, node.head.span);
        let result = if let Expr::Call { function, args } = &node.kind {
            let callee = self.expr(*function)?;
            let ephemeral = discard
                && !self.run.job.recording
                && self.run.job.query.is_none()
                && matches!(self.data(callee), Data::Builtin(n) if n.as_ref() == "place")
                && args.iter().all(|a| match a {
                    Argument::Positional(x) | Argument::Named(_, x) => self.is_ephemeral_expr(*x),
                    Argument::Star(_) | Argument::DoubleStar(_) => false,
                });
            let (mark, epoch) = if ephemeral {
                (self.run.objects.len(), self.run.intern_epoch)
            } else {
                (0, 0)
            };
            let res = self.call_expr_mode(callee, args, node.head.span, discard);
            if ephemeral
                && let Ok(ret) = res
                && self.run.intern_epoch == epoch
                && ret < mark
            {
                self.run.objects.truncate(mark);
            }
            res
        } else {
            self.evaluate(id, &node.kind, node.head.span)
        };
        self.current = previous;
        result.map_err(|e| e.at(|| self.location(node.head.span)))
    }

    fn intern_unit(&mut self, slot: usize, make: impl FnOnce() -> Result<Num>) -> Result<Id> {
        if let Some(id) = self.run.intern.units[slot] {
            return Ok(id);
        }
        let id = self.alloc(Data::Num(make()?))?;
        self.run.objects[id].frozen = true;
        self.run.intern.units[slot] = Some(id);
        self.run.intern_epoch = self.run.intern_epoch.wrapping_add(1);
        Ok(id)
    }

    // Both forms evaluate the value before testing the key. Failure at
    // insertion belongs to the key expression (§3.6.3, dict-04).
    pub(super) fn dict_entry(
        &mut self,
        dict: Id,
        key: ExprId,
        value: ExprId,
        literal: bool,
    ) -> Result<()> {
        let k = self.expr(key)?;
        let v = self.expr(value)?;
        self.insert(dict, k, v, literal).map_err(|e| {
            e.at(|| {
                let mut x = key;
                while let Expr::Group(inner) = self.ast.expression(x).kind {
                    x = inner;
                }
                self.location(self.ast.expression(x).head.span)
            })
        })
    }

    pub(super) fn get_attr(&mut self, base: Id, name: &str) -> Result<Id> {
        match self.data(base) {
            Data::Domain(d) => self.domain_attr(base, d.clone(), name),
            Data::Class(_) => self.class_read(base, name),
            v if Self::has_method(v.kind(), name) => self.alloc(Data::Method(base, name.into())),
            Data::Dict(_) => Err(invalid()),
            v => Err(error(codes::E2_11, format!("{} has no attribute {name}", v.kind()))),
        }
    }

    fn evaluate(&mut self, id: ExprId, node: &Expr, _span: Span) -> Result<Id> {
        let data = match node {
            Expr::Name(name) => {
                let name = name.text(self.cst);
                let predeclared_id = match self.resolution.tree(self.tree).reference(id) {
                    Some(Reference::Local(slot)) if self.tree == TreeId::MODULE => {
                        debug_assert_eq!(
                            self.resolution.tree(self.tree).name_scope(id),
                            Some(self.run.envs[self.env].scope)
                        );
                        return self.run.envs[self.env].slots[slot.index()].ok_or_else(|| {
                            error(codes::E3_2, format!("{name} used before assignment"))
                        });
                    }
                    Some(Reference::Module(slot)) => {
                        let module_env = self.run.envs[self.env].module_env;
                        return self.run.envs[module_env].slots[slot.index()].ok_or_else(|| {
                            error(codes::E3_2, format!("{name} used before assignment"))
                        });
                    }
                    Some(Reference::Captured(cap)) if self.tree == TreeId::MODULE => {
                        return self.lookup_captured(cap, name);
                    }
                    Some(Reference::Class(access)) => {
                        if let Some(v) = self.class_local(access, name)? {
                            return Ok(v);
                        }
                        None
                    }
                    Some(Reference::Predeclared(pid)) => {
                        if self.tree == TreeId::MODULE
                            && let Some(cached) =
                                self.run.predeclared_cache[self.program.module_id][pid.index()]
                        {
                            return Ok(cached);
                        }
                        Some(pid)
                    }
                    _ => return self.lookup(id, name),
                };
                if self.in_data_root
                    && !matches!(
                        name,
                        "um" | "nm"
                            | "mm"
                            | "num"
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
                            | "NoneType"
                    )
                {
                    return Err(error(
                        codes::E4_10,
                        format!(
                            "data root '{}' forbids '{}': only pure data definitions and exact numeric expressions are allowed",
                            self.program.source.root.0, name
                        ),
                    ));
                }
                let resolved = match name {
                    "DBU" | "GRID" if self.run.job.grid.is_some() => {
                        return self.alloc(Data::Num(self.unit(name)?));
                    }
                    "DBU" | "GRID" => {
                        return Err(error(
                            codes::E3_11,
                            "cannot read DBU/GRID during module loading",
                        ));
                    }
                    "BaseTech" => self.base_tech()?,
                    "um" => self.intern_unit(0, || Ok(Num::ONE))?,
                    "nm" => self.intern_unit(1, || Ok(Num::ratio(1, 1000)?))?,
                    "mm" => self.intern_unit(2, || Ok(Num::from(1000)))?,
                    "sel" if self.run.job.enabled => return self.domain(Domain::Sel),
                    "sel" => return Err(EvalError::NotImplemented("selection namespace")),
                    _ if name.starts_with(char::is_uppercase) => {
                        if let Some(&cached) = self.run.intern.types.get(name) {
                            cached
                        } else {
                            self.alloc(Data::Type(Arc::from(name)))?
                        }
                    }
                    _ => {
                        if let Some(&cached) = self.run.intern.builtins.get(name) {
                            cached
                        } else {
                            self.alloc(Data::Builtin(Arc::from(name)))?
                        }
                    }
                };
                if self.tree == TreeId::MODULE
                    && let Some(pid) = predeclared_id
                {
                    self.run.predeclared_cache[self.program.module_id][pid.index()] =
                        Some(resolved);
                    self.run.intern_epoch = self.run.intern_epoch.wrapping_add(1);
                }
                return Ok(resolved);
            }
            Expr::None => Data::None,
            Expr::Bool(b) => Data::Bool(*b),
            Expr::Number(n) => {
                let cache_slot = if self.tree == TreeId::MODULE {
                    self.program.lit_slot(self.ast.expression(id).head.first_token)
                } else {
                    None
                };
                if let Some(slot) = cache_slot
                    && let Some((is_int, value)) = &self.run.lit_cache[self.program.module_id][slot]
                {
                    let data = if *is_int {
                        Data::Int(value.clone())
                    } else {
                        Data::Num(value.clone())
                    };
                    return self.alloc(data);
                }
                let value = n.value(self.cst, self.run.budget.limits.number_bits)?;
                let is_int = n.is_int_literal(self.cst);
                if let Some(slot) = cache_slot {
                    self.run.lit_cache[self.program.module_id][slot] = Some((is_int, value.clone()));
                }
                let data = if is_int { Data::Int(value) } else { Data::Num(value) };
                return self.alloc(data);
            }
            Expr::String(s) => Data::Str(s.to_string()),
            Expr::Bytes(b) => Data::Bytes(b.to_vec()),
            Expr::Group(x) => return self.expr(*x),
            Expr::Tuple(items) | Expr::List(items) => {
                self.run.budget.reserve(items.len() as u64 * 8)?;
                let values = items.iter().map(|&x| self.expr(x)).collect::<Result<Vec<_>>>()?;
                if matches!(node, Expr::Tuple(_)) {
                    Data::Tuple(values)
                } else {
                    Data::List(values)
                }
            }
            Expr::Dict(entries) => {
                let dict = self.alloc(Data::Dict(Vec::new()))?;
                for &(key, value) in entries {
                    let key = key.ok_or(EvalError::NotImplemented("dictionary expansion"))?;
                    self.dict_entry(dict, key, value, true)?;
                }
                return Ok(dict);
            }
            Expr::Unary(op, x) => {
                let x = self.expr(*x)?;
                match (*op, self.data(x)) {
                    ("not", _) => Data::Bool(!self.truth(x)?),
                    ("+", Data::Int(_) | Data::Num(_)) => return Ok(x),
                    ("-", Data::Int(n)) => Data::Int(n.neg()),
                    ("-", Data::Num(n)) => Data::Num(n.neg()),
                    ("~", Data::Int(n)) => Data::Int(n.bit_not()?),
                    _ => return Err(error(codes::E2_2, "invalid unary operand")),
                }
            }
            Expr::Binary(op, a, b) => {
                let left = self.expr(*a)?;
                let right = self.expr(*b)?;
                return self.binary(op, left, right);
            }
            Expr::Logic(op, items) => {
                let mut iter = items.iter();
                let first = iter.next().ok_or(EvalError::Internal("empty logic expression"))?;
                let mut value = self.expr(*first)?;
                for &x in iter {
                    if self.truth(value)? == (*op == "or") {
                        break;
                    }
                    value = self.expr(x)?;
                }
                return Ok(value);
            }
            Expr::Compare(x, tests) => {
                let left = self.expr(*x)?;
                let [(op, right)] = tests.as_ref() else {
                    return Err(EvalError::Internal("comparison chain"));
                };
                let right = self.expr(*right)?;
                Data::Bool(self.compare(op, left, right)?)
            }
            Expr::Conditional { test, then, otherwise } => {
                let test = self.expr(*test)?;
                let branch = if self.truth(test)? { *then } else { *otherwise };
                return self.expr(branch);
            }

            Expr::Subscript(base, key) => {
                let base_value = self.expr(*base)?;
                if let Expr::Slice(a, b, c) = self.ast.expression(*key).kind {
                    return self.slice(base_value, a, b, c);
                }
                if let Expr::Name(name) = ungroup(self.ast, *base)
                    && matches!(name.text(self.cst), "list" | "tuple" | "dict" | "set")
                    && matches!(self.data(base_value), Data::Builtin(s) if s.as_ref() == name.text(self.cst))
                {
                    let t = self.type_expr(id, false, true)?;
                    Data::Constructor(t)
                } else {
                    let key = self.expr(*key)?;
                    return self.read(base_value, key);
                }
            }
            Expr::Attribute(base, name) => {
                let base = self.expr(*base)?;
                return self.get_attr(base, name.text(self.cst));
            }
            Expr::Lambda(params, _) => {
                return self.function("lambda", Body::Lambda(id), params, None);
            }
            Expr::Comprehension { element, value, clauses } => {
                return self.comprehension(id, *element, *value, clauses);
            }
            Expr::Formatted(parts) => {
                let mut s = String::new();
                for part in parts.iter() {
                    match part {
                        StringPart::Text(text) => s.push_str(text),
                        StringPart::Field(x) => {
                            let id = self.expr(*x)?;
                            s.push_str(&self.display(id, false)?);
                        }
                    }
                }
                Data::Str(s)
            }
            _ => return Err(EvalError::NotImplemented("expression")),
        };
        self.alloc(data)
    }
}
