import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  ANGLE_MODES,
  SNAP_MODES,
  RULER_MODES,
  RULER_STYLE_PX,
  isBitmapRulerScene,
  constrainAngle,
  findSnap,
  createRulerState,
  createRulerController,
  formatSegmentLabel,
  formatTotalLabel,
  polylineLength,
  paintRulers
} from '../ui/render/ruler.js';
import {
  DIM_STORAGE_KEY,
  DIM_NONE,
  DIM_DARKEN,
  DIM_GRAYSCALE,
  DIM_BOTH,
  DEFAULT_DIM_STRENGTH,
  clampDimStrength,
  createDimSettings,
  normalizeDimSettings,
  resolveDimMode,
  resolveDimStrength,
  loadDimPrefs,
  saveDimPrefs,
  createDimmingController,
  dimModeCode,
  dimAlphaMul,
  dimColor
} from '../ui/render/dimming.js';
import { drawPasses, grayscaleDim } from '../ui/styles/draw.js';
import { createTarget } from '../ui/styles/raster.js';
import { resolve } from '../ui/styles/resolve.js';
import { Canvas2DRenderer } from '../ui/render/canvas2d.js';
import { walk } from '../ui/render/geometry.js';

// ---- Ruler Angle Lock Math ------------------------------------------------------------

test('constrainAngle enforces free, 4-way orthogonal, and 8-way 45-degree locking', () => {
  assert.deepEqual(ANGLE_MODES, ['4way', '8way', 'free']);
  assert.deepEqual(SNAP_MODES, ['point', 'edge', 'both', 'off']);
  assert.deepEqual(RULER_MODES, ['single', 'polyline']);

  // Free passes target untouched
  assert.deepEqual(constrainAngle([10, 20], [37, 51], 'free'), [37, 51]);

  // 4-way locks strictly horizontal or vertical
  assert.deepEqual(constrainAngle([100, 200], [160, 225], '4way'), [160, 200]);
  assert.deepEqual(constrainAngle([100, 200], [115, 290], '4way'), [100, 290]);
  assert.deepEqual(constrainAngle([100, 200], [20, 180], '4way'), [20, 200]);
  assert.deepEqual(constrainAngle([100, 200], [95, 50], '4way'), [100, 50]);

  // 8-way locks to exact 0/45/90/135/180/225/270/315 degree rays
  assert.deepEqual(constrainAngle([0, 0], [100, 10], '8way'), [100, 0]);
  assert.deepEqual(constrainAngle([0, 0], [100, 80], '8way'), [90, 90]);
  assert.deepEqual(constrainAngle([0, 0], [10, 100], '8way'), [0, 100]);
  assert.deepEqual(constrainAngle([0, 0], [-80, 100], '8way'), [-90, 90]);
  assert.deepEqual(constrainAngle([0, 0], [-100, -10], '8way'), [-100, 0]);
  assert.deepEqual(constrainAngle([0, 0], [-100, -60], '8way'), [-80, -80]);
  assert.deepEqual(constrainAngle([0, 0], [-5, -100], '8way'), [0, -100]);
  assert.deepEqual(constrainAngle([0, 0], [120, -80], '8way'), [100, -100]);
});

// ---- Ruler Geometry Snap Engine -------------------------------------------------------

