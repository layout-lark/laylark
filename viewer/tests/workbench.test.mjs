import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { dockWidths, relocate, RAIL_WIDTH } from '../ui/render/docks.js';
import { gestures, zoomView } from '../ui/render/gestures.js';
import { hitLabel, placementStep } from '../ui/render/panels.js';
import { Renderer } from '../ui/render/renderer.js';
import {
  createScheduler,
  hasTransformedRefs,
  hasUnsupportedBitmapTransforms,
  isCoverageUnavailable,
  occurrence,
  pickQuery,
  hitSignature,
  hitListSignature,
  nextCycleIndex,
  stepContext,
  localPickBox,
  descendStep,
  ascendTo
} from '../ui/render/queries.js';
import { inspector, SLOW_QUERY_MS } from '../ui/render/inspector.js';
import {
  gdsReal8ExactInt,
  d4Child,
  arefSteps,
  isD4BitmapRef,
  refMatrix,
  inventory,
  assemble,
  I64_MIN,
  I64_MAX,
  fitsI64
} from '../ui/render/scene.js';
import { explorer, diagnostics as collectDiagnostics } from '../ui/explorer.js';
import { panel as assertionsPanel } from '../ui/assertions.js';
import { reports } from '../ui/render/queries.js';
import { planWasmPages, renderControl, controlBytes } from '../ui/shells/wasm.js';
import {
  walk,
  composeRef,
  worldBox,
  pathMatrix,
  pick,
  pickLevel,
  refBox,
  IDENT
} from '../ui/render/geometry.js';
import {
  rationalRatio,
  rationalDiv,
  formatPitch,
  adaptiveStep,
  dbuVisible,
  createGridSettings,
  paintGrid,
  paintOriginAndAxes,
  formatUmValue,
  formatUmCoords,
  formatUmBox,
  formatUmSize,
  formatUmArea
} from '../ui/render/grid.js';
import { needsDouble } from '../ui/render/webgl.js';
import { defaultsFor, canvasGridDefault, COLOR_FIELDS, normalizeHex, normalizeScheme, loadGridPrefs, saveGridPrefs } from '../ui/render/color-scheme.js';
import { Serve } from '../ui/shells/serve.js';
import { grayscaleDim } from '../ui/styles/draw.js';

test('hierarchy paths use canonical decimal provenance, distinct from element ordinals', () => {
  assert.deepEqual(placementStep(1, { s: 2, ordinal: '0', place_seq: 0, flatten_copy: null }), {
    owner: 1,
    child: 2,
    element: '0',
    kind: 'SREF',
    place_seq: '0',
    flatten_copy: null
  });
  const array = { s: 4, ordinal: '17', place_seq: 8, flatten_copy: 0, rows: 2, cols: 3 };
  assert.deepEqual(placementStep(2, array), {
    owner: 2,
    child: 4,
    element: '17',
    kind: 'AREF',
    col: 0,
    row: 0,
    place_seq: '8',
    flatten_copy: '0'
  });
  assert.equal(placementStep(1, { s: 2, ordinal: '42' }).place_seq, null);
});

test('dock widths bound oversized and asymmetric splits and account for hidden docks', () => {
  assert.deepEqual(dockWidths(1920, 726, 660), [726, 660]);
  for (const width of [951, 1024, 1140, 1280, 1920]) {
    for (const [a, b] of [
      [726, 660],
      [700, 290],
      [0, 832],
      [500, 0]
    ]) {
      const [left, right] = dockWidths(width, a, b);
      assert(left + right + 265 <= width);
      assert(left <= a && right <= b);
      assert(left >= Math.min(290, a) && right >= Math.min(290, b));
    }
  }
});

test('each of the 6 numbered tabs has exactly one owner even when a dock empties', () => {
  const sides = [
      [1, 2, 3],
      [4, 5, 6]
    ],
    active = [2, 4];
  for (const id of [2, 1, 3, 6, 5, 4, 3, 2, 1]) {
    relocate(sides, active, id);
    assert.deepEqual(sides.flat().sort(), [1, 2, 3, 4, 5, 6]);
    for (const [side, ids] of sides.entries())
      assert(ids.length ? ids.includes(active[side]) : active[side] === null);
  }
  assert.deepEqual(sides[1], []);
});

test('dock widths account for collapsed edge expand rails', () => {
  const [l, r] = dockWidths(1140, 726, 0, RAIL_WIDTH);
  assert(l + r + 265 + RAIL_WIDTH <= 1140);
});

test('priority scheduler runs strictly one step at a time and lets user queries preempt draw and poll', async () => {
  const sched = createScheduler();
  let concurrent = 0,
    maxConcurrent = 0;
  const order = [];
  const track = (name, ms = 5) => async () => {
    concurrent++;
    maxConcurrent = Math.max(maxConcurrent, concurrent);
    order.push(name);
    await new Promise((r) => setTimeout(r, ms));
    concurrent--;
  };
  const pDraw1 = sched.step(2, track('draw1', 15));
  const pDraw2 = sched.step(2, track('draw2', 5));
  const pPoll = sched.step(3, track('poll', 5));
  const pPick = sched.step(1, track('pick', 5));
  const pReload = sched.exclusive(track('reload', 5));
  assert.equal(sched.busy, true);
  assert.equal(sched.hasHighPriority, true);
  await Promise.all([pDraw1, pDraw2, pPoll, pPick, pReload]);
  assert.equal(maxConcurrent, 1);
  assert.deepEqual(order, ['draw1', 'reload', 'pick', 'draw2', 'poll']);
  assert.equal(sched.busy, false);
});

test('grid helpers compute exact manufacturing pitch, adaptive steps and dbu visibility', () => {
  const dbu = { num: '1', den: '1000' };
  const grid = { num: '1', den: '200' };
  assert.equal(rationalRatio(grid, dbu), 5);
  assert.equal(formatPitch(grid, rationalDiv(grid, dbu)), '5 nm (0.005 µm) · 5 dbu');
  assert.equal(formatPitch(dbu, 1n), '1 nm (0.001 µm) · 1 dbu');
  assert.equal(formatPitch({ num: '2', den: '1' }, 2000), '2 µm · 2000 dbu');
  // Exact decimal precision preserved without 6-digit toPrecision rounding
  const fineDbu = { num: '1', den: '1000000' };
  const fineGrid = { num: '1234567', den: '1000000' };
  assert.equal(formatPitch(fineGrid, rationalDiv(fineGrid, fineDbu)), '1.234567 µm · 1234567 dbu');
  assert.equal(formatPitch(fineDbu, 1n), '0.001 nm (0.000001 µm) · 1 dbu');
  assert.equal(formatPitch({ num: '1', den: '3' }, null), '1000/3 nm (1/3 µm)');
  assert.equal(formatPitch(null, null), '—');
  assert.equal(formatPitch({ num: '0', den: '1' }, null), '—');
  assert.equal(adaptiveStep(5, 2, 8).step, 5);
  assert(adaptiveStep(5, 0.03, 8).step * 0.03 >= 8);
  assert.equal(adaptiveStep(5, 0.03, 8).step % 5, 0);
  assert.equal(dbuVisible(7.9, 8), false);
  assert.equal(dbuVisible(8, 8), true);
  const cfg = createGridSettings();
  assert.deepEqual(cfg, {
    shown: false,
    grid: { enabled: true, mode: 'dots' },
    dbu: { enabled: false, mode: 'dots' },
    origin: { enabled: false, style: 'crosshair' },
    axes: { enabled: false }
  });
});

test('µm unit formatters convert dbu coordinates, boxes, sizes, and areas cleanly', () => {
  const nm1 = { num: '1', den: '1000' };
  const nm5 = { num: '1', den: '200' };
  assert.equal(formatUmValue(-7243, nm1, true), '-7.243');
  assert.equal(formatUmCoords(-7243, 5000, nm1), '-7.243, 5.000 µm');
  assert.equal(formatUmCoords(-7243, 5000, null), '-7243, 5000 dbu');
  assert.equal(formatUmBox([0, 0, 14660, 13770], nm1), '0, 0, 14.66, 13.77');
  assert.equal(formatUmSize(14660, 13770, nm1), '14.66 × 13.77 µm');
  assert.equal(formatUmSize(10, 20, nm5), '0.05 × 0.1 µm');
  assert.equal(formatUmArea(95506000, nm1), '95.506');
  assert.equal(formatUmArea(400, nm1), '0.0004');
  assert.equal(formatUmArea(1, nm1), '0.000001');
  assert.equal(formatUmArea(1, nm5), '0.000025');
  assert.equal(formatUmArea(0, nm1), '0');
  assert.equal(formatUmArea(9, '1/300'), '0.0001');
  assert.equal(formatUmArea(1, '1/300'), '0.000011');
  assert.equal(formatUmArea(42, null), '42');
});

test('Serve.post preserves structured 422 error and diagnostics payload', async () => {
  const srv = new Serve(async () => ({
    ok: false,
    status: 422,
    async json() {
      return {
        error: 'entry evaluation failed',
        diagnostics: [{ code: 'E2-TEST', message: 'bad entry', loc: { file: 'main.lyk', line: 9, col: 1 } }]
      };
    }
  }));
  await assert.rejects(
    () => srv.entry('broken'),
    (err) => {
      assert.equal(err.status, 422);
      assert.equal(err.message, 'entry · HTTP 422');
      assert.equal(err.error, 'entry evaluation failed');
      assert.equal(err.diagnostics.length, 1);
      assert.equal(err.diagnostics[0].code, 'E2-TEST');
      return true;
    }
  );
});

test('Renderer.collect vividly highlights AREFs, enforces remaining maxDepth on SREFs, and suppresses bitmap coverage when depth-truncated', () => {
  const fakeCtx = {
    setTransform() {},
    clearRect() {},
    save() {},
    restore() {},
    fillRect() {},
    strokeRect() {},
    beginPath() {},
    rect() {},
    clip() {},
    setLineDash() {},
    measureText: () => ({ width: 20 }),
    fillText() {},
    drawImage() {
      this.images++;
    },
    images: 0
  };
  const fakeCanvas = { clientWidth: 800, clientHeight: 600, width: 800, height: 600, getContext: () => fakeCtx };
  const leaf = {
    name: 'LEAF',
    bbox: [0, 0, 20, 20],
    refs: [],
    elements: [{ ld: '1,0', kind: 'Boundary', bbox: [0, 0, 20, 20] }],
    layers: [{ l: 0 }],
    texts: []
  };
  const mid = {
    name: 'MID',
    bbox: [0, 0, 50, 50],
    refs: [{ s: 2, src: '1/0', m: [1, 0, 0, 1, 5, 5] }],
    elements: [{ ld: '1,0', kind: 'Boundary', bbox: [0, 0, 50, 50] }],
    layers: [{ l: 0 }],
    texts: []
  };
  const top = {
    name: 'TOP',
    bbox: [0, 0, 400, 400],
    refs: [
      { s: 1, src: '0/0', m: [1, 0, 0, 1, 0, 0] },
      { s: 1, src: '0/1', m: [1, 0, 0, 1, 100, 0], cols: 2, rows: 2, dc: [80, 0], dr: [0, 80] }
    ],
    elements: [],
    layers: [],
    texts: []
  };
  const r = new Renderer(fakeCanvas, fakeCanvas);
  r.paint = () => {};
  r.scene = {
    structs: [top, mid, leaf],
    roots: [0],
    displayRoot: null,
    layers: [{ ld: [1, 0] }],
    tiles: []
  };
  r.vis = [true];
  r.entryVis = [true];
  r.res = { entries: [{ layers: [0] }], layers: [{ entries: [0], text: { color: 0, visible: false } }] };
  r.view = { cx: 150, cy: 150, s: 2 };
  const baseFrame = { W: 800, H: 600, dpr: 1, v: r.view, tick: 0 };

  // AREF highlight collects all 4 array elements + their LEAF children when maxDepth is null.
  r.maxDepth = null;
  r.lineHl = { structs: new Map(), refs: new Set(['0/1']) };
  const fAref = r.collect(baseFrame, [0], null, null);
  assert.equal(fAref.refBoxes.length, 1);
  assert.equal(fAref.hlRefInst.get(1).length, 4);
  assert.equal(fAref.hlRefInst.get(2).length, 4);

  // SREF highlight under maxDepth=2 draws MID (depth 1) vividly without re-expanding LEAF (depth 2).
  r.maxDepth = 2;
  r.lineHl = { structs: new Map(), refs: new Set(['0/0']) };
  const fDepth2 = r.collect(baseFrame, [0], null, null);
  assert.equal(fDepth2.hlRefInst.get(1).length, 1);
  assert.equal(fDepth2.hlRefInst.get(2), undefined);

  // SREF highlight under maxDepth=1 keeps MID collapsed (no vivid child expansion).
  r.maxDepth = 1;
  r.lineHl = { structs: new Map(), refs: new Set(['0/0']) };
  const fDepth1 = r.collect(baseFrame, [0], null, null);
  assert.equal(fDepth1.hlRefInst, null);

  // Bitmap coverage is suppressed when maxDepth truncates the hierarchy (maxDepth = 0).
  r.lineHl = null;
  r.maxDepth = 0;
  r.scene.tiles = [{ layer: [1, 0], x: 0, y: 0, w: 800, h: 600, img: {} }];
  r.scene.tileView = { cx: 150, cy: 150, s: 2, dpr: 1, w: 800, h: 600 };
  const origWin = globalThis.window;
  const origDoc = globalThis.document;
  const origGcs = globalThis.getComputedStyle;
  globalThis.window = { devicePixelRatio: 1 };
  globalThis.document = { createElement: () => ({ style: {} }), body: { append() {} } };
  globalThis.getComputedStyle = () => ({ color: '' });
  try {
    r.draw();
  } finally {
    globalThis.window = origWin;
    globalThis.document = origDoc;
    globalThis.getComputedStyle = origGcs;
  }
  assert.equal(fakeCtx.images, 0);
  assert.equal(r.lastFrame.frameBoxes.length, 1);
  assert.equal(r.lastFrame.depthTruncated, true);
});

test('grayscaleDim matches WebGL2 u_dim formula on light and dark backgrounds', () => {
  assert.equal(grayscaleDim(0xff0000, 0xffffff), (193 << 16) | (154 << 8) | 154);
  assert.equal(grayscaleDim(0xff0000, 0x090f17), (70 << 16) | (34 << 8) | 38);
  assert.equal(grayscaleDim(0xff0000, 0xffffff, 0.72), 0xcdcdcd);
  assert.equal(grayscaleDim(0xff0000, 0x090f17, 0.72), (28 << 16) | (32 << 8) | 38);
});

test('origin marker and coordinate axes draw independently of grid visibility', () => {
  for (const style of ['crosshair', 'circle-x']) {
    let lines = 0,
      arcs = 0,
      strokes = 0;
    const ctx = {
      save() {},
      restore() {},
      setTransform() {},
      setLineDash() {},
      beginPath() {},
      moveTo() {},
      lineTo() {
        lines++;
      },
      arc() {
        arcs++;
      },
      stroke() {
        strokes++;
      }
    };
    const settings = {
      shown: false,
      grid: { enabled: false, mode: 'dots' },
      dbu: { enabled: false, mode: 'dots' },
      origin: { enabled: true, style },
      axes: { enabled: true }
    };
    const res = paintOriginAndAxes(ctx, { W: 800, H: 600, dpr: 1, v: { cx: 0, cy: 0, s: 1 } }, settings);
    assert.deepEqual(res, { axesDrawn: true, originDrawn: true });
    assert.equal(strokes, 2);
    assert.equal(arcs, style === 'circle-x' ? 1 : 0);
    assert.equal(lines, 4);
  }
});

