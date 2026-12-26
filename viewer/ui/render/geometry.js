// The renderer's geometry, without the DOM or a GPU, so that it can be tested alone (node
// --test viewer/tests): placement matrices, boxes, the visible rows and columns of an AREF,
// the walk over the visible placements with its level of detail, the pieces of a layer,
// and picking.
//
// A matrix is [a, b, c, d, tx, ty]: (x, y) -> (a x + c y + tx, b x + d y + ty), in dbu.

export const IDENT = [1, 0, 0, 1, 0, 0];
const nz = v => (v === 0 ? 0 : v);

export const mul = (p, q) => [p[0] * q[0] + p[2] * q[1], p[1] * q[0] + p[3] * q[1],
  p[0] * q[2] + p[2] * q[3], p[1] * q[2] + p[3] * q[3],
  p[0] * q[4] + p[2] * q[5] + p[4], p[1] * q[4] + p[3] * q[5] + p[5]];

// Compose parent placement matrix `p` with child reference `r` (at optional AREF indices i, j),
// honoring GDSII STRANS absolute angle (bit 0x0002) and absolute magnification (bit 0x0004).
export function composeRef(p, r, i = 0, j = 0) {
  const rm = r.m;
  const dc = r.dc, dr = r.dr;
  const ox = rm[4] + (dc ? i * dc[0] : 0) + (dr ? j * dr[0] : 0);
  const oy = rm[5] + (dc ? i * dc[1] : 0) + (dr ? j * dr[1] : 0);
  const tx = p[0] * ox + p[2] * oy + p[4];
  const ty = p[1] * ox + p[3] * oy + p[5];
  const strans = r.strans || 0;
  if ((strans & 6) === 0) {
    return [
      nz(p[0] * rm[0] + p[2] * rm[1]),
      nz(p[1] * rm[0] + p[3] * rm[1]),
      nz(p[0] * rm[2] + p[2] * rm[3]),
      nz(p[1] * rm[2] + p[3] * rm[3]),
      nz(tx),
      nz(ty)
    ];
  }
  const det = p[0] * p[3] - p[1] * p[2];
  const pmag = Math.sqrt(Math.abs(det));
  if (strans & 2) {
    const parity = det < 0 ? -1 : 1;
    const k = (strans & 4) ? 1 : pmag;
    return [nz(rm[0] * k), nz(rm[1] * k), nz(rm[2] * parity * k), nz(rm[3] * parity * k), nz(tx), nz(ty)];
  }
  const inv = pmag > 0 ? 1 / pmag : 1;
  return [
    nz((p[0] * rm[0] + p[2] * rm[1]) * inv),
    nz((p[1] * rm[0] + p[3] * rm[1]) * inv),
    nz((p[0] * rm[2] + p[2] * rm[3]) * inv),
    nz((p[1] * rm[2] + p[3] * rm[3]) * inv),
    nz(tx),
    nz(ty)
  ];
}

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
export const MAX_BOXES = 8_000;
export const MAX_VECTOR_INST = 1_000_000;

export function vectorSubtrees(structs, visible) {
  const memo = new Map();
  function include(si) {
    if (memo.has(si)) return memo.get(si);
    const s = structs[si];
    memo.set(si,false);
    if (!s) return false;
    let found = s.layers.some(l=>visible(l.l)) || s.texts.some(t=>visible(t[0]));
    const child = s.refs.childAt;
    for (let i=0;!found && i<s.refs.length;i++) found = include(child ? child(i) : s.refs[i].s);
    const vfs = s.virtualFlattens ?? [];
    for (let i=0;!found && i<vfs.length;i++) found = include(vfs[i].donor);
    memo.set(si,found);
    return found;
  }
  return include;
}

export function resolveCellAction(level, maxDepth, childMode = 'full') {
  if (level > 0) {
    if (childMode === 'hide') return 'hide';
    if (childMode === 'frame') return 'frame';
  }
  if (maxDepth != null && level >= maxDepth) return 'frame';
  return 'expand';
}

export function vectorPickOptions(renderer) {
  const f = renderer.objectFilter;
  const hasFrameFilter = !!f && (f.cells === 'frame' || f.externalGds === 'frame');
  let include;
  if (renderer.maxDepth != null || hasFrameFilter) {
    if (typeof renderer.drawnNode === 'function') include = (si) => renderer.drawnNode(si);
    else if (typeof renderer.visibleNode === 'function') include = (si) => renderer.visibleNode(si);
  }
  include ??= (renderer.pickNodes ??= vectorSubtrees(renderer.scene.structs, li => renderer.vis[li] || !!renderer.textPickVis?.[li]));
  return { noLod: true, include, maxDepth: renderer.maxDepth == null ? null : renderer.maxDepth };
}
export const MAX_INST = 200000;   // placements walked per frame before falling back to boxes
export const MAX_ELEMENT_BOXES = 20000;

const unionBox = (a, b) => (!b ? a : !a ? b.slice() : [
  Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[2], b[2]), Math.max(a[3], b[3])
]);
const shiftBox = (b, dx, dy) => [b[0] + dx, b[1] + dy, b[2] + dx, b[3] + dy];

export function spanBox(e, cols, rows, dc, dr) {
  const fc = cols - 1, fr = rows - 1;
  const xs = [0, fc * dc[0], fr * dr[0], fc * dc[0] + fr * dr[0]];
  const ys = [0, fc * dc[1], fr * dr[1], fc * dc[1] + fr * dr[1]];
  return [e[0] + Math.min(...xs), e[1] + Math.min(...ys), e[2] + Math.max(...xs), e[3] + Math.max(...ys)];
}

