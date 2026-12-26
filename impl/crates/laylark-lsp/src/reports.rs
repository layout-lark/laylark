//! Group load diagnostics by the URI that owns the span.
use crate::{
    Result, Workspace,
    document::Document,
    wire::{Buffer, Quoted},
    workspace::Snapshot,
};
use laylark_diag::{Diagnostic, Loc, VPath};
use laylark_eval::EvalError;
use laylark_host::{Entry, Host};
use std::fmt::Write;
use std::ops::Deref;

const MAX_PER_URI: usize = 100;

pub(crate) struct Publication {
    pub dependencies: Vec<VPath>,
    pub uris: Vec<String>,
}

pub(crate) struct Reports<'a> {
    pub workspace: &'a Workspace,
    pub docs: &'a [Document],
    pub snapshot: &'a Snapshot,
}

pub(crate) enum Target<'a> {
    Open(&'a Document),
    Closed(Document),
}
impl Deref for Target<'_> {
    type Target = Document;
    fn deref(&self) -> &Document {
        match self {
            Self::Open(d) => d,
            Self::Closed(d) => d,
        }
    }
}

fn start(uri: &str, version: Option<i32>) -> Result<Buffer> {
    let mut body = Buffer::default();
    write!(
        body,
        r#"{{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{{"uri":{},"#,
        Quoted(uri)
    )?;
    if let Some(v) = version {
        write!(body, r#""version":{v},"#)?;
    }
    body.write_str("\"diagnostics\":[")?;
    Ok(body)
}

fn finish(mut body: Buffer, out: &mut Buffer) -> Result<()> {
    body.write_str("]}}")?;
    out.frame(&body.0)
}

pub(crate) fn clear(uri: &str, out: &mut Buffer) -> Result<()> {
    finish(start(uri, None)?, out)
}

impl Reports<'_> {
    pub(crate) fn document(&self, path: &VPath) -> Result<Option<Target<'_>>> {
        let uri = self.workspace.uri(path, self.docs)?;
        if let Some(doc) = self.docs.iter().find(|doc| doc.uri == uri) {
            return Ok(Some(Target::Open(doc)));
        }
        if !matches!(self.snapshot.host.stat(path), Ok(Some(Entry::File{len})) if len <= u64::from(laylark_syntax::Limits::DEFAULT.source_bytes))
        {
            return Ok(None);
        }
        let Some(bytes) = self.snapshot.host.read(path).ok().flatten() else { return Ok(None) };
        let text = String::from_utf8_lossy(&bytes);
        Ok(Some(Target::Closed(Document::new(&uri, 0, &text)?)))
    }

    pub(crate) fn publish(&self, out: &mut Buffer, published: &mut Vec<Publication>) -> Result<()> {
        let mut uris = Vec::new();
        let diagnostics: &[Diagnostic] = match &self.snapshot.loaded {
            Ok(p) => &p.evaluation().warnings,
            Err(EvalError::Diagnostic(d)) => std::slice::from_ref(d),
            Err(_) => &[],
        };
        let mut groups: std::collections::BTreeMap<&VPath, Vec<&Diagnostic>> = Default::default();
        groups.entry(&self.snapshot.entry).or_default();
        for d in diagnostics {
            let path = d
                .loc
                .as_ref()
                .and_then(Loc::path)
                .and_then(|p| self.snapshot.paths.get(p))
                .unwrap_or(&self.snapshot.entry);
            let group = groups.entry(path).or_default();
            if group.len() >= MAX_PER_URI {
                continue;
            }
            group.try_reserve(1)?;
            group.push(d);
        }
        for (path, items) in groups {
            let Some(doc) = self.document(path)? else { continue };
            let mut body = start(&doc.uri, matches!(doc, Target::Open(_)).then_some(doc.version))?;
            if !items.is_empty() {
                uris.try_reserve(1)?;
                uris.push(doc.uri.clone());
            }
            for (i, d) in items.into_iter().enumerate() {
                if i != 0 {
                    body.write_char(',')?;
                }
                doc.diagnostic(&mut body, d, Some(self))?;
            }
            finish(body, out)?;
        }
        if !uris.is_empty() {
            let mut dependencies = Vec::new();
            dependencies.try_reserve(self.snapshot.paths.len().saturating_add(1))?;
            dependencies.push(self.snapshot.entry.clone());
            dependencies.extend(self.snapshot.paths.values().cloned());
            published.try_reserve(1)?;
            published.push(Publication { dependencies, uris });
        }
        Ok(())
    }
}
