import {coveragePainter, projectedRects} from './tiles.js';
// The Canvas 2D backend of the renderer, for a browser without WebGL2. It draws with the
// reference rasterizer (viewer/styles/raster.js, draw.js) into an image and puts the image
// on the canvas, so its pixels are the reference's by construction (style-format.md 8).
// The same walk and level of detail as the WebGL2 backend; slower for large layouts, since
// every placed piece is rasterized on the CPU.

import {Renderer} from './renderer.js';
import {rgba} from './palette.js';
import {createTarget, paint as mkPaint, step, box, snap} from '../styles/raster.js';
import {worldPhase, phaseOffset, drawPasses, deviceOf, drawLayer, passColors, dashPx, dimColor, dimAlphaMul, dimModeCode, DEFAULT_DIM_STRENGTH} from '../styles/draw.js';
import {effectiveObjectFilter, renderFilterKey} from './display-filter.js';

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
  release() { this.target = this.cache = null; }

  // `clear`: start the frame; false draws on top of what is there (the level drilled into)
  paint(f, clear = true, dimMode = undefined) {
    const W = this.cv.width, H = this.cv.height;
    const backdrop = clear && this.scene?.backdrop;
    const streaming = backdrop && this.scene.streamingCoarse;
    if (backdrop) {
      const prior = Object.assign(Object.create(this), {scene:backdrop, g:null, cache:null});
      prior.paint(this.backdropFrame(f), true, dimMode);
      this.target = prior.target;
      f = {...f, renderedRects:f.completedTiles};
    }
    // Pointer overlays can redraw independently of the committed pixels.
    // A style, visibility, projection or blink change invalidates this target.
    const cacheable = clear && !backdrop && f.coverage && !this.scene.hasVectorContent && !this.sel && !this.lineHl &&
      !f.boxes.length && !f.inst.size;
    const signature = cacheable && [W,H,f.v.cx,f.v.cy,f.v.s,f.dpr,f.bg,f.unrendered,JSON.stringify(f.renderedRects),f.tick,renderFilterKey(this.objectFilter),...this.entryVis].join(',');
    if (cacheable && this.cache?.scene === this.scene && this.cache.res === this.res &&
        this.cache.signature === signature) return;
    this.cache = cacheable ? {scene:this.scene,res:this.res,signature} : null;
    const regional = clear && f.coverage && Array.isArray(f.renderedRects) && this.scene.tileView;
    if ((clear && !backdrop) || !this.target || this.target.w !== W || this.target.h !== H)
      this.target = createTarget(W, H, int(regional ? f.unrendered : f.bg));
    const t = this.target;
    if (regional) {
      t.bg = int(f.bg);
      const pixel = new Uint32Array(Uint8Array.of(t.bg>>16,t.bg>>8,t.bg,255).buffer)[0];
      const pixels = new Uint32Array(t.data.buffer);
      // putImageData ignores ctx.clip(). Protect valid backdrop pixels in
      // the software rasterizer, then open the completed spans below.
      if (streaming) {
        t.stamp.fill(0);
        for (const [x,y,right,top] of this.backdropRects(f,W,H)) {
          for (let row=H-top; row<H-y; row++) t.stamp.fill(0xffffffff,row*W+x,row*W+right);
        }
      } else if (backdrop) t.stamp.fill(0xffffffff);
      let visible = false;
      for (const [x,y,right,top] of projectedRects(this.scene.tileView,f,W,H)) {
        visible = true;
        for (let row=H-top; row<H-y; row++) {
          pixels.fill(pixel,row*W+x,row*W+right);
          if (backdrop) t.stamp.fill(0,row*W+x,row*W+right);
        }
      }
      if (backdrop && !streaming && !visible) {
        if (this.g) this.g.putImageData(new ImageData(t.data,W,H),0,0);
        return;
      }
    }
    if (this.scene && this.res) {
      const k = Math.max(1, Math.round(f.dpr));
      const activePass = this.context ? !clear : clear;
      const hasHighlight = activePass && this.hasHighlight();
      const effectiveDim = dimMode !== undefined
        ? dimModeCode(dimMode)
        : (this.context && clear ? this.dimModeFor('inPlace') : (hasHighlight ? this.dimModeFor('select') : 0));
      const strength = this.dimStrength();
      drawPasses(t, this.scene, this.res, f.inst, f.v, {dpr: f.dpr, k, visible: this.entryVis, tick: f.tick || 0, dim: effectiveDim, dimStrength: strength,
        objectFilter: this.objectFilter,
        coverage: f.coverage ? coveragePainter(this.scene,f,t,k) : null});
      if (activePass) this.highlights(t, f, k);
      if (f.boxes.length) this.boxes(t, f, effectiveDim, strength);
    }
    if (this.g) this.g.putImageData(new ImageData(t.data, W, H), 0, 0);
  }

  // Vivid original-color redraw of selected/highlighted geometry + crisp selection accent.
  highlights(t, f, k) {
    const S = this.scene.structs, res = this.res, sel = int(f.sel), dev = deviceOf(f.v, t, f.dpr);
    const fill = mkPaint(sel, 0.16, null, k), line = mkPaint(sel, 1, null, k);
    const origin = worldPhase(f.v, t.w, t.h, f.dpr);
    const drawVividSubset = (si, els, ms) => {
      const Ms = ms.map(dev);
      for (const ps of res.passes) {
        if (!ps.shapes || !this.entryVis[ps.entry]) continue;
        const pat = ps.pattern != null ? res.patterns[ps.pattern] : null, c = passColors(ps, f.tick || 0, t.bg);
        const dash = ps.line != null ? res.lines[ps.line] : null, dl = dashPx(ps, k), wpx = k * Math.max(1, ps.width);
        const dashOff = dash ? phaseOffset(origin, dash.length * dl) : undefined;
        const steps = [];
        if (c.fill != null) steps.push(['fill', mkPaint(c.fill, ps.opacity, pat, k, null, 1, pat ? phaseOffset(origin, pat.w*k, pat.h*k) : undefined), 0]);
        if (c.frame != null) steps.push(['frame', mkPaint(c.frame, 1, null, k, dash, dl, dashOff), wpx]);
        if (c.cross != null) steps.push(['cross', mkPaint(c.cross, 1, null, k, dash, dl, dashOff), wpx]);
        for (const [what, p, w] of steps) {
          step(t);
          for (const li of ps.layers) {
            const l = S[si].layers.find(x => x.l === li);
            if (!l) continue;
            const sub = subset(l, els);
            if (sub) for (const M of Ms) drawLayer(t, sub, M, what, p, w);
          }
        }
      }
      for (const [what, p, w] of [['fill', fill, 0], ['frame', line, 2 * k]]) {
        step(t);
        for (const l of S[si].layers) {
          if (!this.vis[l.l]) continue;
          const sub = subset(l, els);
          if (sub) for (const M of Ms) drawLayer(t, sub, M, what, p, w);
        }
      }
    };
    const ef = effectiveObjectFilter(this.scene, this.objectFilter);
    if (ef.shapes || ef.pins) {
      for (const [si, els, ms] of this.highlightElements(f)) drawVividSubset(si, els, ms);
    }
    if (f.hlInst?.size) drawPasses(t, this.scene, res, f.hlInst, f.v, {dpr: f.dpr, k, visible: this.entryVis, tick: f.tick || 0, objectFilter: this.objectFilter});
  }

  // placements drawn small: a faint box with an outline
  boxes(t, f, dimMode = 0, dimStrength = DEFAULT_DIM_STRENGTH) {
    const dm = dimModeCode(dimMode);
    const col = dimColor(int(f.ink), t.bg, dm, dimStrength), aMul = dimAlphaMul(dm, dimStrength);
    const k = f.v.s * f.dpr, ox = t.w / 2, oy = t.h / 2;
    const fill = mkPaint(col, 0.12 * aMul), line = mkPaint(col, 0.8 * aMul);
    for (const b of f.boxes) {
      const x0 = snap(ox + (b[0] - f.v.cx) * k), x1 = snap(ox + (b[2] - f.v.cx) * k);
      const y0 = snap(oy + (b[1] - f.v.cy) * k), y1 = snap(oy + (b[3] - f.v.cy) * k);
      step(t); box(t, fill, x0, y0, x1, y1);
      step(t);
      box(t, line, x0, y0, x1, y0 + 1); box(t, line, x0, y1 - 1, x1, y1);
      box(t, line, x0, y0, x0 + 1, y1); box(t, line, x1 - 1, y0, x1, y1);
    }
  }

  // Unified dimming runs directly in paint() via drawPasses; dim() is retained as a no-op hook.
  dim() {}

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
