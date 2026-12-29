import test from 'node:test';
import assert from 'node:assert/strict';
import { gestures } from '../ui/render/gestures.js';
import {
  DEFAULT_SNAP_RADIUS_PX,
  TOUCH_SNAP_RADIUS_PX,
  TOUCH_AIM_OFFSET_Y,
  computeTouchAimTarget,
  createRulerController,
  paintRulers
} from '../ui/render/ruler.js';

function createHarness({ width = 400, height = 300, rect = null, scaleBounds = [1e-4, 1e4], dblclickResult = true } = {}) {
  const captured = new Set();
  const canvas = {
    clientWidth: width,
    clientHeight: height,
    focus() {},
    setPointerCapture(id) { captured.add(id); },
    hasPointerCapture(id) { return captured.has(id); },
    releasePointerCapture(id) { captured.delete(id); },
    ...(rect ? { getBoundingClientRect: () => rect } : {})
  };
  const calls = {
    picks: [],
    dblclicks: [],
    changing: 0,
    schedule: 0,
    scheduleWheel: 0,
    close: 0,
    frames: [],
    rubbers: [],
    cursors: 0,
    leaves: 0
  };
  const r = {
    view: { cx: 0, cy: 0, s: 1 },
    dragging: false,
    interacting: false,
    clampScale(s) {
      return Math.min(scaleBounds[1], Math.max(scaleBounds[0], s));
    },
    toWorld(sx, sy) {
      return [(sx - width / 2) / this.view.s + this.view.cx, (height / 2 - sy) / this.view.s + this.view.cy];
    },
    zoomAt(f, sx, sy, interactive = false) {
      const [wx, wy] = this.toWorld(sx, sy);
      this.view.s = this.clampScale(this.view.s * f);
      const [nx, ny] = this.toWorld(sx, sy);
      this.view.cx += wx - nx;
      this.view.cy += wy - ny;
      this.frame(interactive);
    },
    panBy(dx, dy) {
      this.view.cx -= dx / this.view.s;
      this.view.cy += dy / this.view.s;
      this.frame(!!this.dragging);
    },
    frame(interactive = false) {
      this.interacting = !!interactive;
      calls.frames.push(!!interactive);
    },
    setRubber(box) {
      calls.rubbers.push(box);
    }
  };
  const cancel = gestures(canvas, r, {
    pick(box, xy, screenPt, mods) {
      calls.picks.push({ box, xy, screenPt, mods });
    },
    dblclick(box, a) {
      calls.dblclicks.push({ box, a });
      return dblclickResult;
    },
    cursor() {
      calls.cursors++;
    },
    leave() {
      calls.leaves++;
    },
    changing() {
      calls.changing++;
    },
    schedule() {
      calls.schedule++;
    },
    scheduleWheel() {
      calls.scheduleWheel++;
    },
    close() {
      calls.close++;
    }
  });
  return { canvas, r, calls, captured, cancel };
}

function touchEv(pointerId, x, y, extra = {}) {
  return {
    pointerType: 'touch',
    pointerId,
    button: 0,
    offsetX: x,
    offsetY: y,
    clientX: x,
    clientY: y,
    preventDefault() {},
    ...extra
  };
}

function mouseEv(x, y, extra = {}) {
  return {
    pointerType: 'mouse',
    pointerId: 1,
    button: 0,
    offsetX: x,
    offsetY: y,
    clientX: x,
    clientY: y,
    preventDefault() {},
    ...extra
  };
}

