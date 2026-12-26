import test from 'node:test';
import assert from 'node:assert/strict';

import {
  DEFAULT_OBJECT_FILTER,
  allowsElement,
  allowsHitElement,
  allowsOwnElement,
  childDisplayMode,
  countModifiedFilters,
  createDisplayFilterController,
  createObjectFilter,
  decodeOriginsMeta,
  effectiveObjectFilter,
  geoFilterSignature,
  isPinHitOrdinal,
  needsVectorForFilter,
  renderFilterKey,
  wireObjectFilter
} from '../ui/render/display-filter.js';
import { createRulerController } from '../ui/render/ruler.js';
import { pickLayersLocal } from '../ui/render/layer-picker.js';
import { pick, pickLevel, walk } from '../ui/render/geometry.js';
import { occurrence, pickQuery } from '../ui/render/queries.js';
import { snapshot as rgbaSnapshot } from '../ui/render/rgba.js';
import { Renderer } from '../ui/render/renderer.js';
import { createAgentAPI } from '../ui/render/agent-api.js';

function makeNode(tag = 'div') {
  const classes = new Set();
  const attrs = new Map();
  const el = {
    tag: tag.toUpperCase(),
    id: '',
    type: '',
    className: '',
    textContent: '',
    hidden: false,
    disabled: false,
    title: '',
    style: {},
    dataset: {},
    children: [],
    parentNode: null,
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
    append(...items) {
      for (const item of items) {
        if (item && typeof item === 'object') item.parentNode = this;
        this.children.push(item);
      }
    },
    replaceChildren(...items) {
      this.children = [];
      this.append(...items);
    },
    setAttribute(k, v) {
      attrs.set(k, String(v));
    },
    getAttribute(k) {
      return attrs.get(k) ?? null;
    },
    removeAttribute(k) {
      attrs.delete(k);
      if (k === 'title') this.title = '';
    },
    querySelector(sel) {
      const m = sel.match(/^[a-z]+$/i);
      if (!m) return null;
      const want = sel.toUpperCase();
      const dfs = (n) => {
        for (const c of n.children ?? []) {
          if (c?.tag === want) return c;
          const hit = dfs(c);
          if (hit) return hit;
        }
        return null;
      };
      return dfs(this);
    },
    closest(sel) {
      const cls = sel.startsWith('.') ? sel.slice(1) : null;
      let cur = this;
      while (cur) {
        if (cls && (cur.className.split(/\s+/).includes(cls) || cur.classList?.contains(cls))) return cur;
        cur = cur.parentNode;
      }
      return null;
    }
  };
  return el;
}

function findAll(root, pred, out = []) {
  if (!root || typeof root !== 'object') return out;
  if (pred(root)) out.push(root);
  for (const c of root.children ?? []) findAll(c, pred, out);
  return out;
}

function encodeVar(v) {
  let n = BigInt(v);
  const out = [];
  do {
    let b = Number(n & 0x7fn);
    n >>= 7n;
    if (n > 0n) b |= 0x80;
    out.push(b);
  } while (n > 0n);
  return out;
}

test('decodeOriginsMeta extracts merged pin ranges and external flag from DefaultProvenance wire bytes', () => {
  // 3 runs:
  // Run 0: kind=0 (Normal), rounds=1, 1 item with 2 elements -> [0, 2)
  // Run 1: kind=1 (RenderPin), rounds=2, 1 item with 3 elements -> [2, 8)
  // Run 2: kind=3 (External), rounds=1, 1 item with 4 elements, file=1, name="MACRO" -> [8, 12)
  const bytes = [
    ...encodeVar(3),
    // Run 0: tag=0, rounds=1, count=1, pos=0, stack=0, elems=2
    0, ...encodeVar(1), ...encodeVar(1), ...encodeVar(0), ...encodeVar(0), ...encodeVar(2),
    // Run 1: tag=1, rounds=2, count=1, pos=0, stack=0, elems=3, placement=0
    1, ...encodeVar(2), ...encodeVar(1), ...encodeVar(0), ...encodeVar(0), ...encodeVar(3), ...encodeVar(0),
    // Run 2: tag=3, rounds=1, count=1, pos=0, stack=0, elems=4, file=1, slen=5, "MACRO"
    3, ...encodeVar(1), ...encodeVar(1), ...encodeVar(0), ...encodeVar(0), ...encodeVar(4),
    ...encodeVar(1), ...encodeVar(5), ...Array.from(Buffer.from('MACRO'))
  ];
  const meta = decodeOriginsMeta(Uint8Array.from(bytes));
  assert.deepEqual(meta.pinRanges, [[2n, 8n]]);
  assert.equal(meta.hasExternal, true);
});

