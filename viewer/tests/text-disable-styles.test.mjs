import { test } from 'node:test';
import assert from 'node:assert/strict';
import { decode as decodeBlock } from '../ui/render/lldb.js';
import {
  MIN_PHYSICAL_TEXT_PX,
  DEFAULT_TEXT_SIZE_PX,
  composeTextTransform,
  resolveTextRenderSpec,
  computeTextObb,
  hitTestTextObb,
  paintSelectedTextObb,
  textAttrsFromExact
} from '../ui/render/text-layout.js';
import { Renderer } from '../ui/render/renderer.js';
import { IDENT } from '../ui/render/geometry.js';
import { localPick } from '../ui/render/inspector.js';
import { pickLayersLocal, resolvePickedLayerRows, createLayerPickerController } from '../ui/render/layer-picker.js';
import { occurrence, pickRequest } from '../ui/render/queries.js';
import { createDisplayFilterController, createObjectFilter } from '../ui/render/display-filter.js';
import { snapshot as rgbaSnapshot } from '../ui/render/rgba.js';
import { validate, FORMAT } from '../ui/styles/validate.js';
import { resolve, BATCH1 } from '../ui/styles/resolve.js';
import { normalizeShortcutString } from '../ui/styles/shortcuts.js';
import { layerPanel } from '../ui/render/panels.js';
import {
  createLayerEditor,
  exportCurrentStylesDoc,
  buildUserStyleDoc
} from '../ui/render/layer-editor.js';
import {
  formatOpenProgress,
  isMemoryLimitDiagnostic,
  formatMemoryLimitMessage
} from '../ui/render/progressive.js';

