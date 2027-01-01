import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { guarded, Wasm } from '../ui/shells/wasm.js';
import {
  Surface,
  Completion,
  cacheSurround,
  dimensions,
  surfaceBudget,
  webSurfaceBudget,
  maxSurfaceSide,
  webMaxSurfaceSide
} from '../ui/render/rgba.js';
import { RingTexture } from '../ui/render/rgba-gl.js';
import { WebGLRenderer } from '../ui/render/webgl.js';
import { createCacheSettingsController } from '../ui/render/cache-settings.js';

const uiDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../ui');

function makeFakeGl(maxTextureSize = 16384) {
  let texId = 0;
  return {
    MAX_TEXTURE_SIZE: 0x0d33,
    TEXTURE0: 0x84c0,
    TEXTURE_2D: 0x0de1,
    RGBA8: 0x8058,
    TEXTURE_MIN_FILTER: 0x2801,
    TEXTURE_MAG_FILTER: 0x2800,
    NEAREST: 0x2600,
    UNPACK_ALIGNMENT: 0x0cf5,
    UNPACK_ROW_LENGTH: 0x0cf2,
    RGBA: 0x1908,
    UNSIGNED_BYTE: 0x1401,
    getParameter: (p) => (p === 0x0d33 ? maxTextureSize : 0),
    getUniformLocation: (_prog, name) => name,
    createTexture: () => ({ id: ++texId }),
    deleteTexture: () => {},
    activeTexture: () => {},
    bindTexture: () => {},
    texStorage2D: () => {},
    texParameteri: () => {},
    pixelStorei: () => {},
    texSubImage2D: () => {}
  };
}

function makeMockElement(tag, id = '') {
  const listeners = new Map();
  const children = [];
  const attrs = new Map();
  return {
    tagName: tag.toUpperCase(),
    id,
    hidden: false,
    disabled: false,
    textContent: '',
    title: '',
    className: '',
    dataset: {},
    style: {},
    children,
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.get(k) ?? null; },
    append(...nodes) { children.push(...nodes); },
    replaceChildren(...nodes) { children.length = 0; children.push(...nodes); },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    getBoundingClientRect: () => ({ left: 10, top: 10, right: 40, bottom: 40, width: 30, height: 30 }),
    querySelectorAll(sel) {
      const out = [];
      const walk = (n) => {
        for (const c of n.children ?? []) {
          if (sel === 'button' && c.tagName === 'BUTTON') out.push(c);
          walk(c);
        }
      };
      walk(this);
      return out;
    }
  };
}

test('runtime-worker.js uses single-layer createRuntime and preserves exact viewer_stage.py substitution anchors', () => {
  const src = fs.readFileSync(path.join(uiDir, 'shells/runtime-worker.js'), 'utf8');
  for (const anchor of [
    "'/packages/runtime/",
    "'/assets/laylark_wasm.wasm'",
    'createRuntime(module)'
  ]) {
    const count = src.split(anchor).length - 1;
    assert.equal(count, 1, `expected exact 1 occurrence of ${anchor} in runtime-worker.js`);
  }
  assert.ok(!src.includes('createWorkerRuntime'), 'runtime-worker.js must not spawn a nested worker via createWorkerRuntime');
  assert.doesNotMatch(src, /\bnew\s+Worker\b/, 'runtime-worker.js must not spawn a nested Worker');
  assert.ok(src.includes('compileStreaming'), 'runtime-worker.js should prefer WebAssembly.compileStreaming');
  assert.ok(src.includes('arrayBuffer()'), 'runtime-worker.js must fall back to arrayBuffer() compilation');
  assert.ok(src.includes('cancelRgba'), 'runtime-worker.js must handle out-of-band cancelRgba');
  assert.ok(src.includes("method==='renderRgba'"), 'runtime-worker.js must stream renderRgba');
  assert.ok(src.includes('RGBA_UNSUPPORTED'), 'runtime-worker.js must signal RGBA_UNSUPPORTED on older runtimes');
});

