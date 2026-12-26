// A single pointer publishes a complete generation, including after worker eviction.
const PREFIX = 'laylark-panel-';
const INDEX = PREFIX + 'index';
const MANIFEST = '/assets/panel-manifest.json';
const WASM = '/assets/laylark_wasm.wasm';
const NETWORK_TIMEOUT_MS = 2000;
const WARM_UNCACHED_TIMEOUT_MS = 4000;
const OFFLINE_COOLDOWN_MS = 5000;
let offlineUntil = 0, warming;

function isNonPanelWindowClient(client) {
  return client?.type === 'window' && new URL(client.url).searchParams.get('shell') !== 'panel';
}

function staticPath(path) {
  return path === '/index.html' || path === '/panel-sw.js' ||
    (/^\/(assets|packages\/runtime)\//.test(path) && path !== '/assets/shells/desktop.js');
}

async function network(url, timeout) {
  const res = await fetch(url, { cache: 'no-cache', redirect: 'error', signal: AbortSignal.timeout(timeout) });
  if (!res.ok) throw Error('Panel asset unavailable: ' + url);
  return res;
}

async function active() {
  const entry = await (await caches.open(INDEX)).match(MANIFEST);
  return entry && PREFIX + (await entry.json()).buildId;
}

async function prune(name) {
  if (!name) return;
  for (const old of await caches.keys()) {
    if (old.startsWith(PREFIX) && old !== INDEX && old !== name) await caches.delete(old);
  }
}

async function warmUrls() {
  const response = await network(MANIFEST, NETWORK_TIMEOUT_MS);
  const { version, buildId, core } = await response.clone().json();
  if (version !== 1 || !/^[a-f0-9-]+$/.test(buildId) || !Array.isArray(core) ||
      !core.includes('/index.html') || !core.includes(WASM) ||
      !core.every(path => staticPath(path) && new URL(path, self.location.origin).pathname === path))
    throw Error('Invalid panel manifest');
  const name = PREFIX + buildId;
  const cache = await caches.open(name);
  const urls = core.values();
  await Promise.all(Array.from({ length: 6 }, async () => {
    for (const url of urls) {
      if (!(await cache.match(url))) {
        await cache.put(url, url === MANIFEST ? response.clone() : await network(url, WARM_UNCACHED_TIMEOUT_MS));
      }
      if (!(await cache.match(url))) throw Error('Incomplete panel cache: ' + url);
    }
  }));
  if (name !== await active()) {
    const bytes = await (await cache.match(WASM)).arrayBuffer();
    const instantiated = await WebAssembly.instantiate(bytes, {}).catch(() => null);
    if (instantiated?.instance.exports.ll_abi_version?.() !== 1) {
      await caches.delete(name);
      throw Error('Incompatible panel Wasm runtime');
    }
  }
  await (await caches.open(INDEX)).put(MANIFEST, response);
  offlineUntil = 0;
  await prune(name);
  return { ok: true, buildId };
}

self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));
self.addEventListener('activate', event => event.waitUntil((async () => {
  await prune(await active());
  await self.clients.claim();
})()));
self.addEventListener('message', event => {
  if (event.data?.type !== 'warm' || !event.ports[0] || isNonPanelWindowClient(event.source)) return;
  warming ??= warmUrls().finally(() => { warming = null; });
  event.waitUntil(warming.then(result => event.ports[0].postMessage(result),
    error => event.ports[0].postMessage({ ok: false, error: error.message })));
});

async function serve(event, path) {
  const client = event.clientId && await self.clients.get(event.clientId);
  if (isNonPanelWindowClient(client)) return fetch(event.request);
  const name = await active();
  const hit = name && await (await caches.open(name)).match(path);
  if (hit) return hit;
  if (Date.now() < offlineUntil) return Response.error();
  try {
    return await network(event.request, NETWORK_TIMEOUT_MS);
  } catch {
    offlineUntil = Date.now() + OFFLINE_COOLDOWN_MS;
    return Response.error();
  }
}

self.addEventListener('fetch', event => {
  const { request } = event, url = new URL(request.url);
  if (request.method !== 'GET' || url.origin !== self.location.origin) return;
  // Positive list deliberately leaves all native endpoints and /panel/* on the network.
  if (request.mode === 'navigate') {
    if (!['/', '/index.html'].includes(url.pathname) || url.searchParams.get('shell') !== 'panel') return;
    event.respondWith(serve(event, '/index.html'));
  } else if (staticPath(url.pathname) && url.pathname !== '/index.html') {
    event.respondWith(serve(event, url.pathname));
  }
});
