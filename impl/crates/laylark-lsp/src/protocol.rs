//! Lifecycle, notifications and language requests.
use std::fmt::Write;

use crate::document::{Analysis, Document, Position};
use crate::json::Json;
use crate::server::envelope;
use crate::wire::Buffer;
use crate::{CANCELLED, CLOSED, INVALID, LIMIT, METHOD, NOT_READY, PARAMS, Result};
use crate::{browse::Browse, reports::Reports, workspace::Snapshot};

const CAPABILITIES: &str = concat!(
    r#"{"capabilities":{"positionEncoding":"utf-16","#,
    r#""textDocumentSync":{"openClose":true,"change":1,"save":{"includeText":false}},"#,
    r#""completionProvider":{"triggerCharacters":["."]},"#,
    r#""documentSymbolProvider":true,"referencesProvider":true,"definitionProvider":true,"hoverProvider":true,"documentFormattingProvider":true}}"#
);

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    New,
    Waiting,
    Ready,
    Shutdown,
}

#[derive(Default)]
pub(crate) struct Session {
    phase: Phase,
    pub exit: Option<u8>,
    documents: Vec<Document>,
    // Cache at most one checked tree. Invalidate on any document mutation.
    analysis: Option<(usize, Analysis)>,
    pub workspace: Option<crate::Workspace>,
    loaded: Option<(usize, Snapshot)>,
    published: Vec<crate::reports::Publication>,
}

fn document(params: &Json) -> Result<(&Json, &str)> {
    let doc = params.get("textDocument").ok_or(PARAMS)?;
    let uri = doc.get("uri").and_then(Json::text).ok_or(PARAMS)?;
    if uri.is_empty() || uri.len() > 8192 || uri.chars().any(char::is_control) {
        return Err(PARAMS);
    }
    Ok((doc, uri))
}

fn cursor(params: &Json) -> Result<Position> {
    let p = params.get("position").ok_or(PARAMS)?;
    let field =
        |key| p.get(key).and_then(Json::int).and_then(|v| u32::try_from(v).ok()).ok_or(PARAMS);
    Ok(Position { line: field("line")?, character: field("character")? })
}

impl Session {
    pub(crate) fn dispatch(
        &mut self,
        value: &Json,
        cancelled: bool,
        output: &mut Buffer,
    ) -> Result<()> {
        let Ok((method, id, params)) = envelope(value) else {
            return output.response(None, Err(INVALID));
        };
        if let Some(id) = id {
            let mut result = Buffer::default();
            let status = self.request(method, params, cancelled, &mut result);
            output.response(Some(id), status.map(|()| result.0.as_str()))
        } else {
            // Invalid notifications never generate JSON-RPC responses.
            match self.notify(method, params, output) {
                Err(PARAMS | CLOSED) => Ok(()),
                result => result,
            }
        }
    }

