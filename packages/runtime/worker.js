import { createRuntime, RuntimeError } from "./index.js";

// The host owns the message queue. Process one exchange at a time, including startup.
const node = typeof globalThis.postMessage !== "function";
const port = node ? (await import("node:worker_threads")).parentPort : globalThis;
const allowed = new Set(["state", "load", "record", "recordGds", "replay", "replayInterval",
  "pick", "source", "search", "exact", "renderRgba", "viewportTexts",
  "check", "checkAll", "checkWith", "artifact", "request", "feed", "poll", "close"]);
let runtime;
let lastId = 0;
const cancelledTokens = new Set();

function nowMs() {
  return typeof performance !== "undefined" ? performance.now() : Date.now();
}

async function streamRenderRgba(id, request) {
  const token = request?.token;
  const t0 = nowMs();
  if (cancelledTokens.delete(token)) {
    return {
      cancelled: true,
      unsupported: false,
      degradedLayers: [],
      activeEngine: "direct",
      maskCacheBytes: 0,
      foldedCount: 0,
      elapsedMs: 0,
    };
  }
  let inFlight = false;
  try {
    let r = runtime.request({ ...request, op: "render_rgba" });
    for (;;) {
      const c = r.control;
      if (c.op === "rgba_done") {
        inFlight = false;
        cancelledTokens.delete(token);
        const summary = c.summary ?? {};
        return { ...summary, elapsedMs: Math.max(0, Math.round(nowMs() - t0)) };
      }
      if (c.op !== "rgba_patch") {
        throw new RuntimeError(3, `Unexpected RGBA reply ${c.op}`);
      }
      inFlight = true;
      const data = r.binary;
      const patch = {
        kind: c.kind,
        rect: c.rect,
        progressDone: c.progressDone,
        progressTotal: c.progressTotal,
        attempt: c.attempt,
        codec: c.codec ?? 0,
        data,
      };
      port.postMessage({ id, patch }, data?.length ? [data.buffer] : []);
      // Yield one macrotask tick so out-of-band { cancelRgba: token } messages arrive mid-frame.
      await new Promise(resolve => setTimeout(resolve, 0));
      if (cancelledTokens.delete(token)) {
        r = runtime.request({ op: "cancel_rgba", token });
      } else {
        r = runtime.poll();
      }
    }
  } catch (error) {
    cancelledTokens.delete(token);
    if (inFlight) {
      try {
        runtime.request({ op: "cancel_rgba", token });
      } catch {
        // Best-effort abort so the Wasm coroutine always returns to idle.
      }
    }
    throw error;
  }
}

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
    } else if (method === "renderRgba") {
      value = await streamRenderRgba(id, ...args);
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
function receive(data) {
  if (data !== null && typeof data === "object" &&
      Object.getPrototypeOf(data) === Object.prototype &&
      Object.hasOwn(data, "cancelRgba") && !Object.hasOwn(data, "id")) {
    if (data.cancelRgba !== undefined && data.cancelRgba !== null) {
      cancelledTokens.add(data.cancelRgba);
      if (cancelledTokens.size > 256) {
        const oldest = cancelledTokens.values().next().value;
        cancelledTokens.delete(oldest);
      }
    }
    return;
  }
  queue = queue.then(() => handle(data));
}
if (node) port.on("message", receive);
else port.addEventListener("message", event => receive(event.data));
