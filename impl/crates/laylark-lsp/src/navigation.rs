//! Resolve a single cursor against the local module and lexical slots.
mod references;
mod symbols;
pub(crate) use references::references;
use std::fmt::Write;
pub(crate) use symbols::symbols;

use laylark_diag::Span;
use laylark_syntax::{
    Ast, BindingRef, ClassFallback, Cst, Expr, Import, Parameter, Reference, Resolution, ScopeId,
    ScopeKind, ScopeOwner, Stmt, StmtId, TokenKind, TreeId, TypeReference,
};

use crate::document::{Analysis, Document};
use crate::wire::{Buffer, Quoted};
use crate::{PARAMS, Result};

struct Site<'a> {
    name: Span,
    signature: Span,
    kind: &'static str,
    doc: Option<&'a str>,
    local_key: Option<&'a str>,
}

impl Site<'_> {
    fn simple(name: Span, kind: &'static str) -> Self {
        Self { name, signature: name, kind, doc: None, local_key: None }
    }
}

struct Search<'a> {
    ast: &'a Ast,
    cst: &'a Cst,
    layout: &'a Resolution,
    at: u32,
}

impl<'a> Search<'a> {
    fn hit(&self, span: Span) -> bool {
        span.start <= self.at && self.at < span.end
    }

    fn reference(&self) -> Option<(BindingRef, Span)> {
        for (id, node) in self.ast.expressions() {
            let Expr::Name(n) = &node.kind else { continue };
            if !self.hit(n.span) {
                continue;
            }
            return Some((self.binding(id, n)?, n.span));
        }
        None
    }

    fn binding(&self, id: laylark_syntax::ExprId, n: &laylark_syntax::Name) -> Option<BindingRef> {
        let tree = self.layout.tree(TreeId::MODULE);
        Some(match (self.layout.type_reference(id), tree.reference(id)) {
            (Some(TypeReference::Module(slot)), _) => BindingRef { scope: ScopeId::MODULE, slot },
            (Some(TypeReference::Class(key)), _) | (_, Some(Reference::Class(key))) => {
                let access = self.layout.class_accesses.get(key.index())?;
                let local = access.slot;
                let scope = self.layout.scopes.get(local.scope.index())?;
                let first = scope.bindings.get(local.slot.index())?.first_definition;
                if n.span == first {
                    return Some(local);
                }
                let ScopeOwner::Statement(owner) = scope.owner else { return None };
                let Stmt::Class { body, .. } = &self.ast.statement(owner).kind else {
                    return None;
                };
                // A class member becomes visible only after its initializer
                // or method declaration has finished (§3.7.1).
                let declaration = body
                    .iter()
                    .map(|&id| self.ast.statement(id).head.span)
                    .find(|s| s.start <= first.start && first.end <= s.end)?;
                if declaration.end <= n.span.start {
                    local
                } else if let Some(ClassFallback::Module(slot)) = access.fallback {
                    BindingRef { scope: ScopeId::MODULE, slot }
                } else {
                    return None;
                }
            }
            _ => self.layout.target_binding(TreeId::MODULE, id)?,
        })
    }

