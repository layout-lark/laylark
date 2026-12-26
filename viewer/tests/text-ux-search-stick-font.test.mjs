import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  STICK_GLYPHS,
  hasStickGlyph,
  measureStickTextWidth,
  paintStickText,
  stickStrokeWidth,
  stickVerticalMetrics
} from '../ui/render/stick-font.js';
import {
  MIN_PHYSICAL_TEXT_PX,
  MIN_VISIBLE_TEXT_PX,
  DEFAULT_TEXT_SIZE_UM,
  DEFAULT_TEXT_SIZE_PX,
  createTextSettings,
  normalizeTextSettings,
  resolveTextRenderSpec,
  computeTextObb,
  hitTestTextObb,
  paintTextOnCanvas
} from '../ui/render/text-layout.js';
import { Renderer } from '../ui/render/renderer.js';
import { snapshot as rgbaSnapshot } from '../ui/render/rgba.js';
import { resolve } from '../ui/styles/resolve.js';
import { dimColor, dimAlphaMul } from '../ui/styles/draw.js';
import { hex } from '../ui/styles/color.js';
import { layerPanel, matchesLayerSearch } from '../ui/render/panels.js';
import { createDisplayFilterController, TEXT_SETTINGS_KEY } from '../ui/render/display-filter.js';
import { FORMAT } from '../ui/styles/validate.js';
import { IDENT } from '../ui/render/geometry.js';

function withMockDom(t, fn) {
  const prevDoc = globalThis.document;
  const prevWin = globalThis.window;
  const prevStorage = globalThis.localStorage;
  const prevRaf = globalThis.requestAnimationFrame;
  const byId = new Map();
  const storageMap = new Map();
  const docListeners = new Map();

  function makeEl(tag, id = '') {
    const attrs = new Map();
    const classes = new Set();
    const node = {
      tagName: String(tag).toUpperCase(),
      id,
      type: '',
      name: '',
      value: '',
      checked: false,
      disabled: false,
      hidden: false,
      title: '',
      placeholder: '',
      textContent: '',
      scrollTop: 0,
      clientWidth: 800,
      clientHeight: 600,
      offsetWidth: 256,
      offsetHeight: 260,
      width: 800,
      height: 600,
      dataset: {},
      style: {},
      children: [],
      parentElement: null,
      get className() {
        return [...classes].join(' ');
      },
      set className(v) {
        classes.clear();
        for (const c of String(v || '').split(/\s+/).filter(Boolean)) classes.add(c);
      },
      classList: {
        add(...cs) {
          for (const c of cs) classes.add(c);
        },
        remove(...cs) {
          for (const c of cs) classes.delete(c);
        },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : !!force;
          if (on) classes.add(c);
          else classes.delete(c);
          return on;
        },
        contains(c) {
          return classes.has(c);
        }
      },
      setAttribute(k, v) {
        attrs.set(k, String(v));
      },
      getAttribute(k) {
        return attrs.has(k) ? attrs.get(k) : null;
      },
      append(...nodes) {
        for (const ch of nodes) {
          if (ch == null) continue;
          if (typeof ch === 'string') {
            node.textContent += ch;
          } else {
            ch.parentElement = node;
            node.children.push(ch);
            if (ch.id) byId.set(ch.id, ch);
          }
        }
      },
      replaceChildren(...nodes) {
        node.children = [];
        node.append(...nodes);
      },
      remove() {
        if (node.parentElement) {
          node.parentElement.children = node.parentElement.children.filter((c) => c !== node);
        }
        if (node.id && byId.get(node.id) === node) byId.delete(node.id);
      },
      contains(target) {
        if (!target) return false;
        if (target === node) return true;
        return node.children.some((c) => c.contains?.(target));
      },
      closest(sel) {
        let cur = node;
        while (cur) {
          if (sel.startsWith('.') && cur.classList?.contains(sel.slice(1))) return cur;
          cur = cur.parentElement;
        }
        return null;
      },
      querySelector(sel) {
        const all = node.querySelectorAll(sel);
        return all[0] ?? null;
      },
      querySelectorAll(sel) {
        const out = [];
        const walk = (n) => {
          for (const ch of n.children || []) {
            const match =
              (sel.startsWith('#') && ch.id === sel.slice(1)) ||
              (sel.startsWith('.') && ch.classList?.contains(sel.slice(1))) ||
              ch.tagName === sel.toUpperCase();
            if (match) out.push(ch);
            walk(ch);
          }
        };
        walk(node);
        return out;
      },
      getBoundingClientRect() {
        return { left: 600, top: 300, right: 640, bottom: 320, width: 40, height: 20 };
      },
      focus() {
        globalThis.document.activeElement = node;
      },
      blur() {
        if (globalThis.document.activeElement === node) globalThis.document.activeElement = null;
      },
      click() {
        node.onclick?.({ stopPropagation() {}, preventDefault() {}, target: node });
      },
      getContext() {
        return {
          setTransform() {},
          clearRect() {},
          save() {},
          restore() {},
          beginPath() {},
          moveTo() {},
          lineTo() {},
          closePath() {},
          stroke() {},
          fillRect() {},
          strokeRect() {},
          setLineDash() {},
          fillText() {},
          translate() {},
          rotate() {},
          scale() {},
          measureText(str) {
            return { width: String(str || '').length * 8 };
          }
        };
      }
    };
    if (id) byId.set(id, node);
    return node;
  }

  const body = makeEl('body');
  globalThis.document = {
    documentElement: { lang: 'en' },
    activeElement: null,
    body,
    getElementById: (id) => {
      const hit = byId.get(id);
      if (hit) return hit;
      const walk = (n) => {
        for (const ch of n.children || []) {
          if (ch.id === id) return ch;
          const found = walk(ch);
          if (found) return found;
        }
        return null;
      };
      return walk(body);
    },
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag),
    querySelector: () => null,
    addEventListener(ev, fn) {
      if (!docListeners.has(ev)) docListeners.set(ev, new Set());
      docListeners.get(ev).add(fn);
    },
    removeEventListener(ev, fn) {
      docListeners.get(ev)?.delete(fn);
    },
    dispatch(ev, payload) {
      for (const fn of docListeners.get(ev) || []) fn(payload);
    }
  };
  const winListeners = new Map();
  globalThis.window = {
    innerWidth: 1280,
    innerHeight: 800,
    devicePixelRatio: 1,
    getComputedStyle: () => ({ getPropertyValue: () => '' }),
    addEventListener(ev, fn) {
      if (!winListeners.has(ev)) winListeners.set(ev, new Set());
      winListeners.get(ev).add(fn);
    },
    removeEventListener(ev, fn) {
      winListeners.get(ev)?.delete(fn);
    },
    dispatch(ev, payload) {
      for (const fn of winListeners.get(ev) || []) fn(payload);
    }
  };
  globalThis.localStorage = {
    getItem: (k) => (storageMap.has(k) ? storageMap.get(k) : null),
    setItem: (k, v) => storageMap.set(k, String(v)),
    removeItem: (k) => storageMap.delete(k)
  };
  globalThis.requestAnimationFrame = () => 0;

  t.after(() => {
    globalThis.document = prevDoc;
    globalThis.window = prevWin;
    globalThis.localStorage = prevStorage;
    globalThis.requestAnimationFrame = prevRaf;
  });
  return fn({ makeEl, byId, storageMap, body });
}