function makeMockEl(tag = 'div', byId = null) {
  const classes = new Set();
  const attrs = new Map();
  const listeners = new Map();
  const node = {
    tagName: tag.toUpperCase(),
    _id: '',
    get id() {
      return this._id;
    },
    set id(v) {
      this._id = String(v);
      if (byId && this._id) byId.set(this._id, this);
    },
    get className() {
      return [...classes].join(' ');
    },
    set className(v) {
      classes.clear();
      for (const c of String(v || '').split(/\s+/).filter(Boolean)) classes.add(c);
    },
    classList: {
      add: (...cs) => cs.forEach((c) => classes.add(c)),
      remove: (...cs) => cs.forEach((c) => classes.delete(c)),
      toggle: (c, force) => {
        const on = force === undefined ? !classes.has(c) : !!force;
        if (on) classes.add(c);
        else classes.delete(c);
        return on;
      },
      contains: (c) => classes.has(c)
    },
    dataset: {},
    style: {},
    hidden: false,
    disabled: false,
    checked: false,
    value: '',
    title: '',
    textContent: '',
    scrollTop: 0,
    children: [],
    parentElement: null,
    append(...kids) {
      for (const k of kids) {
        if (k && typeof k === 'object') {
          k.parentElement = this;
          this.children.push(k);
        }
      }
    },
    replaceChildren(...kids) {
      this.children = [];
      this.append(...kids);
    },
    setAttribute(k, v) {
      attrs.set(k, String(v));
    },
    getAttribute(k) {
      return attrs.get(k) ?? null;
    },
    removeAttribute(k) {
      attrs.delete(k);
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    closest(sel) {
      let cur = this;
      while (cur) {
        if (sel.startsWith('.') && cur.classList.contains(sel.slice(1))) return cur;
        cur = cur.parentElement;
      }
      return null;
    },
    querySelector(sel) {
      for (const ch of this.children) {
        if (sel.startsWith('.') && ch.classList?.contains(sel.slice(1))) return ch;
        if (sel.startsWith('#') && ch.id === sel.slice(1)) return ch;
        if (ch.tagName?.toLowerCase() === sel.toLowerCase()) return ch;
        const nested = ch.querySelector?.(sel);
        if (nested) return nested;
      }
      return null;
    },
    querySelectorAll(sel) {
      const out = [];
      const walk = (n) => {
        for (const ch of n.children || []) {
          if (sel.startsWith('.') && ch.classList?.contains(sel.slice(1))) out.push(ch);
          else if (ch.tagName?.toLowerCase() === sel.toLowerCase()) out.push(ch);
          walk(ch);
        }
      };
      walk(this);
      return out;
    },
    getContext() {
      return {
        fillStyle: '',
        strokeStyle: '',
        globalAlpha: 1,
        lineWidth: 1,
        font: '',
        textAlign: 'left',
        textBaseline: 'bottom',
        save() {},
        restore() {},
        setTransform() {},
        clearRect() {},
        fillRect() {},
        strokeRect() {},
        beginPath() {},
        moveTo() {},
        lineTo() {},
        closePath() {},
        stroke() {},
        fillText() {},
        setLineDash() {},
        translate() {},
        rotate() {},
        scale() {},
        measureText: (s) => ({ width: String(s).length * 7 })
      };
    },
    click() {
      if (!this.disabled) this.onclick?.({ stopPropagation() {}, preventDefault() {} });
    }
  };
  return node;
}

function withMockDom(t, fn) {
  const byId = new Map();
  const storage = new Map();
  const origDoc = globalThis.document;
  const origLS = globalThis.localStorage;
  const origWin = globalThis.window;
  const origRaf = globalThis.requestAnimationFrame;
  globalThis.document = {
    documentElement: { lang: 'en' },
    createElement: (tag) => makeMockEl(tag, byId),
    createElementNS: (_ns, tag) => makeMockEl(tag, byId),
    getElementById: (id) => byId.get(id) ?? null,
    querySelector: () => null,
    addEventListener() {}
  };
  globalThis.localStorage = {
    getItem: (k) => (storage.has(k) ? storage.get(k) : null),
    setItem: (k, v) => storage.set(k, String(v)),
    removeItem: (k) => storage.delete(k)
  };
  globalThis.window = { devicePixelRatio: 1 };
  globalThis.requestAnimationFrame = () => 0;
  t.after(() => {
    globalThis.document = origDoc;
    globalThis.localStorage = origLS;
    globalThis.window = origWin;
    globalThis.requestAnimationFrame = origRaf;
  });
  return fn({ byId, storage, makeEl: (tag, id) => {
    const e = makeMockEl(tag, byId);
    if (id) e.id = id;
    return e;
  } });
}

function encodeVarint(n) {
  const out = [];
  let v = n >>> 0;
  while (v >= 0x80) {
    out.push((v & 0x7f) | 0x80);
    v >>>= 7;
  }
  out.push(v);
  return out;
}

function buildTextVectorFrame({ ordinals, xy, strings, attrs = null }) {
  const count = ordinals.length;
  const enc = new TextEncoder();
  const strChunks = strings.map((s) => {
    const sb = enc.encode(s);
    return { lenBytes: encodeVarint(sb.length), sb };
  });
  const strLen = strChunks.reduce((a, c) => a + c.lenBytes.length + c.sb.length, 0);
  const attrLen = attrs ? 4 + count * 20 : 0;
  const payloadLen = count * 8 + count * 8 + strLen + attrLen;
  const buf = new ArrayBuffer(56 + payloadLen);
  const dv = new DataView(buf);
  const u8 = new Uint8Array(buf);
  dv.setUint32(0, 0x42444c4c, true); // LLDB
  dv.setUint32(4, 1, true); // version
  dv.setBigUint64(8, 1n, true); // revision
  dv.setBigUint64(16, 1n, true); // view
  dv.setUint16(24, 1, true); // layer
  dv.setUint16(26, 0, true); // datatype
  dv.setUint32(28, 0, true); // group
  dv.setUint32(32, payloadLen, true); // payload len
  u8[36] = 0; // family: vectors
  u8[37] = 3; // kind: Text
  u8[38] = 0; // encoding
  u8[39] = 0;
  dv.setUint32(40, 0, true); // node
  dv.setUint32(44, 0, true); // page
  dv.setUint32(48, count, true); // count
  dv.setUint32(52, 0, true); // reserved
  let off = 56;
  for (const ord of ordinals) {
    dv.setBigUint64(off, BigInt(ord), true);
    off += 8;
  }
  for (const [x, y] of xy) {
    dv.setInt32(off, x, true);
    dv.setInt32(off + 4, y, true);
    off += 8;
  }
  for (const { lenBytes, sb } of strChunks) {
    u8.set(lenBytes, off);
    off += lenBytes.length;
    u8.set(sb, off);
    off += sb.length;
  }
  if (attrs) {
    u8.set([0x54, 0x58, 0x41, 0x31], off); // "TXA1"
    off += 4;
    for (const a of attrs) {
      let flags = 0;
      if (a?.mag != null) flags |= 1;
      if (a?.angle != null) flags |= 2;
      if (a?.presentation != null) flags |= 4;
      if (a?.reflect) flags |= 8;
      if (a?.absMag) flags |= 16;
      if (a?.absAngle) flags |= 32;
      dv.setUint16(off, flags, true);
      dv.setUint16(off + 2, a?.presentation ?? 0, true);
      dv.setFloat64(off + 4, a?.mag ?? 0, true);
      dv.setFloat64(off + 12, a?.angle ?? 0, true);
      off += 20;
    }
  }
  return u8;
}

test('LLDB decodes trailing TXA1 text attributes and keeps plain texts zero-overhead', () => {
  const dec = new TextDecoder();
  const plain = decodeBlock(
    buildTextVectorFrame({ ordinals: [5], xy: [[100, 200]], strings: ['VDD'] })
  );
  assert.equal(plain.kind, 3);
  assert.deepEqual(plain.labels.map((b) => dec.decode(b)), ['VDD']);
  assert.equal(plain.textAttrs, null);

  const styled = decodeBlock(
    buildTextVectorFrame({
      ordinals: [10, 11],
      xy: [[0, 0], [500, 600]],
      strings: ['CLK', 'PLAIN'],
      attrs: [
        { presentation: 0b0101, reflect: true, absMag: false, absAngle: true, mag: 2.5, angle: 90 },
        null
      ]
    })
  );
  assert.deepEqual(styled.labels.map((b) => dec.decode(b)), ['CLK', 'PLAIN']);
  assert.equal(styled.textAttrs.length, 2);
  assert.deepEqual(styled.textAttrs[0], {
    presentation: 5,
    reflect: true,
    absMag: false,
    absAngle: true,
    mag: 2.5,
    angle: 90
  });
  assert.equal(styled.textAttrs[1], null);
});

test('Text layout: physical mag scaling, <4px cross degradation, style size/unit/font, Fixed Size override, and OBB hit-testing', () => {
  // 1) Parent 90 deg rotation + own 45 deg angle + mag = 2 um at dbu = 0.001 um (2000 dbu)
  const rot90 = [0, 1, -1, 0, 1000, 2000];
  const comp = composeTextTransform(
    rot90,
    100,
    50,
    { mag: 2, angle: 45, reflect: false, absMag: false, absAngle: false },
    { num: '1', den: '1000' }
  );
  assert.deepEqual([comp.wx, comp.wy], [950, 2100]);
  assert.equal(Math.round(comp.angleDeg), 135);
  assert.equal(comp.heightDbu, 2000);

  // 2) Physical scaling + < 4px crossOnly degradation
  const specSmall = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'TINY',
    attrs: { mag: 1, angle: 0 },
    scale: 0.002, // 1000 dbu * 0.002 = 2px < MIN_PHYSICAL_TEXT_PX (4)
    dbuUm: { num: '1', den: '1000' },
    fixedSize: false
  });
  assert.equal(specSmall.isPhysical, true);
  assert.ok(specSmall.fontPx < MIN_PHYSICAL_TEXT_PX);
  assert.equal(specSmall.crossOnly, true);

  // 3) Style text size in um & px + custom font when element has no mag
  const specStyleUm = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'STYLED',
    attrs: null,
    style: { size: 5, unit: 'um', font: 'Georgia, serif' },
    scale: 0.004, // 5000 dbu * 0.004 = 20px
    dbuUm: { num: '1', den: '1000' },
    fixedSize: false
  });
  assert.equal(specStyleUm.fontPx, 20);
  assert.equal(specStyleUm.fontFamily, 'Georgia, serif');
  assert.equal(specStyleUm.crossOnly, false);

  // 4) Fixed Size global override forces default px size, 0 deg angle, no mirror, left/bottom align
  const specFixed = resolveTextRenderSpec({
    m: rot90,
    lx: 0,
    ly: 0,
    text: 'ROTATED',
    attrs: { mag: 0.01, angle: 90, reflect: true, presentation: 0b0110 },
    scale: 0.001,
    dbuUm: { num: '1', den: '1000' },
    fixedSize: true
  });
  assert.equal(specFixed.fontPx, DEFAULT_TEXT_SIZE_PX);
  assert.equal(specFixed.angleRad, 0);
  assert.equal(specFixed.reflect, false);
  assert.equal(specFixed.hAlign, 'left');
  assert.equal(specFixed.vAlign, 'bottom');
  assert.equal(specFixed.crossOnly, false);

  // 5) OBB hit-test for rotated 90 deg label: click along the vertical body hits, click to the right misses
  const spec90 = resolveTextRenderSpec({
    m: IDENT,
    lx: 0,
    ly: 0,
    text: 'VERTICAL_LABEL',
    attrs: { mag: 20, angle: 90, presentation: 0b1000 }, // bottom-left, 20px tall at scale 0.001
    scale: 0.001,
    dbuUm: { num: '1', den: '1000' }
  });
  const obb90 = computeTextObb(spec90, 100, 200, (s, px) => s.length * px * 0.6);
  // World +X rotated +90 deg goes UP on screen (canvas Y decreases), so text body lies at y < 200.
  assert.equal(hitTestTextObb(obb90, 92, 130, 3), true, 'clicking body of 90 deg label must hit OBB');
  assert.equal(hitTestTextObb(obb90, 180, 195, 3), false, 'clicking horizontal empty space must miss 90 deg OBB');

  // 6) Exact Real8 decode helper for backend `exact` text elements (GDS Real8 for 2.0 = 0x41 20 00...)
  const attrsFromEx = textAttrsFromExact({
    presentation: 5,
    transform: {
      flags: 0x8002,
      mag: [0x41, 0x20, 0, 0, 0, 0, 0, 0],
      angle: [0x42, 0x5a, 0, 0, 0, 0, 0, 0] // 90.0 = 0x5a * 16^(2-1) / 16 = 90
    }
  });
  assert.equal(attrsFromEx.presentation, 5);
  assert.equal(attrsFromEx.reflect, true);
  assert.equal(attrsFromEx.absAngle, true);
  assert.equal(attrsFromEx.mag, 2);
  assert.equal(attrsFromEx.angle, 90);
});