    fn request(
        &mut self,
        method: &str,
        params: &Json,
        cancelled: bool,
        out: &mut Buffer,
    ) -> Result<()> {
        if self.phase == Phase::Shutdown {
            return Err(INVALID);
        }
        if method == "initialize" {
            if self.phase != Phase::New {
                return Err(INVALID);
            }
            if !matches!(params, Json::Object(_)) {
                return Err(PARAMS);
            }
            out.write_str(CAPABILITIES)?;
            self.phase = Phase::Waiting;
            return Ok(());
        }
        if self.phase == Phase::New {
            return Err(NOT_READY);
        }
        if method == "shutdown" {
            if !matches!(params, Json::Null) {
                return Err(PARAMS);
            }
            self.phase = Phase::Shutdown;
            return Ok(out.write_str("null")?);
        }
        if !matches!(
            method,
            "textDocument/formatting"
                | "textDocument/hover"
                | "textDocument/definition"
                | "textDocument/references"
                | "textDocument/documentSymbol"
                | "textDocument/completion"
        ) {
            return Err(METHOD);
        }
        if cancelled {
            return Err(CANCELLED);
        }
        let (_, uri) = document(params)?;
        let i = self.index(uri).ok_or(CLOSED)?;
        let doc = self.documents.get(i).ok_or(CLOSED)?;
        if method == "textDocument/formatting" {
            if let Some(options) = params.get("options")
                && (!matches!(options, Json::Object(_))
                    || options.get("tabSize").is_some_and(|n| !matches!(n.int(), Some(1..)))
                    || options.get("insertSpaces").is_some_and(|v| !matches!(v, Json::Bool(_))))
            {
                return Err(PARAMS);
            }
            return doc.formatting(out);
        }
        let symbols = method == "textDocument/documentSymbol";
        let offset = if symbols { 0 } else { doc.offset(cursor(params)?)? };
        let completion = method == "textDocument/completion";
        let dot =
            if completion { crate::complete::dot(doc.text()?, offset as usize) } else { None };
        self.checked(i)?;
        let (_, analysis) = self.analysis.as_ref().ok_or(CLOSED)?;
        let mut temporary = None;
        if let Some(ws) = &self.workspace {
            if self.loaded.as_ref().is_none_or(|(key, _)| *key != i) {
                self.loaded = None;
                self.loaded = ws.load(&mut self.documents, i, None)?.map(|s| (i, s));
            }
            if let Some(at) = dot
                && self.loaded.as_ref().is_some_and(|(_, s)| s.loaded.is_err())
            {
                temporary = ws.load(&mut self.documents, i, Some(at..offset as usize))?;
            }
        }
        let snapshot = temporary.as_ref().or_else(|| self.loaded.as_ref().map(|(_, s)| s));
        let view = snapshot.and_then(Browse::new);
        let doc = self.documents.get(i).ok_or(CLOSED)?;
        if completion {
            if let (Some(ws), Some(snapshot), Some(raw)) =
                (&self.workspace, snapshot, crate::complete::symbol_path(analysis, offset))
            {
                return crate::complete::symbols(ws, snapshot, &self.documents, doc, raw, out);
            }
            return crate::complete::answer(view.as_ref(), analysis, dot, out);
        }
        if symbols {
            return crate::navigation::symbols(
                self.workspace.as_ref().zip(view.as_ref()),
                doc,
                analysis,
                out,
            );
        }
        if method == "textDocument/references" {
            let include = match params.get("context").and_then(|c| c.get("includeDeclaration")) {
                Some(Json::Bool(include)) => *include,
                None => false,
                _ => return Err(PARAMS),
            };
            return crate::navigation::references(
                self.workspace.as_ref().zip(view.as_ref()),
                &self.documents,
                doc,
                analysis,
                offset,
                include,
                out,
            );
        }
        let hover = method == "textDocument/hover";
        if let (Some(ws), Some(view)) = (&self.workspace, view)
            && view.answer(ws, &self.documents, doc, offset, hover, out)?
        {
            return Ok(());
        }
        crate::navigation::answer(doc, analysis, offset, hover, out)
    }

    fn index(&self, uri: &str) -> Option<usize> {
        self.documents.iter().position(|d| d.uri == uri).or_else(|| {
            if let Some(ws) = &self.workspace
                && let paths = ws.paths(uri)
                && !paths.is_empty()
            {
                return self.documents.iter().position(|d| ws.overlaps(&d.paths, &paths));
            }
            self.documents
                .iter()
                .position(|d| d.paths.is_empty() && crate::workspace::same_file_uri(&d.uri, uri))
        })
    }

    fn checked(&mut self, i: usize) -> Result<(&Document, &Analysis)> {
        if self.analysis.as_ref().is_none_or(|(key, _)| *key != i) {
            self.analysis = None;
            self.analysis = Some((i, self.documents.get(i).ok_or(CLOSED)?.analyze()));
        }
        let (_, analysis) = self.analysis.as_ref().ok_or(CLOSED)?;
        Ok((self.documents.get(i).ok_or(CLOSED)?, analysis))
    }

    fn invalidate(&mut self, i: usize, output: &mut Buffer) -> Result<()> {
        self.loaded = None;
        let changed = self.documents.get(i).ok_or(CLOSED)?;
        let Some(ws) = &self.workspace else { return Ok(()) };
        let mut stale = Vec::new();
        for report in &mut self.published {
            if ws.is_config(changed)
                || changed
                    .paths
                    .iter()
                    .any(|path| report.dependencies.iter().any(|p| ws.affects(p, path)))
            {
                stale.try_reserve(report.uris.len())?;
                stale.append(&mut report.uris);
            }
        }
        self.published.retain(|report| !report.uris.is_empty());
        stale.sort_unstable();
        stale.dedup();
        for old in stale {
            if old != changed.uri && !self.published.iter().any(|r| r.uris.contains(&old)) {
                if let Some(doc) = self.documents.iter().find(|d| d.uri == old) {
                    doc.publish(doc.analyze().file.diagnostic.as_deref(), output)?;
                } else {
                    crate::reports::clear(&old, output)?;
                }
            }
        }
        Ok(())
    }