test('Feature 1: no-MAG text defaults to physical 1 um scaling, <4px crossOnly, <2px tooSmall skip, style precedence, and Fixed size override', () => {
  assert.equal(DEFAULT_TEXT_SIZE_UM, 1);
  assert.equal(MIN_VISIBLE_TEXT_PX, 2);
  assert.equal(MIN_PHYSICAL_TEXT_PX, 4);

  const dbuNm = { num: '1', den: '1000' }; // 1 um = 1000 dbu

  // (a) Default 1 um scales with viewport scale & parentScale
  const s1 = resolveTextRenderSpec({
    m: [2, 0, 0, 2, 0, 0], // parentScale = 2
    lx: 0,
    ly: 0,
    text: 'VDD',
    attrs: null,
    style: null,
    scale: 0.005, // 1000 dbu * 2 * 0.005 = 10 px
    dbuUm: dbuNm,
    fixedSize: false
  });
  assert.equal(s1.isPhysical, true);
  assert.equal(s1.fontPx, 10);
  assert.equal(s1.crossOnly, false);
  assert.equal(s1.tooSmall, false);

  // (b) 2px <= fontPx < 4px -> crossOnly=true, tooSmall=false
  const sCross = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'NET',
    attrs: null,
    scale: 0.003, // 3 px
    dbuUm: dbuNm
  });
  assert.equal(sCross.fontPx, 3);
  assert.equal(sCross.crossOnly, true);
  assert.equal(sCross.tooSmall, false);

  // (c) fontPx < 2px -> tooSmall=true (paintTextOnCanvas draws nothing at all!)
  const sTiny = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'TINY',
    attrs: null,
    scale: 0.001, // 1 px < 2 px
    dbuUm: dbuNm
  });
  assert.equal(sTiny.tooSmall, true);
  let drawOps = 0;
  paintTextOnCanvas(
    {
      beginPath() { drawOps++; },
      moveTo() { drawOps++; },
      lineTo() { drawOps++; },
      stroke() { drawOps++; },
      fillText() { drawOps++; }
    },
    sTiny,
    10,
    10,
    '#ffffff'
  );
  assert.equal(drawOps, 0, '< 2px physical text must skip drawing completely');

  // (d) Custom defaultSizeUm in textSettings scales default no-MAG text
  const sCustomDef = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'BIGDEF',
    attrs: null,
    scale: 0.004,
    dbuUm: dbuNm,
    textSettings: { defaultSizeUm: 2.5 }
  });
  assert.equal(sCustomDef.fontPx, 10);

  // (e) Explicit style text.size (px or um) still takes precedence over defaultSizeUm
  const sStylePx = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'PX_STYLE',
    attrs: null,
    style: { size: 16, unit: 'px' },
    scale: 0.0001,
    dbuUm: dbuNm
  });
  assert.equal(sStylePx.isPhysical, false);
  assert.equal(sStylePx.fontPx, 16);
  assert.equal(sStylePx.tooSmall, false);

  // (f) Fixed Size override uses configurable fixedSizePx, 0 deg, left/bottom
  const sFixed = resolveTextRenderSpec({
    m: [0, 1, -1, 0, 0, 0],
    lx: 0,
    ly: 0,
    text: 'FIXED',
    attrs: { mag: 0.05, angle: 90, reflect: true },
    scale: 0.0001,
    dbuUm: dbuNm,
    fixedSize: true,
    textSettings: { fixedSizePx: 15 }
  });
  assert.equal(sFixed.fontPx, 15);
  assert.equal(sFixed.angleRad, 0);
  assert.equal(sFixed.reflect, false);
  assert.equal(sFixed.tooSmall, false);
  assert.equal(sFixed.crossOnly, false);
});

test('Feature 5: CAD Stick wireframe font covers all 95 printable ASCII glyphs, renders mixed ASCII/CJK seamlessly, and matches OBB bounds', () => {
  // 1) All 95 printable ASCII codepoints 0x20..0x7E must exist and have valid advances & polylines.
  let count = 0;
  for (let code = 0x20; code <= 0x7e; code++) {
    const ch = String.fromCharCode(code);
    assert.equal(hasStickGlyph(ch), true, `missing printable ASCII glyph 0x${code.toString(16)} (${ch})`);
    const entry = STICK_GLYPHS[ch];
    assert.ok(Array.isArray(entry) && entry.length === 2);
    const [adv, strokes] = entry;
    assert.ok(Number.isFinite(adv) && adv > 0 && adv <= 1.2, `bad advance for '${ch}': ${adv}`);
    assert.ok(Array.isArray(strokes));
    if (ch !== ' ') {
      assert.ok(strokes.length > 0, `non-space glyph '${ch}' must have at least 1 stroke`);
      for (const poly of strokes) {
        assert.ok(poly.length >= 4 && poly.length % 2 === 0, `invalid polyline for '${ch}'`);
      }
    }
    count++;
  }
  assert.equal(count, 95);
  assert.equal(hasStickGlyph('中'), false);

  // 2) Mixed ASCII + non-ASCII rendering strokes ASCII polylines and falls back to fillText for CJK
  let strokeCalls = 0;
  let moveCalls = 0;
  let lineCalls = 0;
  const fallbackFilled = [];
  const mockCtx = {
    font: '',
    lineCap: '',
    lineJoin: '',
    lineWidth: 1,
    textAlign: 'left',
    textBaseline: 'bottom',
    save() {},
    restore() {},
    setLineDash() {},
    beginPath() {},
    moveTo() { moveCalls++; },
    lineTo() { lineCalls++; },
    stroke() { strokeCalls++; },
    fillText(ch, x, y) { fallbackFilled.push({ ch, x, y }); },
    measureText(s) { return { width: s.length * 18 }; }
  };
  paintStickText(mockCtx, 'VDD_电源_0', 100, 200, 20, 'left', 'bottom');
  assert.equal(strokeCalls, 1, 'all ASCII stick glyphs should batch into one crisp stroke()');
  assert.ok(moveCalls > 5 && lineCalls > 10, 'ASCII stick glyphs must emit vector segments');
  assert.deepEqual(fallbackFilled.map((f) => f.ch), ['电', '源'], 'non-ASCII glyphs must fall back per character');
  assert.ok(fallbackFilled[1].x > fallbackFilled[0].x, 'fallback characters must advance cursor cleanly');

  // 3) computeTextObb uses exact Stick font measurement matching measureStickTextWidth
  const specStick = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'A<3:0>',
    attrs: { mag: 20, angle: 0, presentation: 0b1000 },
    scale: 1,
    dbuUm: { num: '1', den: '1' },
    textSettings: { fontMode: 'stick' }
  });
  assert.equal(specStick.isStick, true);
  const expectedW = measureStickTextWidth('A<3:0>', 20);
  const obb = computeTextObb(specStick, 50, 100);
  assert.ok(
    Math.abs((obb.u1 - obb.u0) - (expectedW + stickStrokeWidth(20))) < 1e-6,
    'Stick OBB width must match exact stick glyph sum plus stroke width'
  );
  assert.equal(hitTestTextObb(obb, 50 + expectedW * 0.5, 90, 2), true);
  assert.equal(hitTestTextObb(obb, 50 + expectedW + 20, 90, 2), false);
});