test('high-zoom double-float guard stays on GPU for normal designs and zoom bounds clamp scale', () => {
  const hiZoom = { v: { cx: 15000.25, cy: 5000.5, s: 60 }, dpr: 2, inst: new Map([[0, [[1, 0, 0, 1, 0, 0]]]]) };
  assert.equal(needsDouble([{ anchor: [0, 0] }], hiZoom), false);
  const extreme = { v: { cx: 20000000.5, cy: 0.5, s: 120 }, dpr: 1, inst: new Map([[0, [[1, 0, 0, 1, 0, 0]]]]) };
  assert.equal(needsDouble([{ anchor: [0, 0] }], extreme), true);
  const overview = { ...extreme, coverage:true, v:{cx:5000000,cy:0,s:0.00015} };
  assert.equal(needsDouble([{ anchor: [0, 0] }], overview), false);
  assert.equal(needsDouble([{ anchor: [0, 0] }], {...extreme, coverage:true}), true);
  assert.equal(needsDouble([{ anchor: [20000000, 0] }], extreme), false);

  const fakeCanvas = { clientWidth: 1000, clientHeight: 800, getContext: () => ({}) };
  const r = new Renderer(fakeCanvas, fakeCanvas);
  r.scene = { structs: [{ bbox: [0, 0, 10000, 8000], refs: [] }], roots: [0], layers: [] };
  const [minS, maxS] = r.scaleBounds();
  assert.equal(maxS, 40);
  assert.ok(minS > 0 && minS < 0.01);
  assert.equal(r.clampScale(1000), maxS);
  assert.equal(r.clampScale(1e-9), minS);
});

test('walk enforces maxDepth stop level for both SREF and AREF', () => {
  const leaf = { name: 'LEAF', bbox: [0, 0, 10, 10], refs: [] };
  const mid = { name: 'MID', bbox: [0, 0, 100, 100], refs: [{ s: 2, m: [1, 0, 0, 1, 10, 10] }] };
  const top = { name: 'TOP', bbox: [0, 0, 500, 500], refs: [{ s: 1, m: [1, 0, 0, 1, 0, 0] }] };
  const structs = [top, mid, leaf];
  const collectAt = (maxDepth) => {
    const inst = [],
      boxes = [];
    walk(
      structs,
      [0],
      1,
      [-10, -10, 600, 600],
      {
        inst: (si) => inst.push(structs[si].name),
        box: (_wb, si, _m, _p, stopped) => boxes.push([structs[si].name, !!stopped])
      },
      false,
      undefined,
      undefined,
      null,
      maxDepth
    );
    return { inst, boxes };
  };
  assert.deepEqual(collectAt(null), { inst: ['TOP', 'MID', 'LEAF'], boxes: [] });
  assert.deepEqual(collectAt(0), { inst: [], boxes: [['TOP', true]] });
  assert.deepEqual(collectAt(1), { inst: ['TOP'], boxes: [['MID', true]] });
  assert.deepEqual(collectAt(2), { inst: ['TOP', 'MID'], boxes: [['LEAF', true]] });
});

test('color scheme normalizes hex values and never touches storage when embedded', () => {
  assert.equal(normalizeHex('a1b2c3'), '#A1B2C3');
  assert.equal(normalizeHex('#bad'), null);
  const darkDefs = defaultsFor(true);
  const lightDefs = defaultsFor(false);
  assert.notEqual(darkDefs.background, lightDefs.background);
  assert.equal(normalizeScheme({ keyword: 'ff00aa', bad: 'zzz' }, false).keyword, '#FF00AA');
  assert.equal(normalizeScheme({ keyword: 'invalid' }, false).keyword, lightDefs.keyword);
  assert.equal(canvasGridDefault(false), '#000000');
  assert.equal(canvasGridDefault(true), '#FFFFFF');
  assert.ok(COLOR_FIELDS.some(([k]) => k === 'grid'));
  const s = createGridSettings();
  loadGridPrefs(s, true);
  saveGridPrefs(s, true);
  assert.equal(s.shown, false);
});

test('Renderer skips LOD and depth boxes for hidden subcells and swaps focus atomically in one frame', () => {
  const fakeCanvas = { clientWidth: 800, clientHeight: 600, width: 800, height: 600, getContext: () => ({}) };
  const leaf = { name: 'LEAF', bbox: [0, 0, 10, 10], refs: [], elements: [], layers: [{ l: 0 }], texts: [] };
  const top = {
    name: 'TOP',
    bbox: [0, 0, 1000, 1000],
    refs: [{ s: 1, src: '0/0', m: [1, 0, 0, 1, 50, 50] }],
    elements: [],
    layers: [],
    texts: []
  };
  const r = new Renderer(fakeCanvas, fakeCanvas);
  let frames = 0;
  r.frame = () => frames++;
  r.highlightChanged = () => {};
  r.scene = { structs: [top, leaf], roots: [0], layers: [{ ld: [1, 0] }], tiles: [] };
  r.view = { cx: 500, cy: 500, s: 0.1 }; // leaf (10 dbu * 0.1 = 1 px) falls into LOD box!

  // With layer visible: LOD box at s=0.1 and depthBox at maxDepth=1 are both emitted.
  r.vis = [true];
  r.visibleNodes = null;
  r.maxDepth = null;
  const fVisLod = r.collect({ W: 800, H: 600, dpr: 1, v: r.view, tick: 0 }, [0], null, null);
  assert.equal(fVisLod.boxes.length, 1);
  r.maxDepth = 1;
  const fVisDepth = r.collect({ W: 800, H: 600, dpr: 1, v: { cx: 500, cy: 500, s: 5 }, tick: 0 }, [0], null, null);
  assert.equal(fVisDepth.frameBoxes.length, 1);
  assert.equal(fVisDepth.depthTruncated, true);

  // With all layers hidden: ZERO LOD boxes and ZERO depth frames emitted!
  r.vis = [false];
  r.visibleNodes = null;
  r.maxDepth = null;
  const fHidLod = r.collect({ W: 800, H: 600, dpr: 1, v: r.view, tick: 0 }, [0], null, null);
  assert.equal(fHidLod.boxes.length, 0);
  r.maxDepth = 1;
  const fHidDepth = r.collect({ W: 800, H: 600, dpr: 1, v: { cx: 500, cy: 500, s: 5 }, tick: 0 }, [0], null, null);
  assert.equal(fHidDepth.frameBoxes.length, 0);

  // Visible, non-selectable layers retain LOD and depth frames while All-off suppresses both.
  const nonSelRes = {
    entries: [{ visible: true, selectable: false }],
    passes: [{ entry: 0, shapes: true, layers: [0], fill: 0xff0000, frame: null, cross: null, blink: false }],
    layers: [{ entries: [0], text: { visible: false }, pickable: false }]
  };
  r.stylesChanged = () => {};
  r.res = nonSelRes;
  r.entryVis = [true];
  r.vis = [false];
  r.reconcile();
  r.maxDepth = null;
  const fNonSelLod = r.collect({ W: 800, H: 600, dpr: 1, v: r.view, tick: 0 }, [0], null, null);
  assert.equal(r.visibleNode(1), false);
  assert.equal(r.drawnNode(1), true);
  assert.equal(fNonSelLod.boxes.length, 1);
  r.maxDepth = 1;
  const fNonSelDepth = r.collect({ W: 800, H: 600, dpr: 1, v: { cx: 500, cy: 500, s: 5 }, tick: 0 }, [0], null, null);
  assert.equal(fNonSelDepth.frameBoxes.length, 1);
  // Same check for v2 scenes using `s.physical`
  r.scene.structs[1].physical = new Map([[0, new Set(['1,0'])]]);
  r.reconcile();
  assert.equal(r.drawnNode(1), true);
  r.setEntryVisible(0, false);
  r.maxDepth = null;
  assert.equal(r.collect({ W: 800, H: 600, dpr: 1, v: r.view, tick: 0 }, [0], null, null).boxes.length, 0);
  r.maxDepth = 1;
  assert.equal(r.collect({ W: 800, H: 600, dpr: 1, v: { cx: 500, cy: 500, s: 5 }, tick: 0 }, [0], null, null).frameBoxes.length, 0);
  r.res = null;
  delete r.scene.structs[1].physical;

  // Atomic focus swap clears lineHl while setting sel (and vice versa) in ONE frame().
  frames = 0;
  const hl = { structs: new Map([[1, new Set(['0'])]]), refs: new Set() };
  r.setFocus({ sel: { kind: 'el', si: 1, el: 0 }, lineHl: null });
  assert.equal(frames, 1);
  assert.equal(r.sel.el, 0);
  assert.equal(r.lineHl, null);
  r.setFocus({ sel: null, lineHl: hl });
  assert.equal(frames, 2);
  assert.equal(r.sel, null);
  assert.equal(r.lineHl, hl);
  r.setFocus({ sel: { kind: 'el', si: 1, el: 1 }, lineHl: null });
  assert.equal(frames, 3);
  assert.equal(r.sel.el, 1);
  assert.equal(r.lineHl, null);
});

test('grid painter terminates safely at MAX_SAFE_INTEGER in both Dots and Lines modes', () => {
  for (const mode of ['dots', 'lines']) {
    let draws = 0;
    const ctx = {
      save() {},
      restore() {},
      setTransform() {},
      fillRect() {
        draws++;
      },
      drawImage() {
        draws++;
      }
    };
    const settings = { shown: true, grid: { enabled: true, mode }, dbu: { enabled: true, mode } };
    const extreme = paintGrid(
      ctx,
      { W: 800, H: 600, dpr: 1, v: { cx: Number.MAX_SAFE_INTEGER, cy: 0, s: 10 } },
      settings,
      1
    );
    assert.deepEqual(extreme, { gridDrawn: false, dbuDrawn: false });
    assert.equal(draws, 0);

    const negExtreme = paintGrid(
      ctx,
      { W: 800, H: 600, dpr: 1, v: { cx: 0, cy: -Number.MAX_SAFE_INTEGER, s: 10 } },
      settings,
      1
    );
    assert.deepEqual(negExtreme, { gridDrawn: false, dbuDrawn: false });
    assert.equal(draws, 0);

    const normal = paintGrid(ctx, { W: 800, H: 600, dpr: 1, v: { cx: 0, cy: 0, s: 10 } }, settings, 5);
    assert.deepEqual(normal, { gridDrawn: true, dbuDrawn: true });
    assert(draws > 0 && draws <= 80000);
  }
});

test('vendored CodeMirror bundle ships full third-party notices and reproducible build inputs', () => {
  const noticesUrl = new URL('../THIRD_PARTY_NOTICES.txt', import.meta.url);
  assert.equal(existsSync(noticesUrl), true);
  const notices = readFileSync(noticesUrl, 'utf8');
  const bundle = readFileSync(new URL('../ui/render/codemirror.js', import.meta.url), 'utf8');
  const required = [
    '@codemirror/autocomplete@6.20.4',
    '@codemirror/commands@6.11.2',
    '@codemirror/lang-python@6.2.1',
    '@codemirror/language@6.13.1',
    '@codemirror/search@6.7.3',
    '@codemirror/state@6.7.6',
    '@codemirror/streamparser@6.0.0',
    '@codemirror/view@6.44.3',
    '@lezer/common@1.5.7',
    '@lezer/highlight@1.2.5',
    '@lezer/lr@1.4.14',
    '@lezer/python@1.1.22',
    '@marijn/find-cluster-break@1.0.4',
    'crelt@1.0.7',
    'style-mod@4.1.5',
    'w3c-keyname@2.2.8',
    'Permission is hereby granted, free of charge'
  ];
  for (const needle of required) {
    assert(notices.includes(needle), `Missing notice entry in THIRD_PARTY_NOTICES.txt: ${needle}`);
    assert(bundle.includes(needle), `Missing embedded notice entry in staged codemirror.js: ${needle}`);
  }
  assert.equal(bundle.includes('THIRD_PARTY_NOTICES.txt'), false);
  for (const f of ['package.json', 'package-lock.json', 'entry.js', 'style-mod-csp.js', 'build.mjs']) {
    assert.equal(existsSync(new URL('../scripts/codemirror/' + f, import.meta.url)), true, `Missing ${f}`);
  }
  const pkg = JSON.parse(readFileSync(new URL('../scripts/codemirror/package.json', import.meta.url), 'utf8'));
  for (const [name, ver] of Object.entries({ ...pkg.dependencies, ...pkg.devDependencies })) {
    assert.match(ver, /^\d+\.\d+\.\d+$/, `Expected exact pinned version for ${name}, got ${ver}`);
  }
});

test('inspectHighlight streams 100x500 AREF x 1000 matching shapes in bounded O(1) memory', () => {
  const noopCanvas = { getContext: () => ({}) };
  const renderer = new Renderer(noopCanvas, noopCanvas);
  const childElements = [];
  const childIds = new Set();
  for (let i = 0; i < 1000; i++) {
    childElements.push({ ld: '1,0', kind: 'Boundary', bbox: [i * 2, 0, i * 2 + 1, 10] });
    childIds.add(String(i));
  }
  const child = { node: 1, name: 'UNIT', bbox: [0, 0, 2000, 10], refs: [], elements: childElements, layers: [], texts: [] };
  const sibling = { node: 2, name: 'OTHER', bbox: [0, 0, 10, 10], refs: [], elements: [], layers: [], texts: [] };
  const top = {
    node: 0,
    name: 'TOP',
    bbox: [0, 0, 100 * 3000, 500 * 100],
    refs: [
      {
        ordinal: '0',
        src: '0/0',
        s: 1,
        cols: 100,
        rows: 500,
        m: [1, 0, 0, 1, 0, 0],
        dc: [3000, 0],
        dr: [0, 100]
      }
    ],
    elements: [],
    layers: [],
    texts: []
  };
  renderer.scene = { structs: [top, child, sibling], roots: [0], layers: [{ ld: [1, 0] }] };
  renderer.vis = [true];
  renderer.lineHl = { structs: new Map([[1, childIds]]), refs: new Set() };

  // Offscreen viewport: finishes quickly without expanding 50,000 array placements x 1,000 elements.
  const t0 = performance.now();
  const offscreen = renderer.inspectHighlight([9e8, 9e8, 9e8 + 100, 9e8 + 100], { cx: 0, cy: 0 });
  const dtOff = performance.now() - t0;
  assert.equal(offscreen.anyVisible, false);
  assert.ok(offscreen.inScopeCount >= 1000);
  assert.ok(offscreen.focusBox && offscreen.unionBox);
  assert.equal(offscreen.truncated, false);
  assert.ok(dtOff < 200, `Offscreen AREF scan took too long: ${dtOff}ms`);

  // Viewport overlapping one array member short-circuits immediately.
  const t1 = performance.now();
  const onScreen = renderer.inspectHighlight([0, 0, 20, 20], { cx: 10, cy: 10 });
  const dtOn = performance.now() - t1;
  assert.equal(onScreen.anyVisible, true);
  assert.ok(dtOn < 200, `On-screen AREF scan took too long: ${dtOn}ms`);

  // Drilled into sibling cell with zero matches reports inScopeCount === 0.
  renderer.root = 2;
  const outside = renderer.inspectHighlight([0, 0, 20, 20], { cx: 10, cy: 10 });
  assert.equal(outside.inScopeCount, 0);
  assert.equal(outside.anyVisible, false);
  assert.equal(outside.focusBox, null);
});

