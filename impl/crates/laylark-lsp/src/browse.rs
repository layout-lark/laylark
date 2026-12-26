//! Join resolved local slots to the owning loaded source.
use crate::{
    Result, Workspace,
    document::Document,
    navigation,
    wire::{Buffer, Quoted},
    workspace::Snapshot,
};
use laylark_diag::{Loc, Span};
use laylark_eval::{LoadedSource, Project, Value};
use laylark_syntax::{Argument, Ast, Expr, ExprId, Import, Reference, ScopeOwner, Stmt, TreeId};
use std::{collections::BTreeSet, fmt::Write};

pub(crate) struct Browse<'a> {
    pub project: &'a Project,
    pub src: &'a LoadedSource,
    pub snapshot: &'a Snapshot,
}

fn inner(ast: &Ast, mut id: ExprId) -> &Expr {
    while let Expr::Group(child) = ast.expression(id).kind {
        id = child;
    }
    &ast.expression(id).kind
}

pub(crate) fn literal(ast: &Ast, id: ExprId) -> Option<&str> {
    if let Expr::String(s) = inner(ast, id) { Some(s) } else { None }
}

impl<'a> Browse<'a> {
    pub(crate) fn new(snapshot: &'a Snapshot) -> Option<Self> {
        let project = snapshot.loaded.as_ref().ok()?;
        Some(Self { project, snapshot, src: project.sources().get(project.entry())? })
    }

    fn imported(&self, ws: &Workspace, at: u32) -> Option<(&'a LoadedSource, Span, Span)> {
        let ast = self.src.ast();
        let layout = self.src.resolution();
        let alias = navigation::module_name(self.src, at);
        for import in &ast.info().imports {
            let Import::Load { path, symbols, .. } = import;
            for symbol in symbols {
                let span = ast.expression(symbol.symbol).head.span;
                let name = symbol.alias.unwrap_or(span);
                let origin = if hits(span, at) {
                    span
                } else if hits(name, at) {
                    name
                } else if alias.is_some() && alias == symbol.local_name(layout) {
                    ast.expressions().find_map(|(_, e)| match &e.kind {
                        Expr::Name(n) if hits(n.span, at) => Some(n.span),
                        _ => None,
                    })?
                } else {
                    continue;
                };
                let (path, exported) =
                    ws.target(self.src.path(), literal(ast, *path)?, literal(ast, symbol.symbol)?)?;
                let i = self.project.sources().iter().position(|s| s.path() == &path)?;
                self.project.export(i, &exported)?;
                let src = self.project.sources().get(i)?;
                return Some((src, binding(src, &exported)?, origin));
            }
        }
        None
    }