test('Vector & RGBA OBB text picking, selection OBB highlight, and hidden/disabled rejection', (t) => {
  withMockDom(t, () => {
    const strokes = [];
    const cv = { clientWidth: 800, clientHeight: 600, width: 800, height: 600, style: {}, getContext: () => ({}) };
    const ov = {
      clientWidth: 800,
      clientHeight: 600,
      width: 800,
      height: 600,
      getContext: () => ({
        setTransform() {},
        clearRect() {},
        save() {},
        restore() {},
        setLineDash() {},
        beginPath() {
          strokes.push([]);
        },
        moveTo(x, y) {
          strokes.at(-1)?.push(['M', x, y]);
        },
        lineTo(x, y) {
          strokes.at(-1)?.push(['L', x, y]);
        },
        closePath() {
          strokes.at(-1)?.push(['Z']);
        },
        stroke() {},
        fillText() {},
        strokeRect() {},
        fillRect() {},
        measureText: (s) => ({ width: String(s).length * 8 })
      })
    };
    const r = new Renderer(cv, ov);
    r.view = { cx: 0, cy: 0, s: 1 };
    const scene = {
      roots: [0],
      ids: ['top'],
      layers: [{ ld: [1, 0], names: ['M1'] }],
      vectorScopeComplete: true,
      structs: [
        {
          node: 0,
          name: 'TOP',
          bbox: [0, 0, 10, 10], // Tiny cell bbox; text body extends to x = +120!
          layers: [],
          refs: [],
          texts: [[0, 0, 0, 'LONG_TEXT_LABEL', 7, { mag: 16, angle: 0, presentation: 0b1000 }]]
        }
      ],
      dbuUm: { num: '1', den: '1' }
    };
    const res = resolve({
      files: [{ level: 'pdk', name: 'pdk', doc: { format: FORMAT, layers: [{ source: { ld: [1, 0] }, color: '#00ff00' }] } }],
      scene
    });
    r.scene = scene;
    r.res = res;
    r.entryVis = [true];
    r.vis = [true];

    // Click at world (60, 8) — far away from registration origin (0, 0) and outside cell bbox [0, 0, 10, 10]!
    const lp = localPick(r, 0, [58, 6, 62, 10], 'through');
    assert.equal(lp.hits.length, 1, 'localPick must hit visible text OBB even outside cell bbox');
    assert.equal(lp.hits[0].kind, 'text');
    assert.equal(lp.hits[0].ordinal, 7);
    assert.equal(lp.hits[0].text, 'LONG_TEXT_LABEL');

    // Interactive pickLayersLocal also hits the text OBB
    const pickedLayers = pickLayersLocal(r, [0], [58, 6, 62, 10]);
    assert.deepEqual(pickedLayers, [[1, 0]]);

    // Hidden by Text object filter must NOT hit
    r.objectFilter = createObjectFilter({ text: false });
    assert.equal(localPick(r, 0, [58, 6, 62, 10], 'through').hits.length, 0);
    assert.deepEqual(pickLayersLocal(r, [0], [58, 6, 62, 10]), []);
    r.objectFilter = createObjectFilter({ text: true });

    // Disabled layer must NOT hit
    res.entries[0].disabled = true;
    r.entryVis = [false];
    r.vis = [false];
    assert.equal(localPick(r, 0, [58, 6, 62, 10], 'through').hits.length, 0);
    assert.deepEqual(pickLayersLocal(r, [0], [58, 6, 62, 10]), []);

    // Re-enable and test RGBA viewport text OBB picking + selection OBB rendering
    res.entries[0].disabled = false;
    r.entryVis = [true];
    r.vis = [true];
    scene.rgbaMode = true;
    r.rgbaTexts = [
      {
        root: 0,
        node: 0,
        ordinal: '99',
        layer: [1, 0],
        text: 'RGBA_OVERLAY_LBL',
        local: [0, 0],
        world: [0, 0],
        m: IDENT,
        attrs: { mag: 16, angle: 0, presentation: 0b1000, reflect: false, absMag: false, absAngle: false },
        path: []
      }
    ];
    const rgbaHits = r.pickRgbaTexts([65, 5, 69, 9], 'through');
    assert.equal(rgbaHits.length, 1);
    assert.equal(rgbaHits[0].ordinal, '99');
    assert.equal(rgbaHits[0].text, 'RGBA_OVERLAY_LBL');

    // Selection highlight draws closed 4-corner OBB polygon + registration cross
    strokes.length = 0;
    const obb = computeTextObb(
      resolveTextRenderSpec({ m: IDENT, lx: 0, ly: 0, text: 'RGBA_OVERLAY_LBL', attrs: rgbaHits[0].attrs, scale: 1, dbuUm: { num: '1', den: '1' } }),
      400,
      300
    );
    paintSelectedTextObb(ov.getContext('2d'), obb, '#e0115f', 2);
    assert.equal(strokes.length, 2, 'paintSelectedTextObb must draw OBB polygon and registration cross');
    assert.ok(strokes[0].some((cmd) => cmd[0] === 'Z'), 'OBB polygon path must be closed');
  });
});

test('Display Filter Fixed Size toggle disables when Text is off and persists preference (skipped in embed)', (t) => {
  withMockDom(t, ({ storage, makeEl }) => {
    const container = makeEl('div', 'displayFilter');
    const renderer = { scene: { readonlyGds: false }, fixedTextSize: false, setFixedTextSize(v) { this.fixedTextSize = v; } };
    const saved = [];
    const ctrl = createDisplayFilterController({
      container,
      renderer,
      embedded: false,
      onTextFixedSizeChange: (v) => saved.push(v)
    });
    assert.equal(ctrl.textFixedSize, false);
    const fixedBtn = container.querySelector('#displayFilterTextFixed');
    assert.ok(fixedBtn, 'Text row must include Fixed Size toggle button');
    assert.equal(fixedBtn.disabled, false);

    fixedBtn.click();
    assert.equal(ctrl.textFixedSize, true);
    assert.equal(renderer.fixedTextSize, true);
    assert.deepEqual(saved, [true]);
    assert.equal(storage.get('laylark.viewer.textFixedSize.v1'), 'true');

    // Turning Text off disables Fixed Size button without losing preference
    ctrl.apply({ text: false });
    assert.equal(fixedBtn.disabled, true);
    assert.equal(ctrl.textFixedSize, true);
    ctrl.apply({ text: true });
    assert.equal(fixedBtn.disabled, false);
    assert.equal(fixedBtn.getAttribute('aria-pressed'), 'true');

    // Embedded mode never reads or writes storage
    storage.clear();
    const embedContainer = makeEl('div');
    const embedCtrl = createDisplayFilterController({
      container: embedContainer,
      renderer: { scene: { readonlyGds: false } },
      embedded: true
    });
    embedCtrl.setTextFixedSize(true);
    assert.equal(storage.size, 0);
  });
});

