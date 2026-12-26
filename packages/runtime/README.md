# @laylark/runtime

`@laylark/runtime` runs the Laylark 0.2 WebAssembly core in a browser or
Node.js 22+. It has no runtime dependencies and bundles the compiled
`laylark_wasm.wasm` module under `@laylark/runtime/wasm` (callers may also
supply their own compiled `WebAssembly.Module` or bytes). No service, DOM,
network fetch or filesystem access is required by the runtime.

## Installation & quick start

```bash
npm install @laylark/runtime
```

```js
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { createWorkerRuntime } from "@laylark/runtime";

const source = `from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="box_cell", tech=T)
def box_cell():
    place(box((0, 0), (2, 1)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(box_cell())
`;

const wasmBytes = await readFile(createRequire(import.meta.url).resolve("@laylark/runtime/wasm"));
const runtime = await createWorkerRuntime(wasmBytes);
try {
  const project = { entryFile: "main.lyk", files: { "main.lyk": source } };
  const symbols = await runtime.load(project);
  const recording = await runtime.record(project);
  const gds = await runtime.artifact("gds");
  const report = JSON.parse(new TextDecoder().decode(await runtime.checkAll("full")));
} finally {
  await runtime.close();
}
```

## Development from source

Build the Rust module from `impl/` with
`cargo build --locked --profile wasm --target wasm32-unknown-unknown -p laylark-wasm`.
For tests, point `LAYLARK_WASM` at the resulting `laylark_wasm.wasm` if
your Cargo target directory differs from the workspace default. Run
`npm test` in this directory. Build the debug CLI with
`cargo build --locked -p laylark-cli` from `impl/` or set `LAYLARK_CLI` to
its absolute path to include the live native/Wasm parity test. The test
starts a temporary loopback session, checks the raw reply bytes and both
runtime clients, then shuts it down. To build and smoke-test the publishable
tarball locally, run `node scripts/pack_npm.mjs` from the repository root.

Check the declaration fixtures with TypeScript 5.9.3 by running
`tsc --strict --noEmit --module NodeNext --target ES2022 --lib ES2022,DOM tests/types.ts`
and repeating with `ES2022,WebWorker`.

Use `createRuntime` for synchronous calls after asynchronous compilation.
`createWorkerRuntime` starts a dedicated module worker and returns the same
methods as promises. Both accept the optional `{ limit, viewport }` settings.
The worker client assigns each envelope a strictly increasing positive
safe integer ID, independent of the display request and transaction IDs.
Concurrent calls to `close()` share one promise.
The logical session ceiling defaults to 256 MiB. The maximum is 512 MiB.
The input workspace is a map of relative paths to UTF-8 text or bytes
(512 files and 8 MiB total). Control messages are limited to 64 KiB.
Each operation has a bounded share of the session. The allocator can reuse
freed storage while the linear memory size stays at its high-water mark.

## Snapshots

Every module starts with `from __future__ import laylark_0_2`. A 0.1 marker
gives `E1-1`. A plain `entryFile` uses the virtual workspace as root
`workspace`. To load `@lib/unit.lyk` from a design, bind the local slot
`lib` to a mounted root. Nested options use Appendix E.5 field names.

```js
const project = {
  files: { "src/main.lyk": source, "vendor/unit.lyk": library },
  entryRoot: "design", entryFile: "main.lyk", entryName: "main",
  roots: {
    design: { path: "src", mounts: { lib: "cells" } },
    cells: { path: "vendor", label: "Vendor cells",
      gds_names: [{ pattern: "*", template: "V_{name}" }] },
  },
  checkLevel: "full",
};
const recording = await runtime.record(project);
```

`loadOverrides` is an array of one-hop redirects. Each row specifies
`caller_root`, optional `caller_file`, `from_path`, `from_symbol`, `to_root`,
`to_path` and `to_symbol`. The file-specific match wins. `netlistMap` maps
logical names to complete overrides with `path` and optional `format`,
`section`, `roots` and `md5`. Use `gdsPaths` for GDS search directories.
Search lists accept up to 64 directories. Reports use opaque search root
names. `load()` returns the navigation `path` and logical `root` and `file`
for every module. Use the logical pair for diagnostics and source watches.

For Route 1 supply `singleCell` in place of entry selection. The technology
can live in another root. Use exact E.1 rationals and typed arguments to
keep integers and rational values distinct. Numeric tags apply at the top
level of each positional or keyword argument. Nested lists and sets take
structural values. E.5 rejects `tuple` and `dict` with `E4-10`. The native
evaluator reports `E5-1` for a well-formed `entries` object.

```js
const nm = { num: "1", den: "1000", text: "0.001" };
const singleCell = {
  root: "cells", file: "unit.lyk", cell: "unit", name: "sample",
  tech: { root: "design", file: "main.lyk", class: "T" },
  dbu: nm, grid: nm, pos_args: [{ kind: "int", value: 4 }],
  args: { w: { kind: "num", value: "2" } },
};
await runtime.record({ files: project.files, roots: project.roots, singleCell });
```

Alternatively, `evalConfig` accepts an E.5 object or a workspace file path.
Supply the document as UTF-8 text or bytes in `files` for file-based input.
For example, `runtime.record({ files, evalConfig: "cfg/eval-config.json" })`
resolves directory grants relative to `cfg`. Inline objects use the workspace
directory. The document requires `schema: "laylark.eval_config"`,
`schema_version: "0.2"` and `roots`. Keep it within 64 KiB. File input
retains exact JSON integers. Duplicate keys give `E4-10` with a JSON pointer
relative to the configuration document. Relaxations require explicit
`mode: "lenient"`, including when using direct options. Only `cache` and
`steps` can accompany `evalConfig` as additional project options.

Loading evaluates module definitions without calling an entry. A successful
record replaces the session snapshot and advances its revision. A failure
preserves the previous snapshot. Use `replay()` to verify all products,
or pass `replayInterval` a node, its cold occurrence, a nonempty half-open
element range and both hashes from the recording. The current core reruns
the entire entry before returning encoded provenance. Use decimal strings
for all 64-bit controls. A stale identity or changed hash rejects the request.

`artifact` returns caller-owned bytes. The available kinds are `gds`,
`sidecar`, `manifest`, `evidence`, `report`, and node-addressed `segment`,
`origins` and `page`. The page number is zero-based. `checkAll` and
`checkWith` return canonical UTF-8 report bytes for all logical roots or
one selected logical root. `check()` honors the recorded `checkTops` selection.
All three use the configured level (default `"auto"`) unless overridden.
Pass `"full"` to include screened child assertions. The 0.2 checker reads
the exact retained evidence, embedded netlists and GDS offline. Inspect
`completed` on the report and on each top before interpreting verdicts.
Deferred netlist diagnostics such as `E14-6` and `E14-7` abort the affected
top while preserving sibling results and the evaluation artifacts.
Errors carry a numeric status
or diagnostic code and the original structured diagnostic when available.

## Query the retained recording

Both runtimes expose `pick`, `source`, `search` and `exact`. Each method takes
one object and returns the JSON reply directly (a promise in the Worker).
Capture the stamp along with the displayed data. Supply a positive decimal
`request` increasing across queries and display begins, even after changing
the viewport or recording. Use group zero. A stale stamp or reused ID
rejects with code 5. Queries leave both stamp fields unchanged.

```js
const { revision, view } = await runtime.state();
const ticket = { revision, view, group: 0 };
const node = recording.roots[0];
const pick = await runtime.pick({
  ...ticket, request: "1", root: node, window: ["0", "0", "0", "0"],
  layers: [[1, 0]], mode: "through", limit: 8, max_depth: 32,
  work: "1000000", path_scratch: "1048576",
});
if (pick.stage === "exact" && pick.hits[0]?.ordinal != null) {
  const { node, ordinal, path } = pick.hits[0];
  const origin = await runtime.source({
    ...ticket, request: "2", node, ordinal, tier: "default", root: 0, path,
  });
  const value = await runtime.exact({ ...ticket, request: "3", node, ordinal });
  if (origin.status === "ok") console.log(origin.trace[0].source);
  if (value.status === "ok") console.log(value.element.dimensions, value.element.area);
}
const page = await runtime.search({
  ...ticket, request: "4", file: "workspace/main.lyk", lines: [5, 7],
  tier: "default", offset: "0", limit: 16,
});
```

Pick windows are closed root-dbu boxes. Level picks can select immediate
instances. Through picks descend to elements. For source, give the root
submission index with the hit path or use the occurrence's `cold` value.
Resident returns executed statement ranges, default traces element origins,
and complete requests a verified one-element replay with loop bindings.
Search uses one-based lines or zero-based decimal byte offsets, with an
exclusive end. Continue with `next` until null. Keep `empty_emitted` distinct
from `unexecuted`. Exact uses local i32 dbu points and exact dimension and
area strings. Omit the ordinal for structure and argument data alone.

Treat coarse hits, pending needs and unavailable results as incomplete.
Reduce the page size on reply pressure (64 KiB). For the raw exchange use
`request({ op: "pick", ...fields })` and read `.control`. See the
[I-07 JSON contract](../../impl/interfaces/I-07-session.md#631-retained-recording-json).

## Display transport

Use `state()` for the current revision and view token. Keep assets in
host memory. Before starting a render, obtain each required page and its
segment header and optional origins from `artifact` or an external store.
Use `request` for a viewport, budget, render or cancellation control.
For `need`, respond with `feed(ticket, bytes)`. For pending work and
report messages, call `poll()`. Every call returns a control and a copied
binary buffer. Stage frames with consecutive sequence numbers. Install
only a complete transaction and keep the preview flag until the next draw.
Use `request({ op: "invalidate" })` to release the retained snapshot after
configuration, netlist or GDS changes. For edits to source files use the
`revision` captured when the watch was installed and the logical pairs
from `recording.sources`. You can also pass a module from `load().modules`
directly. The runtime sends only its logical `root` and `file` to Wasm.

```js
const { revision } = await runtime.state();
const { control } = await runtime.request({
  op: "invalidate", revision, files: [{ root: "cells", file: "unit.lyk" }],
});
if (control.op === "invalidate") {
  // Re-submit the edited workspace. The old recording has been released.
  console.log(control.revision, control.view);
}
```

An unrelated edit returns `reply` without advancing either counter. A stale
revision is rejected. Each matching batch advances once, including changes
through a directory alias. The invalidate response always carries both
decimal counters.

If Wasm traps, the wrapper creates a fresh generation and throws a
`RuntimeError` with code `trap`. Discard old tickets and resubmit inputs.
