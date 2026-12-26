import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { parallelLayerJob } from '../ui/workbench.js';
import { explorer } from '../ui/explorer.js';
import { Session } from '../ui/shells/session.js';
import { Renderer } from '../ui/render/renderer.js';
import {
  createCacheSettingsController, memoryStatus, MEMORY_PRESETS_MB,
  defaultPerformanceSettings,
  formatByteSize,
  sanitizePerformanceSettings
} from '../ui/render/cache-settings.js';
import {
  COARSE_WEB_ELEMENT_THRESHOLD,
  alignDimension, expandedGrid, containsGrid, sameScope, missingLayers,
  chooseCoarseStep,
  createLayerFrameBuffer,
  decodeLayerPacket,
  formatOpenProgress,
  normalizeDesktopPathKey,
  planProgressivePasses,
  sameDesktopPathKey,
  shouldUseCoarsePass
} from '../ui/render/progressive.js';
import { Desktop, sanitizeOpenedGds } from '../ui/shells/desktop.js';

function fakeDom() {
  const prevDoc = globalThis.document;
  const prevNav = globalThis.navigator;
  const nodes = new Map();

  function makeEl(tag, id = '') {
    const el = {
      tagName: tag.toUpperCase(),
      id,
      className: '',
      textContent: '',
      title: '',
      value: '',
      get valueAsNumber() { return Number(this.value); },
      get validity() { return {valid: this.reportValidity()}; },
      reportValidity() { return this.valueAsNumber >= +this.min && this.valueAsNumber <= +this.max; },
      type: '',
      name: '',
      htmlFor: '',
      min: '',
      max: '',
      step: '',
      hidden: false,
      disabled: false,
      checked: false,
      readOnly: false,
      open: false,
      returnValue: '',
      dataset: {},
      style: {},
      children: [],
      options: [],
      attrs: new Map(),
      listeners: new Map(),
      namespaceURI: 'http://www.w3.org/2000/svg',
      classList: {
        _set: new Set(),
        add(...cs) {
          for (const c of cs) this._set.add(c);
          el.className = [...this._set].join(' ');
        },
        remove(...cs) {
          for (const c of cs) this._set.delete(c);
          el.className = [...this._set].join(' ');
        },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c);
          else this._set.delete(c);
          el.className = [...this._set].join(' ');
          return on;
        },
        contains(c) {
          return this._set.has(c);
        }
      },
      setAttribute(k, v) {
        this.attrs.set(k, String(v));
      },
      getAttribute(k) {
        return this.attrs.get(k) ?? null;
      },
      append(...items) {
        for (const it of items) {
          if (typeof it === 'string') this.textContent += it;
          else if (it) {
            it.parentElement = this;
            this.children.push(it);
            if (it.id) nodes.set(it.id, it);
          }
        }
      },
      prepend(...items) {
        for (const it of items.reverse()) {
          if (it && typeof it !== 'string') {
            it.parentElement = this;
            this.children.unshift(it);
            if (it.id) nodes.set(it.id, it);
          }
        }
      },
      replaceChildren(...items) {
        this.children = [];
        this.options = [];
        this.append(...items);
      },
      add(opt) {
        this.options.push(opt);
        this.children.push(opt);
      },
      addEventListener(type, fn) {
        this.listeners.set(type, fn);
      },
      showModal() {
        this.open = true;
      },
      close(val = '') {
        this.returnValue = val;
        this.open = false;
        this.onclose?.();
      },
      focus() {},
      click() {
        this.onclick?.({ stopPropagation() {}, preventDefault() {} });
      },
      querySelectorAll(sel) {
        const out = [];
        const walk = (n) => {
          for (const c of n.children || []) {
            if (sel.startsWith('.') && c.className.split(/\s+/).includes(sel.slice(1))) out.push(c);
            else if (sel.startsWith('#') && c.id === sel.slice(1)) out.push(c);
            else if (c.tagName === sel.toUpperCase()) out.push(c);
            walk(c);
          }
        };
        walk(this);
        return out;
      }
    };
    if (id) nodes.set(id, el);
    return el;
  }

  for (const id of [
    'hier', 'index', 'filter',
    'workspace',
    'libraries',
    'external',
    'tabs',
    'policy',
    'editText',
    'save',
    'find',
    'findStatus',
    'editor',
    'position',
    'permission',
    'counts',
    'issues',
    'fold',
    'problems',
    'mark',
    'cacheSettingsModal'
  ]) {
    makeEl(id === 'tabs' ? 'select' : id === 'cacheSettingsModal' ? 'dialog' : 'div', id);
  }

  const prevOption = globalThis.Option;
  globalThis.Option = function Option(text, value) {
    return { textContent: String(text), value: String(value ?? text), tagName: 'OPTION' };
  };
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => nodes.get(id) ?? null,
    querySelector: (sel) => (sel === 'svg' ? nodes.get('mark') : null),
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag)
  };
  return {
    nodes,
    restore() {
      globalThis.document = prevDoc;
      globalThis.Option = prevOption;
      if (prevNav === undefined) delete globalThis.navigator;
    }
  };
}

