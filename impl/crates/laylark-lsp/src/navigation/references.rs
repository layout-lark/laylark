//! Find references by resolved slot, following only finalized exports across
//! files. Examine the loaded graph and open buffers without crawling the disk.
use super::{Search, identifier};
use crate::browse::{Browse, literal};
use crate::document::{Analysis, Document, Range};
use crate::wire::{Buffer, Quoted};
use crate::{PARAMS, Result, Workspace};
use laylark_diag::{LineIndex, Span, VPath};
use laylark_eval::LoadedSource;
use laylark_syntax::{BindingRef, Expr, Import, ScopeId, ScopeOwner, Stmt};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

type Locations = BTreeMap<String, BTreeSet<Range>>;

impl<'a> Search<'a> {
    fn loaded(src: &'a LoadedSource, at: u32) -> Self {
        Self { ast: src.ast(), cst: src.cst(), layout: src.resolution(), at }
    }

    fn analyzed(a: &'a Analysis, at: u32) -> Option<Self> {
        Some(Self {
            ast: a.file.ast.as_ref()?,
            cst: a.file.cst.as_ref()?,
            layout: a.resolution.as_ref()?,
            at,
        })
    }

    fn declaration(&self) -> Result<Option<Span>> {
        let Some((site, _)) = self.find()? else { return Ok(None) };
        for scope in &self.layout.scopes {
            if let ScopeOwner::Statement(id) = scope.owner {
                let name = match &self.ast.statement(id).kind {
                    Stmt::Def(d) => d.name.span,
                    Stmt::Class { name, .. } => name.span,
                    _ => continue,
                };
                if name == site.name {
                    return Ok(Some(self.ast.binding_span(self.cst, id)));
                }
            }
        }
        Ok(Some(site.name))
    }

    fn collect(
        &self,
        uri: &str,
        matches: impl Fn(BindingRef, Span) -> bool,
        spans: &mut BTreeSet<Span>,
        result: &mut Locations,
    ) -> Result<()> {
        for (id, node) in self.ast.expressions() {
            if let Expr::Name(n) = &node.kind
                && let Some(slot) = self.binding(id, n)
                && let Some(b) = self
                    .layout
                    .scopes
                    .get(slot.scope.index())
                    .and_then(|s| s.bindings.get(slot.slot.index()))
                && matches(slot, b.first_definition)
                && n.span != b.first_definition
            {
                spans.insert(n.span);
            }
        }
        if spans.is_empty() {
            return Ok(());
        }
        let text = std::str::from_utf8(self.cst.source().bytes()).map_err(|_| PARAMS)?;
        let index = LineIndex::new(text);
        let locations = result.entry(uri.into()).or_default();
        for &span in spans.iter() {
            locations.insert(Range::new(text, &index, span)?);
        }
        Ok(())
    }

    fn imports(
        &self,
        ws: &Workspace,
        target: &VPath,
        exported: &str,
        uri: &str,
        result: &mut Locations,
    ) -> Result<()> {
        let mut defs = BTreeSet::new();
        let mut spans = BTreeSet::new();
        for Import::Load { path, symbols, .. } in &self.ast.info().imports {
            let Some(raw) = literal(self.ast, *path) else { continue };
            for item in symbols {
                let Some(name) = literal(self.ast, item.symbol) else { continue };
                if ws
                    .target(self.cst.source().path(), raw, name)
                    .is_some_and(|(p, n)| p == *target && n == exported)
                    && let Some(slot) = item.slot(self.layout)
                {
                    defs.insert(BindingRef { scope: ScopeId::MODULE, slot });
                    spans.insert(self.ast.expression(item.symbol).head.span);
                }
            }
        }
        if !defs.is_empty() {
            self.collect(uri, |slot, _| defs.contains(&slot), &mut spans, result)?;
        }
        Ok(())
    }
}

pub(crate) fn references(
    project: Option<(&Workspace, &Browse<'_>)>,
    docs: &[Document],
    doc: &Document,
    analysis: &Analysis,
    at: u32,
    include: bool,
    out: &mut Buffer,
) -> Result<()> {
    let mut result = Locations::new();
    let external = project.and_then(|(ws, v)| v.target(ws, at).map(|(src, span, _)| (src, span)));
    let (search, first, uri) = if let (Some((ws, view)), Some((src, first))) = (project, external) {
        (Search::loaded(src, at), first, ws.uri(view.snapshot.physical(src.path())?, docs)?)
    } else {
        let Some(search) = Search::analyzed(analysis, at) else { return Ok(out.write_str("[]")?) };
        let Some(first) = search.declaration()? else { return Ok(out.write_str("[]")?) };
        (search, first, doc.uri.clone())
    };

    let mut spans = BTreeSet::new();
    if include {
        spans.insert(identifier(search.ast, search.cst, search.layout, first));
    }
    // All items of a load share the statement span. Distinguish their
    // local slots even in a file whose project failed to load.
    let mut local = None;
    for Import::Load { symbols, .. } in &search.ast.info().imports {
        for item in symbols {
            if item.alias.unwrap_or(search.ast.expression(item.symbol).head.span) == first {
                local = item
                    .slot(search.layout)
                    .map(|slot| BindingRef { scope: ScopeId::MODULE, slot });
            }
        }
    }
    search.collect(
        &uri,
        |slot, span| local.map_or(span == first, |b| b == slot),
        &mut spans,
        &mut result,
    )?;
    let path = search.cst.source().path();
    if let Some((ws, view)) = project
        && let Some((i, src)) =
            view.project.sources().iter().enumerate().find(|(_, s)| s.path() == path)
        && let Some(binding) = src
            .resolution()
            .scopes
            .first()
            .and_then(|s| s.bindings.iter().find(|b| b.first_definition == first))
        && let name = src.resolution().symbol(binding.symbol)
        && view.project.export(i, name).is_some()
    {
        let mut visited = BTreeSet::new();
        for source in view.project.sources() {
            let uri = ws.uri(view.snapshot.physical(source.path())?, docs)?;
            Search::loaded(source, 0).imports(ws, path, name, &uri, &mut result)?;
            visited.insert(uri);
        }
        for other in docs.iter().filter(|d| {
            !visited.contains(&d.uri) && ws.owns(d) && d.source.path().rel().ends_with(".lyk")
        }) {
            if let Some(search) = Search::analyzed(&other.analyze(), 0) {
                search.imports(ws, path, name, &other.uri, &mut result)?;
            }
        }
    }

    out.write_char('[')?;
    let mut comma = "";
    for (uri, ranges) in result {
        for range in ranges {
            write!(out, r#"{comma}{{"uri":{},"range":{range}}}"#, Quoted(&uri))?;
            comma = ",";
        }
    }
    out.write_char(']')?;
    Ok(())
}