test('Feature 2 & 3: Text dimming on selection (vector & RGBA), in-place descend outer text dimming, and truncation cue state', (t) => {
  withMockDom(t, ({ makeEl }) => {
    const painted = [];
    const cv = makeEl('canvas');
    const ov = makeEl('canvas');
    ov.getContext = () => ({
      setTransform() {},
      clearRect() {},
      save() {},
      restore() {},
      beginPath() {},
      moveTo() {},
      lineTo() {},
      closePath() {},
      stroke() {},
      fillRect() {},
      strokeRect() {},
      setLineDash() {},
      translate() {},
      rotate() {},
      scale() {},
      measureText(str) { return { width: String(str || '').length * 8 }; },
      fillText(text, x, y) {
        painted.push({ text, x, y, color: this.fillStyle });
      }
    });
    const r = new Renderer(cv, ov);
    r.load = () => {}; r.release = () => {}; r.stylesChanged = () => {};
    r.highlightChanged = () => {}; r.paint = () => {}; r.dim = () => {};

    const scene = {
      vectorScopeComplete: true,
      dbuUm: { num: '1', den: '10' }, // 1 um = 10 dbu -> 10 px at s = 1
      layers: [{ ld: [1, 0], names: ['M1'] }],
      roots: [0],
      structs: [
        {
          node: 0,
          name: 'TOP',
          bbox: [0, 0, 400, 400],
          layers: [],
          texts: [
            [0, 10, 10, 'OUTER_TXT', 0, null],
            [0, 50, 10, 'OTHER_TXT', 1, null]
          ],
          refs: [{ ordinal: '2', s: 1, m: [1, 0, 0, 1, 200, 200] }]
        },
        {
          node: 1,
          name: 'SUB',
          bbox: [0, 0, 100, 100],
          layers: [],
          texts: [[0, 10, 10, 'INNER_TXT', 0, null]],
          refs: []
        }
      ]
    };
    const pdk = {
      format: FORMAT,
      base: 'dark',
      layers: [{ source: { ld: [1, 0] }, color: '#ff0000' }]
    };
    const res = resolve({ files: [{ level: 'pdk', name: 'p.json', doc: pdk }], scene });
    r.setScene(scene, true);
    r.setStyles(res);
    r.view = { cx: 150, cy: 150, s: 1 };

    const makeFrame = (texts, bgTexts = []) => ({
      W: 800,
      H: 600,
      dpr: 1,
      v: { ...r.view },
      bg: '#111318',
      ink: '#8899aa',
      sel: '#e0115f',
      texts,
      bgTexts,
      frameBoxes: [],
      bgFrameBoxes: [],
      refBoxes: []
    });

    // (a) No selection -> all texts full bright (#ff0000)
    painted.length = 0;
    r.drawOverlay(makeFrame([[0, IDENT, null]]));
    assert.equal(painted.find((p) => p.text === 'OUTER_TXT').color, '#ff0000');
    assert.equal(painted.find((p) => p.text === 'OTHER_TXT').color, '#ff0000');

    // (b) Selecting OUTER_TXT dims OTHER_TXT while keeping OUTER_TXT full bright!
    r.sel = { kind: 'text', si: 0, el: 0, m: IDENT, x: 10, y: 10, text: 'OUTER_TXT' };
    painted.length = 0;
    r.drawOverlay(makeFrame([[0, IDENT, null]]));
    const brightSel = painted.find((p) => p.text === 'OUTER_TXT').color;
    const dimmedOther = painted.find((p) => p.text === 'OTHER_TXT').color;
    assert.equal(brightSel, '#ff0000', 'selected text itself must stay full bright');
    assert.notEqual(dimmedOther, '#ff0000', 'unselected text must be dimmed when selection dimming is active');

    // (c) Selecting a non-text shape dims ALL texts
    r.sel = { kind: 'el', si: 0, el: 99, m: IDENT };
    painted.length = 0;
    r.drawOverlay(makeFrame([[0, IDENT, null]]));
    assert.equal(painted.find((p) => p.text === 'OUTER_TXT').color, dimmedOther);
    assert.equal(painted.find((p) => p.text === 'OTHER_TXT').color, dimmedOther);

    // (d) In-place descend dims outer bgTexts while keeping inner cell texts full bright
    r.sel = null;
    r.context = { path: [{ si: 0 }, { si: 0, ri: 0 }], si: 1, m: [1, 0, 0, 1, 200, 200] };
    painted.length = 0;
    r.drawOverlay(makeFrame([[1, [1, 0, 0, 1, 200, 200], null]], [[0, IDENT, null]]));
    assert.equal(painted.find((p) => p.text === 'INNER_TXT').color, '#ff0000', 'descended inner text must stay full bright');
    assert.notEqual(painted.find((p) => p.text === 'OUTER_TXT').color, '#ff0000', 'outer context text must dim on in-place descend');

    // (e) RGBA mode: selected RGBA text stays bright while sibling RGBA text dims, and truncation callback fires
    r.context = null;
    const truncEvents = [];
    r.onTextTruncateChange = (v) => truncEvents.push(v);
    r.scene.rgbaMode = true;
    r.setRgbaTexts(
      [
        { root: 0, node: 0, ordinal: '10', layer: [1, 0], text: 'RGBA_SEL', local: [10, 10], world: [10, 10], m: IDENT, attrs: null, path: [] },
        { root: 0, node: 0, ordinal: '11', layer: [1, 0], text: 'RGBA_DIM', local: [80, 10], world: [80, 10], m: IDENT, attrs: null, path: [] }
      ],
      true,
      'scope-1'
    );
    r.sel = { kind: 'text', si: 0, el: '10', m: IDENT, x: 10, y: 10, text: 'RGBA_SEL' };
    painted.length = 0;
    r.drawOverlay(makeFrame([]));
    assert.equal(painted.find((p) => p.text === 'RGBA_SEL').color, '#ff0000', 'selected RGBA text must stay full bright');
    assert.notEqual(painted.find((p) => p.text === 'RGBA_DIM').color, '#ff0000', 'other RGBA texts must dim on selection');
    assert.equal(r.textsTruncated, true);
    assert.deepEqual(truncEvents, [true]);

    // Clearing truncation hides the cue automatically
    r.setRgbaTexts(r.rgbaTexts, false, 'scope-1');
    r.drawOverlay(makeFrame([]));
    assert.equal(r.textsTruncated, false);
    assert.deepEqual(truncEvents, [true, false]);
  });
});

