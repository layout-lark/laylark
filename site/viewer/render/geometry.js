// The renderer's geometry, without the DOM or a GPU, so that it can be tested alone (node
// --test viewer/tests): placement matrices, boxes, the visible rows and columns of an AREF,
// the walk over the visible placements with its level of detail, the pieces of a layer,
// and picking.
//
// A matrix is [a, b, c, d, tx, ty]: (x, y) -> (a x + c y + tx, b x + d y + ty), in dbu.

export const IDENT = [1, 0, 0, 1, 0, 0];

export const mul = (p, q) => [p[0] * q[0] + p[2] * q[1], p[1] * q[0] + p[3] * q[1],
  p[0] * q[2] + p[2] * q[3], p[1] * q[2] + p[3] * q[3],
  p[0] * q[4] + p[2] * q[5] + p[4], p[1] * q[4] + p[3] * q[5] + p[5]];

export const apply = (m, x, y) => [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];

export function inverse(m) {
  const det = m[0] * m[3] - m[1] * m[2];
  const a = m[3] / det, b = -m[1] / det, c = -m[2] / det, d = m[0] / det;
  return [a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])];
}

// the box of box `b` placed by `m`
export function xbox(m, b) {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const [x, y] of [[b[0], b[1]], [b[2], b[1]], [b[0], b[3]], [b[2], b[3]]]) {
    const px = m[0] * x + m[2] * y + m[4], py = m[1] * x + m[3] * y + m[5];
    if (px < x0) x0 = px; if (px > x1) x1 = px;
    if (py < y0) y0 = py; if (py > y1) y1 = py;
  }
  return [x0, y0, x1, y1];
}

export const overlap = (a, b) => a[2] >= b[0] && a[0] <= b[2] && a[3] >= b[1] && a[1] <= b[3];
export const scaleOf = m => Math.sqrt(Math.abs(m[0] * m[3] - m[1] * m[2]));

// Full geometry envelope of a structure for culling, LOD, AREF ranges, picking and fit:
// never uses a smaller declared set_bbox() box, so shapes overhanging set_bbox stay visible.
export const geomBox = s => (s && (s.geom_bbox || s.bbox)) || null;

// Placements smaller than this on screen (CSS px) are drawn as their box; the threshold
// grows with the structure's flattened element count (S4: about 32 px for dense cells).
export const lodPx = s => Math.min(32, 3 + Math.sqrt(s.flat || 0));
export const MAX_INST = 200000;   // placements walked per frame before falling back to boxes
export const MAX_ELEMENT_BOXES = 20000;

// the parent-space box of a whole AREF whose element has box `cb`
export function arrayBox(r, cb) {
  const e = xbox(r.m, cb), fc = r.cols - 1, fr = r.rows - 1;
  const xs = [0, fc * r.dc[0], fr * r.dr[0], fc * r.dc[0] + fr * r.dr[0]];
  const ys = [0, fc * r.dc[1], fr * r.dr[1], fc * r.dc[1] + fr * r.dr[1]];
  return [e[0] + Math.min(...xs), e[1] + Math.min(...ys), e[2] + Math.max(...xs), e[3] + Math.max(...ys)];
}

