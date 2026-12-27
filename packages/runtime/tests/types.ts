// Compile under both DOM and WebWorker. All assertions are type-only fixtures.
import { createRuntime, createWorkerRuntime } from "@laylark/runtime";
import type { Argument, Control, Decimal, EvalConfig, Project, Reply, RgbaPatch, RgbaRenderRequest,
  RgbaStreamSummary, SingleCell, SourceFile, ViewportTextReply, ViewportTextRequest,
  WorkerRuntime } from "@laylark/runtime";
import "@laylark/runtime/worker";

const files = { "src/main.lyk": "", "vendor/lib.lyk": new Uint8Array() };
const roots = {
  app: { path: "src", mounts: { api: "lib" } },
  lib: { path: "vendor", label: null, gds_names: [{ pattern: "*", template: "V_{name}" }] },
} as const;
const nm = { num: "1", den: "1000", text: "0.001" };
const single: SingleCell = {
  root: "app", file: "main.lyk", cell: "unit", dbu: nm, grid: nm,
  tech: { root: "lib", file: "lib.lyk", class: "Process" },
  pos_args: [{ kind: "int", value: 4 }], args: { width: { kind: "num", value: "4" } },
  netlists: { main: { path: "main.sp", roots: ["nets"] } },
  netlist_binding: { netlist: "main", subckt: "unit", netmap: null },
};
const positiveArguments: readonly Argument[] = [
  [1, "value", true, null], { set: [1, 2] }, { list: [{ layer: [1, -1] }, nm] },
  { type: "string", description: "tagged" },
];
void positiveArguments;
const config: EvalConfig = {
  schema: "laylark.eval_config", schema_version: "0.2", roots, single_cell: single,
  check_tops: ["root:0"], check_level: "full", netlist_map: { main: { path: "x.sp", roots: null } },
};
const mapped: Project = {
  files, roots, entryRoot: "app", entryFile: "main.lyk", entryName: "main",
  loadOverrides: [{ caller_root: "app", caller_file: null, from_path: "@api/lib.lyk",
    from_symbol: "unit", to_root: "lib", to_path: "fix.lyk", to_symbol: "patched" }],
};
declare const wasm: WebAssembly.Module;
const runtime = await createRuntime(wasm);
const worker: WorkerRuntime = await createWorkerRuntime(wasm);
const source: SourceFile = runtime.load(mapped).modules[0];
runtime.record({ files, roots, singleCell: single });
runtime.record({ files, evalConfig: config });
await worker.record({ files, evalConfig: "eval-config.json" });
const gdsRec = runtime.recordGds(new Uint8Array(), { name: "chip.gds" });
const gdsWorkerRec = await worker.recordGds(new ArrayBuffer(0));
const gdsFlag: true = gdsRec.readonly_gds && gdsWorkerRec.readonly_gds;
void gdsFlag;
const checked: Uint8Array = await worker.check();
const watch: Control = { op: "invalidate", revision: "2", files: [source] };
const { control } = await worker.request(watch);
if (control.op === "invalidate") {
  const view: Decimal = control.view;
  const stamp: Reply = { op: "invalidate", revision: control.revision, view };
  void stamp;
}
void checked;

const ticket = { revision: "2", view: "1", request: "1", group: 0 };
const pick = { ...ticket, root: 1, mode: "through", layers: [[1, 0]],
  window: ["-1", "0", "2", "3"], max_depth: 8, limit: 2, work: "10000", path_scratch: "65536" } as const;
const lookup = { ...ticket, request: "2", tier: "default", node: 2, ordinal: "0", cold: "2" } as const;
const search = { ...ticket, request: "3", tier: "resident", file: "app/main.lyk",
  lines: [3, 5], offset: "0", limit: 8 } as const;
const exact = { ...ticket, request: "4", node: 2, ordinal: "0" };
for (const r of [runtime, worker]) {
  const result = await r.pick(pick);
  if ("stage" in result && result.stage === "exact") {
    const path = result.hits[0].path;
    const row = await r.source({ ...lookup, cold: undefined, root: 0, path });
    if (row.status === "ok") {
      const loc: SourceFile | null | undefined = row.trace?.[0].source;
      void loc;
    }
  }
  const page = await r.search(search);
  if (page.status === "hit") {
    const offset: Decimal | null = page.next;
    void offset;
  }
  const value = await r.exact(exact);
  if (value.status === "ok") {
    const area: string | null | undefined = value.element?.area;
    void area;
  }
}
runtime.request({ ...lookup, op: "source" });
await worker.search({ ...ticket, tier: "default", file: "lib/lib.lyk", bytes: ["1", "3"], offset: "0", limit: 1 });
// @ts-expect-error Signed dbu coordinates must be strings.
runtime.pick({ ...pick, window: [0, 0, 1, 1] });
// @ts-expect-error Both counters are required.
worker.exact({ request: "5", revision: "2", group: 0, node: 1 });
// @ts-expect-error Use exactly one coordinate system per page.
runtime.search({ ...search, bytes: ["0", "12"] });
// @ts-expect-error A physical path excludes a cold occurrence.
worker.source({ ...lookup, root: 0, path: [] });

