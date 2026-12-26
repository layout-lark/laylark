import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const origin = 'http://127.0.0.1:6001';
const emptyWasm = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
// (module (func (export "ll_abi_version") (result i32) (i32.const v)))
const wasmWithAbi = v => new Uint8Array([...emptyWasm, 1, 5, 1, 96, 0, 1, 127, 3, 2, 1, 0,
  7, 18, 1, 14, ...Buffer.from('ll_abi_version'), 0, 0, 10, 6, 1, 4, 0, 65, v, 11]);
const runtime = wasmWithAbi(1);
const source = readFileSync(new URL('../ui/panel-sw.js', import.meta.url), 'utf8');
function harness(wasm = () => runtime) {
  const events = {}, storage = new Map(), manifest = {
    version: 1, buildId: 'aaaa', core: ['/index.html', '/assets/laylark_wasm.wasm', '/packages/runtime/index.js']
  };
  const caches = {
    keys: () => [...storage.keys()], delete: name => storage.delete(name),
    open(name) {
      if (!storage.has(name)) storage.set(name, new Map());
      const map = storage.get(name);
      return { match: url => map.get(url)?.clone(), put: (url, res) => map.set(url, res) };
    }
  };
  const clients = {
    get: id => ({ type: id, url: origin + '/' })
  };
  const self = { clients, location: { origin }, addEventListener: (key, fn) => { events[key] = fn; } };
  function fetch(url) {
    if (url === '/assets/laylark_wasm.wasm') return new Response(wasm());
    if (url === '/assets/panel-manifest.json') return Response.json(manifest);
    if (url === '/assets/missing.js') return new Response('', { status: 404 });
    return new Response(typeof url === 'string' ? url : 'network');
  }
  runInNewContext(source, { self, caches, fetch, URL, AbortSignal, Response });
  const warm = () => new Promise(resolve => events.message({ data: { type: 'warm' },
    ports: [{ postMessage: resolve }], waitUntil() {} }));
  function request(path, clientId = 'worker', mode = 'same-origin') {
    let response;
    events.fetch({ request: { url: origin + path, method: 'GET', mode }, clientId,
      respondWith: r => { response = r; } });
    return response;
  }
  return { request, storage, warm, manifest };
}

test('only panel navigation and assets are intercepted, including nested module workers', async () => {
  const { request, warm } = harness();
  assert.ok((await warm()).ok);
  for (const path of ['/panel/job', '/panel/result', '/assets/shells/desktop.js', '/exchange', '/control',
    '/status', '/load', '/inventory', '/node_refs', '/check', '/file', '/save', '/entry', '/replay_interval',
    '/shutdown', '/record', '/gds', '/manifest', '/report', '/evidence']) assert.equal(request(path), undefined);
  assert.equal(request('/?shell=serve', '', 'navigate'), undefined);
  assert.equal(await (await request('/?shell=panel', '', 'navigate')).text(), '/index.html');
  for (const url of ['/assets/laylark_wasm.wasm', '/packages/runtime/index.js']) {
    if (url.endsWith('.wasm')) assert.deepEqual(new Uint8Array(await (await request(url)).arrayBuffer()), runtime);
    else assert.equal(await (await request(url)).text(), url);
    assert.equal(await (await request(url, 'window')).text(), 'network');
  }
});

test('incompatible Wasm cannot replace the active offline runtime', async () => {
  let bytes = runtime;
  const { storage, warm, manifest, request } = harness(() => bytes);
  assert.ok((await warm()).ok);
  for (const [buildId, bad] of [['bbbb', emptyWasm], ['cccc', wasmWithAbi(2)]]) {
    manifest.buildId = buildId;
    bytes = bad;
    assert.equal((await warm()).error, 'Incompatible panel Wasm runtime');
    assert.ok(!storage.has('laylark-panel-' + buildId));
  }
  assert.deepEqual(new Uint8Array(await (await request('/assets/laylark_wasm.wasm')).arrayBuffer()), runtime);
});

test('failed warm does not retire last good cache generation', async () => {
  const { storage, warm, manifest } = harness();
  assert.ok((await warm()).ok);
  manifest.buildId = 'bbbb';
  manifest.core.push('/assets/missing.js');
  assert.equal((await warm()).ok, false);
  assert.ok(storage.has('laylark-panel-aaaa'));
  manifest.core.pop();
  assert.ok((await warm()).ok);
  assert.ok(!storage.has('laylark-panel-aaaa'));
});