test('guarded() streams patches, refreshes watchdog timer, supports out-of-band cancelRgba, and detects capabilities', async () => {
  let kills = 0;
  const cancels = [];
  const call = guarded(() => {
    const w = {
      terminate() { kills++; },
      postMessage(msg) {
        if (msg.cancelRgba !== undefined) {
          cancels.push(msg.cancelRgba);
          w.onCancel?.(msg.cancelRgba);
          return;
        }
        if (msg.method === 'start') {
          queueMicrotask(() => w.onmessage({
            data: { id: msg.id, value: { capabilities: { rgbaStream: true, viewportTexts: true } } }
          }));
          return;
        }
        if (msg.method === 'renderRgba') {
          const [req] = msg.args;
          if (req.mode === 'slow-healthy') {
            // 4 patches spaced 25ms apart = 100ms > 45ms watchdog timeout; watchdog refresh prevents kill.
            let i = 0;
            const tick = () => {
              i++;
              if (i <= 4) {
                w.onmessage({ data: { id: msg.id, patch: { kind: 'progress', progressDone: i, progressTotal: 4, attempt: 1, codec: 0 } } });
                setTimeout(tick, 25);
              } else {
                w.onmessage({ data: { id: msg.id, value: { cancelled: false, unsupported: false, degradedLayers: [], activeEngine: 'direct' } } });
              }
            };
            setTimeout(tick, 20);
            return;
          }
          if (req.mode === 'cancellable') {
            let aborted = false;
            w.onCancel = (tok) => {
              if (tok === req.token) {
                aborted = true;
                w.onmessage({ data: { id: msg.id, value: { cancelled: true, unsupported: false, degradedLayers: [], activeEngine: 'direct' } } });
              }
            };
            queueMicrotask(() => {
              if (!aborted) {
                w.onmessage({ data: { id: msg.id, patch: { kind: 'progress', progressDone: 1, progressTotal: 4, attempt: 1, codec: 0 } } });
              }
            });
            return;
          }
          if (req.mode === 'throw-consumer') {
            let cancelledByError = false;
            w.onCancel = (tok) => { if (tok === req.token) cancelledByError = true; };
            queueMicrotask(() => {
              w.onmessage({ data: { id: msg.id, patch: { kind: 'progress', progressDone: 1, progressTotal: 2, attempt: 1, codec: 0 } } });
              w.onmessage({ data: { id: msg.id, patch: { kind: 'progress', progressDone: 2, progressTotal: 2, attempt: 1, codec: 0 } } });
              w.onmessage({ data: { id: msg.id, value: { cancelled: cancelledByError, unsupported: false, degradedLayers: [] } } });
            });
            return;
          }
        }
        if (msg.method === 'ping') {
          queueMicrotask(() => w.onmessage({ data: { id: msg.id, value: 'pong' } }));
        }
      }
    };
    return w;
  }, 45);

  const startGen = call.generation;
  const seen = [];
  const res1 = await call.stream('renderRgba', [{ token: 1, mode: 'slow-healthy' }], (p) => seen.push(p.progressDone));
  assert.deepEqual(seen, [1, 2, 3, 4]);
  assert.equal(res1.activeEngine, 'direct');
  assert.deepEqual(call.capabilities, { rgbaStream: true, viewportTexts: true });
  assert.equal(kills, 0);
  assert.equal(call.generation, startGen);

  // Out-of-band cancelRgba aborts in-flight stream without terminating worker.
  const res2 = await call.stream('renderRgba', [{ token: 42, mode: 'cancellable' }], () => {
    call.cancelRgba(42);
  });
  assert.equal(res2.cancelled, true);
  assert.deepEqual(cancels, [42]);
  assert.equal(kills, 0);
  assert.equal(call.generation, startGen);

  // Queued renderRgba cancelled while waiting behind another call never reaches the worker.
  const first = call.stream('renderRgba', [{ token: 51, mode: 'cancellable' }], () => {
    call.cancelRgba(52);
    call.cancelRgba(51);
  });
  const second = call.stream('renderRgba', [{ token: 52, mode: 'cancellable' }], () => {
    assert.fail('queued cancelled renderRgba must not run');
  });
  const [r51, r52] = await Promise.all([first, second]);
  assert.equal(r51.cancelled, true);
  assert.equal(r52.cancelled, true);
  assert.equal(kills, 0);

  // Consumer throw cancels worker out-of-band, suppresses later patches, and leaves worker alive.
  let throwCalls = 0;
  await assert.rejects(
    call.stream('renderRgba', [{ token: 99, mode: 'throw-consumer' }], () => {
      throwCalls++;
      throw Error('consumer failed');
    }),
    /consumer failed/
  );
  assert.equal(throwCalls, 1);
  assert.ok(cancels.includes(99));
  assert.equal(kills, 0);
  assert.equal(await call('ping'), 'pong');
});

