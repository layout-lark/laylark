// The WebGL2 backend of the renderer. Every structure's geometry is uploaded once
// (gpu-geo.js: rectangles and edges as texels, triangles as vertices, in the structure's
// own coordinates); each frame the visible placements go into one transform array, and
// each pass of the resolved styles (viewer/styles/resolve.js) draws, per structure layer,
// all placements of the structure instanced.
//
// Pixels follow viewer/style-format.md 8 and the reference rasterizer (styles/raster.js):
// every vertex is snapped to a pixel boundary in device pixels before rasterization, frames
// are strips inside the outline, patterns and dashes are looked up from gl_FragCoord, and a
// stencil value per step makes a pass paint each pixel once (the union within a pass).

import {Renderer} from './renderer.js';
import {rgba} from './palette.js';
import {packGeometry, freeGeometry, patternAtlas} from './gpu-geo.js';
import {passColors, dashPx} from '../styles/draw.js';

const VS = `#version 300 es
precision highp float; precision highp int; precision highp sampler2D;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec4 a_m;
layout(location = 2) in vec2 a_t;
uniform int u_kind;        // 0 triangles, 1 rectangle fill, 2 rectangle frame, 3 cross, 4 edge frame
uniform int u_base;        // first texel of the structure layer
uniform sampler2D u_geo;
uniform float u_k;         // device pixels per dbu
uniform vec2 u_size;       // device pixels of the canvas
uniform float u_w;         // strip width in device pixels
flat out int v_axis;       // 0: dashes run along x, 1: along y

vec2 dev(vec2 p) { return (a_m.xy * p.x + a_m.zw * p.y + a_t) * u_k + 0.5 * u_size; }
vec2 snapv(vec2 v) { return ceil(v - 0.5); }
vec4 fetch(int i) { int w = textureSize(u_geo, 0).x; return texelFetch(u_geo, ivec2(i % w, i / w), 0); }

// the strip of edge p0 -> p1 (device, snapped) whose inside is towards n: moved u_w inside
// along the minor axis
vec2 strip(vec2 p0, vec2 p1, vec2 n, int c) {
  bool hz = abs(p1.x - p0.x) >= abs(p1.y - p0.y);
  vec2 off = hz ? vec2(0.0, sign(n.y) * u_w) : vec2(sign(n.x) * u_w, 0.0);
  v_axis = hz ? 0 : 1;
  vec2 q[6] = vec2[6](p0, p1, p1 + off, p0, p1 + off, p0 + off);
  return q[c];
}

void main() {
  vec2 p;
  v_axis = 0;
  int id = gl_VertexID;
  if (u_kind == 0) p = snapv(dev(a_pos));
  else if (u_kind == 4) {
    vec4 e = fetch(u_base + id / 6);
    vec2 d = e.zw - e.xy;
    p = strip(snapv(dev(e.xy)), snapv(dev(e.zw)), a_m.xy * -d.y + a_m.zw * d.x, id % 6);
  } else {
    int per = u_kind == 1 ? 6 : u_kind == 2 ? 24 : 12;
    vec4 r = fetch(u_base + id / per);
    vec2 q[4] = vec2[4](r.xy, r.zy, r.zw, r.xw);
    vec2 s[4] = vec2[4](snapv(dev(q[0])), snapv(dev(q[1])), snapv(dev(q[2])), snapv(dev(q[3])));
    int c = id % 6;
    if (u_kind == 1) { int k[6] = int[6](0, 1, 2, 0, 2, 3); p = s[k[c]]; }
    else if (u_kind == 2) {
      int side = (id % 24) / 6;
      vec2 d = q[(side + 1) % 4] - q[side];
      p = strip(s[side], s[(side + 1) % 4], a_m.xy * -d.y + a_m.zw * d.x, c);
    } else {
      int g = (id % 12) / 6;
      vec2 p0 = s[g], p1 = s[g + 2];
      bool hz = abs(p1.x - p0.x) >= abs(p1.y - p0.y);
      vec2 off = hz ? vec2(0.0, 0.5 * u_w) : vec2(0.5 * u_w, 0.0);
      v_axis = hz ? 0 : 1;
      vec2 t[6] = vec2[6](p0 - off, p1 - off, p1 + off, p0 - off, p1 + off, p0 + off);
      p = t[c];
    }
  }
  gl_Position = vec4(p / u_size * 2.0 - 1.0, 0.0, 1.0);
}`;