test('inspectHighlight prefilters hidden layers on rotated 100x500 AREF and handles 20000 top-level matches', () => {
  const noopCanvas = { getContext: () => ({}) };
  const renderer = new Renderer(noopCanvas, noopCanvas);

  // Case 1 (P1): Rotated 100x500 AREF with 998 hidden + 2 visible shapes per instance,
  // viewport placed in the empty interior gap so own.localBox overlaps the viewport.
  const els = [
    { ld: '1,0', kind: 'Boundary', bbox: [0, 0, 10, 10] },
    { ld: '1,0', kind: 'Boundary', bbox: [1000, 1000, 1010, 1010] }
  ];
  const ids = new Set(['0', '1']);
  for (let i = 2; i < 1000; i++) {
    els.push({ ld: '2,0', kind: 'Boundary', bbox: [450, 450, 550, 550] });
    ids.add(String(i));
  }
  const child = { node: 1, name: 'ROT_UNIT', bbox: [0, 0, 1010, 1010], refs: [], elements: els, layers: [], texts: [] };
  const top = {
    node: 0,
    name: 'TOP',
    bbox: [-1010, 0, 100 * 100, 500 * 100],
    refs: [
      {
        ordinal: '0',
        src: '0/0',
        s: 1,
        cols: 100,
        rows: 500,
        m: [0, 1, -1, 0, 0, 0],
        dc: [1, 0],
        dr: [0, 1]
      }
    ],
    elements: [],
    layers: [],
    texts: []
  };
  renderer.scene = { structs: [top, child], roots: [0], layers: [{ ld: [1, 0] }, { ld: [2, 0] }] };
  renderer.vis = [true, false]; // layer (2,0) hidden!
  renderer.lineHl = { structs: new Map([[1, ids]]), refs: new Set() };

  const t0 = performance.now();
  const gap = renderer.inspectHighlight([-600, 400, -400, 600], { cx: -500, cy: 500, maxBoxes: 20000 });
  const dtGap = performance.now() - t0;
  assert.equal(gap.anyVisible, false);
  assert.equal(gap.truncated, true);
  assert.ok(gap.visitedBoxes <= 20000, `Expected <= 20000 visitedBoxes, got ${gap.visitedBoxes}`);
  assert.ok(gap.focusBox !== null);
  assert.ok(dtGap < 250, `Hidden-layer rotated AREF scan took too long: ${dtGap}ms`);

  // Case 2 (P2): 20,000 visible matching elements at top level must NOT exhaust traversal
  // budget during metadata prep or falsely report inScopeCount === 0.
  const bigEls = [];
  const bigIds = new Set();
  for (let i = 0; i < 20000; i++) {
    bigEls.push({ ld: '1,0', kind: 'Boundary', bbox: [10000 + i * 2, 0, 10001 + i * 2, 10] });
    bigIds.add(String(i));
  }
  const flatTop = {
    node: 0,
    name: 'FLAT20K',
    bbox: [10000, 0, 50000, 10],
    refs: [],
    elements: bigEls,
    layers: [],
    texts: []
  };
  renderer.scene = { structs: [flatTop], roots: [0], layers: [{ ld: [1, 0] }] };
  renderer.vis = [true];
  renderer.root = null;
  renderer.lineHl = { structs: new Map([[0, bigIds]]), refs: new Set() };

  const flatOffscreen = renderer.inspectHighlight([0, 0, 500, 500], { cx: 250, cy: 250, maxBoxes: 20000 });
  assert.equal(flatOffscreen.inScopeCount, 20000);
  assert.equal(flatOffscreen.anyVisible, false);
  assert.equal(flatOffscreen.truncated, false);
  assert.deepEqual(flatOffscreen.focusBox, [10000, 0, 10001, 10]);
  assert.deepEqual(flatOffscreen.unionBox, [10000, 0, 49999, 10]);
  assert.ok(flatOffscreen.visitedBoxes <= 10);

  const flatOnscreen = renderer.inspectHighlight([9995, -5, 10005, 15], { cx: 10000, cy: 5, maxBoxes: 20000 });
  assert.equal(flatOnscreen.inScopeCount, 20000);
  assert.equal(flatOnscreen.anyVisible, true);
  assert.equal(flatOnscreen.truncated, false);
  assert.ok(flatOnscreen.visitedBoxes <= 10);
});

test('transformed instance and coverage unavailability helpers classify errors cleanly', () => {
  assert.equal(hasTransformedRefs({ structs: [null, { refs: [{ transformed: false }] }] }), false);
  assert.equal(hasTransformedRefs({ structs: [null, { refs: [{ transformed: true }] }] }), true);
  assert.equal(
    hasUnsupportedBitmapTransforms({
      structs: [null, { refs: [{ strans: 0x8000, mag: 1, magExact: 1n, angle: 90, angleExact: 90n, transformed: true }] }]
    }),
    false
  );
  assert.equal(
    hasUnsupportedBitmapTransforms({
      structs: [null, { refs: [{ strans: 0, mag: 2, magExact: 2n, angle: 0, angleExact: 0n, transformed: true }] }]
    }),
    true
  );
  assert.equal(
    hasUnsupportedBitmapTransforms({
      structs: [null, { refs: [{ strans: 0, mag: 1, magExact: 1n, angle: 45, angleExact: 45n, transformed: true }] }]
    }),
    true
  );
  // Drilling into a clean subcell ignores unsupported transforms on unreachable ancestors.
  const drilled = {
    roots: [1],
    displayRoot: 2,
    structs: [
      null,
      { refs: [{ s: 2, mag: 2, magExact: 2n, unsupportedBitmap: true }] },
      { refs: [{ s: 3, strans: 0x8000, angleExact: 90n, magExact: 1n, unsupportedBitmap: false }] },
      { refs: [] }
    ]
  };
  assert.equal(hasUnsupportedBitmapTransforms(drilled), false);
  assert.equal(hasUnsupportedBitmapTransforms({ ...drilled, displayRoot: null }), true);
  assert.equal(isCoverageUnavailable(Error('Reduce')), true);
  assert.equal(isCoverageUnavailable(Error('Reduce instance count')), true);
  assert.equal(isCoverageUnavailable(Error('Transformed coverage unavailable')), true);
  assert.equal(isCoverageUnavailable(Error('Syntax error')), false);
});

test('zoom box is direction independent and clamps zero-height boxes', () => {
  const view = zoomView([100, -30], [-100, 30], 800, 600);
  assert.deepEqual(view, { cx: 0, cy: 0, s: 3.84 });
  assert.deepEqual(view, zoomView([-100, 30], [100, -30], 800, 600));
  assert.equal(zoomView([0, 0], [0.001, 0], 800, 600).s, 1e4);
});

test('4 CSS pixels latch drag, never issue a pick on return or middle drag', () => {
  const canvas = { focus() {}, setPointerCapture() {}, clientWidth: 500, clientHeight: 300 };
  const pans = [],
    picks = [],
    boxes = [];
  const noop = () => {};
  gestures(
    canvas,
    { toWorld: (x, y) => [x, y], panBy: (...v) => pans.push(v), setRubber: (b) => boxes.push(b) },
    { pick: (...v) => picks.push(v), schedule: noop, changing: noop, cursor: noop, close: noop }
  );
  const event = (button, x = 0) => ({
    button,
    pointerId: 1,
    offsetX: x,
    offsetY: 0,
    clientX: x,
    clientY: 0,
    preventDefault: noop
  });
  for (const button of [0, 1, 2]) {
    canvas.onpointerdown(event(button));
    canvas.onpointerup(event(button, 3.99));
    canvas.onpointerdown(event(button));
    canvas.onpointermove(event(button, 4));
    canvas.onpointerup(event(button));
  }
  assert.equal(picks.length, 2);
  assert.deepEqual(picks[1][1], [3.99, 0]);
  assert.deepEqual(boxes[0], [0, 0, 4, 0]);
  assert.equal(boxes.at(-1), null);
  assert.deepEqual(pans[0], [4, 0]);
});

test('hit labels distinguish primitives and instance paths under duplicated submissions', () => {
  const scene = {
    ids: ['root:0', 'root:1'],
    structs: [{ name: 'INV', elements: [{ kind: 'Boundary', bbox: [0, 1, 8, 10] }], bbox: [0, 0, 10, 20] }]
  };
  const hit = {
    node: 0,
    root: 1,
    path: [{ child: 0, element: '4', col: 3, row: 1 }],
    layers: [[68, 20]],
    ordinal: '0',
    kind: 'el'
  };
  assert.match(hitLabel(scene, hit, 'through'), /68\/20 · Boundary.*8 × 9/);
  assert.match(
    hitLabel(scene, { ...hit, ordinal: null, kind: 'inst' }, 'level'),
    /AREF.*root:1.*INV#4\[3,1\].*10 × 20/
  );
  // Instance hits format cleanly as AREF / SREF / cell name in BOTH level and through modes.
  assert.match(
    hitLabel(scene, { ...hit, ordinal: null, kind: 'inst', layers: [] }, 'through'),
    /^AREF · root:1 › INV#4\[3,1\] · 10 × 20/
  );
  assert.match(
    hitLabel(scene, { ...hit, path: [{ child: 0, element: '4' }], ordinal: null, kind: 'inst', layers: [] }, 'through'),
    /^SREF · root:1 › INV#4 · 10 × 20/
  );
  assert.match(
    hitLabel(scene, { ...hit, path: [], ordinal: null, kind: 'inst', layers: [] }, 'through'),
    /^INV · root:1 › INV · 10 × 20/
  );
});

test('unified highlight pipeline draws crisp solid outlines for both Pick and Find without wash or extra vector rects', () => {
  const leaf = {
    node: 1,
    name: 'LEAF',
    bbox: [0, 0, 20, 20],
    refs: [],
    texts: [],
    layers: [{ l: 0 }],
    elements: [{ ld: '1,0', bbox: [2, 2, 10, 10] }]
  };
  const top = {
    node: 0,
    name: 'TOP',
    bbox: [0, 0, 100, 100],
    refs: [{ s: 1, m: [1, 0, 0, 1, 10, 10], src: '0/0', ordinal: '0' }],
    texts: [],
    layers: [],
    elements: []
  };
  const scene = { structs: [top, leaf], roots: [0], layers: [{ ld: [1, 0] }], displayRoot: null };

  const captureOverlay = (setup) => {
    const ops = [];
    let dash = [];
    let lw = 1;
    let alpha = 1;
    const ctx = {
      setTransform() {},
      save() {},
      restore() { alpha = 1; },
      setLineDash(d) { dash = [...d]; },
      set lineWidth(v) { lw = v; },
      get lineWidth() { return lw; },
      set globalAlpha(v) { alpha = v; },
      get globalAlpha() { return alpha; },
      strokeRect(...args) { ops.push({ op: 'stroke', dash: [...dash], lw, alpha, args }); },
      fillRect(...args) { ops.push({ op: 'fill', dash: [...dash], lw, alpha, args }); }
    };
    const r = Object.assign(Object.create(Renderer.prototype), {
      ctx,
      scene,
      vis: [true],
      root: null,
      context: null,
      marks: [],
      sel: null,
      lineHl: null,
      maxDepth: null,
      view: { cx: 50, cy: 50, s: 2 },
      cv: { clientWidth: 400, clientHeight: 400 }
    });
    setup(r);
    const frame = r.collect({ W: 400, H: 400, dpr: 1, v: r.view, tick: 0, bg: '#000', ink: '#888', sel: '#ffb24d' }, [0], null, null);
    r.drawOverlay(frame);
    return { frame, ops };
  };

  // 1) Find placement highlight vs Direct Pick cell instance produce the exact same solid outline (no dash, no wash fill).
  const findRef = captureOverlay((r) => {
    r.lineHl = { structs: new Map(), refs: new Set(['0/0']) };
  });
  const pickInst = captureOverlay((r) => {
    r.sel = { kind: 'inst', si: 1, m: [1, 0, 0, 1, 10, 10], wb: [10, 10, 30, 30], path: [{ owner: 0, child: 1, element: '0' }] };
  });
  assert.equal(findRef.frame.hlInst.get(1).length, 1);
  assert.equal(pickInst.frame.hlInst.get(1).length, 1);
  assert.deepEqual(findRef.ops, pickInst.ops);
  assert.equal(findRef.ops.length, 1);
  assert.deepEqual(findRef.ops[0].dash, []);
  assert.equal(findRef.ops[0].lw, 2.5);
  assert.equal(findRef.ops.filter((o) => o.op === 'fill').length, 0);

  // 2) Hover/embed `marks` stays separate (dashed with faint wash).
  const marksOnly = captureOverlay((r) => {
    r.marks = [[10, 10, 30, 30]];
  });
  assert.equal(marksOnly.ops.filter((o) => o.op === 'fill').length, 1);
  assert.deepEqual(marksOnly.ops.find((o) => o.op === 'stroke').dash, [6, 4]);

  // 3) In vector mode (no tiles, no findings), neither Pick nor Find emits extra element overlay strokeRects.
  const findElVec = captureOverlay((r) => {
    r.lineHl = { structs: new Map([[1, new Set(['0'])]]), refs: new Set() };
  });
  const pickElVec = captureOverlay((r) => {
    r.sel = { kind: 'el', si: 1, el: '0', els: new Set(['0']), m: [1, 0, 0, 1, 10, 10], wb: [12, 12, 20, 20] };
  });
  assert.equal(findElVec.ops.length, 0);
  assert.equal(pickElVec.ops.length, 0);

  // 4) In tile/coverage mode (`outlines` truthy), BOTH Find and Pick emit crisp solid overlay element rects.
  scene.tiles = [{ l: 0 }];
  const findElTile = captureOverlay((r) => {
    r.lineHl = { structs: new Map([[1, new Set(['0'])]]), refs: new Set() };
  });
  const pickElTile = captureOverlay((r) => {
    r.sel = { kind: 'el', si: 1, el: '0', els: new Set(['0']), m: [1, 0, 0, 1, 10, 10], wb: [12, 12, 20, 20] };
  });
  assert.equal(findElTile.ops.length, 1);
  assert.equal(pickElTile.ops.length, 1);
  assert.deepEqual(findElTile.ops[0].dash, []);
  assert.deepEqual(pickElTile.ops[0].dash, []);
});

test('hit-list signature and repeated-click cycling handle identical lists, changes, manual jump, and resets', () => {
  const h0 = { root: 0, node: 1, kind: 'el', ordinal: '0', path: [{ owner: 0, element: '0', child: 1, col: null, row: null }] };
  const h1 = { root: 0, node: 1, kind: 'el', ordinal: '1', path: [{ owner: 0, element: '0', child: 1, col: null, row: null }] };
  const h2 = { root: 0, node: 2, kind: 'el', ordinal: '0', path: [{ owner: 0, element: '1', child: 2, col: 1, row: 2 }] };
  const sigA = hitListSignature([h0, h1, h2]);
  const sigAClone = hitListSignature([
    { ...h0, path: [{ ...h0.path[0] }] },
    { ...h1, path: [{ ...h1.path[0] }] },
    { ...h2, path: [{ ...h2.path[0] }] }
  ]);
  assert.equal(sigA, sigAClone);
  assert.notEqual(hitSignature(h0), hitSignature(h1));
  assert.notEqual(sigA, hitListSignature([h1, h0, h2]));
  assert.notEqual(sigA, hitListSignature([h0, h1, { ...h2, path: [{ ...h2.path[0], row: 3 }] }]));

  // Identical hit list cycles 0 -> 1 -> 2 -> 0
  let idx = nextCycleIndex(null, -1, sigA, 3, false);
  assert.equal(idx, 0);
  idx = nextCycleIndex(sigA, idx, sigA, 3, true);
  assert.equal(idx, 1);
  idx = nextCycleIndex(sigA, idx, sigA, 3, true);
  assert.equal(idx, 2);
  idx = nextCycleIndex(sigA, idx, sigA, 3, true);
  assert.equal(idx, 0);

  // Manual click on index 1 resumes cycling at index 2
  assert.equal(nextCycleIndex(sigA, 1, sigA, 3, true), 2);
  // Changed hit list resets to 0
  const sigB = hitListSignature([h1, h2]);
  assert.equal(nextCycleIndex(sigA, 1, sigB, 2, true), 0);
  // Cleared focus (Esc / Find / empty click -> hasSelection=false or prevSig=null) resets to 0
  assert.equal(nextCycleIndex(sigA, 1, sigA, 3, false), 0);
  assert.equal(nextCycleIndex(null, -1, sigA, 3, true), 0);
  assert.equal(nextCycleIndex(sigA, 0, '', 0, true), -1);
});