    fn notify(&mut self, method: &str, params: &Json, output: &mut Buffer) -> Result<()> {
        if method == "exit" {
            self.exit = Some(u8::from(self.phase != Phase::Shutdown));
            return Ok(());
        }
        if method == "initialized" && self.phase == Phase::Waiting {
            self.phase = Phase::Ready;
            return Ok(());
        }
        if self.phase != Phase::Ready {
            return Ok(());
        }
        let (item, uri) = document(params)?;
        let current = self.index(uri);
        let i = match method {
            "textDocument/didClose" => {
                let i = current.ok_or(CLOSED)?;
                self.invalidate(i, output)?;
                self.analysis = None;
                let closed = self.documents.swap_remove(i);
                if self.is_config(&closed) {
                    self.refresh();
                }
                return closed.publish(None, output);
            }
            "textDocument/didSave" => current.ok_or(CLOSED)?,
            "textDocument/didOpen" | "textDocument/didChange" => {
                let version = item.get("version").and_then(Json::int).ok_or(PARAMS)?;
                let text = if method == "textDocument/didOpen" {
                    if current.and_then(|i| self.documents.get(i)).is_some_and(|d| d.uri == uri) {
                        return Err(PARAMS);
                    }
                    item.get("text").and_then(Json::text).ok_or(PARAMS)?
                } else {
                    let old = self.documents.get(current.ok_or(CLOSED)?).ok_or(CLOSED)?;
                    if version <= old.version {
                        return Ok(());
                    }
                    let Some(Json::Array(changes)) = params.get("contentChanges") else {
                        return Err(PARAMS);
                    };
                    let mut last = None;
                    for change in changes {
                        if change.get("range").is_some() || change.get("rangeLength").is_some() {
                            return Err(PARAMS);
                        }
                        last = Some(change.get("text").and_then(Json::text).ok_or(PARAMS)?);
                    }
                    last.ok_or(PARAMS)?
                };
                self.replace(current, uri, version, text)?
            }
            _ => return Ok(()),
        };
        self.invalidate(i, output)?;
        let config = self.is_config(self.documents.get(i).ok_or(CLOSED)?);
        if config || method == "textDocument/didSave" {
            self.refresh();
        }
        if config {
            return self
                .documents
                .get(i)
                .ok_or(CLOSED)?
                .publish(self.workspace.as_ref().and_then(|w| w.config_error()), output);
        }
        if method == "textDocument/didSave"
            && let Some(workspace) = &self.workspace
            && let Some(snapshot) = workspace.load(&mut self.documents, i, None)?
        {
            let reports = Reports { workspace, docs: &self.documents, snapshot: &snapshot };
            reports.publish(output, &mut self.published)?;
            self.loaded = Some((i, snapshot));
            return Ok(());
        }
        let (doc, analysis) = self.checked(i)?;
        doc.publish(analysis.file.diagnostic.as_deref(), output)
    }

    fn is_config(&self, doc: &Document) -> bool {
        self.workspace.as_ref().is_some_and(|ws| ws.is_config(doc))
    }

    fn refresh(&mut self) {
        if let Some(ws) = &mut self.workspace {
            self.analysis = None;
            ws.refresh(&self.documents);
            for doc in &mut self.documents {
                ws.locate(doc);
            }
        }
    }

    fn replace(
        &mut self,
        current: Option<usize>,
        uri: &str,
        version: i32,
        text: &str,
    ) -> Result<usize> {
        let uri =
            current.and_then(|i| self.documents.get(i)).map(|d| d.uri.as_str()).unwrap_or(uri);
        let bytes = self
            .documents
            .iter()
            .filter(|d| d.uri != uri)
            .try_fold(text.len() as u64, |n, d| n.checked_add(d.source.bytes().len() as u64))
            .ok_or(LIMIT)?;
        if bytes > 64 * 1024 * 1024 || (current.is_none() && self.documents.len() >= 256) {
            return Err(LIMIT);
        }
        let mut doc = Document::new(uri, version, text)?;
        if let Some(ws) = &self.workspace {
            doc.paths = ws.paths(uri);
            ws.locate(&mut doc);
        }
        self.analysis = None;
        if let Some(i) = current {
            *self.documents.get_mut(i).ok_or(CLOSED)? = doc;
            Ok(i)
        } else {
            self.documents.try_reserve(1)?;
            let i = self.documents.len();
            self.documents.push(doc);
            Ok(i)
        }
    }
}
