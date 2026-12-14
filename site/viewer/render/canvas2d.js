// The Canvas 2D backend of the renderer, for a browser without WebGL2. It draws with the
// reference rasterizer (viewer/styles/raster.js, draw.js) into an image and puts the image
// on the canvas, so its pixels are the reference's by construction (style-format.md 8).
// The same walk and level of detail as the WebGL2 backend; slower for large layouts, since
// every placed piece is rasterized on the CPU.

import {Renderer} from './renderer.js';
import {rgba} from './palette.js';
import {createTarget, paint as mkPaint, step, box, wash, snap} from '../styles/raster.js';
import {drawPasses, deviceOf, drawLayer} from '../styles/draw.js';

const int = css => { const c = rgba(css, 1); return (Math.round(c[0] * 255) << 16) | (Math.round(c[1] * 255) << 8) | Math.round(c[2] * 255); };

export class Canvas2DRenderer extends Renderer {
  constructor(canvas, overlay) {
    super(canvas, overlay);
    this.kind = 'canvas2d';
    this.g = canvas.getContext('2d', {alpha: false});
    if (!this.g) throw new Error('这个浏览器不能在画布上作图');
    this.target = null;
  }

  load() {}
  release() { this.target = null; }

  // `clear`: start the frame; false draws on top of what is there (the level drilled into)
  paint(f, clear = true) {
    const W = this.cv.width, H = this.cv.height;
    if (clear || !this.target || this.target.w !== W || this.target.h !== H) this.target = createTarget(W, H, int(f.bg));
    const t = this.target;
    if (this.scene && this.res) {
      const k = Math.max(1, Math.round(f.dpr));
      drawPasses(t, this.scene, this.res, f.inst, f.v, {dpr: f.dpr, k, visible: this.entryVis, tick: f.tick || 0});
      this.highlights(t, f, k);
      if (f.boxes.length) this.boxes(t, f);
    }
    this.g.putImageData(new ImageData(t.data, W, H), 0, 0);
  }

  // the selection colour over the highlighted elements
  highlights(t, f, k) {
    const S = this.scene.structs, sel = int(f.sel), dev = deviceOf(f.v, t, f.dpr);
    const fill = mkPaint(sel, 0.38, null, k), line = mkPaint(sel, 1, null, k);
    const draw = (si, els, ms) => {
      for (const [what, p] of [['fill', fill], ['frame', line]]) {
        step(t);
        for (const l of S[si].layers) {
          const sub = subset(l, els);
          if (sub) for (const m of ms) drawLayer(t, sub, dev(m), what, p, k);
        }
      }
    };
    if (this.lineHl) for (const [si, els] of this.lineHl.structs) { const ms = f.inst.get(si); if (ms) draw(si, els, ms); }
    if (this.sel && this.sel.els) draw(this.sel.si, this.sel.els, [this.sel.m]);
  }

  // placements drawn small: a faint box with an outline
  boxes(t, f) {
    const ink = int(f.ink), k = f.v.s * f.dpr, ox = t.w / 2, oy = t.h / 2;
    const fill = mkPaint(ink, 0.12), line = mkPaint(ink, 0.8);
    for (const b of f.boxes) {
      const x0 = snap(ox + (b[0] - f.v.cx) * k), x1 = snap(ox + (b[2] - f.v.cx) * k);
      const y0 = snap(oy + (b[1] - f.v.cy) * k), y1 = snap(oy + (b[3] - f.v.cy) * k);
      step(t); box(t, fill, x0, y0, x1, y1);
      step(t);
      box(t, line, x0, y0, x1, y0 + 1); box(t, line, x0, y1 - 1, x1, y1);
      box(t, line, x0, y0, x0 + 1, y1); box(t, line, x1 - 1, y0, x1, y1);
    }
  }

  // cover what is drawn with the background, mostly opaque
  dim(f) {
    if (this.target) wash(this.target, int(f.bg), 0.72);
  }

  readback() {
    const t = this.target;
    return {w: t.w, h: t.h, rgba: new Uint8Array(t.data.buffer.slice(0))};
  }
}

// structure layer `l` cut down to the pieces of elements `els` (kept on the layer)
function subset(l, els) {
  const key = els;
  if (l._sub && l._sub.key === key) return l._sub.layer;
  const pick = (arr, elArr, per) => {
    if (!arr) return [null, null];
    const a = [], e = [];
    for (let i = 0; i < elArr.length; i++) if (els.has(elArr[i])) { for (let k = 0; k < per; k++) a.push(arr[per * i + k]); e.push(elArr[i]); }
    return [new Float64Array(a), Int32Array.from(e)];
  };
  const [rectsArr, rectElArr] = pick(l.rectsArr, l.rectElArr, 4);
  const [trisArr, triElArr] = pick(l.trisArr, l.triElArr, 6);
  const [edgesArr, edgeElArr] = pick(l.edgesArr, l.edgeElArr, 4);
  const layer = (rectElArr && rectElArr.length) || (triElArr && triElArr.length) || (edgeElArr && edgeElArr.length)
    ? {l: l.l, rectsArr, rectElArr, trisArr, triElArr, edgesArr, edgeElArr} : null;
  l._sub = {key, layer};
  return layer;
}