// Columns i0..i1 and rows j0..j1 of an AREF whose element can meet `area` (world), given the
// inverse `mi` of the parent's placement and the element's box `cb`. Conservative (exact for
// an axis-aligned lattice); clamped to the array; empty when i0 > i1 or j0 > j1.
const EPS = 1e-9;
export function latticeRange(r, mi, area, cb) {
  const vp = xbox(mi, area), eb = xbox(r.m, cb);
  const q = [vp[0] - eb[2], vp[1] - eb[3], vp[2] - eb[0], vp[3] - eb[1]];
  const [dcx, dcy] = r.dc, [drx, dry] = r.dr, det = dcx * dry - drx * dcy;
  let i0 = 0, i1 = r.cols - 1, j0 = 0, j1 = r.rows - 1;
  const corners = [[q[0], q[1]], [q[2], q[1]], [q[0], q[3]], [q[2], q[3]]];
  if (Math.abs(det) > 1e-12) {
    const is = [], js = [];
    for (const [x, y] of corners) { is.push((x * dry - y * drx) / det); js.push((dcx * y - dcy * x) / det); }
    i0 = Math.max(i0, Math.ceil(Math.min(...is) - EPS)); i1 = Math.min(i1, Math.floor(Math.max(...is) + EPS));
    j0 = Math.max(j0, Math.ceil(Math.min(...js) - EPS)); j1 = Math.min(j1, Math.floor(Math.max(...js) + EPS));
  } else {
    const along = (dx, dy, n) => {           // a one-dimensional array along (dx, dy)
      const l2 = dx * dx + dy * dy;
      if (!l2) return [0, n - 1];
      const ts = corners.map(([x, y]) => (x * dx + y * dy) / l2);
      return [Math.max(0, Math.ceil(Math.min(...ts) - EPS)), Math.min(n - 1, Math.floor(Math.max(...ts) + EPS))];
    };
    if (r.rows === 1) [i0, i1] = along(dcx, dcy, r.cols);
    if (r.cols === 1) [j0, j1] = along(drx, dry, r.rows);
  }
  return [i0, i1, j0, j1];
}

// Walk the placements of `roots` (structure indices) that meet `area` (world box), at
// `scale` CSS px per dbu. cb.inst(si, m, path, px) for a placement drawn in full; cb.box(
// worldBox, si, m, path) for one drawn as its box; cb.ref(r, worldBox), when given, for
// every reference met (an AREF once, with its whole box). Paths ([{si}, {si, ri, i?, j?,
// array?}...]) are built only when `withPath`. The roots are always drawn in full, placed by
// `base` (a structure drilled into in place: its matrix, and `basePath` its path).
export function walk(structs, roots, scale, area, cb, withPath, maxInst = MAX_INST, base = IDENT, basePath = null) {
  let budget = maxInst;
  const visit = (si, m, depth, path) => {
    const s = structs[si], sb = geomBox(s);
    if (!sb) return;
    const wb = xbox(m, sb);
    if (!overlap(wb, area)) return;
    const px = Math.max(wb[2] - wb[0], wb[3] - wb[1]) * scale;
    if (depth > 0 && (px < lodPx(s) || budget <= 0)) { cb.box(wb, si, m, path); return; }
    budget--;
    cb.inst(si, m, path, px);
    for (let ri = 0; ri < s.refs.length; ri++) {
      const r = s.refs[ri], c = r.s >= 0 ? structs[r.s] : null, cb0 = geomBox(c);
      if (!cb0) continue;
      if (!r.cols) {
        const mm = mul(m, r.m);
        if (cb.ref) cb.ref(r, xbox(mm, cb0));
        visit(r.s, mm, depth + 1, withPath ? path.concat([{si, ri}]) : null);
        continue;
      }
      if (!r.abox) r.abox = arrayBox(r, cb0);
      const ab = xbox(m, r.abox);
      if (!overlap(ab, area)) continue;
      if (cb.ref) cb.ref(r, ab);
      const eb = xbox(mul(m, r.m), cb0), epx = Math.max(eb[2] - eb[0], eb[3] - eb[1]) * scale;
      const [i0, i1, j0, j1] = latticeRange(r, inverse(m), area, cb0);
      const nvis = Math.max(0, i1 - i0 + 1) * Math.max(0, j1 - j0 + 1);
      if (epx < lodPx(c) || budget <= 0) {
        // elements too small to draw: each visible element as its box while they are still a
        // couple of pixels and not too many, else the whole array as one box
        if (epx >= 2 && nvis <= MAX_ELEMENT_BOXES && budget > 0) {
          const ebox = xbox(r.m, cb0);
          for (let j = j0; j <= j1; j++) for (let i = i0; i <= i1; i++) {
            const tx = i * r.dc[0] + j * r.dr[0], ty = i * r.dc[1] + j * r.dr[1];
            cb.box(xbox(m, [ebox[0] + tx, ebox[1] + ty, ebox[2] + tx, ebox[3] + ty]), r.s, null,
              withPath ? path.concat([{si, ri, i, j}]) : null);
          }
          budget -= nvis;
        } else cb.box(ab, r.s, null, withPath ? path.concat([{si, ri, array: true}]) : null);
        continue;
      }
      for (let j = j0; j <= j1 && budget > 0; j++) {
        for (let i = i0; i <= i1 && budget > 0; i++) {
          const rm = r.m;
          const mm = mul(m, [rm[0], rm[1], rm[2], rm[3],
            rm[4] + i * r.dc[0] + j * r.dr[0], rm[5] + i * r.dc[1] + j * r.dr[1]]);
          visit(r.s, mm, depth + 1, withPath ? path.concat([{si, ri, i, j}]) : null);
        }
      }
    }
  };
  for (const r of roots) visit(r, base, 0, withPath ? (basePath || [{si: r}]) : null);
}