// the parent-space box of a whole AREF whose element has box `cb`
export function arrayBox(r, cb) {
  return spanBox(xbox(r.m, cb), r.cols, r.rows, r.dc, r.dr);
}

// True when structure `si` or any descendant contains an abs_angle or abs_mag reference.
export function hasAbsSubtree(structs, si, visiting = null) {
  const s = structs[si];
  if (!s) return false;
  if (s.hasAbs !== undefined) return s.hasAbs;
  visiting ??= new Set();
  if (visiting.has(si)) return false;
  visiting.add(si);
  let abs = false;
  const refs = s.refs || [], child = refs.childAt, absolute = refs.absoluteAt, n = refs.length;
  for (let i=0;i<n;i++) {
    if (child) {
      if (absolute(i) || hasAbsSubtree(structs,child(i),visiting)) abs = true;
      continue;
    }
    const r = refs[i];
    const childAbs = r.s >= 0 && hasAbsSubtree(structs, r.s, visiting);
    if (((r.strans || 0) & 6) !== 0 || childAbs) abs = true;
  }
  visiting.delete(si);
  s.hasAbs = abs;
  return abs;
}

function ownGeomBox(s) {
  if (s.ownBbox !== undefined) return s.ownBbox;
  if (!s.refs?.length) return geomBox(s);
  let b = null;
  for (const e of s.elements || []) if (e?.bbox) b = unionBox(b, e.bbox);
  return b;
}

function linearBox(structs, si, L, memo, visiting = null) {
  const s = structs[si];
  if (!s) return null;
  if (!hasAbsSubtree(structs, si)) {
    const sb = geomBox(s);
    return sb ? xbox([L[0], L[1], L[2], L[3], 0, 0], sb) : null;
  }
  const key = `${si}:${L[0]},${L[1]},${L[2]},${L[3]}`;
  if (memo.has(key)) return memo.get(key);
  visiting ??= new Set();
  if (visiting.has(key)) return null;
  visiting.add(key);
  const Lm = [L[0], L[1], L[2], L[3], 0, 0];
  const own = ownGeomBox(s);
  let box = own ? xbox(Lm, own) : null;
  for (const r of s.refs || []) {
    if (!(r.s >= 0) || !structs[r.s]) continue;
    const cm = composeRef(Lm, r, 0, 0);
    const cb = linearBox(structs, r.s, [cm[0], cm[1], cm[2], cm[3]], memo, visiting);
    if (!cb) continue;
    const e = shiftBox(cb, cm[4], cm[5]);
    if (!r.cols) {
      box = unionBox(box, e);
    } else {
      const wdc = [L[0] * r.dc[0] + L[2] * r.dc[1], L[1] * r.dc[0] + L[3] * r.dc[1]];
      const wdr = [L[0] * r.dr[0] + L[2] * r.dr[1], L[1] * r.dr[0] + L[3] * r.dr[1]];
      box = unionBox(box, spanBox(e, r.cols, r.rows, wdc, wdr));
    }
  }
  visiting.delete(key);
  memo.set(key, box);
  return box;
}

// Exact world bounding box of structure `si` placed under matrix `m`, honoring abs_angle/abs_mag.
export function worldBox(structs, si, m, memo = null) {
  const s = structs[si];
  if (!s) return null;
  if (!hasAbsSubtree(structs, si)) {
    const sb = geomBox(s);
    return sb ? xbox(m, sb) : null;
  }
  const lb = linearBox(structs, si, [m[0], m[1], m[2], m[3]], memo ?? new Map());
  return lb ? shiftBox(lb, m[4], m[5]) : null;
}

// Columns i0..i1 and rows j0..j1 of an AREF whose element can meet `area` (world), given the
// inverse `mi` of the parent's placement and the element's box `cb`. Conservative (exact for
// an axis-aligned lattice); clamped to the array; empty when i0 > i1 or j0 > j1.
const EPS = 1e-9;
function solveLattice(cols, rows, dcx, dcy, drx, dry, q) {
  const det = dcx * dry - drx * dcy;
  let i0 = 0, i1 = cols - 1, j0 = 0, j1 = rows - 1;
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
    if (rows === 1) [i0, i1] = along(dcx, dcy, cols);
    if (cols === 1) [j0, j1] = along(drx, dry, rows);
  }
  return [i0, i1, j0, j1];
}

export function latticeRange(r, mi, area, cb) {
  const vp = xbox(mi, area), eb = xbox(r.m, cb);
  const q = [vp[0] - eb[2], vp[1] - eb[3], vp[2] - eb[0], vp[3] - eb[1]];
  return solveLattice(r.cols, r.rows, r.dc[0], r.dc[1], r.dr[0], r.dr[1], q);
}

export function latticeRangeWorld(r, m, area, ew) {
  const wdcx = m[0] * r.dc[0] + m[2] * r.dc[1], wdcy = m[1] * r.dc[0] + m[3] * r.dc[1];
  const wdrx = m[0] * r.dr[0] + m[2] * r.dr[1], wdry = m[1] * r.dr[0] + m[3] * r.dr[1];
  const q = [area[0] - ew[2], area[1] - ew[3], area[2] - ew[0], area[3] - ew[1]];
  return solveLattice(r.cols, r.rows, wdcx, wdcy, wdrx, wdry, q);
}

// Map an own-segment element ordinal (BigInt) of structure `s` to its physical GDS ordinal (BigInt).
export function ownToGdsOrdinal(s, ownOrd) {
  const vfs = s?.virtualFlattens;
  if (!vfs?.length) return ownOrd;
  let shift = 0n;
  for (const v of vfs) {
    const first = BigInt(v.first), count = BigInt(v.count);
    if (first - shift <= ownOrd) shift += count;
    else break;
  }
  return ownOrd + shift;
}

