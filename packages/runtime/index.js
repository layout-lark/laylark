import { Binding, decode, MAX_GDS_BYTES, RuntimeError, workspace } from "./abi.js";

export { RuntimeError };
export { createWorkerRuntime } from "./client.js";

const unit = { num: "1", den: 1 };
const queries = new Set(["pick", "source", "search", "exact"]);
const viewport = {
  op: "view", device_box: ["0", "0", "1024", "768"], credit: "16777216",
  grid: { center: [{ num: "0", den: 1 }, { num: "0", den: 1 }],
    dbu_per_pixel: unit, dpr: unit, offset: [0, 0], cross_width: 1, halo: false }
};

function counter(control, field, current, advance = false) {
  if (!Object.hasOwn(control, field)) return current;
  const value = control[field];
  if (typeof value !== "string" || value.length > 20 || !/^(?:0|[1-9][0-9]*)$/.test(value))
    throw new RuntimeError(3, `Invalid ${field}`);
  const n = BigInt(value);
  if (n > 0xffffffffffffffffn || n < BigInt(current) || (advance && value === current))
    throw new RuntimeError(3, `Invalid ${field}`);
  return value;
}

export async function createRuntime(bytes, options = {}) {
  const module = bytes instanceof WebAssembly.Module ? bytes : await WebAssembly.compile(bytes);
  return new Runtime(module, options);
}

class Runtime {
  #module;
  #binding;
  #limit;
  #open;
  #revision;
  #view;
  #generation = 0;