function makeSnapScene() {
  // Layer 0 (visible): rect [0, 0, 100, 50] + triangle [200, 0, 260, 0, 230, 60]
  // Layer 1 (hidden):  rect [300, 0, 400, 50]
  // Layer 0 in struct 1 (placed rotated R90 at [500, 100]): rect [0, 0, 40, 20] -> world [480, 100, 500, 140]
  // Layer 0 in struct 2 (L-shape with edgesArr + decomposed rectsArr): internal cut at x=50 must NOT snap!
  const l0 = {
    l: 0,
    rectsArr: Float64Array.from([0, 0, 100, 50]),
    rectElArr: Int32Array.from([0]),
    trisArr: Float64Array.from([200, 0, 260, 0, 230, 60]),
    triElArr: Int32Array.from([1]),
    edgesArr: null,
    edgeElArr: null
  };
  const l1 = {
    l: 1,
    rectsArr: Float64Array.from([300, 0, 400, 50]),
    rectElArr: Int32Array.from([2]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  };
  const rotLayer = {
    l: 0,
    rectsArr: Float64Array.from([0, 0, 40, 20]),
    rectElArr: Int32Array.from([0]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  };
  const polyLayer = {
    l: 0,
    // Decomposed into two rects sharing internal cut x=50, y in [200, 240]
    rectsArr: Float64Array.from([0, 200, 50, 240, 50, 200, 100, 280]),
    rectElArr: Int32Array.from([10, 10]),
    trisArr: null,
    triElArr: null,
    edgesArr: Float64Array.from([
      0, 200, 100, 200,
      100, 200, 100, 280,
      100, 280, 50, 280,
      50, 280, 50, 240,
      50, 240, 0, 240,
      0, 240, 0, 200
    ]),
    edgeElArr: Int32Array.from([10, 10, 10, 10, 10, 10])
  };
  const scene = {
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
    structs: [
      { bbox: [0, 0, 400, 60], layers: [l0, l1] },
      { bbox: [0, 0, 40, 20], layers: [rotLayer] },
      { bbox: [0, 200, 100, 280], layers: [polyLayer] }
    ]
  };
  const frame = {
    v: { cx: 200, cy: 100, s: 1 },
    inst: new Map([
      [0, [[1, 0, 0, 1, 0, 0]]],
      [1, [[0, 1, -1, 0, 500, 100]]], // R90 at (500, 100): (x,y)->(500-y, 100+x)
      [2, [[1, 0, 0, 1, 0, 0]]]
    ])
  };
  return { scene, frame, vis: [true, false] };
}

test('findSnap snaps vertices, midpoints, edges, rotated instances, ignores hidden layers and internal seams', () => {
  const { scene, frame, vis } = makeSnapScene();

  // Point snap to rectangle corner
  const vHit = findSnap(scene, frame, vis, [103, 47], 1, 'point');
  assert.equal(vHit.kind, 'vertex');
  assert.deepEqual(vHit.pt, [100, 50]);

  // Point snap to edge midpoint
  const mHit = findSnap(scene, frame, vis, [51, 2], 1, 'point');
  assert.equal(mHit.kind, 'midpoint');
  assert.deepEqual(mHit.pt, [50, 0]);

  // Point snap to triangle apex
  const tHit = findSnap(scene, frame, vis, [232, 58], 1, 'point');
  assert.equal(tHit.kind, 'vertex');
  assert.deepEqual(tHit.pt, [230, 60]);

  // Edge snap projects orthogonally onto rectangle edge
  const eHit = findSnap(scene, frame, vis, [33, 4], 1, 'edge');
  assert.equal(eHit.kind, 'edge');
  assert.deepEqual(eHit.pt, [33, 0]);

  // Rotated R90 instance: local (40, 20) -> world (480, 140)
  const rotHit = findSnap(scene, frame, vis, [482, 138], 1, 'point');
  assert.equal(rotHit.kind, 'vertex');
  assert.deepEqual(rotHit.pt, [480, 140]);

  // Hidden layer (layer 1 at [300..400, 0..50]) is ignored
  const hidHit = findSnap(scene, frame, vis, [301, 1], 1, 'point');
  assert.equal(hidHit.kind, 'none');
  assert.deepEqual(hidHit.pt, [301, 1]);

  // Internal cut edge x=50, y in (200, 240) of decomposed L-shape must NOT snap
  const cutMiss = findSnap(scene, frame, vis, [50, 220], 1, 'edge');
  assert.equal(cutMiss.kind, 'none');

  // Outer L-shape edge x=50, y in [240, 280] DOES snap cleanly
  const outerHit = findSnap(scene, frame, vis, [52, 260], 1, 'edge');
  assert.equal(outerHit.kind, 'edge');
  assert.deepEqual(outerHit.pt, [50, 260]);

  // Snap 'off' returns raw rounded coordinate
  const offHit = findSnap(scene, frame, vis, [102.6, 48.2], 1, 'off');
  assert.equal(offHit.kind, 'none');
  assert.deepEqual(offHit.pt, [103, 48]);
});

test('findSnap angle-lock + snap interaction measures exact orthogonal edge-to-edge and staggered distances', () => {
  const { scene, frame, vis } = makeSnapScene();

  // Horizontal 4-way + edge snap from (0, 25) toward right edge of rect x=100 (cursor slightly off-axis at y=30)
  const edgeRay = findSnap(scene, frame, vis, [97, 30], 1, 'edge', {
    anchor: [0, 25],
    angleMode: '4way'
  });
  assert.equal(edgeRay.kind, 'edge');
  assert.deepEqual(edgeRay.pt, [100, 25]);
  assert.deepEqual(edgeRay.refPt, [100, 25]);

  // Horizontal 4-way + point snap aligning to staggered corner (100, 50) from anchor (0, 20)
  const staggered = findSnap(scene, frame, vis, [98, 49], 1, 'point', {
    anchor: [0, 20],
    angleMode: '4way'
  });
  assert.equal(staggered.kind, 'vertex');
  assert.deepEqual(staggered.pt, [100, 20]);
  assert.deepEqual(staggered.refPt, [100, 50]);

  // 8-way + point snap projects snapped vertex onto exact 45-degree ray
  const diag = findSnap(scene, frame, vis, [99, 51], 1, 'point', {
    anchor: [50, 0],
    angleMode: '8way'
  });
  assert.equal(diag.kind, 'vertex');
  assert.deepEqual(diag.pt, [100, 50]);
});

test('findSnap respects maxCandidates budget on dense layouts', () => {
  const rects = [];
  for (let i = 0; i < 1000; i++) rects.push(i * 20, 0, i * 20 + 10, 10);
  const scene = {
    layers: [{ ld: [1, 0] }],
    structs: [{ bbox: [0, 0, 20000, 10], layers: [{ l: 0, rectsArr: Float64Array.from(rects) }] }]
  };
  const frame = { v: { cx: 10000, cy: 5, s: 1 }, inst: new Map([[0, [[1, 0, 0, 1, 0, 0]]]]) };
  // With tiny budget=10, rect #900 at x=18000 is beyond budget and skipped safely without throwing
  const capped = findSnap(scene, frame, [true], [18001, 1], 1, 'point', { maxCandidates: 10 });
  assert.equal(capped.kind, 'none');
  // With full budget, rect #900 snaps cleanly
  const full = findSnap(scene, frame, [true], [18001, 1], 1, 'point', { maxCandidates: 5000 });
  assert.equal(full.kind, 'vertex');
  assert.deepEqual(full.pt, [18000, 0]);
});

// ---- Ruler State Machine, Formatting & Screen-Invariant Overlay -----------------------

test('createRulerState handles single, polyline, Esc two-step exit, right-click, and Shift+K clear', () => {
  const st = createRulerState();
  assert.equal(st.active, false);
  assert.equal(st.handleEscape(), false); // Esc inactive -> does not consume

  st.toggle();
  assert.equal(st.active, true);

  // Single mode: click start -> duplicate ignored -> click end commits
  assert.equal(st.placePoint([0, 0]).action, 'start');
  assert.equal(st.placePoint([0, 0]).action, 'noop');
  const committed = st.placePoint([1000, 0]);
  assert.equal(committed.action, 'commit');
  assert.equal(st.count(), 1);
  assert.equal(st.hasDraft(), false);

  // Single-point draft cancelled on first Esc; second Esc exits ruler mode
  st.placePoint([500, 500]);
  assert.equal(st.hasDraft(), true);
  assert.equal(st.handleEscape(), true);
  assert.equal(st.hasDraft(), false);
  assert.equal(st.active, true);
  assert.equal(st.handleEscape(), true);
  assert.equal(st.active, false);

  // Polyline mode: 3 vertices -> Esc commits cleanly while staying active
  st.setActive(true);
  st.setMode('polyline');
  st.placePoint([0, 0]);
  st.placePoint([300, 0]);
  st.placePoint([300, 400]);
  assert.equal(st.handleEscape(), true);
  assert.equal(st.active, true);
  assert.equal(st.count(), 2);
  assert.equal(polylineLength(st.rulers[1].points), 700);

  // Right-click commits active multi-point polyline, discards 1-point draft
  st.placePoint([0, 0]);
  st.placePoint([100, 0]);
  assert.equal(st.handleRightClick(), true);
  assert.equal(st.count(), 3);
  st.placePoint([50, 50]);
  assert.equal(st.handleRightClick(), true);
  assert.equal(st.count(), 3);
  assert.equal(st.hasDraft(), false);

  // clearAll works even after exiting ruler mode (Shift+K)
  st.setActive(false);
  assert.equal(st.clearAll(), true);
  assert.equal(st.count(), 0);
});

test('ruler label formatting and screen-invariant paintRulers metrics across 20x zoom', () => {
  // 1 dbu = 0.001 µm (1 nm)
  assert.equal(formatSegmentLabel([0, 0], [1250, 0], '1/1000'), '1.25 µm');
  assert.equal(formatSegmentLabel([0, 0], [3000, 4000], '1/1000'), '5 µm (Δx 3, Δy 4)');
  assert.equal(formatTotalLabel([[0, 0], [1000, 0], [1000, 2500]], '1/1000'), 'Σ 3.5 µm');
  assert.equal(formatSegmentLabel([0, 0], [500, 0], null), '500 dbu');
  assert.equal(formatSegmentLabel([0, 0], [300, 400], null), '500 dbu (Δx 300, Δy 400)');

  const st = createRulerState();
  st.setActive(true);
  st.setMode('polyline');
  st.placePoint([0, 0]);
  st.placePoint([1000, 0]);
  st.placePoint([1000, 2000]);
  st.finishDraft();
  st.hover = { pt: [1000, 2000], snap: { kind: 'vertex', pt: [1000, 2000], refPt: [1000, 2000], distPx: 0 } };

  const mockCtx = () => ({
    lineWidth: 1,
    save() {},
    restore() {},
    setTransform() {},
    setLineDash() {},
    beginPath() {},
    closePath() {},
    moveTo() {},
    lineTo() {},
    quadraticCurveTo() {},
    arc() {},
    stroke() {},
    fill() {},
    strokeRect() {},
    fillRect() {},
    fillText() {},
    measureText: (txt) => ({ width: txt.length * 6.5 })
  });

  paintRulers(mockCtx(), { W: 800, H: 600, dpr: 2, v: { cx: 1000, cy: 1500, s: 0.05 } }, st, '1/1000');
  const zoomedOut = st.lastRendered;
  paintRulers(mockCtx(), { W: 800, H: 600, dpr: 2, v: { cx: 1000, cy: 1950, s: 1.0 } }, st, '1/1000');
  const zoomedIn = st.lastRendered;

  assert.equal(zoomedOut.lineWidth, RULER_STYLE_PX.lineWidth);
  assert.equal(zoomedIn.lineWidth, RULER_STYLE_PX.lineWidth);
  assert.equal(zoomedOut.pillHeight, RULER_STYLE_PX.pillHeight);
  assert.equal(zoomedIn.pillHeight, RULER_STYLE_PX.pillHeight);
  assert.equal(zoomedOut.snap.radius, RULER_STYLE_PX.reticleRadius);
  assert.equal(zoomedIn.snap.radius, RULER_STYLE_PX.reticleRadius);
  assert.deepEqual(zoomedOut.segments.map((s) => s.label), ['1 µm', '2 µm']);
  assert.deepEqual(zoomedOut.totals.map((s) => s.label), ['Σ 3 µm']);
  assert.deepEqual(zoomedIn.segments.map((s) => s.label), ['2 µm']);
  assert.deepEqual(zoomedIn.totals.map((s) => s.label), ['Σ 3 µm']);
});

// ---- Dimming Config, Persistence & Pixel Math Parity ----------------------------------

test('dimming settings normalize, resolve modes & strength, and skip localStorage strictly when embedded', () => {
  assert.equal(DEFAULT_DIM_STRENGTH, 0.5);
  assert.equal(clampDimStrength(0), 0);
  assert.equal(clampDimStrength(0.35), 0.35);
  assert.equal(clampDimStrength(0.5), 0.5);
  assert.equal(clampDimStrength(0.72), 0.72);
  assert.equal(clampDimStrength(0.95), 0.95);
  assert.equal(clampDimStrength(1), 1);
  assert.equal(clampDimStrength(-0.5), 0);
  assert.equal(clampDimStrength(1.5), 1);
  for (const bad of [undefined, null, NaN, Infinity, -Infinity, '', '0.5', false, true, {}]) {
    assert.equal(clampDimStrength(bad), DEFAULT_DIM_STRENGTH);
  }

  assert.deepEqual(createDimSettings(), { onSelect: true, onInPlace: true, mode: 'darken', strength: 0.5 });
  assert.deepEqual(normalizeDimSettings({ onSelect: false, mode: 'invalid', strength: 2.5 }), {
    onSelect: false,
    onInPlace: true,
    mode: 'darken',
    strength: 1
  });
  assert.deepEqual(normalizeDimSettings({ onSelect: true, onInPlace: false, mode: 'darken', strength: 0.35 }), {
    onSelect: true,
    onInPlace: false,
    mode: 'darken',
    strength: 0.35
  });
  assert.deepEqual(normalizeDimSettings({ onSelect: true, onInPlace: true, mode: 'grayscale' }), {
    onSelect: true,
    onInPlace: true,
    mode: 'grayscale',
    strength: 0.5
  });

  assert.equal(resolveDimMode({ onSelect: true, onInPlace: true, mode: 'darken' }, 'select'), DIM_DARKEN);
  assert.equal(resolveDimMode({ onSelect: false, onInPlace: true, mode: 'darken' }, 'select'), DIM_NONE);
  assert.equal(resolveDimMode({ onSelect: true, onInPlace: true }, 'select'), DIM_DARKEN);
  assert.equal(resolveDimMode({ onSelect: true, onInPlace: true }, 'inPlace'), DIM_DARKEN);
  assert.equal(resolveDimMode({ onSelect: true, onInPlace: true, mode: 'grayscale' }, 'inPlace'), DIM_GRAYSCALE);
  assert.equal(resolveDimMode({ onSelect: true, onInPlace: false, mode: 'both' }, 'inPlace'), DIM_NONE);
  assert.equal(resolveDimStrength({ strength: 0.35 }), 0.35);
  assert.equal(resolveDimStrength({ strength: -1 }), 0);
  assert.equal(resolveDimStrength(null), 0.5);
  assert.equal(dimModeCode(true), DIM_BOTH);
  assert.equal(dimModeCode(false), DIM_NONE);

  // Non-embed persists to localStorage under DIM_STORAGE_KEY
  const store = new Map();
  const prevDesc = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => store.set(k, String(v))
    }
  });
  try {
    const cfg = createDimSettings();
    cfg.onSelect = false;
    cfg.mode = 'grayscale';
    cfg.strength = 0.45;
    assert.equal(saveDimPrefs(cfg, false), true);
    assert.ok(store.has(DIM_STORAGE_KEY));
    const loaded = createDimSettings();
    loadDimPrefs(loaded, false);
    assert.deepEqual(loaded, { onSelect: false, onInPlace: true, mode: 'grayscale', strength: 0.45 });
  } finally {
    if (prevDesc) Object.defineProperty(globalThis, 'localStorage', prevDesc);
    else delete globalThis.localStorage;
  }

  // Embedded mode NEVER touches localStorage
  let touched = false;
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    get() {
      touched = true;
      throw new Error('localStorage forbidden in embed');
    }
  });
  try {
    const cfg = createDimSettings();
    assert.equal(saveDimPrefs(cfg, true), false);
    loadDimPrefs(cfg, true);
    assert.equal(touched, false);
  } finally {
    if (prevDesc) Object.defineProperty(globalThis, 'localStorage', prevDesc);
    else delete globalThis.localStorage;
  }
});

