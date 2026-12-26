const MAX_CONTROL_BYTES = 4 * 1024 * 1024;
const MAX_WORKSPACE_BYTES = 8 * 1024 * 1024;
const BLOB_KEY_RE = /^[A-Za-z0-9._-]{1,128}$/;
const utf8 = new TextEncoder();

function isArrayBuffer(value) {
  return value instanceof ArrayBuffer || Object.prototype.toString.call(value) === "[object ArrayBuffer]";
}

export function embedURL(viewer, parentOrigin) {
  const url = new URL(viewer);
  if (!/^https?:$/.test(url.protocol) || url.username || url.password ||
      !/^https?:\/\//.test(parentOrigin) || new URL(parentOrigin).origin !== parentOrigin) {
    throw new TypeError("Expected an HTTP(S) viewer and a canonical parent origin");
  }
  url.hash = "";
  url.searchParams.delete("shell");
  url.searchParams.set("embed", "1");
  url.searchParams.set("origin", parentOrigin);
  return url;
}

export function mount(container, viewer, onEvent) {
  const doc = container.ownerDocument;
  const host = doc.defaultView;
  const url = embedURL(viewer, host.location.origin);
  const frame = doc.createElement("iframe");
  frame.title = "Laylark layout inspector";
  frame.referrerPolicy = "no-referrer";
  let token;
  let capabilities = null;
  function receive(event) {
    if (event.origin !== url.origin || event.source !== frame.contentWindow ||
        typeof event.data !== "string") return;
    let msg;
    try { msg = JSON.parse(event.data); } catch { return; }
    if (msg?.type === "ready" && typeof msg.token === "string" && /^[a-f0-9]{48}$/.test(msg.token)) {
      token = msg.token;
      capabilities = msg.data && typeof msg.data === "object" ? msg.data : null;
    } else if (!token || msg?.token !== token ||
        !["status", "selection", "check", "error"].includes(msg.type)) return;
    onEvent({ type: msg.type, data: msg.data });
  }
  host.addEventListener("message", receive);
  frame.src = url.href;
  container.append(frame);
  return {
    frame,
    send({ type, data }) {
      if (!token) throw Error("Viewer is not ready");
      const text = JSON.stringify({ type, data, token });
      if (utf8.encode(text).length > MAX_CONTROL_BYTES) throw RangeError("Message exceeds 4 MiB");
      frame.contentWindow.postMessage(text, url.origin);
    },
    loadEnvelope(envelope, attachments = {}) {
      if (!token) throw Error("Viewer is not ready");
      if (capabilities?.envelope !== "0.1" || capabilities?.blobAttachments !== true) {
        throw Error("Viewer does not support workspace envelope 0.1");
      }
      if (typeof envelope !== "string") throw new TypeError("Expected envelope JSON string");
      const maxControl = typeof capabilities.maxControlBytes === "number" && capabilities.maxControlBytes > 0
        ? Math.min(capabilities.maxControlBytes, MAX_CONTROL_BYTES)
        : MAX_CONTROL_BYTES;
      const maxWorkspace = typeof capabilities.maxWorkspaceBytes === "number" && capabilities.maxWorkspaceBytes > 0
        ? Math.min(capabilities.maxWorkspaceBytes, MAX_WORKSPACE_BYTES)
        : MAX_WORKSPACE_BYTES;
      if (utf8.encode(envelope).length > maxControl) throw new RangeError("Envelope exceeds 4 MiB");
      if (!attachments || typeof attachments !== "object" || Array.isArray(attachments)) {
        throw new TypeError("Expected plain attachments object");
      }
      const proto = Object.getPrototypeOf(attachments);
      if (proto !== Object.prototype && proto !== null) {
        throw new TypeError("Expected plain attachments object");
      }
      const clean = Object.create(null);
      const transferables = [];
      const seenBuffers = new Set();
      let totalBytes = 0;
      for (const [key, buf] of Object.entries(attachments)) {
        if (!BLOB_KEY_RE.test(key)) throw new TypeError(`Invalid attachment key ${key}`);
        if (!isArrayBuffer(buf)) throw new TypeError(`Attachment ${key} must be an ArrayBuffer`);
        if (seenBuffers.has(buf)) throw new TypeError(`Duplicate ArrayBuffer reference for ${key}`);
        seenBuffers.add(buf);
        totalBytes += buf.byteLength;
        if (totalBytes > maxWorkspace) throw new RangeError("Attachments exceed 8 MiB");
        Object.defineProperty(clean, key, {
          value: buf,
          enumerable: true,
          writable: true,
          configurable: true
        });
        transferables.push(buf);
      }
      frame.contentWindow.postMessage(
        { laylark_envelope_v1: true, type: "load_envelope", token, envelope, attachments: clean },
        url.origin,
        transferables
      );
    },
    dispose() {
      token = undefined;
      capabilities = null;
      host.removeEventListener("message", receive);
      frame.remove();
    }
  };
}
