# Laylark for VS Code

Open a `.lyk` file in a trusted workspace. The extension uses the Python
TextMate grammar plus Laylark decorators, constants and built-ins. It starts
`laylark lsp` directly over stdio. Install the CLI on PATH or set
`laylark.serverPath` to its absolute path, then reload the window.

By default the server works on individual open documents. To enable imports,
turn on `laylark.workspaceLoading` in user settings and reload with a single
trusted local folder. This grants read access to the folder. Source loading
runs module-level code on save and for language queries. It does not run the
entry point. Configure `laylark.packagePaths` with relative directories such
as `["stdlib"]` if the folder contains versioned packages.

Use Go to Definition, Hover, Trigger Suggest and Format Document. Changes
remain in the editor until saved. There is no bundled interpreter.

## Development

Launch an Extension Development Host with
`code --extensionDevelopmentPath=/absolute/path/to/editors/vscode`.
The extension uses only Node built-ins and the VS Code API. It requires no
dependency installation or build step. To package locally with an installed
VSCE tool, run `vsce package --no-dependencies` in this directory.

MIT licensed. See [LICENSE](LICENSE).
