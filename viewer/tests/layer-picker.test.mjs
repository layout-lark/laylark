import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  pickLayersLocal,
  resolvePickedLayerRows,
  clampPopupPosition,
  createLayerPickerController
} from '../ui/render/layer-picker.js';
import { gestures } from '../ui/render/gestures.js';

function makeFakeDom() {
  const listeners = new Map();
  const makeEl = (tag = 'div') => {
    const classes = new Set();
    const attrs = new Map();
    const node = {
      tag: tag.toUpperCase(),
      id: '',
      type: '',
      className: '',
      textContent: '',
      hidden: false,
      disabled: false,
      title: '',
      dataset: {},
      style: {},
      clientWidth: 800,
      clientHeight: 600,
      offsetWidth: 260,
      offsetHeight: 160,
      children: [],
      classList: {
        toggle(name, on) {
          if (on) classes.add(name);
          else classes.delete(name);
        },
        contains(name) {
          return classes.has(name);
        }
      },
      addEventListener() {},
      contains(target) {
        if (target === this) return true;
        return this.children.some((c) => c.contains?.(target));
      },
      append(...items) {
        this.children.push(...items);
      },
      replaceChildren(...items) {
        this.children = [...items];
      },
      setAttribute(k, v) {
        attrs.set(k, String(v));
      },
      getAttribute(k) {
        return attrs.get(k) ?? null;
      }
    };
    return node;
  };
  const stage = makeEl('div');
  const toggleBtn = makeEl('button');
  toggleBtn.id = 'layerPickToggle';
  const markSvg = { namespaceURI: 'http://www.w3.org/2000/svg' };
  const doc = {
    documentElement: { lang: 'en' },
    getElementById: (id) => (id === 'layerPickToggle' ? toggleBtn : id === 'mark' ? markSvg : null),
    querySelector: () => markSvg,
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag),
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    fire(type, ev) {
      for (const fn of listeners.get(type) ?? []) fn(ev);
    }
  };
  return { stage, toggleBtn, doc, makeEl };
}

test('pickLayersLocal finds all distinct visible layers without 64-shape truncation and ignores hidden layers', () => {
  // 80 overlapping rectangles on layer 0 (1/0), plus 1 each on layers 1 (2/0), 2 (3/0), and hidden layer 3 (4/0).
  const denseRects = [];
  const denseEls = [];
  for (let i = 0; i < 80; i++) {
    denseRects.push(0, 0, 100 + i, 100);
    denseEls.push(i);
  }
  const scene = {
    vectorScopeComplete: true,
    layers: [
      { ld: [1, 0], names: ['m1'] },
      { ld: [2, 0], names: ['m2'] },
      { ld: [3, 0], names: ['via1'] },
      { ld: [4, 0], names: ['hidden_l'] }
    ],
    roots: [0],
    structs: [
      {
        bbox: [0, 0, 500, 500],
        refs: [],
        texts: [],
        layers: [
          { l: 0, rectsArr: Float64Array.from(denseRects), rectElArr: Int32Array.from(denseEls) },
          { l: 1, rectsArr: Float64Array.from([0, 0, 400, 400]), rectElArr: Int32Array.from([100]) },
          { l: 2, rectsArr: Float64Array.from([0, 0, 400, 400]), rectElArr: Int32Array.from([101]) },
          { l: 3, rectsArr: Float64Array.from([0, 0, 400, 400]), rectElArr: Int32Array.from([102]) }
        ]
      }
    ]
  };
  const renderer = {
    scene,
    view: { cx: 50, cy: 50, s: 1 },
    vis: [true, true, true, false],
    entryVis: [true, true, true, false],
    res: {
      layers: [{ entries: [0] }, { entries: [1] }, { entries: [2] }, { entries: [3] }],
      entries: scene.layers.map((l, i) => ({ layers: [i], name: l.names[0], visible: i < 3 }))
    },
    maxDepth: null,
    context: null
  };

  assert.deepEqual(pickLayersLocal(renderer, [0], [50, 50, 50, 50]), [
    [1, 0],
    [2, 0],
    [3, 0]
  ]);
  // Point outside all shapes returns empty list.
  assert.deepEqual(pickLayersLocal(renderer, [0], [450, 450, 450, 450]), []);
});

