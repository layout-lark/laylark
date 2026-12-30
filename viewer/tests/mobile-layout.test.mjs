import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { docksUI, isNarrowViewport, NARROW_BREAKPOINT, NARROW_TAB_ORDER } from '../ui/render/docks.js';
import { menuController } from '../ui/render/chrome.js';

function createDomFixture(width = 390, height = 844) {
  const byId = new Map();
  const docListeners = new Map();
  const winListeners = new Map();

  function addTo(map, type, fn) {
    if (!map.has(type)) map.set(type, new Set());
    map.get(type).add(fn);
  }
  function removeFrom(map, type, fn) {
    map.get(type)?.delete(fn);
  }
  function emit(map, type, ev = {}) {
    for (const fn of [...(map.get(type) ?? [])]) fn(ev);
  }

  class FakeElement {
    constructor(tag, id = '') {
      this.tagName = tag.toUpperCase();
      this.id = id;
      this.children = [];
      this.parentElement = null;
      this.hidden = false;
      this.disabled = false;
      this.dataset = {};
      this.attrs = new Map();
      this._classes = new Set();
      this.textContent = '';
      this.title = '';
      this.tabIndex = 0;
      this.isConnected = true;
      this._rect = { left: 0, top: 0, right: 200, bottom: 36, width: 200, height: 36 };
      this._listeners = new Map();
      this.style = {
        _props: new Map(),
        setProperty(k, v) { this._props.set(k, v); this[k] = v; },
        removeProperty(k) { this._props.delete(k); delete this[k]; },
        getPropertyValue(k) { return this._props.get(k) ?? ''; }
      };
      this.classList = {
        add: (...names) => names.forEach((n) => n && this._classes.add(n)),
        remove: (...names) => names.forEach((n) => this._classes.delete(n)),
        toggle: (n, force) => {
          const on = force === undefined ? !this._classes.has(n) : !!force;
          if (on) this._classes.add(n);
          else this._classes.delete(n);
          return on;
        },
        contains: (n) => this._classes.has(n)
      };
      if (id) byId.set(id, this);
    }
    get id() { return this._id; }
    set id(v) {
      if (this._id && byId.get(this._id) === this) byId.delete(this._id);
      this._id = v;
      if (v) byId.set(v, this);
    }
    get className() { return [...this._classes].join(' '); }
    set className(v) {
      this._classes = new Set(String(v || '').split(/\s+/).filter(Boolean));
    }
    get firstElementChild() { return this.children[0] ?? null; }
    get offsetWidth() { return this._rect.width; }
    get offsetHeight() { return this._rect.height; }
    getBoundingClientRect() { return { ...this._rect }; }
    setAttribute(k, v) { this.attrs.set(k, String(v)); }
    getAttribute(k) { return this.attrs.get(k) ?? null; }
    append(...nodes) {
      for (const n of nodes) {
        if (typeof n === 'string') { this.textContent += n; continue; }
        if (n.parentElement && n.parentElement !== this) {
          const idx = n.parentElement.children.indexOf(n);
          if (idx >= 0) n.parentElement.children.splice(idx, 1);
        }
        n.parentElement = this;
        if (!this.children.includes(n)) this.children.push(n);
      }
    }
    prepend(...nodes) {
      for (const n of nodes.reverse()) {
        if (typeof n === 'string') { this.textContent = n + this.textContent; continue; }
        if (n.parentElement && n.parentElement !== this) {
          const idx = n.parentElement.children.indexOf(n);
          if (idx >= 0) n.parentElement.children.splice(idx, 1);
        }
        n.parentElement = this;
        this.children.unshift(n);
      }
    }
    replaceChildren(...nodes) {
      this.children = [];
      this.append(...nodes);
    }
    contains(target) {
      if (target === this) return true;
      return this.children.some((c) => c.contains?.(target));
    }
    closest() { return null; }
    matches(sel) {
      if (sel === 'button.menu-item:not(:disabled)') {
        return this.tagName === 'BUTTON' && this._classes.has('menu-item') && !this.disabled;
      }
      return false;
    }
    focus() {}
    scrollIntoView() {}
    addEventListener(type, fn) { addTo(this._listeners, type, fn); }
    removeEventListener(type, fn) { removeFrom(this._listeners, type, fn); }
    dispatch(type, ev = {}) {
      for (const fn of [...(this._listeners.get(type) ?? [])]) fn(ev);
    }
    click(ev = {}) {
      this.onclick?.(ev);
      this.dispatch('click', { stopPropagation() {}, detail: 1, ...ev });
    }
  }

  const root = new FakeElement('html');
  root.lang = 'en';
  const body = new FakeElement('body');
  const mark = new FakeElement('svg', 'mark');
  mark.namespaceURI = 'http://www.w3.org/2000/svg';

  const left = new FakeElement('aside', 'left');
  left._rect = { left: 0, top: 36, right: 344, bottom: 800, width: 344, height: 764 };
  const dock0 = new FakeElement('nav', 'dock0');
  left.append(dock0);
  const right = new FakeElement('aside', 'right');
  right._rect = { left: 1080, top: 36, right: 1440, bottom: 800, width: 360, height: 764 };
  const dock1 = new FakeElement('nav', 'dock1');
  right.append(dock1);

  const panels = {};
  for (let i = 1; i <= 6; i++) {
    const p = new FakeElement('section', 'p' + i);
    panels[i] = p;
    (i <= 3 ? left : right).append(p);
  }
  const railL = new FakeElement('button', 'railL');
  const railR = new FakeElement('button', 'railR');
  const narrowPanels = new FakeElement('button', 'narrowPanels');
  const dockBackdrop = new FakeElement('div', 'dockBackdrop');
  dockBackdrop.hidden = true;
  const target = new FakeElement('div', 'target');
  const ghost = new FakeElement('div', 'ghost');
  const menu = new FakeElement('div', 'menu');
  menu.hidden = true;
  menu._rect = { left: 0, top: 0, right: 220, bottom: 260, width: 220, height: 260 };
  const overlay = new FakeElement('canvas', 'overlay');
  const problems = new FakeElement('section', 'problems');
  const issues = new FakeElement('div', 'issues');
  const fold = new FakeElement('button', 'fold');
  const cells = new FakeElement('div', 'cells');
  for (const id of ['ls', 'rs', 'hsplit', 'isplit']) {
    const s = new FakeElement('div', id);
    s.parentElement = left;
  }

  const saved = {
    document: globalThis.document,
    window: globalThis.window,
    innerWidth: globalThis.innerWidth,
    innerHeight: globalThis.innerHeight
  };

  const fakeDoc = {
    documentElement: root,
    body,
    activeElement: null,
    getElementById: (id) => byId.get(id) ?? null,
    querySelector: (sel) => (sel === 'svg' ? mark : null),
    createElement: (tag) => new FakeElement(tag),
    createElementNS: (_ns, tag) => new FakeElement(tag),
    addEventListener: (type, fn) => addTo(docListeners, type, fn),
    removeEventListener: (type, fn) => removeFrom(docListeners, type, fn)
  };
  const fakeWin = {
    addEventListener: (type, fn) => addTo(winListeners, type, fn),
    removeEventListener: (type, fn) => removeFrom(winListeners, type, fn)
  };

  globalThis.document = fakeDoc;
  globalThis.window = fakeWin;
  globalThis.innerWidth = width;
  globalThis.innerHeight = height;

  function setViewport(w, h) {
    globalThis.innerWidth = w;
    globalThis.innerHeight = h;
    emit(winListeners, 'resize');
  }
  function cleanup() {
    globalThis.document = saved.document;
    globalThis.window = saved.window;
    globalThis.innerWidth = saved.innerWidth;
    globalThis.innerHeight = saved.innerHeight;
  }

  return {
    root,
    body,
    left,
    right,
    dock0,
    dock1,
    panels,
    railL,
    railR,
    narrowPanels,
    dockBackdrop,
    menu,
    byId,
    setViewport,
    cleanup
  };
}