test('two-finger pinch zooms smoothly around midpoint and renders crisp frame on release', () => {
  const { canvas, r, calls } = createHarness({ width: 400, height: 300 });
  const mid = [260, 110];
  const worldBefore = r.toWorld(...mid);

  // Two fingers symmetric around [260, 110] with initial span 100px
  canvas.onpointerdown(touchEv(1, 210, 110));
  canvas.onpointerdown(touchEv(2, 310, 110));
  assert.equal(r.dragging, true);
  assert.equal(calls.close, 1);

  // Spread fingers to span 200px (2x zoom), keeping midpoint fixed at [260, 110]
  canvas.onpointermove(touchEv(1, 160, 110));
  canvas.onpointermove(touchEv(2, 360, 110));

  assert.ok(Math.abs(r.view.s - 2) < 1e-6, `expected 2x scale, got ${r.view.s}`);
  const worldAfter = r.toWorld(...mid);
  assert.ok(Math.abs(worldAfter[0] - worldBefore[0]) < 1e-6, 'midpoint world X must remain fixed');
  assert.ok(Math.abs(worldAfter[1] - worldBefore[1]) < 1e-6, 'midpoint world Y must remain fixed');
  assert.equal(r.interacting, true);
  assert.ok(calls.changing > 0);

  // Lift both fingers
  canvas.onpointerup(touchEv(2, 360, 110));
  assert.equal(r.dragging, true, 'still dragging while 1 finger remains');
  canvas.onpointerup(touchEv(1, 160, 110));

  assert.equal(r.dragging, false);
  assert.equal(r.interacting, false, 'final release must flush crisp non-interactive frame');
  assert.equal(calls.frames.at(-1), false);
  assert.equal(calls.scheduleWheel, 1);
  assert.equal(calls.picks.length, 0);
  assert.equal(calls.dblclicks.length, 0);
});

test('two-finger simultaneous pinch and pan tracks moving midpoint accurately and respects clampScale', () => {
  const { canvas, r, calls } = createHarness({ width: 400, height: 300, scaleBounds: [0.5, 4] });
  const m0 = [150, 150];
  const worldAtStart = r.toWorld(...m0);

  // Start with span 80 centered at (150, 150)
  canvas.onpointerdown(touchEv(10, 110, 150));
  canvas.onpointerdown(touchEv(11, 190, 150));

  // Move finger 10 to (120, 190) and finger 11 to (280, 190) -> span 160 (2x) centered at (200, 190)
  canvas.onpointermove(touchEv(10, 120, 190));
  canvas.onpointermove(touchEv(11, 280, 190));

  assert.ok(Math.abs(r.view.s - 2) < 1e-6, `expected scale 2, got ${r.view.s}`);
  const worldAtNewMid = r.toWorld(200, 190);
  assert.ok(Math.abs(worldAtNewMid[0] - worldAtStart[0]) < 1e-5, 'world X under m0 must track to m1');
  assert.ok(Math.abs(worldAtNewMid[1] - worldAtStart[1]) < 1e-5, 'world Y under m0 must track to m1');

  // Extreme pinch-out should clamp at scaleBounds[1] = 4 without crashing or NaN
  canvas.onpointermove(touchEv(10, -200, 190));
  canvas.onpointermove(touchEv(11, 600, 190));
  assert.equal(r.view.s, 4);
  assert.ok(Number.isFinite(r.view.cx) && Number.isFinite(r.view.cy));

  canvas.onpointerup(touchEv(10, -200, 190));
  canvas.onpointerup(touchEv(11, 600, 190));
  assert.equal(calls.picks.length, 0);
  assert.equal(calls.dblclicks.length, 0);
});

test('two-finger parallel pan shifts viewport without altering scale', () => {
  const { canvas, r } = createHarness({ width: 400, height: 300 });
  canvas.onpointerdown(touchEv(1, 100, 100));
  canvas.onpointerdown(touchEv(2, 200, 100));

  // Move both fingers right by +40, down by +30 in two steps
  canvas.onpointermove(touchEv(1, 140, 130));
  canvas.onpointermove(touchEv(2, 240, 130));

  assert.ok(Math.abs(r.view.s - 1) < 1e-6, `parallel pan should preserve scale=1, got ${r.view.s}`);
  assert.ok(Math.abs(r.view.cx - -40) < 1e-6, `expected cx=-40, got ${r.view.cx}`);
  assert.ok(Math.abs(r.view.cy - 30) < 1e-6, `expected cy=30, got ${r.view.cy}`);
});

