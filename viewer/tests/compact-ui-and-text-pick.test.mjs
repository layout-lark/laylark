import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createMinimal } from '../ui/render/minimal.js';
import { commands } from '../ui/render/commands.js';
import { createDisplayFilterController } from '../ui/render/display-filter.js';
import { createCacheSettingsController } from '../ui/render/cache-settings.js';
import { pickVectorTexts } from '../ui/render/geometry.js';
import { inspector, localVectorTextPick } from '../ui/render/inspector.js';
import { occurrence, bitmapPlacement } from '../ui/render/queries.js';
import { inspectCards } from '../ui/render/panels.js';

function makeDom(t, lang = 'en') {
  const prev = {
    document: globalThis.document,
    MutationObserver: globalThis.MutationObserver,
    CustomEvent: globalThis.CustomEvent
  };
  t.after(() => Object.assign(globalThis, prev));

  const byId = new Map();
  class Node extends EventTarget {
    constructor(tag = 'div') {
      super();
      this.tagName = String(tag).toUpperCase();
      this.children = [];
      this.parentElement = null;
      this.dataset = {};
      this.style = {};
      this.attrs = new Map();
      this.classes = new Set();
      this.hidden = false;
      this.disabled = false;
      this.textContent = '';
      this.value = '';
      this.title = '';
      this._id = '';
      this.classList = {
        add: (...names) => names.forEach((n) => this.classes.add(n)),
        remove: (...names) => names.forEach((n) => this.classes.delete(n)),
        contains: (name) => this.classes.has(name),
        toggle: (name, force) => {
          const on = force === undefined ? !this.classes.has(name) : !!force;
          if (on) this.classes.add(name);
          else this.classes.delete(name);
          return on;
        }
      };
    }
    get id() {
      return this._id;
    }
    set id(v) {
      if (this._id && byId.get(this._id) === this) byId.delete(this._id);
      this._id = v;
      if (v) byId.set(v, this);
    }
    get className() {
      return [...this.classes].join(' ');
    }
    set className(v) {
      this.classes = new Set(String(v || '').split(/\s+/).filter(Boolean));
    }
    append(...items) {
      for (const item of items) {
        if (typeof item === 'string') {
          this.textContent += item;
          continue;
        }
        if (item.parentElement && item.parentElement !== this) {
          const i = item.parentElement.children.indexOf(item);
          if (i >= 0) item.parentElement.children.splice(i, 1);
        }
        item.parentElement = this;
        this.children.push(item);
      }
    }
    after(...items) {
      if (!this.parentElement) return;
      const idx = this.parentElement.children.indexOf(this);
      let pos = idx < 0 ? this.parentElement.children.length : idx + 1;
      for (const item of items) {
        item.parentElement = this.parentElement;
        this.parentElement.children.splice(pos++, 0, item);
      }
    }
    replaceChildren(...items) {
      for (const c of this.children) c.parentElement = null;
      this.children = [];
      this.textContent = '';
      this.append(...items);
    }
    setAttribute(k, v) {
      this.attrs.set(k, String(v));
    }
    getAttribute(k) {
      return this.attrs.has(k) ? this.attrs.get(k) : null;
    }
    removeAttribute(k) {
      this.attrs.delete(k);
    }
    contains(target) {
      if (target === this) return true;
      return this.children.some((c) => c.contains?.(target));
    }
    querySelectorAll(sel) {
      const out = [];
      const visit = (n) => {
        for (const c of n.children || []) {
          if (matches(c, sel)) out.push(c);
          visit(c);
        }
      };
      visit(this);
      return out;
    }
    querySelector(sel) {
      return this.querySelectorAll(sel)[0] ?? null;
    }
    closest() {
      return null;
    }
    getClientRects() {
      return this.hidden ? [] : [{ width: 29, height: 29 }];
    }
    focus() {
      globalThis.document.activeElement = this;
    }
    select() {}
    click() {
      if (!this.disabled) this.onclick?.();
    }
    getContext() {
      return {};
    }
  }
  function matches(node, sel) {
    if (sel.startsWith('#')) return node.id === sel.slice(1);
    if (sel.startsWith('.')) return node.classes.has(sel.slice(1));
    if (sel.startsWith('[')) {
      const m = /^\[([^=\]]+)(?:="([^"]*)")?\]$/.exec(sel);
      if (!m) return false;
      const v = node.getAttribute(m[1]);
      return m[2] === undefined ? v != null : v === m[2];
    }
    return node.tagName.toLowerCase() === sel.toLowerCase();
  }
  const el = (id, tag = 'div') => {
    if (!byId.has(id)) {
      const n = new Node(tag);
      n.id = id;
    }
    return byId.get(id);
  };
  const doc = Object.assign(new EventTarget(), {
    body: el('body', 'body'),
    documentElement: { lang },
    getElementById: (id) => el(id),
    querySelector: (sel) => doc.body.querySelector(sel),
    querySelectorAll: (sel) => doc.body.querySelectorAll(sel),
    createElement: (tag) => new Node(tag),
    createElementNS: (_ns, tag) => new Node(tag),
    activeElement: null
  });
  globalThis.document = doc;
  globalThis.MutationObserver = class {
    observe() {}
  };
  if (typeof globalThis.CustomEvent !== 'function') {
    globalThis.CustomEvent = class CustomEvent extends Event {
      constructor(type, init = {}) {
        super(type);
        this.detail = init.detail;
      }
    };
  }
  return { doc, el, Node };
}

