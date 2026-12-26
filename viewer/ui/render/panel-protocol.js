const utf8 = new TextEncoder();
const hex = bytes => Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, '0')).join('');

export function parsePanelKey(hash) {
  const keys = new URLSearchParams(hash.replace(/^#/, '')).getAll('k');
  return keys.length === 1 && /^[a-zA-Z0-9_-]{8,128}$/.test(keys[0]) ? keys[0] : null;
}
export const randomNonce = () => hex(crypto.getRandomValues(new Uint8Array(16)));
export const importPanelKey = key => crypto.subtle.importKey('raw', utf8.encode(key),
  { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
const sign = async (key, text) => hex(await crypto.subtle.sign('HMAC', key, utf8.encode(text)));

export async function makePanelHeaders(key, nonce = randomNonce()) {
  return { 'X-Laylark': '1', 'X-Laylark-Panel-Nonce': nonce,
    'X-Laylark-Panel-Key': await sign(key, 'request:' + nonce) };
}

export function timingSafeEqualHex(a, b) {
  if (!a || !b || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

export async function verifyPanelResponse(response, key, nonce) {
  return response.headers.get('X-Laylark-Panel') === '1' &&
    timingSafeEqualHex(response.headers.get('X-Laylark-Panel-Proof'), await sign(key, nonce));
}

export function bytesToBase64(bytes) {
  let s = '';
  for (let i = 0; i < bytes.length; i += 32768) s += String.fromCharCode(...bytes.subarray(i, i + 32768));
  return btoa(s);
}
export const base64ToBytes = text => Uint8Array.from(atob(text), c => c.charCodeAt(0));
export const snapshotStorageKey = async (key, origin = location.origin) =>
  origin + '/' + hex(await crypto.subtle.digest('SHA-256', utf8.encode(key)));

export async function createSnapshotStore(id, factory = indexedDB) {
  const db = await new Promise((resolve, reject) => {
    const req = factory.open('laylark-panel-store', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('snapshots');
    req.onerror = () => reject(req.error);
    req.onblocked = () => reject(Error('Panel database blocked'));
    req.onsuccess = () => resolve(req.result);
  });
  function transaction(next) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction('snapshots', next ? 'readwrite' : 'readonly');
      const store = tx.objectStore('snapshots'), req = store.get(id);
      let result, failure;
      req.onsuccess = () => {
        result = req.result ?? null;
        if (!next) return;
        if ((result?.revision ?? 0) !== next.revision) {
          failure = Error('Snapshot revision conflict');
          tx.abort();
          return;
        }
        result = { ...next, revision: next.revision + 1 };
        try { store.put(result, id); } catch (e) { failure = e; tx.abort(); }
      };
      tx.oncomplete = () => resolve(result);
      tx.onabort = () => reject(failure ?? tx.error);
    });
  }
  return { read: () => transaction(), write: transaction, close: () => db.close() };
}

export function mergePushSnapshot(previous, job) {
  const { project, styles, files } = job.workspace;
  const decoded = Object.fromEntries(Object.entries(files).map(([path, f]) =>
    [path, f.encoding === 'base64' ? base64ToBytes(f.data) : f.data]));
  const palettes = styles.map(name => {
    const doc = JSON.parse(decoded[name]);
    return { name, doc, level: doc.use ? 'project' : 'pdk' };
  });
  return {
    revision: previous?.revision ?? 0, project, files: decoded, styles: palettes,
    cell: job.cell, language: job.lang, comments: previous?.comments ?? { pendingCount: 0, files: {} }
  };
}

export function buildPullFiles(comments) {
  return Object.entries(comments.files).filter(([, row]) => row.pending)
    .map(([path, row]) => ({ ...row, path }));
}

export function applyPullAck(comments, sent, ack) {
  if (!ack.ok) return comments;
  const next = structuredClone(comments);
  for (const { path, text, rev } of sent) {
    const live = next.files[path];
    if (!live) continue;
    const hash = ack.baseHashes?.[path];
    if (hash) Object.assign(live, { baseHash: hash, created: false });
    if (!ack.keep && live.rev === rev && live.text === text) live.pending = false;
  }
  next.pendingCount = buildPullFiles(next).length;
  return next;
}

export async function warmServiceWorker(sw = navigator.serviceWorker, timeout = 20000) {
  let timer, channel, changed, expired = false;
  const warm = async () => {
    await sw.register('/panel-sw.js', { scope: '/', updateViaCache: 'none' });
    await sw.ready;
    if (expired) return;
    if (!sw.controller) await new Promise(resolve => {
      changed = resolve;
      sw.addEventListener('controllerchange', resolve, { once: true });
    });
    if (!sw.controller || new URL(sw.controller.scriptURL).pathname !== '/panel-sw.js')
      throw Error('Panel service worker is not controlling this tab');
    return new Promise((resolve, reject) => {
      channel = new MessageChannel();
      channel.port1.onmessage = ({ data }) => data.ok ? resolve(data) : reject(Error(data.error));
      sw.controller.postMessage({ type: 'warm' }, [channel.port2]);
    });
  };
  try {
    return await Promise.race([warm(), new Promise((_, reject) => {
      timer = setTimeout(() => reject(Error('Panel cache warm timed out')), timeout);
    })]);
  } finally {
    expired = true;
    clearTimeout(timer);
    if (changed) sw.removeEventListener('controllerchange', changed);
    channel?.port1.close();
  }
}