test('1 -> 2 -> 1 -> 0 finger transitions never jump and never trigger pick or dblclick', () => {
  const { canvas, r, calls } = createHarness({ width: 400, height: 300 });

  // 1-finger drag +20px X
  canvas.onpointerdown(touchEv(1, 100, 100));
  canvas.onpointermove(touchEv(1, 120, 100));
  assert.ok(Math.abs(r.view.cx - -20) < 1e-6);

  // Drop 2nd finger mid-drag -> must not jump
  const snapBeforeSecond = { ...r.view };
  canvas.onpointerdown(touchEv(2, 220, 100));
  assert.deepEqual(r.view, snapBeforeSecond);
  assert.equal(calls.rubbers.at(-1), null);

  // Pinch to 1.5x around midpoint (170, 100)
  canvas.onpointermove(touchEv(1, 95, 100));
  canvas.onpointermove(touchEv(2, 245, 100));
  assert.ok(Math.abs(r.view.s - 1.5) < 1e-6);

  // Lift 2nd finger -> re-anchors remaining finger at (95, 100), zero jump
  const snapBeforeLift = { ...r.view };
  canvas.onpointerup(touchEv(2, 245, 100));
  assert.deepEqual(r.view, snapBeforeLift);

  // Continue panning with remaining finger 1 by +30px X
  canvas.onpointermove(touchEv(1, 125, 100));
  assert.ok(Math.abs(r.view.cx - (snapBeforeLift.cx - 30 / 1.5)) < 1e-6, 'remaining finger pan delta must be exact');

  // Lift remaining finger -> no pick, no dblclick, crisp redraw
  canvas.onpointerup(touchEv(1, 125, 100));
  assert.equal(r.dragging, false);
  assert.equal(r.interacting, false);
  assert.equal(calls.picks.length, 0);
  assert.equal(calls.dblclicks.length, 0);
  assert.ok(calls.scheduleWheel + calls.schedule >= 1);
});

test('two-finger tap without movement and 3rd finger arrival never pick or corrupt pinch', () => {
  const { canvas, r, calls } = createHarness();
  canvas.onpointerdown(touchEv(1, 100, 100));
  canvas.onpointerdown(touchEv(2, 200, 100));
  // 3rd finger should be ignored safely
  canvas.onpointerdown(touchEv(3, 150, 200));
  canvas.onpointermove(touchEv(3, 250, 250));
  canvas.onpointerup(touchEv(3, 250, 250));
  assert.equal(r.view.s, 1);

  canvas.onpointerup(touchEv(2, 200, 100));
  canvas.onpointerup(touchEv(1, 100, 100));
  assert.equal(r.dragging, false);
  assert.equal(calls.picks.length, 0);
  assert.equal(calls.dblclicks.length, 0);
});

test('single-finger touch tap uses relaxed ~10px slop, pans beyond slop, and supports double-tap', () => {
  const { canvas, r, calls } = createHarness();

  // 8px wobble stays within TOUCH_SLOP (10px) -> tap picks
  canvas.onpointerdown(touchEv(1, 100, 100));
  canvas.onpointermove(touchEv(1, 108, 100));
  canvas.onpointerup(touchEv(1, 108, 100));
  // Chromium fires lostpointercapture right after pointerup; must NOT clear lastUp!
  canvas.onlostpointercapture(touchEv(1, 108, 100));

  assert.equal(calls.picks.length, 1);
  assert.equal(calls.picks[0].mods.pointerType, 'touch');
  assert.equal(r.view.cx, 0);

  // Second tap within DOUBLE_TAP_PX (28px) and 350ms -> fires dblclick
  canvas.onpointerdown(touchEv(2, 118, 106));
  canvas.onpointerup(touchEv(2, 118, 106));
  assert.equal(calls.dblclicks.length, 1);
  assert.equal(calls.picks.length, 1);

  // 12px drag exceeds TOUCH_SLOP -> pans and returning to origin still never picks
  canvas.onpointerdown(touchEv(3, 150, 150));
  canvas.onpointermove(touchEv(3, 162, 150));
  canvas.onpointermove(touchEv(3, 150, 150));
  canvas.onpointerup(touchEv(3, 150, 150));
  assert.equal(calls.picks.length, 1, 'drag returning to origin must not become a tap');
  assert.equal(r.dragging, false);
  assert.equal(r.interacting, false);
});