test('Layer disabled mechanism, style shortcuts validation/inheritance/reset, and lossless style export roundtrip', async (t) => {
  await withMockDom(t, async ({ makeEl }) => {
    // 1) Schema validation for disabled and shortcut
    assert.equal(normalizeShortcutString('shift+q'), 'Shift+Q');
    assert.equal(normalizeShortcutString('Ctrl+Q'), null);
    assert.equal(normalizeShortcutString('Alt+Shift+f3'), 'Alt+Shift+F3');

    const vBad = validate(
      {
        format: FORMAT,
        layers: [
          { source: { ld: [1, 0] }, color: '#ff0000', disabled: 'yes' },
          { source: { ld: [2, 0] }, color: '#00ff00', shortcut: 'Ctrl+A' },
          { source: { ld: [3, 0] }, color: '#0000ff', shortcut: 'F' }, // builtin conflict -> W7
          { source: { ld: [4, 0] }, color: '#ffff00', shortcut: 'Q' },
          { source: { ld: [5, 0] }, color: '#ff00ff', shortcut: 'q' } // duplicate -> W7
        ]
      },
      'pdk'
    );
    assert.equal(vBad.ok, false);
    const codes = vBad.problems.map((p) => `${p.code} ${p.pointer}`);
    assert.ok(codes.includes('S3 /layers/0/disabled'));
    assert.ok(codes.includes('S3 /layers/1/shortcut'));
    assert.ok(codes.includes('W7 /layers/2/shortcut'));
    assert.ok(codes.includes('W7 /layers/4/shortcut'));

    // 2) Resolve + BATCH1 text_size + disabled + shortcut + auto:L/D default disabled
    assert.ok(BATCH1.has('text_size'));
    const scene = {
      layers: [
        { ld: [1, 0], names: ['M1'] },
        { ld: [2, 0], names: ['M2'] },
        { ld: [99, 0], names: ['AUX'] }
      ]
    };
    const pdkDoc = {
      format: FORMAT,
      title: 'Test PDK',
      base: 'dark',
      layers: [
        {
          source: { ld: [1, 0] },
          name: 'Metal 1',
          fill: '#cc4422',
          frame: '#ff6644',
          pattern: 'left_hatched',
          opacity: 0.75,
          line: 'dashed',
          width: 2,
          dash_scale: false,
          cross: true,
          shortcut: 'Q',
          text: { color: '#ffeeaa', size: 14, unit: 'px', font: 'monospace', visible: true }
        },
        {
          source: { ld: [2, 0] },
          name: 'Metal 2',
          color: '#2288cc',
          disabled: true,
          shortcut: 'W',
          text: { size: 1.5, unit: 'um', visible: false }
        }
      ]
    };
    assert.deepEqual(validate(pdkDoc, 'pdk').problems, []);
    const baseRes = resolve({ files: [{ level: 'pdk', name: 'pdk.json', doc: pdkDoc }], scene });
    assert.equal(baseRes.entries[0].disabled, false);
    assert.equal(baseRes.entries[0].shortcut, 'Q');
    assert.equal(baseRes.entries[1].disabled, true);
    assert.equal(baseRes.entries[1].shortcut, 'W');
    assert.equal(baseRes.entries[2].id, 'auto:99/0');
    assert.equal(baseRes.entries[2].disabled, true);
    assert.equal(baseRes.entries[2].visible, false);
    assert.equal(baseRes.layers[0].text.size, 14);
    assert.equal(baseRes.layers[0].text.unit, 'px');
    assert.equal(baseRes.layers[0].text.font, 'monospace');
    assert.equal(baseRes.layers[1].pickable, false);

    // 3) RGBA snapshot omits disabled layers completely
    const rgbaSnap = rgbaSnapshot(scene, baseRes, [true, true, true], 1, 0, [0, 0, 0]);
    assert.equal(rgbaSnap.passes.length, 1, 'disabled layers must be omitted from RGBA passes');
    assert.deepEqual(rgbaSnap.passes[0].layers, [[1, 0]]);

    // 4) Layer panel enforces disabled: checkbox/S disabled, Shift+A skips disabled, toggleByLd skips disabled
    makeEl('div', 'layers');
    makeEl('b', 'visible');
    makeEl('button', 'all');
    makeEl('button', 'none');
    makeEl('span', 'styleName');
    makeEl('div', 'provenance');
    let curRes = baseRes;
    const renderer = {
      scene,
      res: curRes,
      entryVis: [true, false, false],
      vis: [true, false, false],
      syncVisibility() {
        this.vis = this.res.layers.map((_, li) =>
          this.res.passes.some((p) => p.shapes && !this.res.entries[p.entry].disabled && this.entryVis[p.entry] && p.layers.includes(li))
        );
      }
    };
    let menuItems = null;
    const savedFiles = [];
    const ui = { menu: { open: (items) => { menuItems = items; } } };
    const session = {
      desktop: true,
      saveSetting() {},
      saveStyleFile: async (name, content) => {
        savedFiles.push({ name, content });
        return '/saved/' + name;
      }
    };
    let panel;
    const editor = createLayerEditor({
      ui,
      session,
      getScene: () => scene,
      getResolved: () => curRes,
      getBaseResolved: () => baseRes,
      getEntryVis: () => renderer.entryVis,
      onStyleChange: () => {
        const uFile = editor.userStyleFile(scene, baseRes);
        curRes = resolve({
          files: uFile ? [{ level: 'pdk', name: 'pdk.json', doc: pdkDoc }, uFile] : [{ level: 'pdk', name: 'pdk.json', doc: pdkDoc }],
          scene
        });
        renderer.res = curRes;
        panel.display(curRes, 'pdk');
      },
      onToggleByLd: (ld) => panel.toggleByLd(ld)
    });
    panel = layerPanel(renderer, () => {}, {
      getShortcut: (ld) => editor.getShortcut(ld),
      onContextMenu: (x, y, ctx) => editor.openContextMenu(x, y, ctx)
    });
    panel.display(curRes, 'pdk');

    // Shift+A (Show All) must NOT enable disabled layers 2/0 or auto:99/0
    panel.setAll(true);
    assert.deepEqual(renderer.entryVis, [true, false, false]);
    assert.equal(panel.setVisible(1, true), false);
    assert.equal(panel.solo(1, true), false);
    // Shortcut for enabled layer M1 ('Q') toggles M1; shortcut for disabled layer M2 ('W') is skipped!
    assert.equal(editor.getShortcut('1/0'), 'Q');
    assert.equal(editor.handleShortcut({ key: 'q' }), true);
    assert.equal(renderer.entryVis[0], false);
    assert.equal(editor.handleShortcut({ key: 'q' }), true);
    assert.equal(renderer.entryVis[0], true);
    assert.equal(editor.handleShortcut({ key: 'w' }), false);
    assert.equal(renderer.entryVis[1], false);

    // Context menu exposes Disable/Enable + Enable All and disables Solo/Toggle on disabled layer
    editor.openContextMenu(0, 0, { ldKey: '2/0', entryIndex: 1, entry: curRes.entries[1], isDisabled: true, isSolo: false, isVisible: false, toggle() {}, solo() {} });
    assert.equal(menuItems.find((m) => m.id === 'layer-solo').disabled, true);
    assert.equal(menuItems.find((m) => m.id === 'layer-toggle').disabled, true);
    assert.equal(menuItems.find((m) => m.id === 'layer-disable').label, 'Enable Layer');
    assert.equal(menuItems.find((m) => m.id === 'layer-enable-all').disabled, false);

    // Enabling unstyled auto:99/0 via setDisabled keeps it in the unstyled group (no `source` promoted)
    editor.setDisabled('99/0', false);
    const uDoc = buildUserStyleDoc(scene, new Map([['99/0', { disabled: false }]]), null, new Map([['99/0', 'auto:99/0']]));
    assert.deepEqual(uDoc.layers, [{ id: 'auto:99/0', disabled: false }]);
    assert.equal(curRes.entries.find((e) => e.id === 'auto:99/0').disabled, false);
    assert.equal(curRes.entries.find((e) => e.id === 'auto:99/0').visible, true);

    // Enable All restores M2 as well
    editor.enableAllLayers();
    assert.ok(curRes.entries.every((e) => e.disabled === false));

    // Re-disable M2 and test lossless export -> validate -> resolve roundtrip + desktop saveStyleFile
    editor.setDisabled('2/0', true);
    assert.equal(editor.getShortcut('2/0'), '', 'V-R9: disabled layer must not claim active shortcut');
    const resExport = await editor.exportStyles();
    assert.equal(savedFiles.length, 1);
    assert.equal(savedFiles[0].name, 'laylark-styles.json');
    assert.equal(resExport.saved, '/saved/laylark-styles.json');

    const exported = resExport.doc;
    const vExp = validate(exported, 'pdk');
    assert.equal(vExp.ok, true, JSON.stringify(vExp.problems));
    assert.deepEqual(vExp.problems, [], 'exported style JSON must have 0 errors and 0 warnings');

    const reimported = resolve({ files: [{ level: 'pdk', name: 'exported.json', doc: exported }], scene });
    const e0 = reimported.entries[0], p0 = reimported.passes[e0.passes[0]];
    const e1 = reimported.entries[1], p1 = reimported.passes[e1.passes[0]];
    assert.equal(e0.shortcut, 'Q');
    assert.equal(e0.disabled, false);
    assert.equal(p0.width, 2);
    assert.equal(p0.dashScale, false);
    assert.equal(p0.text.size, 14);
    assert.equal(p0.text.unit, 'px');
    assert.equal(p0.text.font, 'monospace');
    assert.equal(e1.disabled, true);
    assert.equal(e1.shortcut, 'W');
    assert.equal(p1.text.visible, false);
    assert.equal(p1.text.size, 1.5);
    assert.equal(p1.text.unit, 'um');
  });
});

