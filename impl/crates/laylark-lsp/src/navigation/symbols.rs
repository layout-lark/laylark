//! Outline direct module bindings, including local load aliases. A failed
//! project load still leaves the I-09 outline available.
use crate::{
    Result, Workspace,
    browse::{Browse, literal},
    document::{Analysis, Document},
    wire::{Buffer, Quoted},
};
use laylark_syntax::{Import, ScopeId, ScopeOwner, Stmt};
use std::{collections::BTreeMap, fmt::Write};

pub(crate) fn symbols(
    project: Option<(&Workspace, &Browse<'_>)>,
    doc: &Document,
    analysis: &Analysis,
    out: &mut Buffer,
) -> Result<()> {
    let (Some(ast), Some(layout)) = (&analysis.file.ast, &analysis.resolution) else {
        return Ok(out.write_str("[]")?);
    };
    let Some(module) = layout.scopes.first() else { return Ok(out.write_str("[]")?) };
    let mut sites = BTreeMap::new();
    for scope in &layout.scopes {
        let Some(binding) = scope.definition_binding.filter(|b| b.scope == ScopeId::MODULE) else {
            continue;
        };
        let ScopeOwner::Statement(id) = scope.owner else { continue };
        let statement = ast.statement(id);
        let (name, kind) = match &statement.kind {
            Stmt::Class { name, .. } => (name.span, 5),
            Stmt::Def(def) => (def.name.span, 12),
            _ => continue,
        };
        sites.insert(binding.slot.index(), (name, statement.head.span, kind, None));
    }
    for Import::Load { statement, path, symbols } in &ast.info().imports {
        for item in symbols {
            let Some(slot) = item.slot(layout) else { continue };
            let name = item.alias.unwrap_or(ast.expression(item.symbol).head.span);
            let detail = project.and_then(|(ws, view)| {
                let (path, export) =
                    ws.target(view.src.path(), literal(ast, *path)?, literal(ast, item.symbol)?)?;
                let src = view.project.sources().iter().find(|s| s.path() == &path)?;
                Some(format!("{}/{}:{}", src.root(), src.file(), export))
            });
            sites.insert(slot.index(), (name, ast.statement(*statement).head.span, 13, detail));
        }
    }
    out.write_char('[')?;
    for (i, b) in module.bindings.iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        let (name, range, kind, detail) =
            sites.remove(&i).unwrap_or((b.first_definition, b.first_definition, 13, None));
        write!(
            out,
            r#"{{"name":{},"kind":{kind},"range":{},"selectionRange":{}"#,
            Quoted(layout.symbol(b.symbol)),
            doc.range(range)?,
            doc.range(name)?
        )?;
        if let Some(detail) = detail {
            write!(out, r#","detail":{}"#, Quoted(&detail))?;
        }
        out.write_char('}')?;
    }
    out.write_char(']')?;
    Ok(())
}