test('pointercancel, lostpointercapture, and blur cleanly abort active pinch and restore crisp frame', () => {
  for (const abortKind of ['pointercancel', 'lostpointercapture', 'blur']) {
    const { canvas, r, calls, captured } = createHarness();
    canvas.onpointerdown(touchEv(1, 100, 120));
    canvas.onpointerdown(touchEv(2, 200, 120));
    canvas.onpointermove(touchEv(1, 80, 120));
    assert.equal(r.dragging, true);
    assert.equal(r.interacting, true);

    if (abortKind === 'pointercancel') {
      canvas.onpointercancel(touchEv(1, 80, 120));
    } else if (abortKind === 'lostpointercapture') {
      // Drop both captures sequentially (simulating OS interruption)
      canvas.onlostpointercapture(touchEv(1, 80, 120));
      assert.equal(r.dragging, true, '1 finger still active after losing first capture');
      canvas.onlostpointercapture(touchEv(2, 200, 120));
    } else {
      canvas.onblur();
    }

    assert.equal(r.dragging, false, `${abortKind} must clear dragging`);
    assert.equal(r.interacting, false, `${abortKind} must render crisp final frame`);
    assert.equal(calls.frames.at(-1), false);
    assert.equal(calls.picks.length, 0);
    if (abortKind !== 'lostpointercapture') assert.equal(captured.size, 0);

    // Subsequent single-finger tap works cleanly with no stuck touch state
    canvas.onpointerdown(touchEv(9, 200, 150));
    canvas.onpointerup(touchEv(9, 200, 150));
    assert.equal(calls.picks.length, 1, `fresh tap must work after ${abortKind}`);
  }
});

test('canvas getBoundingClientRect offsets compute exact canvas-local coordinates for touch pinch', () => {
  const { canvas, r } = createHarness({
    width: 300,
    height: 200,
    rect: { left: 50, top: 80, width: 300, height: 200 }
  });
  // Canvas center in client coordinates is (200, 180); pinch symmetrically around (200, 180)
  const worldCenter = r.toWorld(150, 100);
  canvas.onpointerdown(touchEv(1, 150, 180, { offsetX: 999, offsetY: 999 }));
  canvas.onpointerdown(touchEv(2, 250, 180, { offsetX: 999, offsetY: 999 }));
  canvas.onpointermove(touchEv(1, 100, 180, { offsetX: 999, offsetY: 999 }));
  canvas.onpointermove(touchEv(2, 300, 180, { offsetX: 999, offsetY: 999 }));

  assert.ok(Math.abs(r.view.s - 2) < 1e-6);
  const worldAfter = r.toWorld(150, 100);
  assert.ok(Math.abs(worldAfter[0] - worldCenter[0]) < 1e-6);
  assert.ok(Math.abs(worldAfter[1] - worldCenter[1]) < 1e-6);
});

test('desktop mouse pan, 4px slop, rubber-band right-drag, wheel zoom, and dblclick remain unchanged', () => {
  const { canvas, r, calls } = createHarness({ width: 400, height: 300 });

  // 4px mouse drag latches immediately (unlike 10px touch slop)
  canvas.onpointerdown(mouseEv(100, 100));
  canvas.onpointermove(mouseEv(104, 100));
  canvas.onpointerup(mouseEv(104, 100));
  assert.equal(calls.picks.length, 0);
  assert.ok(Math.abs(r.view.cx - -4) < 1e-6);

  // Right-drag rubber-band zoom box
  const prevScale = r.view.s;
  canvas.onpointerdown(mouseEv(100, 100, { button: 2 }));
  canvas.onpointermove(mouseEv(200, 175, { button: 2 }));
  assert.deepEqual(calls.rubbers.at(-1), [100, 100, 200, 175]);
  canvas.onpointerup(mouseEv(200, 175, { button: 2 }));
  assert.equal(calls.rubbers.at(-1), null);
  assert.ok(r.view.s > prevScale * 2, 'rubber-band right-drag must zoom into box');

  // Wheel zoom
  const beforeWheel = r.view.s;
  canvas.onwheel(mouseEv(200, 150, { deltaY: -200 }));
  assert.ok(r.view.s > beforeWheel);
  assert.equal(calls.scheduleWheel, 1);

  // Fast mouse double-click
  canvas.onpointerdown(mouseEv(180, 140));
  canvas.onpointerup(mouseEv(180, 140));
  assert.equal(calls.picks.length, 1);
  canvas.onpointerdown(mouseEv(182, 140));
  canvas.onpointerup(mouseEv(182, 140));
  assert.equal(calls.dblclicks.length, 1);
});

// ---- Two-Stage Touch Aiming Ruler Tests ------------------------------------------------

