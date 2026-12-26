import test from 'node:test';
import assert from 'node:assert/strict';
import { createAgentAPI, exportPng } from '../ui/render/agent-api.js';
import { createMinimal } from '../ui/render/minimal.js';
import { commands } from '../ui/render/commands.js';
import { layerPanel } from '../ui/render/panels.js';
import { Renderer } from '../ui/render/renderer.js';

function agent(overrides = {}) {
  return createAgentAPI({
    shell: 'web', snapshot: () => ({}), execute: () => null,
    locked: () => false, busy: () => false, enabled: () => true, checked: () => false,
    ...overrides
  });
}

test('frozen v1 surface has isolated JSON snapshots and private reversible extensions', async () => {
  const source = { revision: 123n, ordinal: 4, map: new Map([['a', new Set([1n])]]) };
  const bridge = agent({ snapshot: () => ({ design: source }) });
  const { api } = bridge;
  assert.ok(Object.isFrozen(api));
  assert.deepEqual(Object.keys(api), ['version', 'capabilities', 'commands', 'run', 'state', 'on']);
  assert.deepEqual(api.state().design, { revision: '123', ordinal: '4', map: { a: ['1'] } });
  api.state().design.map.a.push(2);
  assert.equal(api.state().design.map.a.length, 1);
  api.capabilities().exports.push('gds');
  assert.deepEqual(api.capabilities(), { version: 1, shell: 'web', minimalLocked: false, comments: false, exports: ['png'] });
  assert.deepEqual(api.state().comments, { supported: false, count: 0, pendingCount: 0 });
  const catalog = api.commands();
  assert.equal(catalog.find(c => c.id === 'toggle-minimal').check, true);
  assert.ok(catalog.every(c => c.args && c.label && Array.isArray(c.keys) && typeof c.enabled === 'boolean'));
  catalog.find(c => c.id === 'set-render-mode').args.mode.push('new');
  assert.equal((await api.run('set-render-mode', { mode: 'new' })).reason, 'invalid-args');
  const remove = bridge.registerCommentExtension({
    state: () => ({ supported: true, count: 2, pendingCount: 1 }),
    commands: [{ id: 'test-comments', label: 'Test', args: {}, agent: 'run', run: () => 2 }]
  });
  assert.equal(api.capabilities().comments, true);
  assert.equal(api.state().comments.count, 2);
  assert.deepEqual(await api.run('test-comments'), { ok: true, result: 2 });
  remove();
  assert.equal((await api.run('test-comments')).reason, 'not-found');
});

test('invalid requests, locked minimal, dialogs and person-only commands never dispatch', async () => {
  let calls = 0;
  const { api } = agent({ locked: () => true, execute: () => ++calls });
  for (const [id, args] of [
    ['set-view', { center: [1, Infinity] }], ['set-view', { bounds: [3, 0, 1, 2] }],
    ['set-view', { zoom: 1, factor: 1 }], ['set-view', {}], ['fit', null], ['fit', { bad: true }],
    ['focus', { cell: 'a', box: [1, 2, 3, 4] }], ['pick', { x: NaN, y: 0 }],
    ['set-layer', { layer: '3', solo: true }], ['set-layer', { layer: [1, 2] }],
    ['set-layer', { layer: 1, visible: false }],
    ['set-layer', { entryIndex: -1, visible: true }], ['set-depth', { depth: -1 }],
    ['set-setting', { name: 'grid', value: 'yes' }], ['select', { clear: false }],
    ['find', { text: '' }], ['run-assertions', { level: -1 }], ['export-png', { crop: [1, 2] }]
  ]) assert.equal((await api.run(id, args)).reason, 'invalid-args', id);
  assert.equal((await api.run('toggle-minimal')).reason, 'refused');
  assert.equal((await api.run('open-file')).reason, 'refused');
  assert.equal((await api.run('export-png', { comments: true })).reason, 'unsupported');
  assert.equal((await agent({ busy: () => true }).api.run('fit')).reason, 'busy');
  assert.equal((await agent({ enabled: () => false }).api.run('fit')).reason, 'disabled');
  assert.equal(calls, 0);
});

