import { RuntimeError } from "./abi.js";

export async function createWorkerRuntime(bytes, options = {}) {
  const WorkerClass = globalThis.Worker ?? (await import("node:worker_threads")).Worker;
  // A file-backed Node worker cannot inherit stdin's --input-type.
  const config = globalThis.Worker ? { type: "module" } : { execArgv: [] };
  const worker = new WorkerClass(new URL("./worker.js", import.meta.url), config);
  const pending = new Map();
  let serial = 0;
  let closed = false;
  let closing;
  function stop(error) {
    if (closed) return;
    closed = true;
    for (const job of pending.values()) job.reject(error);
    pending.clear();
    worker.terminate();
  }
  function receive({ id, value, patch, error }) {
    const job = pending.get(id);
    if (!job) return;
    if (patch !== undefined) {
      if (job.onPatch && !job.patchError) {
        try {
          job.onPatch(patch);
        } catch (err) {
          job.patchError = err;
          if (job.cancelToken !== undefined) {
            try { worker.postMessage({ cancelRgba: job.cancelToken }); } catch {}
          }
        }
      }
      return;
    }
    pending.delete(id);
    if (error) job.reject(new RuntimeError(error.code, error.message, error.diagnostic));
    else if (job.patchError) job.reject(job.patchError);
    else job.resolve(value);
  }
  if (typeof worker.addEventListener === "function") {
    worker.addEventListener("message", e => receive(e.data));
    worker.addEventListener("error", e => stop(new Error(e.message)));
    worker.addEventListener("messageerror", () => stop(new Error("Worker message failed")));
  } else {
    worker.on("message", receive);
    worker.on("error", stop);
    worker.on("exit", () => stop(new Error("Worker stopped")));
  }
  const call = (method, ...args) => new Promise((resolve, reject) => {
    if (closed || closing) return reject(new RuntimeError(1, "Session closed"));
    const id = ++serial;
    pending.set(id, { resolve, reject });
    try { worker.postMessage({ id, method, args }); }
    catch (err) { pending.delete(id); reject(err); }
  });
  try { await call("start", bytes, options); }
  catch (error) { stop(error); throw error; }
  const client = {};
  for (const method of ["state", "load", "record", "recordGds", "replay", "replayInterval",
    "pick", "source", "search", "exact", "viewportTexts",
    "check", "checkAll", "checkWith", "artifact", "request", "feed", "poll"]) {
    client[method] = (...args) => call(method, ...args);
  }
  client.renderRgba = (request, onPatch) => new Promise((resolve, reject) => {
    if (closed || closing) return reject(new RuntimeError(1, "Session closed"));
    const id = ++serial;
    pending.set(id, {
      resolve,
      reject,
      onPatch: typeof onPatch === "function" ? onPatch : null,
      cancelToken: request?.token,
      patchError: null,
    });
    try { worker.postMessage({ id, method: "renderRgba", args: [request] }); }
    catch (err) { pending.delete(id); reject(err); }
  });
  client.cancelRgba = token => {
    if (closed || closing) return;
    worker.postMessage({ cancelRgba: token });
  };
  client.close = () => {
    closing ??= closed ? Promise.resolve() :
      call("close").finally(() => stop(new RuntimeError(1, "Session closed")));
    return closing;
  };
  return client;
}
