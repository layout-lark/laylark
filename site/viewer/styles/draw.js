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

// Draw every visible pass of `res` (resolve.js) for placements `inst` on target `t`.
// `k`: device pixels per style pixel; `dpr`: device pixels per CSS pixel; `visible`, when
// given, overrides the entries' own visibility (an array by entry index); `tick`: the
// blink beat.
export function drawPasses(t, scene, res, inst, view, {dpr = 1, k = 1, visible = null, tick = 0} = {}) {
  const dev = deviceOf(view, t, dpr), S = scene.structs;
  const placed = [...inst].map(([si, ms]) => [S[si], ms.map(dev)]);
  for (const ps of res.passes) {
    if (!ps.shapes || !(visible ? visible[ps.entry] : res.entries[ps.entry].visible)) continue;
    const pat = ps.pattern != null ? res.patterns[ps.pattern] : null, c = passColors(ps, tick, t.bg);
    const dash = ps.line != null ? res.lines[ps.line] : null, dl = dashPx(ps, k), wpx = k * Math.max(1, ps.width);
    const steps = [];
    if (c.fill != null) steps.push(['fill', paint(c.fill, ps.opacity, pat, k), 0]);
    if (c.frame != null) steps.push(['frame', paint(c.frame, 1, null, k, dash, dl), wpx]);
    if (c.cross != null) steps.push(['cross', paint(c.cross, 1, null, k, dash, dl), wpx]);
    for (const [what, p, wpx] of steps) {
      step(t);
      for (const li of ps.layers) for (const [s, Ms] of placed) {
        const l = layerMap(s).get(li);
        if (l) for (const M of Ms) drawLayer(t, l, M, what, p, wpx);
      }
    }
  }
}