test('UX #1: Official Laylark logo SVGs and Warm Blueprint light/dark styles replace placeholder diamond', () => {
  const html = readFileSync(new URL('../ui/index.html', import.meta.url), 'utf8');
  const markSvg = readFileSync(new URL('../ui/mark.svg', import.meta.url), 'utf8');
  const css = readFileSync(new URL('../ui/workbench.css', import.meta.url), 'utf8');
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  const cmd = readFileSync(new URL('../ui/render/commands.js', import.meta.url), 'utf8');
  const stylesJson = JSON.parse(readFileSync(new URL('../../brand/laylark-logo.styles.json', import.meta.url), 'utf8'));

  // Old cyan diamond placeholder is completely gone.
  assert.doesNotMatch(html, /#43d2b9/);
  assert.doesNotMatch(markSvg, /#43d2b9/);

  // Exact official viewBox and layer classes in both #mark (official_small) and #brandLogo (official_logo).
  assert.ok(html.includes('id="mark"'), 'index.html must keep #mark');
  assert.ok(html.includes('id="brandLogo"'), 'index.html must include #brandLogo (official_logo)');
  assert.ok(html.includes('viewBox="1.5 -24 22.5 22.5"'));
  assert.ok(html.includes('class="mk-m1"') && html.includes('class="mk-m2"') && html.includes('class="mk-via"') && html.includes('class="mk-via-x"'));
  // Dual-wing slot detail distinguishes official_logo (#brandLogo) from official_small (#mark).
  assert.ok(html.includes('L6.2 -15.9 L6.75 -16.45'), '#brandLogo must carry official_logo dual-wing slots');
  assert.ok(markSvg.includes('@media (prefers-color-scheme:dark)'), 'mark.svg must adapt to light & dark OS themes');
  assert.ok(markSvg.includes('viewBox="1.5 -24 22.5 22.5"'));

  // Warm Blueprint CSS variables in workbench.css match brand/laylark-logo.styles.json verbatim.
  const lightM1 = stylesJson.layers.find((l) => String(l.source?.ld) === '31,0');
  const lightM2 = stylesJson.layers.find((l) => String(l.source?.ld) === '32,0');
  const lightVia = stylesJson.layers.find((l) => String(l.source?.ld) === '41,0');
  const darkOv = stylesJson.variants.dark.layers;
  for (const needle of [
    `--mk-m1-fill: ${lightM1.fill}`,
    `--mk-m1-frame: ${lightM1.frame}`,
    `--mk-m2-fill: ${lightM2.fill}`,
    `--mk-m2-frame: ${lightM2.frame}`,
    `--mk-via-fill: ${lightVia.fill}`,
    `--mk-via-frame: ${lightVia.frame}`,
    `--mk-m1-fill: ${darkOv['31/0'].fill}`,
    `--mk-m2-fill: ${darkOv['32/0'].fill}`,
    `--mk-via-fill: ${darkOv['41/0'].fill}`
  ]) {
    assert.ok(css.includes(needle), `workbench.css missing brand variable: ${needle}`);
  }
  assert.ok(wb.includes("el('brandLogo') ?? el('mark')"), 'renderWelcome must display official #brandLogo');
  assert.ok(cmd.includes("el('brandLogo') ?? el('mark')"), 'openAbout must display official #brandLogo');
});

test('UX #2: Multi-GDS Library panel supports switching, removing, tooltips, and coexists cleanly with .lyk external_gds', () => {
  const env = fakeDom();
  try {
    const makeView = (cfg) => ({
      state: cfg.state,
      scrollDOM: { scrollTop: 0, scrollLeft: 0 },
      contentDOM: { blur() {} },
      focus() {},
      requestMeasure() {},
      setState(s) {
        this.state = s;
      },
      dispatch(spec) {
        this.state = this.state.update(spec).state;
      }
    });
    const ed = explorer(() => {}, { activate() {}, visible: () => true, onLayout() {} }, true, true, makeView);

    const selected = [];
    const removed = [];
    const openedList = [
      { path: 'D:\\mpw\\a.gds', displayName: 'a.gds', bytes: 362 * 1024 * 1024, structures: 100, layers: 20, roots: ['TOP_A'] },
      { path: 'D:\\mpw\\b.gds', displayName: 'b.gds', bytes: 2.32 * 1024 * 1024 * 1024, structures: 11522, layers: 79, roots: ['TOP_B'] }
    ];

    // 1) Standalone GDS open shows both GDS items without duplicating the active one, with active class & click/remove actions.
    ed.load([], [], -1, {
      external_gds: [{ name: 'a.gds', rel_path: 'a.gds', md5: 'deadbeef', bytes: 362 * 1024 * 1024, structures: 100, layers: 20, roots: ['TOP_A'] }]
    });
    ed.setOpenedGds(openedList, 'D:\\mpw\\a.gds', {
      onSelect: (item) => selected.push(item.path),
      onRemove: (item) => removed.push(item.path)
    });

    const ext = env.nodes.get('external');
    assert.equal(ext.children.length, 2, 'active standalone GDS must not be duplicated above openedGds list');
    assert.ok(ext.children[0].className.includes('active'));
    assert.ok(!ext.children[1].className.includes('active'));
    const selectBtnA = ext.children[0].children[0];
    const selectBtnB = ext.children[1].children[0];
    const removeBtnB = ext.children[1].children[1];
    assert.match(selectBtnA.title, /MD5: deadbeef/, 'active GDS tooltip must merge live MD5 evidence');
    assert.match(selectBtnB.title, /Structures: 11522/);
    selectBtnB.click();
    assert.deepEqual(selected, ['D:\\mpw\\b.gds']);
    removeBtnB.click();
    assert.deepEqual(removed, ['D:\\mpw\\b.gds']);

    // 2) Opening a .lyk design that ALSO references an external GDS separates design refs from opened standalone GDS list.
    ed.load(
      [{ root: 'app', file: 'main.lyk', text: 'x = 1', readonly: false }],
      [],
      0,
      { external_gds: [{ name: 'dep.gds', rel_path: 'libs/dep.gds', md5: 'cafebabe', bytes: 4096 }] }
    );
    const texts = ext.children.map((c) => c.textContent);
    assert.ok(texts.some((s) => s.includes('Design references')));
    assert.ok(texts.some((s) => s.includes('libs/dep.gds · RO')));
    assert.ok(texts.some((s) => s.includes('Opened GDS')));
    assert.ok(ext.children.some((c) => c.dataset?.gdsPath === 'D:\\mpw\\a.gds'));
  } finally {
    env.restore();
  }
});

test('Cache & Memory Settings: validates bounds, persists/clears in desktop mode, and stays strictly disabled in Wasm & ?embed=1', async () => {
  assert.deepEqual(sanitizePerformanceSettings({ memoryLimitMb: 64, pageCacheMb: 9999, workers: -5, diskCacheEnabled: false, diskCacheDir: ' ', diskCacheMaxMb: 100 }), {
    memoryLimitMb: 256,
    pageCacheMb: 512,
    workers: 0,
    diskCacheEnabled: false,
    diskCacheDir: null,
    vectorAutoThreshold: 100000,
    diskCacheMaxMb: 512
  });
  assert.equal(formatByteSize(0), '0 B');
  assert.equal(formatByteSize(2 * 1024 * 1024 * 1024), '2.00 GiB');

  // Strictly disabled in online Wasm (desktop=false) and ?embed=1 (embedded=true).
  let touched = false;
  const wasmCtl = createCacheSettingsController({
    session: { getPerformanceSettings: () => { touched = true; } },
    desktop: false,
    embedded: false
  });
  const embedCtl = createCacheSettingsController({
    session: { getPerformanceSettings: () => { touched = true; } },
    desktop: true,
    embedded: true
  });
  assert.equal(wasmCtl.enabled, false);
  assert.equal(embedCtl.enabled, false);
  await wasmCtl.openDialog();
  await embedCtl.openDialog();
  assert.equal(touched, false, 'Wasm and ?embed=1 must never touch cache/performance IPC');

  // Desktop mode opens modal, renders stats, clears cache, and saves validated settings.
  const env = fakeDom();
  try {
    let savedPayload = null;
    let cleared = 0;
    const session = {
      performance: defaultPerformanceSettings(),
      async getPerformanceSettings() {
        return { ...this.performance };
      },
      async savePerformanceSettings(next) {
        savedPayload = next;
        this.performance = next;
        return next;
      },
      async gdsCacheStats() {
        return {
          dir: 'C:\\cache\\gds-index',
          defaultDir: 'C:\\cache\\gds-index',
          usedBytes: 512 * 1024 * 1024,
          maxBytes: 2048 * 1024 * 1024,
          entryCount: 3,
          cpuCores: 8
        };
      },
      async gdsCacheClear() {
        cleared++;
        return {
          dir: 'C:\\cache\\gds-index',
          defaultDir: 'C:\\cache\\gds-index',
          usedBytes: 0,
          maxBytes: 2048 * 1024 * 1024,
          entryCount: 0,
          cpuCores: 8
        };
      }
    };
    const ctl = createCacheSettingsController({ session, desktop: true, embedded: false, hasDesign: () => true });
    assert.equal(ctl.enabled, true);
    await ctl.openDialog();
    const dlg = env.nodes.get('cacheSettingsModal');
    assert.equal(dlg.open, true);
    assert.match(env.nodes.get('perfCacheUsage').textContent, /512\.0 MiB/);
    assert.match(env.nodes.get('perfCacheUsage').textContent, /3 cached layouts/);

    // Clear cache refreshes usage immediately.
    await env.nodes.get('perfClearCache').onclick();
    assert.equal(cleared, 1);
    assert.match(env.nodes.get('perfCacheUsage').textContent, /0 B/);
    assert.match(env.nodes.get('perfCacheUsage').textContent, /Cleared/);

    // Invalid custom memory input blocks save with warning; valid value saves cleanly.
    const memInput = env.nodes.get('perfMemCustom');
    memInput.value = '100';
    memInput.oninput();
    await env.nodes.get('perfSaveBtn').onclick();
    assert.equal(savedPayload, null, 'invalid out-of-range memory budget must not save');

    memInput.value = '8192';
    memInput.oninput();
    await env.nodes.get('perfSaveBtn').onclick();
    assert.equal(savedPayload.memoryLimitMb, 8192);
    assert.equal(dlg.open, false);
  } finally {
    env.restore();
  }
});

test('Progressive rendering: coarse-to-fine plan, non-flashing layer buffer, incremental Renderer, and Session cancel', async () => {
  // Lightweight 2-layer vector scene stays single-pass step=1 with zero coarse overhead.
  assert.equal(shouldUseCoarsePass({ requestedBitmap: false, activeLayers: 2, totalLayers: 2 }), false);
  assert.deepEqual(planProgressivePasses({ requestedBitmap: false, activeLayers: 2, totalLayers: 2 }), [
    { step: 1, coarse: false }
  ]);
  // Lightweight 2-layer bitmap scene without large inventory also stays single-pass.
  assert.equal(shouldUseCoarsePass({ requestedBitmap: true, activeLayers: 2, totalLayers: 2, hasInventory: false }), false);
  // Lightweight non-desktop Web Wasm bitmap scene (even with inventory and 4+ layers) skips coarse pass when element count is small.
  assert.equal(
    shouldUseCoarsePass({
      requestedBitmap: true,
      desktop: false,
      activeLayers: 12,
      totalLayers: 12,
      hasInventory: true,
      refsOnDisk: false,
      estimatedElements: 500
    }),
    false
  );
  assert.deepEqual(
    planProgressivePasses({
      requestedBitmap: true,
      desktop: false,
      activeLayers: 8,
      totalLayers: 8,
      hasInventory: true,
      refsOnDisk: false,
      estimatedElements: COARSE_WEB_ELEMENT_THRESHOLD - 1
    }),
    [{ step: 1, coarse: false }]
  );
  // Dense non-desktop Web Wasm bitmap scene (>= COARSE_WEB_ELEMENT_THRESHOLD) retains coarse preview -> step 1 refinement.
  assert.equal(
    shouldUseCoarsePass({
      requestedBitmap: true,
      desktop: false,
      activeLayers: 4,
      totalLayers: 4,
      hasInventory: true,
      refsOnDisk: false,
      estimatedElements: COARSE_WEB_ELEMENT_THRESHOLD
    }),
    true
  );
  // Desktop or disk-backed multi-layer bitmap scenes always keep coarse preview even when estimatedElements is small.
  assert.equal(
    shouldUseCoarsePass({
      requestedBitmap: true,
      desktop: true,
      activeLayers: 4,
      totalLayers: 4,
      hasInventory: true,
      refsOnDisk: false,
      estimatedElements: 50
    }),
    true
  );
  assert.equal(
    shouldUseCoarsePass({
      requestedBitmap: true,
      desktop: false,
      activeLayers: 4,
      totalLayers: 4,
      hasInventory: true,
      refsOnDisk: true,
      estimatedElements: 50
    }),
    true
  );
  // Heavy bitmap scene (4+ layers or large GDS) plans coarse preview -> step 1 refinement.
  assert.equal(chooseCoarseStep({ activeLayers: 8, totalLayers: 8 }), 4);
  assert.equal(chooseCoarseStep({ activeLayers: 79, totalLayers: 79, refsOnDisk: true }), 4);
  assert.equal(alignDimension(1003, 4), 1004);
  assert.equal(alignDimension(711, 4), 712);
  assert.equal(alignDimension(256, 4), 256);
  assert.equal(alignDimension(1, 4), 4);
  assert.deepEqual(
    planProgressivePasses({ requestedBitmap: true, activeLayers: 79, totalLayers: 79, hasInventory: true, refsOnDisk: true }),
    [
      { step: 4, coarse: true },
      { step: 1, coarse: false }
    ]
  );
  // Desktop Auto mode on large multi-layer GDS also enables coarse step=4 preview -> fine step=1 refinement.
  assert.deepEqual(
    planProgressivePasses({ requestedBitmap: false, desktop: true, preference: 0, activeLayers: 20, totalLayers: 20, hasInventory: true }),
    [
      { step: 4, coarse: true },
      { step: 1, coarse: false }
    ]
  );
  // Explicit Vectors mode (preference=1) never schedules a bitmap coarse pass.
  assert.deepEqual(
    planProgressivePasses({ requestedBitmap: false, desktop: true, preference: 1, activeLayers: 20, totalLayers: 20, hasInventory: true }),
    [{ step: 1, coarse: false }]
  );
  // Direct subcell view never uses bitmap coarse pass.
  assert.deepEqual(
    planProgressivePasses({ requestedBitmap: true, activeLayers: 20, totalLayers: 20, localRoot: 5 }),
    [{ step: 1, coarse: false }]
  );
  // Layer frame buffer retains coarse tiles on layers not yet refined (zero white flash!).
  const buf = createLayerFrameBuffer(3, 'tiles');
  buf.setLayer(0, { begin: { target: 'tiles', step: 4 }, blocks: [{ id: 'c0' }] });
  buf.setLayer(1, { begin: { target: 'tiles', step: 4 }, blocks: [{ id: 'c1' }] });
  buf.setLayer(2, { begin: { target: 'tiles', step: 4 }, blocks: [{ id: 'c2' }] });
  assert.equal(buf.filledCount(), 3);
  // Refine layer 0 only -> layers 1 and 2 still hold their coarse blocks!
  buf.setLayer(0, { begin: { target: 'tiles', step: 1 }, blocks: [{ id: 'f0' }] });
  const snap = buf.snapshotSets();
  assert.equal(snap[0].blocks[0].id, 'f0');
  assert.equal(snap[1].blocks[0].id, 'c1');
  assert.equal(snap[2].blocks[0].id, 'c2');

  // Open progress formatter computes percentages & counters in both EN and ZH.
  const pEn = formatOpenProgress(
    { fileName: 'mpw.gds', stage: 'scanning', doneBytes: 1200 * 1024 * 1024, totalBytes: 2400 * 1024 * 1024, doneCells: 5000, totalCells: 10000, indeterminate: false },
    (_zh, en) => en
  );
  assert.equal(pEn.percent, 50);
  assert.match(pEn.label, /Scanning/);
  assert.match(pEn.detail, /1\.17 GiB \/ 2\.34 GiB/);
  assert.match(pEn.detail, /5,000 \/ 10,000 cells/);

  // Session.display passes step for tiles and translates backend "Cancelled" into { cancelled: true }.
  const seenKeys = [];
  class CancelSession extends Session {
    constructor() {
      super();
      this.planes = 511;
      this.update({ revision: '1', view: '2' });
    }
    async render(begin, _inv, _bm, opts) {
      seenKeys.push({ step: begin.step, target: begin.target, token: opts?.renderToken });
      return { error: 'Cancelled' };
    }
  }
  const s = new CancelSession();
  await assert.rejects(
    () => s.display([1, 0], ['0', '0', '100', '100'], null, true, { step: 8, renderToken: 42 }),
    (err) => err.cancelled === true
  );
  assert.deepEqual(seenKeys, [{ step: 8, target: 'tiles', token: 42 }]);

  // Renderer.setScene(partial, true, { incremental: true }) preserves styles, visibility, root, selection, and view!
  const canvas = { clientWidth: 400, clientHeight: 300, width: 400, height: 300 };
  const overlay = { clientWidth: 400, clientHeight: 300, width: 400, height: 300, getContext: () => ({}) };
  const r = new Renderer(canvas, overlay);
  let loads = 0, releases = 0, frames = 0;
  r.load = () => { loads++; };
  r.release = () => { releases++; };
  r.dropHighlight = () => {};
  r.highlightChanged = () => {};
  r.stylesChanged = () => {};
  r.frame = () => { frames++; };

  const baseScene = { structs: [], roots: [], layers: [{ ld: [1, 0] }, { ld: [2, 0] }], tiles: [], revision: '1', recordingId: '1/1' };
  r.setScene(baseScene, true);
  r.res = { entries: [{ visible: true, selectable: true }, { visible: false, selectable: true }], layers: [{}, {}], passes: [] };
  r.entryVis = [true, false];
  r.vis = [true, false];
  r.view = { cx: 123, cy: 456, s: 2.5 };
  r.sel = { si: 0, el: 1 };

  const nextPartial = { ...baseScene, tiles: [{ l: 0, b: { family: 1 } }] };
  r.setScene(nextPartial, true, { incremental: true });
  assert.equal(r.scene, nextPartial);
  assert.deepEqual(r.vis, [true, false], 'incremental update must preserve layer visibility');
  assert.deepEqual(r.entryVis, [true, false], 'incremental update must preserve entry visibility');
  assert.deepEqual(r.view, { cx: 123, cy: 456, s: 2.5 }, 'incremental update must preserve viewport');
  assert.deepEqual(r.sel, { si: 0, el: 1 }, 'incremental update must preserve selection');
  assert.ok(r.res !== null, 'incremental update must preserve resolved styles');
  assert.equal(loads, 2);
  assert.equal(releases, 2);
  assert.equal(frames, 2);
});

test('Parallel layer binary packet decoding and Desktop.renderLayersParallel LLDB validation contract', async () => {
  // Build a real framed LLDB record stream matching parallel.rs (rev=1, view=1, request=1, tx_id=1, plane_mask=511, step=4).
  function encodeFramed(controlObj, binary = new Uint8Array(0)) {
    const text = new TextEncoder().encode(JSON.stringify(controlObj));
    const tPad = (8 - (text.length % 8)) % 8;
    const bPad = (8 - (binary.length % 8)) % 8;
    const out = new Uint8Array(8 + text.length + tPad + binary.length + bPad);
    const dv = new DataView(out.buffer);
    dv.setUint32(0, text.length, true);
    dv.setUint32(4, binary.length, true);
    out.set(text, 8);
    out.set(binary, 8 + text.length + tPad);
    return out;
  }
  function makePacket(index, kindCode, step, flags, payload = new Uint8Array(0)) {
    const out = new Uint8Array(16 + payload.length);
    const dv = new DataView(out.buffer);
    dv.setUint32(0, index, true);
    dv.setUint32(4, kindCode, true);
    dv.setUint32(8, step, true);
    dv.setUint32(12, flags, true);
    out.set(payload, 16);
    return out;
  }

  const baseKey = {
    revision: '1',
    view: '1',
    request: '1',
    tx_id: '1',
    group: 0,
    layer: [1, 0],
    covered_box: ['0', '0', '256', '256'],
    step: 4,
    target: 'tiles',
    plane_mask: 511,
    preview: true
  };
  const r1 = encodeFramed({ ...baseKey, op: 'report', complete: true });
  const r2 = encodeFramed({ ...baseKey, op: 'tx_begin', expected: null });
  const r3 = encodeFramed({ op: 'tx_commit', revision: '1', view: '1', request: '1', tx_id: '1', count: '0', complete: true });
  const lldb = new Uint8Array(r1.length + r2.length + r3.length);
  lldb.set(r1, 0);
  lldb.set(r2, r1.length);
  lldb.set(r3, r1.length + r2.length);

  const p0 = makePacket(0, 0, 4, 1, lldb);
  const decoded = decodeLayerPacket(p0.buffer);
  assert.equal(decoded.index, 0);
  assert.equal(decoded.kind, 'ready');
  assert.equal(decoded.step, 4);
  assert.equal(decoded.bitmap, true);
  assert.equal(decoded.payload.length, lldb.length);

  class MockChannel {
    constructor() {
      this.onmessage = null;
    }
  }
  const d = new Desktop(
    async (cmd, args) => {
      if (cmd === 'render_layers_parallel') {
        assert.equal(args.renderToken, 99);
        assert.equal(args.jobs.length, 4);
        assert.deepEqual(args.jobs.map(j => j.wholeScope), [false, true, false, false]);
        assert.deepEqual(args.jobs.map(j => j.preferVectors), [false, true, false, false]);
        // Simulate delayed async Tauri Channel delivery AFTER invoke() resolves,
        // including DONE arriving slightly before the final large layer packet!
        queueMicrotask(() => {
          args.onLayer.onmessage(makePacket(4, 255, 0, 0).buffer); // DONE (expected=4)
          setTimeout(() => {
            args.onLayer.onmessage(p0.buffer);
            args.onLayer.onmessage(makePacket(1, 1, 0, 0).buffer); // Reduce
            args.onLayer.onmessage(makePacket(2, 2, 0, 0).buffer); // Cancelled
            args.onLayer.onmessage(makePacket(3, 4, 0, 0).buffer); // Unsupported
          }, 10);
        });
        return null;
      }
      return null;
    },
    async () => () => {},
    MockChannel
  );
  assert.equal(d.supportsParallelRender, true);

  const received = [];
  await d.renderLayersParallel(
    [
      parallelLayerJob(0, [1, 0], { coarse: true, step: 4 }, false, 1, ['0', '0', '256', '256']),
      parallelLayerJob(1, [2, 0], { coarse: false }, false, 1, ['0', '0', '256', '256'], true),
      parallelLayerJob(2, [3, 0], { coarse: false }, false, 0, ['0', '0', '256', '256']),
      parallelLayerJob(3, [4, 0], { coarse: false }, true, 2, ['0', '0', '256', '256'])
    ],
    {
      renderToken: 99,
      current: () => true,
      onLayer: (ev) => received.push(ev)
    }
  );
  assert.equal(received.length, 4, 'renderLayersParallel must wait for all delayed channel frames + DONE sentinel');
  assert.equal(received[0].status, 'ready');
  assert.equal(received[0].step, 4);
  assert.equal(received[0].bitmap, true);
  assert.equal(received[0].set.begin.target, 'tiles');
  assert.equal(received[1].status, 'reduce');
  assert.equal(received[2].status, 'cancelled');
  assert.equal(received[3].status, 'unsupported');

  // P1 #1: Late coarse packet arriving after coarse pass ends must NEVER invoke onLayer or overwrite fine buffer!
  let leakedChannel = null;
  const dLate = new Desktop(
    async (cmd, args) => {
      if (cmd === 'render_layers_parallel') {
        leakedChannel = args.onLayer;
        args.onLayer.onmessage(p0.buffer);
        args.onLayer.onmessage(makePacket(1, 255, 0, 0).buffer);
      }
      return null;
    },
    async () => () => {},
    MockChannel
  );
  let lateHits = 0;
  await dLate.renderLayersParallel(
    [{ layerIndex: 78, layer: [1, 0], bitmap: true, previewStep: 4, coveredBox: ['0', '0', '256', '256'] }],
    { renderToken: 100, current: () => true, onLayer: ev => { assert.equal(ev.layerIndex,78); lateHits++; } }
  );
  assert.equal(lateHits, 1);
  leakedChannel.onmessage(p0.buffer);
  assert.equal(lateHits, 1, 'Late packet after pass completion must be silently ignored');

  // Malformed packet (unknown kind=99) must reject cleanly!
  assert.equal(decodeLayerPacket(makePacket(0, 99, 0, 0).buffer), null);
  assert.equal(decodeLayerPacket(makePacket(0, 0, 0, 0).buffer), null, 'step=0 ready packet must be rejected');
  const dBad = new Desktop(
    async (cmd, args) => {
      if (cmd === 'render_layers_parallel') {
        queueMicrotask(() => args.onLayer.onmessage(makePacket(0, 99, 0, 0).buffer));
      }
      return null;
    },
    async () => () => {},
    MockChannel
  );
  await assert.rejects(
    () =>
      dBad.renderLayersParallel(
        [{ layerIndex: 0, layer: [1, 0], bitmap: true, previewStep: 4, coveredBox: ['0', '0', '256', '256'] }],
        { renderToken: 101, current: () => true, onLayer: () => {} }
      ),
    /Malformed parallel render packet/
  );
});

test('Review R1 P2 #9, #10, #11 & P1 #2: cache dir draft guard, platform path normalization, and parallel vector fallback', async () => {
  // P2 #11: Windows alias dedup vs POSIX case sensitivity.
  assert.equal(
    normalizeDesktopPathKey('C:/Dir/../Dir/Chip.GDS', true),
    normalizeDesktopPathKey('\\\\?\\c:\\dir\\chip.gds', true)
  );
  assert.notEqual(
    normalizeDesktopPathKey('/tmp/Chip.gds', false),
    normalizeDesktopPathKey('/tmp/chip.gds', false),
    'POSIX paths must preserve case'
  );
  assert.equal(sanitizeOpenedGds(['C:/a/../b/Top.gds', '\\\\?\\c:\\b\\top.GDS'], true).length, 1);
  assert.equal(sanitizeOpenedGds(['/tmp/Top.gds', '/tmp/top.gds'], false).length, 2);
  assert.equal(sameDesktopPathKey('/tmp/Top.gds', '/tmp/top.gds', false), false);
  assert.equal(sameDesktopPathKey('C:/Work/../Work/A.gds', 'c:\\work\\a.gds', true), true);

  // P2 #9: Changing cache dir draft disables Clear Cache and blocks calling gdsCacheClear().
  const env = fakeDom();
  try {
    let clearCalls = 0;
    const session = {
      desktop: true,
      async getPerformanceSettings() {
        return {
          memoryLimitMb: 4096,
          pageCacheMb: 128,
          workers: 0,
          diskCacheEnabled: true,
          diskCacheDir: null,
          diskCacheMaxMb: 2048
        };
      },
      async gdsCacheStats() {
        return {
          dir: '/cache/default',
          defaultDir: '/cache/default',
          usedBytes: 2048,
          maxBytes: 2048 * 1024 * 1024,
          entryCount: 1,
          cpuCores: 8
        };
      },
      async pickCacheDir() {
        return '/cache/custom-new';
      },
      async gdsCacheClear() {
        clearCalls++;
        return { dir: '/cache/default', defaultDir: '/cache/default', usedBytes: 0, maxBytes: 2048 * 1024 * 1024, entryCount: 0, cpuCores: 8 };
      }
    };
    const ctrl = createCacheSettingsController({ session, desktop: true, embedded: false, hasDesign: () => false });
    await ctrl.openDialog();
    const clearBtn = env.nodes.get('perfClearCache');
    const browseBtn = env.nodes.get('perfBrowseDir');
    const resetBtn = env.nodes.get('perfResetDir');
    assert.equal(clearBtn.disabled, false);
    await browseBtn.onclick();
    assert.equal(clearBtn.disabled, true, 'Clear Cache must disable when cache dir draft is unsaved');
    await clearBtn.onclick();
    assert.equal(clearCalls, 0, 'Clicking Clear Cache while dir draft is dirty must not clear old dir');
    resetBtn.onclick();
    assert.equal(clearBtn.disabled, false, 'Reverting dir draft back to saved re-enables Clear Cache');
  } finally {
    env.restore();
  }

  // P1 #2 & P2 #10: Verify workbench.js parallel unsupported fallback and transactional remove-GDS guard.
  const wbSrc = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(wbSrc.includes("ev.status === 'unsupported'"), 'workbench.js must handle parallel unsupported transform fallback');
  assert.ok(
    wbSrc.includes('requestedBitmap && (!next.hasInventory || unsupportedBitmap())'),
    'workbench.js must fall back to vectors on parallel reduce with unsupported transforms'
  );
  assert.ok(
    wbSrc.includes('const switched = await openDesktopPath(next.path);') && wbSrc.includes('if (!switched?.ok)'),
    'desktopRemoveGds must await next target switch and keep active entry on failure'
  );
});

test('Review R2 P2 #3 & #5: strict DONE/flags/onmessage error rejection and Windows Unicode pathKey folding', async () => {
  function makePacket(index, kindCode, step, flags, payload = new Uint8Array(0)) {
    const out = new Uint8Array(16 + payload.length);
    const dv = new DataView(out.buffer);
    dv.setUint32(0, index, true);
    dv.setUint32(4, kindCode, true);
    dv.setUint32(8, step, true);
    dv.setUint32(12, flags, true);
    out.set(payload, 16);
    return out;
  }
  class MockChannel {
    constructor() {
      this.onmessage = null;
    }
  }
  const twoJobs = [
    { layerIndex: 0, layer: [1, 0], bitmap: true, previewStep: 4, coveredBox: ['0', '0', '256', '256'] },
    { layerIndex: 1, layer: [2, 0], bitmap: true, previewStep: 4, coveredBox: ['0', '0', '256', '256'] }
  ];

  // Non-Ready frames must reject non-zero flags or step; DONE rejects flags outside 0|1.
  assert.equal(decodeLayerPacket(makePacket(0, 1, 0, 1).buffer), null, 'Reduce with non-zero flags must be rejected');
  assert.equal(decodeLayerPacket(makePacket(0, 1, 4, 0).buffer), null, 'Reduce with non-zero step must be rejected');
  assert.equal(decodeLayerPacket(makePacket(0, 2, 0, 1).buffer), null, 'Cancelled with non-zero flags must be rejected');
  assert.equal(decodeLayerPacket(makePacket(0, 3, 0, 1).buffer), null, 'Error with non-zero flags must be rejected');
  assert.equal(decodeLayerPacket(makePacket(0, 4, 0, 1).buffer), null, 'Unsupported with non-zero flags must be rejected');
  assert.equal(decodeLayerPacket(makePacket(2, 255, 0, 2).buffer), null, 'DONE with flags=2 must be rejected');
  assert.equal(decodeLayerPacket(makePacket(2, 255, 1, 0).buffer), null, 'DONE with step!=0 must be rejected');
  assert.deepEqual(
    decodeLayerPacket(makePacket(0, 255, 0, 1).buffer),
    { kind: 'done', expectedCount: 0, cancelled: true, payload: new Uint8Array(0) }
  );

  // Truncated non-cancelled DONE(0) or DONE(1) on a 2-job batch MUST reject instead of committing empty/partial canvas!
  for (const shortCount of [0, 1]) {
    const dShort = new Desktop(
      async (cmd, args) => {
        if (cmd === 'render_layers_parallel') {
          queueMicrotask(() => {
            if (shortCount === 1) args.onLayer.onmessage(makePacket(0, 1, 0, 0).buffer);
            args.onLayer.onmessage(makePacket(shortCount, 255, 0, 0).buffer);
          });
        }
        return null;
      },
      async () => () => {},
      MockChannel
    );
    await assert.rejects(
      () => dShort.renderLayersParallel(twoJobs, { renderToken: 200 + shortCount, current: () => true, onLayer: () => {} }),
      /Incomplete parallel render batch/
    );
  }

  // Pre-cancelled DONE(0, cancelled=true) resolves with { cancelled: true } without invoking onLayer.
  let cancelledHits = 0;
  const dCancelled = new Desktop(
    async (cmd, args) => {
      if (cmd === 'render_layers_parallel') {
        queueMicrotask(() => args.onLayer.onmessage(makePacket(0, 255, 0, 1).buffer));
      }
      return null;
    },
    async () => () => {},
    MockChannel
  );
  const cancelRes = await dCancelled.renderLayersParallel(twoJobs, {
    renderToken: 205,
    current: () => true,
    onLayer: () => cancelledHits++
  });
  assert.deepEqual(cancelRes, { cancelled: true });
  assert.equal(cancelledHits, 0);

  // Invalid UTF-8 bytes in an Error packet inside channel.onmessage MUST reject immediately (never hang!).
  const badUtf8 = new Uint8Array([0xff, 0xfe, 0x80]);
  const dBadUtf8 = new Desktop(
    async (cmd, args) => {
      if (cmd === 'render_layers_parallel') {
        queueMicrotask(() => args.onLayer.onmessage(makePacket(0, 3, 0, 0, badUtf8).buffer));
      }
      return null;
    },
    async () => () => {},
    MockChannel
  );
  await assert.rejects(
    () => dBadUtf8.renderLayersParallel(twoJobs, { renderToken: 206, current: () => true, onLayer: () => {} }),
    TypeError
  );

  // P2 #5: Windows Unicode path case folding (e.g. C:\Ä.gds <-> C:/ä.GDS) matches backend settings.rs.
  assert.equal(normalizeDesktopPathKey('C:\\Ä.gds', true), 'c:\\ä.gds');
  assert.equal(normalizeDesktopPathKey('C:/ä.GDS', true), 'c:\\ä.gds');
  assert.equal(
    sameDesktopPathKey({ path: 'C:\\Ä.gds', pathKey: 'c:\\ä.gds' }, 'C:/ä.GDS', true),
    true
  );
  assert.equal(sameDesktopPathKey('/tmp/Ä.gds', '/tmp/ä.gds', false), false);

  // Verify workbench.js honors batchResult.cancelled and forwards full entry (with pathKey) to desktopRemoveGds.
  const wbSrc = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(
    wbSrc.includes('if (batchResult?.cancelled) sawCancelled = true;'),
    'workbench.js must suppress commit when renderLayersParallel returns { cancelled: true }'
  );
  assert.ok(
    wbSrc.includes('desktopRemoveGds(item)') && wbSrc.includes('sameDesktopPath(session.opened, target)'),
    'workbench.js must forward full GDS entry (including backend pathKey) to desktopRemoveGds'
  );
});

import { hierarchy } from '../ui/render/panels.js';
import { inventory } from '../ui/render/scene.js';
import { estimateScopeElements, fitsZoomedVectors } from '../ui/render/scope-mode.js';

test('atomic residency distinguishes absent, empty, preview, reduced and exact layers', () => {
  const buffer = createLayerFrameBuffer(5);
  const layer = (step = 1, blocks = [{}]) => ({begin:{target:'tiles',step},blocks});
  buffer.setLayer(0,layer(4));
  buffer.setLayer(1,layer(4));
  buffer.setLayer(2,layer(1,[]));
  const preview = buffer.snapshot();
  buffer.setLayer(0,layer());
  buffer.reduce(1);
  buffer.reduce(3);
  const committed = buffer.snapshot();
  assert.deepEqual(preview.map(s=>s.status),['preview','preview','ready-empty','missing','missing']);
  assert.deepEqual(committed.map(s=>s.status),['ready','reduced','ready-empty','reduced','missing']);
  assert.equal(committed[1].set,preview[1].set);
  assert.deepEqual(missingLayers(committed,()=>true),[4]);
  const update = createLayerFrameBuffer(5,'tiles',committed);
  update.setLayer(4,layer());
  assert.equal(update.snapshot()[0],committed[0]);
  assert.equal(committed[4].status,'missing');
  assert.deepEqual(missingLayers(update.snapshot(),()=>true),[]);
});

test('desktop pan keeps rational wire phase across coarse and fine passes', () => {
  const view={cx:1342337.12,cy:781222.73,s:1/3298.317,width:801,height:601,dpr:1};
  const first=expandedGrid(view,4);
  const pan=(pixels,prev)=>expandedGrid({...view,cx:view.cx+pixels/view.s},1,null,prev);
  const second=pan(350,first);
  assert.equal(second.offset[0]%4===0,true);
  assert.ok(Math.abs((second.cx-first.cx)*view.s+second.offset[0])<1e-6);
  assert.ok(containsGrid(second,{...view,cx:view.cx+350/view.s}));
  assert.deepEqual(pan(700,second).anchor,[first.cx,first.cy]);
  assert.deepEqual(pan(700,second).offset,[-700,0]);
  assert.deepEqual(pan(350.5,first).anchor,[first.cx,first.cy]);
  assert.equal(expandedGrid({...view,s:view.s*2},1,null,first).anchor,undefined);
});

test('fractional DPR pans snap the total displacement without drifting from the wire anchor', () => {
  for (const dpr of [1.25,1.5]) {
    const view={cx:1342337.12,cy:781222.73,s:1/3298.317,width:800,height:640,dpr};
    const first=expandedGrid(view,4);
    let grid=first;
    for (let i=1;i<=32;i++) {
      const dx=i*137.3, dy=-i*83.7;
      const next={...view,cx:view.cx+dx/view.s,cy:view.cy+dy/view.s};
      grid=expandedGrid(next,1,null,grid);
      assert.deepEqual(grid.anchor,[first.cx,first.cy]);
      assert.ok(grid.offset.every(v=>v%4===0));
      assert.ok(Math.abs(grid.offset[0]+dx*dpr)<=2+1e-9);
      assert.ok(Math.abs(grid.offset[1]+dy*dpr)<=2+1e-9);
      assert.equal(grid.cx,first.cx-grid.offset[0]/(view.s*dpr));
      assert.equal(grid.cy,first.cy-grid.offset[1]/(view.s*dpr));
      assert.ok(containsGrid(grid,next));
    }
    const resized={...view,width:736,height:576};
    const smaller=expandedGrid(resized,1,null,grid);
    assert.deepEqual(smaller.anchor,[first.cx,first.cy]);
    assert.ok(containsGrid(smaller,resized));
    assert.equal(expandedGrid({...view,width:802},1,null,first).anchor,undefined);
  }
});

test('overscan preserves odd display grid, requires exact pitch, scope and interior', () => {
  const view={cx:500,cy:300,s:0.25,width:801,height:601,dpr:1};
  const grid=expandedGrid(view,4);
  assert.equal(grid.w%4+grid.h%4,0);
  assert.ok(grid.w>=1001 && grid.h>=751);
  assert.equal(containsGrid(grid,{...view,cx:view.cx+60/view.s}),true);
  for (const change of [{cx:501},{width:800},{width:600,height:500,cy:300.5},{width:grid.w-6,cx:grid.cx}])
    assert.ok(containsGrid(grid,{...view,...change}));
  for (const change of [{cx:913},{cy:-100},{s:0.26},{width:grid.w-5},{height:grid.h-5},{dpr:2}])
    assert.equal(containsGrid(grid,{...view,...change}),false);
  assert.equal(expandedGrid(view,1,{limit:100,bytes:99}).w,801);
  const key={recordingId:'d/1',revision:'1',generation:1,mode:0,root:null,submission:null,context:''};
  for (const field of Object.keys(key)) assert.equal(sameScope(key,{...key,[field]:'changed'}),false);
});

test('compact mixed inventory keeps ordered identities and virtualizes 8440 searchable cells', () => {
  const env=fakeDom();
  try {
    const structs=Array.from({length:8440},(_,node)=>({node,name:'cell'+node}));
    const srefs=[];
    for (let i=1;i<8440;i++) srefs.push(i*2,i,i%16,-i,i);
    structs[0].srefs=srefs;
    structs[0].refs=[{ordinal:'3',s:1,origin:[4,5],magExact:'1',angleExact:'0',
      cols:2,rows:1,arefPoints:[[4,5],[8,5],[4,6]]}];
    const scene=inventory({inventory:{inventoryVersion:2,roots:[0],structs}});
    scene.ids=['root:0'];
    const refs=scene.structs[0].refs;
    assert.equal(refs.length,8440);
    assert.ok(refs.srefs instanceof Int32Array);
    assert.equal(refs[0].angle,90);
    assert.equal(refs[1].cols,2);
    assert.equal(refs[2].ordinal,'4');
    assert.equal(refs[12].strans,0x8002);
    assert.deepEqual(refs[12].origin,[-12,12]);
    assert.equal(refs.findIndex(r=>r.ordinal==='6'),3);
    let clicked;
    hierarchy(scene,(root,path)=>{clicked={root,path};});
    const index=env.nodes.get('index');
    assert.ok(index.children.length>150 && index.children.length<=200);
    assert.ok(env.nodes.get('hier').children[1].children.length<=401);
    const filter=env.nodes.get('filter');
    filter.value='CELL8439';
    filter.oninput();
    assert.equal(index.children.length,1);
    index.children[0].click();
    assert.equal(clicked.root,0);
    assert.equal(clicked.path[0].child,8439);
    assert.equal(clicked.path[0].element,String(8439*2));
  } finally {env.restore();}
});

test('desktop memory status includes managed and GPU budgets, gracefully handles an older host', async () => {
  const env=fakeDom();
  try {
    assert.equal(defaultPerformanceSettings().memoryLimitMb,1024);
    assert.ok(MEMORY_PRESETS_MB.includes(512));
    const old=new Desktop(async()=>{throw Error('unknown command');});
    assert.equal(await old.memoryStats(),null);
    const mb=1024*1024;
    const desktop=new Desktop(async cmd=>{
      assert.equal(cmd,'core_memory_stats');
      return {managedUsedBytes:10*mb,managedLimitBytes:1024*mb,diskCacheEnabled:true};
    });
    const pill=memoryStatus(await desktop.memoryStats(),{bytes:2*mb,limit:256*mb});
    assert.match(pill.text,/12 \/ 1280 MiB.*Disk/);
    assert.match(pill.title,/GPU 2.0 MiB/);
  } finally {env.restore();}
});

test('mixed rendering prunes coverage-only branches and retains vector grandchildren independent of picking', () => {
  const canvas={getContext:()=>({})}, r=new Renderer(canvas,canvas);
  const cell=(children=[])=>({bbox:[0,0,100,100],texts:[],layers:[],
    refs:children.map(s=>({s,m:[1,0,0,1,0,0]}))});
  const structs=[cell([1,2]),cell(),cell([3]),cell()];
  structs[3].layers.push({l:1});
  r.scene={structs,roots:[0],tiles:[{l:0}],layers:[{},{}]};
  r.res={layers:[{entries:[0]},{entries:[1]}],passes:[]};
  r.entryVis=[true,true];
  r.vis=[true,false];
  r.view={s:1,cx:50,cy:50};
  const frame={v:r.view,W:200,H:200,dpr:1};
  assert.deepEqual([...r.collect(frame,[0]).inst.keys()],[0,2,3]);
  r.frame=()=>{};
  r.setEntryVisible(1,false);
  assert.equal(r.collect(frame,[0]).inst.size,0);
});

test('deferred hierarchy loads a page only on expand and indexes its placement route', async () => {
  const env=fakeDom();
  try {
    const scene=inventory({inventory:{roots:[0],structs:[
      {node:0,name:'top',refsOnDisk:true,refCount:1},{node:1,name:'late'}
    ]}});
    scene.ids=['root:0'];
    const calls=[];
    let route;
    hierarchy(scene,(root,path)=>{route=path;},async (node,offset,limit)=>{
      calls.push({node,offset,limit});
      return {node,offset,total:1,refs:[{ordinal:17,s:1,origin:[0,0]}]};
    });
    assert.equal(calls.length,0);
    const [row,children]=env.nodes.get('hier').children;
    children.isConnected=true;
    row.children[0].click();
    await Promise.resolve();
    assert.deepEqual(calls,[{node:0,offset:0,limit:180}]);
    env.nodes.get('index').children[1].click();
    assert.equal(route[0].element,'17');
    assert.equal(route[0].child,1);
  } finally {env.restore();}
});

test('estimateScopeElements uses Wasm layerRuns to avoid multi-layer single-page inflation and keep lightweight Web bitmap single-pass', () => {
  // Real Wasm inventory omits layerElements and provides half-open [start, end, li] layerRuns.
  // A single 400-shape page spanning 10 layers must count as 400 (not 400 * 10 = 4000 via pageCounts).
  const layers = Array.from({ length: 10 }, (_, i) => ({ ld: [i + 1, 0] }));
  const layerKeys = layers.map(({ ld }) => ld.join(','));
  const layerRuns = layers.map((_, li) => [BigInt(li * 40), BigInt((li + 1) * 40), li]);
  const singlePageMultiLayer = {
    node: 0,
    name: 'ota_top',
    bbox: [0, 0, 10000, 10000],
    ranges: [[0, 399]],
    physical: new Map([[0, new Set(layerKeys)]]),
    layerRuns,
    refs: []
  };
  const scene = { layers, roots: [0], structs: [singlePageMultiLayer], hasInventory: true, refsOnDisk: false };

  const allShown = estimateScopeElements(scene, [0], null, () => true, COARSE_WEB_ELEMENT_THRESHOLD);
  assert.equal(allShown.count, 400, 'layerRuns must count exact 400 shapes instead of 400*10 pageCounts upper bound');
  assert.equal(
    shouldUseCoarsePass({
      requestedBitmap: true,
      desktop: false,
      activeLayers: 10,
      totalLayers: 10,
      hasInventory: true,
      refsOnDisk: false,
      estimatedElements: allShown.count
    }),
    false,
    'lightweight 400-shape 10-layer Wasm scene must stay single-pass HD'
  );
  assert.deepEqual(
    planProgressivePasses({
      requestedBitmap: true,
      desktop: false,
      activeLayers: 10,
      totalLayers: 10,
      hasInventory: true,
      refsOnDisk: false,
      estimatedElements: allShown.count
    }),
    [{ step: 1, coarse: false }]
  );

  // Hiding half the layers excludes their runs cleanly.
  const halfShown = estimateScopeElements(scene, [0], null, (li) => li < 5, COARSE_WEB_ELEMENT_THRESHOLD);
  assert.equal(halfShown.count, 200);

  // fitsZoomedVectors uses the same layerRuns priority (400 <= 500 fits; pageCounts 4000 would falsely reject).
  assert.equal(fitsZoomedVectors(scene, [0], [0, 0, 1000, 1000], () => true, 500), true);

  // Virtual-flatten donor carrying layerRuns (no layerElements) also counts accurately instead of pageCounts inflation.
  const vfScene = {
    layers,
    roots: [0],
    structs: [
      { node: 0, name: 'wrapper', ranges: [], physical: new Map(), refs: [], virtualFlattens: [{ donor: 1 }] },
      { ...singlePageMultiLayer, node: 1, name: 'donor' }
    ]
  };
  assert.equal(estimateScopeElements(vfScene, [0], null, () => true, COARSE_WEB_ELEMENT_THRESHOLD).count, 400);

  // Priority check: layerElements overrides layerRuns; missing both falls back to pageCounts.
  const withLayerElements = {
    layers,
    roots: [0],
    structs: [{ ...singlePageMultiLayer, layerElements: new Map([[0, 12]]) }]
  };
  assert.equal(estimateScopeElements(withLayerElements, [0], null, () => true, COARSE_WEB_ELEMENT_THRESHOLD).count, 12);

  const withoutRuns = {
    layers,
    roots: [0],
    structs: [{ ...singlePageMultiLayer, layerRuns: undefined }]
  };
  assert.equal(estimateScopeElements(withoutRuns, [0], null, () => true, COARSE_WEB_ELEMENT_THRESHOLD).count, 4000);
});