test('Req A & D contracts: unified #tools markup/CSS without #minimal-toolbar, always-visible compact #tools, and 29px English #precisionToggle', () => {
  const html = readFileSync('viewer/ui/index.html', 'utf8');
  const css = readFileSync('viewer/ui/workbench.css', 'utf8');

  assert.doesNotMatch(html, /minimal-toolbar/);
  assert.doesNotMatch(css, /minimal-toolbar/);
  assert.doesNotMatch(html, /id="depthSelect"/);
  assert.doesNotMatch(html, /class="depth-ctl"/);
  assert.doesNotMatch(css, /\.depth-ctl\b/);
  assert.match(html, /id="tools"[^>]*role="toolbar"/);
  const idxRuler = html.indexOf('id="rulerToggle"');
  const idxDepth = html.indexOf('id="depthRail"');
  const idxLayerPick = html.indexOf('id="layerPickToggle"');
  const idxMinimalLayers = html.indexOf('id="minimal-layers"');
  const idxMarks = html.indexOf('id="marks"');
  const idxMinimalFull = html.indexOf('id="minimal-full"');
  assert.ok(idxRuler > 0 && idxDepth > idxRuler && idxLayerPick > idxDepth, '#depthRail sits between #rulerToggle and #layerPickToggle/#minimal-layers');
  assert.ok(idxMinimalLayers > idxLayerPick, '#minimal-layers follows #layerPickToggle in #tools');
  assert.ok(idxMarks > idxMinimalLayers && idxMinimalFull > idxMarks, '#minimal-full follows #marks in #tools');

  // Compact tools must always be visible (no hover-only opacity: 0 on .embed #tools),
  // and compact modes must hide both #marks and #p6 without floating #stage > #p6 chrome.
  assert.doesNotMatch(css, /\.embed\s+#tools\s*\{[^}]*opacity:\s*0/);
  assert.match(css, /:is\(\.viewer-minimal,\s*\.embed\)\s+#tools\s*\{[^}]*opacity:\s*1/);
  assert.match(css, /:is\(\.viewer-minimal,\s*\.embed\)\s+:is\([^)]*#layerPickToggle[^)]*#marks[^)]*#p6[^)]*\)/);
  assert.doesNotMatch(css, /:is\(\.viewer-minimal,\s*\.embed\)\s+#stage\s*>\s*#p6\s*\{/);
  assert.doesNotMatch(html, /id="checksHead"|id="closeChecks"/);
  assert.doesNotMatch(css, /#checksHead\b/);
  assert.match(css, /\.render-options\[data-cols='3'\]\s*\{[^}]*repeat\(3,\s*minmax\(56px,\s*1fr\)\)/);

  // Req D & VIEW-R9: English #precisionToggle stays 29px (no width override) with crisp 9px font and bordered #precisionMenu.
  const enPrec = css.match(/:lang\(en\)\s+#tools\s+#precisionToggle\s*\{[^}]*\}/);
  assert.ok(enPrec, 'English #precisionToggle typography rule exists');
  assert.doesNotMatch(enPrec[0], /width\s*:/);
  assert.match(enPrec[0], /font-size:\s*9px/);
  assert.doesNotMatch(css, /:lang\(en\)\s+#tools\s+#precisionToggle\[data-long='1'\]/);
  assert.match(css, /#precisionMenu:not\(\[hidden\]\)\s*\{[^}]*border:\s*1px\s+solid\s+var\(--line\)/);

  // VIEW-R4: 12-button short-height breakpoints (430px gap tighten, 400px 2-col wrap + 78px popover clearance).
  assert.match(css, /@media\s*\(max-height:\s*430px\)/);
  assert.match(css, /@media\s*\(max-height:\s*400px\)[\s\S]*right:\s*78px/);

  // Req C: text value wrapping class exists.
  assert.match(css, /\.pair\s+code\.pair-text\s*\{[^}]*white-space:\s*pre-wrap/);
});

test('Req A runtime: unified compact toolbar hides #marks/#p6, 3-option non-RGBA vs 4-option RGBA render menu, popover mutex, and full-mode restore', async (t) => {
  const { doc, el } = makeDom(t, 'en');
  const stage = el('stage', 'div');
  const tools = el('tools', 'div');
  const rightDock = el('right', 'aside');
  const p6 = el('p6', 'section');
  el('menu', 'div').hidden = true;
  rightDock.append(p6);
  stage.append(tools);
  doc.body.append(stage, rightDock);

  const depthRail = el('depthRail', 'div');
  const depthToggle = el('depthToggle', 'button');
  const depthMenu = el('depthMenu', 'div');
  depthMenu.hidden = true;
  depthRail.append(depthToggle, depthMenu);
  const layerPickToggle = el('layerPickToggle', 'button');
  const minimalLayers = el('minimal-layers', 'button');
  const precisionRail = el('precisionRail', 'div');
  const precisionToggle = el('precisionToggle', 'button');
  const precisionMenu = el('precisionMenu', 'div');
  precisionMenu.hidden = true;
  precisionRail.append(precisionToggle, precisionMenu);
  const marks = el('marks', 'button');
  const minimalFull = el('minimal-full', 'button');
  const rulerToggle = el('rulerToggle', 'button');
  const depthModal = el('depthModal', 'dialog');
  depthModal.open = false;
  depthModal.showModal = () => { depthModal.open = true; };
  depthModal.close = () => { depthModal.open = false; };
  depthModal.select = () => {};
  tools.append(rulerToggle, depthRail, layerPickToggle, minimalLayers, precisionRail, marks, minimalFull);
  doc.body.append(depthModal);

  let rulerActive = false;
  const setRuler = (v) => {
    const next = !!v;
    const entering = next && !rulerActive;
    rulerActive = next;
    if (entering) doc.dispatchEvent(new CustomEvent('panel-popover-open', { detail: { source: rulerToggle } }));
  };
  const ruler = {
    get active() { return rulerActive; },
    toggle() { setRuler(!rulerActive); },
    setActive(v) { setRuler(v); },
    handleEscape() { return false; }
  };
  let dockLayouts = 0;
  const docks = {
    toggle() {},
    activate() {},
    cancelDrag() {},
    layout() {
      dockLayouts++;
      rightDock.append(p6);
    }
  };
  const renderer = {
    scene: { readonlyGds: false },
    maxDepth: null,
    hideFindings: false,
    reconcile() {},
    frame() {},
    drawOverlayOnly() {}
  };
  const ui = { menu: { setBar() {}, close() {} }, canvasTheme: () => 'light', onCanvasTheme() {} };

  let minimal;
  let cmd;
  const displayFilter = createDisplayFilterController({
    container: null,
    renderer,
    ruler,
    getMarksButton: () => marks,
    embedded: false,
    isCompact: () => !!minimal?.active?.()
  });
  const cacheSettings = createCacheSettingsController({
    session: {
      desktop: true,
      supportsRgbaStream: true,
      savePerformanceSettings: async (next) => next
    },
    desktop: true,
    embedded: false,
    precisionAvailable: true
  });
  minimal = createMinimal({
    layers: { subscribe() {}, snapshot: () => ({ entries: [], visibleCount: 0, totalCount: 0 }), sample: () => doc.createElement('canvas') },
    listStyles: () => [],
    setStyle() {},
    ascend() {},
    ruler,
    embedded: false,
    onChange() {
      if (!minimal.active()) docks.layout();
      cmd?.syncCompactAssertions?.();
      if (!minimal.active()) displayFilter.syncMarksButton();
    }
  });
  cmd = commands({
    ui,
    minimal,
    docks,
    editor: {},
    grid: { shown: true },
    ruler,
    displayFilter,
    renderer,
    session: {}
  });

  // Full mode: #marks toggles assertions overlay via aria-pressed.
  assert.equal(marks.getAttribute('aria-pressed'), 'true');
  assert.equal(marks.getAttribute('aria-expanded'), null);
  assert.equal(p6.parentElement, rightDock);

  // Enter minimal mode: #p6 stays in rightDock (hidden), focus inside #p6 moves safely to #overlay,
  // and clicking #marks in compact mode never opens floating #p6.
  const overlay = el('overlay', 'canvas');
  const insideP6 = el('tops', 'select');
  p6.append(insideP6);
  insideP6.focus();
  p6.hidden = false;
  minimal.toggle();
  assert.equal(minimal.active(), true);
  assert.equal(p6.parentElement, rightDock);
  assert.equal(p6.hidden, true);
  assert.equal(doc.activeElement, overlay, 'entering compact mode moves focus safely out of #p6');
  assert.equal(marks.getAttribute('aria-controls'), null);
  assert.equal(marks.getAttribute('aria-expanded'), null);
  marks.click();
  assert.equal(p6.hidden, true, 'compact mode never opens #p6 via #marks');

  // Full mode: #depthToggle shows depth icon (All) and opens #depthMenu with All/0/1/2/3/Custom...
  assert.equal(depthToggle.dataset.depth, 'all');
  assert.equal(depthToggle.classList.contains('on'), false);
  assert.equal(depthToggle.children[0]?.tagName, 'SVG');
  assert.equal(depthToggle.title, 'Display depth: All');
  depthToggle.click();
  assert.equal(depthMenu.hidden, false);
  assert.equal(depthToggle.getAttribute('aria-expanded'), 'true');
  const depthOpt = (k) => depthMenu.querySelectorAll('button').find((b) => b.dataset.depth === k);
  assert.deepEqual(
    depthMenu.querySelectorAll('button').map((b) => [b.dataset.depth, b.textContent]),
    [['all', 'All'], ['0', '0'], ['1', '1'], ['2', '2'], ['3', '3'], ['custom', 'Custom…']]
  );
  depthOpt('1').click();
  assert.equal(depthMenu.hidden, true);
  assert.equal(doc.activeElement, depthToggle, 'VIEW-R9: selecting preset restores focus to #depthToggle');
  assert.equal(renderer.maxDepth, 1);
  assert.equal(depthToggle.classList.contains('on'), true);
  assert.equal(depthToggle.textContent, 'L1');
  assert.equal(depthToggle.title, 'Display depth: 1');
  // Custom depth modal via #depthMenu
  depthToggle.click();
  depthOpt('custom').click();
  assert.equal(depthMenu.hidden, true);
  assert.equal(depthModal.open, true);
  const customInput = el('depthCustomInput');
  customInput.value = '12';
  el('depthApply').click();
  assert.equal(depthModal.open, false);
  assert.equal(doc.activeElement, depthToggle, 'VIEW-R9: closing #depthModal restores focus to #depthToggle');
  assert.equal(renderer.maxDepth, 12);
  assert.equal(depthToggle.textContent, 'L12');
  assert.equal(depthToggle.dataset.long, '1');
  assert.equal(depthOpt('custom').textContent, 'Custom (12)…');
  assert.equal(depthOpt('custom').getAttribute('aria-pressed'), 'true');
  // Reset back to All
  depthToggle.click();
  depthOpt('all').click();
  assert.equal(renderer.maxDepth, null);
  assert.equal(depthToggle.classList.contains('on'), false);
  assert.equal(depthToggle.children[0]?.tagName, 'SVG');

  // Mutual exclusion: Quick Layers <-> Depth Menu <-> Precision Menu <-> Panel Sync <-> Ruler.
  const quickLayers = el('quick-layers');
  minimalLayers.click();
  assert.equal(quickLayers.hidden, false);
  assert.equal(p6.hidden, true);

  depthToggle.click();
  assert.equal(depthMenu.hidden, false);
  assert.equal(quickLayers.hidden, true);

  precisionToggle.click();
  assert.equal(precisionMenu.hidden, false);
  assert.equal(depthMenu.hidden, true);

  depthToggle.click();
  assert.equal(depthMenu.hidden, false);
  assert.equal(precisionMenu.hidden, true);
  doc.onkeydown({ key: 'Escape', preventDefault() {} });
  assert.equal(depthMenu.hidden, true);
  assert.equal(doc.activeElement, depthToggle);

  precisionToggle.click();
  assert.equal(precisionMenu.hidden, false);
  rulerToggle.click();
  assert.equal(rulerActive, true);
  assert.equal(precisionMenu.hidden, true);

  // Opening Quick Layers does not destructively cancel an active ruler (HUD stays bottom-docked).
  minimalLayers.click();
  assert.equal(quickLayers.hidden, false);
  assert.equal(rulerActive, true);
  rulerToggle.click();
  assert.equal(rulerActive, false);

  // Panel controls mount cleanly at the bottom of #tools and participate in mutual exclusion.
  const panelBtn = doc.createElement('button');
  panelBtn.id = 'panel-sync';
  const panelStatus = doc.createElement('section');
  panelStatus.id = 'panel-status';
  minimal.mountPanelControls((tb) => {
    tb.append(panelBtn);
    tb.after(panelStatus);
  });
  assert.equal(tools.children.at(-1), panelBtn);
  assert.equal(panelStatus.parentElement, stage);
  doc.dispatchEvent(new CustomEvent('panel-popover-open', { detail: { source: panelBtn } }));
  assert.equal(quickLayers.hidden, true);

  // Standalone GDS disables #marks and keeps #p6 hidden.
  renderer.scene = { readonlyGds: true };
  displayFilter.syncUi();
  cmd.syncCompactAssertions();
  assert.equal(marks.disabled, true);
  assert.equal(p6.hidden, true);
  renderer.scene = { readonlyGds: false };
  displayFilter.syncUi();
  cmd.syncCompactAssertions();
  assert.equal(marks.disabled, false);

  // Leave minimal mode: #p6 returns to dock and #marks restores aria-pressed state and full toggle behavior.
  minimal.toggle();
  assert.equal(minimal.active(), false);
  assert.ok(dockLayouts >= 1);
  assert.equal(p6.parentElement, rightDock);
  assert.equal(marks.getAttribute('aria-expanded'), null);
  assert.equal(marks.getAttribute('aria-pressed'), 'true');
  marks.click();
  assert.equal(marks.getAttribute('aria-pressed'), 'false');
  marks.click();
  assert.equal(marks.getAttribute('aria-pressed'), 'true');

  // Embedded mode locks minimal and hides #minimal-full.
  doc.body.classList.add('embed');
  const embeddedMinimal = createMinimal({
    layers: { subscribe() {}, snapshot: () => ({ entries: [], visibleCount: 0, totalCount: 0 }) },
    listStyles: () => [],
    setStyle() {},
    ascend() {},
    ruler,
    embedded: true,
    onChange() {}
  });
  assert.equal(embeddedMinimal.active(), true);
  assert.equal(embeddedMinimal.locked, true);
  assert.equal(minimalFull.hidden, true);

  // Desktop RGBA (rgba=true): row 1 keeps all 4 engine options with data-cols="4".
  const rgbaRows = precisionMenu.querySelectorAll('.render-options');
  assert.equal(rgbaRows[0].dataset.cols, '4');
  assert.deepEqual(
    rgbaRows[0].querySelectorAll('button').map((b) => [b.dataset.engine, b.textContent, b.disabled]),
    [
      ['auto', 'Auto', false],
      ['vectors', 'Vector', false],
      ['direct', 'Layer bitmap', false],
      ['cached', 'Object bitmap', false]
    ]
  );
  // Req D & VIEW-R9: verify crisp English short labels (Min / Vec / Bmp) while preserving full menu labels & titles.
  const clickOption = async (attr, val) => {
    const btn = precisionMenu.querySelectorAll('button').find((b) => b.dataset[attr] === String(val));
    assert.ok(btn, `expected option ${attr}=${val}`);
    await btn.onclick();
    return precisionToggle.textContent;
  };
  assert.equal(precisionToggle.textContent, 'HD');
  assert.equal(await clickOption('precision', 1), 'Fine');
  assert.equal(await clickOption('precision', 16), 'Light');
  assert.equal(await clickOption('precision', 64), 'Min');
  assert.match(precisionToggle.title, /64px/);
  assert.equal(await clickOption('engine', 'vectors'), 'Vec');
  assert.match(precisionToggle.title, /Vector/);
  assert.equal(await clickOption('engine', 'auto'), 'Min');
  assert.equal(await clickOption('precision', 254), 'HD');
  // Non-RGBA Web/Wasm (!rgba): row 1 has ONLY 3 active options (Auto / Vector / Bitmap) with data-cols="3",
  // no disabled Object bitmap button, and 'cached' normalizes smoothly to 'direct' (Bitmap).
  const fixedCtrl = createCacheSettingsController({
    session: {},
    desktop: false,
    embedded: false,
    precisionAvailable: false
  });
  const webRows = precisionMenu.querySelectorAll('.render-options');
  assert.equal(webRows[0].dataset.cols, '3');
  assert.deepEqual(
    webRows[0].querySelectorAll('button').map((b) => [b.dataset.engine, b.textContent, b.disabled]),
    [
      ['auto', 'Auto', false],
      ['vectors', 'Vector', false],
      ['direct', 'Bitmap', false]
    ]
  );
  assert.equal(precisionToggle.textContent, 'Auto');
  fixedCtrl.syncMode('direct');
  assert.equal(precisionToggle.textContent, 'Bmp');
  assert.match(precisionToggle.title, /^Bitmap ·/);
  assert.doesNotMatch(precisionToggle.title, /Layer bitmap/);
  assert.equal(precisionToggle.getAttribute('aria-label'), precisionToggle.title);
  fixedCtrl.syncMode('cached');
  assert.equal(fixedCtrl.current().engineMode, 'direct');
  assert.equal(precisionToggle.textContent, 'Bmp');
  assert.equal(precisionToggle.dataset.mode, 'direct');
  assert.equal(
    precisionMenu.querySelectorAll('button').find((b) => b.dataset.engine === 'direct').getAttribute('aria-pressed'),
    'true'
  );
  // Chinese labels on non-RGBA Web/Wasm: 自动 / 矢量 / 位图 (never 层位图 or 对象位图).
  doc.documentElement.lang = 'zh';
  fixedCtrl.syncDialog();
  assert.deepEqual(
    precisionMenu.querySelectorAll('.render-options')[0].querySelectorAll('button').map((b) => [b.dataset.engine, b.textContent]),
    [['auto', '自动'], ['vectors', '矢量'], ['direct', '位图']]
  );
  assert.match(precisionToggle.title, /^位图 ·/);
  assert.doesNotMatch(precisionToggle.title, /层位图/);
  doc.documentElement.lang = 'en';
  fixedCtrl.syncMode('vectors');
  assert.equal(precisionToggle.textContent, 'Vec');

  // Desktop without supportsRgbaStream (undefined): must coerce rgba to false and render 3 options (not default 4).
  createCacheSettingsController({
    session: { desktop: true },
    desktop: true,
    embedded: false,
    precisionAvailable: true
  });
  assert.equal(precisionMenu.querySelectorAll('.render-options')[0].dataset.cols, '3');
  assert.deepEqual(
    precisionMenu.querySelectorAll('.render-options')[0].querySelectorAll('button').map((b) => b.dataset.engine),
    ['auto', 'vectors', 'direct']
  );

  // VIEW-R1: panel mode blocks bare 1-6 shortcuts on canvas, but allows typing 1-6 inside dialog[open] or inputs.
  commands({
    panel: true,
    ui,
    minimal,
    docks,
    editor: {},
    grid: { shown: true },
    ruler,
    displayFilter,
    renderer,
    session: {}
  });
  const sendKey = (key, target = el('overlay')) => {
    let prevented = false;
    doc.onkeydown({ key, target, preventDefault() { prevented = true; } });
    return prevented;
  };
  assert.equal(sendKey('3', el('overlay')), true, 'panel mode blocks bare 1-6 on canvas');
  const inpTarget = { closest: (sel) => (sel.includes('input') ? {} : null), isContentEditable: false };
  assert.equal(sendKey('3', inpTarget), false, 'VIEW-R1: allows 1-6 inside input/textarea/select');
  assert.equal(sendKey('4', { closest: () => null, isContentEditable: true }), false, 'VIEW-R1: allows 1-6 in contenteditable');
  depthModal.setAttribute('open', '');
  const origQs = doc.querySelector;
  doc.querySelector = (sel) => (sel === 'dialog[open]' ? depthModal : origQs(sel));
  assert.equal(sendKey('5', el('overlay')), false, 'VIEW-R1: allows 1-6 while dialog[open] is active');
  doc.querySelector = origQs;
});

test('Req B: pickVectorTexts, localVectorTextPick, inspector.pick on !vectorScopeComplete, and occurrence text point bbox', async (t) => {
  const { el } = makeDom(t, 'en');
  el('mode', 'select').value = 'through';
  el('hits', 'div');
  el('actions', 'div');
  el('summary', 'div');
  el('incomplete', 'p');
  el('queryStatus', 'div');
  el('inspectorStatus', 'div');
  el('overlay', 'canvas');

  // Struct 0 (top) places a rectangle (0..4000, 0..2000), a top text at (200, 1000) "TOP_SIG",
  // and an SREF to struct 1 (child) at (1000, 0) containing text at (100, 500) "CHILD_SIG".
  const structs = [
    {
      node: 0,
      name: 'top',
      bbox: [0, 0, 4000, 2000],
      layers: [],
      texts: [[0, 200, 1000, 'TOP_SIG', '10', null]],
      refs: [{ s: 1, ordinal: '11', m: [1, 0, 0, 1, 1000, 0] }],
      elements: {}
    },
    {
      node: 1,
      name: 'child',
      bbox: [0, 0, 1000, 1000],
      layers: [],
      texts: [[0, 100, 500, 'CHILD_SIG', '20', null]],
      refs: [],
      elements: {}
    }
  ];
  const scene = {
    structs,
    roots: [0],
    ids: ['root:0'],
    layers: [{ ld: [1, 0] }],
    dbuUm: 0.001,
    rgbaMode: false,
    vectorScopeComplete: false,
    readonlyGds: false
  };

  // Simulated glyph OBB: text starts at (lx, ly) and spans +800 dbu right, +120 dbu up in local coords.
  const hitTestVectorText = (_st, txt, m, wx, wy, _scale, _tolPx, lx, ly) => {
    const ox = m[0] * lx + m[2] * ly + m[4];
    const oy = m[1] * lx + m[3] * ly + m[5];
    return wx >= ox && wx <= ox + 800 && wy >= oy && wy <= oy + 120;
  };

  // Click far right of origin (at x=700, y=1050; origin is x=200, y=1000).
  const deepHits = pickVectorTexts(structs, 0, 0.2, [true], 700, 1050, 4, [1, 0, 0, 1, 0, 0], 'through', {
    noLod: true,
    textVis: [true],
    textHitTest: hitTestVectorText
  });
  assert.equal(deepHits.length, 1);
  assert.equal(deepHits[0].text, 'TOP_SIG');
  assert.equal(deepHits[0].el, '10');

  // Child text hit in 'through' mode at world (1600, 550) (origin in world is 1100, 500).
  const childHits = pickVectorTexts(structs, 0, 0.2, [true], 1600, 550, 4, [1, 0, 0, 1, 0, 0], 'through', {
    noLod: true,
    textVis: [true],
    textHitTest: hitTestVectorText
  });
  assert.equal(childHits.length, 1);
  assert.equal(childHits[0].si, 1);
  assert.equal(childHits[0].text, 'CHILD_SIG');

  // 'level' mode excludes child cell texts, and maxDepth=0 returns none.
  assert.equal(
    pickVectorTexts(structs, 0, 0.2, [true], 1600, 550, 4, [1, 0, 0, 1, 0, 0], 'level', {
      noLod: true,
      textVis: [true],
      textHitTest: hitTestVectorText
    }).length,
    0
  );
  assert.equal(
    pickVectorTexts(structs, 0, 0.2, [true], 700, 1050, 4, [1, 0, 0, 1, 0, 0], 'through', {
      noLod: true,
      maxDepth: 0,
      textVis: [true],
      textHitTest: hitTestVectorText
    }).length,
    0
  );

  // Full Web Wasm-style inspector.pick(): backend pick returns only an underlying shape
  // because click box (690..710, 1040..1060) misses the 0x0 text origin (200, 1000).
  const renderer = {
    scene,
    root: null,
    submission: null,
    context: null,
    maxDepth: null,
    objectFilter: { shapes: true, text: true, pins: true, cells: 'full', externalGds: 'full', rulers: true, assertions: true },
    vis: [true],
    textPickVis: [true],
    view: { cx: 2000, cy: 1000, s: 0.2 },
    cv: { clientWidth: 1000, clientHeight: 600 },
    sel: null,
    viewArea: () => [0, 0, 4000, 2000],
    hitTestVectorText,
    visibleHit: () => true,
    setFocus({ sel }) {
      this.sel = sel;
    }
  };

  // Respects objectFilter.text === false.
  renderer.objectFilter.text = false;
  assert.deepEqual(localVectorTextPick(renderer, 0, [690, 1040, 710, 1060], 'through'), []);
  renderer.objectFilter.text = true;

  const queries = [];
  const session = {
    async query(kind, args) {
      queries.push([kind, args]);
      if (kind === 'pick') {
        return {
          stage: 'exact',
          hits: [{ node: 0, path: [], ordinal: '1', kind: 'el', layers: [[1, 0]] }]
        };
      }
      if (kind === 'exact') {
        assert.equal(typeof args.ordinal, 'string');
        return {
          status: 'ok',
          element: {
            kind: 'text',
            points: [['200', '1000']],
            text: { utf8: 'TOP_SIG' },
            dimensions: null,
            area: null
          }
        };
      }
      if (kind === 'source') return { status: 'ok', owner: 'top:text' };
      return null;
    }
  };
  const insp = inspector({
    ui: { menu: { generation: 0, open() {} } },
    docks: { activate() {} },
    editor: { setFindStatus() {}, clearHighlight() {}, jump() {} },
    renderer,
    overlay: el('overlay'),
    channel: null,
    session,
    scheduler: { step: (_p, fn) => fn() },
    capture: () => () => true,
    action: (fn) => () => fn(() => true),
    schedule() {},
    valid: () => true,
    path: () => [],
    onError: (e) => {
      throw e;
    }
  });

  // Interactive click (direct = false): supplements host pick with frontend text OBB hit.
  const sel = await insp.pick([690, 1040, 710, 1060], () => true, null, false);
  assert.ok(sel);
  assert.equal(sel.kind, 'text');
  assert.equal(sel.el, '10');
  assert.equal(sel.text, 'TOP_SIG');
  assert.deepEqual([sel.x, sel.y], [200, 1000]);
  // Point bbox (200, 1000, 200, 1000), NOT parent cell bbox (0, 0, 4000, 2000)!
  assert.deepEqual(sel.wb, [200, 1000, 200, 1000]);
  assert.ok(queries.some(([k, a]) => k === 'exact' && a.node === 0 && a.ordinal === '10'));
  assert.equal(el('summary').querySelector('.pair-text')?.textContent, 'TOP_SIG');

  // VIEW-R2: explicit exact DBU box queries (direct / exactBox / agent) must NOT pull in outside texts via screen-px OBB.
  const exactOnlySession = {
    async query(kind, args) {
      if (kind === 'pick') return { stage: 'exact', hits: [] };
      return session.query(kind, args);
    }
  };
  const inspExact = inspector({
    ui: { menu: { generation: 0, open() {} } },
    docks: { activate() {} },
    editor: { setFindStatus() {}, clearHighlight() {}, jump() {} },
    renderer,
    overlay: el('overlay'),
    channel: null,
    session: exactOnlySession,
    scheduler: { step: (_p, fn) => fn() },
    capture: () => () => true,
    action: (fn) => () => fn(() => true),
    schedule() {},
    valid: () => true,
    path: () => [],
    onError: (e) => { throw e; }
  });
  assert.equal(await inspExact.pick([690, 1040, 710, 1060], () => true, null, true), null, 'VIEW-R2: direct embed select skips OBB text');
  assert.equal(await inspExact.pick([690, 1040, 710, 1060], () => true, null, false, { exactBox: true }), null, 'VIEW-R2: exactBox skips OBB text');
  assert.equal(await inspExact.pick([690, 1040, 710, 1060], () => true, null, false, { agent: true }), null, 'VIEW-R2: agent pick skips OBB text');

  // VIEW-R3: localVectorTextPick obeys LOD when !vectorScopeComplete (collapsed tiny subcell yields 0 ghost text hits).
  const tinyChildRenderer = {
    ...renderer,
    view: { cx: 2000, cy: 1000, s: 0.001 }, // child bbox 1000 * 0.001 = 1px < lodPx(child) (3px) -> collapsed to LOD box!
    scene: { ...scene, vectorScopeComplete: false }
  };
  assert.deepEqual(
    localVectorTextPick(tinyChildRenderer, 0, [1590, 540, 1610, 560], 'through'),
    [],
    'VIEW-R3: LOD-collapsed subcell text must not be picked when !vectorScopeComplete'
  );
  // Same subcell when zoomed in (1000 * 0.2 = 200px >= lodPx) IS picked.
  assert.equal(
    localVectorTextPick(renderer, 0, [1590, 540, 1610, 560], 'through').length,
    1,
    'VIEW-R3: expanded subcell text is picked normally'
  );

  // Deduplication: when backend ALSO hits the same text at its origin, it must not duplicate.
  const dupSession = {
    async query(kind, args) {
      if (kind === 'pick') {
        return {
          stage: 'exact',
          hits: [{ node: 0, path: [], ordinal: '10', kind: 'text', layers: [[1, 0]] }]
        };
      }
      return session.query(kind, args);
    }
  };
  const inspDup = inspector({
    ui: { menu: { generation: 0, open() {} } },
    docks: { activate() {} },
    editor: { setFindStatus() {}, clearHighlight() {}, jump() {} },
    renderer,
    overlay: el('overlay'),
    channel: null,
    session: dupSession,
    scheduler: { step: (_p, fn) => fn() },
    capture: () => () => true,
    action: (fn) => () => fn(() => true),
    schedule() {},
    valid: () => true,
    path: () => [],
    onError: (e) => {
      throw e;
    }
  });
  await inspDup.pick([200, 1000, 210, 1010], () => true, null, false);
  assert.equal(el('hits').querySelectorAll('button').length, 1);

  // VIEW-R8: multi-root cross-root text priority (root:0 has el, root:1 has text -> text wins for both pick & probe)
  // AND multi-batch pick does not prematurely truncate before rankMultiBatchHits().
  const multiScene = {
    structs: [
      { node: 0, name: 'r0', bbox: [0, 0, 4000, 2000], layers: [], texts: [], refs: [], elements: { 1: { kind: 'rectangle', bbox: [0, 0, 4000, 2000] } } },
      { node: 1, name: 'r1', bbox: [0, 0, 4000, 2000], layers: [], texts: [[0, 200, 1000, 'ROOT1_TXT', '77', null]], refs: [], elements: {} }
    ],
    roots: [0, 1],
    ids: ['root:0', 'root:1'],
    layers: [{ ld: [1, 0] }],
    dbuUm: 0.001,
    rgbaMode: false,
    vectorScopeComplete: false,
    readonlyGds: false
  };
  const multiRenderer = { ...renderer, scene: multiScene, vis: [true], textPickVis: [true] };
  const multiSession = {
    async query(kind, args) {
      if (kind === 'pick') {
        if (args.root === 0) return { stage: 'exact', hits: [{ node: 0, path: [], ordinal: '1', kind: 'el', layers: [[1, 0]] }] };
        return { stage: 'exact', hits: [] };
      }
      if (kind === 'exact') {
        if (args.node === 1) return { status: 'ok', element: { kind: 'text', points: [['200', '1000']], text: { utf8: 'ROOT1_TXT' }, dimensions: null } };
        return { status: 'ok', element: { kind: 'rectangle', dimensions: { min: ['0', '0'], max: ['4000', '2000'], width: '4000', height: '2000' } } };
      }
      return { status: 'ok' };
    }
  };
  const inspMulti = inspector({
    ui: { menu: { generation: 0, open() {} } },
    docks: { activate() {} },
    editor: { setFindStatus() {}, clearHighlight() {}, jump() {} },
    renderer: multiRenderer,
    overlay: el('overlay'),
    channel: null,
    session: multiSession,
    scheduler: { step: (_p, fn) => fn() },
    capture: () => () => true,
    action: (fn) => () => fn(() => true),
    schedule() {},
    valid: () => true,
    path: () => [],
    onError: (e) => { throw e; }
  });
  const multiSel = await inspMulti.pick([690, 1040, 710, 1060], () => true, null, false);
  assert.equal(multiSel?.kind, 'text', 'VIEW-R8: cross-root text from root:1 wins over shape from root:0');
  assert.equal(multiSel?.text, 'ROOT1_TXT');
  const multiProbe = await inspMulti.pick([690, 1040, 710, 1060], () => true, null, false, { select: false });
  assert.equal(multiProbe?.kind, 'text', 'VIEW-R8: cross-root text wins in probe mode too');
  assert.equal(multiProbe?.text, 'ROOT1_TXT');

  // occurrence() & bitmapPlacement() compute exact transformed point bbox for raw & compact text with null dimensions.
  const rawOcc = occurrence(
    scene,
    { root: 0, node: 1, ordinal: '20', kind: 'text', layers: [[1, 0]], path: [{ owner: 0, element: '11', child: 1 }] },
    0,
    { kind: 'raw', rawKind: 'text', points: [['100', '500']], text: { utf8: 'CHILD_SIG' }, dimensions: null }
  );
  assert.equal(rawOcc.kind, 'text');
  assert.deepEqual([rawOcc.x, rawOcc.y], [100, 500]);
  assert.deepEqual(rawOcc.wb, [1100, 500, 1100, 500]);

  const diskOcc = { si: 1, kind: 'text', x: 100, y: 500, wb: null, m: null };
  await bitmapPlacement(
    scene,
    { path: [{ owner: 0, element: '11', child: 1, col: 0, row: 0 }] },
    diskOcc,
    { kind: 'text', dimensions: null },
    async () => ({ refs: [], srefs: [[1, 0, 1000, 0, 0, 0, '11']] })
  );
  assert.deepEqual(diskOcc.wb, [1100, 500, 1100, 500]);
});

test('Req C: inspectCards displays exact text content across compact, raw bytes_hex, local, empty string, long string, and omits for shapes', (t) => {
  const { el } = makeDom(t, 'en');
  const summary = el('summary', 'div');
  const scene = {
    structs: [{ name: 'top', texts: [[0, 10, 20, 'FALLBACK_LABEL', '9']] }],
    ids: ['root:0'],
    dbuUm: 0.001
  };
  const readGeomPairs = () => {
    const cards = summary.querySelectorAll('.card');
    const geom = cards[1];
    return geom.querySelectorAll('.pair').map((p) => ({
      label: p.children[0].textContent,
      value: p.children[1].textContent,
      cls: p.children[1].className
    }));
  };

  // 1. Compact backend exact UTF-8 text.
  inspectCards(
    scene,
    { node: 0, root: 0, kind: 'text', ordinal: '1', layers: [[1, 0]] },
    { kind: 'text', wb: [100, 200, 100, 200] },
    { element: { kind: 'text', text: { utf8: 'VDD_CORE' }, dimensions: null } }
  );
  assert.deepEqual(readGeomPairs()[0], { label: 'Text', value: 'VDD_CORE', cls: 'pair-text' });

  // 2. Raw GDS text with valid UTF-8 bytes_hex, invalid UTF-8 bytes_hex, and NUL/control bytes (VIEW-R9).
  inspectCards(
    scene,
    { node: 0, root: 0, kind: 'text', ordinal: '2', layers: [[1, 0]] },
    { kind: 'text', wb: [100, 200, 100, 200] },
    { element: { kind: 'raw', rawKind: 'text', text: { bytes_hex: '474e44' }, dimensions: null } }
  );
  assert.deepEqual(readGeomPairs()[0], { label: 'Text', value: 'GND', cls: 'pair-text' });

  for (const hexBad of ['ff80', '00', '410042']) {
    inspectCards(
      scene,
      { node: 0, root: 0, kind: 'text', ordinal: '2', layers: [[1, 0]] },
      { kind: 'text', wb: [100, 200, 100, 200] },
      { element: { kind: 'raw', rawKind: 'text', text: { bytes_hex: hexBad }, dimensions: null } }
    );
    assert.deepEqual(readGeomPairs()[0], { label: 'Text', value: '0x' + hexBad, cls: 'pair-text' });
  }

  // 3. Fallback to scene.structs[hit.node].texts when extra/selected omit text.
  inspectCards(
    scene,
    { node: 0, root: 0, kind: 'text', ordinal: '9', layers: [[1, 0]] },
    { kind: 'text', wb: [10, 20, 10, 20] },
    {}
  );
  assert.deepEqual(readGeomPairs()[0], { label: 'Text', value: 'FALLBACK_LABEL', cls: 'pair-text' });

  // 4. Empty string displays '""', NOT '—'.
  inspectCards(
    scene,
    { node: 0, root: 0, kind: 'text', ordinal: '3', layers: [[1, 0]] },
    { kind: 'text', text: '', wb: [0, 0, 0, 0] },
    { element: { kind: 'text', text: { utf8: '' }, dimensions: null } }
  );
  assert.deepEqual(readGeomPairs()[0], { label: 'Text', value: '""', cls: 'pair-text' });

  // 5. Long text preserved verbatim with pair-text wrap class.
  const longStr = 'NET_ANALOG_DIFFERENTIAL_FEEDBACK_BRANCH_STAGE_03_OUT_P_LONG_LABEL_1234567890';
  inspectCards(
    scene,
    { node: 0, root: 0, kind: 'text', ordinal: '4', layers: [[1, 0]], text: longStr },
    { kind: 'text', text: longStr, wb: [0, 0, 0, 0] },
    {}
  );
  assert.deepEqual(readGeomPairs()[0], { label: 'Text', value: longStr, cls: 'pair-text' });

  // 6. Regular rectangle shape must NOT include a Text row.
  inspectCards(
    scene,
    { node: 0, root: 0, kind: 'el', ordinal: '5', layers: [[1, 0]] },
    { kind: 'el', wb: [0, 0, 1000, 1000] },
    { element: { kind: 'rectangle', dimensions: { min: [0, 0], max: [1000, 1000], width: 1000, height: 1000 } } }
  );
  assert.equal(readGeomPairs().some((p) => p.label === 'Text'), false);
});