test('FIFO survives failure, owns argument copies, coalesces changes and unsubscribes', async () => {
  let resume, changes = 0;
  const order = [];
  const { api, changed } = agent({
    async execute(id, args) {
      order.push(id);
      if (id === 'fit') {
        await new Promise(resolve => { resume = resolve; });
        throw Error('cancelled');
      }
      return args;
    }
  });
  const off = api.on('changed', () => changes++);
  changed();
  changed();
  await Promise.resolve();
  off();
  const a = api.run('fit'), input = { layer: [1, 0], visible: false };
  const b = api.run('set-layer', input);
  input.layer[0] = 99;
  await Promise.resolve();
  assert.equal(api.state().busy, true);
  assert.deepEqual(order, ['fit']);
  resume();
  assert.equal((await a).reason, 'failed');
  assert.deepEqual((await b).result.layer, [1, 0]);
  assert.equal(changes, 1);
  assert.equal(api.state().busy, false);
});

test('PNG copies live canvas and overlay synchronously after draw and checks frame validity', async t => {
  const old = globalThis.document;
  t.after(() => { globalThis.document = old; });
  const calls = [], scene = { displayRoot: 1 };
  const renderer = {
    cv: { width: 125, height: 75, clientWidth: 100, clientHeight: 60 },
    ov: { width: 125, height: 75 }, scene, root: 1,
    draw() { calls.push('draw'); queueMicrotask(() => calls.push('discard')); }
  };
  let blob = new Blob(['PNG']);
  globalThis.document = { createElement: () => ({
    getContext: () => ({ drawImage: layer => calls.push(layer === renderer.cv ? 'layout' : 'overlay') }),
    toBlob(fn) { fn(blob); }
  }) };
  const ready = async () => { calls.push('ready'); return scene; };
  const png = await exportPng(renderer, ready, {});
  assert.deepEqual(calls, ['ready', 'draw', 'layout', 'overlay', 'discard']);
  assert.deepEqual(png, { name: 'layout.png', mime: 'image/png', width: 125, height: 75, bytes: 3, base64: 'UE5H' });
  let captured;
  const info = await exportPng(renderer, ready, {}, { capture: b => { captured = b; return true; } });
  assert.equal(captured, blob);
  assert.equal(info.base64, undefined);
  Object.assign(scene, { tileLayers: [[], [{}]], vectorLayers: [0] });
  Object.assign(renderer, {
    maxDepth: 1, lastFrame: { depthTruncated: true }, entryVis: [true, true],
    res: { layers: [{ entries: [0] }, { entries: [1] }] }
  });
  await assert.rejects(exportPng(renderer, ready, {}), { reason: 'unsupported' });
  renderer.entryVis[1] = false;
  assert.ok((await exportPng(renderer, ready, {})).bytes);
  renderer.entryVis[1] = true;
  renderer.maxDepth = 0;
  assert.ok((await exportPng(renderer, ready, {})).bytes);
  blob = { size: 24 * 1024 * 1024 + 1 };
  await assert.rejects(exportPng(renderer, ready, {}), /24 MiB/);
  renderer.gl = { isContextLost: () => true };
  await assert.rejects(exportPng(renderer, ready, {}), /frame/);
  renderer.gl = null;
  renderer.root = null;
  await assert.rejects(exportPng(renderer, ready, {}), /frame/);
  renderer.root = 1;
  renderer.cv.clientWidth = 0;
  await assert.rejects(exportPng(renderer, ready, {}), /frame/);
});

function fakeDOM(t) {
  const old = { document: globalThis.document, MutationObserver: globalThis.MutationObserver };
  t.after(() => Object.assign(globalThis, old));
  const elements = new Map(), classes = new Set();
  class Element extends EventTarget {
    children = [];
    dataset = {};
    style = {};
    classList = {
      contains: name => classes.has(name),
      toggle: name => classes.has(name) ? classes.delete(name) : classes.add(name)
    };
    append(...items) { this.children.push(...items); }
    replaceChildren(...items) { this.children = items; }
    setAttribute(k, v) { this[k] = v; }
    getContext() { return {}; }
    focus() { document.activeElement = this; }
    getClientRects() { return []; }
    click() { this.onclick?.(); }
  }
  const el = id => {
    if (!elements.has(id)) elements.set(id, new Element());
    return elements.get(id);
  };
  globalThis.document = Object.assign(new EventTarget(), {
    body: el('body'), documentElement: { lang: 'en' }, getElementById: el, querySelector: () => null,
    createElement: () => new Element(), createElementNS: () => new Element()
  });
  globalThis.MutationObserver = class { observe() {} };
  return el;
}