test('HTML and CSS enforce viewport-fit=cover, single narrow Panels button, safe-area insets, and desktop invariants', () => {
  const html = readFileSync(new URL('../ui/index.html', import.meta.url), 'utf8');
  const css = readFileSync(new URL('../ui/workbench.css', import.meta.url), 'utf8');

  assert.match(html, /<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">/);
  assert.ok(html.includes('id="dockBackdrop"'), 'dock backdrop element must exist');
  assert.ok(html.includes('id="narrowPanels"'), 'single unified #narrowPanels button must exist');
  assert.ok(!html.includes('id="narrowLeftDock"') && !html.includes('id="narrowRightDock"'), 'split narrow buttons must not exist');
  const narrowWrapMatch = html.match(/<span class="narrow-docks">([\s\S]*?)<\/span>/);
  assert.ok(narrowWrapMatch, '.narrow-docks wrapper must exist');
  assert.equal((narrowWrapMatch[1].match(/<button\b/g) ?? []).length, 1, '.narrow-docks must contain exactly 1 button');
  assert.ok(html.includes('<small id="startup-version">0.2.3</small>'), 'startup splash version must match release');

  // Strict desktop contract: never add <svg> or <strong> inside <header>
  const headerMatch = html.match(/<header>([\s\S]*?)<\/header>/);
  assert.ok(headerMatch, 'header must exist');
  assert.ok(!/<svg\b|<strong\b/i.test(headerMatch[1]), 'header must not contain <svg> or <strong>');

  assert.ok(css.includes('env(safe-area-inset-top'), 'CSS must support safe-area-inset-top');
  assert.ok(css.includes('env(safe-area-inset-bottom'), 'CSS must support safe-area-inset-bottom');
  assert.ok(css.includes('-webkit-tap-highlight-color: transparent;'), 'CSS must disable mobile tap highlight');
  assert.ok(css.includes('overscroll-behavior: none;'), 'CSS must suppress pull-to-refresh/overscroll');
  assert.ok(css.includes('touch-action: none;'), 'canvas must disable native browser touch gestures');
  assert.ok(css.includes('@media (max-width: 960px)'), 'compact tablet breakpoint <= 960px must exist');
  assert.ok(css.includes('@media (max-width: 768px)'), 'phone breakpoint <= 768px must exist');
  assert.ok(css.includes('@media (max-width: 640px) and (min-height: 480px)'), 'phone portrait bottom sheet media rule must exist');
  assert.ok(css.includes('.submenu.inline'), 'narrow inline submenu style must exist');
  assert.ok(css.includes('.dock-backdrop:not([hidden])'), 'translucent drawer backdrop style must exist');
  assert.ok(css.includes('.dark .dock-backdrop:not([hidden])'), 'dark theme backdrop style must exist');
});

test('docksUI merges all 6 panels into one unified narrow drawer and switches freely across left/right tabs', () => {
  assert.equal(NARROW_BREAKPOINT, 960);
  assert.deepEqual(NARROW_TAB_ORDER, [4, 3, 2, 1, 5, 6]);
  assert.equal(isNarrowViewport(390), true);
  assert.equal(isNarrowViewport(768), true);
  assert.equal(isNarrowViewport(960), true);
  assert.equal(isNarrowViewport(1024), false);
  assert.equal(isNarrowViewport(1440), false);

  const dom = createDomFixture(390, 844);
  try {
    const docks = docksUI();
    assert.equal(docks.isNarrow(), true);
    assert.equal(docks.isExpanded(0), false);
    assert.equal(docks.isExpanded(1), false);
    assert.equal(dom.body.classList.contains('noL'), true);
    assert.equal(dom.body.classList.contains('noR'), true);
    assert.equal(dom.dockBackdrop.hidden, true);
    assert.equal(dom.narrowPanels.getAttribute('aria-expanded'), 'false');

    // All 6 panels must be hosted inside unified #right, with all 6 tabs in #dock1 and #dock0 empty
    assert.equal(dom.dock0.children.length, 0);
    const strip = dom.dock1.children[0];
    assert.deepEqual(
      strip.children.map((b) => Number(b.dataset.tab)),
      [4, 3, 2, 1, 5, 6]
    );
    for (let i = 1; i <= 6; i++) {
      assert.equal(dom.panels[i].parentElement, dom.right, `p${i} must live inside unified #right in narrow mode`);
    }

    // select() updates desktop left selection without popping collapsed narrow drawer open
    docks.select(1);
    assert.equal(docks.isExpanded(1), false);
    assert.equal(dom.dockBackdrop.hidden, true);

    // Tapping single Panels button opens unified drawer defaulting to Layers (4)
    dom.narrowPanels.click();
    assert.equal(docks.isExpanded(1), true);
    assert.equal(docks.isExpanded(0), false);
    assert.equal(docks.visible(4), true);
    assert.equal(dom.panels[4].hidden, false);
    assert.equal(dom.panels[2].hidden, true);
    assert.equal(dom.body.classList.contains('noL'), true);
    assert.equal(dom.body.classList.contains('noR'), false);
    assert.equal(dom.body.classList.contains('drawer-open'), true);
    assert.equal(dom.dockBackdrop.hidden, false);
    assert.equal(dom.narrowPanels.getAttribute('aria-expanded'), 'true');

    // Switch freely to former-left tabs (Source=2, Hierarchy=3) and former-right tab (Inspector=5) inside same drawer
    for (const k of [2, 3, 5, 1, 6, 4]) {
      dom.byId.get('tab' + k).click();
      assert.equal(docks.visible(k), true, `tab ${k} must become visible`);
      assert.equal(dom.panels[k].hidden, false, `p${k} must be unhidden`);
      for (let j = 1; j <= 6; j++) {
        if (j !== k) assert.equal(dom.panels[j].hidden, true, `p${j} must be hidden when tab ${k} is active`);
      }
      assert.equal(dom.body.classList.contains('noL'), true, '#left must remain hidden in unified narrow mode');
      assert.equal(dom.body.classList.contains('noR'), false);
    }

    // Tapping backdrop closes unified drawer cleanly
    dom.dockBackdrop.click();
    assert.equal(docks.isExpanded(1), false);
    assert.equal(dom.body.classList.contains('drawer-open'), false);
    assert.equal(dom.dockBackdrop.hidden, true);

    // Command calling docks.activate(2) opens unified drawer directly on Source (2)
    docks.activate(2);
    assert.equal(docks.isExpanded(1), true);
    assert.equal(docks.visible(2), true);
    assert.equal(dom.panels[2].hidden, false);
  } finally {
    dom.cleanup();
  }
});

test('desktop -> narrow (unified) -> desktop restores left/right panel parents, expansion state, and widths', () => {
  const dom = createDomFixture(1440, 900);
  try {
    const docks = docksUI();
    assert.equal(docks.isNarrow(), false);
    assert.equal(docks.isExpanded(0), true);
    assert.equal(docks.isExpanded(1), true);
    for (const i of [1, 2, 3]) assert.equal(dom.panels[i].parentElement, dom.left);
    for (const i of [4, 5, 6]) assert.equal(dom.panels[i].parentElement, dom.right);

    // Customize desktop widths & collapse left dock
    dom.root.style.setProperty('--l', '380px');
    dom.root.style.setProperty('--r', '340px');
    docks.toggle(0);
    assert.equal(docks.isExpanded(0), false);
    assert.equal(docks.isExpanded(1), true);

    // Resize to phone width -> merges all p1..p6 into #right, collapses drawer, preserves --l/--r
    dom.setViewport(390, 844);
    assert.equal(docks.isNarrow(), true);
    assert.equal(docks.isExpanded(0), false);
    assert.equal(docks.isExpanded(1), false);
    for (let i = 1; i <= 6; i++) assert.equal(dom.panels[i].parentElement, dom.right);
    assert.equal(dom.root.style.getPropertyValue('--l'), '380px');
    assert.equal(dom.root.style.getPropertyValue('--r'), '340px');

    // Open unified drawer on phone and switch to Source (2) -> must NOT clobber desktop state
    dom.narrowPanels.click();
    dom.byId.get('tab2').click();
    assert.equal(docks.visible(2), true);

    // Resize back to desktop -> restores exact left/right DOM parenting, expansion state, and widths!
    dom.setViewport(1440, 900);
    assert.equal(docks.isNarrow(), false);
    assert.equal(docks.isExpanded(0), false, 'desktop left dock preference must survive narrow drawer interaction');
    assert.equal(docks.isExpanded(1), true, 'desktop right dock preference must be restored');
    assert.equal(dom.dockBackdrop.hidden, true);
    for (const i of [1, 2, 3]) assert.equal(dom.panels[i].parentElement, dom.left, `p${i} must return to #left on desktop`);
    for (const i of [4, 5, 6]) assert.equal(dom.panels[i].parentElement, dom.right, `p${i} must return to #right on desktop`);
    assert.equal(dom.root.style.getPropertyValue('--l'), '380px');
    assert.equal(dom.root.style.getPropertyValue('--r'), '340px');
  } finally {
    dom.cleanup();
  }
});

test('menuController uses inline collapsible submenus on narrow screens and flyouts on desktop', () => {
  const dom = createDomFixture(390, 844);
  try {
    const mc = menuController();
    let clicked = 0;
    mc.open(
      [
        {
          label: 'Theme',
          items: [{ label: 'Light', action: () => clicked++ }]
        }
      ],
      10,
      44
    );
    const wrap = dom.menu.children[0];
    const trigger = wrap.children[0];
    const subPanel = wrap.children[1];
    trigger._rect = { left: 10, top: 50, right: 220, bottom: 88, width: 210, height: 38 };
    subPanel._rect = { left: 0, top: 0, right: 190, bottom: 80, width: 190, height: 80 };

    // Touch pointerenter must not prematurely open submenu
    trigger.dispatch('pointerenter', { pointerType: 'touch' });
    assert.equal(subPanel.hidden, true);

    // Tap opens inline submenu on narrow screen
    trigger.click();
    assert.equal(subPanel.hidden, false);
    assert.equal(subPanel.classList.contains('inline'), true);

    // Second tap toggles inline submenu closed
    trigger.click();
    assert.equal(subPanel.hidden, true);

    // Desktop viewport uses cascading flyout (non-inline)
    dom.setViewport(1440, 900);
    trigger.click();
    assert.equal(subPanel.hidden, false);
    assert.equal(subPanel.classList.contains('inline'), false);
    assert.ok(parseFloat(subPanel.style.left) >= 200);
  } finally {
    dom.cleanup();
  }
});
