# Laylark 0.2 language server core

Each `Server` owns one ordered session. Feed binary chunks to `feed` and write
the returned bytes verbatim. At EOF write the result of `finish`. Stop when
`exit_code` is set. An outer Rust error means the host must end the session.
The native `serve` adapter implements that loop. The CLI maps the byte from
`run_stdio(&args)` to its Raw exit type (0 clean, 1 abnormal, 4 host or usage failure).

For cooperative cancellation, enqueue complete or partial frames with `push`
and call `drain` between batches. A cancel notification can cancel queued
requests. Synchronous parsing and formatting already in progress run to
completion. Independent sessions can run in parallel without shared state.

## Documents

`Server::new()`, `serve` and plain `laylark lsp` treat equivalent file URIs as one document and use
single-file static analysis. Full snapshots require increasing versions.
A change list is validated in full before installing its final text.
Close clears diagnostics and releases the snapshot.

## Workspace and mounts

Use `Server::with_workspace(Workspace::new(host, root_uri)?)` with a caller-granted
workspace at host root zero. On native hosts, run `laylark lsp --workspace ABSOLUTE_DIRECTORY`.
The server reads `eval-config.json` in that directory. Without it, the granted
directory is the single logical root `workspace`.

An example configuration for a design with a shared library follows.

```json
{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "entry_root": "design",
  "entry_file": "main.lyk",
  "roots": {
    "design": { "path": "app", "mounts": { "lib": "shared" } },
    "shared": { "path": "lib" }
  }
}
```

In `app/main.lyk`, `load("./local.lyk", "X")` reads a sibling and
`load("@lib/util.lyk", f="scale")` imports `scale` from `lib/util.lyk`.
Each item checks the file-specific and then the root-wide `load_overrides`
before using its original path. A redirect is applied once. Only public
definitions and assignments are exported. Cross-root paths with a private
segment require a redirect to a public target.

Root paths are relative to the configuration directory or absolute within an
existing grant. For a directory outside the workspace, pass a separate
`--allow-root ABSOLUTE_DIRECTORY` for each grant, or supply a `RootKind::Mounted`
host root with its absolute directory name. No LSP message can grant disk
access. Use trusted, stable directory trees as required by the filesystem host.

The server reads the assembly fields of E.5 and also accepts a roots-only
editor configuration. It analyzes the requested document as the I-10 entry.
The most specific mount owns an open file. For equivalent mounts the configured
entry root wins, followed by root ID order. Distinct logical mounts retain
their own slot tables. Open buffers, including the configuration, override
disk contents. Saves refresh the configuration and the project snapshot.

## Language features

Files require `from __future__ import laylark_0_2`. Typing publishes static
diagnostics. Save runs I-10 and publishes diagnostics at the owning URIs.
**Loading runs module-level code** under the default evaluator limits. It
never invokes an entry or opens a declared netlist. Navigation, references,
document symbols and completion load on demand. The session caches one
analysis and one project, invalidated on mutation. A partial member completion
can retry with the suffix blanked in a temporary snapshot.

Each document stores UTF-8 bytes and a line index. LSP ranges use UTF-16.
Diagnostic `data` retains I-00 root IDs, relative files and one-based source
coordinates. Local features remain available after a failed load when the
document still resolves. Formatting returns at most one whole-document edit
using the formatter defaults. Syntax errors yield no edits.

Definition and hover follow resolved bindings, including aliases and declared
technology members. On a load path they show all selected modules. References
cover lexical bindings in the loaded graph and open buffers without scanning
directories. Completion offers module bindings, predeclared names, class
members and loaded exports with callable details. Dynamic receivers, general
type inference and signature help are outside this core.

## Bounds and replay

- Headers allow 64 fields within 8 KiB and bodies 32 MiB. An explicit charset
  must be UTF-8 or UTF8 (case insensitive). Bad framing ends the stream after a
  parse error. A malformed JSON body with known length leaves the next frame
  readable. Each body permits 48 levels and 65,536 JSON values.
- Drain within 1,024 queued messages and 64 MiB of input charge (body bytes
  plus 64 per decoded value). Output is capped at 64 MiB per drain.
- Up to 256 documents share 64 MiB of source text. Exceeding either limit
  during a notification returns an outer resource error. Line indexes, cached
  syntax trees and temporary buffers are additional memory. I-09 and W18
  apply their own default limits.

Run `cargo test --locked -p laylark-lsp` from the workspace. For WASI, set
`CARGO_TARGET_WASM32_WASIP1_RUNNER` to `node <absolute-path-to-xtask/wasi-run.mjs>`
and add `--target wasm32-wasip1 --tests`. The L6 application is outside the
workspace WASI replay set. Both runs assert identical framed bytes against
the same JSON Lines fixtures, including UTF-8 byte counts and CRLF headers.