  constructor(module, options) {
    this.#module = module;
    this.#limit = options.limit ?? 0;
    this.#open = { op: "open", lldb_version: 1, vectors: 15, planes: 511, filter_groups: true,
      electrical: { connectivity: false, assertions: false, check_full: false },
      viewport: structuredClone(options.viewport ?? viewport) };
    this.#reset();
  }

  #reset() {
    this.#binding = undefined;
    const binding = new Binding(this.#module, this.#limit);
    try {
      const { control } = binding.request(this.#open);
      this.#binding = binding;
      this.#revision = control.revision;
      this.#view = control.view;
      this.#generation++;
    } catch (error) {
      binding.close();
      throw error;
    }
  }

  #invoke(fn, query) {
    if (!this.#binding) throw new RuntimeError(1, "Session closed");
    try {
      const result = fn(this.#binding);
      const c = result.control;
      if (query) {
        if (c.op !== "reply" || result.binary.length || c.request !== query.request ||
            c.group !== query.group || c.revision !== query.revision || c.view !== query.view ||
            c.revision !== this.#revision || c.view !== this.#view)
          throw new RuntimeError(5, "Mismatched query reply");
        return result;
      }
      const invalidate = c.op === "invalidate";
      if (invalidate && (!Object.hasOwn(c, "revision") || !Object.hasOwn(c, "view")))
        throw new RuntimeError(3, "Incomplete invalidate stamp");
      if (c.op === "reply" || c.op === "product" || invalidate) {
        const revision = counter(c, "revision", this.#revision, invalidate);
        const view = counter(c, "view", this.#view);
        this.#revision = revision;
        this.#view = view;
      }
      return result;
    } catch (error) {
      if (!(error instanceof WebAssembly.RuntimeError)) throw error;
      this.#reset();
      throw new RuntimeError("trap", "Wasm instance replaced. Resubmit the workspace.");
    }
  }

  state() {
    if (!this.#binding) throw new RuntimeError(1, "Session closed");
    return { generation: this.#generation, revision: this.#revision, view: this.#view,
      memoryBytes: this.#binding.memoryBytes };
  }
  request(control, binary) {
    // Loaded modules are valid SourceFiles. The wire format accepts only
    // their logical identity, never navigation paths or export metadata.
    if (control?.op === "invalidate" && Array.isArray(control.files)) {
      const files = control.files.map(row => ({ root: row?.root, file: row?.file }));
      control = { ...control, files };
    }
    return this.#invoke(b => b.request(control, binary), queries.has(control?.op) ? control : null);
  }
  // Keep the caller's stamp, including across the Worker handoff. A stale
  // hit must never be silently relabelled with a newer viewport or recording.
  pick(fields) { return this.request({ ...fields, op: "pick" }).control; }
  source(fields) { return this.request({ ...fields, op: "source" }).control; }
  search(fields) { return this.request({ ...fields, op: "search" }).control; }
  exact(fields) { return this.request({ ...fields, op: "exact" }).control; }
  poll() { return this.#invoke(b => b.poll()); }
  feed(ticket, bytes) { return this.#invoke(b => b.feed(ticket, bytes)); }

  #product(op, fields = {}, input) {
    let r = this.request({ ...fields, op, revision: this.#revision }, input);
    const { kind, total, revision } = r.control;
    const size = Number(total);
    if (!Number.isSafeInteger(size) || size < 0 || size > 512 * 1024 * 1024)
      throw new RuntimeError(3, "Invalid result length");
    const bytes = new Uint8Array(size);
    let cursor = 0;
    for (;;) {
      const { control: c, binary } = r;
      if (c.op !== "product" || c.kind !== kind || c.total !== total || c.revision !== revision ||
          c.offset !== String(cursor) || cursor + binary.length > size ||
          (!binary.length && !c.last)) throw new RuntimeError(3, "Invalid result sequence");
      bytes.set(binary, cursor);
      cursor += binary.length;
      if (c.last) break;
      r = this.poll();
    }
    if (cursor !== size) throw new RuntimeError(3, "Incomplete result");
    if (kind === "diagnostic") {
      const d = JSON.parse(decode(bytes));
      throw new RuntimeError(d.code, d.message, d);
    }
    return bytes;
  }

  #project(op, project) {
    const { fields, binary } = workspace(project);
    return JSON.parse(decode(this.#product(op, fields, binary)));
  }
  load(project) { return this.#project("load", project); }
  record(project) { return this.#project("record", project); }
  recordGds(input, options = {}) {
    const bytes = input instanceof Uint8Array
      ? input
      : input instanceof ArrayBuffer
        ? new Uint8Array(input)
        : ArrayBuffer.isView(input)
          ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
          : null;
    if (!bytes) throw new TypeError("Expected Uint8Array or ArrayBuffer");
    if (bytes.byteLength === 0) throw new RuntimeError("gds:invalid", "GDS file is empty");
    if (bytes.byteLength > MAX_GDS_BYTES) {
      const sessionLimit = this.#limit || 256 * 1024 * 1024;
      const diagnostic = {
        kind: "resource_abort",
        code: "limit:memory",
        message: `GDS file (${bytes.byteLength} bytes) exceeds browser WebAssembly input limit (${MAX_GDS_BYTES} bytes)`,
        loc: null,
        context: null,
        extra: {},
        suggestion: null,
        related: [],
        error_code: "memory_limit",
        memory_limit: true,
        suggest_desktop: true,
        limit_bytes: MAX_GDS_BYTES,
        session_limit_bytes: sessionLimit,
        hint_en: "This GDS file exceeded the browser WebAssembly memory budget. Open it in Laylark Desktop for disk-backed streaming support.",
        hint_zh: "当前 GDS 文件超出浏览器 WebAssembly 内存预算，建议使用桌面版 Laylark Desktop 打开（支持流式分页落盘）。",
      };
      throw new RuntimeError(diagnostic.code, diagnostic.message, diagnostic);
    }
    const fields = {};
    if (options?.name !== undefined) {
      if (typeof options.name !== "string" || !options.name)
        throw new RuntimeError(3, "Invalid GDS file name");
      fields.name = options.name;
    }
    return JSON.parse(decode(this.#product("record_gds", fields, bytes)));
  }
  replay() { return JSON.parse(decode(this.#product("replay"))); }
  replayInterval({ node, cold, start, end, segment, default_provenance }) {
    return this.#product("replay_interval", { node, cold, start, end, segment, default_provenance });
  }
  check() { return this.#product("check"); }
  checkAll(level) { return this.#product("check_all", { level }); }
  checkWith(root, level) { return this.#product("check_with", { root, level }); }
  artifact(kind, node, page, segment) {
    return this.#product("artifact", segment ? { kind, node, page, segment } : { kind, node, page });
  }
  renderRgba(request, onPatch, shouldCancel) {
    const now = () => (typeof performance !== "undefined" ? performance.now() : Date.now());
    const t0 = now();
    let inFlight = false;
    try {
      let r = this.request({ ...request, op: "render_rgba" });
      for (;;) {
        const c = r.control;
        if (c.op === "rgba_done") {
          inFlight = false;
          const summary = c.summary ?? {};
          return { ...summary, elapsedMs: Math.max(0, Math.round(now() - t0)) };
        }
        if (c.op !== "rgba_patch") {
          throw new RuntimeError(3, `Unexpected RGBA reply ${c.op}`);
        }
        inFlight = true;
        if (typeof onPatch === "function") {
          onPatch({
            kind: c.kind,
            rect: c.rect,
            progressDone: c.progressDone,
            progressTotal: c.progressTotal,
            attempt: c.attempt,
            codec: c.codec ?? 0,
            data: r.binary,
          });
        }
        if (typeof shouldCancel === "function" && shouldCancel()) {
          r = this.request({ op: "cancel_rgba", token: request.token });
        } else {
          r = this.poll();
        }
      }
    } catch (error) {
      if (inFlight && this.#binding) {
        try {
          this.request({ op: "cancel_rgba", token: request.token });
        } catch {
          // Best-effort abort so a throwing callback never leaves Wasm mid-stream.
        }
      }
      throw error;
    }
  }
  viewportTexts(request) {
    return JSON.parse(decode(this.#product("viewport_texts", request)));
  }

  close() {
    this.#binding?.close();
    this.#binding = undefined;
  }
}