// The placement matrix at the end of a path from walk().
export function pathMatrix(structs, path) {
  let m = IDENT;
  for (const seg of path) {
    if (seg.ri == null) continue;
    const r = structs[seg.si].refs[seg.ri], i = seg.i || 0, j = seg.j || 0;
    const rm = r.m, dc = r.dc || [0, 0], dr = r.dr || [0, 0];
    m = mul(m, [rm[0], rm[1], rm[2], rm[3], rm[4] + i * dc[0] + j * dr[0], rm[5] + i * dc[1] + j * dr[1]]);
  }
  return m;
}

// Fill triangles and outline segments of one layer entry of a structure, in the structure's
// coordinates, as flat [x, y, ...] arrays; with `keep` (a Set), only those elements' pieces.
export function pieces(l, keep) {
  const R = l.rectsArr, RE = l.rectElArr, T = l.trisArr, TE = l.triElArr, E = l.edgesArr, EE = l.edgeElArr;
  const nr = R ? R.length / 4 : 0, nt = T ? T.length / 6 : 0, ne = E ? E.length / 4 : 0;
  const ok = (arr, i) => !keep || keep.has(arr[i]);
  let cr = 0, ct = 0, ce = 0;
  for (let i = 0; i < nr; i++) if (ok(RE, i)) cr++;
  for (let i = 0; i < nt; i++) if (ok(TE, i)) ct++;
  for (let i = 0; i < ne; i++) if (ok(EE, i)) ce++;
  const fill = new Float32Array(cr * 12 + ct * 6), line = new Float32Array(cr * 16 + ce * 4);
  let f = 0, g = 0;
  for (let i = 0; i < nr; i++) {
    if (!ok(RE, i)) continue;
    const x0 = R[4 * i], y0 = R[4 * i + 1], x1 = R[4 * i + 2], y1 = R[4 * i + 3];
    fill[f++] = x0; fill[f++] = y0; fill[f++] = x1; fill[f++] = y0; fill[f++] = x1; fill[f++] = y1;
    fill[f++] = x0; fill[f++] = y0; fill[f++] = x1; fill[f++] = y1; fill[f++] = x0; fill[f++] = y1;
    line[g++] = x0; line[g++] = y0; line[g++] = x1; line[g++] = y0;
    line[g++] = x1; line[g++] = y0; line[g++] = x1; line[g++] = y1;
    line[g++] = x1; line[g++] = y1; line[g++] = x0; line[g++] = y1;
    line[g++] = x0; line[g++] = y1; line[g++] = x0; line[g++] = y0;
  }
  for (let i = 0; i < nt; i++) {
    if (!ok(TE, i)) continue;
    for (let k = 0; k < 6; k++) fill[f++] = T[6 * i + k];
  }
  for (let i = 0; i < ne; i++) {
    if (!ok(EE, i)) continue;
    for (let k = 0; k < 4; k++) line[g++] = E[4 * i + k];
  }
  return {fill, line};
}

