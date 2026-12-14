// The renderer: draws a laylark-scene/1 document on a canvas, with a 2D canvas on top for
// labels and marks. It is a module of its own, with no knowledge of the page around it:
// the page gives it a scene and asks it to fit, zoom, pan, show a structure alone, switch
// layers, pick, select and highlight; `onDraw(stats)` reports each frame.
//
// The hierarchy is not flattened. Each frame walks the placements that meet the view
// (geometry.js): a placement small on screen is drawn as its box (level of detail), an AREF
// is walked only over its visible rows and columns. How the placements are painted is the
// backend's: WebGL2 (webgl.js), each structure's geometry uploaded once and drawn instanced,
// or Canvas 2D (canvas2d.js) where WebGL2 is not available. createRenderer() picks one.
//
// A structure can be drilled into in place (setContext): the view stays, the rest of the
// layout is dimmed, and picking happens inside it. Picking is "deep" (through the whole
// hierarchy) or "level" (the level shown: its own shapes and its direct placements).
//
// Layers are drawn as the resolved styles say (setStyles, viewer/styles/resolve.js): pass
// by pass, each entry switched on or off in the layer panel (setEntryVisible).
//
// A backend implements load(scene), release(), paint(frame, clear), dim(frame),
// highlightChanged() and stylesChanged().

import {walk, pick, pickLevel, apply, bySources, pathMatrix, xbox, geomBox, viewForBox} from './geometry.js';
import {cssColor, rgba} from './palette.js';
import {hex} from '../styles/color.js';
import {BEAT_MS, lit, dimmed} from '../styles/draw.js';

export class Renderer {
  constructor(canvas, overlay) {
    this.cv = canvas; this.ov = overlay; this.ctx = overlay.getContext('2d');
    this.scene = null;
    this.vis = [];                         // per scene layer: can be picked
    this.res = null;                       // the resolved styles
    this.entryVis = [];                    // per style entry: drawn
    this.view = {cx: 0, cy: 0, s: 1};      // s: CSS px per dbu
    this.root = null;                      // struct index shown alone, or null for the roots
    this.sel = null;                       // the selected hit, with `els` when it is an element
    this.lineHl = null;                    // {structs: Map(si -> Set(el)), refs: Set(src)}
    this.context = null;                   // drilled into in place: {path, si, m}
    this.marks = [];                       // world boxes marked with dashes (instances of a cell)
    this.rubber = null;                    // the zoom box being dragged, screen [x0, y0, x1, y1]
    this.stats = {};
    this.pending = false;
    this.onDraw = null;
    this.tick = 0;                         // the blink beat (styles/draw.js)
    this.blinkTimer = null;
  }

  // ---- scene, layers, level ----------------------------------------------------------
  // Show a new scene. With `keepView` the view stays; the level shown is the roots: the page
  // sets it again with setRoot(), and the styles with setStyles().
  setScene(scene, keepView) {
    const t = performance.now();
    this.release();
    this.sel = null; this.lineHl = null;
    this.scene = scene;
    this.stats = {bytes: 0};
    this.res = null;
    this.vis = scene.layers.map(() => true);
    this.root = null;
    this.context = null; this.marks = [];
    this.load(scene);
    this.stats.upload = performance.now() - t;
    if (!keepView) this.fit(); else this.frame();
  }

  clear() {
    this.release();
    this.scene = null; this.sel = null; this.lineHl = null;
    this.frame();
  }

  // The resolved styles of the scene shown (viewer/styles/resolve.js).
  setStyles(res) {
    this.res = res;
    this.entryVis = res.entries.map(e => e.visible);
    this.vis = res.layers.map(l => l.pickable);
    this.stylesChanged();
    this.blinkClock();
    this.frame();
  }

  // The blink beat (style-format.md 8.8): a timer while some colour blinks; a redraw only
  // when lit and dark change, every second beat.
  blinkClock() {
    const any = this.res && this.res.passes.some(p => p.blink);
    if (any && !this.blinkTimer) {
      this.blinkTimer = setInterval(() => {
        const was = lit(this.tick);
        this.tick++;
        if (lit(this.tick) !== was) this.frame();
      }, BEAT_MS);
    } else if (!any && this.blinkTimer) { clearInterval(this.blinkTimer); this.blinkTimer = null; }
  }

