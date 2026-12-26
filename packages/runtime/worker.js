import { createRuntime, RuntimeError } from "./index.js";

// The host owns the message queue. Process one exchange at a time, including startup.
const node = typeof globalThis.postMessage !== "function";
const port = node ? (await import("node:worker_threads")).parentPort : globalThis;
const allowed = new Set(["state", "load", "record", "recordGds", "replay", "replayInterval",
  "pick", "source", "search", "exact",
  "check", "checkAll", "checkWith", "artifact", "request", "feed", "poll", "close"]);
let runtime;
let lastId = 0;

async function handle(message) {
  let id = null;
  try {
    if (message === null || typeof message !== "object" ||
        Object.getPrototypeOf(message) !== Object.prototype ||
        !Object.hasOwn(message, "id") || !Number.isSafeInteger(message.id) || message.id <= 0)
      throw new RuntimeError(3, "Invalid worker envelope or request ID");
    id = message.id;
    if (id <= lastId) throw new RuntimeError(5, "Stale worker request ID");
    const { method, args } = message;
    const canDispatch = method === "start" ? !runtime : runtime && allowed.has(method);
    if (!canDispatch || !Array.isArray(args))
      throw new RuntimeError(3, "Invalid worker method or arguments");
    // One FIFO port per worker. This counter is independent of display transaction IDs.
    lastId = id;
    let value;
    if (method === "start") {
      runtime = await createRuntime(...args);
    } else {
      value = runtime[method](...args);
    }
    const bytes = value instanceof Uint8Array ? value : value?.binary;
    port.postMessage({ id, value }, bytes?.length ? [bytes.buffer] : []);
  } catch (e) {
    port.postMessage({ id, error: { code: e.code ?? "worker", message: e.message, diagnostic: e.diagnostic } });
  }
}
let queue = Promise.resolve();
function receive(data) { queue = queue.then(() => handle(data)); }
if (node) port.on("message", receive);
else port.addEventListener("message", event => receive(event.data));
