/** Decimal integer strings preserve wire values beyond the JS safe integer range. */
export type Decimal = string;
export type Digest = string;
export type WasmSource = WebAssembly.Module | ArrayBuffer | Uint8Array;
export type Point = readonly [Decimal, Decimal];
export type Box = readonly [Decimal, Decimal, Decimal, Decimal];
export interface Ratio { num: Decimal; den: number }
export interface Grid {
  center: readonly [Ratio, Ratio];
  dbu_per_pixel: Ratio;
  dpr: Ratio;
  offset: readonly [number, number];
  cross_width: number;
  halo: boolean;
  k?: number;
}
export interface Viewport { op: "view"; device_box: Box; grid: Grid; credit: Decimal }
export interface Options { limit?: number; viewport?: Viewport }
export interface State { generation: number; revision: Decimal; view: Decimal; memoryBytes: number }
export interface SourceFile { root: string; file: string }
export interface MountedRoot {
  path: string;
  label?: string | null;
  mounts?: Readonly<Record<string, string>> | null;
  gds_names?: readonly { pattern: string; template: string }[] | null;
}
export interface LoadOverride {
  caller_root: string;
  caller_file?: string | null;
  from_path: string;
  from_symbol: string;
  to_root: string;
  to_path: string;
  to_symbol: string;
}
interface Netlist {
  path: string;
  format?: string | null;
  section?: string | null;
  md5?: string | null;
}
export interface NetlistOverride extends Netlist { roots?: readonly string[] | null }
export interface Exact { num: Decimal; den: Decimal; text: string }
export type LogicalBytes = { utf8: string } | { bytes_hex: string };
/** Structural values supported by the E.5 single-cell evaluator. */
type StructuralValue = null | boolean | string | number | Exact | LogicalBytes
  | { layer: readonly [number, number] } | { type: string; description: string }
  | readonly StructuralValue[] | { list: readonly StructuralValue[] }
  | { set: readonly StructuralValue[] };
/** Numeric tags are allowed only on the argument itself. */
export type Argument = StructuralValue | { kind: "int"; value: number } | { kind: "num"; value: string };
export interface SingleCell extends SourceFile {
  cell: string;
  tech: SourceFile & { class: string };
  dbu: Exact;
  grid: Exact;
  name?: string;
  pos_args?: readonly Argument[];
  args?: Readonly<Record<string, Argument>>;
  libname?: string;
  units?: readonly [Exact, Exact] | LogicalBytes;
  gds_header?: Readonly<Record<string, unknown>>;
  netlists?: Readonly<Record<string, string | (Netlist & { roots?: readonly string[] })>>;
  netlist_binding?: {
    netlist: string;
    subckt: string;
    netmap?: Readonly<Record<string, string>> | null;
    devmap?: Readonly<Record<string, string>> | null;
  } | null;
}
type Roots = Readonly<Record<string, MountedRoot>>;
type Netlists = Readonly<Record<string, NetlistOverride>>;
type Lenient = { sqrt_floor_to?: Exact; grid?: Exact; rounding?: string };
type EvaluationMode = { mode?: "conservative"; lenient?: never }
  | { mode: "lenient"; lenient?: Lenient };
type Limits = Readonly<Record<string, number>>;
type ConfigLevel = "auto" | "full" | number;
/** Appendix E.5 document. Directory grants are relative to the configuration file. */
export type EvalConfig = EvaluationMode & {
  schema: "laylark.eval_config";
  schema_version: "0.2";
  roots: Roots;
  load_overrides?: readonly LoadOverride[];
  netlist_map?: Netlists;
  gds_search_paths?: readonly string[];
  check_level?: ConfigLevel;
  check_tops?: readonly string[];
  resource_limits?: Limits;
  extensions?: Readonly<Record<string, Readonly<Record<string, unknown>>>>;
} & (
  | { entry_root: string; entry_file: string; entry_name?: string | null; single_cell?: null }
  | { single_cell: SingleCell; entry_root?: never; entry_file?: never; entry_name?: null }
);
type ProjectOptions = EvaluationMode & {
  roots?: Roots;
  loadOverrides?: readonly LoadOverride[];
  netlistMap?: Netlists;
  gdsPaths?: readonly string[];
  checkLevel?: ConfigLevel;
  checkTops?: readonly string[];
  resourceLimits?: Limits;
};
type DirectProject = ProjectOptions & { evalConfig?: never } & (
  | ({ entryRoot?: string; entryFile: string; singleCell?: null } &
     ({ entryName?: string | null; entry?: never } | { entryName?: never; entry: string }))
  | { singleCell: SingleCell; entryRoot?: never; entryFile?: never; entryName?: never; entry?: never }
);
type ConfigProject = {
  evalConfig: EvalConfig | string;
  entryRoot?: never; entryFile?: never; entryName?: never; entry?: never; singleCell?: never;
} & { [K in keyof ProjectOptions]?: never };
export type Project = {
  files: Readonly<Record<string, string | Uint8Array>>;
  cache?: boolean;
  steps?: Decimal;
  allowMissingNetlists?: boolean;
} & (DirectProject | ConfigProject);