test('layer controller synchronizes multi-layer drawing, pickability, solo restore and checkbox edits', t => {
  const el = fakeDOM(t);
  const entries = [[0, 1], [2], [3]].map((layers, i) => ({
    layers, name: 'style' + i, visible: true, selectable: i !== 0, passes: [i], degraded: []
  }));
  const res = { entries, layers: [{}, {}, {}, {}], passes: entries.map((e, entry) => ({ entry, layers: e.layers, shapes: true })), problems: [] };
  const renderer = {
    scene: { layers: res.layers.map((_, i) => ({ ld: [i, 0] })) },
    res, entryVis: [], syncVisibility: Renderer.prototype.syncVisibility, blinkClock: Renderer.prototype.blinkClock, reconcile() {}, frame() {}
  };
  let edits = 0, notifications = 0;
  const controller = layerPanel(renderer, () => edits++);
  controller.display(res, 'demo');
  const off = controller.subscribe(() => notifications++);
  controller.setVisible(2, false);
  controller.solo(1, true);
  controller.solo(0, true);
  assert.deepEqual(renderer.entryVis, [true, false, false]);
  assert.deepEqual(renderer.vis, [false, false, false, false]);
  controller.solo(0, false);
  assert.deepEqual(renderer.entryVis, [true, true, false]);
  assert.equal(controller.setByLayer(1, { visible: false }), false);
  controller.setByLayer('1/0', { visible: false });
  assert.equal(controller.snapshot().visibleCount, 1);
  const input = el('layers').children[0].children[0].children[0];
  assert.equal(input.checked, false);
  controller.solo(2, true);
  input.checked = true;
  input.onchange();
  assert.equal(controller.snapshot().entries.some(e => e.solo), false);
  assert.deepEqual(renderer.vis, [false, false, false, true]);
  controller.setAll(true);
  assert.equal(notifications, edits);
  off();
  controller.setAll(false);
  assert.equal(edits, notifications + 1);
  assert.equal(el('visible').textContent, '0 / 3');
});

test('M respects edit, composition, modal and lock guards, preserves docks and Escape closes layers first', t => {
  const el = fakeDOM(t);
  let dockChanges = 0, rulerEscapes = 0;
  const ui = { menu: { setBar() {} }, canvasTheme: () => 'light', onCanvasTheme() {} };
  const ruler = { active: true, handleEscape() { rulerEscapes++; return true; } };
  const minimal = createMinimal({
    ui, ruler, layers: { subscribe() {}, snapshot: () => ({ entries: [] }) }, listStyles: () => [], onChange() {}
  });
  const docks = { toggle() { dockChanges++; }, activate() { dockChanges++; }, cancelDrag() {} };
  commands({ ui, minimal, docks, editor: {}, grid: {}, ruler, renderer: {}, session: {} });
  const press = (key, extra) => document.onkeydown({ key, preventDefault() {}, ...extra });
  press('m', { isComposing: true });
  press('m', { target: { closest: () => true } });
  document.querySelector = () => ({});
  press('m');
  assert.equal(minimal.active(), false);
  document.querySelector = () => null;
  el('left').focus();
  press('m');
  assert.equal(document.activeElement, el('overlay'));
  minimal.setMinimalLocked(true);
  press('m');
  assert.equal(minimal.active(), true);
  const [path, popover] = el('stage').children;
  const [quickLayers, fullBtn] = el('tools').children;
  assert.ok(path);
  assert.equal(quickLayers.id, 'minimal-layers');
  assert.equal(fullBtn.id, 'minimal-full');
  assert.equal(fullBtn.hidden, true);
  popover.hidden = false;
  press('Escape');
  assert.equal(popover.hidden, true);
  assert.equal(rulerEscapes, 0);
  minimal.setMinimalLocked(false);
  press('m');
  assert.equal(minimal.active(), false);
  assert.equal(dockChanges, 0);
});
