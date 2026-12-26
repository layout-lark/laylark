// Scene geometry packed for the WebGL2 backend, once per scene (and once per highlight):
//
//   rects  one RGBA32F texel per rectangle (x0, y0, x1, y1), the structure layer's whole-
//          element rectangles first (they get frames and crosses, style-format.md 8.4, 8.6)
//   edges  one RGBA32F texel per outline edge (x0, y0, x1, y1), inside on the left
//   tris   a vertex buffer, two floats per vertex
//
// all in the structures' own coordinates, with a range per (structure, scene layer). The
// shader expands rectangles and edges into quads by gl_VertexID, so a rectangle costs 16
// bytes for its fill, frame and cross together (the old backend stored 112).

import {singles} from '../styles/draw.js';

const TEX_W = 4096;

function texture(gl, data, n) {
  const w = Math.min(TEX_W, Math.max(1, n)), h = Math.max(1, Math.ceil(n / TEX_W));
  const t = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, t);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA32F, w, h, 0, gl.RGBA, gl.FLOAT, data);
  return t;
}

// Check the entire upload while the previous scene and GPU resources are still live.
export function planGeometry(gl, structs, keep = null, maxBytes = null) {
  let nr = 0, ne = 0, nt = 0;
  const list = [];
  structs.forEach((s, si) => {
    const els = keep ? keep.get(si) : null;
    if (keep && !els) return;
    for (const l of s.layers) {
      function count(coords, stride, ids) {
        const n = (coords?.length ?? 0) / stride;
        if (!els) return n;
        let kept = 0;
        for (let i = 0; i < n; i++) if (els.has(ids[i])) kept++;
        return kept;
      }
      const r = count(l.rectsArr, 4, l.rectElArr), e = count(l.edgesArr, 4, l.edgeElArr);
      const t = count(l.trisArr, 6, l.triElArr);
      if (r || e || t) { list.push([si, l, els, r, e, t]); nr += r; ne += e; nt += t; }
    }
  });
  const maxTex = (typeof gl.getParameter === 'function' ? gl.getParameter(gl.MAX_TEXTURE_SIZE) : 0) || 16384;
  const rectRows = Math.ceil(Math.max(1, nr) / TEX_W), edgeRows = Math.ceil(Math.max(1, ne) / TEX_W);
  const bytes = 16 * (nr + ne) + 24 * nt;
  if (rectRows > maxTex || edgeRows > maxTex || Math.min(TEX_W, Math.max(nr, ne)) > maxTex)
    throw Object.assign(Error('Vector geometry exceeds WebGL MAX_TEXTURE_SIZE'),
      {code:'VECTOR_LIMIT', reason:'texture_size', maxTex, rectRows, edgeRows});
  if (maxBytes != null && bytes > maxBytes)
    throw Object.assign(Error('Vector geometry exceeds GPU memory budget'),
      {code:'VECTOR_LIMIT', reason:'gpu_bytes', bytes, maxBytes});
  return {list, nr, ne, nt, rectRows, edgeRows, bytes};
}

// Pack `structs` (all, or only structures in `keep`: Map(si -> Set(element))) for `gl`.
// Returns {rects, edges, tris, ranges: Map(si -> Map(layer -> range)), bytes}, a range being
// {r0, nr, ns (whole-element rectangles), e0, ne, t0, nt (vertices)}.
export function packGeometry(gl, structs, keep = null, maxBytes = null, plan = null) {
  const {list, nr, ne, nt, rectRows, edgeRows, bytes} = plan ?? planGeometry(gl, structs, keep, maxBytes);
  // Pad only the last row in place instead of copying both textures at upload.
  const rd = new Float32Array(Math.min(TEX_W, Math.max(1, nr)) * rectRows * 4);
  const ed = new Float32Array(Math.min(TEX_W, Math.max(1, ne)) * edgeRows * 4);
  const td = new Float32Array(nt * 6);
  const ranges = new Map();
  let ro = 0, eo = 0, to = 0;
  for (const [si, l, els] of list) {
    const ok = (arr, i) => !els || els.has(arr[i]);
    const R = l.rectsArr, E = l.edgesArr, T = l.trisArr, single = singles(l);
    const anchor = structs[si].anchor || [0, 0];
    function relative(dst, offset, src, start, count) {
      for (let j=0; j<count; j++) dst[offset+j] = src[start+j] - anchor[j%2];
    }
    const g = {r0: ro, nr: 0, ns: 0, e0: eo, ne: 0, t0: to / 2, nt: 0};
    if (R) for (const want of [1, 0]) {               // whole-element rectangles first
      for (let i = 0; i < R.length / 4; i++) {
        if (single[i] !== want || !ok(l.rectElArr, i)) continue;
        relative(rd, 4 * ro++, R, 4 * i, 4);
        g.nr++; if (want) g.ns++;
      }
    }
    if (E) for (let i = 0; i < E.length / 4; i++) if (ok(l.edgeElArr, i)) { relative(ed, 4 * eo++, E, 4 * i, 4); g.ne++; }
    if (T) for (let i = 0; i < T.length / 6; i++) if (ok(l.triElArr, i)) { relative(td, to, T, 6 * i, 6); to += 6; g.nt += 3; }
    if (!ranges.has(si)) ranges.set(si, new Map());
    ranges.get(si).set(l.l, g);
  }
  const tris = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, tris);
  gl.bufferData(gl.ARRAY_BUFFER, td.length ? td : new Float32Array(2), gl.STATIC_DRAW);
  return {rects: texture(gl, rd, nr), edges: texture(gl, ed, ne), tris, ranges, bytes};
}

export function freeGeometry(gl, p) {
  if (!p) return;
  gl.deleteTexture(p.rects); gl.deleteTexture(p.edges); gl.deleteBuffer(p.tris);
}

// The pattern atlas: every pattern of the resolved styles in one R8 texture, each in a cell
// of 64 x 64 texels, row 0 of the bitmap at the cell's top. Returns {tex, cells: [[x, y]]}.
export function patternAtlas(gl, patterns) {
  const n = Math.max(1, patterns.length), per = 32, cols = Math.min(per, n), rows = Math.ceil(n / per);
  const W = cols * 64, H = rows * 64, data = new Uint8Array(W * H), cells = [];
  patterns.forEach((p, i) => {
    const cx = (i % per) * 64, cy = Math.floor(i / per) * 64;
    cells.push([cx, cy]);
    p.rows.forEach((r, y) => { for (let x = 0; x < r.length; x++) if (r[x] === '*') data[(cy + y) * W + cx + x] = 255; });
  });
  const tex = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, tex);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8, W, H, 0, gl.RED, gl.UNSIGNED_BYTE, data);
  return {tex, cells, bytes: W * H};
}