test('guarded() defaults capabilities to false on legacy workers returning empty start payload', async () => {
  const call = guarded(() => ({
    terminate() {},
    postMessage({ id, method }) {
      queueMicrotask(() => this.onmessage({ data: { id, value: method === 'start' ? undefined : { revision: '1', view: '1' } } }));
    }
  }), 100);
  const session = new Wasm(call);
  assert.equal(session.supportsRgbaStream, true, 'optimistic before start');
  await session.warm();
  assert.deepEqual(call.capabilities, { rgbaStream: false, viewportTexts: false });
  assert.equal(session.supportsRgbaStream, false);
  assert.equal(session.supportsViewportTexts, false);
  assert.deepEqual(await session.viewportTexts({}), { items: [], truncated: false });
  const fallback = await session.renderRgba({ token: 1, rectRelPx: [0, 0, 2, 2] }, () => {});
  assert.equal(fallback.unsupported, true);
});

test('Wasm.renderRgba streams 64-row bands, handles attempts/validation/cancel/downgrade and getter/setter override', async () => {
  const cancels = [];
  let mode = 'normal';
  const call = guarded(() => {
    const w = {
      terminate() {},
      postMessage(msg) {
        if (msg.cancelRgba !== undefined) {
          cancels.push(msg.cancelRgba);
          w.onCancel?.(msg.cancelRgba);
          return;
        }
        if (msg.method === 'start') {
          queueMicrotask(() => w.onmessage({
            data: { id: msg.id, value: { capabilities: { rgbaStream: true, viewportTexts: true } } }
          }));
          return;
        }
        if (msg.method === 'renderRgba') {
          const [req] = msg.args;
          const [a, b, c, d] = req.rectRelPx;
          const width = c - a;
          queueMicrotask(() => {
            if (mode === 'normal') {
              // Emit preview_flush, attempt 2 restart, stale attempt 1 drop, two final bands, and progress.
              w.onmessage({ data: { id: msg.id, patch: { kind: 'preview_flush', rect: [a, b, c, b + 64], progressDone: 1, progressTotal: 4, attempt: 1, codec: 0, data: new Uint8Array(width * 64 * 4).fill(11) } } });
              w.onmessage({ data: { id: msg.id, patch: { kind: 'final', rect: [a, b, c, b + 64], progressDone: 2, progressTotal: 4, attempt: 2, codec: 0, data: new Uint8Array(width * 64 * 4).fill(22) } } });
              w.onmessage({ data: { id: msg.id, patch: { kind: 'final', rect: [a, b + 64, c, d], progressDone: 3, progressTotal: 4, attempt: 1, codec: 0, data: new Uint8Array(width * (d - b - 64) * 4).fill(33) } } });
              w.onmessage({ data: { id: msg.id, patch: { kind: 'final', rect: [a, b + 64, c, d], progressDone: 4, progressTotal: 4, attempt: 2, codec: 0, data: new Uint8Array(width * (d - b - 64) * 4).fill(44).buffer } } });
              w.onmessage({ data: { id: msg.id, patch: { kind: 'progress', progressDone: 4, progressTotal: 4, attempt: 2, codec: 0 } } });
              w.onmessage({ data: { id: msg.id, value: { cancelled: false, unsupported: false, degradedLayers: [], activeEngine: 'direct', maskCacheBytes: 0, foldedCount: 7, elapsedMs: 12.5 } } });
            } else if (mode === 'bad-codec') {
              w.onmessage({ data: { id: msg.id, patch: { kind: 'progress', attempt: 1, codec: 1 } } });
              w.onmessage({ data: { id: msg.id, value: { cancelled: true } } });
            } else if (mode === 'bad-length') {
              w.onmessage({ data: { id: msg.id, patch: { kind: 'final', rect: [a, b, c, b + 64], attempt: 1, codec: 0, data: new Uint8Array(4) } } });
              w.onmessage({ data: { id: msg.id, value: { cancelled: true } } });
            } else if (mode === 'unsupported-err') {
              w.onmessage({ data: { id: msg.id, error: { message: 'RGBA stream unsupported', code: 'RGBA_UNSUPPORTED' } } });
            }
          });
        }
      }
    };
    return w;
  }, 500);

  const session = new Wasm(call);
  session.update({ revision: '3', view: '1' });
  const events = [];
  const req = { generation: '3', token: 10, attempt: 1, stage: 'center', engineMode: 'direct', rectRelPx: [0, 0, 8, 96] };
  const summary = await session.renderRgba(req, (p) => events.push([p.kind, p.rect ?? null, p.data?.[0] ?? null]));
  assert.deepEqual(events, [
    ['preview_flush', [0, 0, 8, 64], 11],
    ['restart', null, null],
    ['final', [0, 0, 8, 64], 22],
    ['final', [0, 64, 8, 96], 44],
    ['progress', null, null]
  ]);
  assert.deepEqual(summary, {
    cancelled: false,
    unsupported: false,
    degradedLayers: [],
    activeEngine: 'direct',
    maskCacheBytes: 0,
    foldedCount: 7,
    elapsedMs: 12.5
  });

  // Pre-dispatch cancel returns cancelled without touching worker.
  session.cancelRender(55);
  const preCancelled = await session.renderRgba({ ...req, token: 55 }, () => assert.fail());
  assert.equal(preCancelled.cancelled, true);

  // Invalid codec / length reject and cancel out-of-band.
  mode = 'bad-codec';
  await assert.rejects(session.renderRgba({ ...req, token: 11 }, () => {}), /Stale RGBA packet/);
  assert.ok(cancels.includes(11));

  mode = 'bad-length';
  await assert.rejects(session.renderRgba({ ...req, token: 12 }, () => {}), /Invalid RGBA patch/);
  assert.ok(cancels.includes(12));

  // Explicit override setter (used by legacy desktop parallel mocks) works cleanly.
  session.supportsRgbaStream = false;
  assert.equal(session.supportsRgbaStream, false);
  const overrideOff = await session.renderRgba({ ...req, token: 13 }, () => assert.fail());
  assert.equal(overrideOff.unsupported, true);

  // Runtime RGBA_UNSUPPORTED permanently downgrades session without throwing.
  const downgradeSession = new Wasm(call);
  downgradeSession.update({ revision: '3', view: '1' });
  mode = 'unsupported-err';
  const degraded = await downgradeSession.renderRgba({ ...req, token: 14 }, () => assert.fail());
  assert.equal(degraded.unsupported, true);
  assert.equal(downgradeSession.supportsRgbaStream, false);
});