// Map a physical GDS ordinal (BigInt) of structure `s` back to its own-segment ordinal (BigInt),
// or null if the GDS ordinal belongs to one of `s`'s virtual flatten spans.
export function gdsToOwnOrdinal(s, gdsOrd) {
  const vfs = s?.virtualFlattens;
  if (!vfs?.length) return gdsOrd;
  let shift = 0n;
  for (const v of vfs) {
    const first = BigInt(v.first), count = BigInt(v.count);
    if (gdsOrd < first) return gdsOrd - shift;
    if (gdsOrd < first + count) return null;
    shift += count;
  }
  return gdsOrd - shift;
}

// Map a donor's physical GDS ordinal (BigInt) through virtual flatten span `vf` to its
// offset inside [0, vf.count), or null if the donor ordinal was stripped (e.g. pin label).
export function donorGdsToSpanOffset(vf, donorGdsOrd) {
  const skipped = vf.skipped;
  if (!skipped?.length) return donorGdsOrd < BigInt(vf.count) ? donorGdsOrd : null;
  let lo = 0, hi = skipped.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    const v = BigInt(skipped[mid]);
    if (v === donorGdsOrd) return null;
    if (v < donorGdsOrd) lo = mid + 1;
    else hi = mid;
  }
  const off = donorGdsOrd - BigInt(lo);
  return off < BigInt(vf.count) ? off : null;
}

// Map an own-segment element ordinal (number | string | bigint) of `s` to its physical GDS key.
export function ownElToGdsKey(s, ownEl) {
  if (!s?.virtualFlattens?.length) return ownEl;
  let n;
  try { n = BigInt(ownEl); } catch { return ownEl; }
  const gds = ownToGdsOrdinal(s, n);
  return typeof ownEl === 'number' && gds <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(gds) : String(gds);
}

// Map an own-segment element ordinal of `donor` through an iterative chain of VirtualFlattenSpans
// back to the root host's GDS ordinal key, returning null if stripped at any level.
export function mapVirtualOwnOrdinal(donor, chain, ownEl) {
  let ord;
  try { ord = ownToGdsOrdinal(donor, BigInt(ownEl)); } catch { return null; }
  for (let i = chain.length - 1; i >= 0; i--) {
    const step = chain[i];
    const off = donorGdsToSpanOffset(step.vf, ord);
    if (off === null) return null;
    ord = step.first + off;
  }
  return typeof ownEl === 'number' && ord <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(ord) : String(ord);
}

// Iteratively traverse all nested virtual flatten spans owned by `hostSi` (zero recursion limit).
// Calls `cb(donor, donorSi, worldM, vfCtx)` where `vfCtx = { hostSi, hostM, relM, chain, hasSkipped }`.
export function walkVirtualSpans(structs, hostSi, hostM, cb, area = null, boxMemo = null) {
  const host = structs[hostSi];
  if (!host?.virtualFlattens?.length) return;
  const stack = [];
  for (let i = host.virtualFlattens.length - 1; i >= 0; i--) {
    stack.push({ vf: host.virtualFlattens[i], parentWorldM: hostM, parentRelM: IDENT, chain: [], hasSkipped: false });
  }
  while (stack.length) {
    const { vf, parentWorldM, parentRelM, chain, hasSkipped } = stack.pop();
    const d = structs[vf.donor];
    if (!d) continue;
    const dm = mul(parentWorldM, vf.m);
    const relM = mul(parentRelM, vf.m);
    if (area) {
      const db = d.ownBbox ? xbox(dm, d.ownBbox) : worldBox(structs, vf.donor, dm, boxMemo);
      if (db && !overlap(db, area)) continue;
    }
    const nextChain = chain.concat([{ vf, first: BigInt(vf.first) }]);
    const nextSkipped = hasSkipped || !!(vf.skipped?.length);
    const vfCtx = { hostSi, hostM, relM, chain: nextChain, hasSkipped: nextSkipped };
    cb(d, vf.donor, dm, vfCtx);
    if (d.virtualFlattens?.length) {
      for (let i = d.virtualFlattens.length - 1; i >= 0; i--) {
        stack.push({ vf: d.virtualFlattens[i], parentWorldM: dm, parentRelM: relM, chain: nextChain, hasSkipped: nextSkipped });
      }
    }
  }
}