    pub(crate) fn receiver(&self, id: ExprId) -> Option<Value<'a>> {
        let ast = self.src.ast();
        let module = &self.project.evaluation().module;
        match inner(ast, id) {
            Expr::Name(n) => module.get(navigation::module_name(self.src, n.span.start)?),
            Expr::Call { function, args } if args.is_empty() => {
                let Expr::Name(n) = inner(ast, *function) else { return None };
                if n.text(self.src.cst()) != "tech"
                    || !matches!(
                        self.src.resolution().tree(TreeId::MODULE).reference(*function),
                        Some(Reference::Predeclared(_))
                    )
                {
                    return None;
                }
                // Only the explicitly declared interface is visible through tech().
                for scope in &self.src.resolution().scopes {
                    let ScopeOwner::Statement(stmt) = scope.owner else { continue };
                    let def = ast.statement(stmt);
                    let Stmt::Def(d) = &def.kind else { continue };
                    if !hits(def.head.span, n.span.start) {
                        continue;
                    }
                    for &decorator in &d.decorators {
                        let Expr::Call { function, args } = inner(ast, decorator) else { continue };
                        if !matches!(inner(ast,*function), Expr::Name(name) if matches!(name.text(self.src.cst()),"cell"|"entry"))
                        {
                            continue;
                        }
                        for arg in args {
                            if let Argument::Named(k, v) = arg
                                && k.text(self.src.cst()) == "tech"
                            {
                                return match inner(ast, *v) {
                                    Expr::Name(name) => module.get(name.text(self.src.cst())),
                                    Expr::Attribute(base, name) => {
                                        let Expr::Name(root) = inner(ast, *base) else {
                                            return None;
                                        };
                                        module
                                            .get(root.text(self.src.cst()))?
                                            .member(name.text(self.src.cst()))
                                    }
                                    _ => None,
                                };
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub(crate) fn target(&self, ws: &Workspace, at: u32) -> Option<(&'a LoadedSource, Span, Span)> {
        if let Some(target) = self.imported(ws, at) {
            return Some(target);
        }
        let ast = self.src.ast();
        for (_, e) in ast.expressions() {
            let Expr::Attribute(base, n) = &e.kind else { continue };
            if !hits(n.span, at) {
                continue;
            }
            let key = n.text(self.src.cst());
            let owner = self.receiver(*base)?;
            if let Some(attr) = owner.attributes().find(|a| a.name == key)
                && let Loc::Text(loc) = attr.loc
            {
                let src = self.project.sources().iter().find(|s| s.path() == &loc.path)?;
                let span = src
                    .resolution()
                    .scopes
                    .iter()
                    .flat_map(|s| &s.bindings)
                    .find(|b| {
                        src.resolution().symbol(b.symbol) == key
                            && hits(loc.span, b.first_definition.start)
                    })?
                    .first_definition;
                return Some((src, span, n.span));
            }
            let value = owner.member(key)?;
            if let Some(sig) = value.signature() {
                let src = self.project.sources().iter().find(|s| s.path() == sig.path)?;
                return Some((src, binding(src, sig.name)?, n.span));
            }
            return None;
        }
        None
    }

    pub(crate) fn answer(
        &self,
        workspace: &Workspace,
        docs: &[Document],
        doc: &Document,
        at: u32,
        hover: bool,
        out: &mut Buffer,
    ) -> Result<bool> {
        // A single literal can name several modules after per-item overrides.
        let ast = self.src.ast();
        for Import::Load { path, symbols, .. } in &ast.info().imports {
            let span = ast.expression(*path).head.span;
            if !hits(span, at) {
                continue;
            }
            let Some(raw) = literal(ast, *path) else { return Ok(false) };
            let targets: BTreeSet<_> = symbols
                .iter()
                .filter_map(|item| {
                    let (path, _) =
                        workspace.target(self.src.path(), raw, literal(ast, item.symbol)?)?;
                    self.project.sources().iter().find(|s| s.path() == &path).map(|s| s.path())
                })
                .collect();
            if targets.is_empty() {
                return Ok(false);
            }
            if hover {
                let mut info = Buffer::default();
                for p in targets {
                    if !info.0.is_empty() {
                        info.write_char('\n')?;
                    }
                    let id = laylark_diag::render::Sources::root_id(workspace, p.root())
                        .unwrap_or_default();
                    write!(info, "{id}/{}", p.rel())?;
                }
                write!(
                    out,
                    r#"{{"contents":{{"kind":"plaintext","value":{}}},"range":{}}}"#,
                    Quoted(&info.0),
                    doc.range(span)?
                )?;
            } else {
                out.write_char('[')?;
                for (i, p) in targets.into_iter().enumerate() {
                    if i != 0 {
                        out.write_char(',')?;
                    }
                    let uri = workspace.uri(self.snapshot.physical(p)?, docs)?;
                    let start = crate::Position { line: 0, character: 0 };
                    write!(
                        out,
                        r#"{{"uri":{},"range":{{"start":{start},"end":{start}}}}}"#,
                        Quoted(&uri)
                    )?;
                }
                out.write_char(']')?;
            }
            return Ok(true);
        }
        let target = self.target(workspace, at).or_else(|| {
            if !hover {
                return None;
            }
            let name = navigation::module_name(self.src, at)?;
            let origin = self.src.ast().expressions().find_map(|(_, e)| match &e.kind {
                Expr::Name(n) if hits(n.span, at) => Some(n.span),
                _ => None,
            })?;
            Some((self.src, binding(self.src, name)?, origin))
        });
        let Some((src, name, origin)) = target else { return Ok(false) };
        let uri = workspace.uri(self.snapshot.physical(src.path())?, docs)?;
        let value = src
            .resolution()
            .scopes
            .first()
            .and_then(|scope| scope.bindings.iter().find(|b| b.first_definition == name))
            .and_then(|b| {
                let key = src.resolution().symbol(b.symbol);
                if src.path() == self.src.path() {
                    self.project.evaluation().module.get(key)
                } else {
                    self.project.export(
                        self.project.sources().iter().position(|s| s.path() == src.path())?,
                        key,
                    )
                }
            });
        navigation::external(src, (name, origin), doc, &uri, value, hover, out)
    }
}

fn hits(span: Span, at: u32) -> bool {
    span.start <= at && at < span.end
}
fn binding(src: &LoadedSource, name: &str) -> Option<Span> {
    let layout = src.resolution();
    Some(
        layout
            .scopes
            .first()?
            .bindings
            .iter()
            .find(|b| layout.symbol(b.symbol) == name)?
            .first_definition,
    )
}
