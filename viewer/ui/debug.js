// The measuring handle `window.laylark`, for the timings in viewer/README.md and for
// browser tests: frame times, opening an entry and waiting for its picture, loading a
// synthetic scene, and a scripted pan and zoom.

import {st} from './state.js';
import {parseScene} from './scene.js';
import {openProject, openEntry} from './open.js';
import {show, showStatus} from './build.js';
import {forceStyles, stylesState} from './layers.js';
import {referenceImage, compareImages} from '../styles/reference.js';
import {rgba} from './render/palette.js';

const frames = [];

export function onFrame(stats) {
  // first frame: the synchronous work from the answer to the first picture (parse, upload,
  // draw); waiting for the browser's next animation frame is left out
  if (st.firstFrame != null) {
    const c = (st.meta && st.meta.client) || {};
    st.firstFrameMs = (c.parse || 0) * 1000 + (stats.upload || 0) + stats.frame;
    st.firstFrame = null;
  }
  frames.push(stats.frame);
  if (frames.length > 120) frames.shift();
  showStatus(stats);
}

const quantiles = a => {
  a = a.slice().sort((x, y) => x - y);
  const q = p => a[Math.min(a.length - 1, Math.floor(p * a.length))];
  return {n: a.length, p50: q(0.5), p95: q(0.95), max: a[a.length - 1]};
};

export function installDebug() {
  window.laylark = {
    state: st,
    get renderer() { return st.renderer; },
    frameStats: () => quantiles(frames),
    // open a project's entry, build, draw at once; the timings of that build
    async open(project, entry) {
      if (!st.project || st.project.id !== project) await openProject(project, entry);
      else if (st.entry !== entry) await openEntry(entry);
      st.renderer.draw();
      return {timings: st.meta.timings, client: st.meta.client, firstFrame: st.firstFrameMs,
        stats: st.scene && st.scene.stats, problems: st.meta.problems, renderer: st.renderer.kind};
    },
    // a scene of viewer/bench/make_scene.py, drawn at once
    async loadBench(name) {
      const t0 = performance.now(), buf = await st.shell.benchScene(name);
      const t1 = performance.now(), scene = parseScene(buf), t2 = performance.now();
      st.meta = {ok: true, timings: {}, client: {bytes: buf.byteLength, parse: (t2 - t1) / 1000}, problems: []};
      show(scene, false);
      st.renderer.draw();
      return {fetch: t1 - t0, bytes: buf.byteLength, parse: t2 - t1, upload: st.renderer.stats.upload,
        firstDraw: st.renderer.stats.frame, gpuMB: (st.renderer.stats.bytes || 0) / (1 << 20)};
    },
    // a scene (an ArrayBuffer or base64 text) with style files [{level, name, doc}], drawn
    // at once at the given view {cx, cy, s}, or fitted
    loadScene(data, files, view) {
      const buf = typeof data === 'string' ? Uint8Array.from(atob(data), c => c.charCodeAt(0)).buffer : data;
      forceStyles(files);
      st.meta = {ok: true, timings: {}, client: {bytes: buf.byteLength, parse: 0}, problems: []};
      show(parseScene(buf), false);
      if (view) st.renderer.view = Object.assign({}, view);
      st.renderer.draw();
      return {renderer: st.renderer.kind, canvas: [st.renderer.cv.width, st.renderer.cv.height]};
    },
    // Draw now and compare the renderer's pixels with the reference rasterizer's for the
    // same placements (docs/design/layer-styles.md 6.4); `tol` per channel.
    compare(tol = 1) {
      const r = st.renderer;
      r.draw();
      const got = r.readback(), f = r.lastFrame, res = stylesState().res;
      if (f.boxes.length || r.context || r.sel || r.lineHl) return {error: 'boxes, drill-down or highlights are not compared'};
      const bg = rgba(f.bg, 1).map(c => Math.round(c * 255));
      const t = referenceImage(st.scene, res, {view: f.v, W: f.W, H: f.H, dpr: f.dpr, inst: f.inst, visible: r.entryVis, tick: f.tick,
        bg: (bg[0] << 16) | (bg[1] << 8) | bg[2]});
      const d = compareImages(new Uint8Array(t.data.buffer), got.rgba, got.w, got.h, tol);
      return Object.assign({renderer: r.kind, size: [got.w, got.h], dpr: f.dpr, view: f.v}, d);
    },
    // `steps` synchronous frames over a zoom sweep around the view centre, so that the
    // numbers do not depend on the browser's frame pacing; ms per frame
    bench(steps = 120, zoomRange = 64) {
      const r = st.renderer, v0 = Object.assign({}, r.view), times = [];
      for (let k = 0; k < steps; k++) {
        const f = Math.pow(zoomRange, Math.sin(k / steps * Math.PI));
        r.view = {s: v0.s * f, cx: v0.cx + Math.cos(k / 7) * 40 / (v0.s * f), cy: v0.cy + Math.sin(k / 7) * 40 / (v0.s * f)};
        r.draw();
        times.push(r.stats.frame);
      }
      r.view = v0; r.draw();
      return quantiles(times);
    },
  };
}