test('pickQuery stop_depth, maxDepth reconcile, and maxDepth-bounded inspectHighlight behave consistently', () => {
  const req = { window: ['0', '0', '10', '10'], layers: [[1, 0]] };
  const qAll = pickQuery(0, req, 'through', null);
  assert.equal('stop_depth' in qAll, false);
  const q0 = pickQuery(0, req, 'through', 0);
  assert.equal(q0.stop_depth, 0);
  const q2 = pickQuery(0, req, 'level', 2);
  assert.equal(q2.stop_depth, 2);

  // 3-level hierarchy: TOP (0) -> MID (1) -> LEAF (2)
  const leaf = {
    node: 2,
    name: 'LEAF',
    bbox: [0, 0, 10, 10],
    refs: [],
    texts: [],
    layers: [{ l: 0 }],
    elements: [{ ld: '1,0', bbox: [0, 0, 10, 10] }]
  };
  const mid = {
    node: 1,
    name: 'MID',
    bbox: [0, 0, 20, 20],
    refs: [{ s: 2, m: [1, 0, 0, 1, 0, 0], src: '1/0', ordinal: '0' }],
    texts: [],
    layers: [{ l: 0 }],
    elements: [{ ld: '1,0', bbox: [0, 0, 20, 20] }]
  };
  const top = {
    node: 0,
    name: 'TOP',
    bbox: [0, 0, 50, 50],
    refs: [{ s: 1, m: [1, 0, 0, 1, 0, 0], src: '0/0', ordinal: '0' }],
    texts: [],
    layers: [{ l: 0 }],
    elements: [{ ld: '1,0', bbox: [0, 0, 50, 50] }]
  };
  const scene = { structs: [top, mid, leaf], roots: [0], layers: [{ ld: [1, 0] }] };

  // occurrence() computes relDepth relative to drill trail depth
  const hitMidEl = { node: 1, ordinal: '0', root: 0, kind: 'el', path: [{ owner: 0, child: 1, element: '0' }] };
  assert.equal(occurrence(scene, hitMidEl, 0).relDepth, 1);
  assert.equal(occurrence(scene, hitMidEl, 1).relDepth, 0);

  let deselected = 0;
  const r = Object.assign(Object.create(Renderer.prototype), {
    scene,
    vis: [true],
    root: null,
    maxDepth: null,
    view: { cx: 25, cy: 25, s: 1 },
    highlightChanged() {},
    frame() {},
    onDeselect() { deselected++; }
  });

  // maxDepth=1 keeps TOP element (relDepth 0) and MID instance (relDepth 1), deselects MID element (relDepth 1) and LEAF inst (relDepth 2).
  r.maxDepth = 1;
  assert.equal(r.withinDepth({ kind: 'el', relDepth: 0 }), true);
  assert.equal(r.withinDepth({ kind: 'inst', relDepth: 1 }), true);
  assert.equal(r.withinDepth({ kind: 'el', relDepth: 1 }), false);
  assert.equal(r.withinDepth({ kind: 'inst', relDepth: 2 }), false);

  // maxDepth=0 hides root element and any subcell, keeps root box (relDepth 0, inst).
  r.maxDepth = 0;
  assert.equal(r.withinDepth({ kind: 'inst', relDepth: 0 }), true);
  assert.equal(r.withinDepth({ kind: 'el', relDepth: 0 }), false);
  assert.equal(r.withinDepth({ kind: 'inst', relDepth: 1 }), false);

  // reconcile() clears selection hidden by maxDepth and fires onDeselect.
  r.maxDepth = null;
  r.sel = occurrence(scene, hitMidEl, 0); // relDepth=1, kind='el'
  r.reconcile();
  assert.notEqual(r.sel, null);
  assert.equal(deselected, 0);
  r.maxDepth = 1;
  r.reconcile();
  assert.equal(r.sel, null);
  assert.equal(deselected, 1);

  // inspectHighlight respects maxDepth: LEAF element (depth 2) is in-scope at maxDepth=null, out-of-scope at maxDepth=2.
  r.lineHl = { structs: new Map([[2, new Set(['0'])]]), refs: new Set() };
  r.maxDepth = null;
  assert.equal(r.inspectHighlight([0, 0, 50, 50]).inScopeCount, 1);
  r.maxDepth = 2;
  assert.equal(r.inspectHighlight([0, 0, 50, 50]).inScopeCount, 0);
  // Explicit maxDepth: null override distinguishes depth-hidden matches from drilled-cell exclusion.
  assert.equal(r.inspectHighlight([0, 0, 50, 50], { maxDepth: null }).inScopeCount, 1);
  // Direct child placement ref (refDepth=1) IS in-scope at maxDepth=1, out-of-scope at maxDepth=0.
  r.lineHl = { structs: new Map(), refs: new Set(['0/0']) };
  r.maxDepth = 1;
  assert.equal(r.inspectHighlight([0, 0, 50, 50]).inScopeCount, 1);
  r.maxDepth = 0;
  assert.equal(r.inspectHighlight([0, 0, 50, 50]).inScopeCount, 0);
});

test('gdsReal8ExactInt decodes exact integers and rejects 56-bit fractional mantissas', () => {
  const real8 = (...bytes) => gdsReal8ExactInt(new DataView(Uint8Array.from(bytes).buffer), 0);
  // 0.0, 1.0, -1.0, 90.0, -90.0, 360.0
  assert.equal(real8(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00), 0n);
  assert.equal(real8(0x41, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00), 1n);
  assert.equal(real8(0xc1, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00), -1n);
  assert.equal(real8(0x42, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00), 90n);
  assert.equal(real8(0xc2, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00), -90n);
  assert.equal(real8(0x43, 0x16, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00), 360n);
  // 0.5 and 45.5 are fractional -> null
  assert.equal(real8(0x40, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00), null);
  assert.equal(real8(0x42, 0x2d, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00), null);
  // 90 + 2^-48 rounds to 90.0 in IEEE-754 float64, but 56-bit exact decode catches the low bit!
  assert.equal(real8(0x42, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01), null);
  // 1 + 2^-52 and 2 + 2^-52 (the latter rounds to 2.0 in float64) both reject cleanly.
  assert.equal(real8(0x41, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01), null);
  assert.equal(real8(0x41, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01), null);
  // Large integer exponent (exp=15 -> shift=4): 0x10_00_00_00_00_00_00 << 4
  assert.equal(real8(0x4f, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00), 0x100000000000000n);
});

test('d4Child and arefSteps match exact D4 composition, absolute angles, and AREF pitch divisibility', () => {
  const id = [1, 0, 0, 1];
  const d4Cases = [
    [{ strans: 0, angleExact: 0n }, [1, 0, 0, 1]],
    [{ strans: 0, angleExact: 90n }, [0, -1, 1, 0]],
    [{ strans: 0, angleExact: 180n }, [-1, 0, 0, -1]],
    [{ strans: 0, angleExact: 270n }, [0, 1, -1, 0]],
    [{ strans: 0, angleExact: -90n }, [0, 1, -1, 0]],
    [{ strans: 0, angleExact: 720n }, [1, 0, 0, 1]],
    [{ strans: 0x8000, angleExact: 0n }, [1, 0, 0, -1]],
    [{ strans: 0x8000, angleExact: 90n }, [0, 1, 1, 0]],
    [{ strans: 0x8000, angleExact: 180n }, [-1, 0, 0, 1]],
    [{ strans: 0x8000, angleExact: 270n }, [0, -1, -1, 0]]
  ];
  for (const [ref, expected] of d4Cases) {
    const got = d4Child(id, { magExact: 1n, ...ref });
    assert.deepEqual(got, expected);
    for (const v of got) assert.equal(Object.is(v, -0), false);
  }
  // Nested composition: parent R90 [0,-1,1,0] * child MX [1,0,0,-1] = [0,1,1,0] (MXR90)
  assert.deepEqual(d4Child([0, -1, 1, 0], { strans: 0x8000, angleExact: 0n, magExact: 1n }), [0, 1, 1, 0]);
  // Nested composition: parent MY [-1,0,0,1] * child R90 [0,-1,1,0] = [0,1,1,0]
  assert.deepEqual(d4Child([-1, 0, 0, 1], { strans: 0, angleExact: 90n, magExact: 1n }), [0, 1, 1, 0]);
  // Absolute angle (strans & 2) drops parent rotation but inherits parent reflection parity.
  assert.deepEqual(d4Child([0, -1, 1, 0], { strans: 0x0002, angleExact: 90n, magExact: 1n }), [0, -1, 1, 0]);
  assert.deepEqual(d4Child([1, 0, 0, -1], { strans: 0x0002, angleExact: 90n, magExact: 1n }), [0, 1, 1, 0]);
  assert.deepEqual(d4Child([1, 0, 0, -1], { strans: 0x8002, angleExact: 90n, magExact: 1n }), [0, -1, 1, 0]);
  // Rejections: non-unit mag, fractional magExact, non-90 angle, fractional angleExact, unknown strans bits.
  assert.equal(d4Child(id, { strans: 0, magExact: 2n, angleExact: 0n }), null);
  assert.equal(d4Child(id, { strans: 0, magExact: null, angleExact: 0n }), null);
  assert.equal(d4Child(id, { strans: 0, magExact: 1n, angleExact: 45n }), null);
  assert.equal(d4Child(id, { strans: 0, magExact: 1n, angleExact: null }), null);
  assert.equal(d4Child(id, { strans: 0x0001, magExact: 1n, angleExact: 0n }), null);
  assert.equal(d4Child(id, { strans: 0x0008, magExact: 1n, angleExact: 0n }), null);

  // AREF exact divisibility vs fractional pitch
  assert.deepEqual(
    arefSteps({ cols: 3, rows: 2, arefPoints: [[10, 20], [40, 20], [10, 50]] }),
    { cols: 3, rows: 2, ox: 10n, oy: 20n, dcx: 10n, dcy: 0n, drx: 0n, dry: 15n }
  );
  assert.equal(arefSteps({ cols: 3, rows: 2, arefPoints: [[10, 20], [41, 20], [10, 50]] }), null);
  assert.equal(arefSteps({ cols: 0, rows: 2, arefPoints: [[0, 0], [0, 0], [0, 10]] }), null);
  assert.equal(isD4BitmapRef({ strans: 0x8000, magExact: 1n, angleExact: 270n, cols: 2, rows: 2, arefPoints: [[0, 0], [20, 0], [0, 20]] }), true);
  assert.equal(isD4BitmapRef({ strans: 0, magExact: 1n, angleExact: 0n, cols: 3, rows: 1, arefPoints: [[0, 0], [10, 0], [0, 10]] }), false);
});

test('planWasmPages emits composed D4 transforms, guards i64 and 256-page caps, and degrades cleanly', () => {
  const leaf = { refs: [], physical: new Map([[0, new Set(['1,0'])]]) };
  const mid = {
    refs: [
      {
        s: 3,
        strans: 0x8000,
        magExact: 1n,
        angleExact: 0n,
        cols: 2,
        rows: 1,
        arefPoints: [[10, 20], [30, 20], [10, 40]]
      }
    ],
    physical: new Map()
  };
  const top = {
    refs: [
      { s: 3, strans: 0, magExact: 1n, angleExact: 0n, origin: [5, 7] },
      { s: 2, strans: 0, magExact: 1n, angleExact: 90n, origin: [100, 200] }
    ],
    physical: new Map()
  };
  const scene = { displayRoot: null, structs: [, top, mid, leaf] };
  const info = {
    roots: [1],
    nodes: [1, 2, 3].map((node) => ({ node, pages: ['p' + node], segment: 's' + node, default_provenance: 'o' + node }))
  };
  const begin = { layer: [1, 0] };

  const planned = planWasmPages(begin, scene, info, true);
  assert.equal(planned.tilesError, null);
  assert.equal(planned.pages.length, 3);
  // First ref is identity: transform omitted.
  assert.equal('transform' in planned.pages[0], false);
  assert.deepEqual(planned.pages[0].offset, ['5', '7']);
  // Parent R90 [0,-1,1,0] at (100,200) acting on child AREF origins (10,20) and (20,20):
  // (100 + 0*10 - 1*20, 200 + 1*10 + 0*20) = (80, 210) and (80, 220), composed transform R90*MX = [0,1,1,0].
  assert.deepEqual(planned.pages[1].offset, ['80', '210']);
  assert.deepEqual(planned.pages[1].transform, [0, 1, 1, 0]);
  assert.deepEqual(planned.pages[2].offset, ['80', '220']);
  assert.deepEqual(planned.pages[2].transform, [0, 1, 1, 0]);

  // 256 pages succeeds; 257 pages throws in bitmap mode and falls back to deduplicated local pages in vector mode.
  const makeArrayScene = (cols, rows) => ({
    displayRoot: null,
    structs: [
      ,
      {
        refs: [{ s: 2, strans: 0, magExact: 1n, angleExact: 90n, cols, rows, arefPoints: [[0, 0], [cols * 10, 0], [0, rows * 10]] }],
        physical: new Map()
      },
      leaf
    ]
  });
  const arrayInfo = {
    roots: [1],
    nodes: [1, 2].map((node) => ({ node, pages: ['p' + node], segment: 's' + node, default_provenance: 'o' + node }))
  };
  const at256 = planWasmPages(begin, makeArrayScene(16, 16), arrayInfo, true);
  assert.equal(at256.pages.length, 256);
  assert.equal(at256.tilesError, null);

  assert.throws(() => planWasmPages(begin, makeArrayScene(17, 16), arrayInfo, true), /Reduce instance count/);
  const over256Vec = planWasmPages(begin, makeArrayScene(17, 16), arrayInfo, false);
  assert.equal(over256Vec.pages.length, 1);
  assert.deepEqual(over256Vec.pages[0].offset, ['0', '0']);
  assert.equal('transform' in over256Vec.pages[0], false);
  assert.equal(over256Vec.tilesError, 'Reduce instance count');

  // Non-D4 ref throws Transformed coverage unavailable in bitmap mode, degrades cleanly in vector mode.
  const nonD4Scene = {
    displayRoot: null,
    structs: [, { refs: [{ s: 2, strans: 0, magExact: 1n, angleExact: 45n, origin: [0, 0] }], physical: new Map() }, leaf]
  };
  assert.throws(() => planWasmPages(begin, nonD4Scene, arrayInfo, true), /Transformed coverage unavailable/);
  const nonD4Vec = planWasmPages(begin, nonD4Scene, arrayInfo, false);
  assert.equal(nonD4Vec.pages.length, 1);
  assert.equal(nonD4Vec.tilesError, 'Transformed coverage unavailable');

  // i64 overflow check
  assert.equal(fitsI64(I64_MAX), true);
  assert.equal(fitsI64(I64_MIN), true);
  assert.equal(fitsI64(I64_MAX + 1n), false);
  assert.equal(fitsI64(I64_MIN - 1n), false);
  // Deeply chained 2^52 offsets exceed i64 (2^63 - 1) after 2048 steps; test via big AREF step exceeding i64.
  const bigStepScene = {
    displayRoot: null,
    structs: [
      ,
      {
        refs: [{ s: 2, strans: 0, magExact: 1n, angleExact: 0n, cols: 2, rows: 1, origin: [0, 0], dc: [4503599627370496, 0], dr: [0, 0] }],
        physical: new Map()
      },
      {
        refs: [{ s: 3, strans: 0, magExact: 1n, angleExact: 0n, cols: 2049, rows: 1, origin: [0, 0], dc: [4503599627370496, 0], dr: [0, 0] }],
        physical: new Map()
      },
      leaf
    ]
  };
  assert.throws(() => planWasmPages(begin, bigStepScene, info, true), /Reduce instance count/);
});

