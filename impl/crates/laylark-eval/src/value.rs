//! Non-owning edges let us freeze and drop cyclic graphs without recursion.
use laylark_num::Num;
use std::collections::BTreeMap;

pub(crate) type Id = usize;
pub(crate) type Bindings = BTreeMap<String, Id>;

#[derive(Debug)]
pub(crate) struct FunctionData {
    pub(crate) name: String,
    pub(crate) defaults: Vec<Id>,
    pub(crate) closure: std::sync::Arc<crate::engine::Closure>,
}

#[derive(Debug)]
pub(crate) struct RangeData {
    pub(crate) start: Num,
    pub(crate) stop: Num,
    pub(crate) step: Num,
    pub(crate) len: Num,
}

#[derive(Debug)]
pub(crate) struct BoundData {
    pub(crate) receiver: Id,
    pub(crate) raw: Id,
    pub(crate) member: String,
}

#[derive(Debug)]
pub(crate) enum Data {
    None,
    Bool(bool),
    Int(Num),
    Num(Num),
    Str(String),
    Bytes(Vec<u8>),
    /// Inline 2-tuple (e.g. `(x, y)` points and `(p0, p1)` pairs) avoiding heap allocation.
    Pair([Id; 2]),
    Tuple(Vec<Id>),
    List(Vec<Id>),
    Dict(Vec<(Id, Id)>),
    Function(Box<FunctionData>),
    Range(Box<RangeData>),
    Set(Vec<Id>),
    Elems(Id, &'static str),
    Type(std::sync::Arc<str>),
    Constructor(Box<crate::engine::Ty>),
    Builtin(std::sync::Arc<str>),
    Method(Id, std::sync::Arc<str>),
    Class(Box<crate::engine::Class>),
    Bound(Box<BoundData>),
    Abstract,
    EmptyLayerMap,
    Domain(std::sync::Arc<crate::engine::domain::Domain>),
    /// Reclaimed GC slot linked into `Run::free_head`.
    Free {
        next: Option<Id>,
    },
}

impl Data {
    #[inline]
    pub(crate) fn pair(a: Id, b: Id) -> Self {
        Self::Pair([a, b])
    }

    #[inline]
    pub(crate) fn tuple_from_vec(items: Vec<Id>) -> Self {
        if items.len() == 2 { Self::Pair([items[0], items[1]]) } else { Self::Tuple(items) }
    }

    #[inline]
    pub(crate) fn tuple_slice(&self) -> Option<&[Id]> {
        match self {
            Self::Pair(pair) => Some(pair.as_slice()),
            Self::Tuple(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn seq_slice(&self) -> Option<&[Id]> {
        match self {
            Self::Pair(pair) => Some(pair.as_slice()),
            Self::Tuple(items) | Self::List(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn is_tuple(&self) -> bool {
        matches!(self, Self::Pair(_) | Self::Tuple(_))
    }

    // A saved method sees inherited contracts after finalization, but
    // remains attached to its original function after reassignment.
    pub(crate) fn bound_target(&self, objects: &[Object]) -> Option<(Id, Id)> {
        let Self::Bound(b) = self else { return None };
        let Self::Class(c) = &objects[b.receiver].data else { unreachable!("bound receiver") };
        let target = match c.resolved(objects, &b.member) {
            Some((current, effective)) if current == b.raw => effective,
            _ => b.raw,
        };
        Some((b.receiver, target))
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::None => "NoneType",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Num(_) => "num",
            Self::Str(_) => "string",
            Self::Bytes(_) => "bytes",
            Self::Pair(_) | Self::Tuple(_) => "tuple",
            Self::List(_) => "list",
            Self::Dict(_) => "dict",
            Self::Function(_) | Self::Bound(_) => "function",
            Self::Builtin(_) | Self::Method(..) => "builtin_function_or_method",
            Self::Set(_) => "set",
            Self::Elems(_, kind) => kind,
            Self::Range(_) => "range",
            Self::Type(_) | Self::Constructor(_) => "type",
            Self::Class(_) => "class",
            Self::Abstract => unreachable!("placeholder read"),
            Self::EmptyLayerMap => "layer_map",
            Self::Domain(v) => v.kind(),
            Self::Free { .. } => "free",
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
            Self::Pair(_) => 2,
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
            Self::Range(r) => !r.len.is_zero(),
            Self::Int(x) | Self::Num(x) => !x.is_zero(),
            _ => self.length() != Some(0),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Object {
    pub(crate) data: Data,
    pub(crate) tag: Option<std::sync::Arc<crate::engine::Ty>>,
    pub(crate) iterators: u32,
    pub(crate) frozen: bool,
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
            Data::Pair(ids) => Some(Self { id: *ids.get(index)?, ..self }),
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
        if let Data::Function(f) = self.function() { Some(&f.name) } else { None }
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
        let Data::Function(f) = self.function() else { return None };
        Some(Self { id: *f.defaults.get(index)?, ..self })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_object_data_and_domain_sizes_stay_compact() {
        let data_size = std::mem::size_of::<Data>();
        let object_size = std::mem::size_of::<Object>();
        let domain_size = std::mem::size_of::<crate::engine::domain::Domain>();
        assert!(data_size <= 32, "Data size {data_size} > 32");
        assert!(object_size <= 48, "Object size {object_size} > 48");
        assert!(domain_size <= 80, "Domain size {domain_size} > 80");
    }
}