test('createDisplayFilterController manages all 7 controls, GDS disablement, #marks sync, and ruler auto-enable', () => {
  const prevDoc = globalThis.document;
  const stage = makeNode('div');
  const container = makeNode('div');
  const marksBtn = makeNode('button');
  marksBtn.id = 'marks';
  const rulerToggle = makeNode('button');
  rulerToggle.id = 'rulerToggle';
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => (id === 'marks' ? marksBtn : id === 'rulerToggle' ? rulerToggle : null),
    querySelector: () => null,
    createElement: (tag) => makeNode(tag),
    createElementNS: (_ns, tag) => makeNode(tag)
  };

  try {
    let renderFilterCalls = 0;
    let overlayDraws = 0;
    const renderer = {
      scene: { readonlyGds: false },
      objectFilter: createObjectFilter(),
      hideFindings: false,
      setObjectFilter(f) {
        this.objectFilter = createObjectFilter(f);
      },
      drawOverlayOnly() {
        overlayDraws++;
      },
      frame() {
        overlayDraws++;
      }
    };
    let displayFilter = null;
    const ruler = createRulerController({
      stage,
      renderer,
      onVisibleChange: (v) => displayFilter?.syncFromRuler(v)
    });
    displayFilter = createDisplayFilterController({
      container,
      renderer,
      ruler,
      getMarksButton: () => marksBtn,
      onRenderFilterChange: () => renderFilterCalls++
    });

    const toggleOf = (k) => findAll(container, (n) => n.dataset?.filterKey === k && !n.dataset?.filterVal)[0];
    const segOf = (k, v) => findAll(container, (n) => n.dataset?.filterKey === k && n.dataset?.filterVal === v)[0];

    // All 7 controls present and default ON / Full
    assert.deepEqual(displayFilter.current, DEFAULT_OBJECT_FILTER);
    for (const k of ['shapes', 'text', 'pins', 'rulers', 'assertions']) {
      assert.equal(toggleOf(k).getAttribute('aria-pressed'), 'true');
      assert.equal(toggleOf(k).disabled, false);
    }
    assert.equal(segOf('cells', 'full').getAttribute('aria-pressed'), 'true');
    assert.equal(segOf('externalGds', 'full').getAttribute('aria-pressed'), 'true');

    // Toggle shapes -> triggers onRenderFilterChange, badge & Reset appear
    toggleOf('shapes').onclick();
    assert.equal(displayFilter.current.shapes, false);
    assert.equal(renderFilterCalls, 1);

    // Bidirectional #marks sync: toggle assertions from Display Filter -> updates #marks & renderer.hideFindings
    toggleOf('assertions').onclick();
    assert.equal(displayFilter.current.assertions, false);
    assert.equal(renderer.hideFindings, true);
    assert.equal(marksBtn.getAttribute('aria-pressed'), 'false');
    // Toggle back via #marks helper -> syncs Display Filter button back ON!
    displayFilter.toggleAssertions();
    assert.equal(displayFilter.current.assertions, true);
    assert.equal(renderer.hideFindings, false);
    assert.equal(marksBtn.getAttribute('aria-pressed'), 'true');
    assert.equal(toggleOf('assertions').getAttribute('aria-pressed'), 'true');

    // Ruler display toggle & auto-enable linkage when entering ruler mode
    toggleOf('rulers').onclick();
    assert.equal(displayFilter.current.rulers, false);
    assert.equal(ruler.visible, false);
    ruler.setActive(true);
    assert.equal(ruler.visible, true);
    assert.equal(displayFilter.current.rulers, true);
    assert.equal(toggleOf('rulers').getAttribute('aria-pressed'), 'true');

    // Switching to standalone .gds disables Pins, External GDS, and Assertions with clear bilingual tooltips
    renderer.scene = { readonlyGds: true };
    displayFilter.syncUi();
    assert.equal(toggleOf('pins').disabled, true);
    assert.equal(segOf('externalGds', 'full').disabled, true);
    assert.equal(toggleOf('assertions').disabled, true);
    assert.equal(marksBtn.disabled, true);
    assert.equal(toggleOf('shapes').disabled, false);
    assert.equal(segOf('cells', 'frame').disabled, false);
    assert.match(toggleOf('pins').title, /\.lyk/i);
    assert.match(segOf('externalGds', 'full').title, /external GDS/i);

    globalThis.document.documentElement.lang = 'zh';
    displayFilter.relabel();
    assert.match(toggleOf('pins').title, /纯 GDS/);
    assert.match(segOf('externalGds', 'full').title, /纯 GDS/);

    // Reset restores defaults cleanly
    renderer.scene = { readonlyGds: false };
    displayFilter.syncUi();
    displayFilter.reset();
    assert.deepEqual(displayFilter.current, DEFAULT_OBJECT_FILTER);
    assert.ok(overlayDraws > 0);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
});

