use std::collections::BTreeMap;

use laylark_diag::{Diagnostic, Span};
use unicode_normalization::UnicodeNormalization;

use super::{failure::Failure, *};
use crate::source::offset;
use crate::{TemplateField, TemplatePart};

pub(super) type R<'a, T = ()> = Result<T, Failure<'a>>;

#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    pub(super) cst: &'a Cst,
    pub(super) ast: &'a Ast,
    pub(super) id: TreeId,
    pub(super) anchor: Option<Span>,
}

impl View<'_> {
    pub(super) fn span(self, span: Span) -> Span {
        self.anchor.unwrap_or(span)
    }
}

#[derive(Default)]
pub(super) struct Index {
    pub(super) slots: BTreeMap<SymbolId, SlotId>,
    pub(super) captures: BTreeMap<BindingRef, CaptureId>,
}

#[derive(Clone, Copy)]
pub(super) struct Visible {
    pub(super) binding: BindingRef,
    pub(super) frame: usize,
}

/// Primary source offset, then template field order and decoded byte offset.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BindingOrder(u32, TreeId, u32);

pub(super) struct Builder<'a> {
    pub(super) collecting: bool,
    pub(super) output: Resolution,
    pub(super) views: Vec<View<'a>>,
    pub(super) symbols: BTreeMap<&'a str, SymbolId>,
    pub(super) names: Vec<&'a str>,
    pub(super) indexes: Vec<Index>,
    pub(super) active: Vec<Option<Visible>>,
    pub(super) environments: Vec<ScopeId>,
    pub(super) restore: Vec<(SymbolId, Option<Visible>)>,
    pub(super) limits: ResolveLimits,
    pub(super) captures: usize,
    pub(super) templates: BTreeMap<StmtId, Vec<(TreeId, ExprId)>>,
    count_bindings: usize,
    next_scope: usize,
    system: Option<(BindingOrder, Failure<'a>)>,
    duplicate: Option<Failure<'a>>,
}

pub(super) fn run(
    module: ModuleRef<'_>,
    options: &ResolveOptions<'_>,
) -> Result<Resolution, Box<Diagnostic>> {
    let main = View { cst: module.cst, ast: module.ast, id: TreeId::MODULE, anchor: None };
    let anchor = Span { start: 0, end: 0 };
    let max_bytes = crate::Limits::DEFAULT.source_bytes as usize;
    if options.additional_predeclared.len() > ResolveLimits::default().bindings as usize
        || options
            .additional_predeclared
            .iter()
            .map(|name| name.len())
            .try_fold(0usize, |total, len| total.checked_add(len).filter(|&n| n <= max_bytes))
            .is_none()
    {
        return Err(
            limit(anchor, "additional predeclared names exceed size limit").render(main.cst)
        );
    }
    let mut predeclared: Vec<_> = predeclared_v2().map(Cow::Borrowed).collect();
    for extra in options.additional_predeclared {
        let name = extra.nfkc().collect::<String>();
        if names::removed(&name).is_none() {
            predeclared.push(Cow::Owned(name));
        }
    }
    predeclared.sort_unstable();
    predeclared.dedup();
    let mut b = Builder {
        collecting: true,
        output: Resolution {
            types: BTreeMap::new(),
            loads: Vec::new(),
            symbols: Vec::new(),
            predeclared,
            scopes: Vec::new(),
            class_accesses: Vec::new(),
            template_fields: Vec::new(),
            trees: vec![tree(main.ast)],
            statement_scopes: vec![None; main.ast.statements.len()],
        },
        views: vec![main],
        symbols: BTreeMap::new(),
        names: Vec::new(),
        indexes: Vec::new(),
        active: Vec::new(),
        environments: Vec::new(),
        restore: Vec::new(),
        limits: options.limits,
        captures: 0,
        templates: BTreeMap::new(),
        count_bindings: 0,
        next_scope: 0,
        system: None,
        duplicate: None,
    };
    for item in &main.ast.info().cell_templates {
        for (part, entry) in item.parts.iter().enumerate() {
            let TemplatePart::Field(field) = entry else {
                continue;
            };
            b.template(item.definition, offset(part), item.anchor, field);
        }
    }
    b.module(main).map_err(|e| e.render(main.cst))?;
    if let Some((_, error)) = b.system {
        return Err(error.render(main.cst));
    }
    if let Some(error) = b.duplicate {
        return Err(error.render(main.cst));
    }
    b.collecting = false;
    b.next_scope = 0;
    b.active.resize(b.names.len(), None);
    b.module(main).map_err(|e| e.render(main.cst))?;
    b.output.symbols = b.names.into_iter().map(Box::from).collect();
    Ok(b.output)
}

