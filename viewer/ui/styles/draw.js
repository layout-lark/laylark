// Drawing a scene's placements with resolved styles on a raster target (raster.js): the
// reference picture, and the Canvas 2D backend's. Placements come as the renderer collects
// them, Map(structure index -> [matrix]); nothing is flattened.
//
// What a structure layer draws (style-format.md 8.4, 8.6):
//   fill   its rectangles and triangles;
//   frame  the four sides of each rectangle that is a whole element, and the scene's
//          `edges` (outlines of the other polygons and of paths), inside on their left;
//   cross  the diagonals of each rectangle that is a whole element.

import {snap, paint, step, box, convex, strip, segment} from './raster.js';
import {allowsOwnElement, effectiveObjectFilter, shapeFilterKey} from '../render/display-filter.js';

// Per structure layer, which rectangles are whole elements (computed once, kept on it).
export function singles(l) {
  if (l._single) return l._single;
  const R = l.rectElArr, n = R ? R.length : 0, count = new Map();
  const add = arr => { if (arr) for (const e of arr) count.set(e, (count.get(e) || 0) + 1); };
  add(l.rectElArr); add(l.triElArr); add(l.edgeElArr);
  const out = new Uint8Array(n);
  for (let i = 0; i < n; i++) out[i] = count.get(R[i]) === 1 ? 1 : 0;
  return (l._single = out);
}

// structure layer entries by scene layer index (kept on the structure)
export function layerMap(s) {
  if (!s._byLayer) s._byLayer = new Map(s.layers.map(l => [l.l, l]));
  return s._byLayer;
}

// Device mapping of a placement: world -> device pixels (y up), as in raster.js.
export function deviceOf(view, t, dpr) {
  const k = view.s * dpr, ox = t.w / 2, oy = t.h / 2;
  return m => {
    const a = m[0] * k, b = m[1] * k, c = m[2] * k, d = m[3] * k;
    const e = ox + (m[4] - view.cx) * k, f = oy + (m[5] - view.cy) * k;
    return {a, b, c, d, e, f, x: (x, y) => a * x + c * y + e, y: (x, y) => b * x + d * y + f};
  };
}

// Fill, frame or cross (`what`) of structure layer `l` under device placement `M`.
export function drawLayer(t, l, M, what, p, wpx) {
  const R = l.rectsArr, nr = R ? R.length / 4 : 0, single = singles(l);
  const axis = M.b === 0 && M.c === 0 || M.a === 0 && M.d === 0;
  const corners = i => {
    const x0 = R[4 * i], y0 = R[4 * i + 1], x1 = R[4 * i + 2], y1 = R[4 * i + 3];
    return [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(([x, y]) => [snap(M.x(x, y)), snap(M.y(x, y))]);
  };
  if (what === 'fill') {
    for (let i = 0; i < nr; i++) {
      const q = corners(i);
      if (axis) {
        const xs = q.map(v => v[0]), ys = q.map(v => v[1]);
        box(t, p, Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys));
      } else convex(t, p, q);
    }
    const T = l.trisArr;
    if (T) for (let i = 0; i < T.length; i += 6)
      convex(t, p, [0, 2, 4].map(j => [snap(M.x(T[i + j], T[i + j + 1])), snap(M.y(T[i + j], T[i + j + 1]))]));
    return;
  }
  // an edge from local (x0, y0) to (x1, y1), its inside on the left
  const edge = (x0, y0, x1, y1) => {
    const dx = x1 - x0, dy = y1 - y0, nx = M.a * -dy + M.c * dx, ny = M.b * -dy + M.d * dx;
    strip(t, p, snap(M.x(x0, y0)), snap(M.y(x0, y0)), snap(M.x(x1, y1)), snap(M.y(x1, y1)), nx, ny, wpx);
  };
  for (let i = 0; i < nr; i++) {
    if (!single[i]) continue;
    const x0 = R[4 * i], y0 = R[4 * i + 1], x1 = R[4 * i + 2], y1 = R[4 * i + 3];
    if (what === 'frame') { edge(x0, y0, x1, y0); edge(x1, y0, x1, y1); edge(x1, y1, x0, y1); edge(x0, y1, x0, y0); }
    else {
      const q = corners(i);
      segment(t, p, q[0][0], q[0][1], q[2][0], q[2][1], wpx);
      segment(t, p, q[1][0], q[1][1], q[3][0], q[3][1], wpx);
    }
  }
  const E = l.edgesArr;
  if (what === 'frame' && E) for (let i = 0; i < E.length; i += 4) edge(E[i], E[i + 1], E[i + 2], E[i + 3]);
}

// The phase is minus the snapped screen position of world zero. For
// very large products retain the low bits before reducing to a GL integer.
function phaseAxis(size, center, scale) {
  const value = center * scale;
  if (Math.abs(value) < 2 ** 51) return -snap(size / 2 - value);
  // Split both binary64 operands into integer significands and exponents.
  const raw = new DataView(new ArrayBuffer(8));
  const parts = n => {
    raw.setFloat64(0, n);
    const exponent = ((raw.getUint32(0) >>> 20) & 2047) - 1023 - 52;
    return [BigInt(n / 2 ** exponent), exponent];
  };
  const [a, m] = parts(center), [b, n] = parts(scale);
  const shift = Math.max(1, -m - n);
  return ((a * b << BigInt(m + n + shift)) + (BigInt(1 - size) << BigInt(shift - 1))) >> BigInt(shift);
}