test('vector walk, pick, pickLevel, pickLayersLocal, and pickQuery enforce 7-item objectFilter', () => {
  // Hierarchy:
  // 0: TOP (normal shape ord=0 on L0, pin shape ord=1 on L1, text ord=2 on L2, ref -> 1 CHILD, ref -> 2 EXT)
  // 1: CHILD (shape ord=0 on L3, ref -> 3 NESTED_EXT)
  // 2: EXT (external=true, shape ord=0 on L4)
  // 3: NESTED_EXT (external=true, shape ord=0 on L5)
  const makeRectLayer = (li, ord) => ({
    l: li,
    rectsArr: Float64Array.from([0, 0, 100, 100]),
    rectElArr: Int32Array.from([ord]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  });
  const identRef = (s, ord) => ({ s, ordinal: ord, m: [1, 0, 0, 1, 0, 0], strans: 0 });
  const structs = [
    {
      name: 'TOP',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [makeRectLayer(0, 0), makeRectLayer(1, 1)],
      texts: [[2, 50, 50, 'LBL', 2]],
      pinRanges: [[1n, 2n]],
      refs: [identRef(1, 3), identRef(2, 4)],
      external: false
    },
    {
      name: 'CHILD',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [makeRectLayer(3, 0)],
      texts: [],
      pinRanges: [],
      refs: [identRef(3, 1)],
      external: false
    },
    {
      name: 'EXT',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [makeRectLayer(4, 0)],
      texts: [],
      pinRanges: [],
      refs: [],
      external: true
    },
    {
      name: 'NESTED_EXT',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [makeRectLayer(5, 0)],
      texts: [],
      pinRanges: [],
      refs: [],
      external: true
    }
  ];
  const scene = {
    readonlyGds: false,
    vectorScopeComplete: true,
    structs,
    roots: [0],
    layers: [0, 1, 2, 3, 4, 5].map((n) => ({ ld: [n + 1, 0] }))
  };
  const vis = [true, true, true, true, true, true];
  const makeRenderer = (patch) => ({
    scene,
    vis,
    view: { cx: 50, cy: 50, s: 1 },
    maxDepth: null,
    context: null,
    objectFilter: createObjectFilter(patch)
  });

  // Baseline: all 6 layers hit in pickLayersLocal
  assert.deepEqual(
    pickLayersLocal(makeRenderer(), [0], [50, 50, 50, 50], { exact: true }),
    [[1, 0], [2, 0], [3, 0], [4, 0], [5, 0], [6, 0]]
  );

  // shapes=false keeps pin (L2) and text (L3) only
  assert.deepEqual(
    pickLayersLocal(makeRenderer({ shapes: false }), [0], [50, 50, 50, 50], { exact: true }),
    [[2, 0], [3, 0]]
  );

  // pins=false drops pin (L2) only
  assert.deepEqual(
    pickLayersLocal(makeRenderer({ pins: false }), [0], [50, 50, 50, 50], { exact: true }),
    [[1, 0], [3, 0], [4, 0], [5, 0], [6, 0]]
  );

  // text=false drops text (L3) only
  assert.deepEqual(
    pickLayersLocal(makeRenderer({ text: false }), [0], [50, 50, 50, 50], { exact: true }),
    [[1, 0], [2, 0], [4, 0], [5, 0], [6, 0]]
  );

  // cells=frame stops at CHILD: excludes L4 (CHILD) AND L6 (NESTED_EXT inside CHILD), keeps direct EXT (L5)!
  const frameFilter = createObjectFilter({ cells: 'frame' });
  assert.deepEqual(
    pickLayersLocal(makeRenderer({ cells: 'frame' }), [0], [50, 50, 50, 50], { exact: true }),
    [[1, 0], [2, 0], [3, 0], [5, 0]]
  );

  // walk emits frameBox for CHILD and traverses EXT, never descending into CHILD or NESTED_EXT
  const insts = [];
  const frames = [];
  walk(structs, [0], 1, [0, 0, 100, 100], {
    noLod: true,
    childMode: (csi) => childDisplayMode(scene, frameFilter, csi),
    inst: (si) => insts.push(si),
    box: () => {},
    frameBox: (_wb, si) => frames.push(si)
  }, false);
  assert.deepEqual(insts, [0, 2]);
  assert.deepEqual(frames, [1]);

  // pick() with cells=frame hits CHILD as a 'box' and still hits EXT elements
  const framedHits = pick(structs, [0], 1, vis, 50, 50, 2, undefined, null, {
    noLod: true,
    childMode: (csi) => childDisplayMode(scene, frameFilter, csi),
    allowEl: (s, ord, isText) => allowsElement(frameFilter, s, ord, isText)
  });
  assert.ok(framedHits.some((h) => h.kind === 'box' && h.si === 1));
  assert.ok(!framedHits.some((h) => h.si === 3));

  // pickLevel() with externalGds=hide hides EXT instance while keeping CHILD
  const extHide = createObjectFilter({ externalGds: 'hide' });
  const levelHits = pickLevel(structs, 0, [1, 0, 0, 1, 0, 0], [{ si: 0 }], 1, vis, 50, 50, 2, {
    childMode: (csi) => childDisplayMode(scene, extHide, csi),
    allowEl: (s, ord, isText) => allowsElement(extHide, s, ord, isText)
  });
  assert.ok(levelHits.some((h) => h.kind === 'inst' && h.ri === 0));
  assert.ok(!levelHits.some((h) => h.kind === 'inst' && h.ri === 1));

  // pickQuery attaches object_filter only when non-default
  const baseReq = { window: ['0', '0', '10', '10'], layers: [[1, 0]] };
  assert.equal(pickQuery(0, baseReq, 'through', null, createObjectFilter()).object_filter, undefined);
  assert.deepEqual(
    pickQuery(0, baseReq, 'through', null, frameFilter).object_filter,
    wireObjectFilter(frameFilter)
  );
  assert.notEqual(renderFilterKey(DEFAULT_OBJECT_FILTER), renderFilterKey(frameFilter));
});

test('Agent API validates set-object-filter and exposes objectFilter in state()', async () => {
  let current = createObjectFilter();
  const { api } = createAgentAPI({
    shell: 'desktop',
    snapshot: () => ({ busy: false, objectFilter: { ...current } }),
    execute: async (id, args) => {
      if (id === 'set-object-filter') {
        current = createObjectFilter({ ...current, ...args });
        return current;
      }
      return null;
    },
    locked: () => false,
    busy: () => false,
    enabled: () => true,
    checked: () => false
  });

  assert.deepEqual(api.state().objectFilter, DEFAULT_OBJECT_FILTER);

  // Rejects empty object and invalid enum values
  assert.equal((await api.run('set-object-filter', {})).reason, 'invalid-args');
  assert.equal((await api.run('set-object-filter', { cells: 'bogus' })).reason, 'invalid-args');
  assert.equal((await api.run('set-object-filter', { unknown: true })).reason, 'invalid-args');

  // Applies valid partial updates
  const res = await api.run('set-object-filter', {
    shapes: false,
    cells: 'frame',
    externalGds: 'hide',
    rulers: false
  });
  assert.equal(res.ok, true);
  assert.equal(res.result.shapes, false);
  assert.equal(res.result.cells, 'frame');
  assert.equal(res.result.externalGds, 'hide');
  assert.equal(res.result.rulers, false);
  assert.equal(api.state().objectFilter.cells, 'frame');
});

test('F1 + F2: virtual-flatten ordinal space, donor pin lookup, skipped donor labels, and Raw GDS text occurrence', () => {
  // Donor (si=1): own ord 0 = normal shape L0, own ord 1 = skipped pin label text L4, own ord 2 = pin shape L1 (pinRanges [[1n, 3n]])
  // Host (si=0): virtualFlattens donor [first=0, count=2, skipped=[1]],
  //   own ord 0 (GDS 2) = normal shape L2, own ord 1 (GDS 3) = pin shape L3 (pinRanges [[3n, 4n]])
  const rectLayer = (li, ord) => ({
    l: li,
    rectsArr: Float64Array.from([0, 0, 100, 100]),
    rectElArr: Int32Array.from([ord]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  });
  const structs = [
    {
      name: 'HOST',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [rectLayer(2, 0), rectLayer(3, 1)],
      texts: [],
      pinRanges: [[3n, 4n]],
      virtualFlattens: [{ donor: 1, first: 0n, count: 2n, precedingVirtual: 0n, m: [1, 0, 0, 1, 0, 0], skipped: [1n] }],
      refs: [],
      external: false
    },
    {
      name: 'DONOR',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [rectLayer(0, 0), rectLayer(1, 2)],
      texts: [[4, 50, 50, 'PIN_LBL', 1]],
      pinRanges: [[1n, 3n]],
      virtualFlattens: [],
      refs: [],
      external: false
    }
  ];
  const scene = {
    readonlyGds: false,
    vectorScopeComplete: true,
    structs,
    roots: [0],
    layers: [0, 1, 2, 3, 4].map((n) => ({ ld: [n + 1, 0] }))
  };
  const noShapes = createObjectFilter({ shapes: false });
  const noPins = createObjectFilter({ pins: false });

  // Own-segment ordinals map through ownToGdsOrdinal:
  // Host own ord 0 -> GDS 2 (normal), Host own ord 1 -> GDS 3 (pin).
  assert.equal(allowsOwnElement(noShapes, structs[0], 0, false), false);
  assert.equal(allowsOwnElement(noShapes, structs[0], 1, false), true);
  assert.equal(allowsOwnElement(noPins, structs[0], 0, false), true);
  assert.equal(allowsOwnElement(noPins, structs[0], 1, false), false);

  // Physical GDS ordinals via allowsHitElement do NOT double-shift and resolve donor pins through skipped=[1]:
  // Host GDS 0 -> donor GDS 0 (normal), Host GDS 1 -> donor GDS 2 (pin!), Host GDS 2 -> host normal, Host GDS 3 -> host pin!
  assert.equal(isPinHitOrdinal(scene, 0, '0'), false);
  assert.equal(isPinHitOrdinal(scene, 0, '1'), true);
  assert.equal(isPinHitOrdinal(scene, 0, '2'), false);
  assert.equal(isPinHitOrdinal(scene, 0, '3'), true);
  assert.equal(allowsHitElement(noShapes, scene, 0, '0', false), false);
  assert.equal(allowsHitElement(noShapes, scene, 0, '1', false), true);
  assert.equal(allowsHitElement(noShapes, scene, 0, '2', false), false);
  assert.equal(allowsHitElement(noShapes, scene, 0, '3', false), true);
  assert.equal(allowsHitElement(noPins, scene, 0, '1', false), false);
  assert.equal(allowsHitElement(noPins, scene, 0, '3', false), false);

  // pickLayersLocal omits skipped donor label (L5) and respects virtual-flatten pin ordinals.
  const mkR = (patch) => ({
    scene,
    vis: [true, true, true, true, true],
    view: { cx: 50, cy: 50, s: 1 },
    maxDepth: null,
    context: null,
    objectFilter: createObjectFilter(patch)
  });
  assert.deepEqual(pickLayersLocal(mkR(), [0], [50, 50, 50, 50], { exact: true }), [[1, 0], [2, 0], [3, 0], [4, 0]]);
  assert.deepEqual(pickLayersLocal(mkR({ shapes: false }), [0], [50, 50, 50, 50], { exact: true }), [[2, 0], [4, 0]]);
  assert.deepEqual(pickLayersLocal(mkR({ pins: false }), [0], [50, 50, 50, 50], { exact: true }), [[1, 0], [3, 0]]);

  // F2: occurrence() classifies non-compact Raw GDS TEXT via rawKind as 'text'.
  const occ = occurrence(
    scene,
    { node: 0, root: 0, path: [], ordinal: '0', layers: [[1, 0]], kind: 'raw' },
    0,
    { kind: 'raw', rawKind: 'text', points: [[10, 20]] }
  );
  assert.equal(occ.kind, 'text');
});

test('F3 + F5 + F6: Frame highlight gating, drilled-in visibleHit relative path, and dimmed bgFrameBoxes', () => {
  const rectLayer = (li, ord) => ({
    l: li,
    rectsArr: Float64Array.from([0, 0, 100, 100]),
    rectElArr: Int32Array.from([ord]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  });
  const structs = [
    {
      name: 'TOP',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [rectLayer(0, 0)],
      texts: [],
      pinRanges: [],
      refs: [{ s: 1, ordinal: 1, src: 'r1', m: [1, 0, 0, 1, 0, 0], strans: 0 }],
      external: false
    },
    {
      name: 'SUB',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [rectLayer(0, 0), rectLayer(1, 1)],
      texts: [],
      pinRanges: [[1n, 2n]],
      refs: [{ s: 2, ordinal: 2, src: 'r2', m: [1, 0, 0, 1, 0, 0], strans: 0 }],
      external: false
    },
    {
      name: 'LEAF',
      bbox: [0, 0, 100, 100],
      geom_bbox: [0, 0, 100, 100],
      layers: [rectLayer(0, 0)],
      texts: [],
      pinRanges: [],
      refs: [],
      external: false
    }
  ];
  const scene = {
    readonlyGds: false,
    vectorScopeComplete: true,
    structs,
    roots: [0],
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }]
  };

  // F3: collect() must NOT populate hlInst/selInst when selected cell or highlighted ref is in 'frame' mode.
  const r = Object.assign(Object.create(Renderer.prototype), {
    scene,
    root: 0,
    vis: [true, true],
    entryVis: [true, true],
    maxDepth: null,
    context: null,
    sel: { si: 1, m: [1, 0, 0, 1, 0, 0], kind: 'box', path: [{ si: 0 }, { si: 0, ri: 0 }], relDepth: 1 },
    lineHl: { els: new Map(), refs: new Set(['r1']), texts: new Map() },
    objectFilter: createObjectFilter({ cells: 'frame' }),
    dimSettings: { onSelect: true, onInPlace: true, mode: 'both', strength: 0.72 },
    view: { cx: 50, cy: 50, s: 1 },
    res: { entries: [{ layers: [0], visible: true }, { layers: [1], visible: true }] }
  });
  const collected = r.collect({ W: 200, H: 200, dpr: 1, v: { cx: 50, cy: 50, s: 1 } }, [0]);
  assert.equal(collected.hlInst, null, 'Frame-mode selected cell and ref must not traverse internal highlight instances');
  assert.equal(collected.selInst, null);
  assert.equal(collected.refBoxes.length, 1, 'Frame-mode highlighted ref still keeps its outer frame refBox');

  // F3: compactElementBoxes filters hidden shapes/pins accurately.
  r.objectFilter = createObjectFilter({ shapes: false, pins: true });
  const pinBoxes = r.compactElementBoxes(structs[1], { has: (id) => id === 0 || id === 1 }, new Set(['1,0', '2,0']));
  assert.equal(pinBoxes.boxes.has(0), false, 'hidden regular shape excluded from sourceBoxes');
  assert.equal(pinBoxes.boxes.has(1), true, 'visible pin shape kept in sourceBoxes');

  // F5: visibleHit() after drilling into SUB (Shift+X / X) evaluates only relative child steps!
  r.context = { si: 1, m: [1, 0, 0, 1, 0, 0], path: [{ si: 0 }, { si: 0, ri: 0 }] };
  r.objectFilter = createObjectFilter({ cells: 'hide' });
  const ownShapeHit = { si: 1, el: 0, li: 0, kind: 'el', path: [{ si: 0 }, { si: 0, ri: 0 }], relDepth: 0 };
  assert.equal(r.visibleHit(ownShapeHit), true, 'drilled root own shape stays selectable under cells=hide');
  const childHit = { si: 2, el: 0, li: 0, kind: 'el', path: [{ si: 0 }, { si: 0, ri: 0 }, { si: 1, ri: 0 }], relDepth: 1 };
  assert.equal(r.visibleHit(childHit), false, 'child below drilled root obeys cells=hide');
  r.objectFilter = createObjectFilter({ cells: 'frame' });
  const childFrameInst = { si: 2, el: null, kind: 'box', path: [{ si: 0 }, { si: 0, ri: 0 }, { si: 1, ri: 0 }], relDepth: 1 };
  assert.equal(r.visibleHit(childFrameInst), true, 'direct child box below drilled root stays pickable under cells=frame');

  // F6: drawOverlay() draws bgFrameBoxes at reduced alpha before foreground frameBoxes.
  const alphas = [];
  const texts = [];
  const fakeOg = {
    globalAlpha: 1,
    strokeStyle: '',
    fillStyle: '',
    lineWidth: 1,
    font: '',
    textBaseline: '',
    save() {},
    restore() {},
    setTransform() {},
    clearRect() {},
    setLineDash() {},
    beginPath() {},
    rect() {},
    clip() {},
    strokeRect() { alphas.push(this.globalAlpha); },
    fillRect() {},
    fillText(txt) { texts.push(txt); },
    measureText: (txt) => ({ width: txt.length * 6 })
  };
  r.ctx = fakeOg;
  r.sel = null;
  r.lineHl = null;
  r.marks = [];
  r.clearOverlay = () => {};
  const prevDoc = globalThis.document;
  const prevGcs = globalThis.getComputedStyle;
  globalThis.document = {
    documentElement: {},
    body: { append() {} },
    createElement: () => ({ style: {} })
  };
  globalThis.getComputedStyle = () => ({ color: '' });
  try {
    r.drawOverlay({
      W: 200,
      H: 200,
      dpr: 1,
      v: { cx: 50, cy: 50, s: 1 },
      boxes: [],
      refBoxes: [],
      texts: [],
      bgFrameBoxes: [{ wb: [0, 0, 80, 80], label: 'BG_CELL', external: false }],
      frameBoxes: [{ wb: [10, 10, 90, 90], label: 'FG_CELL', external: false }],
      ink: '#8899aa',
      sel: '#ffb24d',
      bg: '#090f17'
    });
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
    if (prevGcs === undefined) delete globalThis.getComputedStyle;
    else globalThis.getComputedStyle = prevGcs;
  }
  assert.ok(alphas.length >= 2, 'both bgFrameBoxes and fg frameBoxes must be stroked');
  assert.ok(alphas[0] < alphas[1], `bgFrameBoxes alpha (${alphas[0]}) must be dimmed below foreground (${alphas[1]})`);
  assert.deepEqual(texts, ['BG_CELL', 'FG_CELL']);
});

test('F8 + F9 + F11 + F12: standalone GDS normalization/UI dash, rgba maxDepth frame, coverage fallback, disabledReason, and geoFilterSignature', () => {
  const gdsScene = { readonlyGds: true, refsOnDisk: false, layers: [{ ld: [1, 0] }], structs: [{ pinRanges: [] }] };
  const lykScene = { readonlyGds: false, refsOnDisk: false, layers: [{ ld: [1, 0] }], structs: [{ pinRanges: [[1n, 2n]] }] };
  const custom = createObjectFilter({ pins: false, externalGds: 'hide', assertions: false });

  // F8: effectiveObjectFilter normalizes standalone GDS while keeping user prefs intact for .lyk.
  // On standalone GDS, pins tracks shapes (never diverges into provenance mode when shapes=false).
  assert.deepEqual(effectiveObjectFilter(gdsScene, custom), {
    shapes: true,
    text: true,
    pins: true,
    cells: 'full',
    externalGds: 'full',
    rulers: true,
    assertions: true
  });
  const gdsNoShapes = effectiveObjectFilter(gdsScene, createObjectFilter({ shapes: false, pins: true }));
  assert.equal(gdsNoShapes.shapes, false);
  assert.equal(gdsNoShapes.pins, false, 'standalone GDS pins must follow shapes=false so provenance stays off');
  assert.equal(effectiveObjectFilter(lykScene, custom).pins, false);
  assert.equal(effectiveObjectFilter(lykScene, custom).externalGds, 'hide');
  assert.equal(countModifiedFilters(custom, { readonlyGds: true }), 0, 'disabled GDS filters must not inflate badge count');
  assert.equal(countModifiedFilters(custom, { readonlyGds: false }), 3);

  // F8 UI dash + F12 disabledReason in controller
  const prevDoc = globalThis.document;
  const container = makeNode('div');
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: () => null,
    querySelector: () => null,
    createElement: (tag) => makeNode(tag),
    createElementNS: (_ns, tag) => makeNode(tag)
  };
  try {
    const renderer = {
      scene: gdsScene,
      objectFilter: createObjectFilter(),
      hideFindings: false,
      setObjectFilter(f) { this.objectFilter = createObjectFilter(f); },
      drawOverlayOnly() {},
      frame() {}
    };
    const ctrl = createDisplayFilterController({ container, renderer, embedded: false });
    const toggleOf = (k) => findAll(container, (n) => n.dataset?.filterKey === k && !n.dataset?.filterVal)[0];
    assert.equal(toggleOf('pins').textContent, '—', 'disabled toggle must show em-dash, not Off');
    assert.equal(toggleOf('assertions').textContent, '—');
    assert.match(ctrl.disabledReason({ pins: false }), /GDS/i);
    assert.match(ctrl.disabledReason({ externalGds: 'hide' }), /GDS/i);
    assert.match(ctrl.disabledReason({ assertions: false }), /GDS/i);
    assert.equal(ctrl.disabledReason({ cells: 'frame' }), null);

    // Embedded mode rejects assertions patch on .lyk
    renderer.scene = lykScene;
    const embCtrl = createDisplayFilterController({ container: makeNode('div'), renderer, embedded: true });
    assert.match(embCtrl.disabledReason({ assertions: false }), /embed/i);
    assert.equal(embCtrl.disabledReason({ pins: false }), null);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }

  // F9 + unified cellFrames: rgba.js snapshot() emits 0 empty GDS passes when shapes=false && pins=false,
  // and delegates both maxDepth and cells='frame' outlines to the dedicated single-pass `cellFrames` channel.
  const res = {
    passes: [{
      entry: 0,
      layers: [0],
      width: 1,
      opacity: 1,
      shapes: true,
      texts: false,
      fill: 0xff0000,
      frame: 0x00ff00,
      cross: null,
      text: { color: 0xffffff, visible: false },
      pattern: 0,
      line: 0,
      dashScale: true
    }],
    patterns: [{ rows: [] }],
    lines: ['']
  };
  const noShapeFilter = createObjectFilter({ shapes: false, pins: false });
  const snapNoDepth = rgbaSnapshot(lykScene, res, [true], 1, 0, [0, 0, 0], noShapeFilter, null);
  assert.equal(snapNoDepth.passes.length, 0);
  assert.equal(snapNoDepth.cellFrames, undefined);
  const snapMaxDepth = rgbaSnapshot(lykScene, res, [true], 1, 0, [0, 0, 0], noShapeFilter, 1);
  assert.equal(snapMaxDepth.passes.length, 0, 'no redundant GDS frame passes when shapes=false');
  assert.ok(snapMaxDepth.cellFrames, 'dedicated cellFrames channel must be populated for maxDepth');
  assert.deepEqual(snapMaxDepth.cellFrames.dash, []);
  assert.deepEqual(snapMaxDepth.cellFrames.visibleLayers, [[1, 0]]);
  const diskScene = { ...gdsScene, refsOnDisk: true };
  const snapDiskFrame = rgbaSnapshot(
    diskScene,
    res,
    [true],
    1,
    0,
    [0, 0, 0],
    createObjectFilter({ shapes: false, cells: 'frame' }),
    null
  );
  assert.equal(snapDiskFrame.passes.length, 0, 'standalone GDS shapes=false emits 0 GDS passes');
  assert.ok(snapDiskFrame.cellFrames, 'cells=frame uses dedicated cellFrames channel');
  assert.deepEqual(snapDiskFrame.cellFrames.visibleLayers, [[1, 0]]);

  // F11: needsVectorForFilter
  assert.equal(needsVectorForFilter(lykScene, createObjectFilter({ text: false })), false);
  assert.equal(needsVectorForFilter(gdsScene, createObjectFilter({ pins: false, externalGds: 'hide' })), false);
  assert.equal(needsVectorForFilter(lykScene, createObjectFilter({ pins: false })), true);
  assert.equal(needsVectorForFilter(gdsScene, createObjectFilter({ cells: 'frame' })), true);
  assert.equal(needsVectorForFilter(gdsScene, createObjectFilter({ shapes: false })), true);

  // F12: geoFilterSignature tracks pinRanges when shapes !== pins.
  const lykScene2 = { ...lykScene, structs: [{ pinRanges: [[5n, 6n]] }] };
  const fPinsOnly = createObjectFilter({ shapes: false, pins: true });
  assert.notEqual(geoFilterSignature(lykScene, fPinsOnly), geoFilterSignature(lykScene2, fPinsOnly));
  assert.equal(geoFilterSignature(lykScene, DEFAULT_OBJECT_FILTER), geoFilterSignature(lykScene2, DEFAULT_OBJECT_FILTER));
});