// @ts-expect-error An invalidation always carries both counters.
const missingView: Reply = { op: "invalidate", revision: "2" };
// @ts-expect-error File notifications require a revision.
runtime.request({ op: "invalidate", files: [source] });
// @ts-expect-error A root is mandatory even for workspace files.
runtime.request({ op: "invalidate", revision: "2", files: [{ file: "main.lyk" }] });
// @ts-expect-error E.5 documents and inline routing cannot be combined.
runtime.record({ files, evalConfig: config, roots });
// @ts-expect-error Single-cell and ordinary entry selection are mutually exclusive.
runtime.record({ files, singleCell: single, entryFile: "main.lyk" });
// @ts-expect-error Removed package routing is not a 0.2 project option.
runtime.load({ files, entryFile: "main.lyk", packagePaths: [] });
// @ts-expect-error Removed package redirects are not accepted either.
runtime.record({ files, entryFile: "main.lyk", packageMap: [] });
// @ts-expect-error Config schema versions are exact.
const stale: EvalConfig = { ...config, schema_version: "0.1" };
// @ts-expect-error Keep rational values distinct from integers.
const invalidNum: Argument = { kind: "num", value: 4 };
// @ts-expect-error Null is invalid for a declared netlist's roots.
const invalidCell: SingleCell = { ...single, netlists: { main: { path: "a", roots: null } } };
// @ts-expect-error Load overrides require a complete symbol target.
runtime.record({ files, entryFile: "main.lyk", loadOverrides: [{ caller_root: "app" }] });
// @ts-expect-error E.5 rejects tuple encodings.
const tuple: Argument = { tuple: [3, 2] };
// @ts-expect-error E.5 rejects dict encodings.
const dict: Argument = { dict: [["a", 3]] };
// @ts-expect-error Native E.5 cannot evaluate entries as a single-cell argument.
const entries: Argument = { entries: [["a", 3]] };
// @ts-expect-error Nested list elements are structural values, not tagged arguments.
const nested: Argument = { list: [{ kind: "num", value: "1" }] };
// @ts-expect-error Relaxation settings require explicit lenient mode.
runtime.record({ files, entryFile: "main.lyk", mode: "conservative", lenient: { sqrt_floor_to: nm } });
// @ts-expect-error Omitted mode defaults to conservative.
const implicit: EvalConfig = { schema: "laylark.eval_config", schema_version: "0.2", roots, single_cell: single, lenient: {} };
runtime.record({ files, entryFile: "main.lyk", mode: "lenient", lenient: { sqrt_floor_to: nm } });

const rgbaReq: RgbaRenderRequest = {
  root: null, maxDepth: 4, generation: "gen-1", token: 1, attempt: 1,
  dbuPerPx: [10, 1], anchorDbu: [0, 0], anchorWorldPx: ["0", "0"], rectRelPx: [0, 0, 128, 128],
  ks: 1, precisionPx: 0, engineMode: "direct", stage: "center", styleRevision: 1,
  background: [15, 23, 42],
  objectFilter: { shapes: true, text: true, pins: true, cells: "full", externalGds: "frame" },
  cellFrames: { cellStroke: [8, 121, 98], extStroke: [180, 83, 9], visibleLayers: [[1, 0]] },
  passes: [{ layers: [[1, 0]], fill: [255, 0, 0], frame: [255, 255, 255], cross: null, text: null,
    pattern: ["*.", ".*"], dash: "", dashScale: false, width: 1, opacity: 0.5 }],
};
const syncSummary: RgbaStreamSummary = runtime.renderRgba(
  rgbaReq,
  (p: RgbaPatch) => { const n: number = p.data.byteLength; void n; },
  () => false,
);
const asyncSummary: RgbaStreamSummary = await worker.renderRgba(rgbaReq, p => { void p.rect; });
worker.cancelRgba(rgbaReq.token);
void [syncSummary, asyncSummary];

const vtReq: ViewportTextRequest = {
  root: null, maxDepth: null, window: ["-100", "-100", "100", "100"], layers: [[1, 0]],
  objectFilter: { shapes: true, text: true, pins: false, cells: "full", externalGds: "full" },
  limit: 2000, minHeightDbu: 2.0, defaultTextHeightDbu: 100.0, fixedPxLayers: [],
  layerDefaultHeightDbu: [[[1, 0], 50.0]],
};
const vtSync: ViewportTextReply = runtime.viewportTexts(vtReq);
const vtAsync: ViewportTextReply = await worker.viewportTexts(vtReq);
void [vtSync.items[0]?.m[0], vtAsync.truncated];
// @ts-expect-error ViewportTextRequest window requires Decimal strings.
runtime.viewportTexts({ ...vtReq, window: [0, 0, 10, 10] });
