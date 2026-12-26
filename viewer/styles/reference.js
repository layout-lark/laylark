// The reference picture of a scene (docs/design/layer-styles.md 6.4): given placements
// (Map(structure -> [matrix]), as the renderer collects them with ui/render/geometry.js
// walk()), drawn by the reference rasterizer. Used by the tests, by the page's comparison
// of its renderer with the reference (window.laylark.compare) and, later, by the export.

import {createTarget} from './raster.js';
import {drawPasses} from './draw.js';

// `view`: {cx, cy, s} (CSS pixels per dbu); `W`, `H`: CSS pixels; `dpr`: device pixels per
// CSS pixel. The image is round(W·dpr) x round(H·dpr) device pixels; a style pixel is
// max(1, round(dpr)) of them (style-format.md 8.1).
export function referenceImage(scene, res, {view, W, H, dpr = 1, inst, visible = null, bg = res.bg, tick = 0}) {
  const w = Math.max(1, Math.round(W * dpr)), h = Math.max(1, Math.round(H * dpr));
  const t = createTarget(w, h, bg);
  drawPasses(t, scene, res, inst, view, {dpr, k: Math.max(1, Math.round(dpr)), visible, tick});
  return t;
}

// Pixels of two RGBA images (rows top to bottom) that differ by more than `tol` in a
// channel: {count, box: [x0, y0, x1, y1] | null, first: [x, y, a, b] | null}.
export function compareImages(a, b, w, h, tol = 1) {
  let count = 0, x0 = Infinity, y0 = Infinity, x1 = -1, y1 = -1, first = null;
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const o = 4 * (y * w + x);
    if (Math.abs(a[o] - b[o]) > tol || Math.abs(a[o + 1] - b[o + 1]) > tol || Math.abs(a[o + 2] - b[o + 2]) > tol) {
      count++;
      x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y);
      if (!first) first = [x, y, [...a.slice(o, o + 3)], [...b.slice(o, o + 3)]];
    }
  }
  return {count, box: count ? [x0, y0, x1, y1] : null, first};
}