export type FileIdentity = SourceFile | { file: string; root: number; rel: string };
export type Location =
  | (FileIdentity & { type: "text"; line: number; col: number; end_line: number; end_col: number;
      start_byte: number; end_byte: number })
  | (FileIdentity & { type: "binary"; offset: number })
  | (FileIdentity & { type: "file" })
  | { type: "config"; item: string };
export interface Diagnostic {
  code: string;
  kind: string;
  message: string;
  loc: Location | null;
  context: Record<string, unknown> | null;
  extra: Record<string, unknown>;
  suggestion: string | null;
  related: Array<{ loc: Location; note: string }>;
  error_code?: "memory_limit" | (string & {});
  memory_limit?: boolean;
  suggest_desktop?: boolean;
  limit_bytes?: number;
  session_limit_bytes?: number;
  hint_en?: string;
  hint_zh?: string;
}
export class RuntimeError extends Error {
  constructor(code: string | number, message: string, diagnostic?: Diagnostic);
  readonly code: string | number;
  readonly diagnostic?: Diagnostic;
}
export interface SymbolInfo {
  name: string;
  type: string;
  kind?: "cell" | "entry" | "function";
  parameters?: string[];
}
export interface LoadedProject {
  entry: number;
  modules: Array<SourceFile & { path: string; exports: SymbolInfo[] }>;
  warnings: Diagnostic[];
}

export interface Provenance {
  node: number;
  segment: Digest;
  default_provenance: Digest;
}
export interface RecordedNode extends Provenance { elements: Decimal; pages: Digest[] }
export interface Recording {
  content: Digest;
  roots: number[];
  sources: SourceFile[];
  nodes: RecordedNode[];
  occurrences: Array<{ id: string; node: number; cold: Decimal | null }>;
  missing_netlists?: Array<{ name: string; declared_path: string }>;
  warnings: Diagnostic[];
}
export interface GdsOptions { name?: string }
export interface GdsNode {
  node: number;
  segment: Digest;
  elements: Decimal;
  pages: Digest[];
}
export interface GdsRecording {
  content: Digest;
  roots: number[];
  sources: SourceFile[];
  nodes: GdsNode[];
  occurrences: Array<{ id: string; node: number; cold: null }>;
  warnings: Diagnostic[];
  readonly_gds: true;
  gds_bytes: number;
}
export interface Interval extends Provenance { cold: Decimal; start: Decimal; end: Decimal }
export type CheckLevel = "auto" | "full" | { depth: Decimal };
export type Artifact =
  | [kind: "gds" | "sidecar" | "manifest" | "evidence" | "report" | "inventory"]
  | [kind: "segment", node: number, page?: undefined, segment?: Digest]
  | [kind: "origins", node: number]
  | [kind: "page", node: number, page: number, segment?: Digest];

export interface Stamp { revision: Decimal; view: Decimal }
export interface Key extends Stamp { request: Decimal; tx_id: Decimal }
export interface PageAddress { node: number; page: number; segment_hash: Digest }
export interface Occurrence extends PageAddress {
  page_hash: Digest;
  offset: Point;
  origins?: Digest;
}
export interface Region extends Key {
  layer: readonly [number, number];
  group: number;
  step: number;
  covered_box: Box;
}
export type Target =
  | { target: "vectors"; kinds: 15; retained_pages?: readonly PageAddress[] }
  | { target: "tiles"; plane_mask: number }
  | { target: "page"; node: number; page: number; kinds: number };