test('V-R2 + V-R3 + V-R10: small/text-only cell collection, Fixed Size refresh, RGBA scope invalidation, and 2048px OBB clamp', (t) => {
  withMockDom(t, ({ makeEl }) => {
    // V-R10: OBB clamps extreme fontPx to 2048 matching fontString()
    const obb = computeTextObb(
      { wx: 0, wy: 0, text: 'A', fontPx: 10000, fontFamily: 'monospace', angleRad: 0, reflect: false, hAlign: 'left', vAlign: 'bottom', offsetX: 0, offsetY: 0, isPhysical: true, crossOnly: false },
      0,
      0
    );
    assert.ok(Math.abs((obb.v1 - obb.v0) - 2048 * 1.15) < 1e-6);

    const cv = makeEl('canvas');
    cv.clientWidth = 800;
    cv.clientHeight = 600;
    const ov = makeEl('canvas');
    ov.width = 800;
    ov.height = 600;
    const r = new Renderer(cv, ov);
    r.load = () => {};
    r.release = () => {};
    r.stylesChanged = () => {};
    r.highlightChanged = () => {};
    r.paint = () => {};
    r.dim = () => {};

    // Small cell (bbox 2x2 => px = 2 < 40) + pure-text cell (layers empty)
    const scene = {
      recordingId: 'rec-1',
      generation: 'g1',
      vectorScopeComplete: true,
      dbuUm: { num: '1', den: '1000' },
      layers: [{ ld: [1, 0], names: ['M1'] }],
      roots: [0],
      structs: [
        {
          node: 0,
          name: 'TOP',
          bbox: [0, 0, 200, 200],
          layers: [],
          texts: [],
          refs: [
            { s: 1, ordinal: 0, m: [1, 0, 0, 1, 10, 10] },
            { s: 2, ordinal: 1, m: [1, 0, 0, 1, 100, 10] }
          ]
        },
        {
          node: 1,
          name: 'TINY',
          bbox: [0, 0, 2, 2],
          layers: [{ l: 0, rectsArr: new Float32Array([0, 0, 2, 2]), rectElArr: [0] }],
          texts: [[0, 1, 1, 'SMALL', 1, null]],
          refs: []
        },
        {
          node: 2,
          name: 'TEXT_ONLY',
          bbox: [0, 0, 1, 1],
          layers: [],
          texts: [[0, 0, 0, 'ONLYTXT', 0, null]],
          refs: []
        }
      ]
    };
    const res = resolve({ files: [], scene });
    r.setScene(scene, true);
    r.setStyles(res);
    r.view = { cx: 100, cy: 50, s: 1 };

    const collected = r.collect({ W: 800, H: 600, dpr: 1, v: r.view }, [0], null, null);
    const collectedSIs = collected.texts.map(([si]) => si);
    assert.ok(collectedSIs.includes(1), 'V-R2: small cell (px <= 40) must be collected for text drawing');
    assert.ok(collectedSIs.includes(2), 'V-R2: text-only cell must be collected for text drawing');
    assert.equal(r.frameState().fixedTextSize, false);

    // setFixedTextSize invalidates mixedFrame and calls frame() in vector mode vs drawOverlayOnly() in RGBA mode
    let frameCalls = 0, overlayCalls = 0;
    r.frame = () => { frameCalls++; };
    r.drawOverlayOnly = () => { overlayCalls++; };
    r.mixedFrame = { key: 'cached' };
    r.setFixedTextSize(true);
    assert.equal(r.mixedFrame, null);
    assert.equal(r.frameState().fixedTextSize, true);
    assert.equal(frameCalls, 1);
    assert.equal(overlayCalls, 0);

    // RGBA mode: setFixedTextSize uses drawOverlayOnly(); scope change clears rgbaTexts
    const rgbaA = { ...scene, rgbaMode: true, coverage: true, recordingId: 'rec-A', generation: 'g1', displayRoot: null };
    r.setScene(rgbaA, true);
    r.setStyles(res);
    r.setRgbaTexts([{ root: 0, node: 0, ordinal: 0, layer: [1, 0], text: 'A', local: [0, 0], m: IDENT, path: [] }], false, 'scope-A');
    assert.equal(r.rgbaTexts.length, 1);
    frameCalls = 0; overlayCalls = 0;
    r.setFixedTextSize(false);
    assert.equal(frameCalls, 0);
    assert.equal(overlayCalls, 1);

    // Switching RGBA design (different recordingId) even with incremental:true immediately clears stale rgbaTexts
    const rgbaB = { ...scene, rgbaMode: true, coverage: true, recordingId: 'rec-B', generation: 'g2', displayRoot: null };
    r.setScene(rgbaB, true, { incremental: true });
    assert.equal(r.rgbaTexts, null, 'V-R3: RGBA design switch must immediately clear stale rgbaTexts');

    // Changing root or objectFilter also clears stale rgbaTexts
    r.setRgbaTexts([{ root: 0, node: 0, ordinal: 0, layer: [1, 0], text: 'B', local: [0, 0], m: IDENT, path: [] }], false, 'scope-B');
    r.setRoot(1, true);
    assert.equal(r.rgbaTexts, null, 'V-R3: setRoot must immediately clear stale rgbaTexts');
    r.setRgbaTexts([{ root: 0, node: 1, ordinal: 0, layer: [1, 0], text: 'B', local: [0, 0], m: IDENT, path: [] }], false, 'scope-B2');
    r.setObjectFilter({ text: false });
    assert.equal(r.rgbaTexts, null, 'V-R3: setObjectFilter change must immediately clear stale rgbaTexts');
  });
});