impl<'a> Builder<'a> {
    pub(super) fn scope(
        &mut self,
        kind: ScopeKind,
        owner: ScopeOwner,
        parent: Option<ScopeId>,
        at: Span,
    ) -> R<'a, ScopeId> {
        let id = ScopeId::from_index(self.next_scope);
        self.next_scope += 1;
        if self.collecting {
            if self.output.scopes.len() >= self.limits.scopes as usize {
                return Err(limit(at, "too many lexical scopes"));
            }
            self.output.scopes.push(Scope {
                kind,
                owner,
                parent,
                definition_binding: None,
                bindings: Vec::new(),
                captures: Vec::new(),
            });
            self.indexes.push(Index::default());
            match owner {
                ScopeOwner::Statement(stmt) => {
                    self.output.statement_scopes[stmt.0 as usize] = Some(id)
                }
                ScopeOwner::Expression(tree, expr) => {
                    self.output.trees[tree.index()].expression_scopes[expr.0 as usize] = Some(id)
                }
                _ => {}
            }
        }
        Ok(id)
    }

    pub(super) fn bind(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        kind: BindingKind,
        name: &'a str,
        at: Span,
    ) -> R<'a, Option<SlotId>> {
        if !self.collecting {
            return Ok(None);
        }
        self.check_system(view, name, at);
        let at = view.span(at);
        let symbol = *self.symbols.entry(name).or_insert_with(|| {
            let id = SymbolId(offset(self.names.len()));
            self.names.push(name);
            id
        });
        let data = &mut self.output.scopes[scope.index()];
        let index = &mut self.indexes[scope.index()].slots;
        if let Some(slot) = index.get(&symbol) {
            let first = data.bindings[slot.index()];
            if scope == ScopeId::MODULE
                && (kind != BindingKind::Variable || first.kind != BindingKind::Variable)
                && self.duplicate.is_none_or(|p| at.start < p.span().start)
            {
                self.duplicate =
                    Some(Failure::Duplicate { span: at, name, previous: first.first_definition });
            }
            return Ok(Some(*slot));
        }
        if self.count_bindings >= self.limits.bindings as usize {
            return Err(limit(at, "too many lexical bindings"));
        }
        self.count_bindings += 1;
        let slot = SlotId(offset(data.bindings.len()));
        index.insert(symbol, slot);
        data.bindings.push(Binding { symbol, kind, first_definition: at });
        Ok(Some(slot))
    }

    pub(super) fn check_system(&mut self, view: View<'a>, name: &'a str, at: Span) {
        if !self.collecting || !names::system(name) {
            return;
        }
        let span = view.span(at);
        // Field trees are registered in template-part order. The public span
        // stays on the original literal even when traversal visits a later
        // binding first (e.g. an outer comprehension's target).
        let order = if view.anchor.is_some() {
            BindingOrder(span.start, view.id, at.start)
        } else {
            BindingOrder(span.start, TreeId::MODULE, 0)
        };
        if self.system.is_none_or(|(previous, _)| order < previous) {
            self.system = Some((order, Failure::System { span, name }));
        }
    }

    fn template(&mut self, definition: StmtId, part: u32, anchor: Span, field: &'a TemplateField) {
        let id = TreeId(offset(self.views.len()));
        self.views.push(View { cst: &field.cst, ast: &field.ast, id, anchor: Some(anchor) });
        self.output.trees.push(tree(&field.ast));
        self.output.template_fields.push(ResolvedTemplateField { definition, part, tree: id });
        self.templates.entry(definition).or_default().push((id, field.root));
    }

    pub(super) fn set_reference(
        &mut self,
        view: View<'_>,
        scope: ScopeId,
        id: ExprId,
        reference: Reference,
    ) {
        let tree = &mut self.output.trees[view.id.index()];
        tree.references[id.0 as usize] = Some(reference);
        tree.expression_scopes[id.0 as usize] = Some(scope);
    }
}

fn tree(ast: &Ast) -> ResolvedTree {
    let n = ast.expressions.len();
    ResolvedTree { references: vec![None; n], expression_scopes: vec![None; n] }
}

pub(super) fn limit(span: Span, message: &'static str) -> Failure<'static> {
    Failure::Limit { span, message }
}