const FS = `#version 300 es
precision highp float; precision highp int; precision highp sampler2D;
uniform vec4 u_color;
uniform sampler2D u_atlas;
uniform ivec4 u_pat;       // cell x, cell y, width, height; width 0: solid
uniform int u_ks;          // device pixels per style pixel
uniform int u_dashN;       // dash length in characters; 0: solid
uniform uint u_dash;       // dash bits, character i in bit i
uniform float u_dashLen;   // device pixels per dash character
flat in int v_axis;
out vec4 o;
void main() {
  ivec2 q = ivec2(gl_FragCoord.xy);
  if (u_pat.z > 0) {
    int col = (q.x / u_ks) % u_pat.z, row = u_pat.w - 1 - (q.y / u_ks) % u_pat.w;
    if (texelFetch(u_atlas, ivec2(u_pat.x + col, u_pat.y + row), 0).r < 0.5) discard;
  }
  if (u_dashN > 0) {
    float along = v_axis == 0 ? float(q.x) : float(q.y);
    int i = int(floor(along / u_dashLen)) % u_dashN;
    if (((u_dash >> uint(i)) & 1u) == 0u) discard;
  }
  o = u_color;
}`;

// the plain program for placement boxes and the dimming veil, in world coordinates
const VS_BOX = `#version 300 es
layout(location = 0) in vec2 a_pos;
uniform vec2 u_scale;
void main() { gl_Position = vec4(a_pos * u_scale, 0.0, 1.0); }`;
const FS_BOX = `#version 300 es
precision mediump float;
uniform vec4 u_color;
out vec4 o;
void main() { o = u_color; }`;

const UNIFORMS = ['u_kind', 'u_base', 'u_geo', 'u_k', 'u_size', 'u_w', 'u_color', 'u_atlas', 'u_pat', 'u_ks',
  'u_dashN', 'u_dash', 'u_dashLen'];
const CH = c => [(c >> 16 & 255) / 255, (c >> 8 & 255) / 255, (c & 255) / 255];

export class WebGLRenderer extends Renderer {
  constructor(canvas, overlay) {
    super(canvas, overlay);
    const gl = canvas.getContext('webgl2', {antialias: false, alpha: false, stencil: true, preserveDrawingBuffer: false});
    if (!gl) throw new Error('这个浏览器不支持 WebGL2');
    this.kind = 'webgl2';
    this.gl = gl;
    this.prog = this.program(VS, FS);
    this.u = Object.fromEntries(UNIFORMS.map(n => [n, gl.getUniformLocation(this.prog, n)]));
    this.boxProg = this.program(VS_BOX, FS_BOX);
    this.uBoxScale = gl.getUniformLocation(this.boxProg, 'u_scale');
    this.uBoxColor = gl.getUniformLocation(this.boxProg, 'u_color');
    this.boxBuf = gl.createBuffer();
    this.boxVao = gl.createVertexArray();
    gl.bindVertexArray(this.boxVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.boxBuf);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    gl.bindVertexArray(null);
    this.instBuf = gl.createBuffer();
    this.selInst = gl.createBuffer();
    this.geo = null; this.selGeo = null; this.lineGeo = null; this.atlas = null;
    this.vaos = new Map();     // tris buffer -> {tri, tex} VAOs
    this.ref = 0;
  }

