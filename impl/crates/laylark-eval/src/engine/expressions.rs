use super::*;
use laylark_num::Num;
use laylark_syntax::Reference;
use laylark_syntax::StringPart;

impl Engine<'_, '_> {
    pub(super) fn expr(&mut self, id: ExprId) -> Result<Id> {
        let node = self.ast.expression(id);
        let _depth = self.run.budget.enter().map_err(|e| e.at(|| self.location(node.head.span)))?;
        let previous = std::mem::replace(&mut self.current, node.head.span);
        let result = if let Expr::Call { function, args } = &node.kind {
            let callee = self.expr(*function)?;
            self.call_expr(callee, args, node.head.span)
        } else {
            self.evaluate(id, &node.kind, node.head.span)
        };
        self.current = previous;
        result.map_err(|e| e.at(|| self.location(node.head.span)))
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
                match self.resolution.tree(self.tree).reference(id) {
                    Some(Reference::Class(access)) => {
                        if let Some(v) = self.class_local(access, name)? {
                            return Ok(v);
                        }
                    }
                    Some(Reference::Predeclared(_)) => {}
                    _ => return self.lookup(id, name),
                }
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
                match name {
                    "DBU" | "GRID" if self.run.job.grid.is_some() => Data::Num(self.unit(name)?),
                    "DBU" | "GRID" => {
                        return Err(error(
                            codes::E3_11,
                            "cannot read DBU/GRID during module loading",
                        ));
                    }
                    "BaseTech" => return self.base_tech(),
                    "um" => Data::Num(Num::ONE),
                    "nm" => Data::Num(Num::ratio(1, 1000)?),
                    "mm" => Data::Num(Num::from(1000)),
                    "sel" if self.run.job.enabled => return self.domain(Domain::Sel),
                    "sel" => return Err(EvalError::NotImplemented("selection namespace")),
                    _ if name.starts_with(char::is_uppercase) => Data::Type(name.into()),
                    _ => Data::Builtin(name.into()),
                }
            }
            Expr::None => Data::None,
            Expr::Bool(b) => Data::Bool(*b),
            Expr::Number(n) => {
                let value = n.value(self.cst, self.run.budget.limits.number_bits)?;
                if n.is_int_literal(self.cst) { Data::Int(value) } else { Data::Num(value) }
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
                    && matches!(self.data(base_value),Data::Builtin(s) if s==name.text(self.cst))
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