test('V-R5: Virtual Flatten R90/MX text pose stays upright in host space and RGBA occurrence keeps full hit.m', (t) => {
  withMockDom(t, ({ makeEl }) => {
    const cv = makeEl('canvas'); cv.clientWidth = 800; cv.clientHeight = 600;
    const ov = makeEl('canvas'); ov.width = 800; ov.height = 600;
    const r = new Renderer(cv, ov);
    r.load = () => {}; r.release = () => {}; r.stylesChanged = () => {}; r.highlightChanged = () => {}; r.paint = () => {}; r.dim = () => {};

    // Donor text at (10, 20) virtually flattened into host with R90 at (100, 200) -> host anchor (80, 210), upright 0 deg!
    // And MX at (300, 200) -> host anchor (310, 180), upright 0 deg!
    const scene = {
      vectorScopeComplete: true,
      dbuUm: { num: '1', den: '10' },
      layers: [{ ld: [1, 0], names: ['M1'] }],
      roots: [0],
      structs: [
        {
          node: 0,
          name: 'HOST',
          bbox: [0, 0, 500, 400],
          layers: [],
          texts: [],
          refs: [],
          virtualFlattens: [
            { donor: 1, first: 0, count: 1, m: [0, 1, -1, 0, 100, 200], skipped: [] }, // R90
            { donor: 1, first: 1, count: 1, m: [1, 0, 0, -1, 300, 200], skipped: [] }  // MX
          ]
        },
        {
          node: 1,
          name: 'DONOR',
          bbox: [0, 0, 30, 30],
          ownBbox: [0, 0, 30, 30],
          layers: [],
          texts: [[0, 10, 20, 'VF_LONG_LABEL', 0, null]],
          refs: []
        }
      ]
    };
    const res = resolve({ files: [], scene });
    r.setScene(scene, true);
    r.setStyles(res);
    r.view = { cx: 200, cy: 200, s: 1 };

    // Anchor for R90 span is (80, 210); upright 0-deg text extends to the RIGHT (+x, ~+90px) and UP (+y ~12px).
    const hitRight = localPick(r, 0, [115, 214, 117, 216], 'through');
    assert.equal(hitRight.hits.length, 1, 'clicking right of R90 VF anchor must hit upright host-space OBB');
    assert.deepEqual([hitRight.hits[0].x, hitRight.hits[0].y], [80, 210]);
    const pickLayerRight = pickLayersLocal(r, [0], [115, 214, 117, 216]);
    assert.deepEqual(pickLayerRight, [[1, 0]]);

    // Clicking straight UP (+40px above anchor) where a mistakenly-rotated 90-deg text would be MUST MISS!
    const missUp = localPick(r, 0, [79, 255, 81, 257], 'through');
    assert.equal(missUp.hits.length, 0, 'must NOT hit rotated donor-space OBB above R90 VF anchor');

    // MX span anchor is (310, 180): upright 0-deg text extends UP (+y: 181..193), NOT downward!
    const hitMxUp = localPick(r, 0, [340, 184, 342, 186], 'through');
    assert.equal(hitMxUp.hits.length, 1, 'clicking upright above MX VF anchor must hit');
    assert.deepEqual([hitMxUp.hits[0].x, hitMxUp.hits[0].y], [310, 180]);

    // Non-VF rotated RGBA occurrence() preserves full hit.m (even with refsOnDisk)
    const rot90 = [0, 1, -1, 0, 500, 600];
    const rgbaScene = {
      structs: [
        { node: 0, name: 'TOP', bbox: [0, 0, 1000, 1000], refs: [], refsOnDisk: true },
        { node: 1, name: 'CH', bbox: [0, 0, 50, 50], refs: [] }
      ]
    };
    const occ = occurrence(
      rgbaScene,
      { root: 0, node: 1, ordinal: 3, kind: 'text', path: [{ owner: 0, child: 1, element: 9 }], layers: [[1, 0]], text: 'ROT', local: [10, 5], m: rot90 },
      0,
      { kind: 'text', points: [[10, 5]], text: { utf8: 'ROT' }, dimensions: { min: [10, 5], max: [10, 5] } },
      null
    );
    assert.deepEqual(occ.m, rot90);
    assert.equal(occ.diskPlacement, undefined);
  });
});