test('Feature 4: Layer panel search (name, L/D, L, /D, L D, group, shortcut), empty group hiding, and scoped Show All / Hide All', (t) => {
  // 1) Pure matcher unit checks
  const m1 = { names: ['M1_DRAWING', 'M1'], lds: [[150, 1]], groups: ['Metals'], shortcut: 'Shift+M' };
  const m1Pin = { names: ['M1_PIN'], lds: [[17, 7]], groups: ['Pins'], shortcut: '1' };
  const m1Other = { names: ['M1_FILL'], lds: [[17, 0]], groups: ['Metals'], shortcut: '' };

  assert.equal(matchesLayerSearch(m1, '150/1'), true);
  assert.equal(matchesLayerSearch(m1, '150/10'), false);
  assert.equal(matchesLayerSearch(m1, '150'), true);
  assert.equal(matchesLayerSearch(m1, '150/'), true);
  assert.equal(matchesLayerSearch(m1Pin, '/7'), true);
  assert.equal(matchesLayerSearch(m1Other, '/7'), false);
  assert.equal(matchesLayerSearch(m1Pin, '17 7'), true);
  assert.equal(matchesLayerSearch(m1Other, '17 7'), false, '17 7 must NOT falsely match 17/0');
  assert.equal(matchesLayerSearch(m1, 'metals 150'), true);
  assert.equal(matchesLayerSearch(m1, 'pins 150'), false);
  assert.equal(matchesLayerSearch(m1, 'shift+m'), true);

  // 2) Full DOM layerPanel integration: group hiding + scoped setAll keeping button labels intact
  withMockDom(t, ({ makeEl, byId }) => {
    const layersDiv = makeEl('div', 'layers');
    const searchInput = makeEl('input', 'layerSearch');
    const searchClear = makeEl('button', 'layerSearchClear');
    const visB = makeEl('b', 'visible');
    const allBtn = makeEl('button', 'all');
    allBtn.textContent = 'All on';
    const noneBtn = makeEl('button', 'none');
    noneBtn.textContent = 'All off';
    makeEl('span', 'styleName');
    makeEl('div', 'provenance');

    const scene = {
      layers: [
        { ld: [150, 1], names: ['M1'] },
        { ld: [17, 7], names: ['M2_PIN'] },
        { ld: [17, 0], names: ['M2'] },
        { ld: [99, 0], names: ['AUX'] }
      ]
    };
    const pdk = {
      format: FORMAT,
      base: 'dark',
      layers: [
        { id: 'm1', name: 'Metal 1', source: { ld: [150, 1] }, color: '#ff0000' },
        { id: 'm2_pin', name: 'Metal 2 Pin', source: { ld: [17, 7] }, color: '#00ff00' },
        { id: 'm2', name: 'Metal 2', source: { ld: [17, 0] }, color: '#0000ff' }
      ],
      panels: [
        {
          title: 'Main',
          items: [
            { group: 'Routing', items: ['m1', 'm2'] },
            { group: 'Pins', items: ['m2_pin'] }
          ]
        }
      ]
    };
    const res = resolve({ files: [{ level: 'pdk', name: 'p.json', doc: pdk }], scene });
    const renderer = { scene, res, entryVis: res.entries.map((e) => !e.disabled && e.visible), syncVisibility() {} };
    const panel = layerPanel(renderer, () => {}, { getShortcut: (ld) => (ld === '150/1' ? 'M' : '') });
    panel.display(res, 'p.json');

    // Initially: Routing & Pins & Unstyled headers present; 3 styled enabled visible, 1 auto disabled
    assert.equal(visB.textContent, '3 / 4');
    const heads = layersDiv.querySelectorAll('.layer-group-head');
    assert.equal(heads.length, 3);
    assert.equal(heads.every((h) => !h.hidden), true);

    // Search "17 7" -> only M2_PIN (17/7) matches; Routing & Unstyled headers hide; count reflects filter
    searchInput.value = '17 7';
    searchInput.oninput();
    assert.equal(searchClear.hidden, false);
    assert.equal(byId.get('layers').querySelectorAll('.layer').filter((r) => !r.hidden).length, 1);
    assert.equal(heads.filter((h) => !h.hidden).length, 1);
    assert.equal(heads.find((h) => !h.hidden).textContent, 'Pins');
    assert.ok(visB.textContent.includes('1 / 1'));

    // Click "All off" while filtered -> ONLY M2_PIN turns off; Metal 1 and Metal 2 remain ON!
    // Button text must NOT be mutated!
    noneBtn.click();
    assert.equal(allBtn.textContent, 'All on');
    assert.equal(noneBtn.textContent, 'All off');
    assert.equal(renderer.entryVis[0], true, 'unmatched Metal 1 must stay ON after scoped Hide All');
    assert.equal(renderer.entryVis[1], false, 'matched M2_PIN must turn OFF');
    assert.equal(renderer.entryVis[2], true, 'unmatched Metal 2 must stay ON after scoped Hide All');
    assert.equal(renderer.entryVis[3], false, 'disabled auto layer must stay OFF');

    // Click "All on" while filtered -> ONLY M2_PIN turns back ON; disabled auto layer stays OFF
    allBtn.click();
    assert.equal(renderer.entryVis[1], true);
    assert.equal(renderer.entryVis[3], false);

    // Search with no match -> shows empty state; Esc clears search and stops propagation
    panel.setSearch('nonexistent_xyz');
    const emptyEl = layersDiv.querySelector('.layer-search-empty');
    assert.equal(emptyEl.hidden, false);
    let stopped = false;
    searchInput.onkeydown({ key: 'Escape', preventDefault() {}, stopPropagation() { stopped = true; } });
    assert.equal(stopped, true, 'Escape in layerSearch must stop propagation so canvas does not deselect');
    assert.equal(panel.getSearch(), '');
    assert.equal(emptyEl.hidden, true);
    assert.equal(visB.textContent, '3 / 4');

    // Empty search: Hide All now hides ALL enabled layers
    noneBtn.click();
    assert.deepEqual(renderer.entryVis, [false, false, false, false]);
  });
});