test('unified resolveCellAction and desktop RGBA labelOnly overlay mode', async () => {
  const { resolveCellAction } = await import('../ui/render/display-filter.js');
  // Root (level 0) obeys maxDepth only, never childMode
  assert.equal(resolveCellAction(0, null, 'hide'), 'expand');
  assert.equal(resolveCellAction(0, 0, 'full'), 'frame');
  assert.equal(resolveCellAction(0, 1, 'hide'), 'expand');
  // Level 1: childMode Hide/Frame takes precedence, otherwise maxDepth=1 frames level 1
  assert.equal(resolveCellAction(1, null, 'full'), 'expand');
  assert.equal(resolveCellAction(1, null, 'frame'), 'frame');
  assert.equal(resolveCellAction(1, null, 'hide'), 'hide');
  assert.equal(resolveCellAction(1, 1, 'full'), 'frame');
  assert.equal(resolveCellAction(1, 1, 'hide'), 'hide');
  assert.equal(resolveCellAction(1, 2, 'full'), 'expand');
  assert.equal(resolveCellAction(2, 2, 'full'), 'frame');

  // RGBA frameLabelsOnly=true skips strokeRect/fillRect of frame borders while drawing readable labels
  let strokes = 0;
  const labels = [];
  const r = Object.assign(Object.create(Renderer.prototype), {
    scene: { structs: [], layers: [], rgbaMode: true },
    vis: [],
    marks: [],
    sel: null,
    lineHl: null,
    ctx: {
      globalAlpha: 1,
      strokeStyle: '',
      fillStyle: '',
      lineWidth: 1,
      font: '',
      textAlign: '',
      textBaseline: '',
      save() {},
      restore() {},
      setTransform() {},
      setLineDash() {},
      beginPath() {},
      rect() {},
      clip() {},
      strokeRect() { strokes++; },
      fillRect() {},
      fillText(txt) { labels.push(txt); },
      measureText: (txt) => ({ width: txt.length * 6 })
    }
  });
  const prevDoc = globalThis.document;
  const prevGcs = globalThis.getComputedStyle;
  globalThis.document = {
    documentElement: {},
    body: { append() {} },
    createElement: () => ({ style: {} })
  };
  globalThis.getComputedStyle = () => ({ color: '' });
  try {
    r.drawOverlay({
      W: 200,
      H: 200,
      dpr: 1,
      v: { cx: 50, cy: 50, s: 1 },
      boxes: [],
      refBoxes: [],
      texts: [],
      frameLabelsOnly: true,
      frameBoxes: [
        { wb: [0, 0, 80, 40], label: 'READABLE_CELL', external: false },
        { wb: [90, 90, 98, 98], label: 'TINY_CELL', external: false }
      ],
      ink: '#8899aa',
      sel: '#e0115f',
      bg: '#090f17'
    });
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
    if (prevGcs === undefined) delete globalThis.getComputedStyle;
    else globalThis.getComputedStyle = prevGcs;
  }
  assert.equal(strokes, 0, 'RGBA overlay must not double-stroke cell frame borders already rasterized by Rust');
  assert.deepEqual(labels, ['READABLE_CELL'], 'RGBA overlay must still draw readable labels >= 32x16');
});