test('V-R4 + V-R6 + V-R7 + V-R8 + V-R9: auto:L/D visual edit stays disabled, Solo+disable exits, text-only & text.visible:false, multi-entry export & Reset+shortcut', async (t) => {
  await withMockDom(t, async ({ makeEl }) => {
    // 1) V-R4: visual override on unmatched auto:99/0 keeps disabled:true, and enable -> disable roundtrips
    const scene4 = { layers: [{ ld: [1, 0], names: ['M1'] }, { ld: [99, 0], names: ['AUX'] }] };
    const pdk4 = { format: FORMAT, base: 'dark', layers: [{ source: { ld: [1, 0] }, color: '#ff0000' }] };
    const base4 = resolve({ files: [{ level: 'pdk', name: 'pdk.json', doc: pdk4 }], scene: scene4 });
    assert.equal(base4.entries[1].id, 'auto:99/0');
    assert.equal(base4.entries[1].disabled, true);

    const entryIdByLd = new Map([['1/0', '1/0'], ['99/0', 'auto:99/0']]);
    const baseDisByLd = new Map([['1/0', false], ['99/0', true]]);
    const docVisEdit = buildUserStyleDoc(scene4, new Map([['99/0', { fill: '#FF00AA', name: 'Aux' }]]), null, entryIdByLd, baseDisByLd);
    assert.equal(docVisEdit.layers[0].disabled, true, 'V-R4: promoted auto:99/0 visual edit must preserve disabled:true');
    const resAfterEdit = resolve({ files: [{ level: 'pdk', name: 'pdk.json', doc: pdk4 }, { level: 'user', name: 'u', doc: docVisEdit }], scene: scene4 });
    assert.equal(resAfterEdit.entries.find((e) => e.layers.includes(1)).disabled, true);

    // Enable then re-disable via editor
    let cur4 = resAfterEdit;
    const ed4 = createLayerEditor({
      ui: { menu: { open() {} } },
      getScene: () => scene4,
      getResolved: () => cur4,
      getBaseResolved: () => base4,
      onStyleChange: () => {
        const uf = ed4.userStyleFile(scene4, base4);
        cur4 = resolve({ files: uf ? [{ level: 'pdk', name: 'pdk.json', doc: pdk4 }, uf] : [{ level: 'pdk', name: 'pdk.json', doc: pdk4 }], scene: scene4 });
      }
    });
    // Simulate visual override + enable + disable
    ed4.applyStored({ layerOverrides: { '99/0': { fill: '#FF00AA' } } });
    assert.equal(cur4.entries.find((e) => e.layers.includes(1)).disabled, true);
    ed4.setDisabled('99/0', false);
    assert.equal(cur4.entries.find((e) => e.layers.includes(1)).disabled, false);
    ed4.setDisabled('99/0', true);
    assert.equal(cur4.entries.find((e) => e.layers.includes(1)).disabled, true, 'V-R4: re-disabling edited auto:99/0 must succeed');

    // 2) V-R6: disabling a solo'd layer exits solo and restores remembered visibility
    makeEl('div', 'layers'); makeEl('b', 'visible'); makeEl('button', 'all'); makeEl('button', 'none'); makeEl('span', 'styleName'); makeEl('div', 'provenance');
    const scene6 = { layers: [{ ld: [1, 0], names: ['M1'] }, { ld: [2, 0], names: ['M2'] }] };
    const pdk6 = { format: FORMAT, base: 'dark', layers: [{ source: { ld: [1, 0] }, color: '#ff0000' }, { source: { ld: [2, 0] }, color: '#00ff00' }] };
    const r6a = resolve({ files: [{ level: 'pdk', name: 'pdk.json', doc: pdk6 }], scene: scene6 });
    const mockR6 = { scene: scene6, res: r6a, entryVis: [true, true], vis: [true, true], syncVisibility() {} };
    const panel6 = layerPanel(mockR6, () => {});
    panel6.display(r6a, 'pdk');
    panel6.solo(0, true);
    assert.deepEqual(mockR6.entryVis, [true, false]);
    const pdk6Dis = { format: FORMAT, base: 'dark', layers: [{ source: { ld: [1, 0] }, color: '#ff0000', disabled: true }, { source: { ld: [2, 0] }, color: '#00ff00' }] };
    const r6b = resolve({ files: [{ level: 'pdk', name: 'pdk.json', doc: pdk6Dis }], scene: scene6 });
    mockR6.res = r6b;
    panel6.display(r6b, 'pdk');
    assert.deepEqual(mockR6.entryVis, [false, true], 'V-R6: disabling solo layer must exit solo and restore M2');
    assert.equal(panel6.snapshot().entries[0].solo, false);

    // 3) V-R7: resolvePickedLayerRows skips disabled entries; open popup disables eye button when layer becomes disabled
    const pdk7 = {
      format: FORMAT,
      base: 'dark',
      layers: [
        { id: 'm1_shapes', source: { ld: [1, 0], kinds: ['shapes'] }, color: '#ff0000' },
        { id: 'm1_texts', source: { ld: [1, 0], kinds: ['texts'] }, color: '#00ff00', disabled: true }
      ]
    };
    const r7 = resolve({ files: [{ level: 'pdk', name: 'pdk.json', doc: pdk7 }], scene: { layers: [{ ld: [1, 0], names: ['M1'] }] } });
    const pickedRows = resolvePickedLayerRows({ layers: [{ ld: [1, 0], names: ['M1'] }] }, r7, [[1, 0]]);
    assert.equal(pickedRows.length, 1);
    assert.equal(pickedRows[0].entryIndex, 0, 'V-R7: disabled entry must be excluded from picked rows');

    // Open popup while layer is enabled, then disable it -> popup button disables cleanly
    const stage7 = makeEl('div', 'stage');
    stage7.clientWidth = 800; stage7.clientHeight = 600;
    const s7 = {
      vectorScopeComplete: true,
      dbuUm: { num: '1', den: '1000' },
      layers: [{ ld: [1, 0], names: ['M1'] }],
      roots: [0],
      structs: [{ node: 0, name: 'TOP', bbox: [0, 0, 100, 100], layers: [{ l: 0, rectsArr: new Float32Array([0, 0, 100, 100]), rectElArr: [0] }], texts: [], refs: [] }]
    };
    const r7Enabled = resolve({ files: [{ level: 'pdk', name: 'p.json', doc: { format: FORMAT, layers: [{ source: { ld: [1, 0] }, color: '#ff0000' }] } }], scene: s7 });
    const rend7 = { scene: s7, res: r7Enabled, entryVis: [true], vis: [true], view: { cx: 50, cy: 50, s: 1 } };
    let subCb = null;
    const picker7 = createLayerPickerController({
      stage: stage7,
      renderer: rend7,
      layers: { subscribe: (fn) => { subCb = fn; return () => {}; }, setVisible() { throw Error('must not toggle disabled'); } }
    });
    await picker7.pickAt([50, 50, 50, 50], [100, 100]);
    rend7.res.entries[0].disabled = true;
    rend7.entryVis[0] = false;
    subCb?.({ totalCount: 1, entries: [{ entryIndex: 0, disabled: true }] });
    const eyeBtn = picker7.popup.querySelector('.layer-pick-eye-btn');
    assert.equal(eyeBtn.disabled, true, 'V-R7: disabling a layer while popup is open must disable its eye button');

    // 4) V-R8: default visible:false restores text on show; pure texts layer pickable; text.visible:false rejects text pick while keeping shapes
    const cv8 = makeEl('canvas'); cv8.clientWidth = 800; cv8.clientHeight = 600;
    const ov8 = makeEl('canvas'); ov8.width = 800; ov8.height = 600;
    const r8 = new Renderer(cv8, ov8);
    r8.load = () => {}; r8.release = () => {}; r8.stylesChanged = () => {}; r8.highlightChanged = () => {}; r8.paint = () => {}; r8.dim = () => {};
    const scene8 = {
      vectorScopeComplete: true,
      dbuUm: { num: '1', den: '10' },
      layers: [{ ld: [1, 0], names: ['M1'] }, { ld: [2, 0], names: ['M2_TXT'] }, { ld: [3, 0], names: ['M3_NOTXT'] }],
      roots: [0],
      structs: [{
        node: 0,
        name: 'TOP',
        bbox: [0, 0, 300, 200],
        layers: [
          { l: 1, rectsArr: new Float32Array([0, 0, 40, 40]), rectElArr: [0] },
          { l: 2, rectsArr: new Float32Array([100, 0, 140, 40]), rectElArr: [1] }
        ],
        texts: [
          [0, 10, 100, 'DEF_HIDDEN', 2, null],
          [1, 10, 150, 'TEXT_ONLY_LBL', 3, null],
          [2, 110, 150, 'NO_TEXT_LBL', 4, null]
        ],
        refs: []
      }]
    };
    const pdk8 = {
      format: FORMAT,
      base: 'dark',
      layers: [
        { source: { ld: [1, 0] }, color: '#ff0000', visible: false },
        { id: 'm2_txt', source: { ld: [2, 0], kinds: ['texts'] }, color: '#00ff00' },
        { source: { ld: [3, 0] }, color: '#0000ff', text: { visible: false } }
      ]
    };
    const res8 = resolve({ files: [{ level: 'pdk', name: 'p8.json', doc: pdk8 }], scene: scene8 });
    r8.setScene(scene8, true);
    r8.setStyles(res8);
    r8.view = { cx: 100, cy: 100, s: 1 };
    // Initially hidden layer 0 has text hidden; after enabling via setEntryVisible, text immediately restores!
    assert.equal(r8.textStyle(0).visible, false);
    r8.setEntryVisible(0, true);
    assert.equal(r8.textStyle(0).visible, true, 'V-R8: default visible:false layer must restore text when toggled on');
    assert.equal(r8.textVis[0], true);
    // Pure text-only layer 1: vis[1] is false (no shapes), textPickVis[1] is true!
    assert.equal(r8.vis[1], false);
    assert.equal(r8.textPickVis[1], true);
    assert.equal(r8.visibleHit({ si: 0, el: 3, li: 1, kind: 'text', path: [] }), true);
    assert.equal(r8.visibleHit({ si: 0, el: 0, li: 1, kind: 'el', path: [] }), false);
    const pr8 = pickRequest(r8, [0, 0, 200, 200], null);
    assert.ok(pr8.layers.some((ld) => ld[0] === 2 && ld[1] === 0), 'V-R8: pickRequest must include text-only layer');
    const txtHit8 = localPick(r8, 0, [14, 154, 16, 156], 'through');
    assert.equal(txtHit8.hits[0]?.kind, 'text');
    assert.equal(txtHit8.hits[0]?.text, 'TEXT_ONLY_LBL');
    assert.deepEqual(pickLayersLocal(r8, [0], [14, 154, 16, 156]), [[2, 0]]);
    assert.deepEqual(pickLayersLocal(r8, [0], [20, 20, 20, 20]), [], 'text-only layer must not pick its shapes');
    // Layer 2 has text.visible:false -> shapes pickable, text NOT pickable!
    assert.equal(r8.vis[2], true);
    assert.equal(r8.textVis[2], false);
    assert.equal(r8.textPickVis[2], false);
    assert.equal(r8.visibleHit({ si: 0, el: 4, li: 2, kind: 'text', path: [] }), false);
    assert.equal(r8.visibleHit({ si: 0, el: 1, li: 2, kind: 'el', path: [] }), true);
    assert.deepEqual(pickLayersLocal(r8, [0], [115, 154, 117, 156]), [], 'text.visible:false must not hit text in pickLayersLocal');
    assert.deepEqual(pickLayersLocal(r8, [0], [120, 20, 120, 20]), [[3, 0]], 'text.visible:false must still hit shapes');

    // 5) V-R9: multi-entry same (L,D) export + pre-disabled logical visibility + absent/disabled shortcut isolation + Reset then re-record shortcut
    const scene9 = { layers: [{ ld: [1, 0], names: ['M1'] }, { ld: [2, 0], names: ['M2'] }] };
    const pdk9 = {
      format: FORMAT,
      base: 'dark',
      layers: [
        { id: 'm1_shapes', source: { ld: [1, 0], kinds: ['shapes'] }, color: '#ff0000', shortcut: 'Q' },
        { id: 'm1_texts', source: { ld: [1, 0], kinds: ['texts'] }, color: '#ffff00' },
        { id: 'm2', source: { ld: [2, 0] }, color: '#00ff00', visible: true, disabled: true, shortcut: 'Q' }
      ]
    };
    const res9 = resolve({ files: [{ level: 'pdk', name: 'p9.json', doc: pdk9 }], scene: scene9 });
    const exp9 = exportCurrentStylesDoc(scene9, res9, 'MultiLD', { logicalVis: [true, true, false] });
    const v9 = validate(exp9, 'pdk');
    assert.equal(v9.ok, true, JSON.stringify(v9.problems));
    assert.deepEqual(v9.problems, [], 'V-R9: multi-entry same (L,D) export must have 0 errors and 0 warnings');
    assert.equal(exp9.layers.length, 3, 'V-R9: both shapes and texts entries on 1/0 must be exported');
    assert.deepEqual(exp9.layers[0].source.kinds, ['shapes']);
    assert.deepEqual(exp9.layers[1].source.kinds, ['texts']);
    assert.equal(exp9.layers[2].disabled, true);
    assert.equal(exp9.layers[2].visible, false, 'V-R9: logical pre-disabled hidden visibility must be preserved');

    // Absent layer 77/0 & disabled layer 2/0 holding 'Q' must NOT steal 'Q' from active layer 1/0!
    const ed9 = createLayerEditor({
      ui: { menu: { open() {} } },
      getScene: () => scene9,
      getResolved: () => res9,
      getBaseResolved: () => res9,
      onStyleChange() {}
    });
    ed9.applyStored({ layerShortcuts: { '77/0': 'Q', '2/0': 'Q' } });
    assert.equal(ed9.getShortcut('1/0'), 'Q', 'V-R9: absent/disabled layers must not hijack active layer shortcut');
    assert.equal(ed9.getShortcut('2/0'), '');

    // Reset Layer -> re-record shortcut 'Z' -> Apply must keep 'Z' while resetting visual style
    const dlg = makeEl('dialog', 'layerEditorModal');
    dlg.showModal = () => { dlg.open = true; };
    dlg.close = () => { dlg.open = false; };
    globalThis.Option = function Option(text, value) { const o = makeEl('option'); o.textContent = text; o.value = value; return o; };
    ed9.applyStored({ layerOverrides: { '1/0': { fill: '#123456' } }, layerShortcuts: {} });
    ed9.openEditor({ ldKey: '1/0', entryIndex: 0, entry: res9.entries[0] });
    dlg.querySelector('#leReset').click();
    dlg.querySelector('#leShortcut').onkeydown({ key: 'z', code: 'KeyZ', preventDefault() {}, stopPropagation() {} });
    dlg.querySelector('#leApply').click();
    assert.equal(ed9.getShortcut('1/0'), 'Z', 'V-R9: shortcut recorded after Reset must survive Apply');
    assert.equal(ed9.userStyleFile(scene9, res9), null, 'visual override must still be reset to base');
  });
});

