//! Static type expressions and write-time container contracts (§2.4.6).
use super::*;
use laylark_syntax::{DirectContainer, Reference, TypeReference};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ty {
    Simple(String),
    Class(Id),
    Generic(&'static str, Arc<[Ty]>),
    Variadic(Arc<Ty>),
    Union(Arc<[Ty]>),
}
impl Ty {
    pub(super) fn variadic(self) -> Self {
        Self::Variadic(Arc::new(self))
    }
    pub(super) fn keywords(self) -> Self {
        Self::Generic("dict", Arc::new([Self::Simple("string".into()), self]))
    }
    pub(super) fn kind(&self) -> &str {
        match self {
            Self::Simple(n) => match n.as_str() {
                "LayerMap" => "layer_map",
                "Layer" => "layer",
                "DerivedLayer" => "derived_layer",
                "Box" => "box",
                "Polygon" => "polygon",
                "Path" => "path",
                "Region" => "region",
                "Text" => "text",
                "Structure" => "structure",
                "Pin" => "pin",
                "Placement" => "placement",
                "RecordShape" => "record_shape",
                "NetlistView" => "netlist_view",
                "Connectivity" => "connectivity",
                _ => n,
            },
            Self::Class(_) => "class",
            Self::Generic(n, _) => n,
            Self::Variadic(_) => "tuple",
            Self::Union(_) => "union",
        }
    }
}

impl Engine<'_, '_> {
    pub(super) fn annotation(&self, id: ExprId) -> Result<Ty> {
        self.type_expr(id, false, false)
            .map_err(|e| e.at(|| self.location(self.ast.expression(id).head.span)))
    }
    pub(super) fn type_expr(&self, id: ExprId, element: bool, lexical: bool) -> Result<Ty> {
        let _depth = self.run.budget.enter()?;
        let child = |x| self.type_expr(x, true, lexical);
        match &self.ast.expression(id).kind {
            Expr::Group(x) => self.type_expr(*x, element, lexical),
            Expr::None => Ok(Ty::Simple("NoneType".into())),
            Expr::Name(_) | Expr::Attribute(..) => self.named_type(id, lexical),
            Expr::Binary("|", a, b) if !element => {
                let mut union = Vec::new();
                for part in [*a, *b] {
                    let ty = self.type_expr(part, false, lexical)?;
                    let choices = match &ty {
                        Ty::Union(ts) => ts.as_ref(),
                        _ => std::slice::from_ref(&ty),
                    };
                    for t in choices {
                        if !union.contains(t) {
                            union.push(t.clone());
                        }
                    }
                }
                Ok(Ty::Union(union.into()))
            }
            Expr::Subscript(base, index) => {
                let Expr::Name(n) = ungroup(self.ast, *base) else { return Err(invalid()) };
                let slots = match ungroup(self.ast, *index) {
                    Expr::Tuple(xs) => xs.as_ref(),
                    _ => std::slice::from_ref(index),
                };
                let name = match (n.text(self.cst), slots.len()) {
                    ("list", 1) => "list",
                    ("set", 1) => "set",
                    ("dict", 2) => "dict",
                    ("tuple", 2) if self.ast.is_ellipsis(slots[1]) => {
                        return Ok(child(slots[0])?.variadic());
                    }
                    ("tuple", _) => "tuple",
                    _ => return Err(invalid()),
                };
                let args = slots.iter().map(|&x| child(x)).collect::<Result<Vec<_>>>()?;
                Ok(Ty::Generic(name, args.into()))
            }
            _ => Err(invalid_msg("invalid type annotation")),
        }
    }

    fn named_type(&self, mut id: ExprId, lexical: bool) -> Result<Ty> {
        let mut attrs = Vec::new();
        let name = loop {
            match &self.ast.expression(id).kind {
                Expr::Group(x) => id = *x,
                Expr::Name(n) => break n.text(self.cst),
                Expr::Attribute(base, n) => {
                    attrs.push(n.text(self.cst));
                    id = *base;
                }
                _ => return Err(invalid()),
            }
        };
        // Static type names have a separate resolver plan. A class sees
        // itself in its annotations, before its module slot is assigned.
        let root = if lexical {
            match self.resolution.tree(self.tree).reference(id) {
                Some(Reference::Predeclared(_)) => None,
                Some(Reference::Class(a)) => self.class_local(a, name)?,
                _ => Some(self.lookup(id, name)?),
            }
        } else {
            let current = self.run.envs[self.env]
                .class
                .filter(|&v| matches!(self.data(v), Data::Class(c) if c.name == name));
            match self.resolution.type_reference(id) {
                Some(TypeReference::Class(a))
                    if current.is_none()
                        || self.run.envs[self.env].slots
                            [self.resolution.class_accesses[a.index()].slot.slot.index()]
                        .is_some() =>
                {
                    self.class_local(a, name)?
                }
                Some(TypeReference::Class(_) | TypeReference::Module(_)) => Some(match current {
                    Some(v) => v,
                    None => self.module_slot(name)?,
                }),
                Some(TypeReference::Predeclared(_)) => None,
                None => return Err(invalid()),
            }
        };
        let mut v = match root {
            Some(v) => v,
            None if name == "BaseTech" => self.base_tech()?,
            None => {
                let t = match name {
                    "DBU" | "GRID" => {
                        return Err(error(
                            codes::E3_11,
                            "cannot read DBU/GRID during module loading",
                        ));
                    }
                    "sel" if self.run.job.enabled => {
                        return Err(
                            if attrs.is_empty()
                                || attrs.len() == 1 && assertions::selector(attrs[0]).is_some()
                            {
                                invalid()
                            } else {
                                error(codes::E2_11, "missing selection member")
                            },
                        );
                    }
                    "sel" => return Err(EvalError::NotImplemented("selection namespace")),
                    _ if !attrs.is_empty() => {
                        return Err(error(codes::E2_11, "missing type member"));
                    }
                    "str" => "string",
                    "bool" | "int" | "num" | "bytes" | "list" | "dict" | "set" | "tuple"
                    | "range" => name,
                    _ if name.starts_with(char::is_uppercase) => name,
                    _ => return Err(invalid()),
                };
                return Ok(Ty::Simple(t.into()));
            }
        };
        while let Some(attr) = attrs.pop() {
            v = match self.data(v) {
                Data::Class(_) => self.class_type_member(v, attr)?,
                // Match get_attr without allocating a bound method. A method
                // is not a type and has no attributes for the next segment.
                v if Self::has_method(v.kind(), attr) => {
                    return Err(if attrs.is_empty() {
                        invalid()
                    } else {
                        error(codes::E2_11, "missing method member")
                    });
                }
                Data::Dict(_) => return Err(invalid()),
                _ => return Err(error(codes::E2_11, "missing type member")),
            };
        }
        match self.data(v) {
            Data::Type(t) => Ok(Ty::Simple(t.to_string())),
            Data::Class(_) => Ok(Ty::Class(v)),
            _ => Err(invalid_msg(format!(
                "expected type annotation, got {}",
                type_name(self.data(v).kind())
            ))),
        }
    }

    pub(super) fn type_text(&self, ty: &Ty) -> String {
        Self::type_spelling(ty, &|id| self.class(id).name.clone())
    }
    pub(super) fn type_spelling(ty: &Ty, class: &dyn Fn(Id) -> String) -> String {
        let join = |ts: &[Ty], sep| {
            ts.iter().map(|t| Self::type_spelling(t, class)).collect::<Vec<_>>().join(sep)
        };
        match ty {
            Ty::Simple(n) => match n.as_str() {
                "string" => "str",
                "NoneType" => "None",
                _ => n,
            }
            .into(),
            Ty::Class(id) => class(*id),
            Ty::Generic("tuple", ts) if ts.is_empty() => "tuple[()]".into(),
            Ty::Generic(name, ts) => format!("{name}[{}]", join(ts, ", ")),
            Ty::Variadic(t) => format!("tuple[{}, ...]", Self::type_spelling(t, class)),
            Ty::Union(ts) => join(ts, " | "),
        }
    }

    pub(super) fn element(&mut self, container: Id, index: usize, v: Id) -> Result<Id> {
        if let Some(tag) = self.run.objects[container].tag.clone()
            && let Ty::Generic(_, args) = tag.as_ref()
        {
            self.check_type(&args[index], v, None)
        } else {
            Ok(v)
        }
    }

    pub(super) fn check_type(&mut self, t: &Ty, id: Id, source: Option<ExprId>) -> Result<Id> {
        let _depth = self.run.budget.enter()?;
        let kind = self.data(id).kind();
        if let Ty::Union(options) = t {
            for choice in options.iter().filter(|t| {
                t.kind() == kind
                    || t.kind() == "Shape"
                    || kind == "tech" && matches!(t, Ty::Class(_))
            }) {
                match self.check_type(choice, id, source) {
                    Err(EvalError::Diagnostic(d))
                        if d.code == laylark_diag::Code::Error(codes::E2_2) =>
                    {
                        continue;
                    }
                    other => return other,
                }
            }
            if kind == "int" && options.iter().any(|t| t.kind() == "num") {
                return self.alloc(Data::Num(self.number(id)?));
            }
            let expected = self.type_text(t);
            return Err(invalid_msg(format!("expected {expected}, got {}", type_name(kind))));
        }
        if kind == "int" && t.kind() == "num" {
            return self.alloc(Data::Num(self.number(id)?));
        }
        if t.kind() == "Shape" && matches!(kind, "box" | "polygon" | "path" | "region" | "text") {
            return Ok(id);
        }
        if let Ty::Class(base) = t {
            return if self.satisfies(id, *base) {
                Ok(id)
            } else {
                let expected = self.type_text(t);
                Err(invalid_msg(format!("expected {expected}, got {}", type_name(kind))))
            };
        }
        if kind != t.kind() {
            let expected = self.type_text(t);
            return Err(invalid_msg(format!("expected {expected}, got {}", type_name(kind))));
        }
        if matches!(t, Ty::Simple(_)) || self.run.objects[id].tag.as_deref() == Some(t) {
            return Ok(id);
        }
        let direct = source.and_then(|x| self.ast.direct_container(x));
        match self.data(id) {
            v if v.seq_slice().is_some() => {
                let xs = v.seq_slice().expect("seq");
                let tuple = kind == "tuple";
                if !tuple
                    && !matches!(
                        direct,
                        Some(DirectContainer::List(_) | DirectContainer::ListComprehension { .. })
                    )
                {
                    let expected = self.type_text(t);
                    return Err(invalid_msg(format!(
                        "expected {expected}, got untagged {}",
                        type_name(kind)
                    )));
                }
                let len = xs.len();
                if tuple
                    && let Ty::Generic(_, args) = t
                    && args.len() != len
                {
                    let expected = self.type_text(t);
                    return Err(invalid_msg(format!(
                        "expected {expected}, got tuple of length {len}"
                    )));
                }
                self.run.budget.reserve(len as u64 * 16)?;
                let mut out = Vec::with_capacity(len);
                for i in 0..len {
                    let Some(v) = self.data(id).seq_slice() else {
                        return Err(invalid());
                    };
                    let item = v[i];
                    let child = match direct {
                        Some(DirectContainer::List(xs) | DirectContainer::Tuple(xs)) => {
                            xs.get(i).copied()
                        }
                        Some(DirectContainer::ListComprehension { element }) => Some(element),
                        _ => None,
                    };
                    let slot = match t {
                        Ty::Variadic(t) => t.as_ref(),
                        Ty::Generic(_, ts) => &ts[if tuple { i } else { 0 }],
                        _ => return Err(invalid()),
                    };
                    out.push(self.check_type(slot, item, child)?);
                }
                let result =
                    self.alloc(if tuple { Data::tuple_from_vec(out) } else { Data::List(out) })?;
                if !tuple {
                    self.run.objects[result].tag = Some(Arc::new(t.clone()));
                }
                Ok(result)
            }
            Data::Dict(entries) if direct.is_some() => {
                let len = entries.len();
                let Ty::Generic(_, types) = t else { return Err(invalid()) };
                let out = self.alloc(Data::Dict(Vec::new()))?;
                for i in 0..len {
                    let Data::Dict(xs) = self.data(id) else { return Err(invalid()) };
                    let (k, v) = xs[i];
                    let (ks, vs) = match direct {
                        Some(DirectContainer::Dict(xs)) => (xs[i].0, Some(xs[i].1)),
                        Some(DirectContainer::DictComprehension { key, value }) => {
                            (Some(key), Some(value))
                        }
                        _ => return Err(invalid()),
                    };
                    let k = self.check_type(&types[0], k, ks)?;
                    let v = self.check_type(&types[1], v, vs)?;
                    self.insert(out, k, v, false)?;
                }
                self.run.objects[out].tag = Some(Arc::new(t.clone()));
                Ok(out)
            }
            _ => {
                let expected = self.type_text(t);
                Err(invalid_msg(format!("expected {expected}, got {}", type_name(kind))))
            }
        }
    }
    pub(super) fn construct(&mut self, t: &Ty, input: Option<Id>) -> Result<Id> {
        if t.kind() == "tuple" {
            let items = if let Some(id) = input { self.items(id)? } else { vec![] };
            let tuple = self.alloc(Data::tuple_from_vec(items))?;
            return self.check_type(t, tuple, None);
        }
        let id = self.alloc(match t.kind() {
            "list" => Data::List(vec![]),
            "set" => Data::Set(vec![]),
            "dict" => Data::Dict(vec![]),
            _ => return Err(invalid()),
        })?;
        if matches!(t, Ty::Generic(..)) {
            self.run.objects[id].tag = Some(Arc::new(t.clone()));
        }
        if let Some(input) = input {
            if t.kind() == "dict" {
                self.update_dict(id, Some(input), &[])?;
            } else {
                for item in self.items(input)? {
                    if t.kind() == "set" {
                        self.add_set(id, item)?;
                    } else {
                        self.append(id, item)?;
                    }
                }
            }
        }
        Ok(id)
    }
}