test('Feature 5 UI: Font Settings popover, live updates, outside-click & Esc close, Reset defaults, and localStorage persistence', (t) => {
  withMockDom(t, ({ makeEl, storageMap }) => {
    const container = makeEl('div', 'displayFilter');
    const applied = [];
    const renderer = {
      scene: { readonlyGds: false },
      fixedTextSize: false,
      textSettings: createTextSettings(),
      setFixedTextSize(v) { this.fixedTextSize = v; },
      setTextSettings(s) { this.textSettings = normalizeTextSettings(s); applied.push({ ...this.textSettings }); }
    };
    const changedEvents = [];
    const ctrl = createDisplayFilterController({
      container,
      renderer,
      onTextSettingsChange: (next, prev) => changedEvents.push({ next, prev })
    });

    const fontBtn = globalThis.document.getElementById('displayFilterTextFont');
    assert.ok(fontBtn, 'Font settings button must exist in Display Filter Text row');
    assert.equal(fontBtn.textContent, 'Aa');

    // Open popover
    fontBtn.click();
    const pop = globalThis.document.getElementById('textFontPopover');
    assert.ok(pop && !pop.hidden, 'clicking Aa must open text font popover');

    // Switch to Stick font -> live renderer update + persistence
    const stickRadio = globalThis.document.getElementById('textFontMode_stick');
    stickRadio.checked = true;
    stickRadio.onchange();
    assert.equal(ctrl.textSettings.fontMode, 'stick');
    assert.equal(renderer.textSettings.fontMode, 'stick');
    assert.equal(JSON.parse(storageMap.get(TEXT_SETTINGS_KEY)).fontMode, 'stick');
    assert.equal(changedEvents.length, 1);

    // Adjust default physical height & fixed size px
    const defInput = globalThis.document.getElementById('textDefaultSizeUm');
    defInput.value = '2.5';
    defInput.oninput();
    const fixInput = globalThis.document.getElementById('textFixedSizePx');
    fixInput.value = '14';
    fixInput.oninput();
    assert.equal(ctrl.textSettings.defaultSizeUm, 2.5);
    assert.equal(ctrl.textSettings.fixedSizePx, 14);
    assert.equal(renderer.textSettings.defaultSizeUm, 2.5);
    assert.equal(renderer.textSettings.fixedSizePx, 14);

    // Escape closes popover
    assert.equal(ctrl.handleEscape(), true);
    assert.equal(pop.hidden, true);
    assert.equal(ctrl.handleEscape(), false);

    // Reopen and close via outside click
    fontBtn.click();
    assert.equal(pop.hidden, false);
    globalThis.document.dispatch('pointerdown', { target: makeEl('div') });
    assert.equal(pop.hidden, true);

    // Reload controller from persisted storage -> restores stick / 2.5 um / 14 px
    const renderer2 = { scene: { readonlyGds: false }, setTextSettings(s) { this.textSettings = s; } };
    const ctrl2 = createDisplayFilterController({ container: makeEl('div'), renderer: renderer2 });
    assert.equal(ctrl2.textSettings.fontMode, 'stick');
    assert.equal(ctrl2.textSettings.defaultSizeUm, 2.5);
    assert.equal(ctrl2.textSettings.fixedSizePx, 14);

    // Reset defaults restores mono / 1 um / 11 px
    ctrl2.openTextFontPopover();
    globalThis.document.getElementById('textFontReset').click();
    assert.deepEqual(ctrl2.textSettings, {
      fontMode: 'mono',
      customFont: '',
      defaultSizeUm: DEFAULT_TEXT_SIZE_UM,
      fixedSizePx: DEFAULT_TEXT_SIZE_PX
    });
  });
});

test('Review T-R2 + T-R4: rgbaSnapshot drawTextOrigins:false & boot.js preload topological order', () => {
  // T-R2: rgbaSnapshot suppresses pass.text and drops text-only passes when drawTextOrigins:false,
  // while keeping shape passes and objectFilter.text=true intact (default preserves backward compat).
  const p = { entry: 0, layers: [0], text: { color: 0x112233, visible: true }, fill: 0xff0000, frame: null, cross: null, width: 1, opacity: 1 };
  const res = { patterns: [], lines: [], entries: [{ disabled: false }], passes: [{ ...p, shapes: true, texts: false }, { ...p, shapes: false, texts: true }] };
  const scene = { layers: [{ ld: [1, 0] }] };
  const filter = { shapes: true, text: true, pins: true, cells: 'full', externalGds: 'full', rulers: true, assertions: true };

  const withOrigins = rgbaSnapshot(scene, res, [true], 1, 0, [0, 0, 0], filter, null);
  assert.equal(withOrigins.passes.length, 2);
  assert.deepEqual(withOrigins.passes[1].text, [0x11, 0x22, 0x33]);

  const noOrigins = rgbaSnapshot(scene, res, [true], 1, 0, [0, 0, 0], filter, null, { drawTextOrigins: false });
  assert.equal(noOrigins.passes.length, 1, 'text-only pass must be omitted when drawTextOrigins=false');
  assert.equal(noOrigins.passes[0].text, null);
  assert.equal(noOrigins.objectFilter.text, true, 'objectFilter.text remains true for overlay/pick');

  // T-R4: Every static relative import inside viewer/ui/boot.js preload list must precede its importer.
  const uiDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../ui');
  const bootSrc = fs.readFileSync(path.join(uiDir, 'boot.js'), 'utf8');
  const match = bootSrc.match(/for\s*\(\s*const path of\s*\[([\s\S]*?)\]\s*\)/);
  assert.ok(match, 'boot.js preload array not found');
  const order = [...match[1].matchAll(/'([^']+)'/g)].map((m) => m[1]);
  assert.ok(order.length > 20);
  const indexOfMod = new Map(order.map((p, i) => [p, i]));
  assert.ok(indexOfMod.get('render/grid') < indexOfMod.get('render/text-layout'));
  assert.ok(indexOfMod.get('render/stick-font') < indexOfMod.get('render/text-layout'));
  assert.ok(indexOfMod.get('render/text-layout') < indexOfMod.get('render/display-filter'));

  for (const mod of order) {
    const filePath = path.join(uiDir, mod + '.js');
    const src = fs.readFileSync(filePath, 'utf8');
    const importRe = /(?:^|\n)\s*import\s+(?:[\s\S]*?\s+from\s+)?['"](\.[^'"]+)['"]/g;
    for (const im of src.matchAll(importRe)) {
      const rel = im[1];
      const resolved = path.relative(uiDir, path.resolve(path.dirname(filePath), rel)).replace(/\\/g, '/').replace(/\.js$/, '');
      if (indexOfMod.has(resolved)) {
        assert.ok(
          indexOfMod.get(resolved) < indexOfMod.get(mod),
          `boot.js topological inversion: '${mod}' imports '${resolved}' before it is preloaded`
        );
      }
    }
  }
});