test('Wasm.viewportTexts and foreground control preempt active surround rendering and discard stale revisions', async () => {
  const order = [];
  const surroundStarted = Promise.withResolvers();
  let resolveSurround = null;
  const call = guarded(() => {
    const w = {
      terminate() {},
      postMessage(msg) {
        if (msg.cancelRgba !== undefined) {
          order.push(['cancel', msg.cancelRgba]);
          resolveSurround?.();
          return;
        }
        if (msg.method === 'start') {
          queueMicrotask(() => w.onmessage({
            data: { id: msg.id, value: { capabilities: { rgbaStream: true, viewportTexts: true } } }
          }));
          return;
        }
        if (msg.method === 'renderRgba') {
          const [req] = msg.args;
          order.push(['surround', req.token, req.rectRelPx]);
          if (req.token === 1) {
            queueMicrotask(() => {
              const [a, b, c] = req.rectRelPx;
              w.onmessage({
                data: {
                  id: msg.id,
                  patch: { kind: 'final', rect: [a, b, c, b + 2], attempt: 1, codec: 0, data: new Uint8Array((c - a) * 2 * 4) }
                }
              });
              surroundStarted.resolve();
            });
            resolveSurround = () => {
              resolveSurround = null;
              w.onmessage({ data: { id: msg.id, value: { cancelled: true, degradedLayers: [], activeEngine: 'direct' } } });
            };
          } else {
            queueMicrotask(() => {
              const [a, b, c, d] = req.rectRelPx;
              w.onmessage({
                data: {
                  id: msg.id,
                  patch: { kind: 'final', rect: [a, b, c, d], attempt: 1, codec: 0, data: new Uint8Array((c - a) * (d - b) * 4) }
                }
              });
              w.onmessage({ data: { id: msg.id, value: { cancelled: false, degradedLayers: [], activeEngine: 'direct' } } });
            });
          }
          return;
        }
        if (msg.method === 'viewportTexts') {
          order.push(['viewportTexts', msg.args[0].limit]);
          queueMicrotask(() => w.onmessage({
            data: {
              id: msg.id,
              value: {
                items: [{ text: 'VDD', ld: [1, 0], x: 10, y: 20 }],
                truncated: false
              }
            }
          }));
        }
      }
    };
    return w;
  }, 500);

  const session = new Wasm(call);
  session.update({ revision: '5', view: '1' });
  const done = new Completion([0, 0, 4, 4]);
  let tok = 0;
  const stop = cacheSurround(session, { done }, { generation: '5', attempt: 1 }, () => ++tok, () => {}, assert.fail);

  await surroundStarted.promise;
  const texts = await session.viewportTexts({ limit: 2000, window: ['0', '0', '100', '100'], layers: [[1, 0]] });
  assert.deepEqual(texts, { items: [{ text: 'VDD', ld: [1, 0], x: 10, y: 20 }], truncated: false });
  assert.equal(order[0][0], 'surround');
  assert.deepEqual(order[1], ['cancel', 1]);
  assert.deepEqual(order[2], ['viewportTexts', 2000]);

  // Wait briefly for surround to resume and complete remaining rows [0, 2, 4, 4].
  await new Promise((r) => setTimeout(r, 25));
  assert.deepEqual(done.missing(), []);
  stop();

  // Revision bump mid-flight discards stale viewportTexts result.
  const staleCall = async (method) => {
    if (method === 'viewportTexts') {
      session.update({ revision: '6', view: '1' });
      return { items: [{ text: 'OLD' }], truncated: true };
    }
    return {};
  };
  staleCall.generation = 1;
  staleCall.capabilities = { rgbaStream: true, viewportTexts: true };
  const staleSession = new Wasm(staleCall);
  staleSession.update({ revision: '5', view: '1' });
  // Simulate revision changing inside the call
  const orig = staleSession.call;
  staleSession.call = Object.assign(async (method, arg) => {
    staleSession.update({ revision: '6', view: '1' });
    return orig(method, arg);
  }, { generation: 1, capabilities: { rgbaStream: true, viewportTexts: true } });
  assert.deepEqual(await staleSession.viewportTexts({ limit: 10 }), { items: [], truncated: false });
});

