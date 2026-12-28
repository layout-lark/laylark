//! Non-owning edges let us freeze and drop cyclic graphs without recursion.
use laylark_num::Num;
use std::collections::BTreeMap;

pub(crate) type Id = usize;
pub(crate) type Bindings = BTreeMap<String, Id>;

#[derive(Debug)]
pub(crate) enum Data {
    None,
    Bool(bool),
    Int(Num),
    Num(Num),
    Str(String),
    Bytes(Vec<u8>),
    Tuple(Vec<Id>),
    List(Vec<Id>),
    Dict(Vec<(Id, Id)>),
    Function { name: String, defaults: Vec<Id>, closure: std::sync::Arc<crate::engine::Closure> },
    Range { start: Num, stop: Num, step: Num, len: Num },
    Set(Vec<Id>),
    Elems(Id, &'static str),
    Type(std::sync::Arc<str>),
    Constructor(crate::engine::Ty),
    Builtin(std::sync::Arc<str>),
    Method(Id, String),
    Class(Box<crate::engine::Class>),
    Bound { receiver: Id, raw: Id, member: String },
    Abstract,
    EmptyLayerMap,
    Domain(std::sync::Arc<crate::engine::domain::Domain>),
}

impl Data {
    // A saved method sees inherited contracts after finalization, but
    // remains attached to its original function after reassignment.
    pub(crate) fn bound_target(&self, objects: &[Object]) -> Option<(Id, Id)> {
        let Self::Bound { receiver, raw, member } = self else { return None };
        let Self::Class(c) = &objects[*receiver].data else { unreachable!("bound receiver") };
        let target = match c.resolved(objects, member) {
            Some((current, effective)) if current == *raw => effective,
            _ => *raw,
        };
        Some((*receiver, target))
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::None => "NoneType",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Num(_) => "num",
            Self::Str(_) => "string",
            Self::Bytes(_) => "bytes",
            Self::Tuple(_) => "tuple",
            Self::List(_) => "list",
            Self::Dict(_) => "dict",
            Self::Function { .. } | Self::Bound { .. } => "function",
            Self::Builtin(_) | Self::Method(..) => "builtin_function_or_method",
            Self::Set(_) => "set",
            Self::Elems(_, kind) => kind,
            Self::Range { .. } => "range",
            Self::Type(_) | Self::Constructor(_) => "type",
            Self::Class(_) => "class",
            Self::Abstract => unreachable!("placeholder read"),
            Self::EmptyLayerMap => "layer_map",
            Self::Domain(v) => v.kind(),
        }
    }

    pub(crate) fn number(&self) -> Option<&Num> {
        match self {
            Self::Int(x) | Self::Num(x) => Some(x),
            _ => None,
        }
    }

    pub(crate) fn length(&self) -> Option<usize> {
        Some(match self {
            Self::Str(s) => s.chars().count(),
            Self::Bytes(b) => b.len(),
            Self::Tuple(items) | Self::List(items) | Self::Set(items) => items.len(),
            Self::Dict(items) => items.len(),
            Self::EmptyLayerMap => 0,
            _ => return None,
        })
    }

    pub(crate) fn truth(&self) -> bool {
        match self {
            Self::None => false,
            Self::Bool(b) => *b,
            Self::Range { len, .. } => !len.is_zero(),
            Self::Int(x) | Self::Num(x) => !x.is_zero(),
            _ => self.length() != Some(0),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Object {
    pub(crate) data: Data,
    pub(crate) frozen: bool,
    pub(crate) iterators: u32,
    pub(crate) tag: Option<crate::engine::Ty>,
}

/// Read-only, shareable root of an evaluation.
#[derive(Debug)]
pub struct Module {
    pub(crate) identity: std::sync::Arc<()>,
    pub(crate) objects: Vec<Object>,
    pub(crate) globals: Bindings,
}

impl Module {
    /// All visible bindings, including file-local names, in deterministic name order.
    pub fn members(&self) -> impl Iterator<Item = (&str, Value<'_>)> {
        self.globals.iter().map(|(name, &id)| (name.as_str(), Value { module: self, id }))
    }
    pub fn get(&self, name: &str) -> Option<Value<'_>> {
        self.globals.get(name).map(|&id| Value { module: self, id })
    }
}

/// A borrowed value. Edges always point into this same evaluation.
#[derive(Clone, Copy)]
pub struct Value<'a> {
    pub(crate) module: &'a Module,
    pub(crate) id: Id,
}

impl<'a> Value<'a> {
    pub(crate) fn data(self) -> &'a Data {
        &self.module.objects[self.id].data
    }
    /// Nominal class identity within one evaluation.
    pub fn same_class(self, other: Value<'_>) -> bool {
        matches!(self.data(), Data::Class(_))
            && std::ptr::eq(self.module, other.module)
            && self.id == other.id
    }
    pub fn type_name(self) -> &'static str {
        self.data().kind()
    }
    pub fn is_frozen(self) -> bool {
        self.module.objects[self.id].frozen
    }
    pub fn as_number(self) -> Option<&'a Num> {
        self.data().number()
    }
    pub fn as_bool(self) -> Option<bool> {
        if let Data::Bool(b) = self.data() { Some(*b) } else { None }
    }
    pub fn as_str(self) -> Option<&'a str> {
        if let Data::Str(s) = self.data() { Some(s) } else { None }
    }
    pub fn as_bytes(self) -> Option<&'a [u8]> {
        if let Data::Bytes(b) = self.data() { Some(b) } else { None }
    }
    pub fn item(self, index: usize) -> Option<Self> {
        match self.data() {
            Data::List(ids) | Data::Tuple(ids) | Data::Set(ids) => {
                Some(Self { id: *ids.get(index)?, ..self })
            }
            _ => None,
        }
    }
    pub fn entry(self, index: usize) -> Option<(Self, Self)> {
        let Data::Dict(entries) = self.data() else { return None };
        let &(key, value) = entries.get(index)?;
        Some((Self { id: key, ..self }, Self { id: value, ..self }))
    }
    pub(crate) fn function(self) -> &'a Data {
        match self.data().bound_target(&self.module.objects) {
            Some((_, id)) => &self.module.objects[id].data,
            None => self.data(),
        }
    }
    pub fn function_name(self) -> Option<&'a str> {
        if let Data::Function { name, .. } = self.function() { Some(name) } else { None }
    }
    /// Inspect a finalized class member. Abstract
    /// placeholders are absent. Methods expose their effective signature.
    pub fn member(self, name: &str) -> Option<Self> {
        let id = match self.data() {
            Data::Class(c) => c.resolved(&self.module.objects, name)?.1,
            _ => return None,
        };
        Some(Self { id, ..self })
    }
    pub fn default_value(self, index: usize) -> Option<Self> {
        let Data::Function { defaults, .. } = self.function() else { return None };
        Some(Self { id: *defaults.get(index)?, ..self })
    }
}
