use laylark_diag::Span;

use super::failure::Failure;
use super::state::{Builder, R, View, Visible, limit};
use super::*;
use crate::source::offset;

impl<'a> Builder<'a> {
    pub(super) fn in_scope(&mut self, scope: ScopeId, f: impl FnOnce(&mut Self) -> R<'a>) -> R<'a> {
        if self.collecting || !self.output.scopes[scope.index()].kind.environment() {
            return f(self);
        }
        let first = self.restore.len();
        let frame = self.environments.len();
        self.environments.push(scope);
        for (i, binding) in self.output.scopes[scope.index()].bindings.iter().enumerate() {
            let previous = self.active[binding.symbol.index()]
                .replace(Visible { binding: BindingRef { scope, slot: SlotId(offset(i)) }, frame });
            self.restore.push((binding.symbol, previous));
        }
        let result = f(self);
        for (symbol, previous) in self.restore.drain(first..).rev() {
            self.active[symbol.index()] = previous;
        }
        self.environments.pop();
        result
    }

    pub(super) fn read(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        id: ExprId,
        name: &'a str,
        at: Span,
    ) -> R<'a> {
        if self.collecting {
            return Ok(());
        }
        let symbol = self.symbols.get(name).copied();
        let reference = match self.output.scopes[scope.index()].kind {
            ScopeKind::Module => None,
            ScopeKind::Class => symbol.and_then(|symbol| self.slot(scope, symbol)).map(|slot| {
                Reference::Class(
                    self.class_access(BindingRef { scope, slot }, self.outer(symbol, name)),
                )
            }),
            _ => match symbol.and_then(|id| self.active[id.index()]) {
                Some(visible) if visible.binding.scope == scope => {
                    Some(Reference::Local(visible.binding.slot))
                }
                Some(visible) => Some(Reference::Captured(self.capture(scope, visible, at)?)),
                None => None,
            },
        };
        let reference = if let Some(reference) = reference {
            reference
        } else {
            match self.outer(symbol, name) {
                Some(ClassFallback::Module(slot)) => Reference::Module(slot),
                Some(ClassFallback::Predeclared(_))
                    if name == "ABSTRACT" && !view.ast.placeholder(id) =>
                {
                    return Err(Failure::Abstract(at));
                }
                Some(ClassFallback::Predeclared(id)) => Reference::Predeclared(id),
                None => {
                    return Err(Failure::Unknown {
                        span: at,
                        name,
                        template: view.anchor.is_some(),
                    });
                }
            }
        };
        self.set_reference(view, scope, id, reference);
        Ok(())
    }

    pub(super) fn write(&mut self, view: View<'_>, scope: ScopeId, id: ExprId, name: &str) {
        if self.collecting {
            return;
        }
        let symbol = self.symbols[name];
        let slot = self.slot(scope, symbol).expect("target was collected in its scope");
        let reference = match self.output.scopes[scope.index()].kind {
            ScopeKind::Module => Reference::Module(slot),
            ScopeKind::Class => {
                Reference::Class(self.class_access(BindingRef { scope, slot }, None))
            }
            _ => Reference::Local(slot),
        };
        self.set_reference(view, scope, id, reference);
    }

    pub(super) fn annotation(
        &mut self,
        view: View<'a>,
        scope: ScopeId,
        annotation: Option<ExprId>,
    ) -> R<'a> {
        if self.collecting {
            return Ok(());
        }
        let Some(root) = annotation else { return Ok(()) };
        // Visit type roots in source order. Only a declaration executed directly
        // in the class body can see its members (3.1.10, 3.7.1).
        let in_class = self.output.scopes[scope.index()].kind == ScopeKind::Class;
        let mut pending = vec![(root, false)];
        while let Some((id, qualified)) = pending.pop() {
            use crate::Expr;
            let id = view.ast.ungroup(id);
            match &view.ast.expression(id).kind {
                Expr::Name(n) => {
                    let name = n.text(view.cst);
                    if name == "ABSTRACT" {
                        return Err(Failure::Abstract(n.span));
                    }
                    let symbol = if !qualified && names::builtin_type(name) {
                        None
                    } else {
                        self.symbols.get(name).copied()
                    };
                    let outer = self.outer(symbol, name);
                    let plan = if in_class
                        && let Some(slot) = symbol.and_then(|s| self.slot(scope, s))
                    {
                        TypeReference::Class(self.class_access(BindingRef { scope, slot }, outer))
                    } else {
                        match outer {
                            Some(ClassFallback::Module(s)) => TypeReference::Module(s),
                            Some(ClassFallback::Predeclared(p)) => TypeReference::Predeclared(p),
                            None => {
                                return Err(Failure::Unknown {
                                    span: n.span,
                                    name,
                                    template: false,
                                });
                            }
                        }
                    };
                    self.output.types.insert(id.0, plan);
                }
                Expr::Attribute(base, _) => pending.push((*base, true)),
                Expr::Subscript(a, b) | Expr::Binary("|", a, b) => {
                    pending.extend([(*b, false), (*a, false)])
                }
                Expr::Tuple(xs) => pending.extend(xs.iter().rev().map(|&x| (x, false))),
                _ => {}
            }
        }
        Ok(())
    }

    fn slot(&self, scope: ScopeId, symbol: SymbolId) -> Option<SlotId> {
        self.indexes[scope.index()].slots.get(&symbol).copied()
    }

    pub(super) fn definition_binding(&mut self, definition: ScopeId, parent: ScopeId, name: &str) {
        if !self.collecting {
            let slot = self.slot(parent, self.symbols[name]).expect("definition was collected");
            self.output.scopes[definition.index()].definition_binding =
                Some(BindingRef { scope: parent, slot });
        }
    }

    fn outer(&self, symbol: Option<SymbolId>, name: &str) -> Option<ClassFallback> {
        if let Some(slot) = symbol.and_then(|s| self.slot(ScopeId::MODULE, s)) {
            return Some(ClassFallback::Module(slot));
        }
        let id = self.output.predeclared.binary_search_by(|s| s.as_ref().cmp(name)).ok()?;
        Some(ClassFallback::Predeclared(PredeclaredId(offset(id))))
    }

    fn class_access(&mut self, slot: BindingRef, fallback: Option<ClassFallback>) -> ClassAccessId {
        let id = ClassAccessId(offset(self.output.class_accesses.len()));
        self.output.class_accesses.push(ClassAccess { slot, fallback });
        id
    }

    fn capture(&mut self, scope: ScopeId, visible: Visible, at: Span) -> R<'a, CaptureId> {
        let owner = visible.binding;
        if let Some(&id) = self.indexes[scope.index()].captures.get(&owner) {
            return Ok(id);
        }
        let mut parent_capture = None;
        for (index, &frame) in self.environments.iter().enumerate().skip(visible.frame + 1) {
            let slots = &mut self.output.scopes[frame.index()].captures;
            let entry = self.indexes[frame.index()].captures.entry(owner);
            let id = match entry {
                std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    if self.captures >= self.limits.captures as usize {
                        return Err(limit(at, "too many lexical captures"));
                    }
                    self.captures += 1;
                    let id = CaptureId(offset(slots.len()));
                    let depth = offset(index - visible.frame);
                    slots.push(Capture { owner, depth, parent_capture });
                    e.insert(id);
                    id
                }
            };
            parent_capture = Some(id);
        }
        Ok(parent_capture.expect("capture has at least one enclosing environment"))
    }
}