test('dimColor and dimAlphaMul scale continuously at strengths 0, 0.35, 0.72 (exact compat), and 0.95 across all 4 modes', () => {
  const red = 0xff2020;
  const teal = 0x22ccaa;
  const darkBg = 0x090f17;
  const lightBg = 0xffffff;
  const rgb = (c) => [(c >> 16) & 255, (c >> 8) & 255, c & 255];

  // Strength 0 returns exact unmodified color & alpha 1.0 for every mode and background.
  for (const bg of [darkBg, lightBg]) {
    for (const c of [red, teal]) {
      for (const mode of [DIM_NONE, DIM_DARKEN, DIM_GRAYSCALE, DIM_BOTH]) {
        assert.equal(dimColor(c, bg, mode, 0), c);
        assert.equal(dimAlphaMul(mode, 0), 1);
      }
    }
  }

  // Default strength 0.5 matches explicit strength 0.5 identically across all modes.
  assert.equal(dimAlphaMul(DIM_NONE, 0.5), 1);
  assert.equal(dimAlphaMul(DIM_DARKEN, 0.5), 1 - 0.625 * 0.5);
  assert.equal(dimAlphaMul(DIM_GRAYSCALE, 0.5), 1 - (0.5 * 0.15) / 0.72);
  assert.equal(dimAlphaMul(DIM_BOTH, 0.5), 1 - 0.625 * 0.5);
  for (const bg of [darkBg, lightBg]) {
    for (const mode of [DIM_NONE, DIM_DARKEN, DIM_GRAYSCALE, DIM_BOTH]) {
      assert.equal(dimColor(red, bg, mode, 0.5), dimColor(red, bg, mode));
      assert.equal(dimAlphaMul(mode, 0.5), dimAlphaMul(mode));
    }
  }

  // Strength 0.72 keeps exact grayscale calibration reference matching WebGL2 and RGBA shaders.
  assert.equal(dimAlphaMul(DIM_NONE, 0.72), 1);
  assert.equal(dimAlphaMul(DIM_DARKEN, 0.72), 0.55);
  assert.equal(dimAlphaMul(DIM_GRAYSCALE, 0.72), 0.85);
  assert.equal(dimAlphaMul(DIM_BOTH, 0.72), 0.55);

  // Strength 0.35: partial desaturation/blending strictly between strength 0 and strength 0.72.
  assert.equal(dimAlphaMul(DIM_DARKEN, 0.35), 1 - 0.625 * 0.35);
  assert.equal(dimAlphaMul(DIM_BOTH, 0.35), 1 - 0.625 * 0.35);
  assert.equal(dimAlphaMul(DIM_GRAYSCALE, 0.35), 1 - (0.35 * 0.15) / 0.72);
  for (const bg of [darkBg, lightBg]) {
    const [r0] = rgb(red);
    const [r35] = rgb(dimColor(red, bg, DIM_DARKEN, 0.35));
    const [r72] = rgb(dimColor(red, bg, DIM_DARKEN, 0.72));
    const [r95] = rgb(dimColor(red, bg, DIM_DARKEN, 0.95));
    const [rBg] = rgb(bg);
    if (bg === darkBg) {
      assert.ok(r0 > r35 && r35 > r72 && r72 > r95 && r95 >= rBg);
    } else {
      const [, g0] = rgb(red);
      const [, g35] = rgb(dimColor(red, bg, DIM_DARKEN, 0.35));
      const [, g72] = rgb(dimColor(red, bg, DIM_DARKEN, 0.72));
      const [, g95] = rgb(dimColor(red, bg, DIM_DARKEN, 0.95));
      assert.ok(g0 < g35 && g35 < g72 && g72 < g95 && g95 <= 255);
    }
    // Partial grayscale at 0.35 retains some chroma (R > G), while 0.72 & 0.95 reach full desat (R == G on white bg)
    const [gr35, gg35] = rgb(dimColor(red, bg, DIM_GRAYSCALE, 0.35));
    assert.ok(gr35 > gg35 + 20, 'strength 0.35 grayscale must partially desaturate');
    if (bg === lightBg) {
      const [gr72, gg72, gb72] = rgb(dimColor(red, bg, DIM_GRAYSCALE, 0.72));
      const [gr95, gg95, gb95] = rgb(dimColor(red, bg, DIM_GRAYSCALE, 0.95));
      assert.equal(gr72, gg72);
      assert.equal(gg72, gb72);
      assert.equal(gr95, gg95);
      assert.equal(gg95, gb95);
      assert.ok(gr95 > gr72, 'strength 0.95 grayscale on white bg must blend further toward white');
    }
  }

  // Strength 0.95 alpha scaling
  assert.equal(dimAlphaMul(DIM_DARKEN, 0.95), 1 - 0.625 * 0.95);
  assert.equal(dimAlphaMul(DIM_BOTH, 0.95), 1 - 0.625 * 0.95);
  assert.equal(dimAlphaMul(DIM_GRAYSCALE, 0.95), 1 - (0.95 * 0.15) / 0.72);
  assert.equal(dimAlphaMul(DIM_NONE, 0.95), 1);

  // Verify WebGL2 shader declares and uses u_dimStrength with matching continuous formula.
  const webglSrc = readFileSync(new URL('../ui/render/webgl.js', import.meta.url), 'utf8');
  assert.ok(webglSrc.includes('uniform float u_dimStrength;'));
  assert.ok(webglSrc.includes("'u_dimStrength'"));
  assert.ok(webglSrc.includes('gl.uniform1f(u.u_dimStrength, strength);'));
});