// Walk the placements of `roots` (structure indices) that meet `area` (world box), at
// `scale` CSS px per dbu. cb.inst(si, m, path, px) for a placement drawn in full; cb.box(
// worldBox, si, m, path) for one drawn as its box; cb.ref(r, worldBox), when given, for
// every reference met (an AREF once, with its whole box). Paths ([{si}, {si, ri, i?, j?,
// array?}...]) are built only when `withPath`. The roots are always drawn in full, placed by
// `base` (a structure drilled into in place: its matrix, and `basePath` its path). When
// `skipPath` is given (e.g. an in-place descended context path), that exact single occurrence
// is omitted so Pass 1 backdrop never double-composites the active descended cell.
export function walk(structs, roots, scale, area, cb, withPath, maxInst = MAX_INST, base = IDENT, basePath = null, maxDepth = null, skipPath = null, skipRootIdx = null) {
  const noLod = cb.noLod === true;
  let budget = maxInst, boxes = 0, frameBoxes = 0;
  // Picking requests paths and must see every occurrence. The cap and
  // subpixel test apply only to decorative boxes in a display walk.
  const emitBox = (wb, si, m, path, stopped, tag) => {
    if (!withPath && !stopped) {
      if (boxes >= MAX_BOXES || Math.max(wb[2]-wb[0],wb[3]-wb[1])*scale*(cb.dpr ?? 1)<1) return;
    }
    if (cb.box(wb,si,m,path,stopped,tag) !== false && !withPath && !stopped) boxes++;
  };
  const emitFrame = (wb, si, m, path, tag, reason) => {
    if (!cb.frameBox) {
      emitBox(wb, si, m, path, true, tag);
      return true;
    }
    if (cb.minFrameSize) {
      const rw = (wb[2] - wb[0]) * scale, rh = (wb[3] - wb[1]) * scale;
      if (rw < cb.minFrameSize[0] || rh < cb.minFrameSize[1]) {
        if (reason === 'depth') cb.onDepthTruncate?.(si);
        return false;
      }
    }
    const res = cb.frameBox(wb, si, m, path, tag, reason);
    if (res === 'truncated') {
      cb.onTruncate?.();
      return 'truncated';
    }
    if (res !== false) frameBoxes++;
    return res;
  };
  const boxMemo = new Map();
  const hasSkip = Array.isArray(skipPath) && skipPath.length >= 2;
  const visit = (si, m, depth, path, skipIdx) => {
    if (cb.stop?.()) return;
    if (cb.include && !cb.include(si)) return;
    const s = structs[si];
    const wb = worldBox(structs, si, m, boxMemo);
    if (!wb || !overlap(wb, area)) return;
    const onSkipAncestor = skipIdx > 0;
    const childDisp = !onSkipAncestor && depth > 0 && cb.childMode ? cb.childMode(si) : 'full';
    const action = onSkipAncestor ? 'expand' : resolveCellAction(depth, maxDepth, childDisp);
    if (action === 'hide') return;
    if (action === 'frame') {
      const reason = childDisp === 'frame' ? 'filter' : 'depth';
      emitFrame(wb, si, m, path, null, reason);
      return;
    }
    const px = Math.max(wb[2] - wb[0], wb[3] - wb[1]) * scale;
    if (noLod && budget <= 0) { cb.onTruncate?.(); return; }
    if (!noLod && !onSkipAncestor && depth > 0 && (px < lodPx(s) || budget <= 0)) { emitBox(wb, si, m, path, false); return; }
    budget--;
    cb.inst(si, m, path, px, null);
    if (s.virtualFlattens?.length) {
      walkVirtualSpans(structs, si, m, (_d, donorSi, dm, vfCtx) => {
        cb.inst(donorSi, dm, path, px, vfCtx);
      }, area, boxMemo);
    }
    const skipStep = onSkipAncestor ? skipPath[skipIdx] : null;
    const skipFinal = onSkipAncestor && skipIdx === skipPath.length - 1;
    for (let ri = 0; ri < s.refs.length; ri++) {
      if (cb.include && s.refs.childAt && !cb.include(s.refs.childAt(ri))) continue;
      const r = s.refs[ri], c = r.s >= 0 ? structs[r.s] : null;
      if (!c || (cb.include && !cb.include(r.s))) continue;
      const refMatchesSkip = !!skipStep && si === skipStep.si && ri === skipStep.ri;
      const childDispRef = !refMatchesSkip && cb.childMode ? cb.childMode(r.s) : 'full';
      const refAction = refMatchesSkip ? 'expand' : resolveCellAction(depth + 1, maxDepth, childDispRef);
      if (refAction === 'hide') continue;
      const abs = ((r.strans || 0) & 6) !== 0 || hasAbsSubtree(structs, r.s);
      const cb0 = !abs ? geomBox(c) : null;
      if (!abs && !cb0) continue;
      if (!r.cols) {
        if (refMatchesSkip && skipFinal) continue;
        const mm = composeRef(m, r);
        if (cb.ref) {
          const rb = abs ? worldBox(structs, r.s, mm, boxMemo) : xbox(mm, cb0);
          if (rb) cb.ref(r, rb, mm, depth + 1);
        }
        visit(r.s, mm, depth + 1, withPath ? path.concat([{si, ri}]) : null, refMatchesSkip ? skipIdx + 1 : -1);
        continue;
      }
      let ab, eb, i0, i1, j0, j1, wdc, wdr;
      if (!abs) {
        if (!r.abox) r.abox = arrayBox(r, cb0);
        ab = xbox(m, r.abox);
        if (!overlap(ab, area)) continue;
        if (cb.ref) cb.ref(r, ab, m, depth + 1);
        eb = xbox(composeRef(m, r), cb0);
        [i0, i1, j0, j1] = latticeRange(r, inverse(m), area, cb0);
      } else {
        eb = worldBox(structs, r.s, composeRef(m, r, 0, 0), boxMemo);
        if (!eb) continue;
        wdc = [m[0] * r.dc[0] + m[2] * r.dc[1], m[1] * r.dc[0] + m[3] * r.dc[1]];
        wdr = [m[0] * r.dr[0] + m[2] * r.dr[1], m[1] * r.dr[0] + m[3] * r.dr[1]];
        ab = spanBox(eb, r.cols, r.rows, wdc, wdr);
        if (!overlap(ab, area)) continue;
        if (cb.ref) cb.ref(r, ab, m, depth + 1);
        [i0, i1, j0, j1] = latticeRangeWorld(r, m, area, eb);
      }
      const epx = Math.max(eb[2] - eb[0], eb[3] - eb[1]) * scale;
      const nvis = Math.max(0, i1 - i0 + 1) * Math.max(0, j1 - j0 + 1);
      const isFrame = refAction === 'frame';
      const frameReason = childDispRef === 'frame' ? 'filter' : 'depth';
      const targetI = refMatchesSkip ? (skipStep.i || 0) : -1;
      const targetJ = refMatchesSkip ? (skipStep.j || 0) : -1;
      const skipInVisibleRange = refMatchesSkip && targetI >= i0 && targetI <= i1 && targetJ >= j0 && targetJ <= j1;
      if (isFrame || (!noLod && (epx < lodPx(c) || budget <= 0))) {
        const emitArrBox = (wb, tag = null, elPath = null) => {
          if (isFrame) return emitFrame(wb, r.s, null, elPath, tag, frameReason);
          emitBox(wb, r.s, null, elPath, false, tag);
          return true;
        };
        const elemLimit = isFrame && cb.maxFrameBoxes != null
          ? Math.min(MAX_ELEMENT_BOXES, Math.max(0, cb.maxFrameBoxes - frameBoxes))
          : MAX_ELEMENT_BOXES;
        // elements too small to draw or stopped by display depth/frame: each visible element as its
        // box while they are still a couple of pixels and not too many, else one array box
        if ((epx >= 2 && nvis <= elemLimit && budget > 0) || (skipInVisibleRange && nvis <= MAX_ELEMENT_BOXES)) {
          if (isFrame && cb.minFrameSize && !skipInVisibleRange) {
            const emw = (eb[2] - eb[0]) * scale, emh = (eb[3] - eb[1]) * scale;
            if (emw < cb.minFrameSize[0] || emh < cb.minFrameSize[1]) {
              if (frameReason === 'depth') cb.onDepthTruncate?.(r.s);
              continue;
            }
          }
          if (!abs) {
            const ebox = xbox(r.m, cb0);
            arrLoop: for (let j = j0; j <= j1; j++) for (let i = i0; i <= i1; i++) {
              if (cb.stop?.()) break arrLoop;
              const elemMatch = refMatchesSkip && i === targetI && j === targetJ;
              if (elemMatch) {
                if (!skipFinal) visit(r.s, composeRef(m, r, i, j), depth + 1, withPath ? path.concat([{si, ri, i, j}]) : null, skipIdx + 1);
                continue;
              }
              const tx = i * r.dc[0] + j * r.dr[0], ty = i * r.dc[1] + j * r.dr[1];
              if (emitArrBox(xbox(m, [ebox[0] + tx, ebox[1] + ty, ebox[2] + tx, ebox[3] + ty]), null,
                withPath ? path.concat([{si, ri, i, j}]) : null) === 'truncated') break arrLoop;
            }
          } else {
            arrLoopAbs: for (let j = j0; j <= j1; j++) for (let i = i0; i <= i1; i++) {
              if (cb.stop?.()) break arrLoopAbs;
              const elemMatch = refMatchesSkip && i === targetI && j === targetJ;
              if (elemMatch) {
                if (!skipFinal) visit(r.s, composeRef(m, r, i, j), depth + 1, withPath ? path.concat([{si, ri, i, j}]) : null, skipIdx + 1);
                continue;
              }
              if (emitArrBox(shiftBox(eb, i * wdc[0] + j * wdr[0], i * wdc[1] + j * wdr[1]), null,
                withPath ? path.concat([{si, ri, i, j}]) : null) === 'truncated') break arrLoopAbs;
            }
          }
          if (!noLod) budget -= nvis;
        } else emitArrBox(ab, r.cols + '×' + r.rows, withPath ? path.concat([{si, ri, array: true}]) : null);
        continue;
      }
      elements: for (let j = j0; j <= j1; j++) {
        for (let i = i0; i <= i1; i++) {
          if (cb.stop?.()) break elements;
          const elemMatch = refMatchesSkip && i === targetI && j === targetJ;
          if (elemMatch && skipFinal) continue;
          if (budget <= 0) {
            cb.onTruncate?.();
            break elements;
          }
          const mm = composeRef(m, r, i, j);
          visit(r.s, mm, depth + 1, withPath ? path.concat([{si, ri, i, j}]) : null, elemMatch ? skipIdx + 1 : -1);
        }
      }
    }
  };
  for (let idx = 0; idx < roots.length; idx++) {
    const r = roots[idx];
    const startSkip = hasSkip && r === skipPath[0].si && (skipRootIdx == null || idx === skipRootIdx) ? 1 : -1;
    visit(r, base, 0, withPath ? (basePath || [{si: r}]) : null, startSkip);
  }
}

