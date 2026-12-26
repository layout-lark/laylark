// The reference rasterizer (docs/design/layer-styles.md 6.2, 6.4): draws resolved styles
// pixel by pixel with integers, by the rules of viewer/style-format.md 8. It is the
// baseline the WebGL2 renderer is compared with, and the Canvas 2D backend draws with it.
//
// Device pixels: (x, y) with y counted from the bottom; a world point maps to
//   X = Wd/2 + (wx - cx)·s·dpr,  Y = Hd/2 + (wy - cy)·s·dpr
// and every coordinate is snapped to a pixel boundary, ceil(v - 0.5), before coverage is
// decided by pixel centres. So a shape covers the centres inside it, left and bottom edges
// included, right and top excluded, and no centre ever lies on an axis-aligned edge.
//
// A pass is drawn in three steps, fill, frame, cross; each step paints a pixel at most once
// (the union within a pass, 8.5), tracked by a stamp per pixel.

export const snap = v => Math.ceil(v - 0.5);

export function createTarget(w, h, bg) {
  const data = new Uint8ClampedArray(w * h * 4);
  const r = bg >> 16 & 255, g = bg >> 8 & 255, b = bg & 255;
  for (let i = 0; i < w * h; i++) { data[4 * i] = r; data[4 * i + 1] = g; data[4 * i + 2] = b; data[4 * i + 3] = 255; }
  return {w, h, data, bg, stamp: new Uint32Array(w * h), gen: 0};
}

// A paint: colour 0xrrggbb, opacity, pattern {w, h, rows} or null, k, and for lines the
// dash string and the length of one dash character in device pixels.
export function paint(color, opacity = 1, pattern = null, k = 1, dash = null, dashLen = 1, offset = [0, 0]) {
  const bits = pattern ? pattern.rows.map(r => [...r].map(c => c === '*')) : null;
  const [r, g, b] = Array.isArray(color) ? color : [color >> 16 & 255, color >> 8 & 255, color & 255];
  return {r, g, b, a: opacity, pattern, bits, k,
    offset, dash: dash ? [...dash].map(c => c === '*') : null, dashLen};
}

// Paint once per step. The dash follows the major axis in world pixels.
function plot(t, p, x, y, horizontal) {
  if (x < 0 || y < 0 || x >= t.w || y >= t.h) return;
  const i = (t.h - 1 - y) * t.w + x;
  if (t.stamp[i] >= t.gen) return;
  if (p.bits) {
    const P = p.pattern, row = P.h - 1 - (Math.floor((y + p.offset[1]) / p.k) % P.h), col = Math.floor((x + p.offset[0]) / p.k) % P.w;
    if (!p.bits[row][col]) return;
  }
  if (p.dash && !p.dash[Math.floor((horizontal ? x + p.offset[0] : y + p.offset[1]) / p.dashLen) % p.dash.length]) return;
  t.stamp[i] = t.gen;
  const d = t.data, o = 4 * i, a = p.a;
  if (a >= 1) { d[o] = Math.round(p.r); d[o + 1] = Math.round(p.g); d[o + 2] = Math.round(p.b); return; }
  d[o] = Math.round(a * p.r + (1 - a) * d[o]);
  d[o + 1] = Math.round(a * p.g + (1 - a) * d[o + 1]);
  d[o + 2] = Math.round(a * p.b + (1 - a) * d[o + 2]);
}

export function step(t) { t.gen++; }

// an axis-aligned box of snapped integer bounds [x0, x1) x [y0, y1)
export function box(t, p, x0, y0, x1, y1, horizontal = true) {
  const xa = Math.max(0, x0), xb = Math.min(t.w, x1), ya = Math.max(0, y0), yb = Math.min(t.h, y1);
  for (let y = ya; y < yb; y++) for (let x = xa; x < xb; x++) plot(t, p, x, y, horizontal);
}

// a convex polygon of snapped points [[x, y], ...]: the pixel centres inside it
export function convex(t, p, pts, horizontal = true) {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const [x, y] of pts) { x0 = Math.min(x0, x); x1 = Math.max(x1, x); y0 = Math.min(y0, y); y1 = Math.max(y1, y); }
  let area = 0;
  for (let i = 0; i < pts.length; i++) { const a = pts[i], b = pts[(i + 1) % pts.length]; area += a[0] * b[1] - b[0] * a[1]; }
  if (!area) return;
  const sgn = area > 0 ? 1 : -1;
  const xa = Math.max(0, Math.floor(x0)), xb = Math.min(t.w, Math.ceil(x1)), ya = Math.max(0, Math.floor(y0)), yb = Math.min(t.h, Math.ceil(y1));
  for (let y = ya; y < yb; y++) for (let x = xa; x < xb; x++) {
    const cx = x + 0.5, cy = y + 0.5;
    let inside = true;
    for (let i = 0; i < pts.length && inside; i++) {
      const a = pts[i], b = pts[(i + 1) % pts.length];
      const e = sgn * ((b[0] - a[0]) * (cy - a[1]) - (b[1] - a[1]) * (cx - a[0]));
      if (e < 0) inside = false;
    }
    if (inside) plot(t, p, x, y, horizontal);
  }
}

// The frame strip of edge (x0, y0) -> (x1, y1) (snapped device points) whose inside lies
// in direction (nx, ny): the edge moved `wpx` device pixels inside along its minor axis
// (8.4). Axis-aligned strips are boxes.
export function strip(t, p, x0, y0, x1, y1, nx, ny, wpx) {
  const horizontal = Math.abs(x1 - x0) >= Math.abs(y1 - y0);
  const ox = horizontal ? 0 : Math.sign(nx) * wpx, oy = horizontal ? Math.sign(ny) * wpx : 0;
  if (y0 === y1 || x0 === x1) {
    const xa = Math.min(x0, x1, x0 + ox), xb = Math.max(x0, x1, x1 + ox), ya = Math.min(y0, y1, y0 + oy), yb = Math.max(y0, y1, y1 + oy);
    box(t, p, xa, ya, xb, yb, horizontal);
    return;
  }
  convex(t, p, [[x0, y0], [x1, y1], [x1 + ox, y1 + oy], [x0 + ox, y0 + oy]], horizontal);
}

// A line of `wpx` device pixels centred on segment (x0, y0) -> (x1, y1), across its minor
// axis: the diagonals of a crossed rectangle (8.6).
export function segment(t, p, x0, y0, x1, y1, wpx) {
  const horizontal = Math.abs(x1 - x0) >= Math.abs(y1 - y0), h = wpx / 2;
  const ox = horizontal ? 0 : h, oy = horizontal ? h : 0;
  convex(t, p, [[x0 - ox, y0 - oy], [x1 - ox, y1 - oy], [x1 + ox, y1 + oy], [x0 + ox, y0 + oy]], horizontal);
}

// Blend the whole target towards colour `c` with alpha `a` (the dimmed rest of the layout).
export function wash(t, c, a) {
  const r = c >> 16 & 255, g = c >> 8 & 255, b = c & 255, d = t.data;
  for (let i = 0; i < d.length; i += 4) {
    d[i] = Math.round(a * r + (1 - a) * d[i]);
    d[i + 1] = Math.round(a * g + (1 - a) * d[i + 1]);
    d[i + 2] = Math.round(a * b + (1 - a) * d[i + 2]);
  }
}