test('clampPopupPosition keeps floating popup strictly inside stage bounds', () => {
  assert.deepEqual(clampPopupPosition(100, 100, 260, 160, 800, 600), { left: 114, top: 114 });
  const nearCorner = clampPopupPosition(790, 590, 260, 160, 800, 600);
  assert.ok(nearCorner.left >= 10 && nearCorner.left + 260 <= 790);
  assert.ok(nearCorner.top >= 10 && nearCorner.top + 160 <= 590);
  const tinyStage = clampPopupPosition(20, 20, 260, 160, 200, 120);
  assert.equal(tinyStage.left, 10);
  assert.equal(tinyStage.top, 10);
});

test('gestures passes Shift+Right-click modifiers without affecting plain right-click or right-drag zoom', () => {
  const picks = [];
  let rubber = null;
  let framed = 0;
  const canvas = {
    clientWidth: 400,
    clientHeight: 300,
    focus() {},
    setPointerCapture() {}
  };
  const r = {
    view: { cx: 0, cy: 0, s: 1 },
    toWorld: (x, y) => [x, y],
    setRubber: (v) => {
      rubber = v;
    },
    frame() {
      framed++;
    }
  };
  gestures(canvas, r, {
    pick(box, xy, screenPt, mods) {
      picks.push({ box, xy, screenPt, mods });
    },
    cursor() {},
    changing() {},
    schedule() {},
    close() {}
  });

  // Shift+Right-click (no drag)
  canvas.onpointerdown({ pointerId: 1, button: 2, offsetX: 40, offsetY: 50, shiftKey: true, preventDefault() {} });
  canvas.onpointerup({ pointerId: 1, button: 2, offsetX: 40, offsetY: 50, clientX: 140, clientY: 150, shiftKey: true });
  assert.equal(picks.length, 1);
  assert.equal(picks[0].mods.button, 2);
  assert.equal(picks[0].mods.shiftKey, true);
  assert.deepEqual(picks[0].xy, [140, 150]);

  // Plain Right-click (no drag)
  canvas.onpointerdown({ pointerId: 2, button: 2, offsetX: 40, offsetY: 50, shiftKey: false, preventDefault() {} });
  canvas.onpointerup({ pointerId: 2, button: 2, offsetX: 40, offsetY: 50, clientX: 140, clientY: 150, shiftKey: false });
  assert.equal(picks.length, 2);
  assert.equal(picks[1].mods.shiftKey, false);

  // Right-drag zoom box (moved >= 4px)
  canvas.onpointerdown({ pointerId: 3, button: 2, offsetX: 10, offsetY: 10, shiftKey: false, preventDefault() {} });
  canvas.onpointermove({ pointerId: 3, button: 2, offsetX: 90, offsetY: 80 });
  assert.deepEqual(rubber, [10, 10, 90, 80]);
  canvas.onpointerup({ pointerId: 3, button: 2, offsetX: 90, offsetY: 80, clientX: 90, clientY: 80, shiftKey: false });
  assert.equal(picks.length, 2);
  assert.equal(rubber, null);
  assert.equal(framed, 1);
});