test('Review T-R5 + T-R6 + T-R7: tooSmall pick guard, collect pre-filter, fg-first quota, exact dimAlphaMul, hlInst bright, and vector cue preservation', (t) => {
  withMockDom(t, () => {
    const painted = [];
    const mockCtx = {
      font: '',
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 1,
      globalAlpha: 1,
      textAlign: 'left',
      textBaseline: 'bottom',
      setTransform() {},
      clearRect() {},
      save() {},
      restore() {},
      beginPath() {},
      moveTo() {},
      lineTo() {},
      stroke() {},
      fillRect() {},
      strokeRect() {},
      setLineDash() {},
      translate() {},
      rotate() {},
      scale() {},
      measureText: (s) => ({ width: String(s || '').length * 7 }),
      fillText(str) {
        painted.push({ text: str, color: this.fillStyle });
      }
    };
    const r = Object.create(Renderer.prototype);
    r.ctx = mockCtx;
    r.cv = { clientWidth: 800, clientHeight: 600, width: 800, height: 600, style: {} };
    r.ov = { clientWidth: 800, clientHeight: 600, width: 800, height: 600 };
    r.vis = [true, true];
    r.textVis = [true, true];
    r.textPickVis = [true, true];
    r.entryVis = [true, true];
    r.tick = 0;
    r.fixedTextSize = false;
    r.textSettings = createTextSettings();
    r.dimSettings = { onSelect: true, onInPlace: true, mode: 'both', strength: 0.72 };
    r.objectFilter = null;
    r.sel = null;
    r.lineHl = null;
    r.context = null;
    r.marks = [];
    r.findings = [];
    r.rulerState = null;
    r.maxDepth = null;
    r.root = null;
    r.rgbaTexts = null;
    r.rgbaTextsTruncated = false;
    r.rgbaTextsScope = '';
    r.textsTruncated = false;
    r.load = () => {};
    r.release = () => {};
    r.dropHighlight = () => {};
    r.stylesChanged = () => {};
    r.blinkClock = () => {};
    r.frame = () => {};
    r.fit = () => {};
    r.drawOverlayOnly = () => {};
    r.highlightChanged = () => {};

    // T-R5 (a): tooSmall (< 2px) texts must NEVER hijack vector or RGBA picking!
    const pickScene = {
      dbuUm: '1/1000', // 1 dbu = 0.001 um -> 1 um default = 1000 dbu
      layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
      roots: [0],
      structs: [
        {
          node: 0,
          name: 'TOP',
          bbox: [0, 0, 100000, 100000],
          layers: [],
          texts: [[0, 100, 100, 'TINY_DEFAULT', 0, null]],
          refs: []
        }
      ]
    };
    const pdk = {
      format: FORMAT,
      base: 'dark',
      layers: [
        { id: 'l1', source: { ld: [1, 0] }, color: '#ff0000' },
        { id: 'l2', source: { ld: [2, 0] }, color: '#00ff00', visible: false }
      ]
    };
    const res = resolve({ files: [{ level: 'pdk', name: 'p.json', doc: pdk }], scene: pickScene });
    r.setScene(pickScene, true);
    r.setStyles(res);
    // At scale = 0.001 px/dbu -> 1000 dbu * 0.001 = 1px < 2px (tooSmall = true)
    assert.equal(r.hitTestVectorText(pickScene.structs[0], pickScene.structs[0].texts[0], IDENT, 100, 100, 0.001, 4), false);
    // At scale = 0.005 px/dbu -> 1000 dbu * 0.005 = 5px >= 2px (hittable!)
    assert.equal(r.hitTestVectorText(pickScene.structs[0], pickScene.structs[0].texts[0], IDENT, 100, 100, 0.005, 4), true);

    r.scene.rgbaMode = true;
    r.view = { cx: 100, cy: 100, s: 0.001 };
    r.rgbaTexts = [{ root: 0, node: 0, ordinal: '0', layer: [1, 0], text: 'TINY_RGBA', local: [100, 100], world: [100, 100], m: IDENT, attrs: null, path: [] }];
    assert.equal(r.pickRgbaTexts([95, 95, 105, 105]).length, 0, 'tooSmall RGBA text must not hijack click');
    r.view = { cx: 100, cy: 100, s: 0.005 };
    assert.equal(r.pickRgbaTexts([95, 95, 105, 105]).length, 1, 'visible RGBA text must pick normally');
    r.scene.rgbaMode = false;
    r.rgbaTexts = null;

    // T-R5 (b): collect() pre-filters hidden-layer & <2px small-text instances BEFORE 4000 quota!
    const refs = [];
    for (let i = 0; i < 4500; i++) {
      refs.push({ s: 1, m: [1, 0, 0, 1, (i % 90) * 100, Math.floor(i / 90) * 100], cols: 0, rows: 0 });
    }
    refs.push({ s: 2, m: [1, 0, 0, 1, 500, 500], cols: 0, rows: 0 });
    const quotaScene = {
      dbuUm: '1/1000',
      layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
      roots: [0],
      structs: [
        { node: 0, name: 'TOP', bbox: [0, 0, 20000, 20000], layers: [], texts: [], refs },
        {
          node: 1,
          name: 'TINY_OR_HIDDEN',
          bbox: [0, 0, 6000, 6000], // 6px at scale=0.001 so walk() visits inst() (not LOD-boxed)
          layers: [],
          texts: [
            [0, 10, 10, 'SMALL_1UM', 0, null], // 1 um = 1000 dbu -> 1px < 2px at scale=0.001
            [1, 10, 10, 'HIDDEN_BIG', 1, { mag: 50 }] // layer 1 is hidden!
          ],
          refs: []
        },
        {
          node: 2,
          name: 'BIG_VIS',
          bbox: [0, 0, 10000, 10000], // 10px at scale=0.001
          layers: [],
          texts: [[0, 10, 10, 'KEEP_BIG', 0, { mag: 20 }]], // 20 um = 20000 dbu -> 20px >= 2px!
          refs: []
        }
      ]
    };
    const quotaRes = resolve({ files: [{ level: 'pdk', name: 'p.json', doc: pdk }], scene: quotaScene });
    r.setScene(quotaScene, true);
    r.setStyles(quotaRes);
    r.view = { cx: 5000, cy: 5000, s: 0.001 };
    const collected = r.collect({ W: 800, H: 600, dpr: 1, v: { ...r.view } }, [0], null, null, true, null);
    assert.equal(collected.inst.get(1)?.length, 4500, 'all 4500 tiny/hidden instances must enter inst()');
    assert.equal(collected.texts.length, 1, '4500 tiny/hidden-layer instances must not consume collect() text quota');
    assert.equal(collected.texts[0][0], 2, 'only BIG_VIS instance must be collected');
    assert.equal(collected.textsTruncated, false, 'must not falsely flag textsTruncated');

    // T-R5 (c): In-place descend allocates 3000 draw quota to foreground f.texts FIRST,
    // while still painting background underneath foreground!
    const manyBgTexts = [];
    for (let i = 0; i < 3100; i++) manyBgTexts.push([0, 10 + (i % 500), 10 + Math.floor(i / 500), `BG_${i}`, i, null]);
    const fgBgScene = {
      dbuUm: '1/10',
      layers: [{ ld: [1, 0] }],
      roots: [0],
      structs: [
        { node: 0, name: 'OUTER', bbox: [0, 0, 600, 600], layers: [], texts: manyBgTexts, refs: [] },
        {
          node: 1,
          name: 'INNER',
          bbox: [0, 0, 600, 600],
          layers: [],
          texts: [
            [0, 50, 50, 'FG_0', 0, null],
            [0, 60, 50, 'FG_1', 1, null],
            [0, 70, 50, 'FG_2', 2, null]
          ],
          refs: []
        }
      ]
    };
    const fgBgRes = resolve({
      files: [{ level: 'pdk', name: 'p.json', doc: { format: FORMAT, base: 'dark', layers: [{ source: { ld: [1, 0] }, color: '#ff0000' }] } }],
      scene: fgBgScene
    });
    r.setScene(fgBgScene, true);
    r.setStyles(fgBgRes);
    r.view = { cx: 300, cy: 300, s: 1 };
    r.context = { path: [{ si: 0 }, { si: 0, ri: 0 }], si: 1, m: IDENT };
    painted.length = 0;
    r.drawOverlay({
      W: 800, H: 600, dpr: 1, v: { ...r.view },
      bg: '#111318', ink: '#8899aa', sel: '#e0115f',
      texts: [[1, IDENT, null]],
      bgTexts: [[0, IDENT, null]],
      frameBoxes: [], bgFrameBoxes: [], refBoxes: []
    });
    assert.equal(painted.length, 3000);
    // Last 3 painted items are foreground (painted on top of background), and ALL 3 foreground labels survived!
    assert.deepEqual(painted.slice(-3).map((p) => p.text), ['FG_0', 'FG_1', 'FG_2']);
    assert.equal(r.textsTruncated, true);

    // T-R7: In Vector mode, setRgbaTexts(null, false, '') must NOT clobber vector textsTruncated!
    const truncCb = [];
    r.onTextTruncateChange = (v) => truncCb.push(v);
    r.setRgbaTexts(null, false, '');
    assert.equal(r.textsTruncated, true, 'T-R7: clearing RGBA texts in vector mode must preserve vector truncation cue');
    assert.deepEqual(truncCb, []);

    // T-R6: Exact dimColor + dimAlphaMul match, marks-only does not dim, bgTexts strictly uses inPlaceDimMode,
    // and highlighted subcell instance (f.hlInst) stays full bright!
    const dimScene = {
      dbuUm: '1/10',
      layers: [{ ld: [1, 0] }],
      roots: [0],
      structs: [
        { node: 0, name: 'TOP', bbox: [0, 0, 500, 500], layers: [], texts: [[0, 10, 10, 'TOP_T', 0, null]], refs: [] },
        { node: 1, name: 'SUB', bbox: [0, 0, 100, 100], layers: [], texts: [[0, 10, 10, 'SUB_T', 0, null]], refs: [] }
      ]
    };
    const dimRes = resolve({
      files: [{ level: 'pdk', name: 'p.json', doc: { format: FORMAT, base: 'dark', layers: [{ source: { ld: [1, 0] }, color: '#ff0000' }] } }],
      scene: dimScene
    });
    r.setScene(dimScene, true);
    r.setStyles(dimRes);
    r.view = { cx: 150, cy: 150, s: 1 };
    r.context = null;
    r.sel = null;
    r.lineHl = null;

    // (1) marks alone must NOT dim texts
    r.marks = [[0, 0, 100, 100]];
    painted.length = 0;
    r.drawOverlay({
      W: 800, H: 600, dpr: 1, v: { ...r.view },
      bg: '#111318', ink: '#8899aa', sel: '#e0115f',
      texts: [[0, IDENT, null]], bgTexts: [], frameBoxes: [], bgFrameBoxes: [], refBoxes: []
    });
    assert.equal(painted[0].color, '#ff0000', 'T-R6: marks without sel/lineHl must not dim text');
    r.marks = [];

    // (2) exact dimColor + dimAlphaMul color parity AND f.hlInst bright vs sibling instance dimmed
    const mA = [1, 0, 0, 1, 50, 0];
    const mB = [1, 0, 0, 1, 200, 0];
    r.sel = { kind: 'inst', si: 1, m: mA };
    painted.length = 0;
    r.drawOverlay({
      W: 800, H: 600, dpr: 1, v: { ...r.view },
      bg: '#111318', ink: '#8899aa', sel: '#e0115f',
      texts: [[1, mA, null], [1, mB, null]],
      bgTexts: [],
      hlInst: new Map([[1, [mA]]]),
      frameBoxes: [], bgFrameBoxes: [], refBoxes: []
    });
    const bgInt = 0x111318;
    const rawDim = dimColor(0xff0000, bgInt, 3, 0.72);
    const alpha = dimAlphaMul(3, 0.72);
    const expectedDimHex = hex(
      (Math.round(((rawDim >> 16) & 255) * alpha + ((bgInt >> 16) & 255) * (1 - alpha)) << 16) |
      (Math.round(((rawDim >> 8) & 255) * alpha + ((bgInt >> 8) & 255) * (1 - alpha)) << 8) |
      Math.round((rawDim & 255) * alpha + (bgInt & 255) * (1 - alpha))
    );
    assert.equal(painted[0].color, '#ff0000', 'T-R6: text inside selected subcell instance (f.hlInst) must stay bright');
    assert.equal(painted[1].color, expectedDimHex, 'T-R6: dimmed text must include dimAlphaMul parity with main canvas');

    // (3) bgTexts obeys strictly inPlaceDimMode (NOT selectDimMode)
    r.dimSettings = { onSelect: true, onInPlace: false, mode: 'both', strength: 0.72 };
    r.context = { path: [{ si: 0 }, { si: 0, ri: 0 }], si: 1, m: mA };
    r.sel = { kind: 'el', si: 1, el: 99, m: mA };
    painted.length = 0;
    r.drawOverlay({
      W: 800, H: 600, dpr: 1, v: { ...r.view },
      bg: '#111318', ink: '#8899aa', sel: '#e0115f',
      texts: [[1, mA, null]],
      bgTexts: [[0, IDENT, null]],
      frameBoxes: [], bgFrameBoxes: [], refBoxes: []
    });
    assert.equal(painted.find((p) => p.text === 'TOP_T').color, '#ff0000', 'T-R6: bgTexts must stay undimmed when onInPlace=false');
    assert.equal(painted.find((p) => p.text === 'SUB_T').color, expectedDimHex, 'T-R6: fg texts still dim on selection');
  });
});

