import {Canvas2DRenderer} from './canvas2d.js';

// Double-float translation keeps GPU exact across normal/high zooms; fall back to
// CPU reference rasterizer only when struct-relative float32 coordinates approach
// integer-dbu precision collapse (2^22 dbu) or extreme device-pixel overflow.
export function needsDouble(structs,frame) {
  for (const [si,instances] of frame.inst) {
    const [x,y]=structs[si].anchor??[0,0];
    for (const [a,b,c,d,tx,ty] of instances) {
      const dx=tx+x*a+y*c-frame.v.cx,dy=ty+x*b+y*d-frame.v.cy;
      const span=Math.max(Math.abs(dx),Math.abs(dy));
      // In an overview a large world offset can still be just a few
      // hundred pixels. Below 2^14 device pixels float error is < 1/512 px.
      const pixels=span*frame.v.s*frame.dpr;
      if (!Number.isFinite(pixels) || pixels>=2**31 ||
          (span>=2**22 && pixels>=2**14)) return true;
    }
  }
  return false;
}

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

import {intersectArea} from './progressive.js';
import {layerGroups, residentLayers, projectedRects, coverageChunks, packChunk, masks, tileTransform, widen} from './tiles.js';
import {Renderer} from './renderer.js';
import {rgba} from './palette.js';
import {RingTexture} from './rgba-gl.js';
import {planGeometry, packGeometry, freeGeometry, patternAtlas} from './gpu-geo.js';
import {effectiveObjectFilter, geoFilterSignature} from './display-filter.js';
import {phaseOffset, worldPhase, passColors, dashPx, dimColor, dimAlphaMul, dimModeCode, DEFAULT_DIM_STRENGTH} from '../styles/draw.js';