test('createLayerPickerController supports bitmap dedup_layers Query Lane, Hide/Show undo, mutual exclusion, and Esc', async () => {
  const { stage, toggleBtn, doc, makeEl } = makeFakeDom();
  const prevDoc = globalThis.document;
  globalThis.document = doc;
  try {
    const scene = {
      vectorScopeComplete: false,
      coverage: true,
      dbuUm: '1/1000',
      roots: [0],
      ids: ['TOP'],
      layers: [
        { ld: [68, 20], names: ['m1'] },
        { ld: [69, 20], names: ['m2'] }
      ],
      structs: [{ name: 'TOP', bbox: [0, 0, 1000, 1000], refs: [], layers: [], texts: [] }]
    };
    const res = {
      layers: [{ entries: [0] }, { entries: [1] }],
      entries: [
        { layers: [0], name: 'm1', visible: true, passes: [0] },
        { layers: [1], name: 'm2', visible: true, passes: [1] }
      ]
    };
    const renderer = {
      scene,
      res,
      entryVis: [true, true],
      vis: [true, true],
      root: null,
      submission: null,
      context: null,
      maxDepth: null
    };
    const subs = new Set();
    const layers = {
      sample: () => makeEl('canvas'),
      setVisible(idx, on) {
        renderer.entryVis[idx] = on;
        renderer.vis[idx] = on;
        for (const fn of subs) fn();
      },
      subscribe(fn) {
        subs.add(fn);
        return () => subs.delete(fn);
      }
    };
    const queries = [];
    const session = {
      async query(op, args) {
        queries.push({ op, args });
        return {
          stage: 'exact',
          truncated: false,
          hits: [
            { node: 0, kind: 'el', ordinal: '0', layers: [[68, 20]], path: [] },
            { node: 0, kind: 'el', ordinal: '1', layers: [[69, 20]], path: [] }
          ]
        };
      }
    };
    const priorities = [];
    const scheduler = {
      step(priority, fn) {
        priorities.push(priority);
        return Promise.resolve(fn());
      }
    };

    let deactivatedRuler = 0;
    const ctrl = createLayerPickerController({
      stage,
      renderer,
      layers,
      session,
      scheduler,
      valid: () => true,
      onActivate: () => deactivatedRuler++
    });

    // Activation calls onActivate (for Ruler mutual exclusion) and sets active class/aria-pressed.
    ctrl.setActive(true);
    assert.equal(deactivatedRuler, 1);
    assert.equal(stage.classList.contains('layer-pick-active'), true);
    assert.equal(toggleBtn.getAttribute('aria-pressed'), 'true');

    // Bitmap query uses priority 1 (Query Lane) with dedup_layers: true.
    const rows = await ctrl.pickAt([100, 200, 100, 200], [120, 140]);
    assert.deepEqual(priorities, [1]);
    assert.equal(queries.length, 1);
    assert.equal(queries[0].op, 'pick');
    assert.equal(queries[0].args.dedup_layers, true);
    assert.equal(rows.length, 2);
    assert.equal(ctrl.isPopupOpen, true);
    assert.equal(ctrl.popup.hidden, false);

    // Click Hide on m1 -> immediately hides entry 0, row stays with is-hidden & Show undo button.
    const listEl = ctrl.popup.children[1];
    const row0 = listEl.children[0];
    const hideBtn = row0.children.at(-1);
    assert.equal(hideBtn.dataset.action, 'hide');
    hideBtn.onclick();
    assert.equal(renderer.entryVis[0], false);
    const updatedRow0 = listEl.children[0];
    assert.equal(updatedRow0.className.includes('is-hidden'), true);
    const showBtn = updatedRow0.children.at(-1);
    assert.equal(showBtn.dataset.action, 'show');
    // Click Show to undo hide!
    showBtn.onclick();
    assert.equal(renderer.entryVis[0], true);

    // First Esc closes popup; second Esc exits Pick Layers tool mode.
    assert.equal(ctrl.handleEscape(), true);
    assert.equal(ctrl.isPopupOpen, false);
    assert.equal(ctrl.active, true);
    assert.equal(ctrl.handleEscape(), true);
    assert.equal(ctrl.active, false);
    assert.equal(stage.classList.contains('layer-pick-active'), false);

    // Static assets stay CSP-safe (no inline style, no data URI in CSS).
    const css = readFileSync(new URL('../ui/workbench.css', import.meta.url), 'utf8');
    assert.ok(css.includes("cursor: url('./pick-layer.svg')"));
    assert.deepEqual(
      resolvePickedLayerRows(scene, res, [[68, 20], [69, 20]]).map((r) => r.ldText),
      ['68/20', '69/20']
    );
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
});

test('M1: Pick Layers batches >512 layers, bisects truncated/reduce replies, and surfaces unavailable errors', async () => {
  const { stage, doc, makeEl } = makeFakeDom();
  const prevDoc = globalThis.document;
  globalThis.document = doc;
  try {
    const count = 600;
    const layersMeta = Array.from({ length: count }, (_, i) => ({ ld: [i + 1, 0], names: [`L${i + 1}`] }));
    const scene = {
      vectorScopeComplete: false,
      coverage: true,
      dbuUm: '1/1000',
      roots: [0],
      ids: ['TOP'],
      layers: layersMeta,
      structs: [{ name: 'TOP', bbox: [0, 0, 1000, 1000], refs: [], layers: [], texts: [] }]
    };
    const res = {
      layers: layersMeta.map((_, i) => ({ entries: [i] })),
      entries: layersMeta.map((l, i) => ({ layers: [i], name: l.names[0], visible: true, passes: [0] }))
    };
    const renderer = {
      scene,
      res,
      entryVis: Array(count).fill(true),
      vis: Array(count).fill(true),
      root: null,
      submission: null,
      context: null,
      maxDepth: null
    };
    const layers = { sample: () => makeEl('canvas'), setVisible() {}, subscribe: () => () => {} };
    const scheduler = { step: (_p, fn) => Promise.resolve(fn()) };

    // Case A: >512 layers split into <=512 batches, and truncated batch bisects until layer 505/0 and 599/0 are both found.
    const batchSizes = [];
    let failUnavailable = false;
    const session = {
      async query(_op, args) {
        batchSizes.push(args.layers.length);
        assert.ok(args.layers.length <= 512, `batch exceeded 512 layers: ${args.layers.length}`);
        if (failUnavailable) {
          return { stage: 'unavailable', truncated: false, pending: null, hits: [] };
        }
        const has5 = args.layers.some((p) => p[0] === 5);
        const has505 = args.layers.some((p) => p[0] === 505);
        const has599 = args.layers.some((p) => p[0] === 599);
        // Simulate truncation whenever batch has both layer 5 and >200 layers (hiding layer 505 until bisected).
        if (has5 && args.layers.length > 200) {
          return {
            stage: 'exact',
            truncated: true,
            hits: [{ node: 0, kind: 'el', ordinal: '0', layers: [[5, 0]], path: [] }]
          };
        }
        const hits = [];
        if (has5) hits.push({ node: 0, kind: 'el', ordinal: '0', layers: [[5, 0]], path: [] });
        if (has505) hits.push({ node: 0, kind: 'el', ordinal: '1', layers: [[505, 0]], path: [] });
        if (has599) hits.push({ node: 0, kind: 'el', ordinal: '2', layers: [[599, 0]], path: [] });
        return { stage: 'exact', truncated: false, hits };
      }
    };

    const ctrl = createLayerPickerController({
      stage,
      renderer,
      layers,
      session,
      scheduler,
      valid: () => true
    });

    const found = await ctrl.queryAtPoint([10, 10]);
    assert.deepEqual(found.map((r) => r.ld), ['5/0', '505/0', '599/0']);
    assert.ok(batchSizes.length >= 3, `Expected initial split + bisection retries, got ${batchSizes}`);

    // Case B: unavailable reply surfaces explicit error in popup (never "No visible layers") and rejects Agent queryAtPoint.
    failUnavailable = true;
    await assert.rejects(() => ctrl.queryAtPoint([10, 10]), /incomplete|unavailable/i);
    const popupRows = await ctrl.pickAt([10, 10, 10, 10], [50, 50]);
    assert.deepEqual(popupRows, []);
    const listEl = ctrl.popup.children[1];
    assert.match(listEl.children[0].textContent, /incomplete|unavailable|不完整/i);
    assert.doesNotMatch(listEl.children[0].textContent, /No visible layers|该位置无可见图层/);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
});

test('M2: layers.reset() while Pick Layers popup is open closes popup cleanly without throwing', async () => {
  const { stage, doc, makeEl } = makeFakeDom();
  const prevDoc = globalThis.document;
  globalThis.document = doc;
  try {
    const scene = {
      vectorScopeComplete: true,
      dbuUm: '1/1000',
      roots: [0],
      layers: [{ ld: [1, 0], names: ['m1'] }],
      structs: [
        {
          bbox: [0, 0, 100, 100],
          refs: [],
          texts: [],
          layers: [{ l: 0, rectsArr: Float64Array.from([0, 0, 100, 100]) }]
        }
      ]
    };
    const renderer = {
      scene,
      view: { cx: 50, cy: 50, s: 1 },
      vis: [true],
      entryVis: [true],
      res: {
        layers: [{ entries: [0] }],
        entries: [{ layers: [0], name: 'm1', visible: true, passes: [0] }]
      },
      maxDepth: null,
      context: null
    };
    let currentEntries = [{ entry: renderer.res.entries[0] }];
    const subs = new Set();
    const layers = {
      sample(idx) {
        // Mirror panels.js behavior: throws TypeError if called after reset() empties currentEntries.
        const entry = currentEntries[idx].entry;
        assert.ok(entry);
        return makeEl('canvas');
      },
      setVisible(idx, on) {
        renderer.entryVis[idx] = on;
        for (const fn of subs) {
          fn({
            entries: [{ entryIndex: 0, visible: on }],
            visibleCount: on ? 1 : 0,
            totalCount: currentEntries.length
          });
        }
      },
      reset() {
        currentEntries = [];
        for (const fn of subs) fn({ entries: [], visibleCount: 0, totalCount: 0 });
      },
      subscribe(fn) {
        subs.add(fn);
        return () => subs.delete(fn);
      }
    };

    const ctrl = createLayerPickerController({ stage, renderer, layers, session: {}, scheduler: null });
    const rows = await ctrl.pickAt([50, 50, 50, 50], [100, 100]);
    assert.equal(rows.length, 1);
    assert.equal(ctrl.isPopupOpen, true);

    // Normal visibility toggle keeps popup open for one-click undo.
    layers.setVisible(0, false);
    assert.equal(ctrl.isPopupOpen, true);

    // Calling layers.reset() must NOT throw and must cleanly close the popup.
    assert.doesNotThrow(() => layers.reset());
    assert.equal(ctrl.isPopupOpen, false);
    assert.equal(ctrl.popup.hidden, true);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
});

test('S2: Agent exact pickLayersLocal uses exact DBU window without interactive pixel inflation', () => {
  const scene = {
    vectorScopeComplete: true,
    layers: [
      { ld: [1, 0], names: ['edge_l'] },
      { ld: [2, 0], names: ['text_l'] },
      { ld: [3, 0], names: ['rect_l'] }
    ],
    roots: [0],
    structs: [
      {
        bbox: [0, 0, 200, 200],
        refs: [],
        texts: [[1, 10, 13]], // 3px away from (10, 10) at s=1
        layers: [
          { l: 0, edgesArr: Float64Array.from([10, 11.5, 50, 11.5]) }, // 1.5px away from (10, 10) at s=1
          { l: 2, rectsArr: Float64Array.from([0, 0, 100, 100]) } // covers (10, 10) directly
        ]
      }
    ]
  };
  const renderer = {
    scene,
    view: { cx: 50, cy: 50, s: 1 },
    vis: [true, true, true],
    entryVis: [true, true, true],
    res: {
      layers: [{ entries: [0] }, { entries: [1] }, { entries: [2] }],
      entries: scene.layers.map((l, i) => ({ layers: [i], name: l.names[0], visible: true }))
    },
    maxDepth: null,
    context: null
  };

  // Interactive mouse pick includes nearby edge (<=2px) and text (<=4px).
  assert.deepEqual(pickLayersLocal(renderer, [0], [10, 10, 10, 10], { exact: false }), [
    [1, 0],
    [2, 0],
    [3, 0]
  ]);
  // Agent exact DBU query only matches geometry containing exact point (10, 10).
  assert.deepEqual(pickLayersLocal(renderer, [0], [10, 10, 10, 10], { exact: true }), [[3, 0]]);
});