test('Review T-R8 + T-R9: Unnamed L/D two-number search precision, ignoreSearch setAll, and keepSearch reset', (t) => {
  withMockDom(t, ({ makeEl }) => {
    const layersDiv = makeEl('div', 'layers');
    const searchInput = makeEl('input', 'layerSearch');
    makeEl('button', 'layerSearchClear');
    makeEl('b', 'visible');
    makeEl('button', 'all');
    makeEl('button', 'none');
    makeEl('span', 'styleName');
    makeEl('div', 'provenance');

    // Real default resolve() on unnamed GDS layers: 17/0, 17/1, 17/7, 150/1, plus named M1_2 on 31/0
    const scene = {
      layers: [
        { ld: [17, 0] },
        { ld: [17, 1] },
        { ld: [17, 7] },
        { ld: [150, 1] },
        { ld: [31, 0], names: ['M1_2'] }
      ]
    };
    const res = resolve({ files: [], scene });
    const renderer = { scene, res, entryVis: res.entries.map((e) => !e.disabled && e.visible), syncVisibility() {} };
    const panel = layerPanel(renderer, () => {});
    panel.display(res, 'Default');

    const shownLds = () => layersDiv.querySelectorAll('.layer').filter((r) => !r.hidden).map((r) => r.dataset.ld);

    // T-R8: "17 1" matches ONLY 17/1 (never unnamed 17/0 or 17/7!)
    panel.setSearch('17 1');
    assert.deepEqual(shownLds(), ['17/1']);

    // T-R8: "17 7" matches ONLY 17/7
    panel.setSearch('17 7');
    assert.deepEqual(shownLds(), ['17/7']);

    // T-R8: "15 1" must NOT prefix-match 150/1
    panel.setSearch('15 1');
    assert.deepEqual(shownLds(), []);

    // T-R8: Real named layer "M1_2" still matches "1 2" fallback
    panel.setSearch('1 2');
    assert.deepEqual(shownLds(), ['31/0']);

    // T-R9: setAll(..., { ignoreSearch: true }) affects ALL enabled layers despite active search filter
    panel.setSearch('17 1');
    panel.setAll(false, { ignoreSearch: true });
    assert.deepEqual(renderer.entryVis, [false, false, false, false, false]);
    panel.setAll(true, { ignoreSearch: true });
    assert.deepEqual(renderer.entryVis, [true, true, true, true, true]);

    // T-R9: reset({ keepSearch: true }) preserves search across style switches, while reset() clears it
    panel.setSearch('17 7');
    panel.reset({ keepSearch: true });
    assert.equal(panel.getSearch(), '17 7');
    assert.equal(searchInput.value, '17 7');
    panel.display(res, 'Stipple');
    assert.deepEqual(shownLds(), ['17/7'], 'preserved search must immediately re-filter after style switch');

    panel.reset();
    assert.equal(panel.getSearch(), '');
    assert.equal(searchInput.value, '');
  });
});