export function inTri(t, k, x, y) {
  const ax = t[k], ay = t[k + 1], bx = t[k + 2], by = t[k + 3], cx = t[k + 4], cy = t[k + 5];
  const d1 = (x - bx) * (ay - by) - (ax - bx) * (y - by);
  const d2 = (x - cx) * (by - cy) - (bx - cx) * (y - cy);
  const d3 = (x - ax) * (cy - ay) - (cx - ax) * (y - ay);
  return !((d1 < 0 || d2 < 0 || d3 < 0) && (d1 > 0 || d2 > 0 || d3 > 0));
}

export function segDist(px, py, ax, ay, bx, by) {
  const dx = bx - ax, dy = by - ay, l = dx * dx + dy * dy;
  const t = l ? Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / l)) : 0;
  return Math.hypot(px - ax - t * dx, py - ay - t * dy);
}

// The shapes and texts of structure `s` placed by `m` at world point (px, py), into `hits`.
function shapeHits(s, si, m, path, vis, px, py, tol, scale, tolPx, hits) {
  const mi = inverse(m), [lx, ly] = apply(mi, px, py), k = scaleOf(m), lt = tol / k;
  for (const l of s.layers) {
    if (!vis[l.l]) continue;
    const found = new Map(), R = l.rectsArr, T = l.trisArr, E = l.edgesArr;
    const add = (el, a) => { if (!found.has(el) || found.get(el) > a) found.set(el, a); };
    if (R) for (let i = 0; i < R.length; i += 4)
      if (lx >= R[i] - lt && lx <= R[i + 2] + lt && ly >= R[i + 1] - lt && ly <= R[i + 3] + lt)
        add(l.rectElArr[i / 4], (R[i + 2] - R[i]) * (R[i + 3] - R[i + 1]));
    if (T) for (let i = 0; i < T.length; i += 6) if (inTri(T, i, lx, ly))
      add(l.triElArr[i / 6], Math.abs((T[i + 2] - T[i]) * (T[i + 5] - T[i + 1]) - (T[i + 4] - T[i]) * (T[i + 3] - T[i + 1])) / 2);
    if (E) for (let i = 0; i < E.length; i += 4)
      if (segDist(lx, ly, E[i], E[i + 1], E[i + 2], E[i + 3]) <= lt) add(l.edgeElArr[i / 4], Infinity);
    for (const [el, a] of found) hits.push({kind: 'el', si, el, li: l.l, m, path, area: a * k * k});
  }
  for (const t of s.texts) {
    if (!vis[t[0]]) continue;
    const p = apply(m, t[1], t[2]);
    if (Math.hypot((p[0] - px) * scale, (p[1] - py) * scale) <= 2 * tolPx)
      hits.push({kind: 'text', si, el: t[4], li: t[0], m, path, x: t[1], y: t[2]});
  }
}

// Texts first, then shapes and instances from the smallest up (a pin before the boundary it
// sits in), then placements drawn as boxes; ties go to the layer drawn later.
function rankHits(hits) {
  const rank = h => h.kind === 'text' ? -1 : h.kind === 'box' ? Infinity : h.area;
  hits.sort((a, b) => rank(a) - rank(b) || (b.li || 0) - (a.li || 0));
  return hits;
}

// Everything at world point (px, py) within `tolPx` CSS px, topmost first, through the whole
// hierarchy ("deep" selection): {kind: 'el' | 'text' | 'box', si, el, li, m, path}. A
// placement drawn as its box is hit as a whole ('box'). `base` and `basePath` place the
// roots (a structure drilled into in place).
export function pick(structs, roots, scale, vis, px, py, tolPx = 4, base = IDENT, basePath = null) {
  const tol = tolPx / scale, area = [px - tol, py - tol, px + tol, py + tol], hits = [];
  walk(structs, roots, scale, area, {
    inst: (si, m, path) => shapeHits(structs[si], si, m, path, vis, px, py, tol, scale, tolPx, hits),
    box: (wb, si, m, path) => hits.push({kind: 'box', si, m, path, wb}),
  }, true, MAX_INST, base, basePath);
  return rankHits(hits);
}