test('#dimModal slider provides live preview on input, persists on change, resets defaults, and skips storage in embed', () => {
  const makeEl = (tag = 'div') => {
    const node = {
      tag: tag.toUpperCase(),
      id: '',
      type: '',
      name: '',
      value: '',
      min: '',
      max: '',
      step: '',
      checked: false,
      className: '',
      textContent: '',
      open: false,
      children: [],
      attributes: new Map(),
      setAttribute(k, v) {
        this.attributes.set(k, String(v));
      },
      getAttribute(k) {
        return this.attributes.get(k) ?? null;
      },
      replaceChildren(...items) {
        this.children = [...items];
      },
      append(...items) {
        this.children.push(...items);
      },
      showModal() {
        this.open = true;
      },
      close() {
        this.open = false;
      }
    };
    return node;
  };
  const findById = (root, id) => {
    if (!root) return null;
    if (root.id === id) return root;
    for (const c of root.children ?? []) {
      const hit = findById(c, id);
      if (hit) return hit;
    }
    return null;
  };
  const walkAll = (root, fn) => {
    if (!root) return;
    fn(root);
    for (const c of root.children ?? []) walkAll(c, fn);
  };

  const dialog = makeEl('dialog');
  dialog.id = 'dimModal';
  const prevDoc = globalThis.document;
  const prevDesc = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const store = new Map();
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => (id === 'dimModal' ? dialog : findById(dialog, id)),
    createElement: (tag) => makeEl(tag)
  };
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => store.set(k, String(v))
    }
  });

  try {
    let frames = 0;
    const savedDesktop = [];
    const settings = createDimSettings();
    const ctrl = createDimmingController({
      settings,
      renderer: { frame: () => frames++ },
      session: { desktop: true, saveSetting: (k, v) => savedDesktop.push([k, v]) },
      embedded: false
    });
    ctrl.openDialog();
    assert.equal(dialog.open, true);

    const slider = findById(dialog, 'dimStrength');
    const readout = findById(dialog, 'dimStrengthValue');
    const resetBtn = findById(dialog, 'dimReset');
    const darkenRadio = findById(dialog, 'dimModeDarken');
    assert.ok(slider && readout && resetBtn && darkenRadio);
    assert.equal(darkenRadio.checked, true);
    assert.equal(slider.type, 'range');
    assert.equal(slider.min, '0');
    assert.equal(slider.max, '95');
    assert.equal(slider.step, '1');
    assert.equal(slider.value, '50');
    assert.equal(readout.textContent, '50%');

    // Strict CSP: zero inline style attributes anywhere in #dimModal
    walkAll(dialog, (n) => {
      assert.equal(n.getAttribute('style'), null);
      assert.equal('style' in n, false);
    });

    // Dragging (input): live preview frame(), updates settings & readout, ZERO storage/desktop disk spam!
    slider.value = '35';
    slider.oninput();
    assert.equal(settings.strength, 0.35);
    assert.equal(readout.textContent, '35%');
    assert.equal(frames, 1);
    assert.equal(store.size, 0);
    assert.equal(savedDesktop.length, 0);

    // Release (change): persists to storage AND desktop settings.json
    slider.value = '90';
    slider.onchange();
    assert.equal(settings.strength, 0.9);
    assert.equal(readout.textContent, '90%');
    assert.equal(frames, 2);
    assert.equal(store.has(DIM_STORAGE_KEY), true);
    assert.equal(JSON.parse(store.get(DIM_STORAGE_KEY)).strength, 0.9);
    assert.equal(savedDesktop.length, 1);
    assert.equal(savedDesktop[0][0], 'dimSettings');
    assert.equal(savedDesktop[0][1].strength, 0.9);

    // Reset button restores mode to 'darken', strength to 0.5, slider to '50', readout to '50%', persists & renders
    settings.mode = 'both';
    resetBtn.onclick();
    assert.equal(settings.mode, 'darken');
    assert.equal(darkenRadio.checked, true);
    assert.equal(settings.strength, 0.5);
    assert.equal(slider.value, '50');
    assert.equal(readout.textContent, '50%');
    assert.equal(frames, 3);
    assert.equal(savedDesktop.length, 2);
    assert.equal(savedDesktop[1][1].mode, 'darken');
    assert.equal(savedDesktop[1][1].strength, 0.5);

    // Embedded (?embed=1): NEVER touches localStorage during input, change, or reset
    let touched = false;
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      get() {
        touched = true;
        throw new Error('localStorage forbidden in embed');
      }
    });
    const embedSettings = createDimSettings();
    let embedFrames = 0;
    const embedCtrl = createDimmingController({
      settings: embedSettings,
      renderer: { frame: () => embedFrames++ },
      session: null,
      embedded: true
    });
    embedCtrl.openDialog();
    const eSlider = findById(dialog, 'dimStrength');
    const eReset = findById(dialog, 'dimReset');
    eSlider.value = '20';
    eSlider.oninput();
    eSlider.onchange();
    eReset.onclick();
    assert.equal(touched, false);
    assert.equal(embedSettings.mode, 'darken');
    assert.equal(embedSettings.strength, 0.5);
    assert.equal(embedFrames, 3);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
    if (prevDesc) Object.defineProperty(globalThis, 'localStorage', prevDesc);
    else delete globalThis.localStorage;
  }
});