export type Begin = Region & Target & { op: "tx_begin"; expected: Decimal | null; preview?: boolean };
export type Frame = Key & { op: "frame"; sequence: Decimal };
export type Commit = Key & { op: "tx_commit"; count: Decimal; complete: boolean };
export interface Render {
  op: "render";
  begin: Begin;
  tile: readonly [number, number];
  pages: readonly Occurrence[];
  bitmap: boolean;
  work: Decimal;
  content: Digest;
}
export interface Budget {
  op: "budget";
  limit: Decimal;
  kernel: Decimal;
  evaluator: Decimal;
  serial_minimum: Decimal;
  cpu: Decimal;
  gpu: Decimal;
  credit: Decimal;
}
/** Positive, increasing request IDs share the display sequence. */
export interface QueryTicket extends Stamp { request: Decimal; group: number }
type Query = QueryTicket & { work?: Decimal };
type LayerPair = readonly [number, number];
export type QueryNeed =
  | { need: "segment"; node: number; hash: Digest | null }
  | { need: "page"; node: number; page: number; hash: Digest }
  | { need: "companion"; node: number; page: number }
  | { need: "blob"; hash: Digest }
  | { need: "default"; node: number }
  | { need: "complete"; node: number; cold: Decimal | null; ordinal: Decimal }
  | { need: "routes" | "identities" };
