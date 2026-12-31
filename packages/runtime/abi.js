// The host owns every returned byte. Never retain a view across a Wasm call.
const utf8 = new TextEncoder();
export const MAX_WORKSPACE_BYTES = 8 * 1024 * 1024;
export const MAX_GDS_BYTES = 32 * 1024 * 1024;
export const MAX_CONTROL_BYTES = 65536;
export const MAX_RGBA_CONTROL_BYTES = 1024 * 1024;
export const decode = bytes => new TextDecoder("utf-8", { fatal: true }).decode(bytes);

export class RuntimeError extends Error {
  constructor(code, message, diagnostic) {
    super(message);
    this.name = "RuntimeError";
    this.code = code;
    this.diagnostic = diagnostic;
  }
}

export class Binding {
  #x;
  #id;
  constructor(module, limit) {
    if (!Number.isInteger(limit) || limit < 0 || limit > 512 * 1024 * 1024)
      throw new RangeError("Invalid session limit");
    this.#x = new WebAssembly.Instance(module, {}).exports;
    if (this.#x.ll_abi_version() !== 1) throw new Error("Unsupported Laylark ABI");
    this.#id = this.#x.ll_session_new(limit) >>> 0;
    this.#check(this.#x.ll_error_code());
  }
  #read(slot) {
    const x = this.#x;
    const ptr = x["ll_" + slot + "_ptr"]() >>> 0;
    const len = x["ll_" + slot + "_len"]() >>> 0;
    return new Uint8Array(x.memory.buffer, ptr, len).slice();
  }
  #check(code) {
    if (code) throw new RuntimeError(code, decode(this.#read("error")));
  }
  #input(bytes, use, maxBytes = MAX_WORKSPACE_BYTES) {
    if (bytes === undefined || bytes.byteLength === 0) return use(0, 0);
    if (!(bytes instanceof Uint8Array) || bytes.byteLength > maxBytes)
      throw new RangeError(`Expected at most ${maxBytes / (1024 * 1024)} MiB of input`);
    const n = bytes.byteLength;
    const ptr = this.#x.ll_alloc(n) >>> 0;
    this.#check(this.#x.ll_error_code());
    try {
      new Uint8Array(this.#x.memory.buffer, ptr, n).set(bytes);
      return use(ptr, n);
    } finally {
      this.#check(this.#x.ll_dealloc(ptr, n));
    }
  }
  #output(status) {
    this.#check(status);
    return { control: JSON.parse(decode(this.#read("result"))), binary: this.#read("binary") };
  }
  request(control, binary) {
    const json = utf8.encode(JSON.stringify(control));
    const maxControl = control?.op === "render_rgba" || control?.op === "viewport_texts"
      ? MAX_RGBA_CONTROL_BYTES
      : MAX_CONTROL_BYTES;
    if (json.length > maxControl) {
      throw new RangeError(`Control exceeds ${maxControl / 1024} KiB`);
    }
    const maxBinary = control?.op === "record_gds" ? MAX_GDS_BYTES : MAX_WORKSPACE_BYTES;
    return this.#input(json, (p, n) => this.#input(binary, (q, m) =>
      this.#output(this.#x.ll_request(this.#id, p, n, q, m)), maxBinary));
  }
  poll() { return this.#output(this.#x.ll_poll(this.#id)); }
  feed(ticket, bytes) {
    if (!Number.isInteger(ticket) || ticket < 1 || ticket > 0xffffffff)
      throw new RangeError("Invalid pull ticket");
    return this.#input(bytes, (p, n) => this.#output(this.#x.ll_feed(this.#id, ticket, p, n)));
  }
  get memoryBytes() { return this.#x.memory.buffer.byteLength; }
  close() { this.#check(this.#x.ll_session_drop(this.#id)); }
}

// Keep E.5 rows intact. Only the public Project envelope has JS-style option names.
const options = {
  entryFile: "entry_file", entryRoot: "entry_root", entryName: "entry_name", entry: "entry_name",
  roots: "roots", loadOverrides: "load_overrides", netlistMap: "netlist_map",
  singleCell: "single_cell", evalConfig: "eval_config", gdsPaths: "gds_search_paths",
  mode: "mode", lenient: "lenient", resourceLimits: "resource_limits",
  checkTops: "check_tops", checkLevel: "check_level", cache: "cache", steps: "steps",
  allowMissingNetlists: "allow_missing_netlists",
};

export function workspace(project) {
  const fields = {};
  for (const key of Object.keys(project)) {
    if (key === "files") continue;
    if (!Object.hasOwn(options, key)) throw new RuntimeError(3, `Unknown project option ${key}`);
    const value = project[key];
    if (value === undefined) continue;
    const field = options[key];
    if (Object.hasOwn(fields, field)) throw new RuntimeError(3, `Duplicate option ${field}`);
    fields[field] = value;
  }
  if (!Object.hasOwn(project, "files")) throw new RuntimeError(3, "Missing workspace files");
  const parts = [];
  let length = 0;
  const files = Object.entries(project.files).map(([path, data]) => {
    const bytes = typeof data === "string" ? utf8.encode(data) : data;
    if (!(bytes instanceof Uint8Array)) throw new TypeError("Expected text or bytes");
    length += bytes.byteLength;
    if (length > MAX_WORKSPACE_BYTES) throw new RangeError("Workspace exceeds 8 MiB");
    parts.push(bytes);
    return { path, length: bytes.byteLength };
  });
  const binary = new Uint8Array(length);
  let offset = 0;
  for (const bytes of parts) {
    binary.set(bytes, offset);
    offset += bytes.length;
  }
  fields.files = files;
  return { fields, binary };
}
