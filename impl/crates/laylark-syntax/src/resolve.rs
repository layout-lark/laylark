//! Static scope layout and reference resolution for checked syntax.

mod expressions;
mod failure;
mod lookup;
mod names;
mod state;
mod walk;

use std::{borrow::Cow, num::NonZeroU32};

use laylark_diag::{Diagnostic, Span};

use crate::{Ast, Cst, ExprId, LoadSymbol, StmtId};

pub use names::{DEFAULT_PREDECLARED, predeclared_v2};

/// Lookup plan for a type-position root. W15 checks availability and the actual
/// class value when the declaration executes, including the class being defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeReference {
    Predeclared(PredeclaredId),
    Module(SlotId),
    /// Read the class member if already bound, otherwise use its outer fallback.
    Class(ClassAccessId),
}

#[derive(Clone, Copy)]
pub struct ModuleRef<'a> {
    pub(crate) cst: &'a Cst,
    pub(crate) ast: &'a Ast,
}

macro_rules! index_type {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub struct $name(pub(crate) u32);

        impl $name {
            pub fn index(self) -> usize { self.0 as usize }
        }
    )+};
}

index_type!(SlotId, SymbolId, CaptureId, PredeclaredId, ClassAccessId, TreeId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopeId(NonZeroU32);

impl ScopeId {
    pub const MODULE: Self = Self(NonZeroU32::MIN);

    pub fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }

    fn from_index(index: usize) -> Self {
        Self(NonZeroU32::new(crate::source::offset(index + 1)).expect("one-based scope index"))
    }
}

const _: () = assert!(std::mem::size_of::<Option<ScopeId>>() == 4);

