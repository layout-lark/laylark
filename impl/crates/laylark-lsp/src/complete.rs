//! Deterministic completion items for lexical names and finalized namespaces.
use crate::{
    Result, Workspace,
    browse::{Browse, literal},
    document::{Analysis, Document},
    wire::{Buffer, Quoted},
    workspace::Snapshot,
};
use laylark_eval::{ParameterKind, Value};
use laylark_syntax::{Import, predeclared_v2};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub(crate) fn dot(text: &str, at: usize) -> Option<usize> {
    let before = text.get(..at)?.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    before.strip_suffix('.').map(str::len)
}

pub(crate) fn detail(out: &mut Buffer, value: Value<'_>) -> Result<()> {
    if let Some(sig) = value.signature() {
        write!(out, "{}(", sig.name)?;
        let mut star = false;
        for (i, param) in sig.parameters().enumerate() {
            if i > 0 {
                out.write_str(", ")?;
            }
            match param.kind {
                ParameterKind::KeywordOnly if !star => {
                    out.write_str("*, ")?;
                    star = true;
                }
                ParameterKind::VarArgs => {
                    out.write_char('*')?;
                    star = true;
                }
                ParameterKind::VarKeywords => out.write_str("**")?,
                _ => {}
            }
            out.write_str(param.name)?;
            if let Some(ty) = param.annotation {
                write!(out, ": {ty}")?;
            }
            if param.default.is_some() {
                out.write_str("=…")?;
            }
        }
        out.write_char(')')?;
        if let Some(ty) = sig.returns {
            write!(out, " -> {ty}")?;
        }
    } else {
        out.write_str(value.type_name())?;
        if let Some(number) = value.as_number() {
            write!(out, " = {number}")?;
        }
        if let Some(b) = value.as_bool() {
            out.write_str(if b { " = True" } else { " = False" })?;
        }
        if let Some(s) = value.as_str() {
            write!(out, " = {}", Quoted(s))?;
        }
    }
    Ok(())
}

pub(crate) fn symbol_path(analysis: &Analysis, at: u32) -> Option<&str> {
    let ast = analysis.file.ast.as_ref()?;
    for Import::Load { path, symbols, .. } in &ast.info().imports {
        if symbols.iter().any(|item| {
            let span = ast.expression(item.symbol).head.span;
            span.start <= at && at < span.end
        }) {
            return literal(ast, *path);
        }
    }
    None
}

pub(crate) fn symbols(
    ws: &Workspace,
    snapshot: &Snapshot,
    docs: &[Document],
    doc: &Document,
    raw: &str,
    out: &mut Buffer,
) -> Result<()> {
    let caller = doc.source.path();
    let original = snapshot.loaded.as_ref().ok();
    let ordinary = ws.target(caller, raw, "").map(|(path, _)| path);
    // An exact redirect can load the caller without visiting the ordinary
    // module. Completion needs its exports even in that case.
    let cached =
        ordinary.as_ref().and_then(|path| original?.sources().iter().find(|s| s.path() == path));
    let fallback = if cached.is_none() {
        ordinary.as_ref().and_then(|path| ws.completion_module(docs, snapshot, path))
    } else {
        None
    };
    let module = cached.or_else(|| {
        let project = fallback.as_ref()?;
        project.sources().get(project.entry())
    });
    // Overrides can supply names even if the original path has no module.
    // Resolve each caller spelling once and group by the winning destination.
    let names: BTreeSet<_> = module
        .into_iter()
        .flat_map(|s| s.exports())
        .chain(ws.redirected_names(caller, raw))
        .collect();
    let mut targets = BTreeMap::<_, Vec<_>>::new();
    for name in names {
        if let Some((path, symbol)) = ws.target(caller, raw, name) {
            targets.entry(path).or_default().push((name, symbol));
        }
    }
    // Retain only bounded detail text across independent I-10 loads.
    let mut details = Buffer::default();
    let mut items = Vec::new();
    for (path, names) in targets {
        let loaded = original.into_iter().chain(&fallback).find_map(|project| {
            let index = project.sources().iter().position(|s| s.path() == &path)?;
            Some((project, index))
        });
        let extra;
        let (owner, index) = if let Some(found) = loaded {
            found
        } else {
            let Some(project) = ws.completion_module(docs, snapshot, &path) else { continue };
            extra = project;
            (&extra, extra.entry())
        };
        for (name, symbol) in names {
            if let Some(value) = owner.export(index, &symbol) {
                let start = details.0.len();
                detail(&mut details, value)?;
                items.try_reserve(1)?;
                items.push((name, Some(start..details.0.len())));
            }
        }
    }
    render(items, out, |info, span| Ok(info.write_str(&details.0[span])?))
}

pub(crate) fn answer(
    view: Option<&Browse<'_>>,
    analysis: &Analysis,
    dot: Option<usize>,
    out: &mut Buffer,
) -> Result<()> {
    let mut items = Vec::new();
    if let Some(dot) = dot {
        if let Some(view) = view
            && let Some(value) = view
                .src
                .ast()
                .expressions()
                .filter(|(_, e)| e.head.span.end as usize == dot)
                .find_map(|(id, _)| view.receiver(id))
        {
            if value.class_name().is_some() {
                for a in value.attributes() {
                    items.try_reserve(1)?;
                    items.push((a.name, a.value));
                }
            } else {
                for (name, v) in value.members() {
                    items.try_reserve(1)?;
                    items.push((name, Some(v)));
                }
            }
        }
    } else {
        let layout = view.map(|v| v.src.resolution()).or(analysis.resolution.as_ref());
        if let Some(r) = layout
            && let Some(module) = r.scopes.first()
        {
            items.try_reserve(module.bindings.len())?;
            for b in &module.bindings {
                let name = r.symbol(b.symbol);
                items.push((name, view.and_then(|v| v.project.evaluation().module.get(name))));
            }
        }
        for name in predeclared_v2() {
            items.try_reserve(1)?;
            items.push((name, None));
        }
    }
    render(items, out, detail)
}

fn render<T>(
    mut items: Vec<(&str, Option<T>)>,
    out: &mut Buffer,
    describe: impl Fn(&mut Buffer, T) -> Result<()>,
) -> Result<()> {
    items.sort_unstable_by_key(|(name, value)| (*name, value.is_none()));
    items.dedup_by_key(|(name, _)| *name);
    out.write_char('[')?;
    for (i, (name, value)) in items.into_iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        write!(out, r#"{{"label":{}"#, Quoted(name))?;
        if let Some(value) = value {
            let mut info = Buffer::default();
            describe(&mut info, value)?;
            write!(out, r#","detail":{}"#, Quoted(&info.0))?;
        }
        out.write_char('}')?;
    }
    out.write_char(']')?;
    Ok(())
}