test('Web RGBA surface budget caps at 48 MiB / 4096 while Desktop stays 192 MiB / 8192 across context restore', () => {
  assert.equal(webSurfaceBudget, 48 * 1024 * 1024);
  assert.equal(webMaxSurfaceSide, 4096);
  assert.equal(surfaceBudget, 192 * 1024 * 1024);
  assert.equal(maxSurfaceSide, 8192);

  for (const dpr of [1, 1.25, 1.5, 2, 4]) {
    const v = { cx: 0, cy: 0, s: 1, width: 3840, height: 2160, dpr };
    const web = dimensions(v, 16384, webSurfaceBudget, webMaxSurfaceSide);
    assert.ok(web.w <= 4096 && web.h <= 4096 && 4 * web.w * web.h <= webSurfaceBudget);
    assert.equal(web.cw, Math.floor(Math.round(v.width * dpr) * web.scale));
    assert.equal(web.ch, Math.floor(Math.round(v.height * dpr) * web.scale));
    if (dpr === 1) assert.equal(web.scale, 1, 'Web 4K DPR=1 stays native 1:1');
    if (dpr >= 2) assert.ok(web.scale < 1, 'Web 4K HiDPI safely downscales under 48 MiB / 4096 cap');

    const desk = dimensions(v, 16384);
    assert.ok(desk.w <= 8192 && desk.h <= 8192 && 4 * desk.w * desk.h <= surfaceBudget);
  }

  // RingTexture honors options and WebGLRenderer.ringTexture preserves rgbaSurfaceOptions after restore.
  const fakeRenderer = Object.assign(Object.create(WebGLRenderer.prototype), {
    gl: makeFakeGl(16384),
    program: () => ({}),
    rgbaSurface: null,
    rgbaSurfaceOptions: { budget: webSurfaceBudget, maxSide: webMaxSurfaceSide }
  });
  const webRing = fakeRenderer.ringTexture();
  assert.equal(webRing.limit, webSurfaceBudget);
  assert.equal(webRing.max, 4096);
  assert.equal(webRing.maxSide, 4096);

  // Simulate webglcontextrestored clearing rgbaSurface and re-allocating via ringTexture().
  fakeRenderer.rgbaSurface = null;
  const restoredRing = fakeRenderer.ringTexture();
  assert.notEqual(restoredRing, webRing);
  assert.equal(restoredRing.limit, webSurfaceBudget);
  assert.equal(restoredRing.max, 4096);

  // Desktop default RingTexture stays 192 MiB / 8192.
  const deskRing = new RingTexture({ gl: makeFakeGl(16384), program: () => ({}) });
  assert.equal(deskRing.limit, surfaceBudget);
  assert.equal(deskRing.max, 8192);
  assert.equal(deskRing.maxSide, 8192);

  // Surface constructor forwards maxSide cleanly.
  const surf = new Surface({ cx: 0, cy: 0, s: 1, width: 1920, height: 1080, dpr: 1 }, 16384, 'web', webSurfaceBudget, webMaxSurfaceSide);
  assert.ok(surf.w <= 4096 && surf.h <= 4096 && 4 * surf.w * surf.h <= webSurfaceBudget);
});