export function worldPhase(view, width, height, dpr) {
  const scale = view.s * dpr;
  return [phaseAxis(width, view.cx, scale), phaseAxis(height, view.cy, scale)];
}

export function phaseOffset(origin, w, h = w) {
  const mod = (x, period) => {
    const rem = typeof x === 'bigint' ? Number(x % BigInt(period)) : x % period;
    return (rem + period) % period;
  };
  return [mod(origin[0], w), mod(origin[1], h)];
}

// The blink clock (style-format.md 8.8): a beat every 500 ms. A blinking colour is lit for
// beats 0 and 1 and dark for 2 and 3; dark, it is drawn halfway to the background, each
// channel floor((c + c_bg) / 2). The export draws beat 0.
export const BEAT_MS = 500;
export const lit = tick => Math.floor(tick / 2) % 2 === 0;
export const dimmed = (c, bg) => (((c >> 16 & 255) + (bg >> 16 & 255)) >> 1) << 16
  | (((c >> 8 & 255) + (bg >> 8 & 255)) >> 1) << 8 | ((c & 255) + (bg & 255)) >> 1;

// The colours of pass `ps` at beat `tick` over background `bg`: {fill, frame, cross, text}.
export function passColors(ps, tick, bg) {
  const b = ps.blink, off = b && !lit(tick);
  const at = (c, k) => off && b[k] && c != null ? dimmed(c, bg) : c;
  return {fill: at(ps.fill, 'fill'), frame: at(ps.frame, 'frame'), cross: at(ps.cross, 'cross'),
    text: at(ps.text.color, 'text')};
}

// Device pixels of one dash character: the line width's worth (KLayout), or one style pixel
// whatever the width with dash_scale false (Virtuoso) (8.4).
export const dashPx = (ps, k) => k * (ps.dashScale === false ? 1 : Math.max(1, ps.width));

export const DIM_NONE = 0;
export const DIM_DARKEN = 1;
export const DIM_GRAYSCALE = 2;
export const DIM_BOTH = 3;
export const DEFAULT_DIM_STRENGTH = 0.5;
// Fixed grayscale calibration reference shared with webgl.js and rgba-gl.js shaders (s / 0.72).
const DIM_GRAYSCALE_REF = 0.72;

export function clampDimStrength(value) {
  if (typeof value !== 'number' || !Number.isFinite(value)) return DEFAULT_DIM_STRENGTH;
  return Math.min(1, Math.max(0, value));
}

export function dimModeCode(mode) {
  if (mode === true) return DIM_BOTH;
  if (!mode || mode === 'none') return DIM_NONE;
  if (mode === 1 || mode === 'darken') return DIM_DARKEN;
  if (mode === 2 || mode === 'grayscale') return DIM_GRAYSCALE;
  if (mode === 3 || mode === 'both') return DIM_BOTH;
  return DIM_NONE;
}

export function dimAlphaMul(mode, strength = DEFAULT_DIM_STRENGTH) {
  const m = dimModeCode(mode);
  const s = clampDimStrength(strength);
  if (!m || s <= 0) return 1;
  if (m === DIM_DARKEN || m === DIM_BOTH) return 1 - 0.625 * s;
  if (m === DIM_GRAYSCALE) return 1 - (s * 0.15) / DIM_GRAYSCALE_REF;
  return 1;
}

function dimRgb(c, bg, mode, strength = DEFAULT_DIM_STRENGTH) {
  const m = dimModeCode(mode);
  const s = clampDimStrength(strength);
  const r = (c >> 16) & 255, g = (c >> 8) & 255, b = c & 255;
  if (!m || s <= 0) return [r, g, b];
  const br = (bg >> 16) & 255, bgc = (bg >> 8) & 255, bb = bg & 255;
  if (m === DIM_DARKEN) {
    const fgW = 1 - s;
    return [r * fgW + br * s, g * fgW + bgc * s, b * fgW + bb * s];
  }
  const l = 0.299 * r + 0.587 * g + 0.114 * b;
  const desat = Math.min(1, s / DIM_GRAYSCALE_REF);
  const invDesat = 1 - desat;
  const baseR = r * invDesat + l * desat;
  const baseG = g * invDesat + l * desat;
  const baseB = b * invDesat + l * desat;
  const bgW = m === DIM_GRAYSCALE ? (s * 0.25) / DIM_GRAYSCALE_REF : s;
  const fgW = 1 - bgW;
  return [baseR * fgW + br * bgW, baseG * fgW + bgc * bgW, baseB * fgW + bb * bgW];
}

export function dimColor(c, bg, mode, strength = DEFAULT_DIM_STRENGTH) {
  const m = dimModeCode(mode);
  const s = clampDimStrength(strength);
  if (!m || s <= 0) return c;
  const [nr, ng, nb] = dimRgb(c, bg, m, s);
  return (Math.round(nr) << 16) | (Math.round(ng) << 8) | Math.round(nb);
}