test('R4 + R5 + R6 + R7 + R9: scopedRgba fallback, depth-stopped pick/pick-layers/VF, in-place pages, frame caps & O(1) RGBA skip, frameState maxDepth & level depth=0', async () => {
  const { readFileSync } = await import('node:fs');
  const { localPick } = await import('../ui/render/inspector.js');
  const { collectLocalPages } = await import('../ui/render/queries.js');
  const { decideAtomicMode } = await import('../ui/render/scope-mode.js');
  const { createLayerPickerController } = await import('../ui/render/layer-picker.js');

  // R4: desktop scopedRgba fallback on maxDepth=1 vector overflow & localPages vector_bytes guard
  const wbSrc = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.match(wbSrc, /const canFallBack = \(\) => \(!filterNeedsVectors \|\| scopedRgba\(next\)\) && !retried && whole &&\s*\(!localPages \|\| scopedRgba\(next\)\)/);
  assert.match(wbSrc, /if \(!fitsBudget\(pageSet\.blocks\)\) return vectorLimit\('vector_bytes'\);/);
  assert.equal(
    decideAtomicMode({
      preference: 1,
      estimate: { count: 10, visibleInstances: 1, hasDiskRefs: false, overLimit: false },
      threshold: 1000,
      maxDepth: null, // desktop scopedRgba passes null for maxDepth
      localRoot: null,
      inPlaceContext: null,
      unsupportedBitmap: false,
      vectorOverflow: true
    }),
    'coverage',
    'desktop scopedRgba vectorOverflow under maxDepth=1 must route to coverage (RGBA)'
  );

  // R5: depth=0 (root unloaded) and depth=1 (child unloaded with physical metadata) pick & pick-layers + virtualFlattens
  const unloadedChild = {
    node: 1,
    name: 'CHILD',
    bbox: [0, 0, 100, 100],
    geom_bbox: [0, 0, 100, 100],
    layers: [],
    texts: [],
    physical: new Map([[0, new Set(['2,0'])]]),
    refs: [],
    external: false
  };
  const vfDonor = {
    node: 2,
    name: 'DONOR',
    bbox: [0, 0, 100, 100],
    geom_bbox: [0, 0, 100, 100],
    layers: [{ l: 2, rectsArr: Float64Array.from([0, 0, 100, 100]), rectElArr: Int32Array.from([0]) }],
    texts: [[3, 50, 50, 'STRIPPED', 1]],
    pinRanges: [],
    refs: [],
    external: false
  };
  const vfStoppedChild = {
    node: 3,
    name: 'VF_CHILD',
    bbox: [120, 0, 220, 100],
    geom_bbox: [120, 0, 220, 100],
    layers: [],
    texts: [],
    virtualFlattens: [{ donor: 2, first: 0n, count: 1n, precedingVirtual: 0n, m: [1, 0, 0, 1, 120, 0], skipped: [1n] }],
    refs: [],
    external: false
  };
  const topUnloaded = {
    node: 0,
    name: 'TOP',
    bbox: [0, 0, 220, 100],
    geom_bbox: [0, 0, 220, 100],
    layers: [],
    texts: [],
    physical: new Map([[0, new Set(['1,0'])]]),
    refs: [
      { s: 1, ordinal: 1, m: [1, 0, 0, 1, 0, 0], strans: 0 },
      { s: 3, ordinal: 2, m: [1, 0, 0, 1, 0, 0], strans: 0 }
    ],
    external: false
  };
  const r5Scene = {
    readonlyGds: false,
    vectorScopeComplete: true,
    structs: [topUnloaded, unloadedChild, vfDonor, vfStoppedChild],
    roots: [0],
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }, { ld: [3, 0] }, { ld: [4, 0] }]
  };
  const r5 = Object.assign(Object.create(Renderer.prototype), {
    scene: r5Scene,
    root: null,
    vis: [true, true, true, true],
    entryVis: [true, true, true, true],
    res: {
      entries: [0, 1, 2, 3].map((li) => ({ name: `L${li + 1}`, layers: [li], visible: true })),
      passes: [0, 1, 2, 3].map((li) => ({ entry: li, shapes: true, layers: [li], fill: 0xff0000, frame: null, cross: null })),
      layers: [0, 1, 2, 3].map((li) => ({ entries: [li], text: { visible: true }, pickable: true }))
    },
    view: { cx: 110, cy: 50, s: 1 },
    maxDepth: 0,
    context: null,
    objectFilter: createObjectFilter(),
    level: () => ({ roots: [0], m: null, path: null }),
    toWorld: (x, y) => [x, y]
  });

  // Depth=0: root frame is pickable in BOTH through and level modes (R5 + R9)!
  const d0Through = localPick(r5, 0, [50, 50, 50, 50], 'through');
  assert.equal(d0Through.hits.length, 1);
  assert.equal(d0Through.hits[0].node, 0);
  assert.equal(d0Through.hits[0].ordinal, null);
  const d0Level = localPick(r5, 0, [50, 50, 50, 50], 'level');
  assert.equal(d0Level.hits.length, 1, 'R9: level mode at maxDepth=0 must pick root frame');
  assert.equal(d0Level.hits[0].node, 0);
  const d0RendererLevel = r5.pick(50, 50, 'level');
  assert.equal(d0RendererLevel.length, 1, 'R9: Renderer.pick(level) at maxDepth=0 must hit root box');
  assert.equal(d0RendererLevel[0].kind, 'box');

  // Depth=1: unloaded CHILD frame is pickable and pickLayersLocal collects its physical layer [2,0]
  r5.maxDepth = 1;
  const d1Through = localPick(r5, 0, [50, 50, 50, 50], 'through');
  assert.equal(d1Through.hits.length, 1, 'R5: depth=1 unloaded child frame must be pickable');
  assert.equal(d1Through.hits[0].node, 1);
  assert.deepEqual(
    pickLayersLocal(r5, [0], [50, 50, 50, 50], { exact: true }),
    [[2, 0]],
    'R5: depth=1 unloaded child must report its physical layer [2,0]'
  );

  // Depth=1: VF_CHILD stopped host traverses virtualFlattens donor -> reports [3,0] and skips stripped [4,0]
  assert.deepEqual(
    pickLayersLocal(r5, [0], [170, 50, 170, 50], { exact: true }),
    [[3, 0]],
    'R5: depth-stopped virtualFlattens child must report donor layer [3,0] and omit skipped [4,0]'
  );

  // Depth=1 + unloaded child + element-splitting filter falls back to native Query Lane pick_layers
  r5.objectFilter = createObjectFilter({ shapes: false, text: true });
  const meta = { needsBackend: false };
  pickLayersLocal(r5, [0], [50, 50, 50, 50], { exact: true, meta });
  assert.equal(meta.needsBackend, true, 'R5: unloaded stopped cell under element filter must request backend fallback');
  let backendCalls = 0;
  const prevDoc = globalThis.document;
  const toggleBtn = makeNode('button');
  const markSvg = { namespaceURI: 'http://www.w3.org/2000/svg' };
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => (id === 'layerPickToggle' ? toggleBtn : markSvg),
    querySelector: () => markSvg,
    createElement: (tag) => makeNode(tag),
    createElementNS: (_ns, tag) => makeNode(tag),
    addEventListener() {},
    removeEventListener() {}
  };
  let fallbackRows;
  try {
    const pickerCtrl = createLayerPickerController({
      renderer: r5,
      session: {
        query: async (op, args) => {
          backendCalls++;
          assert.equal(op, 'pick');
          assert.equal(args.dedup_layers, true);
          return { stage: 'exact', hits: [{ layers: [[2, 0]] }] };
        }
      },
      scheduler: { step: (_p, fn) => fn() },
      stage: makeNode('div'),
      overlay: makeNode('canvas'),
      toggleBtn,
      layers: { entries: () => [], onChange: () => () => {} }
    });
    fallbackRows = await pickerCtrl.queryAtPoint([50, 50]);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
  assert.equal(backendCalls, 1, 'R5: queryAtBox must fall back to backend pick_layers when meta.needsBackend=true');
  assert.deepEqual(fallbackRows.flatMap((row) => row.layers), [[2, 0]]);
  r5.objectFilter = createObjectFilter();

  // R6: in-place descend (ctx != null) passes maxDepth: null to collectLocalPages, fetching background + child pages
  assert.match(wbSrc, /const options = whole \? \{maxDepth: ctx \? null : renderer\.maxDepth, maxPages: 4096\} : \{\};/);
  const r6Scene = {
    roots: [0],
    layers: [{ ld: [1, 0] }],
    structs: [
      { node: 0, physical: new Map([[0, new Set(['1,0'])]]), refs: [{ s: 1 }] },
      { node: 1, physical: new Map([[0, new Set(['1,0'])]]), refs: [{ s: 2 }] },
      { node: 2, physical: new Map([[0, new Set(['1,0'])]]), refs: [] }
    ]
  };
  assert.deepEqual(collectLocalPages(r6Scene, [0], '1,0', null, { maxDepth: 1 }).pages, [[0, 0]]);
  assert.deepEqual(
    collectLocalPages(r6Scene, [0], '1,0', null, { maxDepth: null }).pages,
    [[0, 0], [1, 0], [2, 0]],
    'R6: in-place descend (maxDepth: null) collects all pages for background + foreground depth'
  );

  // R7: vector framed 100x100 AREF (>8000 cap) collapses to 1 whole-array frame (zero silent tail drop);
  //     RGBA labelOnly collectFrameBoxes skips 100x100 <32x16 member loop in O(1) while marking depthTruncated.
  const unitCell = {
    node: 1,
    name: 'U',
    bbox: [0, 0, 10, 10],
    geom_bbox: [0, 0, 10, 10],
    layers: [{ l: 0, rectsArr: Float64Array.from([0, 0, 10, 10]), rectElArr: Int32Array.from([0]) }],
    texts: [],
    refs: [],
    external: false
  };
  const arrRoot = {
    node: 0,
    name: 'ARR_TOP',
    bbox: [0, 0, 1200, 1200],
    geom_bbox: [0, 0, 1200, 1200],
    layers: [],
    texts: [],
    refs: [{ s: 1, m: [1, 0, 0, 1, 0, 0], cols: 100, rows: 100, dc: [12, 0], dr: [0, 12], strans: 0 }],
    external: false
  };
  const r7Vec = Object.assign(Object.create(Renderer.prototype), {
    scene: { structs: [arrRoot, unitCell], roots: [0], layers: [{ ld: [1, 0] }], vectorScopeComplete: true },
    root: null,
    vis: [true],
    entryVis: [true],
    maxDepth: 1,
    context: null,
    objectFilter: createObjectFilter(),
    view: { cx: 600, cy: 600, s: 1 },
    res: null,
    drawnNode: () => true
  });
  const vecFrame = r7Vec.collect({ W: 1400, H: 1400, dpr: 1, v: { cx: 600, cy: 600, s: 1 } }, [0]);
  assert.equal(vecFrame.frameBoxes.length, 1, 'R7: 100x100 AREF exceeding 8000 frame cap must collapse to 1 array frame');
  assert.equal(vecFrame.frameBoxes[0].label, 'U [100×100]');
  assert.equal(vecFrame.depthTruncated, true);

  // Individual >8000 SREF frame boxes mark frame.truncated=true (never silently drop tail!)
  const manyRefs = Array.from({ length: 8005 }, (_, i) => ({
    s: 1, m: [1, 0, 0, 1, (i % 100) * 12, Math.floor(i / 100) * 12], strans: 0
  }));
  const manyRoot = { ...arrRoot, refs: manyRefs };
  r7Vec.scene = { structs: [manyRoot, unitCell], roots: [0], layers: [{ ld: [1, 0] }], vectorScopeComplete: true };
  const truncFrame = r7Vec.collect({ W: 1400, H: 1400, dpr: 1, v: { cx: 600, cy: 600, s: 1 } }, [0]);
  assert.equal(truncFrame.frameBoxes.length, 8000);
  assert.equal(truncFrame.truncated, true, 'R7: exceeding 8000 individual framed cells must flag truncated=true');

  // RGBA labelOnly collapses >2500 AREF to 1 readable array label AND skips medium 40x40 (<32x16) member loop in O(1)
  const r7Rgba = Object.assign(Object.create(Renderer.prototype), {
    scene: { structs: [arrRoot, unitCell], roots: [0], layers: [{ ld: [1, 0] }], rgbaMode: true },
    root: null,
    vis: [true],
    entryVis: [true],
    maxDepth: 1,
    context: null,
    objectFilter: createObjectFilter(),
    view: { cx: 600, cy: 600, s: 1 },
    res: null,
    roots: () => [0],
    drawnNode: () => true
  });
  const rgbaBigF = { W: 1400, H: 1400, dpr: 1, v: { cx: 600, cy: 600, s: 1 }, depthTruncated: false };
  const rgbaBigBoxes = r7Rgba.collectFrameBoxes(rgbaBigF);
  assert.equal(rgbaBigBoxes.length, 1, 'R7: RGBA labelOnly collapses 100x100 AREF to 1 readable whole-array label');
  assert.equal(rgbaBigBoxes[0].label, 'U [100×100]');
  assert.equal(rgbaBigF.depthTruncated, true);

  const medArrRoot = {
    ...arrRoot,
    bbox: [0, 0, 480, 480],
    geom_bbox: [0, 0, 480, 480],
    refs: [{ s: 1, m: [1, 0, 0, 1, 0, 0], cols: 40, rows: 40, dc: [12, 0], dr: [0, 12], strans: 0 }]
  };
  r7Rgba.scene = { structs: [medArrRoot, unitCell], roots: [0], layers: [{ ld: [1, 0] }], rgbaMode: true };
  r7Rgba.view = { cx: 240, cy: 240, s: 1 };
  const rgbaMedF = { W: 600, H: 600, dpr: 1, v: { cx: 240, cy: 240, s: 1 }, depthTruncated: false };
  const rgbaMedBoxes = r7Rgba.collectFrameBoxes(rgbaMedF);
  assert.equal(rgbaMedBoxes.length, 0, 'R7: RGBA labelOnly skips 40x40 tiny 10x10 (<32x16) array members in O(1)');
  assert.equal(rgbaMedF.depthTruncated, true, 'R7: RGBA O(1) skipped depth-stopped array still marks depthTruncated');

  // R9: frameState() tracks maxDepth so mixedFrame never reuses stale depth results
  r5.dimSettings = { onSelect: true, onInPlace: true, mode: 'both', strength: 0.72 };
  r5.maxDepth = 1;
  const st1 = r5.frameState();
  r5.maxDepth = 2;
  assert.equal(r5.matchesState(st1), false, 'R9: frameState must invalidate when maxDepth changes');
});