  // Switch entry `ei` on or off: what is drawn, and which layers can be picked.
  setEntryVisible(ei, on) {
    this.entryVis[ei] = on;
    const r = this.res, E = r.entries;
    this.vis = r.layers.map((l, li) => r.passes.some(p => p.shapes && p.layers.includes(li) && this.entryVis[p.entry] && E[p.entry].selectable));
    this.frame();
  }

  // the colour and visibility of texts on scene layer `li`
  textStyle(li) {
    const l = this.res && this.res.layers[li];
    if (!l) return {color: '#808080', visible: true};
    const shown = l.entries.some(e => this.entryVis[e]);
    let c = l.text.color;
    if (l.text.blink && !lit(this.tick)) {
      const b = rgba(cssColor('--canvas', '#f7f8fb'), 1).map(x => Math.round(x * 255));
      c = dimmed(c, (b[0] << 16) | (b[1] << 8) | b[2]);
    }
    return {color: hex(c), visible: shown && l.text.visible};
  }

  // Show structure `si` alone (null: the roots); fit unless `keepView`.
  setRoot(si, keepView) {
    this.root = si;
    this.context = null;
    if (keepView) this.frame(); else this.fit();
  }

  // Drill in place into the placement at the end of `path` (a pick path), or back out with
  // null. The view stays.
  setContext(path) {
    if (!path || path.length < 2) { this.context = null; this.frame(); return; }
    const last = path[path.length - 1], r = this.scene.structs[last.si].refs[last.ri];
    this.context = {path, si: r.s, m: pathMatrix(this.scene.structs, path)};
    this.frame();
  }

  // the structures shown as the current level, and the matrix that places them
  level() {
    if (this.context) return {roots: [this.context.si], m: this.context.m, path: this.context.path};
    return {roots: this.roots(), m: null, path: null};
  }

  setMarks(boxes) { this.marks = boxes || []; this.frame(); }
  setRubber(r) { this.rubber = r; this.frame(); }

  // Zoom to the screen rectangle (x0, y0)-(x1, y1); false when it is too small.
  zoomToBox(x0, y0, x1, y1) {
    const v = viewForBox(this.view, this.cv.clientWidth, this.cv.clientHeight, x0, y0, x1, y1);
    if (!v) return false;
    this.view = v;
    this.frame();
    return true;
  }

  roots() { return this.root != null ? [this.root] : this.scene.roots; }

  // ---- view ------------------------------------------------------------------------------
  size() {
    const W = this.cv.clientWidth, H = this.cv.clientHeight, dpr = window.devicePixelRatio || 1;
    for (const c of [this.cv, this.ov]) {
      const w = Math.max(1, Math.round(W * dpr)), h = Math.max(1, Math.round(H * dpr));
      if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
    }
    return {W, H, dpr};
  }

  viewArea(W, H) {
    const v = this.view;
    return [v.cx - W / 2 / v.s, v.cy - H / 2 / v.s, v.cx + W / 2 / v.s, v.cy + H / 2 / v.s];
  }

  toWorld(sx, sy) {
    const v = this.view, W = this.cv.clientWidth, H = this.cv.clientHeight;
    return [(sx - W / 2) / v.s + v.cx, (H / 2 - sy) / v.s + v.cy];
  }

  bounds() {
    if (!this.scene) return null;
    const S = this.scene.structs;
    if (this.context) {
      const cb = geomBox(S[this.context.si]);
      return cb ? xbox(this.context.m, cb) : null;
    }
    let b = null;
    for (const r of this.roots()) {
      const x = geomBox(S[r]);
      if (x) b = b ? [Math.min(b[0], x[0]), Math.min(b[1], x[1]), Math.max(b[2], x[2]), Math.max(b[3], x[3])] : x.slice();
    }
    return b;
  }

  fit() {
    const b = this.bounds(), W = this.cv.clientWidth || 1, H = this.cv.clientHeight || 1;
    if (b) {
      const w = Math.max(b[2] - b[0], 1), h = Math.max(b[3] - b[1], 1);
      this.view = {cx: (b[0] + b[2]) / 2, cy: (b[1] + b[3]) / 2, s: Math.min(W / w, H / h) * 0.92};
    }
    this.frame();
  }