test('Render mode popover keeps 3-option Web menu (Auto/Vector/Bitmap) and 4-option Desktop menu (Mode A+B)', (t) => {
  const rail = makeMockElement('div', 'precisionRail');
  const toggle = makeMockElement('button', 'precisionToggle');
  const menu = makeMockElement('div', 'precisionMenu');
  menu.hidden = true;
  const byId = new Map([['precisionRail', rail], ['precisionToggle', toggle], ['precisionMenu', menu]]);
  const prevDoc = globalThis.document;
  const prevWin = globalThis.window;
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => byId.get(id) ?? null,
    createElement: (tag) => makeMockElement(tag),
    addEventListener: () => {},
    dispatchEvent: () => true
  };
  globalThis.window = { innerWidth: 1280, innerHeight: 800, addEventListener: () => {} };
  t.after(() => {
    globalThis.document = prevDoc;
    globalThis.window = prevWin;
  });

  // Web RGBA: 3 engine options (auto / vectors / direct) + 4 precision buttons, no Mode B (cached).
  const webSession = { supportsRgbaStream: true };
  createCacheSettingsController({ session: webSession, desktop: false, embedded: false, precisionAvailable: true });
  const webEngineBtns = menu.children[0].querySelectorAll('button');
  assert.deepEqual(webEngineBtns.map((b) => b.dataset.engine), ['auto', 'vectors', 'direct']);
  assert.match(webEngineBtns[2].title, /Single-canvas layer bitmap/i);

  // Live capability downgrade refreshes direct button tooltip on reopen.
  webSession.supportsRgbaStream = false;
  toggle.onclick();
  const degradedBtns = menu.children[0].querySelectorAll('button');
  assert.match(degradedBtns[2].title, /Compatibility bitmap/i);

  // Embedded Web RGBA (website gallery iframe / @laylark/viewer): same 3 engine options + 4 precision buttons.
  createCacheSettingsController({ session: { supportsRgbaStream: true }, desktop: false, embedded: true, precisionAvailable: true });
  const embedEngineBtns = menu.children[0].querySelectorAll('button');
  assert.deepEqual(embedEngineBtns.map((b) => b.dataset.engine), ['auto', 'vectors', 'direct']);
  assert.match(embedEngineBtns[2].title, /Single-canvas layer bitmap/i);

  // Desktop RGBA: full 4 engine options (auto / vectors / direct / cached) preserved.
  createCacheSettingsController({ session: { supportsRgbaStream: true }, desktop: true, embedded: false, precisionAvailable: true });
  const deskEngineBtns = menu.children[0].querySelectorAll('button');
  assert.deepEqual(deskEngineBtns.map((b) => b.dataset.engine), ['auto', 'vectors', 'direct', 'cached']);
});