    fn find(&self) -> Result<Option<(Site<'a>, Span)>> {
        let reference = self.reference();
        let target = reference.map(|(b, _)| b);
        let origin = |span| reference.map_or(span, |(_, s)| s);
        for import in &self.ast.info().imports {
            let Import::Load { symbols, .. } = import;
            for item in symbols {
                let name = item.alias.unwrap_or(self.ast.expression(item.symbol).head.span);
                if self.hit(name)
                    || target.is_some_and(|b| {
                        b.scope == ScopeId::MODULE && item.slot(self.layout) == Some(b.slot)
                    })
                {
                    let kind = if item.alias.is_some() { "load alias" } else { "load" };
                    let mut site = Site::simple(name, kind);
                    site.local_key = item.local_name(self.layout).filter(|key| {
                        item.alias.is_some()
                            && self.cst.source().slice(name) != Some(key.as_bytes())
                    });
                    site.signature.end = self.ast.expression(item.symbol).head.span.end;
                    return Ok(Some((site, origin(name))));
                }
            }
        }

        let binding = target.and_then(|b| {
            let scope = self.layout.scopes.get(b.scope.index())?;
            Some((scope.kind, scope.bindings.get(b.slot.index())?))
        });
        for scope in &self.layout.scopes {
            let parameters = match scope.owner {
                ScopeOwner::Statement(id) => {
                    let (name, kind, body, params) = match &self.ast.statement(id).kind {
                        Stmt::Def(d) => (d.name.span, "function", &d.body, d.parameters.as_ref()),
                        Stmt::Class { name, body, .. } => (name.span, "class", body, &[][..]),
                        _ => continue,
                    };
                    if self.hit(name) || (target.is_some() && scope.definition_binding == target) {
                        let site = self.definition(id, body, name, kind);
                        return Ok(Some((site, origin(name))));
                    }
                    params
                }
                ScopeOwner::Expression(TreeId::MODULE, id) => {
                    let Expr::Lambda(params, _) = &self.ast.expression(id).kind else { continue };
                    params.as_ref()
                }
                _ => continue,
            };
            for p in parameters {
                if self.hit(p.name.span)
                    || binding.is_some_and(|(_, b)| b.first_definition == p.name.span)
                {
                    return Ok(Some((self.parameter(p), origin(p.name.span))));
                }
            }
        }
        let Some((scope, b)) = binding else { return Ok(None) };
        let kind = match scope {
            ScopeKind::Module => "module variable",
            ScopeKind::Class => "class attribute",
            _ => "local variable",
        };
        let mut site = Site::simple(b.first_definition, kind);
        if let Some(end) = self.annotation_end(site.name)? {
            site.signature.end = end;
        }
        Ok(Some((site, origin(b.first_definition))))
    }

    fn parameter(&self, p: &Parameter) -> Site<'a> {
        let mut site = Site::simple(p.name.span, "parameter");
        if let Some(id) = p.default.or(p.annotation()) {
            site.signature.end = self.ast.expression(id).head.span.end;
        }
        site
    }

    fn definition(&self, id: StmtId, body: &[StmtId], name: Span, kind: &'static str) -> Site<'a> {
        let mut site = Site::simple(name, kind);
        let Some(first) = body.first().map(|&child| self.ast.statement(child)) else { return site };
        let tokens = self.cst.tokens().get(..first.head.first_token as usize).unwrap_or_default();
        if let Some(colon) = tokens.iter().rev().find(|t| t.kind == TokenKind::Colon) {
            site.signature =
                Span { start: self.ast.binding_span(self.cst, id).start, end: colon.span.end };
        }
        if let Stmt::Expr(expr) = first.kind
            && let Expr::String(doc) = &self.ast.expression(expr).kind
        {
            site.doc = Some(doc);
        }
        site
    }

    fn annotation_end(&self, name: Span) -> Result<Option<u32>> {
        let mut stack = Vec::new();
        stack.try_reserve(self.ast.body().len())?;
        stack.extend_from_slice(self.ast.body());
        while let Some(id) = stack.pop() {
            let stmt = self.ast.statement(id);
            if stmt.head.span.start > name.start || stmt.head.span.end < name.end {
                continue;
            }
            if let Stmt::Assign(targets, _) = &stmt.kind
                && let Some(ty) = self.ast.assignment_annotation(id)
                && targets.iter().any(
                    |&id| matches!(&self.ast.expression(id).kind, Expr::Name(n) if n.span == name),
                )
            {
                let end = self.ast.expression(ty).head.span.end;
                return Ok((end >= name.end).then_some(end));
            }
            let (body, tail) = match &stmt.kind {
                Stmt::Class { body, .. } => (body.as_ref(), &[][..]),
                Stmt::Def(d) => (d.body.as_ref(), &[][..]),
                Stmt::If { body, otherwise, .. }
                | Stmt::For { body, otherwise, .. }
                | Stmt::While { body, otherwise, .. } => (body.as_ref(), otherwise.as_ref()),
                _ => continue,
            };
            for items in [body, tail] {
                stack.try_reserve(items.len())?;
                stack.extend_from_slice(items);
            }
        }
        Ok(None)
    }
}

