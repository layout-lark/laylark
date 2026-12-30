//! I-10. Read finalized module exports without selecting an entry.
use super::*;
use crate::{Config, Evaluation, ParameterKind, Value};
use laylark_host::Host;

/// Source trees and resolution belong to the same parse and live as long as the project.
#[derive(Debug)]
pub struct LoadedSource {
    pub(crate) program: Arc<Program>,
    pub(crate) exports: Bindings,
}

impl LoadedSource {
    pub fn path(&self) -> &VPath {
        self.program.cst.source().path()
    }
    pub fn ast(&self) -> &Ast {
        &self.program.ast
    }
    pub fn cst(&self) -> &Cst {
        &self.program.cst
    }
    pub fn resolution(&self) -> &Resolution {
        &self.program.resolution
    }
    pub fn exports(&self) -> impl Iterator<Item = &str> {
        self.exports.keys().map(String::as_str)
    }
    /// Stable logical identity, independent of the host mount.
    pub fn root(&self) -> &str {
        &self.program.source.root.0
    }
    pub fn file(&self) -> &str {
        &self.program.source.module
    }
}

/// The module index is session-local and follows completion order, dependencies first.
#[derive(Debug)]
pub struct Project {
    evaluation: Evaluation,
    sources: Vec<LoadedSource>,
    entry: usize,
}
impl Project {
    pub fn evaluation(&self) -> &Evaluation {
        &self.evaluation
    }
    pub fn sources(&self) -> &[LoadedSource] {
        &self.sources
    }
    pub fn entry(&self) -> usize {
        self.entry
    }
    pub fn export(&self, module: usize, name: &str) -> Option<Value<'_>> {
        let id = *self.sources.get(module)?.exports.get(name)?;
        Some(Value { module: &self.evaluation.module, id })
    }
}

/// Run the language load and class finalization phases only. No cell, entry,
/// GDS mount or netlist view is opened by this operation.
pub fn load(host: &dyn Host, config: &Config) -> Result<Project> {
    let mut sources = Vec::new();
    let (evaluation, _) = crate::loader::run(
        host,
        config,
        &mut |_| true,
        &mut |_, _| {},
        crate::loader::Mode::Load(&mut sources),
        None,
        None,
        None,
    )?;
    let entry = sources.len().checked_sub(1).ok_or(EvalError::Internal("no loaded entry"))?;
    Ok(Project { evaluation, sources, entry })
}

pub type LayerMap = BTreeMap<(u16, u16), Option<laylark_layout::Layer>>;

/// Classification after decorators have been applied.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FunctionKind {
    Function,
    Cell,
    Entry,
}

/// Read-only effective signature of a user callable.
pub struct Signature<'a> {
    pub name: &'a str,
    pub kind: FunctionKind,
    pub path: &'a VPath,
    pub span: Span,
    pub returns: Option<String>,
    parameters: &'a [calls::Formal],
    owner: Value<'a>,
}
pub struct ParameterView<'a> {
    pub name: &'a str,
    pub kind: ParameterKind,
    pub annotation: Option<String>,
    pub default: Option<Value<'a>>,
}
impl<'a> Signature<'a> {
    /// Declaration order, excluding an already bound receiver.
    pub fn parameters(&self) -> impl ExactSizeIterator<Item = ParameterView<'a>> + '_ {
        self.parameters.iter().map(|p| ParameterView {
            name: &p.name,
            kind: p.kind,
            annotation: p.ty.as_ref().map(|ty| self.owner.spelling(ty)),
            default: p.default.map(|id| Value { id, ..self.owner }),
        })
    }
}

/// Name and declaration site of a member. The value is absent for abstract slots.
pub struct Attribute<'a> {
    pub name: &'a str,
    pub loc: &'a Loc,
    pub value: Option<Value<'a>>,
}
impl<'a> Value<'a> {
    fn spelling(self, ty: &Ty) -> String {
        Engine::type_spelling(ty, &|id| match self.module.objects.get(id).map(|o| &o.data) {
            Some(Data::Class(c)) => c.name.clone(),
            Some(other) => other.kind().into(),
            None => String::new(),
        })
    }
    pub fn signature(self) -> Option<Signature<'a>> {
        let Data::Function(func) = self.function() else { return None };
        let f = &func.closure;
        let span = match f.body {
            Body::Def(id) => f.program.ast.statement(id).head.span,
            Body::Lambda(id) => f.program.ast.expression(id).head.span,
        };
        let kind = match f.role {
            Role::Cell(_) => FunctionKind::Cell,
            Role::Entry(_) => FunctionKind::Entry,
            Role::Plain => FunctionKind::Function,
        };
        let bound = usize::from(matches!(self.data(), Data::Bound(_)));
        Some(Signature {
            name: &func.name,
            kind,
            path: f.program.cst.source().path(),
            span,
            parameters: f.params.get(bound..)?,
            returns: f.returns.as_ref().map(|t| self.spelling(t)),
            owner: self,
        })
    }
    /// Finalized concrete class members.
    pub fn members(self) -> impl Iterator<Item = (&'a str, Value<'a>)> {
        self.attributes().filter_map(|a| Some((a.name, a.value?)))
    }
    pub fn class_name(self) -> Option<&'a str> {
        let Data::Class(c) = self.data() else { return None };
        Some(&c.name)
    }
    pub fn is_abstract(self) -> Option<bool> {
        let Data::Class(c) = self.data() else { return None };
        Some(c.abstract_)
    }
    pub fn class_location(self) -> Option<&'a Loc> {
        let Data::Class(c) = self.data() else { return None };
        Some(&c.loc)
    }
    pub fn as_layer(self) -> Option<&'a laylark_layout::Layer> {
        let Data::Domain(d) = self.data() else { return None };
        let Domain::Layer(layer) = d.as_ref() else { return None };
        Some(layer)
    }
    pub fn as_layer_map(self) -> Option<&'a LayerMap> {
        static EMPTY: LayerMap = LayerMap::new();
        if matches!(self.data(), Data::EmptyLayerMap) {
            return Some(&EMPTY);
        }
        let Data::Domain(d) = self.data() else { return None };
        let Domain::Map(map) = d.as_ref() else { return None };
        Some(map)
    }
    /// Iterate effective members in C3 order, in name order within each defining
    /// class. Keep placeholders and distinct aliases, hiding shadowed declarations.
    pub fn attributes(self) -> impl Iterator<Item = Attribute<'a>> {
        let objects = &self.module.objects;
        let mro = match self.data() {
            Data::Class(c) => c.mro.as_slice(),
            _ => &[],
        };
        mro.iter()
            .enumerate()
            .filter_map(move |(i, &id)| {
                let Data::Class(c) = &objects.get(id)?.data else { return None };
                Some(c.own.iter().filter_map(move |(name, m)| {
                    let hidden = mro.get(..i)?.iter().any(|&base| {
                    matches!(objects.get(base).map(|o|&o.data), Some(Data::Class(c)) if c.declares_here(name))
                });
                    if hidden {
                        return None;
                    }
                    Some(Attribute { name, loc: &m.loc, value: self.member(name) })
                }))
            })
            .flatten()
    }
    /// No choice is made between layer aliases. Callers may pass an interface
    /// loaded in a separate project. Join on names, never arena IDs.
    pub fn interface_layers(
        self,
        interface: Value<'a>,
    ) -> impl Iterator<Item = (&'a str, &'a laylark_layout::Layer)> {
        interface.attributes().filter_map(move |a| Some((a.name, self.member(a.name)?.as_layer()?)))
    }
}