const VS = `#version 300 es
precision highp float; precision highp int; precision highp sampler2D;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec4 a_m;
layout(location = 2) in vec2 a_t;
layout(location = 3) in vec2 a_tlo;
uniform int u_kind;        // 0 triangles, 1 rectangle fill, 2 rectangle frame, 3 cross, 4 edge frame
uniform int u_base;        // first texel of the structure layer
uniform sampler2D u_geo;
uniform float u_k;         // device pixels per dbu
uniform vec2 u_size;       // device pixels of the canvas
uniform float u_w;         // strip width in device pixels
flat out int v_axis;       // 0: dashes run along x, 1: along y

vec2 dev(vec2 p) {
  vec2 lp = a_m.xy * p.x + a_m.zw * p.y;
  vec2 s = lp + a_t;
  vec2 v = s - lp;
  vec2 err = (lp - (s - v)) + (a_t - v);
  return (s + (err + a_tlo)) * u_k + 0.5 * u_size;
}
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

// A quad may extend beyond its chunk. Read only this chunk's contributing
// samples. Adjacent halos overlap safely under the shared vector stencil.
const VS_COVERAGE = `#version 300 es
precision highp float;
uniform vec2 u_size;
uniform vec4 u_bounds;
void main() {
  vec2 p = mix(u_bounds.xy, u_bounds.zw, vec2(gl_VertexID & 1, gl_VertexID >> 1));
  gl_Position = vec4(p / u_size * 2.0 - 1.0, 0.0, 1.0);
}`;

const FS = `#version 300 es
precision highp float; precision highp int; precision highp sampler2D;
uniform vec4 u_color;
uniform sampler2D u_atlas;
uniform ivec2 u_patOff;
uniform ivec2 u_dashOff;
uniform ivec4 u_pat;       // cell x, cell y, width, height; width 0: solid
uniform int u_ks;          // device pixels per style pixel
uniform int u_dashN;       // dash length in characters; 0: solid
uniform uint u_dash;       // dash bits, character i in bit i
uniform float u_dashLen;   // device pixels per dash character
uniform int u_dim;           // 0 none, 1 darken, 2 grayscale, 3 both
uniform float u_dimStrength; // dimming strength in [0, 1] (default 0.5)
uniform vec3 u_bg;           // canvas background rgb for dimming blend
#ifdef COVERAGE
uniform highp usampler2D u_bits;
uniform vec2 u_origin;
uniform float u_scale;
uniform int u_step, u_extra, u_mask;
int sampleAt(ivec2 p) {
  ivec2 size = textureSize(u_bits,0);
  p = ivec2(floor(vec2(p)/float(u_step)));
  if (any(lessThan(p,ivec2(0))) || any(greaterThanEqual(p,size))) return 0;
  return int(texelFetch(u_bits,p,0).r);
}
bool originAt(ivec2 p) {
  return all(equal(p % u_step,ivec2(0))) && (sampleAt(p) & 32) != 0;
}
int axes(ivec2 p) {
  if (u_mask == 32) {
    for (int i=-3; i<=3; ++i) {
      if (originAt(p+ivec2(i,0)) || originAt(p+ivec2(0,i))) return 1;
    }
    return 0;
  }
  int m = sampleAt(p) & u_mask;
  if (u_mask == 30) {
    for (int i=1; i<=u_extra; ++i) {
      m |= sampleAt(p+ivec2(0,i)) & 2;
      m |= sampleAt(p-ivec2(0,i)) & 4;
      m |= sampleAt(p-ivec2(i,0)) & 8;
      m |= sampleAt(p+ivec2(i,0)) & 16;
    }
  }
  return ((m & 327) != 0 ? 1 : 0) | ((m & 152) != 0 ? 2 : 0);
}
#else
flat in int v_axis;
#endif
bool dashOn(int q) {
  int i = int(floor(float(q) / u_dashLen)) % u_dashN;
  return ((u_dash >> uint(i)) & 1u) != 0u;
}
out vec4 o;
void main() {
  ivec2 q = ivec2(gl_FragCoord.xy);
  if (u_pat.z > 0) {
    ivec2 cell = (q + u_patOff) / u_ks;
    int col = cell.x % u_pat.z, row = u_pat.w - 1 - cell.y % u_pat.w;
    if (texelFetch(u_atlas, ivec2(u_pat.x + col, u_pat.y + row), 0).r < 0.5) discard;
  }
#ifdef COVERAGE
  int axy = axes(ivec2(floor((gl_FragCoord.xy-u_origin)/u_scale)));
  if (axy == 0) discard;
  q += u_dashOff;
  if (u_dashN > 0 && !(((axy & 1) != 0 && dashOn(q.x)) || ((axy & 2) != 0 && dashOn(q.y)))) discard;
#else
  q += u_dashOff;
  if (u_dashN > 0 && !dashOn(v_axis == 0 ? q.x : q.y)) discard;
#endif
  vec3 rgb = u_color.rgb;
  float a = u_color.a;
  float s = clamp(u_dimStrength, 0.0, 1.0);
  if (u_dim != 0 && s > 0.0) {
    if (u_dim == 1) {
      rgb = mix(rgb, u_bg, s);
      a *= 1.0 - 0.625 * s;
    } else if (u_dim == 2) {
      float luma = dot(rgb, vec3(0.299, 0.587, 0.114));
      float desat = min(1.0, s / 0.72);
      vec3 base = mix(rgb, vec3(luma), desat);
      rgb = mix(base, u_bg, (s * 0.25) / 0.72);
      a *= 1.0 - (s * 0.15) / 0.72;
    } else if (u_dim == 3) {
      float luma = dot(rgb, vec3(0.299, 0.587, 0.114));
      float desat = min(1.0, s / 0.72);
      vec3 base = mix(rgb, vec3(luma), desat);
      rgb = mix(base, u_bg, s);
      a *= 1.0 - 0.625 * s;
    }
  }
  o = vec4(rgb, a);
}`;

// the plain program for placement boxes and the dimming veil, in world coordinates
const VS_BOX = `#version 300 es
layout(location = 0) in vec4 a_box;
uniform vec2 u_scale;
void main() {
  vec2 p = vec2(gl_VertexID == 0 || gl_VertexID == 3 ? a_box.x : a_box.z,
                gl_VertexID < 2 ? a_box.y : a_box.w);
  gl_Position = vec4(p * u_scale, 0.0, 1.0);
}`;
const FS_BOX = `#version 300 es
precision mediump float;
uniform vec4 u_color;
out vec4 o;
void main() { o = u_color; }`;

const UNIFORMS = ['u_kind', 'u_base', 'u_geo', 'u_k', 'u_size', 'u_w', 'u_color', 'u_atlas', 'u_pat', 'u_ks',
  'u_patOff', 'u_dashOff', 'u_dashN', 'u_dash', 'u_dashLen', 'u_dim', 'u_dimStrength', 'u_bg'];
const CH = c => [(c >> 16 & 255) / 255, (c >> 8 & 255) / 255, (c & 255) / 255];

export class CoveragePool {
  constructor(gl, limit = 256 * 1024 * 1024) {
    this.gl = gl;
    this.limit = limit;
    this.bytes = 0;
    this.lru = new Map();
    this.layers = new WeakMap();
    this.committed = new Set();
  }

  chunks(blocks) {
    let chunks = this.layers.get(blocks);
    if (!chunks) {
      chunks = blocks.tileParts?.flatMap(part => this.chunks(part)) ?? coverageChunks(blocks);
      this.layers.set(blocks, chunks);
    }
    return chunks;
  }

  drop(chunk) {
    if (!this.lru.delete(chunk)) return;
    this.gl.deleteTexture(chunk.tex);
    chunk.tex = null;
    this.bytes -= chunk.bytes;
  }

  upload(chunk, token = null, painting = false) {
    const gl = this.gl;
    if (chunk.tex) {
      const owner = this.lru.get(chunk);
      this.lru.delete(chunk);
      this.lru.set(chunk,owner);
      return chunk.tex;
    }
    if (!painting && chunk.bytes > this.limit) return null;
    // Prefer hidden/offscreen chunks. If even the visible frame exceeds
    // the pool, stream chunks through it in paint order.
    while (this.bytes + chunk.bytes > this.limit && this.lru.size) {
      let victim;
      for (const [c,owner] of this.lru) {
        if (owner != null) continue; // Pinned until the staging transaction commits or cancels.
        if (!c.visible) { victim = c; break; }
        if (painting && token == null) victim ??= c;
      }
      if (!victim) {
        if (!painting) return null;
        break; // Stream one transient texture without displacing staged chunks.
      }
      if (painting && victim.visible) this.streamed = true;
      this.drop(victim);
    }
    if (painting && this.bytes + chunk.bytes > this.limit) this.streamed = true;
    const tex = gl.createTexture();
    gl.activeTexture(gl.TEXTURE2);
    gl.bindTexture(gl.TEXTURE_2D,tex);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT,1);
    gl.texImage2D(gl.TEXTURE_2D,0,gl.R16UI,chunk.w,chunk.h,0,gl.RED_INTEGER,gl.UNSIGNED_SHORT,packChunk(chunk));
    gl.activeTexture(gl.TEXTURE0);
    chunk.tex = tex;
    this.bytes += chunk.bytes;
    this.lru.set(chunk,token);
    return tex;
  }

  stage(set, token, spareOnly = false) {
    if (set.begin.target !== 'tiles' || this.gl.isContextLost?.()) return false;
    const chunks = this.chunks(set.blocks);
    // Speculative uploads may only use free space, never displace another tile.
    if (spareOnly && chunks.reduce((n,c)=>n+(c.tex ? 0 : c.bytes),this.bytes)>this.limit) return false;
    if (chunks.length === 1) return !!this.upload(chunks[0],token);
    const added = [];
    for (const c of chunks) {
      const resident = !!c.tex;
      if (!this.upload(c,token)) {
        for (const fresh of added) this.drop(fresh);
        return false;
      }
      if (!resident) added.push(c);
    }
    return true;
  }

  commit(layers) {
    const next = new Set();
    for (const blocks of layers) if (blocks) {
      for (const c of this.chunks(blocks)) {
        next.add(c);
        if (c.tex) this.lru.set(c,null);
      }
    }
    for (const c of this.committed) if (!next.has(c)) this.drop(c);
    this.committed = next;
  }

  cancel(token) {
    for (const [c,owner] of this.lru) if (owner === token) this.drop(c);
  }

  clear() {
    for (const c of this.lru.keys()) this.drop(c);
    this.committed.clear();
  }
}

export function isSoftwareWebGL(gl) {
  const software = /swiftshader|llvmpipe|softpipe|software|basic render driver|mesa offscreen|angle.*warp/i;
  try {
    if (software.test(gl.getParameter(gl.RENDERER))) return true;
  } catch { /* Renderer strings can be masked. */ }
  try {
    const info = gl.getExtension('WEBGL_debug_renderer_info');
    return !!info && software.test(gl.getParameter(info.UNMASKED_RENDERER_WEBGL));
  } catch { return false; }
}

export class WebGLRenderer extends Renderer {
  constructor(canvas, overlay) {
    super(canvas, overlay);
    const gl = canvas.getContext('webgl2', {antialias: false, alpha: false, stencil: true, preserveDrawingBuffer: false});
    if (!gl) throw new Error('这个浏览器不支持 WebGL2');
    this.kind = 'webgl2';
    this.gl = gl;
    this.initGL();
    canvas.addEventListener('webglcontextlost', e => {
      e.preventDefault();
      this.pool.clear();
      this.rgbaSurface?.surface?.done.reset();
    });
    canvas.addEventListener('webglcontextrestored', () => {
      this.rgbaSurface = null;
      this.initGL();
      if (this.scene?.rgbaMode) this.onRgbaRestore?.();
      if (this.scene) {
        this.load(this.scene);
        this.pool.commit(residentLayers(this.scene));
        this.stylesChanged();
        this.highlightChanged();
        this.frame();
      }
    });
  }

  ringTexture() { return this.rgbaSurface ??= new RingTexture(this, this.rgbaSurfaceOptions); }

  initGL() {
    const gl = this.gl;
    this.software = isSoftwareWebGL(gl);
    this.panBuffer = this.panSource = null;
    this.pool = new CoveragePool(gl, this.pool?.limit);
    this.coverProg = this.program(VS_COVERAGE, FS.replace('#version 300 es', '#version 300 es\n#define COVERAGE'));
    this.cu = Object.fromEntries([...UNIFORMS,'u_bounds','u_bits','u_origin','u_scale','u_step','u_extra','u_mask']
      .map(n => [n,gl.getUniformLocation(this.coverProg,n)]));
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
    gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 0, 0);
    gl.vertexAttribDivisor(0, 1);
    gl.bindVertexArray(null);
    this.instBuf = gl.createBuffer();
    this.selInst = gl.createBuffer();
    this.geo = null; this.hlGeo = null; this.atlas = null;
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
  prepareGeometry(scene) {
    if (scene.rgbaMode) return null;
    const keep = this.shapeFilterKeep?.(scene) ?? null;
    return planGeometry(this.gl, scene.structs, keep, this.vectorByteLimit ?? null);
  }

  load(scene, plan = null) {
    if (scene.rgbaMode) return;
    const keep = this.shapeFilterKeep?.(scene) ?? null;
    this._geoFilterKey = geoFilterSignature(scene, this.objectFilter);
    this.geo = packGeometry(this.gl, scene.structs, keep, this.vectorByteLimit ?? null, plan);
    this.stats.bytes = this.geo.bytes;
  }

  objectFilterChanged() {
    if (!this.scene || this.scene.rgbaMode) return;
    const nextKey = geoFilterSignature(this.scene, this.objectFilter);
    if (this._geoFilterKey === nextKey) {
      if (this.sel || this.lineHl) this.highlightChanged();
      return;
    }
    this.release();
    this.load(this.scene);
    this.highlightChanged();
  }

  release() {
    const gl = this.gl;
    if (this.panBuffer) {
      gl.deleteFramebuffer(this.panBuffer.fb);
      gl.deleteRenderbuffer(this.panBuffer.color);
      this.panBuffer = this.panSource = null;
    }
    freeGeometry(gl, this.geo); this.geo = null;
    for (const v of this.vaos.values()) { gl.deleteVertexArray(v.tri); gl.deleteVertexArray(v.tex); }
    this.vaos.clear();
    this.dropHighlight();
  }

  stylesChanged() {
    const gl = this.gl;
    if (this.atlas) gl.deleteTexture(this.atlas.tex);
    this.atlas = this.res && !this.scene?.rgbaMode ? patternAtlas(gl, this.res.patterns) : null;
    this.lines = this.res ? this.res.lines.map(d => {
      let bits = 0;
      for (let i = 0; i < d.length; i++) if (d[i] === '*') bits |= 1 << i;
      return {n: d.length, bits: bits >>> 0};
    }) : [];
  }

  dropHighlight() {
    if (this.hlGeo) { this.dropVaos(this.hlGeo); freeGeometry(this.gl, this.hlGeo); }
    this.hlGeo = null;
  }
  dropVaos(g) {
    const v = this.vaos.get(g.tris);
    if (v) { this.gl.deleteVertexArray(v.tri); this.gl.deleteVertexArray(v.tex); this.vaos.delete(g.tris); }
  }

  highlightChanged() {
    this.dropHighlight();
    if (!this.scene || (this.scene.coverage && this.scene.hasVectorContent === false)) return;
    const structs = this.highlightStructMatchers();
    if (structs.size) this.hlGeo = packGeometry(this.gl, this.scene.structs, structs);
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
        gl.enableVertexAttribArray(3); gl.vertexAttribDivisor(3, 1);
        gl.bindVertexArray(null);
        return a;
      };
      v = {tri: mk(true), tex: mk(false)};
      this.vaos.set(g.tris, v);
    }
    return v;
  }

  // ---- drawing ---------------------------------------------------------------------------
  instData(ms, cx, cy, out, at, si) {
    const [x, y] = this.scene.structs[si].anchor || [0, 0];
    for (let k = 0; k < ms.length; k++) {
      const m = ms[k], o = at + 8 * k;
      const tx = m[4] + x * m[0] + y * m[2] - cx;
      const ty = m[5] + x * m[1] + y * m[3] - cy;
      const hx = Math.fround(tx), hy = Math.fround(ty);
      out[o] = m[0]; out[o + 1] = m[1]; out[o + 2] = m[2]; out[o + 3] = m[3];
      out[o + 4] = hx; out[o + 5] = hy; out[o + 6] = tx - hx; out[o + 7] = ty - hy;
    }
  }

  packInstances(instMap, cx, cy, ibuf) {
    let total = 0;
    for (const ms of instMap.values()) total += ms.length;
    const length = Math.max(1, total) * 8;
    if (!this.instDataBuf || this.instDataBuf.length < length)
      this.instDataBuf = new Float32Array(Math.max(length, (this.instDataBuf?.length ?? 0) * 2));
    // bufferData copies the view before the selection pass reuses this storage.
    const data = this.instDataBuf.subarray(0,length), placed = [];
    let at = 0;
    for (const [si, ms] of instMap) {
      this.instData(ms, cx, cy, data, at * 8, si);
      placed.push([si, at, ms.length]);
      at += ms.length;
    }
    const gl = this.gl;
    gl.bindBuffer(gl.ARRAY_BUFFER, ibuf);
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.DYNAMIC_DRAW);
    return placed;
  }

  clearClips(clips, bits, value = 0) {
    const gl = this.gl;
    gl.enable(gl.SCISSOR_TEST);
    gl.clearStencil(value);
    for (const [x,y,right,top] of clips) {
      gl.scissor(x,y,right-x,top-y);
      gl.clear(bits);
    }
    gl.disable(gl.SCISSOR_TEST);
  }

  maskBackdrop(clips, clearColor) {
    const gl = this.gl;
    gl.clearStencil(clips.protected ? 0 : 255);
    gl.clear(gl.STENCIL_BUFFER_BIT);
    if (clips.protected) this.clearClips(clips.protected,gl.STENCIL_BUFFER_BIT,255);
    this.clearClips(clips.completed,gl.STENCIL_BUFFER_BIT | (clearColor ? gl.COLOR_BUFFER_BIT : 0));
  }

  nextRef(clips) {
    const gl = this.gl;
    if (clips) {
      // 255 protects the backdrop. Strict comparison unions duplicates within a pass.
      if (++this.ref > 254) {
        this.maskBackdrop(clips,false);
        this.ref = 1;
      }
      gl.stencilFunc(gl.GREATER, this.ref, 0xff);
      return;
    }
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
      gl.vertexAttribPointer(1, 4, gl.FLOAT, false, 32, first * 32);
      gl.vertexAttribPointer(2, 2, gl.FLOAT, false, 32, first * 32 + 16);
      gl.vertexAttribPointer(3, 2, gl.FLOAT, false, 32, first * 32 + 24);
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

  setPaint(color, a, pattern, k, dash, dashLen, u = this.u) {
    const gl = this.gl, c = CH(color);
    gl.uniform4f(u.u_color, c[0], c[1], c[2], a);
    if (pattern != null) {
      const P = this.res.patterns[pattern], cell = this.atlas.cells[pattern];
      gl.uniform2i(u.u_patOff, ...phaseOffset(this.phase, P.w*k, P.h*k));
      gl.uniform4i(u.u_pat, cell[0], cell[1], P.w, P.h);
    } else gl.uniform4i(u.u_pat, 0, 0, 0, 0);
    gl.uniform1i(u.u_ks, k);
    if (dash != null) {
      const d = this.lines[dash];
      gl.uniform2i(u.u_dashOff, ...phaseOffset(this.phase, d.n*dashLen));
      gl.uniform1i(u.u_dashN, d.n); gl.uniform1ui(u.u_dash, d.bits); gl.uniform1f(u.u_dashLen, dashLen);
    } else gl.uniform1i(u.u_dashN, 0);
  }

  // `clear`: start the frame; false draws on top of what is there (the level drilled into)
  // Use the reference rasterizer when the vertex shader cannot reliably
  // subtract the view origin. Blit the top-down result to the same GL canvas.
  // Mixed frames may still contain tens of thousands of vector placements.
  // Translate the last complete color buffer during the gesture only. On
  // release the normal paint restores exact pattern phase and exposed edges.
  savePan(f) {
    const gl = this.gl, {width:w,height:h} = this.cv;
    if (gl.isContextLost()) return;
    const buf = this.panBuffer ??= {fb:gl.createFramebuffer(),color:gl.createRenderbuffer()};
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,buf.fb);
    if (buf.w !== w || buf.h !== h) {
      gl.bindRenderbuffer(gl.RENDERBUFFER,buf.color);
      gl.renderbufferStorage(gl.RENDERBUFFER,gl.RGBA8,w,h);
      gl.framebufferRenderbuffer(gl.DRAW_FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.RENDERBUFFER,buf.color);
      gl.bindRenderbuffer(gl.RENDERBUFFER,null);
      buf.w=w; buf.h=h;
    }
    gl.blitFramebuffer(0,0,w,h,0,0,w,h,gl.COLOR_BUFFER_BIT,gl.NEAREST);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
    this.panSource = {...f.v,dpr:f.dpr,bg:f.bg,tick:f.tick,state:this.frameState(),frame:this.mixedFrame};
  }

  blitPan(f) {
    const src = this.panSource, gl = this.gl, {width:w,height:h} = this.cv;
    if (!src || src.frame !== this.mixedFrame || !this.matchesState(src.state) || src.bg !== f.bg ||
        src.tick !== f.tick || src.s !== f.v.s || src.dpr !== f.dpr ||
        this.panBuffer.w !== w || this.panBuffer.h !== h || gl.isContextLost()) return false;
    const dx = Math.round((src.cx-f.v.cx)*src.s*f.dpr);
    const dy = Math.round((src.cy-f.v.cy)*src.s*f.dpr);
    if (Math.abs(dx)>=w || Math.abs(dy)>=h) return false;
    if (this.scene.coverage && (this.scene.regions || Array.isArray(f.renderedRects)))
      gl.clearColor(...rgba(f.unrendered,1));
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,this.panBuffer.fb);
    gl.blitFramebuffer(0,0,w,h,dx,dy,w+dx,h+dy,gl.COLOR_BUFFER_BIT,gl.NEAREST);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,null);
    return true;
  }

  blitCpu(cpu) {
    const gl=this.gl,{width:w,height:h}=this.cv;
    const tex=gl.createTexture(),fb=gl.createFramebuffer();
    gl.bindTexture(gl.TEXTURE_2D,tex);
    gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA8,w,h,0,gl.RGBA,gl.UNSIGNED_BYTE,cpu.target.data);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,fb);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,tex,0);
    gl.blitFramebuffer(0,0,w,h,0,h,w,0,gl.COLOR_BUFFER_BIT,gl.NEAREST);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,null);
    gl.deleteFramebuffer(fb);
    gl.deleteTexture(tex);
  }

  preciseFrame(f, dimMode) {
    const cpu=Object.assign(Object.create(Canvas2DRenderer.prototype),{
      cv:this.cv,scene:this.scene,res:this.res,entryVis:this.entryVis,vis:this.vis,sel:this.sel,
      lineHl:this.lineHl,context:this.context,dimSettings:this.dimSettings,objectFilter:this.objectFilter,g:null
    });
    cpu.paint(f,true,dimMode);
    if (this.context) {
      this._precise=cpu;
      return;
    }
    this.blitCpu(cpu);
  }

  prepareCoverage(f, dim, strength, bg) {
    const gl = this.gl, u = this.cu, groups = layerGroups(this.scene);
    const {scale,x,y} = tileTransform(this.scene.tileView,f,this.cv.height);
    gl.useProgram(this.coverProg);
    gl.uniform2f(u.u_size,this.cv.width,this.cv.height);
    gl.uniform1i(u.u_bits,2);
    gl.uniform1i(u.u_atlas,1);
    gl.uniform1f(u.u_scale,scale);
    gl.uniform1i(u.u_dim,dim);
    gl.uniform1f(u.u_dimStrength,strength);
    gl.uniform3f(u.u_bg,bg[0],bg[1],bg[2]);
    gl.useProgram(this.prog);
    const covered = f.coveredByFine?.length ? new Set() : null;
    if (this.previewToken == null || covered) {
      this.pool.streamed = false;
      const halo = Math.max(3,...this.res.passes.map(p=>widen(p.width,Math.max(1,Math.round(f.dpr)))));
      for (const c of this.pool.committed) {
        if (covered && c.step <= 1) continue;
        c.visible = x+(c.x+c.w*c.step+halo)*scale>0 && y+(c.y+c.h*c.step+halo)*scale>0 &&
          x+(c.x-halo)*scale<this.cv.width && y+(c.y-halo)*scale<this.cv.height;
        if (covered && c.visible) {
          // Completed scissors are disjoint, in device pixels. Include the
          // style halo, but only the portion intersecting this framebuffer.
          const rect = [Math.max(0,Math.floor(x+(c.x-halo)*scale)),
            Math.max(0,Math.floor(y+(c.y-halo)*scale)),
            Math.min(this.cv.width,Math.ceil(x+(c.x+c.w*c.step+halo)*scale)),
            Math.min(this.cv.height,Math.ceil(y+(c.y+c.h*c.step+halo)*scale))];
          const area = f.coveredByFine.reduce((sum,clip)=>sum+intersectArea(rect,clip),0);
          if (area === intersectArea(rect,rect)) {
            covered.add(c);
            c.visible = false;
          }
        }
      }
    }
    return {scale,x,y,groups,covered};
  }

  drawCoverage(transform, ps, what, color, alpha, pattern, k, dash, dl) {
    const {scale,x,y,groups} = transform, gl = this.gl, u = this.cu;
    const mask = masks[what];
    let calls = 0;
    for (const layers of groups) for (const li of ps.layers) {
      if (!layers[li]) continue;
      for (const c of this.pool.chunks(layers[li])) {
        if (!(c.mask & mask) || transform.covered?.has(c)) continue;
        const extra = what === 'frame' ? widen(ps.width,k) : what === 'text' ? 3 : 0;
        const ox = x+c.x*scale, oy = y+c.y*scale, pad = extra*scale;
        const right = ox+c.w*c.step*scale+pad, top = oy+c.h*c.step*scale+pad;
        if (right <= 0 || top <= 0 || ox-pad >= this.cv.width || oy-pad >= this.cv.height) continue;
        const clip = transform.bounds;
        if (clip && (right<=clip[0] || top<=clip[1] || ox-pad>=clip[2] || oy-pad>=clip[3])) continue;
        if (clip && !transform.clips.completed.some(([a,b,r,t]) =>
          right>a && top>b && ox-pad<r && oy-pad<t)) continue;
        if (!calls) {
          gl.useProgram(this.coverProg);
          gl.bindVertexArray(null);
          this.setPaint(color,alpha,pattern,k,dash,dl,u);
          gl.uniform1i(u.u_mask,mask);
        }
        const token = this.pool.committed.has(c) ? null : this.previewToken;
        const tex = this.pool.upload(c, token, true);
        c.visible = true;
        gl.activeTexture(gl.TEXTURE2);
        gl.bindTexture(gl.TEXTURE_2D,tex);
        gl.uniform1i(u.u_step,c.step);
        gl.uniform1i(u.u_extra,extra);
        gl.uniform2f(u.u_origin,ox,oy);
        gl.uniform4f(u.u_bounds,ox-pad,oy-pad,right,top);
        gl.drawArrays(gl.TRIANGLE_STRIP,0,4);
        if (this.pool.bytes > this.pool.limit) this.pool.drop(c);
        calls++;
      }
    }
    if (calls) {
      gl.activeTexture(gl.TEXTURE0);
      gl.useProgram(this.prog);
    }
    return calls;
  }

  drawPassesOn(g, placed, ibuf, f, k, bgI, coverage = null, clips = coverage?.clips) {
    const gl = this.gl, u = this.u, res = this.res, vis = this.entryVis;
    this.phase = worldPhase(f.v, this.cv.width, this.cv.height, f.dpr);
    let calls = 0;
    const ef = effectiveObjectFilter(this.scene, this.objectFilter);
    const fShapes = ef.shapes || ef.pins;
    const fText = ef.text;
    for (const ps of res.passes) {
      if (!vis[ps.entry]) continue;
      const c = passColors(ps, f.tick || 0, bgI), dl = dashPx(ps, k);
      const vectorLayers = placed.length && this.scene.replaced
        ? ps.layers.filter(li=>!this.scene.replaced.has(li)) : ps.layers;
      gl.uniform1f(u.u_w, k * Math.max(1, ps.width));
      const draw = (what, color, alpha, pattern, dash) => {
        if (color == null) return;
        this.nextRef(clips);
        if (placed.length && what !== 'vertex' && what !== 'text') {
          this.setPaint(color,alpha,pattern,k,dash,dl);
          calls += this.drawStep(g,what,vectorLayers,placed,ibuf);
        }
        if (coverage) calls += this.drawCoverage(coverage,ps,what,color,alpha,pattern,k,dash,dl);
      };
      if (ps.shapes && fShapes) {
        draw('fill',c.fill,ps.opacity,ps.pattern,null);
        draw('frame',c.frame,1,null,ps.line);
        draw('cross',c.cross,1,null,ps.line);
        if (coverage) draw('vertex',c.frame,1,null,ps.line);
      }
      if (coverage && fText && ps.texts && ps.text.visible !== false) draw('text',c.text,1,null,null);
    }
    return calls;
  }

  paint(f, clear = true, dimMode = undefined) {
    this.panSource = null;
    if (this.gl.isContextLost()) return;
    const gl = this.gl, v = f.v, bg = rgba(f.bg, 1), Wd = this.cv.width, Hd = this.cv.height;
    gl.viewport(0, 0, Wd, Hd);
    if (this.scene?.rgbaMode) {
      const dim = this.sel || this.lineHl ? this.dimModeFor('select') : 0;
      this.ringTexture().draw(f,dim,this.dimStrength());
      return;
    }
    let clips;
    const backdrop = clear && this.scene?.backdrop;
    if (backdrop) {
      if (needsDouble(this.scene.structs,f)) return this.preciseFrame(f, dimMode);
      const old = Object.assign(Object.create(this), {scene:backdrop});
      const prior = this.backdropFrame(f);
      const streaming = this.scene.streamingCoarse;
      if (streaming || f.completedTiles.length) prior.boxes = [];
      const completed = [...projectedRects(this.scene.tileView,{...f,renderedRects:f.completedTiles},Wd,Hd)];
      if (!streaming && backdrop.coarse) prior.coveredByFine = completed;
      old.paint(prior,true,dimMode);
      if (!streaming && !completed.length) return;
      clips = {completed, protected:streaming ? [...this.backdropRects(f,Wd,Hd)] : null};
    } else if (clear) {
      this._precise = null;
      const regional = f.coverage && Array.isArray(f.renderedRects) && this.scene.tileView;
      gl.clearColor(...(regional ? rgba(f.unrendered,1) : bg));
      gl.clearStencil(0);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.STENCIL_BUFFER_BIT);
      if (regional) {
        gl.enable(gl.SCISSOR_TEST);
        gl.clearColor(...bg);
        for (const [x,y,right,top] of projectedRects(this.scene.tileView,f,Wd,Hd)) {
          gl.scissor(x,y,right-x,top-y);
          gl.clear(gl.COLOR_BUFFER_BIT);
        }
        gl.disable(gl.SCISSOR_TEST);
      }
      this.ref = 0;
    } else {
      if (this._precise) {
        const cpu = this._precise;
        this._precise = null;
        cpu.paint(f, false, dimMode);
        this.blitCpu(cpu);
        return;
      }
      gl.clearStencil(0);
      gl.clear(gl.STENCIL_BUFFER_BIT);
      this.ref = 0;
    }
    if (!this.scene || !this.res) return;
    if (!this.atlas) this.stylesChanged();
    if (!this.atlas) return;
    if (clear && needsDouble(this.scene.structs,f)) return this.preciseFrame(f, dimMode);
    const placed = f.inst.size ? this.packInstances(f.inst, v.cx, v.cy, this.instBuf) : [];
    const u = this.u, k = Math.max(1, Math.round(f.dpr));
    gl.useProgram(this.prog);
    gl.uniform1f(u.u_k, v.s * f.dpr);
    gl.uniform2f(u.u_size, Wd, Hd);
    gl.uniform1i(u.u_geo, 0); gl.uniform1i(u.u_atlas, 1);
    gl.uniform3f(u.u_bg, bg[0], bg[1], bg[2]);
    gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, this.atlas.tex);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    if (clips || !this.noUnion) gl.enable(gl.STENCIL_TEST);   // noUnion: only for measuring its cost
    gl.stencilOp(gl.KEEP, gl.KEEP, gl.REPLACE);
    const res = this.res;
    const bgI = (Math.round(bg[0] * 255) << 16) | (Math.round(bg[1] * 255) << 8) | Math.round(bg[2] * 255);
    const activePass = this.context ? !clear : clear;
    const hasHighlight = activePass && this.hasHighlight();
    const effectiveDim = dimMode !== undefined
      ? dimModeCode(dimMode)
      : (this.context && clear ? this.dimModeFor('inPlace') : (hasHighlight ? this.dimModeFor('select') : 0));
    // Unified O(1) dimming via u_dim & u_dimStrength, then vivid highlights on top.
    const strength = this.dimStrength();
    gl.uniform1i(u.u_dim, effectiveDim);
    gl.uniform1f(u.u_dimStrength, strength);
    const coverage = f.coverage ? this.prepareCoverage(f,effectiveDim,strength,bg) : null;
    if (clips) {
      gl.clearColor(...bg);
      this.maskBackdrop(clips,true);
      this.ref = 0;
      coverage.clips = clips;
      if (!clips.protected) coverage.bounds = clips.completed.reduce(([a,b,r,t],[x,y,X,Y]) =>
        [Math.min(a,x),Math.min(b,y),Math.max(r,X),Math.max(t,Y)]);
    }
    let calls = this.drawPassesOn(this.geo, placed, this.instBuf, f, k, bgI, coverage);
    gl.uniform1i(u.u_dim, 0);
    const sel = rgba(f.sel, 1), selC = (Math.round(sel[0] * 255) << 16) | (Math.round(sel[1] * 255) << 8) | Math.round(sel[2] * 255);
    const efHl = effectiveObjectFilter(this.scene, this.objectFilter);
    const fShapesHl = efHl.shapes || efHl.pins;
    if (activePass && fShapesHl && this.hlGeo) {
      const pick = res.layers.map((l, i) => i).filter(i => this.vis[i]);
      const elemInst = new Map();
      for (const [si, , ms] of this.highlightElements(f)) {
        if (!this.hlGeo.ranges.has(si)) continue;
        let a = elemInst.get(si);
        if (!a) elemInst.set(si, a = []);
        a.push(...ms);
      }
      if (elemInst.size) {
        const hpl = this.packInstances(elemInst, v.cx, v.cy, this.selInst);
        calls += this.drawPassesOn(this.hlGeo, hpl, this.selInst, f, k, bgI, null, clips);
        gl.uniform1f(u.u_w, k * 2);
        this.nextRef(clips); this.setPaint(selC, 0.16, null, k, null, 1);
        calls += this.drawStep(this.hlGeo, 'fill', pick, hpl, this.selInst);
        this.nextRef(clips); this.setPaint(selC, 1, null, k, null, 1);
        calls += this.drawStep(this.hlGeo, 'frame', pick, hpl, this.selInst);
      }
    }
    if (activePass && f.hlInst?.size) {
      // Reuse already-uploaded this.geo for highlighted cell/placement instances (zero geometry re-upload).
      const ipl = this.packInstances(f.hlInst, v.cx, v.cy, this.selInst);
      calls += this.drawPassesOn(this.geo, ipl, this.selInst, f, k, bgI, null, clips);
    }
    gl.disable(gl.STENCIL_TEST);
    gl.bindVertexArray(null);
    if (f.boxes.length) this.drawBoxes(f.boxes, f, rgba(f.ink, 1), effectiveDim, strength);
    this.stats.calls = calls;
  }

  boxDraw(f, verts, color, mode, count) {
    const gl = this.gl, v = f.v;
    gl.useProgram(this.boxProg);
    gl.uniform2f(this.uBoxScale, 2 * v.s / f.W, 2 * v.s / f.H);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    gl.bindVertexArray(this.boxVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.boxBuf);
    if (verts) gl.bufferData(gl.ARRAY_BUFFER, verts, gl.DYNAMIC_DRAW);
    gl.uniform4fv(this.uBoxColor, color);
    gl.drawArraysInstanced(mode, 0, 4, count);
    gl.bindVertexArray(null);
  }

  // Unified dimming runs directly in paint() via u_dim; dim() is retained as a no-op hook.
  dim() {}

  // boxes of placements drawn small, in world coordinates: a faint fill, then the outline
  drawBoxes(boxes, f, ink, dimMode = 0, dimStrength = DEFAULT_DIM_STRENGTH) {
    const v = f.v, n = boxes.length;
    if (!this.boxData || this.boxData.length < 4*n) this.boxData = new Float32Array(4*n);
    const d = this.boxData.subarray(0,4*n);
    let i = 0;
    for (const b of boxes) {
      d[i++] = b[0]-v.cx; d[i++] = b[1]-v.cy;
      d[i++] = b[2]-v.cx; d[i++] = b[3]-v.cy;
    }
    const dm = dimModeCode(dimMode);
    const bg = rgba(f.bg, 1);
    const bgI = (Math.round(bg[0] * 255) << 16) | (Math.round(bg[1] * 255) << 8) | Math.round(bg[2] * 255);
    const inkI = (Math.round(ink[0] * 255) << 16) | (Math.round(ink[1] * 255) << 8) | Math.round(ink[2] * 255);
    const col = CH(dimColor(inkI, bgI, dm, dimStrength));
    const aMul = dimAlphaMul(dm, dimStrength);
    this.boxDraw(f, d, [col[0], col[1], col[2], 0.12 * aMul], this.gl.TRIANGLE_FAN, n);
    this.boxDraw(f, null, [col[0], col[1], col[2], 0.8 * aMul], this.gl.LINE_LOOP, n);
  }

  // The pixels drawn, RGBA rows top to bottom (for the tests of style-format.md 8).
  readback() {
    const gl = this.gl, w = this.cv.width, h = this.cv.height, px = new Uint8Array(w * h * 4), out = new Uint8Array(w * h * 4);
    gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, px);
    for (let y = 0; y < h; y++) out.set(px.subarray((h - 1 - y) * w * 4, (h - y) * w * 4), y * w * 4);
    return {w, h, rgba: out};
  }
}