test('planWasmPages enforces the 64 KiB serialized control limit for 13x16, 14x16, 16x16, and 17x16 rotated AREFs', () => {
  const h64 = (c) => c.repeat(64);
  const leaf = { refs: [], physical: new Map([[0, new Set(['1,0'])]]) };
  const info = {
    content: h64('a'),
    roots: [1],
    nodes: [
      { node: 1, pages: [], segment: h64('b'), default_provenance: h64('c') },
      { node: 2, pages: [h64('d')], segment: h64('e'), default_provenance: h64('f') }
    ]
  };
  const begin = {
    revision: '1',
    view: '2',
    request: '3',
    tx_id: '3',
    group: 0,
    op: 'tx_begin',
    layer: [1, 0],
    covered_box: ['0', '0', '1024', '768'],
    step: 1,
    target: 'tiles',
    plane_mask: 63,
    expected: null
  };
  const makeScene = (cols) => ({
    displayRoot: null,
    structs: [
      ,
      {
        refs: [{ s: 2, strans: 0, magExact: 1n, angleExact: 90n, cols, rows: 16, arefPoints: [[0, 0], [cols * 3000, 0], [0, 48000]] }],
        physical: new Map()
      },
      leaf
    ]
  });

  // 13x16 (208 pages) fits under 65,536 B and succeeds in both vector and bitmap modes.
  const p13Bmp = planWasmPages(begin, makeScene(13), info, true);
  assert.equal(p13Bmp.pages.length, 208);
  assert.equal(p13Bmp.tilesError, null);
  assert.ok(controlBytes(renderControl(begin, info, true, p13Bmp.pages)) <= 65536);
  const p13Vec = planWasmPages({ ...begin, target: 'vectors', kinds: 15 }, makeScene(13), info, false);
  assert.equal(p13Vec.pages.length, 208);
  assert.equal(p13Vec.tilesError, null);

  // 14x16 (224 pages), 16x16 (256 pages), and 17x16 (272 pages) exceed 64 KiB or 256 pages:
  // explicit bitmap throws Reduce instance count; vector/auto deduplicates to 1 local page <= 65,536 B.
  for (const cols of [14, 16, 17]) {
    const sc = makeScene(cols);
    assert.throws(() => planWasmPages(begin, sc, info, true), /Reduce instance count/);
    const vecBegin = { ...begin, target: 'vectors', kinds: 15 };
    const vec = planWasmPages(vecBegin, sc, info, false);
    assert.equal(vec.pages.length, 1);
    assert.equal(vec.tilesError, 'Reduce instance count');
    assert.ok(controlBytes(renderControl(vecBegin, info, false, vec.pages)) <= 65536);
  }
});

test('large exact GDS REAL8 angle 18014398509482370 maps to exact 90 degrees in both vector refMatrix and bitmap d4Child', () => {
  // 18014398509482370 = 2^54 + 386 = 0x40000000000182: exp=14 (0x4e), mant=0x40000000000182.
  const buf = new DataView(Uint8Array.from([0x4e, 0x40, 0x00, 0x00, 0x00, 0x00, 0x01, 0x82]).buffer);
  const exact = gdsReal8ExactInt(buf, 0);
  assert.equal(exact, 18014398509482370n);
  // Floating-point reduction loses 2 degrees (88 instead of 90) due to IEEE-754 53-bit rounding!
  assert.equal(Number(exact) % 360, 88);
  // Both vector refMatrix and bitmap d4Child use exact reduction -> exact 90 degrees!
  const vm = refMatrix(0, 1, Number(exact), 10, 20, exact);
  assert.deepEqual(vm, [0, 1, -1, 0, 10, 20]);
  const bm = d4Child([1, 0, 0, 1], { strans: 0, magExact: 1n, angleExact: exact });
  assert.deepEqual(bm, [0, -1, 1, 0]);
});

test('composeRef, worldBox, walk, pathMatrix, pick, pickLevel, occurrence, and inspectHighlight align with abs_angle and abs_mag', () => {
  // Exact review repro: Leaf box [10000, 0, 14000, 1000] placed with angle=0, abs_angle=True inside R90 parent.
  const leaf = {
    node: 3,
    name: 'LEAF',
    ownBbox: [10000, 0, 14000, 1000],
    bbox: [10000, 0, 14000, 1000],
    refs: [],
    elements: [{ ld: '1,0', kind: 'Boundary', bbox: [10000, 0, 14000, 1000] }],
    layers: [{ l: 0, rectsArr: Float64Array.from([10000, 0, 14000, 1000]), rectElArr: ['0'] }],
    texts: []
  };
  const mid = {
    node: 2,
    name: 'MID',
    ownBbox: null,
    bbox: [10000, 0, 14000, 1000],
    refs: [{ ordinal: '0', src: '2/0', s: 3, strans: 2, mag: 1, angle: 0, m: [1, 0, 0, 1, 0, 0] }],
    elements: [],
    layers: [],
    texts: []
  };
  const top = {
    node: 1,
    name: 'TOP',
    ownBbox: null,
    bbox: [10000, 0, 14000, 1000],
    refs: [{ ordinal: '0', src: '1/0', s: 2, strans: 0, mag: 1, angle: 90, m: [0, 1, -1, 0, 0, 0] }],
    elements: [],
    layers: [],
    texts: []
  };
  const structs = [, top, mid, leaf];

  assert.deepEqual(worldBox(structs, 1, IDENT), [10000, 0, 14000, 1000]);
  assert.deepEqual(worldBox(structs, 2, [0, 1, -1, 0, 0, 0]), [10000, 0, 14000, 1000]);
  assert.deepEqual(refBox(structs, 1, 0, IDENT), [10000, 0, 14000, 1000]);
  assert.deepEqual(pathMatrix(structs, [{ si: 1 }, { si: 1, ri: 0 }, { si: 2, ri: 0 }]), [1, 0, 0, 1, 0, 0]);

  // walk() on true viewport [9000, -1000, 15000, 2000] reaches LEAF at identity (not culled by naive R90 box).
  const visited = [];
  walk(structs, [1], 1, [9000, -1000, 15000, 2000], {
    inst: (si, m) => visited.push([si, m]),
    box() {}
  });
  assert.deepEqual(visited, [
    [1, [1, 0, 0, 1, 0, 0]],
    [2, [0, 1, -1, 0, 0, 0]],
    [3, [1, 0, 0, 1, 0, 0]]
  ]);
  // pick() and pickLevel() hit the true location (12000, 500) and miss the broken rotated location (-500, 12000).
  assert.equal(pick(structs, [1], 1, [true], 12000, 500).length, 1);
  assert.equal(pick(structs, [1], 1, [true], -500, 12000).length, 0);
  assert.equal(pickLevel(structs, 1, IDENT, [{ si: 1 }], 1, [true], 12000, 500).length, 1);
  assert.equal(pickLevel(structs, 1, IDENT, [{ si: 1 }], 1, [true], -500, 12000).length, 0);

  // occurrence() and Renderer.inspectHighlight() both place the instance & highlighted element at [10000, 0, 14000, 1000].
  const scene = { structs, roots: [1], layers: [{ ld: [1, 0] }] };
  const occInst = occurrence(scene, { node: 2, ordinal: null, root: 0, path: [{ owner: 1, child: 2, element: '0' }] }, 0);
  assert.deepEqual(occInst.wb, [10000, 0, 14000, 1000]);
  const occEl = occurrence(
    scene,
    { node: 3, ordinal: '0', root: 0, path: [{ owner: 1, child: 2, element: '0' }, { owner: 2, child: 3, element: '0' }] },
    0,
    { kind: 'Boundary', dimensions: { min: ['10000', '0'], max: ['14000', '1000'] } }
  );
  assert.deepEqual(occEl.wb, [10000, 0, 14000, 1000]);
  const noopCanvas = { getContext: () => ({}) };
  const renderer = new Renderer(noopCanvas, noopCanvas);
  renderer.scene = scene;
  renderer.vis = [true];
  renderer.lineHl = { structs: new Map([[3, new Set(['0'])]]), refs: new Set() };
  const hlHit = renderer.inspectHighlight([9000, -1000, 15000, 2000], { cx: 12000, cy: 500 });
  assert.equal(hlHit.anyVisible, true);
  assert.deepEqual(hlHit.unionBox, [10000, 0, 14000, 1000]);

  // Mirrored parent + abs_angle parity, multi-level nesting, and abs_mag composition match impl/Orientation::child & effect.rs.
  assert.deepEqual(composeRef([1, 0, 0, -1, 0, 6000], { strans: 2, m: [0, 1, -1, 0, 0, 0] }), [0, 1, 1, 0, 0, 6000]);
  assert.deepEqual(composeRef([1, 0, 0, -1, 0, 0], { strans: 0x8002, m: [0, 1, 1, 0, 0, 0] }), [0, 1, -1, 0, 0, 0]);
  assert.deepEqual(composeRef([0, 2, -2, 0, 0, 0], { strans: 2, m: [3, 0, 0, 3, 0, 0] }), [6, 0, 0, 6, 0, 0]);
  assert.deepEqual(composeRef([0, 2, -2, 0, 0, 0], { strans: 6, m: [3, 0, 0, 3, 0, 0] }), [3, 0, 0, 3, 0, 0]);
  assert.deepEqual(composeRef([0, 2, -2, 0, 0, 0], { strans: 4, m: [0, 3, -3, 0, 0, 0] }), [-3, 0, 0, -3, 0, 0]);

  // AREF with abs_angle=True inside R90 parent: origins rotate by R90 while leaf stays unrotated (angle=0).
  const arefMid = {
    node: 4,
    name: 'AREF_MID',
    ownBbox: null,
    bbox: null,
    refs: [{ ordinal: '0', src: '4/0', s: 3, strans: 2, mag: 1, angle: 0, m: [1, 0, 0, 1, 0, 0], cols: 2, rows: 1, dc: [5000, 0], dr: [0, 5000] }],
    elements: [],
    layers: [],
    texts: []
  };
  const arefTop = {
    node: 5,
    name: 'AREF_TOP',
    ownBbox: null,
    bbox: null,
    refs: [{ ordinal: '0', src: '5/0', s: 4, strans: 0, mag: 1, angle: 90, m: [0, 1, -1, 0, 0, 0] }],
    elements: [],
    layers: [],
    texts: []
  };
  const arefStructs = [, top, mid, leaf, arefMid, arefTop];
  // Element (0,0) at (0,0) -> [10000..14000, 0..1000]; element (1,0) origin R90*(5000,0) = (0,5000) -> [10000..14000, 5000..6000].
  assert.deepEqual(worldBox(arefStructs, 5, IDENT), [10000, 0, 14000, 6000]);
  assert.deepEqual(refBox(arefStructs, 4, 0, [0, 1, -1, 0, 0, 0], 1, 0), [10000, 5000, 14000, 6000]);
  const hitAref1 = pick(arefStructs, [5], 1, [true], 12000, 5500);
  assert.equal(hitAref1.length, 1);
  assert.deepEqual(hitAref1[0].m, [1, 0, 0, 1, 0, 5000]);
});

test('pickLevel checks actual member containment for skewed abs_angle AREFs', () => {
  // Exact PR #227 R2 repro: R90 parent, Leaf (10,0)-(14,1), child abs_angle=True, angle=0,
  // cols=2, rows=2, col_step=(3,0), row_step=(4,5).
  const leaf = {
    node: 2,
    name: 'LEAF',
    ownBbox: [10000, 0, 14000, 1000],
    bbox: [10000, 0, 14000, 1000],
    refs: [],
    elements: [],
    layers: [],
    texts: []
  };
  const mid = {
    node: 1,
    name: 'MID',
    ownBbox: null,
    bbox: null,
    refs: [
      {
        ordinal: '0',
        src: '1/0',
        s: 2,
        strans: 2,
        mag: 1,
        angle: 0,
        m: [1, 0, 0, 1, 0, 0],
        cols: 2,
        rows: 2,
        dc: [3000, 0],
        dr: [4000, 5000]
      }
    ],
    elements: [],
    layers: [],
    texts: []
  };
  const structs = [, mid, leaf];
  const r90 = [0, 1, -1, 0, 0, 0];
  // Under R90, member (1,0) occupies [10000, 3000, 14000, 4000]; (10200, 3500) must hit (1,0).
  const hit = pickLevel(structs, 1, r90, [{ si: 1 }], 1, [true], 10200, 3500, 4);
  assert.equal(hit.length, 1);
  assert.equal(hit[0].i, 1);
  assert.equal(hit[0].j, 0);
  // Gap (10200, 2000) lies inside the conservative lattice range but misses every member -> empty.
  const gap = pickLevel(structs, 1, r90, [{ si: 1 }], 1, [true], 10200, 2000, 4);
  assert.equal(gap.length, 0);

  // P2 #7: Large 100x100 nearly-collinear skewed abs_angle AREF (> 4096 lattice candidates) must NEVER fabricate a hit!
  const leaf100 = { node: 2, name: 'L100', ownBbox: [0, 0, 100, 10], bbox: [0, 0, 100, 10], refs: [], elements: [{ ld: '1,0', kind: 'Boundary', bbox: [0, 0, 100, 10] }], layers: [], texts: [] };
  const top100 = {
    node: 1,
    name: 'T100',
    ownBbox: null,
    bbox: [-10, 0, 198000, 200],
    refs: [
      {
        ordinal: '0',
        src: '1/0',
        s: 2,
        strans: 2,
        mag: 1,
        angle: 90,
        m: [0, 1, -1, 0, 0, 0],
        cols: 100,
        rows: 100,
        dc: [1000, 0],
        dr: [1000, 1]
      }
    ],
    elements: [],
    layers: [],
    texts: []
  };
  const structs100 = [, top100, leaf100];
  assert.equal(pickLevel(structs100, 1, [1, 0, 0, 1, 0, 0], [{ si: 1 }], 1, [true], 10, 80500, 4).length, 0);
  // Real member (99, 99) uniquely occupies [197990, 99, 198000, 199] -> hits accurately!
  const hit100 = pickLevel(structs100, 1, [1, 0, 0, 1, 0, 0], [{ si: 1 }], 1, [true], 197995, 150, 4);
  assert.equal(hit100.length, 1);
  assert.equal(hit100[0].i, 99);
  assert.equal(hit100[0].j, 99);
});