// The world box of reference `ri` of structure `si` placed by `m`: the whole array for an
// AREF, or with `i`, `j` the one element.
export function refBox(structs, si, ri, m, i = null, j = null) {
  const r = structs[si].refs[ri], cb = geomBox(structs[r.s]);
  if (!cb) return null;
  if (!r.cols) return xbox(mul(m, r.m), cb);
  if (i == null) { if (!r.abox) r.abox = arrayBox(r, cb); return xbox(m, r.abox); }
  const e = xbox(r.m, cb), tx = i * r.dc[0] + j * r.dr[0], ty = i * r.dc[1] + j * r.dr[1];
  return xbox(m, [e[0] + tx, e[1] + ty, e[2] + tx, e[3] + ty]);
}

// What is at world point (px, py) in the level shown ("level" selection): only structure
// `si`'s own shapes and texts, and its direct placements, each placement as a whole:
// {kind: 'inst', si (the level), ri, i, j (the element of an AREF under the point), wb (the
// whole placement's box), path (ending with the placement), area}. `m` and `path` place
// the level.
export function pickLevel(structs, si, m, path, scale, vis, px, py, tolPx = 4) {
  const tol = tolPx / scale, hits = [], s = structs[si];
  shapeHits(s, si, m, path, vis, px, py, tol, scale, tolPx, hits);
  const mi = inverse(m), [lx, ly] = apply(mi, px, py), lt = tol / scaleOf(m);
  const near = b => b && px >= b[0] - tol && px <= b[2] + tol && py >= b[1] - tol && py <= b[3] + tol;
  s.refs.forEach((r, ri) => {
    const wb = refBox(structs, si, ri, m);
    if (!near(wb)) return;
    let i = null, j = null;
    if (r.cols) {
      const cb = geomBox(structs[r.s]);
      const [i0, i1, j0, j1] = latticeRange(r, IDENT, [lx - lt, ly - lt, lx + lt, ly + lt], cb);
      if (i0 > i1 || j0 > j1) return;            // between the elements of the array
      i = i0; j = j0;
    }
    const eb = r.cols ? refBox(structs, si, ri, m, i, j) : wb;
    hits.push({kind: 'inst', si, ri, i, j, wb, eb: r.cols ? eb : null, m, path: path.concat([r.cols ? {si, ri, i, j} : {si, ri}]),
      area: (eb[2] - eb[0]) * (eb[3] - eb[1])});
  });
  return rankHits(hits);
}

// The view {cx, cy, s} that shows the screen rectangle (x0, y0)-(x1, y1) of a W x H canvas
// in view `v`; null for a rectangle under 5 px on a side.
export function viewForBox(v, W, H, x0, y0, x1, y1) {
  const w = Math.abs(x1 - x0), h = Math.abs(y1 - y0);
  if (w < 5 || h < 5) return null;
  const cxs = (x0 + x1) / 2, cys = (y0 + y1) / 2;
  return {cx: v.cx + (cxs - W / 2) / v.s, cy: v.cy + (H / 2 - cys) / v.s, s: v.s * Math.min(W / w, H / h)};
}

// The elements of each structure and the references made by the sources in `srcs` (a Set):
// {structs: Map(si -> Set(element)), refs: Set(source), elements, nrefs}.
export function bySources(structs, srcs) {
  const out = new Map(), refs = new Set();
  let elements = 0, nrefs = 0;
  structs.forEach((s, si) => {
    const E = s.elemsArr;
    let els = null;
    for (let k = 0; k < E.length; k += 2) if (srcs.has(E[k])) (els || (els = new Set())).add(k / 2);
    if (els) { out.set(si, els); elements += els.size; }
    for (const r of s.refs) if (srcs.has(r.src)) { refs.add(r.src); nrefs++; }
  });
  return {structs: out, refs, elements, nrefs};
}