function makeRulerDomAndRenderer(width = 390, height = 700) {
  const byId = new Map();
  const makeNode = (tag = 'div', id = '') => {
    const classes = new Set();
    const attrs = new Map();
    const n = {
      tag: tag.toUpperCase(),
      _id: id,
      get id() { return this._id; },
      set id(v) {
        if (this._id && byId.get(this._id) === this) byId.delete(this._id);
        this._id = v;
        if (v) byId.set(v, this);
      },
      type: '',
      className: '',
      textContent: '',
      hidden: false,
      disabled: false,
      title: '',
      dataset: {},
      children: [],
      clientWidth: width,
      clientHeight: height,
      classList: {
        toggle(name, on) { if (on) classes.add(name); else classes.delete(name); },
        contains(name) { return classes.has(name); }
      },
      addEventListener() {},
      append(...items) { this.children.push(...items); },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.get(k) ?? null; },
      removeAttribute(k) { attrs.delete(k); if (k === 'title') this.title = ''; }
    };
    if (id) byId.set(id, n);
    return n;
  };
  const stage = makeNode('div', 'stage');
  makeNode('button', 'rulerToggle');
  const prevDoc = globalThis.document;
  globalThis.document = {
    documentElement: { lang: 'en', dataset: { canvas: 'dark' } },
    getElementById: (id) => byId.get(id) ?? null,
    createElement: (tag) => makeNode(tag)
  };

  // Rect [0, 0, 100, 50] on layer 0 -> screen coords with view { cx: 50, cy: 25, s: 1 } on 390x700:
  // world (x, y) -> sx = x - 50 + 195 = x + 145, sy = 350 - (y - 25) = 375 - y
  // Corner (0, 50) -> screen (145, 325); Corner (100, 50) -> screen (245, 325)
  const scene = {
    layers: [{ ld: [1, 0] }],
    structs: [{
      bbox: [0, 0, 100, 50],
      layers: [{ l: 0, rectsArr: Float64Array.from([0, 0, 100, 50]), rectElArr: Int32Array.from([0]) }]
    }]
  };
  const frame = { v: { cx: 50, cy: 25, s: 1 }, inst: new Map([[0, [[1, 0, 0, 1, 0, 0]]]]) };
  const captured = new Set();
  const canvas = {
    clientWidth: width,
    clientHeight: height,
    focus() {},
    setPointerCapture(id) { captured.add(id); },
    hasPointerCapture(id) { return captured.has(id); },
    releasePointerCapture(id) { captured.delete(id); }
  };
  let overlayDraws = 0;
  const r = {
    scene,
    lastFrame: frame,
    vis: [true],
    sel: null,
    ov: canvas,
    cv: canvas,
    view: { cx: 50, cy: 25, s: 1 },
    dragging: false,
    interacting: false,
    clampScale: (s) => Math.max(0.1, Math.min(100, s)),
    toWorld(sx, sy) {
      return [(sx - width / 2) / this.view.s + this.view.cx, (height / 2 - sy) / this.view.s + this.view.cy];
    },
    zoomAt(f, sx, sy, interactive = false) {
      const [wx, wy] = this.toWorld(sx, sy);
      this.view.s = this.clampScale(this.view.s * f);
      const [nx, ny] = this.toWorld(sx, sy);
      this.view.cx += wx - nx;
      this.view.cy += wy - ny;
      this.frame(interactive);
    },
    panBy(dx, dy) {
      this.view.cx -= dx / this.view.s;
      this.view.cy += dy / this.view.s;
      this.frame(!!this.dragging);
    },
    frame(interactive = false) {
      this.interacting = !!interactive;
      overlayDraws++;
    },
    drawOverlayOnly() {
      overlayDraws++;
    },
    setRubber() {}
  };
  const ruler = createRulerController({ stage, renderer: r });
  const picks = [];
  const cancel = gestures(canvas, r, {
    pick(box, xy, screenPt, mods) {
      picks.push({ box, xy, screenPt, mods });
      if (ruler.active) {
        if (xy) ruler.onRightClick();
        else if (screenPt) ruler.onClick(screenPt[0], screenPt[1]);
      }
    },
    dblclick: () => (ruler.active ? ruler.onDoubleClick() : false),
    cursor: (_pt, screenPt) => { if (ruler.active && screenPt) ruler.onMove(screenPt[0], screenPt[1]); },
    leave: () => ruler.onLeave(),
    changing() {},
    schedule() {},
    scheduleWheel() {},
    close() {},
    touchAim: {
      active: () => !!(r.scene && ruler.active),
      move: (pt) => ruler.onTouchAimMove(pt[0], pt[1]),
      commit: (pt, opts) => ruler.onTouchAimCommit(pt[0], pt[1], opts),
      cancel: () => ruler.onTouchAimCancel()
    }
  });
  const mockCtx = () => ({
    lineWidth: 1,
    save() {}, restore() {}, setTransform() {}, setLineDash() {},
    beginPath() {}, closePath() {}, moveTo() {}, lineTo() {},
    quadraticCurveTo() {}, arc() {}, stroke() {}, fill() {},
    strokeRect() {}, fillRect() {}, fillText() {},
    measureText: (txt) => ({ width: txt.length * 6.5 })
  });
  const cleanup = () => {
    cancel();
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  };
  return { canvas, r, ruler, byId, picks, mockCtx, getOverlayDraws: () => overlayDraws, cleanup };
}