// The placement matrix at the end of a path from walk().
export function pathMatrix(structs, path, base = IDENT) {
  let m = base;
  for (const seg of path) {
    if (seg.ri == null) continue;
    const r = structs[seg.si].refs[seg.ri], i = seg.i || 0, j = seg.j || 0;
    m = composeRef(m, r, i, j);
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

function textHitsOf(s, si, m, path, vis, px, py, scale, tolPx, hits, vfCtx = null, allowEl = null, textHitTest = null, seenTexts = null, textVis = null) {
  if (!s?.texts?.length) return;
  const tv = textVis ?? vis;
  const hitSi = vfCtx ? vfCtx.hostSi : si;
  const hitM = vfCtx ? vfCtx.hostM : m;
  const mapEl = vfCtx
    ? el => mapVirtualOwnOrdinal(s, vfCtx.chain, el)
    : (s.virtualFlattens?.length ? el => ownElToGdsKey(s, el) : el => el);
  for (const t of s.texts) {
    if (!tv[t[0]]) continue;
    if (allowEl && !allowEl(s, t[4], true)) continue;
    const mapped = mapEl(t[4]);
    if (mapped == null) continue;
    if (seenTexts) {
      const key = `${hitSi}|${mapped}|${path ? path.map(p => `${p.si}:${p.ri ?? ''}:${p.i ?? ''}:${p.j ?? ''}`).join('/') : ''}`;
      if (seenTexts.has(key)) continue;
      seenTexts.add(key);
    }
    const [hx, hy] = vfCtx ? apply(vfCtx.relM, t[1], t[2]) : [t[1], t[2]];
    const matched = textHitTest
      ? textHitTest(s, t, hitM, px, py, scale, tolPx, hx, hy)
      : (() => {
          const p = apply(hitM, hx, hy);
          return Math.hypot((p[0] - px) * scale, (p[1] - py) * scale) <= 2 * tolPx;
        })();
    if (matched) {
      hits.push({
        kind: 'text',
        si: hitSi,
        el: mapped,
        li: t[0],
        m: hitM,
        path,
        x: hx,
        y: hy,
        text: t[3],
        textAttrs: t[5] ?? null
      });
    }
  }
}

export function textSubtrees(structs, vis) {
  const memo = new Map();
  const has = (si) => {
    if (memo.has(si)) return memo.get(si);
    memo.set(si, false);
    const s = structs?.[si];
    if (!s) return false;
    let ok = !!s.texts?.some(t => vis[t[0]]);
    if (!ok && s.virtualFlattens?.length) {
      for (const vf of s.virtualFlattens) {
        if (has(vf.donor)) { ok = true; break; }
      }
    }
    if (!ok && s.refs) {
      const childAt = s.refs.childAt;
      for (let i = 0; i < s.refs.length; i++) {
        const c = childAt ? childAt(i) : s.refs[i]?.s;
        if (c != null && has(c)) { ok = true; break; }
      }
    }
    memo.set(si, ok);
    return ok;
  };
  return has;
}

// The shapes and texts of structure `s` placed by `m` at world point (px, py), into `hits`.
// When `vfCtx` is set, `s` is a virtual-flatten donor owned by `vfCtx.hostSi`: stripped pin labels
// are skipped and hits report the host's identity (`si`, `m`, `path`, and physical GDS `el`).
function shapeHits(s, si, m, path, vis, px, py, tol, scale, tolPx, hits, vfCtx = null, allowEl = null, textHitTest = null, seenTexts = null, textVis = null) {
  const mi = inverse(m), [lx, ly] = apply(mi, px, py), k = scaleOf(m), lt = tol / k;
  const hitSi = vfCtx ? vfCtx.hostSi : si;
  const hitM = vfCtx ? vfCtx.hostM : m;
  const mapEl = vfCtx
    ? el => mapVirtualOwnOrdinal(s, vfCtx.chain, el)
    : (s.virtualFlattens?.length ? el => ownElToGdsKey(s, el) : el => el);
  for (const l of s.layers) {
    if (!vis[l.l]) continue;
    const found = new Map(), R = l.rectsArr, T = l.trisArr, E = l.edgesArr;
    const add = (el, a) => {
      if (allowEl && !allowEl(s, el, false)) return;
      const mapped = mapEl(el);
      if (mapped == null) return;
      if (!found.has(mapped) || found.get(mapped) > a) found.set(mapped, a);
    };
    if (R) for (let i = 0; i < R.length; i += 4)
      if (lx >= R[i] - lt && lx <= R[i + 2] + lt && ly >= R[i + 1] - lt && ly <= R[i + 3] + lt)
        add(l.rectElArr[i / 4], (R[i + 2] - R[i]) * (R[i + 3] - R[i + 1]));
    if (T) for (let i = 0; i < T.length; i += 6) if (inTri(T, i, lx, ly))
      add(l.triElArr[i / 6], Math.abs((T[i + 2] - T[i]) * (T[i + 5] - T[i + 1]) - (T[i + 4] - T[i]) * (T[i + 3] - T[i + 1])) / 2);
    if (E) for (let i = 0; i < E.length; i += 4)
      if (segDist(lx, ly, E[i], E[i + 1], E[i + 2], E[i + 3]) <= lt) add(l.edgeElArr[i / 4], Infinity);
    for (const [el, a] of found) hits.push({kind: 'el', si: hitSi, el, li: l.l, m: hitM, path, area: a * k * k});
  }
  textHitsOf(s, si, m, path, vis, px, py, scale, tolPx, hits, vfCtx, allowEl, textHitTest, seenTexts, textVis);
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
export function pick(structs, roots, scale, vis, px, py, tolPx = 4, base = IDENT, basePath = null, opts = null) {
  const noLod = opts?.noLod === true;
  const tol = tolPx / scale, area = [px - tol, py - tol, px + tol, py + tol], hits = [];
  const seenTexts = opts?.textHitTest ? new Set() : null;
  const textVis = opts?.textVis ?? vis;
  walk(structs, roots, scale, area, {
    noLod, include:opts?.include, childMode: opts?.childMode,
    inst: (si, m, path, _px, vfCtx) => shapeHits(structs[si], si, m, path, vis, px, py, tol, scale, tolPx, hits, vfCtx, opts?.allowEl, opts?.textHitTest, seenTexts, textVis),
    box: (wb, si, m, path) => hits.push({kind: 'box', si, m, path, wb}),
    frameBox: (wb, si, m, path) => hits.push({kind: 'box', si, m, path, wb}),
  }, true, noLod ? MAX_VECTOR_INST : MAX_INST, base, basePath, opts?.maxDepth);
  if (opts?.textHitTest && opts.allowText !== false) {
    const hasTexts = textSubtrees(structs, textVis);
    if (roots.some(r => hasTexts(r))) {
      const pad = Math.max(tol, 512 / Math.max(scale, 1e-9));
      const textArea = opts.textArea ?? [px - pad, py - pad, px + pad, py + pad];
      walk(structs, roots, scale, textArea, {
        noLod,
        include: opts?.include ? (si) => hasTexts(si) && opts.include(si) : hasTexts,
        childMode: opts?.childMode,
        inst: (si, m, path, _px, vfCtx) => textHitsOf(structs[si], si, m, path, vis, px, py, scale, tolPx, hits, vfCtx, opts?.allowEl, opts.textHitTest, seenTexts, textVis),
        box() {},
        frameBox() {},
      }, true, noLod ? MAX_VECTOR_INST : MAX_INST, base, basePath, opts?.maxDepth);
    }
  }
  return rankHits(hits);
}

// Text-only OBB picker for vector scenes when shape picking runs on the host
// (e.g. Web Wasm or partial vector sessions where `vectorScopeComplete` is false).
export function pickVectorTexts(structs, root, scale, vis, px, py, tolPx = 4, base = IDENT, mode = 'through', opts = null) {
  if (!structs || opts?.allowText === false) return [];
  const roots = Array.isArray(root) ? root : [root];
  if (!roots.length) return [];
  const textVis = opts?.textVis ?? vis;
  const hasTexts = textSubtrees(structs, textVis);
  if (!roots.some(r => hasTexts(r))) return [];
  const noLod = opts?.noLod === true;
  const tol = tolPx / Math.max(scale, 1e-9);
  const pad = Math.max(tol, 512 / Math.max(scale, 1e-9));
  const textArea = opts?.textArea ?? [px - pad, py - pad, px + pad, py + pad];
  const hits = [];
  const seenTexts = new Set();
  if (mode === 'level' && opts?.maxDepth !== 0) {
    for (const r of roots) {
      const s = structs[r];
      if (!s) continue;
      const path = opts?.basePath || [{ si: r }];
      textHitsOf(s, r, base, path, vis, px, py, scale, tolPx, hits, null, opts?.allowEl, opts?.textHitTest, seenTexts, textVis);
      if (s.virtualFlattens?.length) {
        walkVirtualSpans(structs, r, base, (donor, donorSi, dm, vfCtx) => {
          textHitsOf(donor, donorSi, dm, path, vis, px, py, scale, tolPx, hits, vfCtx, opts?.allowEl, opts?.textHitTest, seenTexts, textVis);
        }, textArea);
      }
    }
  } else {
    walk(structs, roots, scale, textArea, {
      noLod,
      include: opts?.include ? (si) => hasTexts(si) && opts.include(si) : hasTexts,
      childMode: opts?.childMode,
      inst: (si, m, path, _px, vfCtx) => textHitsOf(structs[si], si, m, path, vis, px, py, scale, tolPx, hits, vfCtx, opts?.allowEl, opts?.textHitTest, seenTexts, textVis),
      box() {},
      frameBox() {},
    }, true, noLod ? MAX_VECTOR_INST : MAX_INST, base, opts?.basePath ?? null, opts?.maxDepth);
  }
  return rankHits(hits);
}

// The world box of reference `ri` of structure `si` placed by `m`: the whole array for an
// AREF, or with `i`, `j` the one element.
export function refBox(structs, si, ri, m, i = null, j = null, memo = null) {
  const r = structs[si].refs[ri], c = r.s >= 0 ? structs[r.s] : null, cb = geomBox(c);
  if (!c || (!cb && !hasAbsSubtree(structs, r.s))) return null;
  const abs = ((r.strans || 0) & 6) !== 0 || hasAbsSubtree(structs, r.s);
  if (!r.cols) {
    const mm = composeRef(m, r);
    return abs ? worldBox(structs, r.s, mm, memo) : xbox(mm, cb);
  }
  if (!abs) {
    if (i == null) { if (!r.abox) r.abox = arrayBox(r, cb); return xbox(m, r.abox); }
    const e = xbox(r.m, cb), tx = i * r.dc[0] + j * r.dr[0], ty = i * r.dc[1] + j * r.dr[1];
    return xbox(m, [e[0] + tx, e[1] + ty, e[2] + tx, e[3] + ty]);
  }
  const ew = worldBox(structs, r.s, composeRef(m, r, 0, 0), memo);
  if (!ew) return null;
  const wdc = [m[0] * r.dc[0] + m[2] * r.dc[1], m[1] * r.dc[0] + m[3] * r.dc[1]];
  const wdr = [m[0] * r.dr[0] + m[2] * r.dr[1], m[1] * r.dr[0] + m[3] * r.dr[1]];
  if (i == null) return spanBox(ew, r.cols, r.rows, wdc, wdr);
  return shiftBox(ew, i * wdc[0] + j * wdr[0], i * wdc[1] + j * wdr[1]);
}

// What is at world point (px, py) in the level shown ("level" selection): only structure
// `si`'s own shapes and texts, and its direct placements, each placement as a whole:
// {kind: 'inst', si (the level), ri, i, j (the element of an AREF under the point), wb (the
// whole placement's box), path (ending with the placement), area}. `m` and `path` place
// the level.
export function pickLevel(structs, si, m, path, scale, vis, px, py, tolPx = 4, opts = null) {
  const tol = tolPx / scale, area = [px - tol, py - tol, px + tol, py + tol], hits = [], s = structs[si];
  const seenTexts = opts?.textHitTest ? new Set() : null;
  const textVis = opts?.textVis ?? vis;
  shapeHits(s, si, m, path, vis, px, py, tol, scale, tolPx, hits, null, opts?.allowEl, opts?.textHitTest, seenTexts, textVis);
  if (s.virtualFlattens?.length) {
    walkVirtualSpans(structs, si, m, (donor, donorSi, dm, vfCtx) => {
      shapeHits(donor, donorSi, dm, path, vis, px, py, tol, scale, tolPx, hits, vfCtx, opts?.allowEl, opts?.textHitTest, seenTexts, textVis);
    }, area);
    if (opts?.textHitTest && opts.allowText !== false) {
      const pad = Math.max(tol, 512 / Math.max(scale, 1e-9));
      const textArea = opts.textArea ?? [px - pad, py - pad, px + pad, py + pad];
      walkVirtualSpans(structs, si, m, (donor, donorSi, dm, vfCtx) => {
        textHitsOf(donor, donorSi, dm, path, vis, px, py, scale, tolPx, hits, vfCtx, opts?.allowEl, opts.textHitTest, seenTexts, textVis);
      }, textArea);
    }
  }
  const mi = inverse(m), [lx, ly] = apply(mi, px, py), lt = tol / scaleOf(m);
  const near = b => b && px >= b[0] - tol && px <= b[2] + tol && py >= b[1] - tol && py <= b[3] + tol;
  s.refs.forEach((r, ri) => {
    if (opts?.childMode && opts.childMode(r.s) === 'hide') return;
    const wb = refBox(structs, si, ri, m);
    if (!near(wb)) return;
    let i = null, j = null, eb = wb;
    if (r.cols) {
      const abs = ((r.strans || 0) & 6) !== 0 || hasAbsSubtree(structs, r.s);
      let i0, i1, j0, j1;
      if (!abs) {
        const cb = geomBox(structs[r.s]);
        [i0, i1, j0, j1] = latticeRange(r, IDENT, [lx - lt, ly - lt, lx + lt, ly + lt], cb);
      } else {
        const ew = worldBox(structs, r.s, composeRef(m, r, 0, 0));
        if (!ew) return;
        [i0, i1, j0, j1] = latticeRangeWorld(r, m, [px - tol, py - tol, px + tol, py + tol], ew);
      }
      if (i0 > i1 || j0 > j1) return;            // between the elements of the array
      const cap = 4096;
      const mi0 = Math.floor((i0 + i1) / 2), mj0 = Math.floor((j0 + j1) / 2);
      const midBox = refBox(structs, si, ri, m, mi0, mj0);
      if (near(midBox)) {
        i = mi0; j = mj0; eb = midBox;
      } else {
        let checked = 0;
        outer: for (let cj = j0; cj <= j1; cj++) {
          for (let ci = i0; ci <= i1; ci++) {
            if (ci === mi0 && cj === mj0) continue;
            if (++checked > cap) break outer;
            const box = refBox(structs, si, ri, m, ci, cj);
            if (near(box)) {
              i = ci; j = cj; eb = box;
              break outer;
            }
          }
        }
      }
      if (i == null) return;
    }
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

// Interval-backed ordinal matcher avoiding 100k+ Set expansion for compact Find in Layout.
export function rangeContains(ranges, n) {
  let lo = 0, hi = ranges.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const [a, b] = ranges[mid];
    if (n < a) hi = mid - 1;
    else if (n >= b) lo = mid + 1;
    else return true;
  }
  return false;
}

export function createOrdinalMatcher(ranges, refOrdinals = null, {resolvedLayers = null, truncated = false} = {}) {
  const normalized = (ranges ?? []).map(([a, b]) => [BigInt(a), BigInt(b)]).filter(([a, b]) => b > a);
  const exclude = new Set();
  if (refOrdinals) {
    for (const id of refOrdinals) {
      let n;
      try { n = BigInt(id); } catch { continue; }
      if (rangeContains(normalized, n)) exclude.add(String(id));
    }
  }
  let total = 0n;
  for (const [a, b] of normalized) total += b - a;
  const exactBigSize = total - BigInt(exclude.size);
  const size = exactBigSize > BigInt(Number.MAX_SAFE_INTEGER) ? Number.MAX_SAFE_INTEGER : Number(exactBigSize);
  return {
    isOrdinalMatcher: true,
    ranges: normalized,
    exclude,
    resolvedLayers,
    truncated,
    size,
    has(id) {
      const s = String(id);
      if (exclude.has(s)) return false;
      let n;
      try { return rangeContains(normalized, BigInt(s)); } catch { return false; }
    }
  };
}

// O(R + K) two-pointer intersection of disjoint BigInt ordinal ranges with RLE layerRuns.
export function countVisibleInLayerRuns(ranges, exclude, layerRuns, visibleLayerIndices) {
  if (!ranges?.length || !layerRuns?.length || !visibleLayerIndices?.size) return 0;
  let total = 0n;
  let i = 0, j = 0;
  while (i < ranges.length && j < layerRuns.length) {
    const [a, b] = ranges[i];
    const [r0, r1, li] = layerRuns[j];
    const lo = a > r0 ? a : r0;
    const hi = b < r1 ? b : r1;
    if (lo < hi && visibleLayerIndices.has(li)) total += hi - lo;
    if (b <= r1) i++;
    else j++;
  }
  if (exclude?.size && total > 0n) {
    for (const id of exclude) {
      let n;
      try { n = BigInt(id); } catch { continue; }
      if (!rangeContains(ranges, n)) continue;
      let lo = 0, hi = layerRuns.length - 1;
      while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        const [r0, r1, li] = layerRuns[mid];
        if (n < r0) hi = mid - 1;
        else if (n >= r1) lo = mid + 1;
        else {
          if (visibleLayerIndices.has(li) && total > 0n) total -= 1n;
          break;
        }
      }
    }
  }
  return total > BigInt(Number.MAX_SAFE_INTEGER) ? Number.MAX_SAFE_INTEGER : Number(total);
}