  zoomAt(f, sx, sy) {
    const [wx, wy] = this.toWorld(sx, sy);
    this.view.s = Math.min(1e4, Math.max(1e-7, this.view.s * f));
    const [nx, ny] = this.toWorld(sx, sy);
    this.view.cx += wx - nx; this.view.cy += wy - ny;
    this.frame();
  }

  panBy(dx, dy) {
    this.view.cx -= dx / this.view.s; this.view.cy += dy / this.view.s;
    this.frame();
  }

  frame() {
    if (this.pending) return;
    this.pending = true;
    requestAnimationFrame(() => this.draw());
  }

  // ---- drawing ---------------------------------------------------------------------------
  // What a frame draws of `roots` placed by `m`: placements by structure, boxes, texts.
  collect(f, roots, m, basePath) {
    const S = this.scene.structs, hlRefs = this.lineHl && this.lineHl.refs.size ? this.lineHl.refs : null;
    const out = Object.assign({}, f, {inst: new Map(), boxes: [], texts: [], refBoxes: []});
    walk(S, roots, f.v.s, this.viewArea(f.W, f.H), {
      inst(si, mm, path, px) {
        let a = out.inst.get(si);
        if (!a) out.inst.set(si, a = []);
        a.push(mm);
        if (px > 40 && S[si].texts.length) out.texts.push([si, mm]);
      },
      box(wb) { out.boxes.push(wb); },
      ref: hlRefs ? (r, wb) => { if (hlRefs.has(r.src)) out.refBoxes.push(wb); } : null,
    }, false, undefined, m || undefined, basePath);
    return out;
  }