test('computeTouchAimTarget offsets ~50px upward with top-edge clamping and touch uses 24px snap radius', () => {
  assert.equal(DEFAULT_SNAP_RADIUS_PX, 10);
  assert.equal(TOUCH_SNAP_RADIUS_PX, 24);
  assert.equal(TOUCH_AIM_OFFSET_Y, 50);

  // Normal area: exact 50px upward offset
  assert.deepEqual(computeTouchAimTarget(200, 300, 390, 700), [200, 250]);
  // Near top edge: clamped safely inside visible canvas (>= 12px)
  const nearTop = computeTouchAimTarget(200, 30, 390, 700);
  assert.equal(nearTop[0], 200);
  assert.equal(nearTop[1], 12);
  // Near horizontal edges: clamped inside [12, W - 12]
  assert.deepEqual(computeTouchAimTarget(2, 300, 390, 700), [12, 250]);
  assert.deepEqual(computeTouchAimTarget(388, 300, 390, 700), [378, 250]);

  const h = makeRulerDomAndRenderer();
  try {
    h.ruler.setActive(true);
    // Corner (0, 50) is at screen (145, 325). 18px away -> (163, 325).
    // Default mouse 10px radius misses; touch 24px radius snaps cleanly!
    assert.equal(h.ruler.resolveScreenPoint(163, 325).snap.kind, 'none');
    const touchHit = h.ruler.resolveScreenPoint(163, 325, { snapRadiusPx: TOUCH_SNAP_RADIUS_PX });
    assert.equal(touchHit.snap.kind, 'vertex');
    assert.deepEqual(touchHit.pt, [0, 50]);
  } finally {
    h.cleanup();
  }
});