test('in-place descend stack composes multi-level X, Shift+X, Shift+B, localPickBox, and occurrence transforms', () => {
  const leaf = {
    node: 3,
    name: 'LEAF',
    ownBbox: [10, 0, 14, 1],
    bbox: [10, 0, 14, 1],
    refs: [],
    elements: [{ ld: '1,0', kind: 'Boundary', bbox: [10, 0, 14, 1] }],
    layers: [],
    texts: []
  };
  const mid = {
    node: 2,
    name: 'MID',
    ownBbox: null,
    bbox: [10, 0, 14, 1],
    refs: [{ ordinal: '0', src: '2/0', s: 3, strans: 2, mag: 1, angle: 0, m: [1, 0, 0, 1, 0, 0] }],
    elements: [],
    layers: [],
    texts: []
  };
  const top = {
    node: 1,
    name: 'TOP',
    ownBbox: null,
    bbox: [10, 0, 14, 1],
    refs: [{ ordinal: '0', src: '1/0', s: 2, strans: 0, mag: 1, angle: 90, m: [0, 1, -1, 0, 100, 200] }],
    elements: [],
    layers: [],
    texts: []
  };
  const structs = [, top, mid, leaf];
  const step1 = { owner: 1, element: '0', child: 2 };
  const step2 = { owner: 2, element: '0', child: 3 };

  // Level 0 -> X (in-place) into MID (R90 at 100,200): keeps root=null, fit=false, exact R90 context.
  const s0 = { trail: [], stack: [], root: null, submission: null, context: null, view: { cx: 50, cy: 50, s: 2 } };
  const s1 = descendStep(s0, structs, step1, 0, 'inplace');
  assert.equal(s1.root, null);
  assert.equal(s1.fit, false);
  assert.equal(s1.context.si, 2);
  assert.deepEqual(s1.context.m, [0, 1, -1, 0, 100, 200]);

  // localPickBox transforms world box around R90*(5,10)+(100,200) = (90, 205) back to local (5, 10).
  assert.deepEqual(localPickBox(s1.context.m, [90, 205, 90, 205]), [5, 10, 5, 10]);

  // occurrence() inside in-place MID composes abs_angle=True LEAF to identity orientation at (100, 200)!
  const occ = occurrence(
    { structs, roots: [1] },
    { node: 3, ordinal: '0', root: 0, path: [step1, step2] },
    s1.trail.length,
    { kind: 'Boundary', dimensions: { min: ['10', '0'], max: ['14', '1'] } },
    s1.context.m
  );
  assert.equal(occ.relDepth, 1);
  assert.deepEqual(occ.m, [1, 0, 0, 1, 100, 200]);
  assert.deepEqual(occ.wb, [110, 200, 114, 201]);

  // Nested X -> X into abs_angle LEAF: composes context.m via composeRef!
  const s2 = descendStep({ ...s1, view: { cx: 112, cy: 200, s: 4 } }, structs, step2, 0, 'inplace');
  assert.equal(s2.root, null);
  assert.equal(s2.fit, false);
  assert.equal(s2.context.si, 3);
  assert.deepEqual(s2.context.m, [1, 0, 0, 1, 100, 200]);

  // P2 #4: Clicking current leaf breadcrumb (targetDepth === trail.length) is a no-op preserving stack/context.
  assert.equal(ascendTo(s2, 2, [1]), null);
  assert.equal(ascendTo(s1, 1, [1]), null);

  // Shift+B pops LEAF -> MID (preserving view!), then MID -> TOP (preserving view!).
  const back1 = ascendTo(s2, 1, [1]);
  assert.equal(back1.context.si, 2);
  assert.deepEqual(back1.context.m, [0, 1, -1, 0, 100, 200]);
  assert.equal(back1.fit, false);
  assert.equal(back1.restoreView, null);
  const back0 = ascendTo(back1, 0, [1]);
  assert.equal(back0.context, null);
  assert.equal(back0.root, null);
  assert.equal(back0.fit, false);
  assert.equal(back0.restoreView, null);

  // Shift+X (direct) into MID -> X (in-place) into LEAF -> Shift+B -> Shift+B restores exact parent context and view!
  const d1 = descendStep(s0, structs, step1, 0, 'direct');
  assert.equal(d1.root, 2);
  assert.equal(d1.context, null);
  assert.equal(d1.fit, true);
  const d2 = descendStep({ ...d1, view: { cx: 12, cy: 0.5, s: 20 } }, structs, step2, 0, 'inplace');
  assert.equal(d2.root, 2);
  assert.equal(d2.context.si, 3);
  assert.deepEqual(d2.context.m, [1, 0, 0, 1, 0, 0]);
  const u1 = ascendTo(d2, 1, [1]);
  assert.equal(u1.root, 2);
  assert.equal(u1.context, null);
  assert.equal(u1.restoreView, null);
  const u0 = ascendTo(u1, 0, [1]);
  assert.equal(u0.root, null);
  assert.equal(u0.context, null);
  assert.deepEqual(u0.restoreView, { cx: 50, cy: 50, s: 2 });
  assert.deepEqual(stepContext(structs, null, step1).m, [0, 1, -1, 0, 100, 200]);

  // Regression (P1 #2): setScene preserves active selection across scheduled redraws after X, Shift+X, and Shift+B.
  const baseScene = { revision: '2', recordingId: '2', submission: null, displayRoot: null, contextKey: '', structs, roots: [1], layers: [] };
  const fakeSel = { si: 3, el: '0', kind: 'el', m: [1, 0, 0, 1, 100, 200] };
  const mkR = (extra) =>
    Object.assign(Object.create(Renderer.prototype), {
      scene: baseScene,
      root: null,
      submission: null,
      context: null,
      sel: fakeSel,
      lineHl: null,
      release() {},
      load() {},
      frame() {},
      highlightChanged() {},
      ...extra
    });
  // (a) Post-X (in-place): submission null -> 0, context null -> s1.context.
  const rX = mkR({ submission: 0, context: s1.context });
  rX.setScene(
    { ...baseScene, submission: 0, contextKey: s1.context.path.map((p) => `${p.si}/${p.ri ?? ''}:${p.i ?? 0},${p.j ?? 0}`).join('>') },
    true
  );
  assert.equal(rX.sel, fakeSel);
  // (b) Post-Shift+X (direct): displayRoot null -> 2, submission null -> 0.
  const rDirect = mkR({ root: 2, submission: 0, context: null });
  rDirect.setScene({ ...baseScene, displayRoot: 2, submission: 0, contextKey: '' }, true);
  assert.equal(rDirect.sel, fakeSel);
  // (c) Post-Shift+B (ascend back to top level from in-place): stale scene still has old contextKey & submission=0.
  const rAsc = mkR({
    scene: { ...baseScene, submission: 0, contextKey: '1/:0,0>1/0:0,0' },
    root: null,
    submission: null,
    context: null
  });
  rAsc.setScene({ ...baseScene, displayRoot: null, submission: null, contextKey: '' }, true);
  assert.equal(rAsc.sel, fakeSel);
});

test('gestures detects fast left double-click without firing on drag, distance > 4px, or right click', () => {
  const canvas = { focus() {}, setPointerCapture() {}, clientWidth: 500, clientHeight: 300 };
  const picks = [],
    dbls = [];
  const noop = () => {};
  gestures(
    canvas,
    { toWorld: (x, y) => [x, y], panBy: noop, setRubber: noop },
    { pick: (b, xy) => picks.push([b, xy]), dblclick: (b) => dbls.push(b), schedule: noop, changing: noop, cursor: noop, close: noop }
  );
  const ev = (button, x, y = 10) => ({ button, pointerId: 1, offsetX: x, offsetY: y, clientX: x, clientY: y, preventDefault: noop });
  // Fast left double-click within 4px (including Chromium's lostpointercapture right after pointerup): Click #1 -> pick, Click #2 -> dblclick.
  canvas.onpointerdown(ev(0, 100, 50));
  canvas.onpointerup(ev(0, 100, 50));
  canvas.onlostpointercapture();
  canvas.onpointerdown(ev(0, 102, 51));
  canvas.onpointerup(ev(0, 102, 51));
  canvas.onlostpointercapture();
  assert.equal(picks.length, 1);
  assert.equal(dbls.length, 1);
  // Two clicks > 4px apart: both fire pick, 0 dblclick.
  canvas.onpointerdown(ev(0, 200, 50));
  canvas.onpointerup(ev(0, 200, 50));
  canvas.onpointerdown(ev(0, 210, 50));
  canvas.onpointerup(ev(0, 210, 50));
  assert.equal(picks.length, 3);
  assert.equal(dbls.length, 1);
  // Right-click double tap never triggers dblclick.
  canvas.onpointerdown(ev(2, 300, 50));
  canvas.onpointerup(ev(2, 300, 50));
  canvas.onpointerdown(ev(2, 300, 50));
  canvas.onpointerup(ev(2, 300, 50));
  assert.equal(dbls.length, 1);
  // Canvas blur between clicks cancels pending double-click (e.g. clicking a toolbar control in between).
  const picksBeforeBlur = picks.length;
  canvas.onpointerdown(ev(0, 400, 50));
  canvas.onpointerup(ev(0, 400, 50));
  canvas.onlostpointercapture();
  canvas.onblur();
  canvas.onpointerdown(ev(0, 400, 50));
  canvas.onpointerup(ev(0, 400, 50));
  canvas.onlostpointercapture();
  assert.equal(picks.length, picksBeforeBlur + 2);
  assert.equal(dbls.length, 1);
  // Returning false from dblclick (through mode) falls through to normal pick so rapid click cycling still works.
  let allowDbl = false;
  const picks2 = [];
  const canvas2 = { clientWidth: 200, clientHeight: 200, focus: noop, setPointerCapture: noop };
  gestures(
    canvas2,
    { toWorld: (x, y) => [x, y], panBy: noop, setRubber: noop },
    { pick: (b) => picks2.push(b), dblclick: () => allowDbl, schedule: noop, changing: noop, cursor: noop, close: noop }
  );
  canvas2.onpointerdown(ev(0, 50, 50));
  canvas2.onpointerup(ev(0, 50, 50));
  canvas2.onlostpointercapture();
  canvas2.onpointerdown(ev(0, 50, 50));
  canvas2.onpointerup(ev(0, 50, 50));
  canvas2.onlostpointercapture();
  assert.equal(picks2.length, 2);
});

test('atomic inspector delays loading cues by 500 ms, preserves Provenance until commit, and resolves level double-click cleanly', async () => {
  assert.equal(SLOW_QUERY_MS, 500);
  const makeNode = (tag = 'div') => ({
    tag,
    hidden: false,
    textContent: '',
    dataset: {},
    children: [],
    classList: {
      set: new Set(),
      toggle(c, on) {
        if (on) this.set.add(c);
        else this.set.delete(c);
      },
      contains(c) {
        return this.set.has(c);
      }
    },
    attributes: new Map(),
    setAttribute(k, v) {
      this.attributes.set(k, v);
    },
    removeAttribute(k) {
      this.attributes.delete(k);
    },
    replaceChildren(...items) {
      this.children = [...items];
      this.textContent = items.map((x) => x.textContent ?? String(x)).join('');
    },
    append(...items) {
      this.children.push(...items);
      this.textContent += items.map((x) => x.textContent ?? String(x)).join('');
    },
    querySelectorAll() {
      return this.children;
    },
    querySelector() {
      return null;
    }
  });
  const dom = Object.fromEntries(
    ['queryStatus', 'inspectorStatus', 'hits', 'summary', 'actions', 'incomplete', 'mode', 'find'].map((id) => [id, makeNode()])
  );
  dom.queryStatus.hidden = true;
  dom.inspectorStatus.hidden = true;
  dom.incomplete.hidden = true;
  dom.mode.value = 'through';
  const origDoc = globalThis.document;
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => dom[id] ?? null,
    createElement: (tag) => makeNode(tag)
  };
  try {
    const child = { node: 2, name: 'CHILD', bbox: [0, 0, 10, 10], refs: [], elements: [{ ld: '1,0', kind: 'Boundary', bbox: [0, 0, 10, 10] }], layers: [], texts: [] };
    const root = { node: 1, name: 'TOP', bbox: [0, 0, 20, 20], refs: [{ ordinal: '0', src: '1/0', s: 2, m: [1, 0, 0, 1, 0, 0] }], elements: [], layers: [], texts: [] };
    const scene = { structs: [, root, child], roots: [1], ids: ['root:0'], layers: [{ ld: [1, 0] }] };
    const renderer = {
      scene,
      root: null,
      submission: null,
      context: null,
      sel: null,
      lineHl: null,
      vis: [true],
      maxDepth: null,
      visibleHit: () => true,
      visibleNode: () => true,
      setFocus({ sel, lineHl }) {
        if (sel !== undefined) this.sel = sel;
        if (lineHl !== undefined) this.lineHl = lineHl;
      }
    };
    let releaseSource;
    let sourceMode = 'hold';
    const session = {
      async query(op, args) {
        if (op === 'pick') {
          if (args?.mode === 'level') {
            return {
              stage: 'exact',
              // Realistic backend pick hits carry ordinal: null (no `kind` property) for placed subcells.
              hits: [
                { node: 1, ordinal: '0', layers: [[1, 0]], path: [] },
                { node: 2, ordinal: null, layers: [[1, 0]], path: [{ owner: 1, child: 2, element: '0' }] }
              ]
            };
          }
          return {
            stage: 'exact',
            hits: [{ node: 2, kind: 'el', ordinal: '0', layers: [[1, 0]], path: [{ owner: 1, child: 2, element: '0' }] }]
          };
        }
        if (op === 'exact') {
          return { status: 'ok', element: { kind: 'Boundary', dimensions: { min: ['0', '0'], max: ['10', '10'] } }, args: null };
        }
        if (op === 'source') {
          if (sourceMode === 'hold') await new Promise((r) => { releaseSource = r; });
          if (sourceMode === 'reject') throw Error('source failed');
          return { status: 'ok', trace: [{ source: { root: 'app', file: 'main.lyk', line: 12 } }] };
        }
      }
    };
    const errors = [];
    const insp = inspector({
      ui: { menu: { open() {}, generation: 0 } },
      docks: { activate() {}, visible: () => false },
      editor: { setFindStatus() {}, jump() {}, clearHighlight() {} },
      renderer,
      overlay: { focus() {} },
      channel: null,
      session,
      scheduler: { step: (_, fn) => fn() },
      capture: () => () => true,
      action: (fn) => () => fn(() => true),
      schedule() {},
      valid: () => true,
      path: () => [],
      onError: (e) => errors.push(e.message),
      slowMs: 40
    });

    // Seed existing Provenance in #summary & #actions to prove zero intermediate wipe while `source` is pending!
    dom.summary.textContent = 'PRIOR_PROVENANCE';
    dom.actions.textContent = 'PRIOR_ACTION';

    // 1) Fast completion (< slowMs): Provenance stays intact while `source` pending, no cue shown, atomic commit at end.
    const pFast = insp.pick([1, 1, 2, 2], () => true);
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(dom.summary.textContent, 'PRIOR_PROVENANCE');
    assert.equal(dom.actions.textContent, 'PRIOR_ACTION');
    assert.equal(dom.queryStatus.hidden, true);
    assert.equal(dom.inspectorStatus.hidden, true);
    releaseSource();
    await pFast;
    assert.equal(dom.queryStatus.hidden, true);
    assert.equal(dom.inspectorStatus.hidden, true);
    assert.match(dom.actions.textContent, /main\.lyk · 12/);

    // 2) Slow query (> slowMs): both #queryStatus AND #inspectorStatus appear while prior Provenance stays intact!
    dom.summary.textContent = 'KEPT_PROVENANCE';
    const pSlow = insp.pick([1, 1, 2, 2], () => true);
    await new Promise((r) => setTimeout(r, 65));
    assert.equal(dom.queryStatus.hidden, false);
    assert.equal(dom.inspectorStatus.hidden, false);
    assert.match(dom.queryStatus.textContent, /Querying/);
    assert.match(dom.inspectorStatus.textContent, /Querying/);
    assert.equal(dom.summary.textContent, 'KEPT_PROVENANCE');
    releaseSource();
    await pSlow;
    assert.equal(dom.queryStatus.hidden, true);
    assert.equal(dom.inspectorStatus.hidden, true);
    assert.match(dom.actions.textContent, /main\.lyk · 12/);

    // 3) Source failure still commits exact selection cleanly and hides loading cues.
    sourceMode = 'reject';
    await insp.pick([1, 1, 2, 2], () => true);
    assert.equal(errors.at(-1), 'source failed');
    assert.notEqual(renderer.sel, null);
    assert.equal(dom.queryStatus.hidden, true);
    assert.equal(dom.inspectorStatus.hidden, true);

    // 4) Level-mode double-click descends into pre-selected inst without cycling away; through-mode ignores double-click.
    sourceMode = 'hold';
    renderer.sel = { kind: 'inst', si: 2, root: 0, wb: [0, 0, 10, 10], path: [{ owner: 1, child: 2, element: '0' }] };
    dom.mode.value = 'through';
    const descended = [];
    await insp.pickForDescend([5, 5, 5, 5], () => true, (step, r) => descended.push([step, r]));
    assert.equal(descended.length, 0);
    dom.mode.value = 'level';
    // Simulate Click #1 starting (captures prePickSel) followed immediately by Click #2 (pickForDescend).
    const pClick1 = insp.pick([5, 5, 5, 5], () => true);
    await insp.pickForDescend([5, 5, 5, 5], () => true, (step, r) => descended.push([step, r]));
    releaseSource?.();
    await pClick1;
    assert.equal(descended.length, 1);
    assert.equal(descended[0][0].child, 2);
    // Double-click on an unselected cell queries level pick and resolves real backend hit (ordinal: null, no `kind`).
    renderer.sel = null;
    await insp.pickForDescend([5, 5, 5, 5], () => true, (step, r) => descended.push([step, r]));
    assert.equal(descended.length, 2);
    assert.equal(descended[1][0].child, 2);
  } finally {
    globalThis.document = origDoc;
  }
});