test('Wave V2.4.5: memory_limit diagnostic helper and evaluating stage progress text', () => {
  const diag = {
    kind: 'resource_abort',
    code: 'limit:memory',
    error_code: 'memory_limit',
    memory_limit: true,
    suggest_desktop: true,
    limit_bytes: 64 * 1024 * 1024,
    hint_en: 'Web memory limit reached. Open in Laylark Desktop.',
    hint_zh: '超出浏览器内存预算，请使用桌面版 Laylark Desktop 打开。'
  };
  assert.equal(isMemoryLimitDiagnostic(diag), true);
  assert.equal(isMemoryLimitDiagnostic({ code: 'parse:syntax', message: 'bad' }), false);

  const zhMsg = formatMemoryLimitMessage(diag, (zh) => zh);
  const enMsg = formatMemoryLimitMessage(diag, (_zh, en) => en);
  assert.ok(zhMsg.includes('Laylark Desktop') && zhMsg.includes('64.0 MiB'));
  assert.ok(enMsg.includes('Laylark Desktop') && enMsg.includes('64.0 MiB'));

  const evalZh = formatOpenProgress({ stage: 'evaluating', fileName: 'chip.lyk' }, (zh) => zh);
  const evalEn = formatOpenProgress({ stage: 'evaluating', fileName: 'chip.lyk' }, (_zh, en) => en);
  assert.equal(evalZh.label, '求值渲染中…');
  assert.equal(evalEn.label, 'Evaluating & rendering…');
  assert.equal(evalZh.indeterminate, true);
  assert.equal(evalZh.percent, null);
});