test('two-stage touch ruler: Stage 1 drag aim -> 2-finger pinch/pan -> Stage 2 drag aim -> commit', () => {
  const h = makeRulerDomAndRenderer();
  try {
    h.ruler.setActive(true);
    const { canvas, r, ruler, byId } = h;
    const undoBtn = byId.get('rulerUndoBtn');
    const doneBtn = byId.get('rulerDoneBtn');
    assert.equal(undoBtn.disabled, true);
    assert.equal(doneBtn.hidden, true);

    // Stage 1: drag single finger below corner (0, 50) at screen (145, 325) -> finger ends at (145, 375)
    const viewBefore = { ...r.view };
    canvas.onpointerdown(touchEv(1, 120, 375));
    canvas.onpointermove(touchEv(1, 145, 375));
    // Single-finger drag in ruler mode MUST NOT pan the canvas!
    assert.deepEqual(r.view, viewBefore);
    assert.ok(ruler.state.hover?.touchAim, 'Stage 1 aiming crosshair must be active');
    assert.deepEqual(ruler.state.hover.touchAim.target, [145, 325]);
    assert.equal(ruler.state.hover.snap.kind, 'vertex');
    assert.deepEqual(ruler.state.hover.pt, [0, 50]);

    // paintRulers records touchAim and snap reticle
    paintRulers(h.mockCtx(), { W: 390, H: 700, dpr: 2, v: r.view }, ruler.state, '1/1000');
    assert.equal(ruler.state.lastRendered.touchAim.snapped, true);
    assert.equal(ruler.state.lastRendered.snap.kind, 'vertex');

    // Release locks start point at (0, 50) and enters Stage 2
    canvas.onpointerup(touchEv(1, 145, 375));
    assert.equal(ruler.hasDraft(), true);
    assert.deepEqual(ruler.state.draft.points, [[0, 50]]);
    assert.equal(ruler.state.hover, null, 'hover crosshair clears after Stage 1 release');
    assert.equal(undoBtn.disabled, false);
    assert.equal(h.picks.length, 0);

    // Between Stage 1 and Stage 2: 2-finger pinch & pan works seamlessly while preserving start point!
    canvas.onpointerdown(touchEv(10, 150, 350));
    canvas.onpointerdown(touchEv(11, 250, 350));
    canvas.onpointermove(touchEv(10, 100, 370));
    canvas.onpointermove(touchEv(11, 300, 370));
    canvas.onpointerup(touchEv(11, 300, 370));
    canvas.onpointerup(touchEv(10, 100, 370));
    assert.ok(r.view.s > 1.9, '2-finger pinch between stages must zoom canvas');
    assert.deepEqual(ruler.state.draft.points, [[0, 50]], '2-finger navigation must preserve start point');
    assert.equal(ruler.count(), 0);

    // Reset view to known coordinates for Stage 2 endpoint aiming at corner (100, 50) -> screen (245, 325)
    r.view = { cx: 50, cy: 25, s: 1 };
    canvas.onpointerdown(touchEv(2, 220, 375));
    canvas.onpointermove(touchEv(2, 245, 375));
    assert.equal(ruler.state.hover.snap.kind, 'vertex');
    assert.deepEqual(ruler.state.hover.pt, [100, 50]);
    paintRulers(h.mockCtx(), { W: 390, H: 700, dpr: 2, v: r.view }, ruler.state, '1/1000');
    assert.equal(ruler.state.lastRendered.segments.length, 1);
    assert.equal(ruler.state.lastRendered.segments[0].preview, true);

    // Release commits single ruler [(0, 50) -> (100, 50)] and returns to Stage 1
    canvas.onpointerup(touchEv(2, 245, 375));
    assert.equal(ruler.count(), 1);
    assert.deepEqual(ruler.state.rulers[0].points, [[0, 50], [100, 50]]);
    assert.equal(ruler.hasDraft(), false);
    assert.equal(ruler.state.hover, null);
    assert.equal(undoBtn.disabled, true);
  } finally {
    h.cleanup();
  }
});

test('touch ruler quick tap vs 140ms hold aiming, 2nd-finger mid-aim cancel, and pointercancel safety', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const h = makeRulerDomAndRenderer();
  try {
    h.ruler.setActive(true);
    const { canvas, r, ruler } = h;

    // 1) Quick tap (< 6px, < 140ms) directly places start point with 24px touch snap radius
    // Tap 15px from corner (0, 50) at (145, 325) -> (160, 325)
    canvas.onpointerdown(touchEv(1, 160, 325));
    t.mock.timers.tick(50);
    canvas.onpointerup(touchEv(1, 160, 325));
    assert.equal(ruler.hasDraft(), true);
    assert.deepEqual(ruler.state.draft.points, [[0, 50]]);

    // 2) Mid-aiming 2nd finger arrival cancels aiming cleanly without dropping point & preserves start point!
    canvas.onpointerdown(touchEv(2, 245, 375));
    t.mock.timers.tick(150); // hold enters aiming mode
    assert.ok(ruler.state.hover?.touchAim, 'hold >= 140ms must activate offset crosshair');
    canvas.onpointerdown(touchEv(3, 300, 375)); // 2nd finger drops mid-aiming!
    assert.equal(ruler.state.hover, null, '2nd finger must immediately cancel touch aiming preview');
    canvas.onpointermove(touchEv(2, 225, 375));
    canvas.onpointermove(touchEv(3, 320, 375));
    canvas.onpointerup(touchEv(3, 320, 375));
    canvas.onpointerup(touchEv(2, 225, 375));
    assert.equal(ruler.count(), 0, '2nd-finger interrupt must never commit an accidental point');
    assert.deepEqual(ruler.state.draft.points, [[0, 50]], 'start point must remain locked');

    // 3) pointercancel mid-aiming cancels cleanly without committing
    r.view = { cx: 50, cy: 25, s: 1 };
    canvas.onpointerdown(touchEv(4, 245, 375));
    t.mock.timers.tick(150);
    assert.ok(ruler.state.hover?.touchAim);
    canvas.onpointercancel(touchEv(4, 245, 375));
    assert.equal(ruler.state.hover, null);
    assert.equal(ruler.count(), 0);
    assert.deepEqual(ruler.state.draft.points, [[0, 50]]);

    // 4) Hold >= 140ms without moving commits offset aim target on release
    canvas.onpointerdown(touchEv(5, 245, 375));
    t.mock.timers.tick(150);
    assert.deepEqual(ruler.state.hover.pt, [100, 50]);
    canvas.onpointerup(touchEv(5, 245, 375));
    assert.equal(ruler.count(), 1);
    assert.deepEqual(ruler.state.rulers[0].points, [[0, 50], [100, 50]]);
  } finally {
    h.cleanup();
  }
});