test('workbench.js and commands.js wire Web RGBA Direct engine, viewportTexts, fallback guards, and maxDepth', () => {
  const wb = fs.readFileSync(path.join(uiDir, 'workbench.js'), 'utf8');
  const cmd = fs.readFileSync(path.join(uiDir, 'render/commands.js'), 'utf8');

  assert.ok(wb.includes("if (!desktop) renderer.rgbaSurfaceOptions = { budget: webSurfaceBudget, maxSide: webMaxSurfaceSide };"),
    'Web must install 48 MiB / 4096 RGBA surface options');
  assert.ok(wb.includes("const engineMode=!desktop ? 'direct' :"),
    'Web RGBA must always request Mode A (engineMode: direct)');
  assert.ok(wb.includes('createScheduler(desktop || !native ? () => !!pending?.rgba && !!session.supportsRgbaStream : null)'),
    'Scheduler must allow query lane during Web RGBA streaming without deadlocking view()');
  assert.ok(wb.includes('return (desktop || !native) && !!session.supportsRgbaStream && !!renderer.ringTexture;'),
    'Web RGBA must gate on supportsRgbaStream and WebGL2 ringTexture across standalone, embed, and panel modes');
  assert.ok(wb.includes('if (stats) stats.bitmapUnavailable=true;'),
    'Web RGBA unsupported fallback must tolerate null desktop stats');
  assert.ok(wb.includes("Object.assign(target, cloneSceneShell(target), {coverage:false,"),
    'resetGeometry must clear coverage:false so cancelled fallback cannot leave coverage=true with slots=null');
  assert.ok(wb.includes('if (!scene?.slots || scene.rgbaMode ||'),
    'canReuseCoverage must guard against missing scene.slots');
  assert.ok(wb.includes('hasPending: () => !!pending'),
    'workbench must pass hasPending predicate to commands');
  assert.ok(cmd.includes('hasPending() ||') && cmd.includes('!native && session.supportsRgbaStream && session.preference === 0'),
    'setDisplayDepth must reschedule when a render is pending or Web Auto depth changes');
});