export const grayscaleDim = (c, bg, strength = DEFAULT_DIM_STRENGTH) => dimColor(c, bg, DIM_BOTH, strength);

// Draw every visible pass of `res` (resolve.js) for placements `inst` on target `t`.
// `k`: device pixels per style pixel; `dpr`: device pixels per CSS pixel; `visible`, when
// given, overrides the entries' own visibility (an array by entry index); `tick`: the
// blink beat; `dim`: unified dimMode (0 none, 1 darken, 2 grayscale, 3 both) matching WebGL2 `u_dim`;
// `dimStrength`: continuous dimming strength in [0, 1] (default 0.5) matching WebGL2 `u_dimStrength`.
function filterLayerElements(s, l, ef) {
  if (!ef || (ef.shapes !== false && ef.pins !== false)) return l;
  if (ef.shapes === false && ef.pins === false) return null;
  if (!s?.pinRanges?.length) return ef.shapes !== false ? l : null;
  const key = shapeFilterKey(ef);
  if (l._dfSub?.key === key) return l._dfSub.layer;
  const keepArr = (arr, elArr, per) => {
    if (!arr || !elArr) return [null, null];
    const a = [], e = [];
    for (let i = 0; i < elArr.length; i++) {
      if (allowsOwnElement(ef, s, elArr[i], false)) {
        for (let k = 0; k < per; k++) a.push(arr[per * i + k]);
        e.push(elArr[i]);
      }
    }
    return e.length ? [new Float64Array(a), Int32Array.from(e)] : [null, null];
  };
  const [rectsArr, rectElArr] = keepArr(l.rectsArr, l.rectElArr, 4);
  const [trisArr, triElArr] = keepArr(l.trisArr, l.triElArr, 6);
  const [edgesArr, edgeElArr] = keepArr(l.edgesArr, l.edgeElArr, 4);
  const layer = (rectElArr || triElArr || edgeElArr)
    ? { l: l.l, rectsArr, rectElArr, trisArr, triElArr, edgesArr, edgeElArr }
    : null;
  l._dfSub = { key, layer };
  return layer;
}

export function drawPasses(t, scene, res, inst, view, {dpr = 1, k = 1, visible = null, tick = 0, dim = 0, dimStrength = DEFAULT_DIM_STRENGTH, coverage = null, objectFilter = null} = {}) {
  const dev = deviceOf(view, t, dpr), S = scene.structs;
  const placed = [...inst].map(([si, ms]) => [S[si], ms.map(dev)]);
  const origin = worldPhase(view, t.w, t.h, dpr);
  const dm = dimModeCode(dim);
  const ds = clampDimStrength(dimStrength);
  const aMul = dimAlphaMul(dm, ds);
  const ef = objectFilter ? effectiveObjectFilter(scene, objectFilter) : null;
  const fShapes = !ef || ef.shapes !== false || ef.pins !== false;
  const fText = !ef || ef.text !== false;
  for (const ps of res.passes) {
    if ((!ps.shapes && !coverage) || !(visible ? visible[ps.entry] : res.entries[ps.entry].visible)) continue;
    const pat = ps.pattern != null ? res.patterns[ps.pattern] : null, c = passColors(ps, tick, t.bg);
    const dash = ps.line != null ? res.lines[ps.line] : null, dl = dashPx(ps, k), wpx = k * Math.max(1, ps.width);
    const fade = (col) => (col != null && dm && ds > 0 ? dimRgb(col, t.bg, dm, ds) : col);
    const dashOff = dash ? phaseOffset(origin, dash.length * dl) : undefined;
    const steps = [];
    if (fShapes) {
      if (c.fill != null) steps.push(['fill', paint(fade(c.fill), ps.opacity * aMul, pat, k, null, 1, pat ? phaseOffset(origin, pat.w*k, pat.h*k) : undefined), 0]);
      if (c.frame != null) steps.push(['frame', paint(fade(c.frame), aMul, null, k, dash, dl, dashOff), wpx]);
      if (c.cross != null) steps.push(['cross', paint(fade(c.cross), aMul, null, k, dash, dl, dashOff), wpx]);
    }
    if (!ps.shapes) steps.length = 0;
    if (coverage && fShapes && ps.shapes && c.frame != null) steps.push(['vertex', paint(fade(c.frame), aMul, null, k, dash, dl, dashOff)]);
    if (coverage && fText && ps.texts && ps.text.visible !== false && c.text != null) steps.push(['text', paint(fade(c.text), aMul)]);
    for (const [what, p, wpx] of steps) {
      step(t);
      coverage?.(ps,what,p);
      if (what === 'vertex' || what === 'text') continue;
      for (const li of ps.layers) for (const [s, Ms] of placed) {
        if (scene.replaced?.has(li)) continue;
        const raw = layerMap(s).get(li);
        const l = raw ? filterLayerElements(s, raw, ef) : null;
        if (l) for (const M of Ms) drawLayer(t, l, M, what, p, wpx);
      }
    }
  }
}