type Answer = QueryTicket & { op: "reply" };
export type QueryFailure = Answer & (
  | { status: "pending"; pending: QueryNeed }
  | { status: "unavailable"; reason?: "reduce" }
);
export type PickStep = {
  owner: number; child: number; element: Decimal;
  place_seq: Decimal | null; flatten_copy: Decimal | null;
} & ({ kind: "SREF" } | { kind: "AREF"; col: number; row: number });
export interface PickHit {
  node: number; ordinal: Decimal | null; kind: "el" | "text" | "box" | "inst";
  path: PickStep[]; layers: LayerPair[]; pending: QueryNeed | null;
}
export interface PickQuery extends Query {
  /** Root node ID and closed dbu window. Equal corners select a point. */
  root: number; window: Box; layers: readonly LayerPair[]; mode: "level" | "through";
  limit: number; max_depth: number; path_scratch: Decimal;
}
export type PickReply = QueryFailure | (Answer & {
  stage: "coarse" | "exact"; pending: QueryNeed | null;
  task_id: Decimal; truncated: boolean; hits: PickHit[];
});
export type SourceQuery = Query & {
  node: number; ordinal: Decimal; tier: "resident" | "default" | "complete";
} & (
  | { cold?: Decimal | null; root?: never; path?: never }
  /** Zero-based root submission index and physical pick path. */
  | { root: number; path: readonly PickStep[]; cold?: never }
);
export interface SourcePosition extends SourceFile { line: number; column: number; byte: Decimal | null }
type RecordPosition = Omit<SourcePosition, "root" | "file"> & { file: number };
interface Owner { node: number; ordinal: Decimal; cold: Decimal | null; owner: string }
export interface TraceRow {
  source: SourcePosition | null;
  render_source: SourcePosition | null;
  origin: Owner & {
    status: "ok"; kind: "place" | "pin" | "external" | "flatten";
    loc: RecordPosition | null; place_seq: Decimal | null; flatten_copy: Decimal | null;
    slot?: number; render_loc?: RecordPosition | null; pin_name?: LogicalBytes | null;
    original_strname?: LogicalBytes; external_path?: LogicalBytes | null;
    stack: number[];
    cuts: Array<{ first: Decimal; end: Decimal; place_seq: Decimal | null;
      stack: number; position: number | null }>;
  };
}
export interface FrozenArguments {
  version: 1; formals: string[]; slots: Array<{ ref: number } |
    { type: string; tag: string | null; value: unknown }>; display: unknown;
}
export type SourceReply = QueryFailure | (Answer & Owner & {
  status: "ok"; definition: SourcePosition | null;
  statements?: Array<{ file: string; first: number; last: number }>;
  trace?: TraceRow[];
  complete?: { place_seq: Decimal; arguments: FrozenArguments; expression_trace: LogicalBytes | null;
    loops: Array<{ iteration: Decimal; bindings: FrozenArguments }> };
});
export type SearchQuery = Query & {
  /** Logical root/file path and a half-open interval. */
  file: string; tier: "resident" | "default"; offset: Decimal; limit: number;
} & ({ lines: readonly [number, number]; bytes?: never } | { bytes: Point; lines?: never });
export type SearchHit = { node: number } & (
  | { kind: "executed" | "definition" }
  | { kind: "root"; root: number }
  | { kind: "elements"; first: Decimal; end: Decimal }
  | { kind: "placement"; child: number; place_seq: Decimal | null; first: Decimal; end: Decimal;
      array: { columns: number; rows: number } | null }
);
export type SearchReply = QueryFailure | (Answer & {
  status: "hit" | "empty_emitted" | "unexecuted" | "unavailable";
  next: Decimal | null; pending: QueryNeed | null; hits: SearchHit[];
});
export interface ExactQuery extends Query { node: number; ordinal?: Decimal | null }
export interface ExactElement {
  ordinal: Decimal; layer: LayerPair | null; points: [number, number][];
  kind: "rectangle" | "boundary" | "path" | "text" | "sref" | "aref" | "raw";
  rawKind?: "rectangle" | "boundary" | "path" | "text" | "sref" | "aref" | "node" | "raw";
  orientation?: number; name?: LogicalBytes; text?: LogicalBytes; raw?: LogicalBytes;
  presentation?: number;
  width?: number; pathtype?: number; start?: number; end?: number; columns?: number; rows?: number;
  transform?: { flags: number; mag: number[] | null; angle: number[] | null };
  dimensions: { min: Point; max: Point; width: string; height: string } | null;
  area: string | null;
}
export type ExactReply = QueryFailure | (Answer & {
  status: "ok"; node: number; args: FrozenArguments | null; annotation_bytes: LogicalBytes | null;
  structure: { structure_name: LogicalBytes; segment_hash: Digest | null;
    spatial_bounds: Box | "empty" | "unknown"; declared_bbox: [Point, Point] | null;
    language_bounds: "empty" | "uncomputable" | "unavailable" | { known: [Point, Point] } };
  element: ExactElement | null;
});
export type Rgb = readonly [number, number, number];
export type RgbaCellDisplay = "full" | "frame" | "hide";
export interface RgbaObjectFilter {
  shapes?: boolean;
  text?: boolean;
  pins?: boolean;
  cells?: RgbaCellDisplay;
  externalGds?: RgbaCellDisplay;
}
export interface RgbaCellFrameStyle {
  cellStroke: Rgb;
  cellFill?: Rgb | null;
  cellFillOpacity?: number;
  extStroke: Rgb;
  extFill?: Rgb | null;
  extFillOpacity?: number;
  dash?: readonly number[];
  visibleLayers?: readonly LayerPair[];
}
export interface RgbaPass {
  layers: readonly LayerPair[];
  fill: Rgb | null;
  frame: Rgb | null;
  cross: Rgb | null;
  text: Rgb | null;
  pattern: readonly string[];
  dash: string;
  dashScale: boolean;
  width: number;
  opacity: number;
}
export interface RgbaRenderRequest {
  root?: number | null;
  maxDepth?: number | null;
  generation: string;
  token: number;
  attempt: number;
  dbuPerPx: readonly [number, number];
  anchorDbu: readonly [number, number];
  anchorWorldPx: readonly [Decimal, Decimal];
  rectRelPx: readonly [number, number, number, number];
  ks: number;
  precisionPx: number;
  engineMode: "direct" | "cached" | "auto";
  stage: "center" | "surround";
  styleRevision: number;
  background: Rgb;
  objectFilter?: RgbaObjectFilter | null;
  cellFrames?: RgbaCellFrameStyle | null;
  passes: readonly RgbaPass[];
}
export interface RgbaPatch {
  kind: "final" | "preview_flush" | "progress";
  rect: [number, number, number, number];
  progressDone: number;
  progressTotal: number;
  attempt: number;
  codec: 0;
  data: Uint8Array;
}
export interface RgbaStreamSummary {
  cancelled: boolean;
  unsupported: boolean;
  degradedLayers: [number, number][];
  activeEngine: "direct" | "cached" | (string & {});
  maskCacheBytes: number;
  foldedCount: number;
  elapsedMs: number;
}
export interface ViewportTextRequest {
  root?: number | null;
  maxDepth?: number | null;
  window: Box;
  layers: readonly LayerPair[];
  objectFilter?: RgbaObjectFilter | null;
  limit?: number;
  minHeightDbu?: number | null;
  defaultTextHeightDbu?: number | null;
  fixedPxLayers?: readonly LayerPair[];
  layerDefaultHeightDbu?: readonly (readonly [LayerPair, number])[];
}
export interface ViewportTextAttrs {
  mag?: number;
  angle: number;
  presentation?: number;
  reflect: boolean;
  absMag: boolean;
  absAngle: boolean;
}
export type ViewportTextStep = {
  owner: number;
  child: number;
  element: Decimal;
  place_seq: Decimal | null;
  flatten_copy: Decimal | null;
} & ({ kind: "SREF" } | { kind: "AREF"; col: number; row: number });
export interface ViewportTextItem {
  root: number;
  node: number;
  ordinal: Decimal;
  layer: [number, number];
  text: string;
  local: [number, number];
  world: [number, number];
  m: [number, number, number, number, number, number];
  attrs?: ViewportTextAttrs;
  path: ViewportTextStep[];
}
export interface ViewportTextReply {
  items: ViewportTextItem[];
  truncated: boolean;
}