  program(vs, fs) {
    const gl = this.gl, p = gl.createProgram();
    for (const [type, src] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]]) {
      const sh = gl.createShader(type);
      gl.shaderSource(sh, src); gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(sh));
      gl.attachShader(p, sh);
    }
    gl.linkProgram(p);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
    return p;
  }

  // ---- geometry ------------------------------------------------------------------------
  load(scene) {
    this.geo = packGeometry(this.gl, scene.structs);
    this.stats.bytes = this.geo.bytes;
  }

  release() {
    const gl = this.gl;
    freeGeometry(gl, this.geo); this.geo = null;
    for (const v of this.vaos.values()) { gl.deleteVertexArray(v.tri); gl.deleteVertexArray(v.tex); }
    this.vaos.clear();
    this.dropSel(); this.dropLine();
  }

  stylesChanged() {
    const gl = this.gl;
    if (this.atlas) gl.deleteTexture(this.atlas.tex);
    this.atlas = this.res ? patternAtlas(gl, this.res.patterns) : null;
    this.lines = this.res ? this.res.lines.map(d => {
      let bits = 0;
      for (let i = 0; i < d.length; i++) if (d[i] === '*') bits |= 1 << i;
      return {n: d.length, bits: bits >>> 0};
    }) : [];
  }

  dropSel() { if (this.selGeo) { this.dropVaos(this.selGeo); freeGeometry(this.gl, this.selGeo); } this.selGeo = null; }
  dropLine() { if (this.lineGeo) { this.dropVaos(this.lineGeo); freeGeometry(this.gl, this.lineGeo); } this.lineGeo = null; }
  dropVaos(g) {
    const v = this.vaos.get(g.tris);
    if (v) { this.gl.deleteVertexArray(v.tri); this.gl.deleteVertexArray(v.tex); this.vaos.delete(g.tris); }
  }

  highlightChanged(which) {
    const S = this.scene.structs;
    if (which === 'sel') {
      this.dropSel();
      if (this.sel && this.sel.els) this.selGeo = packGeometry(this.gl, S, new Map([[this.sel.si, this.sel.els]]));
    } else {
      this.dropLine();
      if (this.lineHl) this.lineGeo = packGeometry(this.gl, S, this.lineHl.structs);
    }
  }

  // the VAOs of a geometry pack: triangles (attribute 0) and texel kinds (instances only)
  vaosOf(g) {
    let v = this.vaos.get(g.tris);
    if (!v) {
      const gl = this.gl, mk = withPos => {
        const a = gl.createVertexArray();
        gl.bindVertexArray(a);
        if (withPos) {
          gl.bindBuffer(gl.ARRAY_BUFFER, g.tris);
          gl.enableVertexAttribArray(0);
          gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        }
        gl.enableVertexAttribArray(1); gl.vertexAttribDivisor(1, 1);
        gl.enableVertexAttribArray(2); gl.vertexAttribDivisor(2, 1);
        gl.bindVertexArray(null);
        return a;
      };
      v = {tri: mk(true), tex: mk(false)};
      this.vaos.set(g.tris, v);
    }
    return v;
  }

  // ---- drawing ---------------------------------------------------------------------------
  instData(ms, cx, cy, out, at) {
    for (let k = 0; k < ms.length; k++) {
      const m = ms[k], o = at + 6 * k;
      out[o] = m[0]; out[o + 1] = m[1]; out[o + 2] = m[2]; out[o + 3] = m[3];
      out[o + 4] = m[4] - cx; out[o + 5] = m[5] - cy;
    }
  }

  nextRef() {
    const gl = this.gl;
    if (++this.ref > 255) { gl.clearStencil(0); gl.clear(gl.STENCIL_BUFFER_BIT); this.ref = 1; }
    gl.stencilFunc(gl.NOTEQUAL, this.ref, 0xff);
  }

  // Draw `what` ('fill', 'frame', 'cross') of the structure layers `li` of pack `g` for the
  // placements `placed` ([si, first instance, count] in buffer `ibuf`).
  drawStep(g, what, lis, placed, ibuf) {
    const gl = this.gl, u = this.u, v = this.vaosOf(g);
    let calls = 0;
    const bindInst = (vao, first) => {
      gl.bindVertexArray(vao);
      gl.bindBuffer(gl.ARRAY_BUFFER, ibuf);
      gl.vertexAttribPointer(1, 4, gl.FLOAT, false, 24, first * 24);
      gl.vertexAttribPointer(2, 2, gl.FLOAT, false, 24, first * 24 + 16);
    };
    const texDraw = (kind, tex, base, verts, first, n) => {
      gl.uniform1i(u.u_kind, kind); gl.uniform1i(u.u_base, base);
      gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, tex);
      bindInst(v.tex, first);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, verts, n); calls++;
    };
    for (const li of lis) for (const [si, first, n] of placed) {
      const m = g.ranges.get(si), r = m && m.get(li);
      if (!r) continue;
      if (what === 'fill') {
        if (r.nr) texDraw(1, g.rects, r.r0, 6 * r.nr, first, n);
        if (r.nt) {
          gl.uniform1i(u.u_kind, 0);
          bindInst(v.tri, first);
          gl.drawArraysInstanced(gl.TRIANGLES, r.t0, r.nt, n); calls++;
        }
      } else if (what === 'frame') {
        if (r.ns) texDraw(2, g.rects, r.r0, 24 * r.ns, first, n);
        if (r.ne) texDraw(4, g.edges, r.e0, 6 * r.ne, first, n);
      } else if (r.ns) texDraw(3, g.rects, r.r0, 12 * r.ns, first, n);
    }
    return calls;
  }

  setPaint(color, a, pattern, k, dash, dashLen) {
    const gl = this.gl, u = this.u, c = CH(color);
    gl.uniform4f(u.u_color, c[0], c[1], c[2], a);
    if (pattern != null) {
      const P = this.res.patterns[pattern], cell = this.atlas.cells[pattern];
      gl.uniform4i(u.u_pat, cell[0], cell[1], P.w, P.h);
    } else gl.uniform4i(u.u_pat, 0, 0, 0, 0);
    gl.uniform1i(u.u_ks, k);
    if (dash != null) {
      const d = this.lines[dash];
      gl.uniform1i(u.u_dashN, d.n); gl.uniform1ui(u.u_dash, d.bits); gl.uniform1f(u.u_dashLen, dashLen);
    } else gl.uniform1i(u.u_dashN, 0);
  }

  // `clear`: start the frame; false draws on top of what is there (the level drilled into)
  paint(f, clear = true) {
    const gl = this.gl, v = f.v, bg = rgba(f.bg, 1), Wd = this.cv.width, Hd = this.cv.height;
    gl.viewport(0, 0, Wd, Hd);
    if (clear) {
      gl.clearColor(bg[0], bg[1], bg[2], 1); gl.clearStencil(0);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.STENCIL_BUFFER_BIT);
      this.ref = 0;
    }
    if (!this.scene || !this.res) return;
    let total = 0;
    for (const ms of f.inst.values()) total += ms.length;
    const data = new Float32Array(Math.max(1, total) * 6), placed = [];
    let at = 0;
    for (const [si, ms] of f.inst) { this.instData(ms, v.cx, v.cy, data, at * 6); placed.push([si, at, ms.length]); at += ms.length; }
    gl.bindBuffer(gl.ARRAY_BUFFER, this.instBuf);
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.DYNAMIC_DRAW);
    const u = this.u, k = Math.max(1, Math.round(f.dpr));
    gl.useProgram(this.prog);
    gl.uniform1f(u.u_k, v.s * f.dpr);
    gl.uniform2f(u.u_size, Wd, Hd);
    gl.uniform1i(u.u_geo, 0); gl.uniform1i(u.u_atlas, 1);
    gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, this.atlas.tex);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    if (!this.noUnion) gl.enable(gl.STENCIL_TEST);   // noUnion: only for measuring its cost
    gl.stencilOp(gl.KEEP, gl.KEEP, gl.REPLACE);
    const res = this.res, vis = this.entryVis;
    const bgI = (Math.round(bg[0] * 255) << 16) | (Math.round(bg[1] * 255) << 8) | Math.round(bg[2] * 255);
    let calls = 0;
    for (const ps of res.passes) {
      if (!ps.shapes || !vis[ps.entry]) continue;
      const c = passColors(ps, f.tick || 0, bgI), dl = dashPx(ps, k);
      gl.uniform1f(u.u_w, k * Math.max(1, ps.width));
      if (c.fill != null) {
        this.nextRef(); this.setPaint(c.fill, ps.opacity, ps.pattern, k, null, 1);
        calls += this.drawStep(this.geo, 'fill', ps.layers, placed, this.instBuf);
      }
      if (c.frame != null) {
        this.nextRef(); this.setPaint(c.frame, 1, null, k, ps.line, dl);
        calls += this.drawStep(this.geo, 'frame', ps.layers, placed, this.instBuf);
      }
      if (c.cross != null) {
        this.nextRef(); this.setPaint(c.cross, 1, null, k, ps.line, dl);
        calls += this.drawStep(this.geo, 'cross', ps.layers, placed, this.instBuf);
      }
    }
    // highlights: the selection colour over the highlighted elements, every visible layer
    const sel = rgba(f.sel, 1), selC = (Math.round(sel[0] * 255) << 16) | (Math.round(sel[1] * 255) << 8) | Math.round(sel[2] * 255);
    const pick = res.layers.map((l, i) => i).filter(i => this.vis[i] || res.layers[i].entries.some(e => vis[e]));
    const hl = (g, pl, ibuf) => {
      gl.uniform1f(u.u_w, k);
      this.nextRef(); this.setPaint(selC, 0.38, null, k, null, 1);
      calls += this.drawStep(g, 'fill', pick, pl, ibuf);
      this.nextRef(); this.setPaint(selC, 1, null, k, null, 1);
      calls += this.drawStep(g, 'frame', pick, pl, ibuf);
    };
    if (this.lineGeo) hl(this.lineGeo, placed.filter(p => this.lineGeo.ranges.has(p[0])), this.instBuf);
    if (this.selGeo) {
      const one = new Float32Array(6);
      this.instData([this.sel.m], v.cx, v.cy, one, 0);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.selInst);
      gl.bufferData(gl.ARRAY_BUFFER, one, gl.DYNAMIC_DRAW);
      hl(this.selGeo, [[this.sel.si, 0, 1]], this.selInst);
    }
    gl.disable(gl.STENCIL_TEST);
    gl.bindVertexArray(null);
    if (f.boxes.length) this.drawBoxes(f.boxes, f, rgba(f.ink, 1));
    // reading one pixel waits until the GPU has finished, so the frame time covers the GPU work
    gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, this.px || (this.px = new Uint8Array(4)));
    this.stats.calls = calls;
  }

  boxDraw(f, verts, color, mode, first, count) {
    const gl = this.gl, v = f.v;
    gl.useProgram(this.boxProg);
    gl.uniform2f(this.uBoxScale, 2 * v.s / f.W, 2 * v.s / f.H);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    gl.bindVertexArray(this.boxVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.boxBuf);
    if (verts) gl.bufferData(gl.ARRAY_BUFFER, verts, gl.DYNAMIC_DRAW);
    gl.uniform4fv(this.uBoxColor, color);
    gl.drawArrays(mode, first, count);
    gl.bindVertexArray(null);
  }

  // cover what is drawn with the background, mostly opaque
  dim(f) {
    const v = f.v, bg = rgba(f.bg, 1), w = f.W / v.s, h = f.H / v.s;
    this.boxDraw(f, new Float32Array([-w, -h, w, -h, w, h, -w, -h, w, h, -w, h]), [bg[0], bg[1], bg[2], 0.72], this.gl.TRIANGLES, 0, 6);
  }

  // boxes of placements drawn small, in world coordinates: a faint fill, then the outline
  drawBoxes(boxes, f, ink) {
    const v = f.v, n = boxes.length, d = new Float32Array(n * 28);
    let k = 0, g = n * 12;
    for (const b of boxes) {
      const x0 = b[0] - v.cx, y0 = b[1] - v.cy, x1 = b[2] - v.cx, y1 = b[3] - v.cy;
      d.set([x0, y0, x1, y0, x1, y1, x0, y0, x1, y1, x0, y1], k); k += 12;
      d.set([x0, y0, x1, y0, x1, y0, x1, y1, x1, y1, x0, y1, x0, y1, x0, y0], g); g += 16;
    }
    this.boxDraw(f, d, [ink[0], ink[1], ink[2], 0.12], this.gl.TRIANGLES, 0, n * 6);
    this.boxDraw(f, null, [ink[0], ink[1], ink[2], 0.8], this.gl.LINES, n * 6, n * 8);
  }

  // The pixels drawn, RGBA rows top to bottom (for the tests of style-format.md 8).
  readback() {
    const gl = this.gl, w = this.cv.width, h = this.cv.height, px = new Uint8Array(w * h * 4), out = new Uint8Array(w * h * 4);
    gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, px);
    for (let y = 0; y < h; y++) out.set(px.subarray((h - 1 - y) * w * 4, (h - y) * w * 4), y * w * 4);
    return {w, h, rgba: out};
  }
}