impl TreeId {
    pub const MODULE: Self = Self(0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    Module,
    Function,
    Lambda,
    Comprehension,
    Class,
    Template,
}

impl ScopeKind {
    fn environment(self) -> bool {
        matches!(self, Self::Function | Self::Lambda | Self::Comprehension | Self::Template)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeOwner {
    Module,
    Statement(StmtId),
    Expression(TreeId, ExprId),
    Template(StmtId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    Variable,
    Definition,
    Load,
    Parameter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub symbol: SymbolId,
    pub kind: BindingKind,
    pub first_definition: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BindingRef {
    pub scope: ScopeId,
    pub slot: SlotId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    /// Slot that owns the value. Captures share this slot for late binding.
    pub owner: BindingRef,
    /// Number of enclosing function/comprehension environments to the owner.
    pub depth: u32,
    /// Capture in the immediately enclosing environment, if the owner is farther out.
    pub parent_capture: Option<CaptureId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassFallback {
    Module(SlotId),
    Predeclared(PredeclaredId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassAccess {
    pub slot: BindingRef,
    pub fallback: Option<ClassFallback>,
}

/// A reference at a name expression. Local and capture indices belong to its current scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reference {
    Local(SlotId),
    Module(SlotId),
    Captured(CaptureId),
    Predeclared(PredeclaredId),
    Class(ClassAccessId),
}

const _: () = assert!(std::mem::size_of::<Option<Reference>>() == 8);

#[derive(Debug)]
pub struct Scope {
    pub kind: ScopeKind,
    pub owner: ScopeOwner,
    pub parent: Option<ScopeId>,
    /// The slot filled by a defining statement, in its enclosing scope.
    pub definition_binding: Option<BindingRef>,
    pub bindings: Vec<Binding>,
    pub captures: Vec<Capture>,
}

#[derive(Debug)]
pub struct ResolvedTree {
    references: Vec<Option<Reference>>,
    expression_scopes: Vec<Option<ScopeId>>,
}

impl ResolvedTree {
    pub fn reference(&self, id: ExprId) -> Option<Reference> {
        self.references.get(id.0 as usize).copied().flatten()
    }

    pub fn expression_scope(&self, id: ExprId) -> Option<ScopeId> {
        self.reference(id).is_none().then(|| self.scope_at(id)).flatten()
    }

    /// The scope at a name use, including names in defaults and first iterables.
    pub fn name_scope(&self, id: ExprId) -> Option<ScopeId> {
        self.reference(id)?;
        self.scope_at(id)
    }

    fn scope_at(&self, id: ExprId) -> Option<ScopeId> {
        self.expression_scopes.get(id.0 as usize).copied().flatten()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedTemplateField {
    pub definition: StmtId,
    /// Part index in `CellTemplate::parts`.
    pub part: u32,
    pub tree: TreeId,
}

/// Resolved slots and per-tree reference tables. IDs are local to this result.
#[derive(Debug)]
pub struct Resolution {
    symbols: Vec<Box<str>>,
    pub predeclared: Vec<Cow<'static, str>>,
    pub scopes: Vec<Scope>,
    pub class_accesses: Vec<ClassAccess>,
    pub template_fields: Vec<ResolvedTemplateField>,
    trees: Vec<ResolvedTree>,
    statement_scopes: Vec<Option<ScopeId>>,
    types: std::collections::BTreeMap<u32, TypeReference>,
    // One pair per imported symbol in source (and expression allocation) order.
    loads: Vec<(ExprId, SlotId)>,
}

impl LoadSymbol {
    fn binding(&self, resolution: &Resolution) -> Option<(SlotId, Binding)> {
        let i = resolution.loads.binary_search_by_key(&self.symbol.0, |(id, _)| id.0).ok()?;
        let slot = resolution.loads.get(i)?.1;
        let binding = resolution.scopes.get(ScopeId::MODULE.index())?.bindings.get(slot.index())?;
        (binding.kind == BindingKind::Load).then_some((slot, *binding))
    }

    /// Local module slot in the resolution of this symbol's own syntax tree.
    pub fn slot(&self, resolution: &Resolution) -> Option<SlotId> {
        Some(self.binding(resolution)?.0)
    }

    /// The resolver's NFKC alias, or the exact decoded string for an unaliased load.
    /// Use the same snapshot's resolution. The exported name remains in `symbol`.
    pub fn local_name<'a>(&self, resolution: &'a Resolution) -> Option<&'a str> {
        let (_, binding) = self.binding(resolution)?;
        resolution.symbols.get(binding.symbol.index()).map(AsRef::as_ref)
    }
}

impl Resolution {
    /// Owning slot of an individual name target, including an annotated write.
    /// For destructuring pass each name leaf. Attribute writes stay dynamic.
    pub fn target_binding(&self, tree: TreeId, name: ExprId) -> Option<BindingRef> {
        let tree = self.trees.get(tree.index())?;
        let scope = tree.name_scope(name)?;
        let owner = match tree.reference(name)? {
            Reference::Module(slot) => BindingRef { scope: ScopeId::MODULE, slot },
            Reference::Local(slot) => BindingRef { scope, slot },
            Reference::Class(id) => self.class_accesses.get(id.index())?.slot,
            Reference::Captured(id) => {
                self.scopes.get(scope.index())?.captures.get(id.index())?.owner
            }
            Reference::Predeclared(_) => return None,
        };
        self.scopes.get(owner.scope.index())?.bindings.get(owner.slot.index())?;
        Some(owner)
    }

    /// Separate from lexical reads. Dotted type names use their leftmost name.
    pub fn type_reference(&self, id: ExprId) -> Option<TypeReference> {
        self.types.get(&id.0).copied()
    }

    pub fn symbol(&self, id: SymbolId) -> &str {
        &self.symbols[id.index()]
    }
    pub fn tree(&self, id: TreeId) -> &ResolvedTree {
        &self.trees[id.index()]
    }
    pub fn statement_scope(&self, id: StmtId) -> Option<ScopeId> {
        self.statement_scopes.get(id.0 as usize).copied().flatten()
    }

    /// Candidates for ordinary exports. W15 applies exclusions that depend on the loaded value.
    pub fn module_exports(&self) -> impl Iterator<Item = (SlotId, &str)> {
        let bindings = self.scopes.first().map_or(&[][..], |scope| scope.bindings.as_slice());
        bindings.iter().enumerate().filter_map(|(i, b)| {
            let name = self.symbols.get(b.symbol.index())?.as_ref();
            (!name.starts_with('_') && b.kind != BindingKind::Load)
                .then(|| (SlotId(crate::source::offset(i)), name))
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResolveLimits {
    pub scopes: u32,
    pub bindings: u32,
    pub captures: u32,
}

impl Default for ResolveLimits {
    fn default() -> Self {
        Self { scopes: 1_000_000, bindings: 1_000_000, captures: 1_000_000 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ResolveOptions<'a> {
    pub limits: ResolveLimits,
    /// Extra predeclared names, for explicitly enabled extensions. Removed builtins stay reserved.
    pub additional_predeclared: &'a [&'a str],
}

/// Collect lexical bindings, then resolve all references before evaluation.
pub fn resolve(
    module: ModuleRef<'_>,
    options: &ResolveOptions<'_>,
) -> Result<Resolution, Box<Diagnostic>> {
    state::run(module, options)
}