  draw() {
    this.pending = false;
    const t0 = performance.now();
    const {W, H, dpr} = this.size(), v = this.view;
    const ctx = this.ctx;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, this.ov.width, this.ov.height);
    let f = {W, H, dpr, v, tick: this.tick, inst: new Map(), boxes: [], texts: [], refBoxes: [],
      bg: cssColor('--canvas', '#f7f8fb'), ink: cssColor('--mute', '#5a6680'), sel: cssColor('--sel', '#e0115f')};
    let n = 0, nb = 0;
    if (this.scene) {
      f = this.collect(f, this.roots(), null, null);
      this.lastFrame = f;                  // what was drawn, for comparing with the reference
      this.paint(f, true);
      if (this.context) {
        // the rest of the layout dimmed, then the structure drilled into drawn again on top
        this.dim(f);
        n += [...f.inst.values()].reduce((a, ms) => a + ms.length, 0); nb += f.boxes.length;
        f = this.collect(f, [this.context.si], this.context.m, null);
        this.paint(f, false);
      }
      this.drawOverlay(f);
    } else this.paint(f, true);
    this.stats.frame = performance.now() - t0;
    for (const ms of f.inst.values()) n += ms.length;
    this.stats.inst = n; this.stats.boxes = nb + f.boxes.length;
    if (this.onDraw) this.onDraw(this.stats);
  }

  drawOverlay(f) {
    const ctx = this.ctx, v = f.v, S = this.scene.structs, {W, H} = f;
    ctx.setTransform(f.dpr, 0, 0, f.dpr, 0, 0);
    const sx = x => (x - v.cx) * v.s + W / 2, sy = y => H / 2 - (y - v.cy) * v.s;
    ctx.font = '11px ui-monospace, Consolas, monospace';
    ctx.textBaseline = 'bottom';
    let n = 0;
    for (const [si, m] of f.texts) {
      for (const t of S[si].texts) {
        const ts = this.textStyle(t[0]);
        if (!ts.visible || n > 3000) continue;
        const p = apply(m, t[1], t[2]), x = sx(p[0]), y = sy(p[1]);
        if (x < -50 || y < -20 || x > W + 50 || y > H + 20) continue;
        n++;
        ctx.strokeStyle = ctx.fillStyle = ts.color;
        ctx.lineWidth = 1;
        ctx.beginPath(); ctx.moveTo(x - 3, y); ctx.lineTo(x + 3, y); ctx.moveTo(x, y - 3); ctx.lineTo(x, y + 3); ctx.stroke();
        ctx.fillText(t[3], x + 4, y - 1);
      }
    }
    ctx.strokeStyle = f.sel;
    ctx.lineWidth = 2;
    ctx.setLineDash([5, 3]);
    for (const b of f.refBoxes.concat(this.marks).slice(0, 5000)) ctx.strokeRect(sx(b[0]), sy(b[3]), (b[2] - b[0]) * v.s, (b[3] - b[1]) * v.s);
    ctx.setLineDash([]);
    if (this.context) {                    // the outline of the structure drilled into
      const b = this.bounds();
      if (b) { ctx.lineWidth = 1; ctx.strokeStyle = f.ink; ctx.strokeRect(sx(b[0]), sy(b[3]), (b[2] - b[0]) * v.s, (b[3] - b[1]) * v.s); }
      ctx.strokeStyle = f.sel; ctx.lineWidth = 2;
    }
    if (this.sel && this.sel.kind === 'text') {
      const p = apply(this.sel.m, this.sel.x, this.sel.y);
      ctx.strokeRect(sx(p[0]) - 6, sy(p[1]) - 6, 12, 12);
    }
    if (this.sel && (this.sel.kind === 'box' || this.sel.kind === 'inst')) {
      const b = this.sel.wb;
      ctx.lineWidth = 2.5;
      ctx.strokeRect(sx(b[0]), sy(b[3]), (b[2] - b[0]) * v.s, (b[3] - b[1]) * v.s);
      if (this.sel.eb && this.sel.eb !== b) {   // the element of an array clicked
        ctx.lineWidth = 1.5; ctx.setLineDash([3, 3]);
        const e = this.sel.eb;
        ctx.strokeRect(sx(e[0]), sy(e[3]), (e[2] - e[0]) * v.s, (e[3] - e[1]) * v.s);
        ctx.setLineDash([]);
      }
    }
    if (this.rubber) {
      const [x0, y0, x1, y1] = this.rubber;
      ctx.lineWidth = 1; ctx.strokeStyle = f.sel; ctx.setLineDash([4, 3]);
      ctx.strokeRect(Math.min(x0, x1), Math.min(y0, y1), Math.abs(x1 - x0), Math.abs(y1 - y0));
      ctx.setLineDash([]);
    }
  }

  // ---- picking and highlights --------------------------------------------------------------
  // What is under screen point (sx, sy), topmost first: through the hierarchy (`mode`
  // "deep", geometry.js pick()) or in the level shown only ("level", pickLevel()).
  pick(sx, sy, mode = 'deep') {
    if (!this.scene) return [];
    const [px, py] = this.toWorld(sx, sy), S = this.scene.structs, L = this.level();
    if (mode === 'level') {
      if (L.m) return pickLevel(S, L.roots[0], L.m, L.path, this.view.s, this.vis, px, py);
      return L.roots.flatMap(r => pickLevel(S, r, [1, 0, 0, 1, 0, 0], [{si: r}], this.view.s, this.vis, px, py))
        .sort((a, b) => (a.kind === 'text' ? -1 : a.area) - (b.kind === 'text' ? -1 : b.area));
    }
    return pick(S, L.roots, this.view.s, this.vis, px, py, 4, L.m || undefined, L.path);
  }

  // The matrix of a path from pick(), for a selection found again after a rebuild.
  matrixOf(path) { return pathMatrix(this.scene.structs, path); }

  // Select one hit from pick() (or null): its pieces are drawn in the selection colour.
  select(hit) {
    this.sel = hit ? Object.assign({}, hit) : null;
    if (this.sel && hit.kind === 'el') this.sel.els = new Set([hit.el]);
    this.highlightChanged('sel');
    this.frame();
  }

  // Highlight everything that came from the sources in `srcs` (a Set, or null): elements in
  // every placement, and the boxes of placements those sources made. Returns the counts.
  highlightSources(srcs) {
    if (!srcs || !srcs.size || !this.scene) {
      this.lineHl = null;
      this.highlightChanged('line');
      this.frame();
      return {elements: 0, refs: 0};
    }
    const b = bySources(this.scene.structs, srcs);
    this.lineHl = {structs: b.structs, refs: b.refs};
    this.highlightChanged('line');
    this.frame();
    return {elements: b.elements, refs: b.nrefs};
  }

  // ---- for the backends ------------------------------------------------------------------
  load() {}
  release() {}
  paint() {}
  dim() {}
  highlightChanged() {}
  stylesChanged() {}
}