test('polyline mode exposes touch Undo and Done buttons cleanly and desktop mouse ruler has 0 regression', () => {
  const h = makeRulerDomAndRenderer();
  try {
    h.ruler.setActive(true);
    h.ruler.setMode('polyline');
    const { canvas, r, ruler, byId } = h;
    const undoBtn = byId.get('rulerUndoBtn');
    const doneBtn = byId.get('rulerDoneBtn');

    // Point 1: (0, 50) -> Undo enabled, Done still hidden (< 2 points)
    canvas.onpointerdown(touchEv(1, 145, 325));
    canvas.onpointerup(touchEv(1, 145, 325));
    assert.equal(undoBtn.disabled, false);
    assert.equal(doneBtn.hidden, true);

    // Undo on 1-point draft cancels start point cleanly
    undoBtn.onclick();
    assert.equal(ruler.hasDraft(), false);
    assert.equal(undoBtn.disabled, true);
    assert.equal(doneBtn.hidden, true);

    // Place 3 polyline vertices via touch aiming
    for (const [id, fx, fy] of [[2, 145, 375], [3, 245, 375], [4, 245, 425]]) {
      canvas.onpointerdown(touchEv(id, fx - 12, fy));
      canvas.onpointermove(touchEv(id, fx, fy));
      canvas.onpointerup(touchEv(id, fx, fy));
    }
    assert.deepEqual(ruler.state.draft.points, [[0, 50], [100, 50], [100, 0]]);
    assert.equal(doneBtn.hidden, false);
    assert.equal(doneBtn.disabled, false);
    assert.equal(undoBtn.disabled, false);

    // Undo steps back 1 vertex -> still 2 points so Done remains visible
    undoBtn.onclick();
    assert.deepEqual(ruler.state.draft.points, [[0, 50], [100, 50]]);
    assert.equal(doneBtn.hidden, false);

    // Done commits the 2-point polyline cleanly
    doneBtn.onclick();
    assert.equal(ruler.count(), 1);
    assert.deepEqual(ruler.state.rulers[0].points, [[0, 50], [100, 50]]);
    assert.equal(ruler.hasDraft(), false);
    assert.equal(doneBtn.hidden, true);
    assert.equal(undoBtn.disabled, true);

    // Desktop mouse 0-regression in active ruler mode:
    // 1) Left-drag STILL pans canvas (does not aim or place point)
    const cxBefore = r.view.cx;
    canvas.onpointerdown(mouseEv(200, 300));
    canvas.onpointermove(mouseEv(230, 300));
    canvas.onpointerup(mouseEv(230, 300));
    assert.ok(r.view.cx < cxBefore, 'desktop mouse left-drag must still pan in ruler mode');
    assert.equal(ruler.hasDraft(), false);

    // 2) Left-click uses desktop 10px snap radius (18px from corner does NOT snap)
    r.view = { cx: 50, cy: 25, s: 1 };
    canvas.onpointerdown(mouseEv(163, 325));
    canvas.onpointerup(mouseEv(163, 325));
    assert.equal(ruler.hasDraft(), true);
    assert.deepEqual(ruler.state.draft.points, [[18, 50]], 'desktop mouse keeps 10px snap radius');

    // 3) Right-click cancels 1-point draft
    canvas.onpointerdown(mouseEv(163, 325, { button: 2 }));
    canvas.onpointerup(mouseEv(163, 325, { button: 2 }));
    assert.equal(ruler.hasDraft(), false);
  } finally {
    h.cleanup();
  }
});

