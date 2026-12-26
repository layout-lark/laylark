'use strict';

const vscode = require('vscode');
const { connect } = require('./client');

let client;
const selector = ['file', 'untitled'].map(scheme => ({ scheme, language: 'laylark' }));
const matches = doc => vscode.languages.match(selector, doc) > 0;
const id = doc => ({ uri: doc.uri.toString() });
const range = r => new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);
const location = l => new vscode.Location(vscode.Uri.parse(l.uri), range(l.range));

async function activate(context) {
  const { languages, workspace } = vscode;
  if (!workspace.isTrusted) return;
  const config = workspace.getConfiguration('laylark');
  const args = ['lsp'];
  const folders = workspace.workspaceFolders;
  if (config.get('workspaceLoading') && folders?.length === 1) {
    const uri = folders[0].uri;
    if (uri.scheme === 'file' && !uri.authority) {
      args.push('--workspace', uri.fsPath);
      for (const path of config.get('packagePaths', [])) args.push('--package-path', path);
    }
  }

  const diagnostics = languages.createDiagnosticCollection('laylark');
  context.subscriptions.push(diagnostics);
  const publish = result => {
    const uri = vscode.Uri.parse(result.uri);
    const doc = workspace.textDocuments.find(d => d.uri.toString() === uri.toString());
    if (doc && result.version !== undefined && result.version !== doc.version) return;
    diagnostics.set(uri, result.diagnostics.map(item => {
      const d = new vscode.Diagnostic(range(item.range), item.message, item.severity - 1);
      d.source = item.source;
      d.code = item.code;
      d.relatedInformation = item.relatedInformation?.map(r =>
        new vscode.DiagnosticRelatedInformation(location(r.location), r.message));
      return d;
    }));
  };

  client = connect(config.get('serverPath', 'laylark'), args, publish, error => {
    diagnostics.clear();
    vscode.window.showErrorMessage('Laylark LSP: ' + error.message);
  });
  const { request, notify } = client;
  await request('initialize', { processId: process.pid, rootUri: null, capabilities: {} });
  notify('initialized', {});
  const opened = doc => {
    if (matches(doc)) notify('textDocument/didOpen', {
      textDocument: { ...id(doc), languageId: doc.languageId, version: doc.version, text: doc.getText() },
    });
  };
  const query = async (method, doc, position, token, options) => {
    const version = doc.version;
    const result = await request('textDocument/' + method, {
      textDocument: id(doc), position, options,
    }, token);
    return token.isCancellationRequested || doc.version !== version ? null : result;
  };

  context.subscriptions.push(
    workspace.onDidOpenTextDocument(opened),
    workspace.onDidChangeTextDocument(({ document: doc, contentChanges }) => {
      if (matches(doc) && contentChanges.length) notify('textDocument/didChange', {
        textDocument: { ...id(doc), version: doc.version },
        contentChanges: [{ text: doc.getText() }],
      });
    }),
    workspace.onDidSaveTextDocument(doc => {
      if (matches(doc)) notify('textDocument/didSave', { textDocument: id(doc) });
    }),
    workspace.onDidCloseTextDocument(doc => {
      if (matches(doc)) {
        notify('textDocument/didClose', { textDocument: id(doc) });
        diagnostics.delete(doc.uri);
      }
    }),
    languages.registerDefinitionProvider(selector, {
      async provideDefinition(doc, pos, token) {
        const result = await query('definition', doc, pos, token);
        return result && location(result);
      },
    }),
    languages.registerHoverProvider(selector, {
      async provideHover(doc, pos, token) {
        const result = await query('hover', doc, pos, token);
        if (result) return new vscode.Hover(
          new vscode.MarkdownString().appendCodeblock(result.contents.value, 'laylark'),
          range(result.range));
      },
    }),
    languages.registerCompletionItemProvider(selector, {
      async provideCompletionItems(doc, pos, token) {
        const result = await query('completion', doc, pos, token);
        return result?.map(({ label, detail }) => {
          const item = new vscode.CompletionItem(label);
          item.detail = detail;
          return item;
        });
      },
    }, '.'),
    languages.registerDocumentFormattingEditProvider(selector, {
      async provideDocumentFormattingEdits(doc, options, token) {
        const edits = await query('formatting', doc, undefined, token, options);
        return edits?.map(e => vscode.TextEdit.replace(range(e.range), e.newText));
      },
    }),
  );
  workspace.textDocuments.forEach(opened);
}

module.exports = { activate, deactivate: () => client?.shutdown() };