export type QueryControl = ({ op: "pick" } & PickQuery) | ({ op: "source" } & SourceQuery)
  | ({ op: "search" } & SearchQuery) | ({ op: "exact" } & ExactQuery);
export type Control = QueryControl | Viewport | Budget | Render | Begin | Frame | Commit |
  (Key & { op: "cancel" }) | { op: "stats" }
  | ({ op: "render_rgba" } & RgbaRenderRequest)
  | { op: "cancel_rgba"; token: number }
  | ({ op: "viewport_texts"; revision?: Decimal } & ViewportTextRequest)
  | { op: "invalidate"; revision?: Decimal; files?: never }
  | { op: "invalidate"; revision: Decimal; files: readonly SourceFile[] };
export type Report = Region & (Target | { target: "vectors" }) & {
  op: "report";
  complete: boolean;
  reason: "vector" | "cache_bypass" | "memory" | "credit" | "precision" | "missing" | "unsupported";
};
export type Reply = Begin | Frame | Commit | Report | { op: "pending" }
  | PickReply | SourceReply | SearchReply | ExactReply
  | (Key & { op: "run:cancelled" })
  | { op: "reply"; revision?: Decimal; view?: Decimal; count?: Decimal }
  | { op: "invalidate"; revision: Decimal; view: Decimal }
  | { op: "need"; kind: "segment" | "origins" | "page"; ticket: number; hash: Digest; node: number; page?: number }
  | { op: "product"; kind: string; revision: Decimal; offset: Decimal; total: Decimal; last: boolean }
  | { op: "rgba_patch"; kind: "final" | "preview_flush" | "progress"; token: number; generation: string;
      attempt: number; rect: [number, number, number, number]; progressDone: number; progressTotal: number; codec: 0 }
  | { op: "rgba_done"; summary: RgbaStreamSummary }
  | { op: "stats"; limit: Decimal; pinned: Decimal; decoded: Decimal; scratch: Decimal; transfer: Decimal; display: Decimal };
export interface Exchange { control: Reply; binary: Uint8Array }

export interface Runtime {
  state(): State;
  load(project: Project): LoadedProject;
  record(project: Project): Recording;
  recordGds(bytes: ArrayBuffer | Uint8Array, options?: GdsOptions): GdsRecording;
  replay(): Recording;
  replayInterval(interval: Interval): Uint8Array;
  pick(query: PickQuery): PickReply;
  source(query: SourceQuery): SourceReply;
  search(query: SearchQuery): SearchReply;
  exact(query: ExactQuery): ExactReply;
  renderRgba(
    request: RgbaRenderRequest,
    onPatch?: (patch: RgbaPatch) => void,
    shouldCancel?: () => boolean,
  ): RgbaStreamSummary;
  viewportTexts(request: ViewportTextRequest): ViewportTextReply;
  /** Apply the recorded check_tops and check_level (default all tops, auto). */
  check(): Uint8Array;
  /** Canonical UTF-8 report for all tops, including incomplete and unchecked scopes. */
  checkAll(level?: CheckLevel): Uint8Array;
  checkWith(root: string, level?: CheckLevel): Uint8Array;
  artifact(...args: Artifact): Uint8Array;
  request(control: Control, binary?: Uint8Array): Exchange;
  poll(): Exchange;
  feed(ticket: number, bytes: Uint8Array): Exchange;
  close(): void;
}
export type WorkerRuntime = {
  [K in Exclude<keyof Runtime, "renderRgba">]: (...args: Parameters<Runtime[K]>) => Promise<ReturnType<Runtime[K]>>;
} & {
  renderRgba(request: RgbaRenderRequest, onPatch?: (patch: RgbaPatch) => void): Promise<RgbaStreamSummary>;
  cancelRgba(token: number): void;
};
export function createRuntime(source: WasmSource, options?: Options): Promise<Runtime>;
export function createWorkerRuntime(source: WasmSource, options?: Options): Promise<WorkerRuntime>;