test('dimColor, dimAlphaMul, drawPasses, and Canvas2D in-place pass honor all 4 dim modes on dark & light bg', () => {
  const red = 0xff2020;
  const darkBg = 0x090f17;
  const lightBg = 0xffffff;

  // Mode 0 (none)
  assert.equal(dimColor(red, darkBg, DIM_NONE), red);
  assert.equal(dimAlphaMul(DIM_NONE), 1);

  // Mode 1 (darken): preserves hue (R > G, R > B) while fading 50% toward bg by default
  const dDark = dimColor(red, darkBg, DIM_DARKEN);
  const dDarkR = (dDark >> 16) & 255, dDarkG = (dDark >> 8) & 255, dDarkB = dDark & 255;
  assert.ok(dDarkR > dDarkG + 40 && dDarkR > dDarkB + 40, 'Darken mode must preserve hue saturation');
  assert.equal(dDarkR, Math.round(255 * 0.5 + 9 * 0.5));
  assert.equal(dimAlphaMul(DIM_DARKEN), 1 - 0.625 * 0.5);

  const dLight = dimColor(red, lightBg, DIM_DARKEN);
  assert.equal((dLight >> 16) & 255, 255);
  assert.equal((dLight >> 8) & 255, Math.round(32 * 0.5 + 255 * 0.5));

  // Mode 2 (grayscale): calibrated against fixed 0.72 reference (full neutral luminance at 0.72, partial at default 0.5)
  const gLight72 = dimColor(red, lightBg, DIM_GRAYSCALE, 0.72);
  const gLight72R = (gLight72 >> 16) & 255, gLight72G = (gLight72 >> 8) & 255, gLight72B = gLight72 & 255;
  assert.equal(gLight72R, gLight72G);
  assert.equal(gLight72G, gLight72B);
  const luma = 0.299 * 255 + 0.587 * 32 + 0.114 * 32;
  assert.equal(gLight72R, Math.round(luma * 0.75 + 255 * 0.25));
  assert.equal(dimAlphaMul(DIM_GRAYSCALE, 0.72), 0.85);
  assert.equal(dimAlphaMul(DIM_GRAYSCALE), 1 - (0.5 * 0.15) / 0.72);

  // Mode 3 (both): matches grayscaleDim exact formula & darken alpha
  assert.equal(dimColor(red, darkBg, DIM_BOTH), grayscaleDim(red, darkBg));
  assert.equal(dimColor(red, lightBg, DIM_BOTH), grayscaleDim(red, lightBg));
  assert.equal(dimAlphaMul(DIM_BOTH), 1 - 0.625 * 0.5);

  // drawPasses produces distinct exact pixels for none / darken / grayscale / both
  const layer = {
    l: 0,
    rectsArr: Float64Array.from([0, 0, 10, 10]),
    rectElArr: Int32Array.from([0]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  };
  const scene = {
    layers: [{ ld: [1, 0], names: [] }],
    roots: [0],
    structs: [{ bbox: [0, 0, 10, 10], layers: [layer], refs: [], texts: [] }]
  };
  const res = resolve({
    files: [{ level: 'pdk', name: 't', doc: { format: 'laylark-layer-styles/1', layers: [{ source: { ld: [1, 0] }, fill: '#ff2020', frame: null, opacity: 1 }] } }],
    scene
  });
  const inst = new Map([[0, [[1, 0, 0, 1, 0, 0]]]]);
  const samplePx = (bg, dim, dimStrength = DEFAULT_DIM_STRENGTH) => {
    const t = createTarget(12, 12, bg);
    drawPasses(t, scene, res, inst, { cx: 5, cy: 5, s: 1 }, { dpr: 1, k: 1, dim, dimStrength });
    const o = 4 * (6 * 12 + 6);
    return [t.data[o], t.data[o + 1], t.data[o + 2]];
  };

  for (const bg of [darkBg, lightBg]) {
    const pNone = samplePx(bg, DIM_NONE);
    const pDark = samplePx(bg, DIM_DARKEN);
    const pGray = samplePx(bg, DIM_GRAYSCALE);
    const pBoth = samplePx(bg, DIM_BOTH);
    assert.deepEqual(pNone, [255, 32, 32]);
    assert.notDeepEqual(pDark, pNone);
    assert.notDeepEqual(pGray, pDark);
    assert.notDeepEqual(pBoth, pGray);
    assert.notDeepEqual(pBoth, pDark);
    // In darken mode, red channel stays distinctly above green/blue; at 0.72 grayscale on white, channels match
    assert.ok(pDark[0] > pDark[1] + 20);
    if (bg === lightBg) {
      const pGray72 = samplePx(bg, DIM_GRAYSCALE, 0.72);
      assert.equal(pGray72[0], pGray72[1]);
    }
  }

  // Canvas2DRenderer Pass 1 in-place uses unified dimSettings without separate wash veil
  const prevDoc = globalThis.document;
  const prevImageData = globalThis.ImageData;
  globalThis.ImageData = class { constructor(data, w, h) { this.data = data; this.width = w; this.height = h; } };
  globalThis.document = {
    createElement() {
      let col = '#000000';
      return {
        width: 1,
        height: 1,
        getContext() {
          return {
            get fillStyle() { return col; },
            set fillStyle(v) { col = v; },
            fillRect() {}
          };
        }
      };
    }
  };
  try {
    const cpu = Object.assign(Object.create(Canvas2DRenderer.prototype), {
      cv: { width: 12, height: 12 },
      scene,
      res,
      entryVis: [true],
      vis: [true],
      sel: null,
      lineHl: null,
      context: { si: 0, m: [1, 0, 0, 1, 0, 0], path: [{ si: 0 }, { si: 0, ri: 0 }] },
      dimSettings: { onSelect: true, onInPlace: false, mode: 'both' },
      g: { putImageData() {} }
    });
    const frame = { W: 12, H: 12, dpr: 1, v: { cx: 5, cy: 5, s: 1 }, tick: 0, inst, boxes: [], bg: '#090f17', ink: '#5a6680', sel: '#ffb24d' };
    cpu.paint(frame, true);
    const offOff = 4 * (6 * 12 + 6);
    assert.deepEqual([cpu.target.data[offOff], cpu.target.data[offOff + 1], cpu.target.data[offOff + 2]], [255, 32, 32]);

    cpu.dimSettings = { onSelect: true, onInPlace: true, mode: 'grayscale', strength: 0.72 };
    cpu.paint(frame, true);
    assert.deepEqual([cpu.target.data[offOff], cpu.target.data[offOff + 1], cpu.target.data[offOff + 2]], samplePx(darkBg, DIM_GRAYSCALE, 0.72));

    // Custom strength 0 leaves colors vivid even with dimming enabled; strength 0.95 dims darker than default 0.5
    cpu.dimSettings = { onSelect: true, onInPlace: true, mode: 'both', strength: 0 };
    cpu.paint(frame, true);
    assert.deepEqual([cpu.target.data[offOff], cpu.target.data[offOff + 1], cpu.target.data[offOff + 2]], [255, 32, 32]);

    cpu.dimSettings = { onSelect: true, onInPlace: true, mode: 'both', strength: 0.95 };
    cpu.paint(frame, true);
    const px95 = [cpu.target.data[offOff], cpu.target.data[offOff + 1], cpu.target.data[offOff + 2]];
    const px50 = samplePx(darkBg, DIM_BOTH);
    assert.ok(px95[0] < px50[0], 'strength 0.95 must dim closer to dark bg than default 0.5');
  } finally {
    if (prevDoc === undefined) delete globalThis.document; else globalThis.document = prevDoc;
    if (prevImageData === undefined) delete globalThis.ImageData; else globalThis.ImageData = prevImageData;
  }
});

test('index.html and commands.js expose Measure menu, Dimming Effects modal, and Track C dispatch IDs', () => {
  const html = readFileSync(new URL('../ui/index.html', import.meta.url), 'utf8');
  const cmds = readFileSync(new URL('../ui/render/commands.js', import.meta.url), 'utf8');
  const viewIdx = html.indexOf('id="viewMenu"');
  const measureIdx = html.indexOf('id="measureMenu"');
  const helpIdx = html.indexOf('id="helpMenu"');
  assert.ok(viewIdx > 0 && measureIdx > viewIdx && helpIdx > measureIdx, 'Measure menu must sit between View and Help');
  assert.ok(html.includes('id="dimModal"'), 'dimModal dialog must exist in index.html');
  assert.ok(html.includes('id="rulerToggle"'), 'rulerToggle quick button must exist in #tools');
  for (const id of ['ruler-toggle', 'ruler-clear', 'dim-settings']) {
    assert.ok(cmds.includes(`case '${id}':`), `commands.js dispatch() must support '${id}'`);
  }
  for (const planned of ['measure-area', 'measure-density', 'measure-connectivity-highlight', 'measure-connectivity-check']) {
    assert.ok(cmds.includes(`id: '${planned}'`), `Measure menu must list planned item '${planned}'`);
  }
});

test('walk skipPath omits only the exact descended occurrence (preserving siblings) and avoids Pass-1 double-compositing', () => {
  const leafLayer = {
    l: 0,
    rectsArr: Float64Array.from([0, 0, 10, 10, 12, 0, 22, 10]),
    rectElArr: Int32Array.from([0, 1]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  };
  const structs = [
    // 0: Root with two SREF placements of the SAME master cell (1) + one 2x1 AREF of (1)
    {
      name: 'Root',
      bbox: [0, 0, 120, 40],
      layers: [],
      refs: [
        { s: 1, m: [1, 0, 0, 1, 0, 0], ordinal: 0 },
        { s: 1, m: [1, 0, 0, 1, 30, 0], ordinal: 1 },
        { s: 1, m: [1, 0, 0, 1, 60, 0], cols: 2, rows: 1, dc: [30, 0], dr: [0, 0], ordinal: 2 }
      ],
      texts: []
    },
    // 1: Child master cell
    {
      name: 'Child',
      bbox: [0, 0, 22, 10],
      layers: [leafLayer],
      refs: [],
      texts: []
    }
  ];

  // Skip SREF ri=0 -> sibling ri=1 and both AREF elements must remain!
  const seenSref = [];
  walk(
    structs,
    [0],
    1,
    [-10, -10, 130, 50],
    { inst: (si, m) => { if (si === 1) seenSref.push(m[4]); }, box() {} },
    false,
    undefined,
    undefined,
    null,
    null,
    [{ si: 0 }, { si: 0, ri: 0, i: 0, j: 0 }],
    0
  );
  assert.deepEqual(seenSref, [30, 60, 90]);

  // Skip AREF element (ri=2, i=1, j=0) -> SREF ri=0, ri=1, and AREF (i=0, j=0) must remain!
  const seenAref = [];
  walk(
    structs,
    [0],
    1,
    [-10, -10, 130, 50],
    { inst: (si, m) => { if (si === 1) seenAref.push(m[4]); }, box() {} },
    false,
    undefined,
    undefined,
    null,
    null,
    [{ si: 0 }, { si: 0, ri: 2, i: 1, j: 0 }],
    0
  );
  assert.deepEqual(seenAref, [0, 30, 60]);

  // Verify single-composite pixel parity when onInPlace=false and onSelect=true:
  // With Pass 1 omitting the descended cell (ri=0) and Pass 2 drawing it once with shape 0 selected,
  // unselected shape 1 inside the descended cell must match ordinary top-level selection RGB identically!
  const scene = { layers: [{ ld: [1, 0], names: [] }], roots: [0], structs };
  const res = resolve({
    files: [{ level: 'pdk', name: 't', doc: { format: 'laylark-layer-styles/1', layers: [{ source: { ld: [1, 0] }, fill: '#22ccaa', frame: null, opacity: 0.45 }] } }],
    scene
  });
  const bgInst = new Map([[1, [[1, 0, 0, 1, 30, 0]]]]); // sibling only (ri=0 omitted!)
  const fgInst = new Map([[1, [[1, 0, 0, 1, 0, 0]]]]);  // descended cell (ri=0) drawn once
  const allInst = new Map([[1, [[1, 0, 0, 1, 0, 0], [1, 0, 0, 1, 30, 0]]]]);
  const sel = { si: 1, m: [1, 0, 0, 1, 0, 0], kind: 'el', el: 0, els: new Set([0]) };
  const darkBg = (9 << 16) | (15 << 8) | 23;

  const tInPlace = createTarget(64, 24, darkBg);
  drawPasses(tInPlace, scene, res, bgInst, { cx: 25, cy: 5, s: 1 }, { dpr: 1, k: 1, dim: DIM_NONE });
  drawPasses(tInPlace, scene, res, fgInst, { cx: 25, cy: 5, s: 1 }, { dpr: 1, k: 1, dim: DIM_BOTH, sel });

  const tTopSel = createTarget(64, 24, darkBg);
  drawPasses(tTopSel, scene, res, allInst, { cx: 25, cy: 5, s: 1 }, { dpr: 1, k: 1, dim: DIM_BOTH, sel });

  // Sample center of unselected shape 1 (world x=17, y=5 -> screen x=24, y=12)
  const px = (t) => {
    const o = 4 * (12 * 64 + 24);
    return [t.data[o], t.data[o + 1], t.data[o + 2]];
  };
  assert.deepEqual(px(tInPlace), px(tTopSel), 'Unselected shape inside descended cell must not double-composite under onInPlace=false, onSelect=true');
});

test('independent Point/Edge snap toggles, 4 combinations, bitmap selection temporary snap, and ruler visibility auto-enable', () => {
  const { scene, frame, vis } = makeSnapScene();
  assert.equal(isBitmapRulerScene(scene), false);
  assert.equal(isBitmapRulerScene({ ...scene, coverage: true }), true);
  assert.equal(isBitmapRulerScene({ ...scene, rgbaMode: true }), true);

  // 1) 'both' mode snaps to vertex/midpoint with priority over general edge at equal distance, and falls back to edge elsewhere.
  const bothVertex = findSnap(scene, frame, vis, [101, 49], 1, 'both');
  assert.equal(bothVertex.kind, 'vertex');
  assert.deepEqual(bothVertex.pt, [100, 50]);

  const bothMid = findSnap(scene, frame, vis, [50, 1], 1, 'both');
  assert.equal(bothMid.kind, 'midpoint');
  assert.deepEqual(bothMid.pt, [50, 0]);

  const bothEdge = findSnap(scene, frame, vis, [33, 3], 1, 'both');
  assert.equal(bothEdge.kind, 'edge');
  assert.deepEqual(bothEdge.pt, [33, 0]);

  // 2) findSnap skips geometry snap in coverage and rgbaMode when nothing is selected, while preserving angle lock.
  for (const patch of [{ coverage: true }, { rgbaMode: true }]) {
    const bmpScene = { ...scene, ...patch };
    const noSnap = findSnap(bmpScene, frame, vis, [102, 48], 1, 'point');
    assert.equal(noSnap.kind, 'none');
    assert.equal(noSnap.refPt, null);
    assert.deepEqual(noSnap.pt, [102, 48]);

    const locked = findSnap(bmpScene, frame, vis, [98, 28], 1, 'edge', {
      anchor: [0, 20],
      angleMode: '4way'
    });
    assert.equal(locked.kind, 'none');
    assert.deepEqual(locked.pt, [98, 20]);

    // 3) Bitmap mode WITH selected element (`el` outline or `wb`, `inst`/`box` `wb`, `text` origin) snaps ONLY to selection!
    const selElOutline = {
      kind: 'el',
      m: [1, 0, 0, 1, 0, 0],
      outline: [[10, 20], [110, 20], [110, 80], [10, 80]],
      wb: [10, 20, 110, 80]
    };
    const selVertex = findSnap(bmpScene, frame, vis, [111, 79], 1, 'both', { selection: selElOutline });
    assert.equal(selVertex.kind, 'vertex');
    assert.deepEqual(selVertex.pt, [110, 80]);

    const selEdge = findSnap(bmpScene, frame, vis, [45, 22], 1, 'both', { selection: selElOutline });
    assert.equal(selEdge.kind, 'edge');
    assert.deepEqual(selEdge.pt, [45, 20]);

    // Unselected scene vertex [0, 0] is NOT snapped in bitmap mode when only selElOutline is selected.
    const missUnselected = findSnap(bmpScene, frame, vis, [1, 1], 1, 'both', { selection: selElOutline });
    assert.equal(missUnselected.kind, 'none');

    // 4-way angle lock intersects selected object's edge cleanly.
    const selLocked = findSnap(bmpScene, frame, vis, [108, 42], 1, 'edge', {
      anchor: [0, 40],
      angleMode: '4way',
      selection: selElOutline
    });
    assert.equal(selLocked.kind, 'edge');
    assert.deepEqual(selLocked.pt, [110, 40]);

    // `inst` / `box` selection snaps to `wb` corners & edges.
    const selInst = { kind: 'inst', wb: [200, 300, 260, 340] };
    const instMid = findSnap(bmpScene, frame, vis, [230, 301], 1, 'point', { selection: selInst });
    assert.equal(instMid.kind, 'midpoint');
    assert.deepEqual(instMid.pt, [230, 300]);

    // `text` selection snaps to transformed origin point.
    const selText = { kind: 'text', m: [1, 0, 0, 1, 100, 50], x: 25, y: 15 };
    const textSnap = findSnap(bmpScene, frame, vis, [126, 64], 1, 'point', { selection: selText });
    assert.equal(textSnap.kind, 'vertex');
    assert.deepEqual(textSnap.pt, [125, 65]);
  }

  // Controller UI: only 2 independent snap buttons (Point & Edge), NO Off button!
  const makeNode = (tag = 'div') => {
    const classes = new Set();
    const attrs = new Map();
    return {
      tag: tag.toUpperCase(),
      id: '',
      type: '',
      className: '',
      textContent: '',
      hidden: false,
      disabled: false,
      title: '',
      dataset: {},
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
      append(...items) {
        this.children.push(...items);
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
      }
    };
  };
  const findAll = (root, pred, out = []) => {
    if (!root) return out;
    if (pred(root)) out.push(root);
    for (const c of root.children ?? []) findAll(c, pred, out);
    return out;
  };

  const stage = makeNode('div');
  const toggleBtn = makeNode('button');
  toggleBtn.id = 'rulerToggle';
  const prevDoc = globalThis.document;
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => (id === 'rulerToggle' ? toggleBtn : null),
    createElement: (tag) => makeNode(tag)
  };
  try {
    let overlayDraws = 0;
    const visEvents = [];
    const renderer = {
      scene,
      lastFrame: frame,
      vis,
      sel: null,
      view: { cx: 200, cy: 100, s: 1 },
      toWorld: (sx, sy) => [sx, sy],
      drawOverlayOnly() {
        overlayDraws++;
      },
      frame() {
        overlayDraws++;
      }
    };
    const ctrl = createRulerController({
      stage,
      renderer,
      onVisibleChange: (v) => visEvents.push(v)
    });

    // Ruler visibility linkage: hide rulers, then entering ruler mode auto-enables visibility.
    ctrl.setVisible(false);
    assert.equal(ctrl.visible, false);
    ctrl.setActive(true);
    assert.equal(ctrl.visible, true);
    assert.deepEqual(visEvents, [false, true]);

    const snapBtns = Object.fromEntries(
      findAll(stage, (n) => n.dataset?.rulerSnap).map((n) => [n.dataset.rulerSnap, n])
    );
    assert.deepEqual(Object.keys(snapBtns).sort(), ['edge', 'point']);
    assert.equal(snapBtns.off, undefined, 'Off button must be removed');
    // Default: Point ON, Edge OFF
    assert.equal(ctrl.snap, 'point');
    assert.equal(snapBtns.point.getAttribute('aria-pressed'), 'true');
    assert.equal(snapBtns.edge.getAttribute('aria-pressed'), 'false');

    // Toggle Edge ON -> both ON
    snapBtns.edge.onclick();
    assert.equal(ctrl.snap, 'both');
    assert.equal(snapBtns.point.getAttribute('aria-pressed'), 'true');
    assert.equal(snapBtns.edge.getAttribute('aria-pressed'), 'true');

    // Toggle Point OFF -> edge only
    snapBtns.point.onclick();
    assert.equal(ctrl.snap, 'edge');
    assert.equal(snapBtns.point.getAttribute('aria-pressed'), 'false');
    assert.equal(snapBtns.edge.getAttribute('aria-pressed'), 'true');

    // Toggle Edge OFF -> off
    snapBtns.edge.onclick();
    assert.equal(ctrl.snap, 'off');
    assert.equal(snapBtns.point.getAttribute('aria-pressed'), 'false');
    assert.equal(snapBtns.edge.getAttribute('aria-pressed'), 'false');

    // Restore Edge preference via setSnap('edge')
    ctrl.setSnap('edge');
    assert.equal(ctrl.snap, 'edge');
    assert.equal(ctrl.onMove(33, 4).snap.kind, 'edge');

    // Switch to bitmap mode with NO selection -> both buttons disabled, preference preserved!
    renderer.scene = { ...scene, coverage: true };
    renderer.sel = null;
    ctrl.syncUi();
    assert.equal(ctrl.snap, 'edge');
    assert.equal(ctrl.effectiveSnap, 'off');
    assert.equal(snapBtns.point.disabled, true);
    assert.equal(snapBtns.edge.disabled, true);
    assert.equal(snapBtns.point.getAttribute('aria-pressed'), 'false');
    assert.equal(snapBtns.edge.getAttribute('aria-pressed'), 'false');
    assert.match(snapBtns.point.title, /bitmap mode/i);
    assert.match(snapBtns.edge.title, /select a shape/i);
    assert.equal(ctrl.state.hover.snap.kind, 'none');

    // Chinese tooltip check (unselected bitmap)
    globalThis.document.documentElement.lang = 'zh';
    ctrl.relabel();
    assert.match(snapBtns.point.title, /位图模式下未选中对象时无法吸附/);

    // Clicking disabled button does NOT overwrite preference
    snapBtns.point.onclick();
    assert.equal(ctrl.snap, 'edge');

    // Select a shape in bitmap mode -> buttons UNLOCK immediately, preference restored, snaps to selected object!
    renderer.sel = { kind: 'el', wb: [10, 20, 110, 80] };
    ctrl.syncUi();
    assert.equal(snapBtns.point.disabled, false);
    assert.equal(snapBtns.edge.disabled, false);
    assert.equal(snapBtns.point.getAttribute('aria-pressed'), 'false');
    assert.equal(snapBtns.edge.getAttribute('aria-pressed'), 'true');
    assert.equal(ctrl.effectiveSnap, 'edge');
    assert.match(snapBtns.edge.title, /当前仅吸附到已选中对象/);
    globalThis.document.documentElement.lang = 'en';
    ctrl.relabel();
    assert.match(snapBtns.edge.title, /snapping to selected object only/i);
    const selBmpHit = ctrl.onMove(45, 22);
    assert.equal(selBmpHit.snap.kind, 'edge');
    assert.deepEqual(selBmpHit.pt, [45, 20]);

    // Deselect in bitmap mode -> buttons re-lock cleanly while preserving preference!
    renderer.sel = null;
    ctrl.syncUi();
    assert.equal(snapBtns.point.disabled, true);
    assert.equal(snapBtns.edge.disabled, true);
    assert.equal(ctrl.snap, 'edge');
    assert.equal(ctrl.effectiveSnap, 'off');

    // Switch back to vector mode -> restores 'edge' preference and re-enables buttons!
    renderer.scene = scene;
    ctrl.syncUi();
    assert.equal(ctrl.snap, 'edge');
    assert.equal(ctrl.effectiveSnap, 'edge');
    assert.equal(snapBtns.point.disabled, false);
    assert.equal(snapBtns.edge.disabled, false);
    assert.equal(snapBtns.edge.getAttribute('aria-pressed'), 'true');
    assert.equal(ctrl.onMove(33, 4).snap.kind, 'edge');
    assert.ok(overlayDraws > 0);

    // F12: turning off Rulers visibility while active auto-exits drawing mode, preserves committed rulers & snap,
    // and next setActive(true) immediately restores visible=true.
    ctrl.setActive(true);
    ctrl.state.placePoint([0, 0]);
    ctrl.state.placePoint([100, 0]); // committed ruler #1
    ctrl.state.placePoint([20, 20]); // active draft point
    assert.equal(ctrl.active, true);
    assert.equal(ctrl.state.count(), 1);
    assert.equal(ctrl.state.hasDraft(), true);
    ctrl.setVisible(false);
    assert.equal(ctrl.visible, false);
    assert.equal(ctrl.active, false, 'hiding rulers must exit active ruler drawing mode');
    assert.equal(ctrl.state.hasDraft(), false, 'hiding rulers must cancel unfinished draft');
    assert.equal(ctrl.state.count(), 1, 'hiding rulers must preserve committed rulers');
    assert.equal(ctrl.snap, 'edge', 'hiding rulers must preserve snap preference');
    ctrl.setActive(true);
    assert.equal(ctrl.active, true);
    assert.equal(ctrl.visible, true, 're-entering ruler mode must re-enable visibility on first press');
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
});

test('F4: findSnap filters hidden shapes and pins per element (including virtual-flatten shifted ordinals)', () => {
  // Struct 0 has virtualFlattens [first=0, count=2] so:
  //   own ord 0 -> GDS ord 2 (normal rect [0, 0, 100, 50])
  //   own ord 1 -> GDS ord 3 (pin rect [200, 0, 300, 50], marked in pinRanges [[3n, 4n]])
  const layer = {
    l: 0,
    rectsArr: Float64Array.from([0, 0, 100, 50, 200, 0, 300, 50]),
    rectElArr: Int32Array.from([0, 1]),
    trisArr: null,
    triElArr: null,
    edgesArr: null,
    edgeElArr: null
  };
  const scene = {
    readonlyGds: false,
    layers: [{ ld: [1, 0] }],
    structs: [{
      bbox: [0, 0, 300, 50],
      layers: [layer],
      pinRanges: [[3n, 4n]],
      virtualFlattens: [{ donor: 1, first: 0n, count: 2n, precedingVirtual: 0n, orient: 0, offset: [0, 0], skipped: [] }]
    }, {
      bbox: [0, 0, 1, 1],
      layers: [],
      pinRanges: [],
      virtualFlattens: []
    }]
  };
  const frame = { v: { cx: 150, cy: 25, s: 1 }, inst: new Map([[0, [[1, 0, 0, 1, 0, 0]]]]) };
  const vis = [true];

  // shapes=false, pins=true: normal rect corner (100, 50) is NOT snapped, pin rect corner (200, 0) IS snapped!
  const fNoShapes = { shapes: false, text: true, pins: true, cells: 'full', externalGds: 'full' };
  assert.equal(findSnap(scene, frame, vis, [101, 49], 1, 'point', { objectFilter: fNoShapes }).kind, 'none');
  const pinSnap = findSnap(scene, frame, vis, [201, 1], 1, 'point', { objectFilter: fNoShapes });
  assert.equal(pinSnap.kind, 'vertex');
  assert.deepEqual(pinSnap.pt, [200, 0]);

  // shapes=true, pins=false: pin rect corner (200, 0) is NOT snapped, normal rect corner (100, 50) IS snapped!
  const fNoPins = { shapes: true, text: true, pins: false, cells: 'full', externalGds: 'full' };
  assert.equal(findSnap(scene, frame, vis, [201, 1], 1, 'point', { objectFilter: fNoPins }).kind, 'none');
  const shapeSnap = findSnap(scene, frame, vis, [101, 49], 1, 'point', { objectFilter: fNoPins });
  assert.equal(shapeSnap.kind, 'vertex');
  assert.deepEqual(shapeSnap.pt, [100, 50]);
});