test('setDisplayDepth reschedules on in-flight Web render and Web Auto depth changes, while updating idle Vector in place', async (t) => {
  const { commands } = await import('../ui/render/commands.js');
  const byId = new Map();
  const getOrCreate = (id) => {
    if (!byId.has(id)) {
      const el = makeMockElement('button', id);
      el.classList = {
        toggle() {},
        add() {},
        remove() {},
        contains: () => false
      };
      el.focus = () => {};
      el.closest = () => null;
      byId.set(id, el);
    }
    return byId.get(id);
  };
  const prevDoc = globalThis.document;
  const prevWin = globalThis.window;
  globalThis.document = {
    documentElement: { lang: 'en' },
    body: { classList: { contains: () => false, add() {}, remove() {} } },
    getElementById: getOrCreate,
    createElement: (tag) => makeMockElement(tag),
    createElementNS: (_ns, tag) => makeMockElement(tag),
    addEventListener: () => {},
    dispatchEvent: () => true,
    querySelector: () => null
  };
  globalThis.window = { innerWidth: 1280, innerHeight: 800, addEventListener: () => {} };
  t.after(() => {
    globalThis.document = prevDoc;
    globalThis.window = prevWin;
  });

  let schedules = 0;
  let pendingFlag = true;
  const scene = {
    rgbaMode: false,
    coverage: false,
    frameKey: { maxDepth: null },
    vectorScope: { maxDepth: null }
  };
  const renderer = {
    maxDepth: null,
    scene,
    reconcile() {},
    frame() {}
  };
  const session = { desktop: false, supportsRgbaStream: true, preference: 1, bitmap: false };
  const cmd = commands({
    ui: { menu: { setBar() {}, close() {} }, canvasTheme: () => 'light', onCanvasTheme() {} },
    minimal: { active: () => false, sync() {} },
    docks: { toggle() {}, activate() {}, cancelDrag() {}, visible: () => true },
    editor: {},
    grid: { shown: true },
    ruler: { active: false },
    renderer,
    session,
    native: false,
    hasPending: () => pendingFlag,
    schedule: () => schedules++
  });

  // 1. Explicit Vector mode with an in-flight render (hasPending() === true) MUST reschedule.
  cmd.setDisplayDepth(1);
  assert.equal(schedules, 1);

  // 2. Explicit Vector mode when idle (hasPending() === false) updates locally & syncs frameKey/vectorScope without scheduling.
  pendingFlag = false;
  cmd.setDisplayDepth(2);
  assert.equal(schedules, 1);
  assert.equal(scene.frameKey.maxDepth, 2);
  assert.equal(scene.vectorScope.maxDepth, 2);

  // 3. Web Auto mode (preference === 0) MUST reschedule on depth changes (e.g. 2 -> All -> 1) so RGBA vs Vector is re-evaluated.
  session.preference = 0;
  cmd.setDisplayDepth(null);
  assert.equal(schedules, 2);
  cmd.setDisplayDepth(1);
  assert.equal(schedules, 3);
  // No-op same depth must not reschedule.
  cmd.setDisplayDepth(1);
  assert.equal(schedules, 3);
});

test('cacheSurround invalidates degraded surround strips even when preempted mid-strip', async () => {
  const done = new Completion([0, 0, 4, 4]);
  const started = Promise.withResolvers();
  const release = Promise.withResolvers();
  let calls = 0;
  const session = {
    cancelRender: () => release.resolve(),
    async renderRgba(req, consume) {
      calls++;
      if (calls === 1) {
        // Emit a partial final band, get preempted, and report a degraded layer.
        consume({ kind: 'final', rect: [0, 0, 4, 2] });
        started.resolve();
        await release.promise;
        return { cancelled: true, unsupported: false, degradedLayers: [[1, 0]] };
      }
      return { cancelled: true, unsupported: false, degradedLayers: [] };
    }
  };
  let tok = 0;
  const stop = cacheSurround(session, { done }, {}, () => ++tok, () => {}, assert.fail);
  await started.promise;
  // Preempt the in-flight surround strip while keeping it paused so we can inspect done.missing().
  const resume = session.pauseSurround();
  await new Promise((r) => setTimeout(r, 20));
  assert.deepEqual(done.missing(), [[0, 0, 4, 4]], 'degraded partial band must be invalidated even when preempted');
  stop();
  resume();
});