test('review regressions: stale hit-row inspect vs pick, leaf double-click actions, depth-0 double-click guard, and cue pruning/writes', async () => {
  const trackWrites = () => {
    let hidden = true;
    let textContent = '';
    const writes = { hidden: 0, text: 0 };
    return {
      writes,
      node: {
        dataset: {},
        children: [],
        get hidden() {
          return hidden;
        },
        set hidden(v) {
          writes.hidden++;
          hidden = v;
        },
        get textContent() {
          return textContent;
        },
        set textContent(v) {
          writes.text++;
          textContent = v;
        },
        replaceChildren() {}
      }
    };
  };
  const makeNode = (tag = 'div') => ({
    tag,
    hidden: false,
    textContent: '',
    dataset: {},
    children: [],
    classList: { set: new Set(), toggle(c, on) { if (on) this.set.add(c); else this.set.delete(c); }, contains(c) { return this.set.has(c); } },
    attributes: new Map(),
    setAttribute(k, v) { this.attributes.set(k, v); },
    removeAttribute(k) { this.attributes.delete(k); },
    replaceChildren(...items) { this.children = [...items]; this.textContent = items.map((x) => x.textContent ?? String(x)).join(''); },
    append(...items) { this.children.push(...items); this.textContent += items.map((x) => x.textContent ?? String(x)).join(''); },
    querySelectorAll() { return this.children; },
    querySelector() { return null; }
  });
  const qTrack = trackWrites();
  const iTrack = trackWrites();
  const dom = Object.fromEntries(['hits', 'summary', 'actions', 'incomplete', 'mode', 'find'].map((id) => [id, makeNode()]));
  dom.queryStatus = qTrack.node;
  dom.inspectorStatus = iTrack.node;
  dom.incomplete.hidden = true;
  dom.mode.value = 'through';
  const origDoc = globalThis.document;
  globalThis.document = { documentElement: { lang: 'en' }, getElementById: (id) => dom[id] ?? null, createElement: (tag) => makeNode(tag) };
  try {
    const child = {
      node: 2,
      name: 'CHILD',
      bbox: [0, 0, 10, 10],
      refs: [],
      segment: 0,
      origins: new Uint8Array([1, 2, 3]),
      elements: [
        { ld: '1,0', kind: 'Boundary', bbox: [0, 0, 10, 10] },
        { ld: '1,0', kind: 'Boundary', bbox: [0, 0, 10, 10] },
        { ld: '1,0', kind: 'Boundary', bbox: [20, 0, 30, 10] }
      ],
      layers: [],
      texts: []
    };
    const root = {
      node: 1,
      name: 'TOP',
      bbox: [0, 0, 30, 10],
      refs: [{ ordinal: '0', src: '1/0', s: 2, m: [1, 0, 0, 1, 0, 0] }],
      segment: 0,
      origins: new Uint8Array([1, 2, 3]),
      elements: [{ ld: '1,0', kind: 'Boundary', bbox: [20, 0, 30, 10] }],
      layers: [],
      texts: []
    };
    const scene = { structs: [, root, child], roots: [1], ids: ['root:0'], layers: [{ ld: [1, 0] }] };
    const renderer = {
      scene,
      root: null,
      submission: null,
      context: null,
      sel: null,
      lineHl: null,
      vis: [true],
      maxDepth: null,
      visibleNode: () => true,
      visibleHit(h) {
        if (!h) return false;
        if (this.maxDepth != null) {
          const d = h.relDepth ?? h.path?.length ?? 0;
          const isInst = h.kind ? h.kind === 'inst' || h.kind === 'box' : h.el == null;
          if (isInst ? d > this.maxDepth : d >= this.maxDepth) return false;
        }
        return true;
      },
      setFocus({ sel, lineHl }) {
        if (sel !== undefined) this.sel = sel;
        if (lineHl !== undefined) this.lineHl = lineHl;
      }
    };
    const emitted = [];
    const jumped = [];
    let replayed = 0;
    let holdOrd1 = null;
    let holdLevelPick = null;
    let levelReturnsInst = false;
    let viewVer = 0;
    const session = {
      async query(op, args) {
        if (op === 'pick') {
          if (args.mode === 'level') {
            if (holdLevelPick === 'arm') await new Promise((r) => { holdLevelPick = r; });
            return {
              stage: 'exact',
              hits: levelReturnsInst
                ? [{ node: 2, ordinal: null, layers: [[1, 0]], path: [{ owner: 1, child: 2, element: '0' }] }]
                : [{ node: 1, ordinal: '0', layers: [[1, 0]], path: [] }]
            };
          }
          if (Number(args.window[0]) >= 20) {
            return { stage: 'exact', hits: [{ node: 2, kind: 'el', ordinal: '2', layers: [[1, 0]], path: [{ owner: 1, child: 2, element: '0' }] }] };
          }
          return {
            stage: 'exact',
            hits: [
              { node: 2, kind: 'el', ordinal: '0', layers: [[1, 0]], path: [{ owner: 1, child: 2, element: '0' }] },
              { node: 2, kind: 'el', ordinal: '1', layers: [[1, 0]], path: [{ owner: 1, child: 2, element: '0' }] }
            ]
          };
        }
        if (op === 'exact') {
          return { status: 'ok', element: { kind: 'Boundary', dimensions: { min: ['0', '0'], max: ['10', '10'] } }, args: null };
        }
        if (op === 'source') {
          if (args.ordinal === '1' && holdOrd1 === 'arm') await new Promise((r) => { holdOrd1 = r; });
          return { status: 'ok', cold: 1, owner: 'gen:1', trace: [{ source: { root: 'app', file: 'main.lyk', line: 10 + Number(args.ordinal) } }] };
        }
      },
      async replay() {
        replayed++;
        return new Uint8Array([9, 8, 7]);
      }
    };
    const insp = inspector({
      ui: { menu: { open() {}, generation: 0 } },
      docks: { activate() {}, visible: () => false },
      editor: { setFindStatus() {}, jump: (loc) => jumped.push(loc.line), clearHighlight() {} },
      renderer,
      overlay: { focus() {} },
      channel: { emit: (ev, payload) => emitted.push([ev, payload]) },
      session,
      scheduler: { step: (_, fn) => fn() },
      capture: () => {
        const v = viewVer;
        return () => v === viewVer;
      },
      action: (fn) => () => fn(() => true),
      schedule() {},
      valid: () => true,
      path: () => [],
      onError: () => {},
      slowMs: 30
    });

    // P2 #6: Fast pick (< slowMs) must perform ZERO spurious writes to #queryStatus / #inspectorStatus!
    await insp.pick([1, 1, 2, 2]);
    assert.equal(qTrack.writes.hidden, 0);
    assert.equal(qTrack.writes.text, 0);
    assert.equal(iTrack.writes.hidden, 0);
    assert.equal(iTrack.writes.text, 0);

    // P1 #1 + P2 #6: Held #hits button (ord 1) shows cue after slowMs; superseding canvas pick (ord 2)
    // immediately hides cue AND guarantees stale ord 1 never commits or emits selection when released!
    emitted.length = 0;
    holdOrd1 = 'arm';
    dom.hits.children[1].onclick();
    await new Promise((r) => setTimeout(r, 45));
    assert.equal(dom.queryStatus.hidden, false);
    assert.equal(dom.inspectorStatus.hidden, false);
    const pCanvas2 = insp.pick([22, 2, 23, 3]);
    assert.equal(dom.queryStatus.hidden, true, 'Superseding pick must immediately hide stale cue');
    assert.equal(dom.inspectorStatus.hidden, true);
    await pCanvas2;
    assert.equal(renderer.sel.el, '2');
    const releaseOrd1 = holdOrd1;
    holdOrd1 = null;
    releaseOrd1();
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(renderer.sel.el, '2');
    assert.deepEqual(
      emitted.filter(([e]) => e === 'selection').map(([, h]) => h.ordinal),
      ['2']
    );

    // P2 #6: Pan/zoom (viewVer++ + pruneCues) immediately hides active slow cue before dead RPC resolves!
    holdLevelPick = 'arm';
    dom.mode.value = 'level';
    const v0 = viewVer;
    const pSlowDesc = insp.pickForDescend([5, 5, 5, 5], () => v0 === viewVer, () => {});
    await new Promise((r) => setTimeout(r, 45));
    assert.equal(dom.queryStatus.hidden, false);
    viewVer++;
    insp.pruneCues();
    assert.equal(dom.queryStatus.hidden, true, 'Pan/zoom pruneCues must immediately hide dead cue');
    assert.equal(dom.inspectorStatus.hidden, true);
    holdLevelPick();
    holdLevelPick = null;
    await pSlowDesc;

    // P1 #3 (Repro B): Double-clicking a non-descendable leaf keeps its Source & Replay #actions callbacks alive!
    dom.mode.value = 'level';
    levelReturnsInst = false;
    await insp.pick([22, 2, 23, 3]);
    assert.equal(dom.actions.children.length, 2);
    const descended = [];
    await insp.pickForDescend([22, 2, 23, 3], () => true, (step, r) => descended.push([step, r]));
    assert.equal(descended.length, 0);
    jumped.length = 0;
    dom.actions.children[0].onclick();
    assert.deepEqual(jumped, [10]);
    await dom.actions.children[1].onclick();
    assert.equal(replayed, 1);

    // P2 #5: Delayed double-click level pick cancels descent if renderer.maxDepth changes to 0 while in-flight!
    levelReturnsInst = true;
    holdLevelPick = 'arm';
    renderer.sel = null;
    renderer.maxDepth = null;
    const pDepthDesc = insp.pickForDescend([5, 5, 5, 5], () => true, (step, r) => descended.push([step, r]));
    await new Promise((r) => setTimeout(r, 15));
    renderer.maxDepth = 0;
    holdLevelPick();
    holdLevelPick = null;
    await pDepthDesc;
    assert.equal(descended.length, 0, 'Depth-0 change during delayed double-click must cancel descent');

    // R2 #2: Canceled replacement pick() must NOT disable retained Replay on the kept selection!
    renderer.maxDepth = null;
    dom.mode.value = 'through';
    await insp.pick([22, 2, 23, 3]);
    assert.equal(dom.actions.children.length, 2);
    // Start a replacement pick on a different target, then cancel it via pan/zoom (viewVer++) before it commits.
    holdOrd1 = 'arm';
    const pReplaced = insp.pick([1, 1, 2, 2]);
    viewVer++;
    insp.pruneCues();
    await pReplaced;
    const replayBefore = replayed;
    await dom.actions.children[1].onclick();
    assert.equal(replayed, replayBefore + 1, 'Retained Replay must stay executable after a canceled replacement pick');

    // R2 #3: Rejected canDescend (e.g. native Coverage) on double-click must NOT disable retained Source or Replay!
    dom.mode.value = 'level';
    let scopeRejects = 0;
    const rejectScope = () => {
      scopeRejects++;
      return false;
    };
    await insp.pickForDescend([5, 5, 5, 5], () => true, (step, r) => descended.push([step, r]), rejectScope);
    assert.equal(scopeRejects, 1);
    assert.equal(descended.length, 0);
    jumped.length = 0;
    dom.actions.children[0].onclick();
    assert.deepEqual(jumped, [12], 'Retained Source button must stay live after rejected canDescend');
    await dom.actions.children[1].onclick();
    assert.equal(replayed, replayBefore + 2, 'Retained Replay button must stay live after rejected canDescend');

    // A slow local provenance lookup cannot replace a later source jump.
    scene.vectorScopeComplete = true;
    const local = ordinal => insp.inspect({node:2,root:0,ordinal,kind:'el',path:[],layers:[[1,0]]},()=>true);
    jumped.length = 0;
    holdOrd1 = 'arm';
    const delayed = local('1');
    await Promise.resolve();
    assert.equal(renderer.sel.el,'1');
    assert.equal(typeof holdOrd1,'function');
    await local('2');
    holdOrd1();
    await delayed;
    assert.equal(renderer.sel.el,'2');
    assert.deepEqual(jumped,[12]);
    assert.equal(dom.actions.children.length,3);
    scene.readonlyGds = true;
    let queries = 0;
    session.query = () => { queries++; };
    await local('0');
    assert.equal(queries,0);
    assert.deepEqual(jumped,[12]);
  } finally {
    globalThis.document = origDoc;
  }
});