pub(crate) fn module_name(src: &laylark_eval::LoadedSource, at: u32) -> Option<&str> {
    let layout = src.resolution();
    let search = Search { ast: src.ast(), cst: src.cst(), layout, at };
    let scope = layout.scopes.first()?;
    let (b, _) = search.reference()?;
    if b.scope != ScopeId::MODULE {
        return None;
    }
    Some(layout.symbol(scope.bindings.get(b.slot.index())?.symbol))
}

pub(crate) fn external(
    src: &laylark_eval::LoadedSource,
    (name, origin): (Span, Span),
    doc: &Document,
    uri: &str,
    value: Option<laylark_eval::Value<'_>>,
    hover: bool,
    out: &mut Buffer,
) -> Result<bool> {
    let at = identifier(src.ast(), src.cst(), src.resolution(), name).start;
    let search = Search { ast: src.ast(), cst: src.cst(), layout: src.resolution(), at };
    let Some((site, _)) = search.find()? else { return Ok(false) };
    let text = std::str::from_utf8(src.cst().source().bytes()).map_err(|_| PARAMS)?;
    if hover {
        show_hover(doc, text, &site, origin, value, out)?;
    } else {
        let start = crate::position(text, site.name.start).ok_or(PARAMS)?;
        let end = crate::position(text, site.name.end).ok_or(PARAMS)?;
        write!(out, r#"{{"uri":{},"range":{{"start":{start},"end":{end}}}}}"#, Quoted(uri))?;
    }
    Ok(true)
}

// Definition slots start at def/class. Select the identifier itself.
fn identifier(ast: &Ast, cst: &Cst, layout: &Resolution, name: Span) -> Span {
    layout
        .scopes
        .iter()
        .find_map(|scope| {
            let ScopeOwner::Statement(id) = scope.owner else { return None };
            if ast.binding_span(cst, id) != name {
                return None;
            }
            match &ast.statement(id).kind {
                Stmt::Def(d) => Some(d.name.span),
                Stmt::Class { name, .. } => Some(name.span),
                _ => None,
            }
        })
        .unwrap_or(name)
}

pub(crate) fn answer(
    doc: &Document,
    analysis: &Analysis,
    at: u32,
    hover: bool,
    out: &mut Buffer,
) -> Result<()> {
    let (Some(ast), Some(cst), Some(layout)) =
        (&analysis.file.ast, &analysis.file.cst, &analysis.resolution)
    else {
        return Ok(out.write_str("null")?);
    };
    let Some((site, origin)) = (Search { ast, cst, layout, at }).find()? else {
        return Ok(out.write_str("null")?);
    };
    if hover {
        show_hover(doc, doc.text()?, &site, origin, None, out)?;
    } else {
        write!(out, r#"{{"uri":{},"range":{}}}"#, Quoted(&doc.uri), doc.range(site.name)?)?;
    }
    Ok(())
}

fn show_hover(
    doc: &Document,
    text: &str,
    site: &Site<'_>,
    origin: Span,
    value: Option<laylark_eval::Value<'_>>,
    out: &mut Buffer,
) -> Result<()> {
    let mut content = Buffer::default();
    let signature =
        text.get(site.signature.start as usize..site.signature.end as usize).ok_or(PARAMS)?;
    write!(content, "{}\n{signature}", site.kind)?;
    if let Some(v) = value
        && (v.as_number().is_some() || v.as_bool().is_some() || v.as_str().is_some())
    {
        content.write_char('\n')?;
        crate::complete::detail(&mut content, v)?;
    }
    if let Some(key) = site.local_key {
        write!(content, "\nLocal binding: {key}")?;
    }
    if let Some(docstring) = site.doc {
        write!(content, "\n\n{docstring}")?;
    }
    write!(
        out,
        r#"{{"contents":{{"kind":"plaintext","value":{}}},"range":{}}}"#,
        Quoted(&content.0),
        doc.range(origin)?
    )?;
    Ok(())
}