test('Review T-R10 + T-R11: Stick OBB bounds cover all descenders/half-stroke across transforms, and popover reposition/clamp/collapse', (t) => {
  // T-R10: Verify EVERY stroke point (+ halfStroke round cap) of ALL 95 ASCII glyphs falls strictly inside Stick OBB!
  const stickCfg = normalizeTextSettings({ fontMode: 'stick' });
  const testStr = 'gjpqy$|_Q,()[]{}+09Az';
  for (const vAlign of ['top', 'middle', 'bottom']) {
    for (const hAlign of ['left', 'center', 'right']) {
      for (const [angle, reflect] of [[0, false], [90, false], [45, true], [180, true]]) {
        const pres = (vAlign === 'top' ? 0 : vAlign === 'middle' ? 4 : 8) | (hAlign === 'left' ? 0 : hAlign === 'center' ? 1 : 2);
        const spec = resolveTextRenderSpec({
          m: IDENT,
          lx: 0,
          ly: 0,
          text: testStr,
          attrs: { mag: 20, angle, reflect, presentation: pres },
          scale: 1,
          dbuUm: '1/1',
          fixedSize: false,
          textSettings: stickCfg
        });
        const obb = computeTextObb(spec, 100, 200);
        const { baseOffsetY, halfStroke } = stickVerticalMetrics(spec.fontPx, spec.vAlign);
        const totalW = measureStickTextWidth(testStr, spec.fontPx);
        const startX = spec.hAlign === 'center' ? -totalW / 2 : spec.hAlign === 'right' ? -totalW : 0;
        let curX = startX;
        for (const ch of testStr) {
          const [adv, strokes] = STICK_GLYPHS[ch];
          for (const poly of strokes) {
            for (let pi = 0; pi < poly.length; pi += 2) {
              const u = spec.offsetX + curX + poly[pi] * spec.fontPx;
              const v = spec.offsetY + baseOffsetY - poly[pi + 1] * spec.fontPx;
              assert.ok(u - halfStroke >= obb.u0 - 1e-6 && u + halfStroke <= obb.u1 + 1e-6, `u out of OBB for '${ch}'`);
              assert.ok(v - halfStroke >= obb.v0 - 1e-6 && v + halfStroke <= obb.v1 + 1e-6, `v out of OBB for '${ch}' (${vAlign})`);
            }
          }
          curX += adv * spec.fontPx;
        }
        // Check screen-space hit-test at the bottommost descender tip of 'g' (gy = -0.18) under rotation & reflection
        const uTip = spec.offsetX + startX + 0.3 * spec.fontPx;
        const vTip = spec.offsetY + baseOffsetY - (-0.18) * spec.fontPx;
        const vy = obb.reflect ? -vTip : vTip;
        const tipX = 100 + uTip * obb.cos - vy * obb.sin;
        const tipY = 200 + uTip * obb.sin + vy * obb.cos;
        assert.equal(hitTestTextObb(obb, tipX, tipY, 0), true, `descender tip must hit OBB (${vAlign}/${hAlign}/${angle}/${reflect})`);
        assert.equal(stickStrokeWidth(spec.fontPx) >= 1, true);
      }
    }
  }

  // T-R11: Popover step="any", unconditional clamp write-back on change & blur, reposition on Custom/resize, and close on collapse
  withMockDom(t, ({ makeEl }) => {
    const container = makeEl('div', 'displayFilter');
    const renderer = {
      scene: { readonlyGds: false },
      fixedTextSize: false,
      textSettings: createTextSettings(),
      setFixedTextSize(v) { this.fixedTextSize = v; },
      setTextSettings(s) { this.textSettings = normalizeTextSettings(s); }
    };
    const ctrl = createDisplayFilterController({ container, renderer });
    const fontBtn = globalThis.document.getElementById('displayFilterTextFont');
    fontBtn.getBoundingClientRect = () => ({ left: 1100, top: 760, right: 1140, bottom: 785, width: 40, height: 25 });
    fontBtn.click();

    const pop = globalThis.document.getElementById('textFontPopover');
    const customWrap = pop.querySelector('.tf-custom-wrap');
    pop.getBoundingClientRect = () => ({
      width: 256,
      height: customWrap.hidden ? 260 : 340
    });
    const defInput = globalThis.document.getElementById('textDefaultSizeUm');
    const fixInput = globalThis.document.getElementById('textFixedSizePx');
    assert.equal(defInput.step, 'any', 'T-R11: default height step must be "any" so default 1um passes HTML5 validation');

    // Unconditional write-back even when input stays focused and value already at boundary (1000 / 72)
    defInput.focus();
    defInput.value = '99999';
    defInput.onchange();
    assert.equal(defInput.value, '1000', 'clamped max must write back even when focused');
    defInput.value = '50000';
    defInput.onchange();
    assert.equal(defInput.value, '1000', 'repeated out-of-range input at boundary must still write back');
    defInput.value = '';
    defInput.onblur();
    assert.equal(defInput.value, '1000', 'blur on empty input restores current valid value');

    fixInput.focus();
    fixInput.value = '2';
    fixInput.onchange();
    assert.equal(fixInput.value, '6');
    fixInput.value = '999';
    fixInput.onblur();
    assert.equal(fixInput.value, '72');

    // Switching to Custom mode expands height -> syncFontPopoverUi re-positions inside viewport!
    const customRadio = globalThis.document.getElementById('textFontMode_custom');
    customRadio.checked = true;
    customRadio.onchange();
    const topAfterCustom = parseInt(pop.style.top, 10);
    assert.ok(topAfterCustom + 340 <= globalThis.window.innerHeight - 8, `popover must stay inside viewport after Custom expansion (top=${topAfterCustom})`);

    // Window resize re-positions open popover inside smaller viewport
    globalThis.window.innerHeight = 400;
    globalThis.window.dispatch('resize', {});
    const topAfterResize = parseInt(pop.style.top, 10);
    assert.ok(topAfterResize + 340 <= 400 - 8, `popover must re-clamp on window resize (top=${topAfterResize})`);

    // Collapsing Display Filter closes open popover
    ctrl.setExpanded(false);
    assert.equal(pop.hidden, true, 'collapsing Display Filter must close open font popover');
  });
});