test('standalone read-only GDS keeps #external populated, disables source controls, blocks assertions, and reports inspector provenance note', async () => {
  const makeEl = (tag = 'div') => ({
    tag,
    hidden: false,
    disabled: false,
    value: '',
    textContent: '',
    title: '',
    className: '',
    dataset: {},
    options: [],
    children: [],
    scrollDOM: { scrollTop: 0, scrollLeft: 0 },
    contentDOM: { blur() {} },
    classList: {
      set: new Set(),
      toggle(c, on) {
        if (on === undefined) {
          if (this.set.has(c)) this.set.delete(c);
          else this.set.add(c);
        } else if (on) this.set.add(c);
        else this.set.delete(c);
      },
      contains(c) {
        return this.set.has(c);
      }
    },
    attributes: new Map(),
    setAttribute(k, v) {
      this.attributes.set(k, String(v));
    },
    removeAttribute(k) {
      this.attributes.delete(k);
    },
    add(opt) {
      this.options.push(opt);
      this.children.push(opt);
    },
    prepend(...items) {
      this.children.unshift(...items);
    },
    append(...items) {
      this.children.push(...items);
      this.textContent += items.map((x) => x.textContent ?? '').join('');
    },
    replaceChildren(...items) {
      this.children = [...items];
      this.options = [...items];
      this.textContent = items.map((x) => x.textContent ?? '').join('');
    },
    querySelector(sel) {
      if (sel === 'span') return this._span ?? (this._span = makeEl('span'));
      return null;
    },
    querySelectorAll() {
      return this.children;
    },
    focus() {},
    blur() {}
  });
  const ids = [
    'editor', 'findStatus', 'p2', 'workspace', 'libraries', 'external', 'tree', 'tabs',
    'editText', 'permission', 'policy', 'save', 'find', 'position', 'issues', 'counts',
    'findings', 'tops', 'level', 'levelPreset', 'check', 'checkRevision', 'scope',
    'queryStatus', 'inspectorStatus', 'hits', 'summary', 'actions', 'incomplete', 'mode'
  ];
  const dom = Object.fromEntries(ids.map((id) => [id, makeEl()]));
  dom.mode.value = 'through';
  dom.level.value = 'auto';
  dom.queryStatus.hidden = true;
  dom.inspectorStatus.hidden = true;
  dom.incomplete.hidden = true;

  const origDoc = globalThis.document;
  const origOption = globalThis.Option;
  globalThis.Option = class {
    constructor(text, value = text) {
      this.textContent = text;
      this.value = value;
    }
  };
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => dom[id] ?? null,
    querySelector: () => makeEl('svg'),
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag)
  };

  try {
    const makeView = ({ state }) => ({
      state,
      scrollDOM: { scrollTop: 0, scrollLeft: 0 },
      contentDOM: { blur() {} },
      focus() {},
      requestMeasure() {},
      setState(s) {
        this.state = s;
      },
      dispatch(spec) {
        const tr = this.state.update(spec);
        this.state = tr.state;
      }
    });
    const docks = { activate() {}, visible: () => true, onLayout() {} };
    const ed = explorer(() => assert.fail('readonly GDS must not emit edits'), docks, true, true, makeView);

    const evidenceInputs = {
      roots: [],
      sources: [],
      netlists: [],
      external_gds: [
        {
          name: 'chip.gds',
          rel_path: 'chip.gds',
          md5: '0123456789abcdef0123456789abcdef',
          bytes: 20480,
          structures: 42,
          layers: 7,
          roots: ['TOP_CHIP']
        }
      ]
    };

    // 1) explorer.load([], [], -1, evidence) preserves #external, disables source controls, sets #policy
    ed.load([], [], -1, evidenceInputs);
    assert.equal(ed.active, null);
    assert.equal(ed.getText(), '');
    assert.equal(ed.isReadOnly(), true);
    assert.equal(dom.editText.disabled, true);
    assert.equal(dom.save.disabled, true);
    assert.equal(dom.find.disabled, true);
    assert.equal(dom.tabs.disabled, true);
    assert.equal(dom.external.children.length, 1);
    assert.match(dom.external.children[0].textContent, /chip\.gds · RO/);
    assert.match(dom.external.children[0].title, /MD5: 0123456789abcdef0123456789abcdef/);
    assert.match(dom.external.children[0].title, /Structures: 42/);
    assert.match(dom.external.children[0].title, /Layers: 7/);
    assert.match(dom.external.children[0].title, /TOP_CHIP/);
    assert.match(dom.policy.textContent, /Direct read-only external GDS file/);

    // Safe no-ops when active === null and modules === []
    assert.doesNotThrow(() => ed.jump({ root: 'app', file: 'main.lyk', line: 1 }));
    globalThis.document.documentElement.lang = 'zh';
    assert.doesNotThrow(() => ed.labels());
    assert.match(dom.policy.textContent, /外部只读 GDS 文件/);
    globalThis.document.documentElement.lang = 'en';

    // Switching back to a .lyk module re-enables #find cleanly
    ed.load([{ root: 'app', file: 'main.lyk', text: 'x = 1', readonly: false }], [], 0, {
      roots: [],
      sources: [],
      netlists: [],
      external_gds: []
    });
    assert.equal(dom.find.disabled, false);
    assert.equal(dom.save.disabled, false);

    // 2) assertions.reset with readonly_gds keeps #check disabled across setStale(false) and translates note
    const rendererStub = {
      drilled: false,
      findings: [],
      frame() {}
    };
    const checks = assertionsPanel(rendererStub, () => {});
    const gdsSnap = {
      load: { modules: [], entry: -1, entry_name: null, readonly_gds: true },
      manifest: {
        schema: 'laylark-manifest/1',
        source_kind: 'external_gds',
        logical_roots: [{ logical_root_id: 'TOP_CHIP', final_strname: { utf8: 'TOP_CHIP' }, gen_id: null }]
      },
      evidence: {
        schema: 'laylark-evidence/1',
        eval_mode: 'external_gds',
        effective_dbu_um: { num: '1', den: '1000' },
        effective_grid_um: { num: '1', den: '1000' },
        generations: [],
        source_inputs: evidenceInputs
      },
      report: {
        schema: 'laylark-report/1',
        status: 'ok',
        completed: true,
        modes: { eval_mode: 'external_gds' },
        diagnostics: [],
        outputs: { gds_md5: '0123456789abcdef0123456789abcdef', gds_length: 20480 }
      },
      status: { stale: false }
    };
    checks.reset(gdsSnap, { revision: '1', readonlyGds: true });
    assert.equal(dom.check.disabled, true);
    assert.match(dom.findings.textContent, /Offline assertions are unavailable/);
    checks.setStale(false);
    assert.equal(dom.check.disabled, true, '#check must stay disabled across setStale(false) for readonly GDS');
    globalThis.document.documentElement.lang = 'zh';
    checks.translate();
    assert.match(dom.findings.textContent, /外部只读 GDS 不包含 Laylark 离线断言/);
    globalThis.document.documentElement.lang = 'en';
    checks.translate();
    assert.match(dom.findings.textContent, /Offline assertions are unavailable/);

    // reports() and diagnostics() handle external GDS /report omitting warnings
    assert.deepEqual(collectDiagnostics(gdsSnap.report), []);
    const summary = reports(gdsSnap, '1');
    assert.deepEqual(summary.evidence.warnings, {});
    assert.equal(summary.manifest.logical_roots[0].logical_root_id, 'TOP_CHIP');

    // Subsequent reset with normal .lyk snapshot re-enables #check
    checks.reset({ ...gdsSnap, load: { modules: [{}], entry: 0, readonly_gds: false } }, { revision: '2', readonlyGds: false });
    assert.equal(dom.check.disabled, false);

    // 3) inspector renders Element & Geometry cards + muted provenance note for readonly GDS without calling source RPC
    let sourceCalls = 0;
    const child = {
      node: 2,
      name: 'LEAF',
      bbox: [0, 0, 100, 50],
      refs: [],
      elements: [{ ld: '1,0', kind: 'Boundary', bbox: [0, 0, 100, 50] }],
      layers: [],
      texts: []
    };
    const top = {
      node: 1,
      name: 'TOP_CHIP',
      bbox: [0, 0, 200, 200],
      refs: [{ ordinal: '0', src: '1/0', s: 2, m: [1, 0, 0, 1, 10, 20] }],
      elements: [],
      layers: [],
      texts: []
    };
    const roScene = {
      readonlyGds: true,
      dbuUm: { num: '1', den: '1000' },
      structs: [, top, child],
      roots: [1],
      ids: ['TOP_CHIP'],
      layers: [{ ld: [1, 0] }]
    };
    const inspRenderer = {
      scene: roScene,
      root: null,
      submission: null,
      context: null,
      sel: null,
      lineHl: null,
      vis: [true],
      maxDepth: null,
      visibleHit: () => true,
      visibleNode: () => true,
      setFocus({ sel, lineHl }) {
        if (sel !== undefined) this.sel = sel;
        if (lineHl !== undefined) this.lineHl = lineHl;
      }
    };
    const roSession = {
      async query(op) {
        if (op === 'pick') {
          return {
            stage: 'exact',
            hits: [{ node: 2, kind: 'el', ordinal: '0', layers: [[1, 0]], path: [{ owner: 1, child: 2, element: '0' }] }]
          };
        }
        if (op === 'exact') {
          return { status: 'ok', element: { kind: 'Boundary', dimensions: { min: ['0', '0'], max: ['100', '50'] } }, args: null };
        }
        if (op === 'source') {
          sourceCalls++;
          return { op: 'reply', status: 'unavailable' };
        }
      }
    };
    const insp = inspector({
      ui: { menu: { open() {}, generation: 0 } },
      docks,
      editor: { setFindStatus() {}, jump() {}, clearHighlight() {} },
      renderer: inspRenderer,
      overlay: { focus() {} },
      channel: null,
      session: roSession,
      scheduler: { step: (_, fn) => fn() },
      capture: () => () => true,
      action: (fn) => () => fn(() => true),
      schedule() {},
      valid: () => true,
      path: () => [],
      onError: (e) => assert.fail(e.message)
    });

    await insp.pick([15, 25, 20, 30], () => true);
    assert.equal(sourceCalls, 0, 'readonlyGds scene should skip unnecessary source RPC');
    assert.equal(inspRenderer.sel.si, 2);
    assert.equal(inspRenderer.sel.path[0].child, 2);
    assert.match(dom.summary.textContent, /LEAF/);
    assert.match(dom.summary.textContent, /Boundary/);
    assert.match(dom.actions.textContent, /No Laylark source provenance for external GDS/);

    // Also verify non-readonlyGds scene receiving status: 'unavailable' renders the same muted note cleanly
    roScene.readonlyGds = false;
    await insp.pick([15, 25, 20, 30], () => true);
    assert.equal(sourceCalls, 1);
    assert.match(dom.actions.textContent, /No Laylark source provenance for external GDS/);
  } finally {
    globalThis.document = origDoc;
    globalThis.Option = origOption;
  }
});

test('scene.js inventory in-place bbox and assemble indexed-loop produce exact extents without aliasing', () => {
  // Build minimal valid GDS stream: struct LEAF (node 2) with 2 multi-vertex shapes,
  // and struct TOP (node 1) with an SREF + 2x1 AREF of LEAF and one own box.
  const gdsRec = (tag, dtype, payload = []) => {
    const out = new Uint8Array(4 + payload.length);
    const dv = new DataView(out.buffer);
    dv.setUint16(0, out.length);
    out[2] = tag;
    out[3] = dtype;
    out.set(payload, 4);
    return out;
  };
  const strBytes = (s) => {
    const raw = new TextEncoder().encode(s);
    if (raw.length % 2 === 0) return raw;
    const padded = new Uint8Array(raw.length + 1);
    padded.set(raw);
    return padded;
  };
  const u16 = (...vals) => {
    const out = new Uint8Array(vals.length * 2);
    const dv = new DataView(out.buffer);
    vals.forEach((v, i) => dv.setUint16(i * 2, v));
    return out;
  };
  const i32 = (...vals) => {
    const out = new Uint8Array(vals.length * 4);
    const dv = new DataView(out.buffer);
    vals.forEach((v, i) => dv.setInt32(i * 4, v));
    return out;
  };
  const concat = (...arrs) => {
    const total = arrs.reduce((a, b) => a + b.length, 0);
    const out = new Uint8Array(total);
    let o = 0;
    for (const a of arrs) {
      out.set(a, o);
      o += a.length;
    }
    return out;
  };

  const leafGds = concat(
    gdsRec(6, 6, strBytes('LEAF')),
    // Element 0: Boundary on (1, 0), coords (-10, 5), (30, 5), (30, 25), (-10, 25), (-10, 5)
    gdsRec(8, 0),
    gdsRec(13, 2, u16(1)),
    gdsRec(14, 2, u16(0)),
    gdsRec(16, 3, i32(-10, 5, 30, 5, 30, 25, -10, 25, -10, 5)),
    gdsRec(17, 0),
    // Element 1: Path on (2, 1), coords (40, -20), (50, 10)
    gdsRec(9, 0),
    gdsRec(13, 2, u16(2)),
    gdsRec(14, 2, u16(1)),
    gdsRec(16, 3, i32(40, -20, 50, 10)),
    gdsRec(17, 0),
    gdsRec(7, 0)
  );
  const topStart = leafGds.length;
  const topGds = concat(
    gdsRec(6, 6, strBytes('TOP')),
    // Element 0: own Boundary on (1, 0) at [0, 0, 10, 10]
    gdsRec(8, 0),
    gdsRec(13, 2, u16(1)),
    gdsRec(14, 2, u16(0)),
    gdsRec(16, 3, i32(0, 0, 10, 0, 10, 10, 0, 10, 0, 0)),
    gdsRec(17, 0),
    // Element 1: SREF to LEAF at (100, 50)
    gdsRec(10, 0),
    gdsRec(18, 6, strBytes('LEAF')),
    gdsRec(16, 3, i32(100, 50)),
    gdsRec(17, 0),
    // Element 2: 2x1 AREF to LEAF at origin (300, 0), col point (500, 0), row point (300, 100)
    gdsRec(11, 0),
    gdsRec(18, 6, strBytes('LEAF')),
    gdsRec(19, 2, u16(2, 1)),
    gdsRec(16, 3, i32(300, 0, 500, 0, 300, 100)),
    gdsRec(17, 0),
    gdsRec(7, 0)
  );
  const gds = concat(leafGds, topGds);

  // Build minimal valid LLRC v1 binary containing 1 content-index block (kind=2)
  const blockStart = 48;
  const idxBuf = new Uint8Array(8 + 2 * (48 + 16) + 4);
  const iv = new DataView(idxBuf.buffer);
  iv.setUint32(0, 1, true); // content index version 1
  iv.setUint32(4, 2, true); // 2 structs
  // Struct 0: node 2 (LEAF), start 0, 1 page break at leafGds.length
  let p = 8;
  iv.setUint32(p, 2, true);
  iv.setBigUint64(p + 36, 0n, true);
  iv.setUint32(p + 44, 1, true);
  p += 48;
  iv.setBigUint64(p + 8, BigInt(leafGds.length), true);
  p += 16;
  // Struct 1: node 1 (TOP), start topStart, 1 page break at gds.length
  iv.setUint32(p, 1, true);
  iv.setBigUint64(p + 36, BigInt(topStart), true);
  iv.setUint32(p + 44, 1, true);
  p += 48;
  iv.setBigUint64(p + 8, BigInt(gds.length), true);
  p += 16;
  iv.setUint32(p, 0, true); // 0 origins

  const record = new Uint8Array(blockStart + idxBuf.length);
  const rv = new DataView(record.buffer);
  rv.setUint32(0, 0x43524c4c, true); // "LLRC"
  rv.setUint32(4, 1, true);          // version 1
  rv.setUint32(8, 0, true);          // header extra len = 0 -> table at 16
  rv.setUint32(16, 1, true);         // 1 block
  rv.setUint32(24, 2, true);         // block 0 kind = 2 (content index)
  rv.setBigUint64(32, BigInt(blockStart), true);
  rv.setBigUint64(40, BigInt(idxBuf.length), true);
  record.set(idxBuf, blockStart);

  const sc = inventory({
    record,
    gds,
    manifest: { logical_roots: [{ logical_root_id: 'TOP', final_strname: { utf8: 'TOP' }, gen_id: null }] },
    evidence: { generations: [] }
  });

  assert.deepEqual(sc.roots, [1]);
  assert.deepEqual(sc.layers.map((l) => l.ld), [[1, 0], [2, 1]]);
  const leaf = sc.structs[2];
  const top = sc.structs[1];
  assert.deepEqual(leaf.elements[0].bbox, [-10, 5, 30, 25]);
  assert.deepEqual(leaf.elements[1].bbox, [40, -20, 50, 10]);
  assert.deepEqual(leaf.ownBbox, [-10, -20, 50, 25]);
  assert.deepEqual(leaf.bbox, [-10, -20, 50, 25]);
  assert.deepEqual(leaf.anchor, [-10, -20]);
  // TOP ownBbox stays [0, 0, 10, 10] while TOP bbox merges SREF (90..150, 30..75) and 2x1 AREF (290..450, -20..25)
  assert.deepEqual(top.ownBbox, [0, 0, 10, 10]);
  assert.deepEqual(top.bbox, [0, -20, 450, 75]);
  assert.deepEqual(top.anchor, [0, -20]);

  // Verify assemble() indexed loops match expected rectsArr, texts, and duplicate-frame deduplication
  const assembled = assemble(sc, [
    {
      begin: { target: 'vectors' },
      blocks: [
        {
          family: 0,
          kind: 0,
          node: 2,
          page: 0,
          stride: 4,
          ordinals: ['0', '0'],
          xy: Int32Array.from([-10, 5, 30, 25, -10, 5, 30, 25]),
          labels: []
        },
        {
          family: 0,
          kind: 3,
          node: 2,
          page: 0,
          stride: 2,
          ordinals: ['1'],
          xy: Int32Array.from([40, -20]),
          labels: [new TextEncoder().encode('PIN1')]
        }
      ]
    }
  ]);
  assert.deepEqual([...assembled.structs[2].layers[0].rectsArr], [-10, 5, 30, 25]);
  assert.deepEqual(assembled.structs[2].layers[0].rectElArr, ['0']);
  assert.deepEqual(assembled.structs[2].texts, [[0, 40, -20, 'PIN1', '1']]);
});
