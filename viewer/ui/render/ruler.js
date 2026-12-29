// Interactive CAD ruler tool: angle lock (4-way/8-way/free), visible-layer geometry snap
// (point/edge/off), single-segment and continuous polyline modes, floating mode toolbar,
// and strictly screen-invariant #overlay rendering.
import { el, node, t, tip } from './chrome.js';
import { apply, overlap, xbox } from './geometry.js';
import { dbuFactor, formatUmValue } from './grid.js';
import { allowsOwnElement, effectiveObjectFilter } from './display-filter.js';

export const ANGLE_MODES = ['4way', '8way', 'free'];
export const SNAP_MODES = ['point', 'edge', 'both', 'off'];
export const RULER_MODES = ['single', 'polyline'];

export const DEFAULT_SNAP_RADIUS_PX = 10;
export const TOUCH_SNAP_RADIUS_PX = 24;
export const TOUCH_AIM_OFFSET_Y = 50;
export const TOUCH_AIM_EDGE_MARGIN_PX = 12;
export const DEFAULT_MAX_CANDIDATES = 40000;

export function computeTouchAimTarget(fx, fy, width, height, offsetY = TOUCH_AIM_OFFSET_Y) {
  const txRaw = fx;
  const tyRaw = fy - offsetY;
  const hasW = Number.isFinite(width) && width > 0;
  const hasH = Number.isFinite(height) && height > 0;
  const mx = hasW ? Math.min(TOUCH_AIM_EDGE_MARGIN_PX, width / 4) : 0;
  const my = hasH ? Math.min(TOUCH_AIM_EDGE_MARGIN_PX, height / 4) : 0;
  const tx = hasW ? Math.max(mx, Math.min(width - mx, txRaw)) : txRaw;
  const ty = hasH ? Math.max(my, Math.min(height - my, tyRaw)) : tyRaw;
  return [tx, ty];
}

// Fixed CSS-px constants for strictly screen-invariant ruler rendering.
export const RULER_STYLE_PX = Object.freeze({
  lineWidth: 1.5,
  tickHalf: 6,
  vertexRadius: 3,
  pillHeight: 20,
  pillPadX: 6,
  pillRadius: 4,
  reticleRadius: 5,
  fontSize: 11
});

const SQRT1_2 = Math.SQRT1_2;
const EPS = 1e-9;

export function cleanCoord(v) {
  if (!Number.isFinite(v)) return 0;
  const r = Math.round(v);
  const out = Math.abs(v - r) <= EPS ? r : v;
  return out === 0 ? 0 : out;
}

function cleanPoint(p) {
  return [cleanCoord(p[0]), cleanCoord(p[1])];
}

function formatDbuNum(v) {
  const n = cleanCoord(v);
  if (Number.isInteger(n)) return String(n);
  return n.toFixed(2).replace(/(\.\d*?[1-9])0+$/, '$1').replace(/\.0+$/, '');
}

export function formatRulerLength(dbuLen, dbuUm) {
  const n = Math.abs(Number(dbuLen));
  if (!Number.isFinite(n)) return '—';
  if (dbuFactor(dbuUm)) return formatUmValue(n, dbuUm, false) + ' µm';
  return formatDbuNum(n) + ' dbu';
}

export function segmentMetrics(p0, p1) {
  const dx = Math.abs(p1[0] - p0[0]);
  const dy = Math.abs(p1[1] - p0[1]);
  return { dx, dy, length: Math.hypot(dx, dy) };
}

export function polylineLength(points) {
  if (!Array.isArray(points) || points.length < 2) return 0;
  let total = 0;
  for (let i = 1; i < points.length; i++) {
    total += Math.hypot(points[i][0] - points[i - 1][0], points[i][1] - points[i - 1][1]);
  }
  return total;
}

export function formatSegmentLabel(p0, p1, dbuUm, compact = false) {
  const { dx, dy, length } = segmentMetrics(p0, p1);
  const main = formatRulerLength(length, dbuUm);
  if (compact || dx < 1e-6 || dy < 1e-6) return main;
  if (dbuFactor(dbuUm)) {
    return `${main} (Δx ${formatUmValue(dx, dbuUm, false)}, Δy ${formatUmValue(dy, dbuUm, false)})`;
  }
  return `${main} (Δx ${formatDbuNum(dx)}, Δy ${formatDbuNum(dy)})`;
}

export function formatTotalLabel(points, dbuUm) {
  return 'Σ ' + formatRulerLength(polylineLength(points), dbuUm);
}

// Compute the locked ray direction from `anchor` toward `target` under `angleMode`.
export function angleRay(anchor, target, angleMode) {
  if (!anchor || !target || angleMode === 'free') return null;
  const dx = target[0] - anchor[0];
  const dy = target[1] - anchor[1];
  if (Math.hypot(dx, dy) < EPS) return null;
  if (angleMode === '4way') {
    if (Math.abs(dx) >= Math.abs(dy)) {
      return { ox: anchor[0], oy: anchor[1], ux: dx >= 0 ? 1 : -1, uy: 0, axis: 'x' };
    }
    return { ox: anchor[0], oy: anchor[1], ux: 0, uy: dy >= 0 ? 1 : -1, axis: 'y' };
  }
  if (angleMode === '8way') {
    const sector = Math.round(Math.atan2(dy, dx) / (Math.PI / 4));
    const norm = ((sector % 8) + 8) % 8;
    const dirs = [
      [1, 0, 'x'],
      [SQRT1_2, SQRT1_2, 'diag'],
      [0, 1, 'y'],
      [-SQRT1_2, SQRT1_2, 'diag'],
      [-1, 0, 'x'],
      [-SQRT1_2, -SQRT1_2, 'diag'],
      [0, -1, 'y'],
      [SQRT1_2, -SQRT1_2, 'diag']
    ];
    const [ux, uy, axis] = dirs[norm];
    return { ox: anchor[0], oy: anchor[1], ux, uy, axis };
  }
  return null;
}

export function projectPointOnRay(ray, pt) {
  if (!ray) return cleanPoint(pt);
  if (ray.axis === 'x') return [cleanCoord(pt[0]), cleanCoord(ray.oy)];
  if (ray.axis === 'y') return [cleanCoord(ray.ox), cleanCoord(pt[1])];
  const dx = pt[0] - ray.ox;
  const dy = pt[1] - ray.oy;
  const sx = ray.ux >= 0 ? 1 : -1;
  const sy = ray.uy >= 0 ? 1 : -1;
  // Exact 45° orthogonal projection: ((dx*sx + dy*sy) * SQRT1_2) * SQRT1_2 = (dx*sx + dy*sy) / 2.
  const step = (dx * sx + dy * sy) / 2;
  return [cleanCoord(ray.ox + sx * step), cleanCoord(ray.oy + sy * step)];
}

export function constrainAngle(anchor, target, angleMode) {
  if (!anchor || !target || angleMode === 'free') return cleanPoint(target);
  const ray = angleRay(anchor, target, angleMode);
  if (!ray) return cleanPoint(anchor);
  return projectPointOnRay(ray, target);
}

function edgeElementSet(layer) {
  if (!layer.edgeElArr || !layer.edgeElArr.length) return null;
  if (!layer._snapEdgeEls) {
    layer._snapEdgeEls = new Set(layer.edgeElArr);
  }
  return layer._snapEdgeEls;
}

function closestPointOnSegment(px, py, x0, y0, x1, y1) {
  const vx = x1 - x0;
  const vy = y1 - y0;
  const l2 = vx * vx + vy * vy;
  if (l2 <= EPS * EPS) {
    const dx = px - x0;
    const dy = py - y0;
    return { x: x0, y: y0, t: 0, d2: dx * dx + dy * dy };
  }
  let t = ((px - x0) * vx + (py - y0) * vy) / l2;
  if (t < 0) t = 0;
  else if (t > 1) t = 1;
  const x = x0 + t * vx;
  const y = y0 + t * vy;
  const dx = px - x;
  const dy = py - y;
  return { x, y, t, d2: dx * dx + dy * dy };
}

export function isBitmapRulerScene(scene) {
  return !!(scene?.coverage || scene?.rgbaMode);
}

export function normalizeSnapSpec(snapSpec) {
  if (snapSpec && typeof snapSpec === 'object') {
    return { point: !!snapSpec.point, edge: !!snapSpec.edge };
  }
  if (snapSpec === 'both') return { point: true, edge: true };
  if (snapSpec === 'point') return { point: true, edge: false };
  if (snapSpec === 'edge') return { point: false, edge: true };
  return { point: false, edge: false };
}

export function snapName(point, edge) {
  if (point && edge) return 'both';
  if (point) return 'point';
  if (edge) return 'edge';
  return 'off';
}

// Compute exact world-space segments and standalone points for a selected object (`renderer.sel`),
// enabling temporary geometry snapping in bitmap mode without downloading scene vectors.
export function extractSelectionSnapGeometry(sel) {
  if (!sel || typeof sel !== 'object') return null;
  const segments = [];
  const points = [];
  const pushBox = (b) => {
    if (!Array.isArray(b) || b.length !== 4 || !b.every(Number.isFinite)) return;
    const [x0, y0, x1, y1] = b;
    if (Math.abs(x1 - x0) <= EPS && Math.abs(y1 - y0) <= EPS) {
      points.push([x0, y0]);
      return;
    }
    segments.push([x0, y0, x1, y0], [x1, y0, x1, y1], [x1, y1, x0, y1], [x0, y1, x0, y0]);
  };
  const pushPolyline = (pts, closed) => {
    const clean = pts.filter(
      (p, i) => Array.isArray(p) && p.length >= 2 && Number.isFinite(p[0]) && Number.isFinite(p[1]) &&
        (!i || Math.hypot(p[0] - pts[i - 1][0], p[1] - pts[i - 1][1]) > EPS)
    );
    if (!clean.length) return;
    if (clean.length === 1) {
      points.push([clean[0][0], clean[0][1]]);
      return;
    }
    const end = closed ? clean.length : clean.length - 1;
    for (let i = 0; i < end; i++) {
      const a = clean[i];
      const b = clean[(i + 1) % clean.length];
      if (Math.hypot(b[0] - a[0], b[1] - a[1]) > EPS) {
        segments.push([a[0], a[1], b[0], b[1]]);
      }
    }
  };

  if (sel.kind === 'text') {
    if (Array.isArray(sel.m) && sel.m.length === 6 && Number.isFinite(sel.x) && Number.isFinite(sel.y)) {
      points.push(apply(sel.m, sel.x, sel.y));
    } else if (Array.isArray(sel.wb) && sel.wb.length === 4 && sel.wb.every(Number.isFinite)) {
      points.push([(sel.wb[0] + sel.wb[2]) / 2, (sel.wb[1] + sel.wb[3]) / 2]);
    }
  } else if (sel.kind === 'el') {
    if (Array.isArray(sel.m) && sel.m.length === 6 && Array.isArray(sel.outline) && sel.outline.length) {
      const worldPts = sel.outline.map(([x, y]) => apply(sel.m, x, y));
      const strokeW = Math.abs(sel.stroke?.width ?? 0);
      if (sel.openPath && strokeW > 0 && worldPts.length >= 2) {
        // Compute stroked path boundary rails matching traceSelection in renderer.js.
        const p = worldPts.filter((pt, i) => !i || Math.hypot(pt[0] - worldPts[i - 1][0], pt[1] - worldPts[i - 1][1]) > EPS);
        if (p.length >= 2) {
          const scaleM = Math.hypot(sel.m[0], sel.m[1]) || 1;
          const h = (strokeW * scaleM) / 2;
          const dirs = p.slice(1).map(([x, y], i) => {
            const dx = x - p[i][0], dy = y - p[i][1], len = Math.hypot(dx, dy) || 1;
            return [dx / len, dy / len];
          });
          const rail = (i, side) => {
            const a = dirs[i - 1] ?? dirs[0], b = dirs[i] ?? a;
            const den = 1 + a[0] * b[0] + a[1] * b[1];
            const [nx, ny] = den < 1e-6 ? [-a[1], a[0]] : [-(a[1] + b[1]) / den, (a[0] + b[0]) / den];
            const pt = sel.stroke.pathtype;
            const ext = pt === 2 ? h : pt === 4 ? Number(i ? sel.stroke.end : sel.stroke.start) * scaleM : 0;
            const e = i === 0 ? -ext : i === p.length - 1 ? ext : 0;
            return [p[i][0] + nx * h * side + a[0] * e, p[i][1] + ny * h * side + a[1] * e];
          };
          const poly = [];
          for (let i = 0; i < p.length; i++) poly.push(rail(i, 1));
          for (let i = p.length - 1; i >= 0; i--) poly.push(rail(i, -1));
          pushPolyline(poly, true);
        } else {
          pushPolyline(worldPts, false);
        }
      } else {
        pushPolyline(worldPts, !sel.openPath);
      }
    } else if (sel.wb) {
      pushBox(sel.wb);
    }
  } else if (sel.kind === 'inst' || sel.kind === 'box') {
    if (sel.wb) pushBox(sel.wb);
    if (sel.eb && sel.eb !== sel.wb) pushBox(sel.eb);
  } else if (sel.wb) {
    pushBox(sel.wb);
  }

  return segments.length || points.length ? { segments, points } : null;
}

// Fast, deterministic visible-layer geometry snap engine.
// Supports independent point & edge toggles (4 combinations), vector scene geometry,
// and temporary selected-object snapping in bitmap mode.
export function findSnap(scene, frame, vis, worldPt, scale, snapSpec, opts = {}) {
  const {
    snapRadiusPx = DEFAULT_SNAP_RADIUS_PX,
    maxCandidates = DEFAULT_MAX_CANDIDATES,
    anchor = null,
    angleMode = 'free',
    selection = null,
    objectFilter = null
  } = opts;

  const rawRounded = [Math.round(worldPt[0]), Math.round(worldPt[1])];
  const ray = anchor && angleMode !== 'free' ? angleRay(anchor, worldPt, angleMode) : null;
  const fallbackPt = ray ? projectPointOnRay(ray, rawRounded) : rawRounded;
  const { point: wantPoint, edge: wantEdge } = normalizeSnapSpec(snapSpec);

  if ((!wantPoint && !wantEdge) || !scene || !(scale > 0)) {
    return { pt: fallbackPt, kind: 'none', refPt: null, distPx: Infinity };
  }

  const isBitmap = isBitmapRulerScene(scene);
  const selGeo = isBitmap ? extractSelectionSnapGeometry(selection) : null;
  if (isBitmap && !selGeo) {
    return { pt: fallbackPt, kind: 'none', refPt: null, distPx: Infinity };
  }
  if (!isBitmap && !frame?.inst) {
    return { pt: fallbackPt, kind: 'none', refPt: null, distPx: Infinity };
  }

  const tol = snapRadiusPx / scale;
  const tol2 = tol * tol;
  const constrained = ray ? projectPointOnRay(ray, worldPt) : worldPt;

  const qx0 = Math.min(worldPt[0], constrained[0]) - tol;
  const qy0 = Math.min(worldPt[1], constrained[1]) - tol;
  const qx1 = Math.max(worldPt[0], constrained[0]) + tol;
  const qy1 = Math.max(worldPt[1], constrained[1]) + tol;
  const queryBox = [qx0, qy0, qx1, qy1];

  // Track point candidates and edge candidates cleanly so vertex/midpoint beats general edge when equidistant,
  // while locked-ray edge intersections remain preferred over off-ray edge projections.
  let bestPoint = null;
  let bestRay = null;
  let bestEdge = null;
  let budget = maxCandidates;

  const evalPoint = (x, y, kind) => {
    const dRaw = Math.hypot(x - worldPt[0], y - worldPt[1]);
    const dCon = ray ? Math.hypot(x - constrained[0], y - constrained[1]) : dRaw;
    const dist = Math.min(dRaw, dCon);
    if (dist > tol) return;
    const distPx = dist * scale;
    // Prefer exact vertices over edge midpoints when equidistant.
    const score = kind === 'vertex' ? distPx : distPx + 1.5;
    if (!bestPoint || score < bestPoint.score - 1e-9) {
      const refPt = [cleanCoord(x), cleanCoord(y)];
      const pt = ray ? projectPointOnRay(ray, refPt) : refPt;
      bestPoint = { pt, kind, refPt, distPx, score };
    }
  };

  const considerSegment = (x0, y0, x1, y1) => {
    if (budget <= 0) return;
    budget--;
    const minX = x0 < x1 ? x0 : x1;
    const maxX = x0 > x1 ? x0 : x1;
    const minY = y0 < y1 ? y0 : y1;
    const maxY = y0 > y1 ? y0 : y1;
    if (maxX < qx0 || minX > qx1 || maxY < qy0 || minY > qy1) return;

    if (wantPoint) {
      evalPoint(x0, y0, 'vertex');
      evalPoint(x1, y1, 'vertex');
      evalPoint((x0 + x1) / 2, (y0 + y1) / 2, 'midpoint');
    }

    if (!wantEdge) return;

    // Edge snap: first test exact intersection of the locked ray with this segment.
    if (ray) {
      const sx = x1 - x0;
      const sy = y1 - y0;
      const denom = ray.ux * sy - ray.uy * sx;
      if (Math.abs(denom) > 1e-12) {
        const rx = x0 - ray.ox;
        const ry = y0 - ray.oy;
        const u = (rx * ray.uy - ry * ray.ux) / denom;
        if (u >= -1e-9 && u <= 1 + 1e-9) {
          const uc = Math.max(0, Math.min(1, u));
          const ix = cleanCoord(x0 + uc * sx);
          const iy = cleanCoord(y0 + uc * sy);
          const tRay = (ix - ray.ox) * ray.ux + (iy - ray.oy) * ray.uy;
          if (tRay >= -EPS) {
            const d2 = (ix - constrained[0]) ** 2 + (iy - constrained[1]) ** 2;
            if (d2 <= tol2) {
              const distPx = Math.sqrt(d2) * scale;
              const kind = uc <= 1e-6 || uc >= 1 - 1e-6 ? 'vertex' : 'edge';
              const score = kind === 'vertex' ? distPx : distPx + 2.5;
              if (!bestRay || score < bestRay.score - 1e-9) {
                const pt = [ix, iy];
                bestRay = { pt, kind, refPt: pt, distPx, score };
              }
            }
          }
        }
      }
    }

    // Closest point projection onto segment from cursor (and from constrained point if angle-locked).
    const cRaw = closestPointOnSegment(worldPt[0], worldPt[1], x0, y0, x1, y1);
    const cCon = ray ? closestPointOnSegment(constrained[0], constrained[1], x0, y0, x1, y1) : null;
    const hit = cCon && cCon.d2 < cRaw.d2 ? cCon : cRaw;
    if (hit.d2 <= tol2) {
      const distPx = Math.sqrt(hit.d2) * scale;
      const kind = hit.t <= 1e-6 || hit.t >= 1 - 1e-6 ? 'vertex' : 'edge';
      const score = kind === 'vertex' ? distPx : distPx + 2.5;
      if (!bestEdge || score < bestEdge.score - 1e-9) {
        const refPt = [cleanCoord(hit.x), cleanCoord(hit.y)];
        const pt = ray ? projectPointOnRay(ray, refPt) : refPt;
        bestEdge = { pt, kind, refPt, distPx, score };
      }
    }
  };

  if (isBitmap) {
    for (const [x0, y0, x1, y1] of selGeo.segments) {
      if (budget <= 0) break;
      considerSegment(x0, y0, x1, y1);
    }
    if (wantPoint) {
      for (const [px, py] of selGeo.points) {
        if (budget <= 0) break;
        budget--;
        evalPoint(px, py, 'vertex');
      }
    }
  } else {
    const ef = objectFilter ? effectiveObjectFilter(scene, objectFilter) : null;
    if (!ef || ef.shapes || ef.pins) {
      const filterEls = !!ef && (!ef.shapes || !ef.pins);
      const structs = scene.structs;
      for (const [si, ms] of frame.inst) {
        if (budget <= 0) break;
        const s = structs[si];
        if (!s || !s.layers?.length) continue;
        if (filterEls && !ef.shapes && !s.pinRanges?.length) continue;
        const sb = s.ownBbox || s.bbox;
        for (let mi = 0; mi < ms.length && budget > 0; mi++) {
          const m = ms[mi];
          if (sb && !overlap(xbox(m, sb), queryBox)) continue;
          for (let li = 0; li < s.layers.length && budget > 0; li++) {
            const layer = s.layers[li];
            if (vis && !vis[layer.l]) continue;
            const edgeEls = edgeElementSet(layer);

            const R = layer.rectsArr;
            if (R && R.length) {
              const rEls = layer.rectElArr;
              for (let i = 0, ri = 0; i < R.length && budget > 0; i += 4, ri++) {
                if (edgeEls && rEls && edgeEls.has(rEls[ri])) continue;
                if (filterEls && !allowsOwnElement(ef, s, rEls ? rEls[ri] : null, false)) continue;
                const lx0 = R[i], ly0 = R[i + 1], lx1 = R[i + 2], ly1 = R[i + 3];
                const p0 = apply(m, lx0, ly0);
                const p1 = apply(m, lx1, ly0);
                const p2 = apply(m, lx1, ly1);
                const p3 = apply(m, lx0, ly1);
                const rx0 = Math.min(p0[0], p1[0], p2[0], p3[0]);
                const rx1 = Math.max(p0[0], p1[0], p2[0], p3[0]);
                const ry0 = Math.min(p0[1], p1[1], p2[1], p3[1]);
                const ry1 = Math.max(p0[1], p1[1], p2[1], p3[1]);
                if (rx1 < qx0 || rx0 > qx1 || ry1 < qy0 || ry0 > qy1) {
                  budget--;
                  continue;
                }
                considerSegment(p0[0], p0[1], p1[0], p1[1]);
                considerSegment(p1[0], p1[1], p2[0], p2[1]);
                considerSegment(p2[0], p2[1], p3[0], p3[1]);
                considerSegment(p3[0], p3[1], p0[0], p0[1]);
              }
            }

            const E = layer.edgesArr;
            if (E && E.length) {
              const eEls = layer.edgeElArr;
              for (let i = 0, ei = 0; i < E.length && budget > 0; i += 4, ei++) {
                if (filterEls && !allowsOwnElement(ef, s, eEls ? eEls[ei] : null, false)) continue;
                const p0 = apply(m, E[i], E[i + 1]);
                const p1 = apply(m, E[i + 2], E[i + 3]);
                considerSegment(p0[0], p0[1], p1[0], p1[1]);
              }
            }

            const T = layer.trisArr;
            if (T && T.length) {
              const tEls = layer.triElArr;
              for (let i = 0, ti = 0; i < T.length && budget > 0; i += 6, ti++) {
                if (edgeEls && tEls && edgeEls.has(tEls[ti])) continue;
                if (filterEls && !allowsOwnElement(ef, s, tEls ? tEls[ti] : null, false)) continue;
                const p0 = apply(m, T[i], T[i + 1]);
                const p1 = apply(m, T[i + 2], T[i + 3]);
                const p2 = apply(m, T[i + 4], T[i + 5]);
                const tx0 = Math.min(p0[0], p1[0], p2[0]);
                const tx1 = Math.max(p0[0], p1[0], p2[0]);
                const ty0 = Math.min(p0[1], p1[1], p2[1]);
                const ty1 = Math.max(p0[1], p1[1], p2[1]);
                if (tx1 < qx0 || tx0 > qx1 || ty1 < qy0 || ty0 > qy1) {
                  budget--;
                  continue;
                }
                considerSegment(p0[0], p0[1], p1[0], p1[1]);
                considerSegment(p1[0], p1[1], p2[0], p2[1]);
                considerSegment(p2[0], p2[1], p0[0], p0[1]);
              }
            }
          }
        }
      }
    }
  }

  const edgeChosen = bestRay || bestEdge;
  let chosen = null;
  if (bestPoint && edgeChosen) {
    // Vertex / midpoint wins when equidistant or better scored than a general edge snap.
    chosen = bestPoint.score <= edgeChosen.score + 1e-9 ? bestPoint : edgeChosen;
  } else {
    chosen = bestPoint || edgeChosen;
  }
  if (!chosen) {
    return { pt: fallbackPt, kind: 'none', refPt: null, distPx: Infinity };
  }
  return { pt: chosen.pt, kind: chosen.kind, refPt: chosen.refPt, distPx: chosen.distPx };
}

// Pure DOM-free ruler state machine for unit testing and UI controller.
export function createRulerState() {
  const state = {
    active: false,
    visible: true,
    angle: '4way',
    snapPoint: true,
    snapEdge: false,
    mode: 'single',
    rulers: [],
    draft: null,
    hover: null,
    nextId: 1,
    lastRendered: null,

    get snap() {
      return snapName(state.snapPoint, state.snapEdge);
    },
    set snap(v) {
      state.setSnap(v);
    },

    setVisible(on) {
      const next = !!on;
      if (state.visible === next) return false;
      state.visible = next;
      if (!next && state.active) {
        state.active = false;
        state.draft = null;
        state.hover = null;
      }
      return true;
    },

    setActive(on) {
      const next = !!on;
      if (state.active === next) return false;
      state.active = next;
      if (next && !state.visible) {
        state.visible = true;
      }
      if (!next) {
        state.draft = null;
        state.hover = null;
      }
      return true;
    },

    toggle() {
      return state.setActive(!state.active);
    },

    setAngle(v) {
      if (!ANGLE_MODES.includes(v)) return false;
      state.angle = v;
      return true;
    },

    setSnapPoint(on) {
      const next = !!on;
      if (state.snapPoint === next) return false;
      state.snapPoint = next;
      return true;
    },

    setSnapEdge(on) {
      const next = !!on;
      if (state.snapEdge === next) return false;
      state.snapEdge = next;
      return true;
    },

    toggleSnapPoint() {
      state.snapPoint = !state.snapPoint;
      return true;
    },

    toggleSnapEdge() {
      state.snapEdge = !state.snapEdge;
      return true;
    },

    setSnap(v) {
      if (v && typeof v === 'object') {
        if ('point' in v) state.snapPoint = !!v.point;
        if ('edge' in v) state.snapEdge = !!v.edge;
        return true;
      }
      if (!SNAP_MODES.includes(v)) return false;
      const spec = normalizeSnapSpec(v);
      state.snapPoint = spec.point;
      state.snapEdge = spec.edge;
      return true;
    },

    setMode(v) {
      if (!RULER_MODES.includes(v)) return false;
      if (state.mode === v) return false;
      if (state.draft) {
        if (state.draft.points.length >= 2) state.finishDraft();
        else state.draft = null;
      }
      state.mode = v;
      return true;
    },

    count() {
      return state.rulers.length;
    },

    hasDraft() {
      return !!(state.draft && state.draft.points.length > 0);
    },

    anchor() {
      return state.draft?.points?.length ? state.draft.points[state.draft.points.length - 1] : null;
    },

    clearAll() {
      const had = state.rulers.length > 0 || !!state.draft;
      state.rulers = [];
      state.draft = null;
      return had;
    },

    placePoint(pt) {
      const p = cleanPoint(pt);
      if (!state.draft) {
        state.draft = { kind: state.mode, points: [p] };
        return { action: 'start', point: p };
      }
      const prev = state.draft.points[state.draft.points.length - 1];
      if (Math.hypot(p[0] - prev[0], p[1] - prev[1]) < 1e-9) {
        return { action: 'noop', point: p };
      }
      if (state.draft.kind === 'single') {
        const committed = { id: state.nextId++, kind: 'single', points: [state.draft.points[0], p] };
        state.rulers.push(committed);
        state.draft = null;
        return { action: 'commit', ruler: committed };
      }
      state.draft.points.push(p);
      return { action: 'append', point: p };
    },

    finishDraft() {
      if (!state.draft) return false;
      if (state.draft.points.length >= 2) {
        const committed = {
          id: state.nextId++,
          kind: state.draft.kind,
          points: state.draft.points.slice()
        };
        state.rulers.push(committed);
      }
      state.draft = null;
      return true;
    },

    cancelDraft() {
      if (!state.draft) return false;
      state.draft = null;
      return true;
    },

    undoDraft() {
      if (!state.draft || !state.draft.points.length) return false;
      if (state.draft.points.length > 1) {
        state.draft.points.pop();
      } else {
        state.draft = null;
      }
      return true;
    },

    handleEscape() {
      if (!state.active) return false;
      if (state.draft) {
        if (state.draft.kind === 'polyline' && state.draft.points.length >= 2) {
          state.finishDraft();
        } else {
          state.cancelDraft();
        }
        return true;
      }
      state.setActive(false);
      return true;
    },

    handleRightClick() {
      if (!state.active) return false;
      if (state.draft) {
        if (state.draft.kind === 'polyline' && state.draft.points.length >= 2) {
          state.finishDraft();
        } else {
          state.cancelDraft();
        }
      }
      return true;
    }
  };
  return state;
}

// Liang-Barsky screen-space segment clipping to prevent Canvas 2D overflow at extreme zoom.
function clipSegment(x0, y0, x1, y1, minX, minY, maxX, maxY) {
  const dx = x1 - x0;
  const dy = y1 - y0;
  let t0 = 0;
  let t1 = 1;
  const p = [-dx, dx, -dy, dy];
  const q = [x0 - minX, maxX - x0, y0 - minY, maxY - y0];
  for (let i = 0; i < 4; i++) {
    if (Math.abs(p[i]) < 1e-12) {
      if (q[i] < 0) return null;
    } else {
      const t = q[i] / p[i];
      if (p[i] < 0) {
        if (t > t1) return null;
        if (t > t0) t0 = t;
      } else {
        if (t < t0) return null;
        if (t < t1) t1 = t;
      }
    }
  }
  return [x0 + t0 * dx, y0 + t0 * dy, x0 + t1 * dx, y0 + t1 * dy];
}

function drawRoundedRect(ctx, x, y, w, h, r) {
  const rad = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + rad, y);
  ctx.lineTo(x + w - rad, y);
  ctx.quadraticCurveTo(x + w, y, x + w, y + rad);
  ctx.lineTo(x + w, y + h - rad);
  ctx.quadraticCurveTo(x + w, y + h, x + w - rad, y + h);
  ctx.lineTo(x + rad, y + h);
  ctx.quadraticCurveTo(x, y + h, x, y + h - rad);
  ctx.lineTo(x, y + rad);
  ctx.quadraticCurveTo(x, y, x + rad, y);
  ctx.closePath();
}

function rulerPalette() {
  const light = typeof document !== 'undefined' && document.documentElement?.dataset?.canvas === 'light';
  if (light) {
    return {
      stroke: '#0369a1',
      previewStroke: '#0284c7',
      pillBg: 'rgba(255, 255, 255, 0.94)',
      pillBorder: '#0369a1',
      pillFg: '#0f172a',
      totalBg: 'rgba(255, 251, 235, 0.96)',
      totalBorder: '#b45309',
      totalFg: '#78350f',
      snap: '#d97706',
      guide: 'rgba(217, 119, 6, 0.72)',
      aimHalo: 'rgba(255, 255, 255, 0.9)',
      aimStem: 'rgba(3, 105, 161, 0.58)',
      aimFingerBg: 'rgba(3, 105, 161, 0.12)',
      aimFingerStroke: 'rgba(3, 105, 161, 0.45)'
    };
  }
  return {
    stroke: '#38e8ff',
    previewStroke: '#7dd3fc',
    pillBg: 'rgba(11, 18, 32, 0.90)',
    pillBorder: '#38e8ff',
    pillFg: '#f8fafc',
    totalBg: 'rgba(28, 20, 8, 0.92)',
    totalBorder: '#fbbf24',
    totalFg: '#fef3c7',
    snap: '#fde047',
    guide: 'rgba(253, 224, 71, 0.70)',
    aimHalo: 'rgba(9, 15, 23, 0.88)',
    aimStem: 'rgba(125, 211, 252, 0.62)',
    aimFingerBg: 'rgba(56, 232, 255, 0.14)',
    aimFingerStroke: 'rgba(125, 211, 252, 0.48)'
  };
}

// Render all committed rulers, live rubber-band draft, labels, and snap reticle in fixed CSS px.
export function paintRulers(ctx, frame, state, dbuUm = null) {
  if (!state || state.visible === false) {
    if (state) state.lastRendered = null;
    return;
  }
  const hasAny = state.rulers.length > 0 || state.hasDraft() || (state.active && state.hover);
  if (!hasAny) {
    state.lastRendered = null;
    return;
  }

  const { W, H, dpr, v } = frame;
  const sx = (x) => (x - v.cx) * v.s + W / 2;
  const sy = (y) => H / 2 - (y - v.cy) * v.s;
  const pal = rulerPalette();
  const rendered = {
    segments: [],
    totals: [],
    snap: null,
    touchAim: null,
    lineWidth: RULER_STYLE_PX.lineWidth,
    pillHeight: RULER_STYLE_PX.pillHeight
  };

  ctx.save();
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.font = `600 ${RULER_STYLE_PX.fontSize}px ui-monospace, Consolas, monospace`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';

  const drawPill = (text, cx, cy, isTotal = false) => {
    const tw = ctx.measureText(text).width;
    const w = Math.ceil(tw + RULER_STYLE_PX.pillPadX * 2);
    const h = RULER_STYLE_PX.pillHeight;
    const x = Math.max(4, Math.min(W - w - 4, Math.round(cx - w / 2)));
    const y = Math.max(4, Math.min(H - h - 4, Math.round(cy - h / 2)));
    ctx.save();
    ctx.setLineDash([]);
    ctx.lineWidth = 1;
    drawRoundedRect(ctx, x + 0.5, y + 0.5, w - 1, h - 1, RULER_STYLE_PX.pillRadius);
    ctx.fillStyle = isTotal ? pal.totalBg : pal.pillBg;
    ctx.fill();
    ctx.strokeStyle = isTotal ? pal.totalBorder : pal.pillBorder;
    ctx.stroke();
    ctx.fillStyle = isTotal ? pal.totalFg : pal.pillFg;
    ctx.fillText(text, x + w / 2, y + h / 2 + 0.5);
    ctx.restore();
    return { text, x, y, w, h };
  };

  const drawTick = (px, py, nx, ny, color) => {
    if (px < -24 || px > W + 24 || py < -24 || py > H + 24) return;
    const tHalf = RULER_STYLE_PX.tickHalf;
    ctx.save();
    ctx.strokeStyle = color;
    ctx.lineWidth = RULER_STYLE_PX.lineWidth;
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(px - nx * tHalf, py - ny * tHalf);
    ctx.lineTo(px + nx * tHalf, py + ny * tHalf);
    ctx.stroke();
    ctx.restore();
  };

  const drawVertexDot = (px, py, color) => {
    if (px < -24 || px > W + 24 || py < -24 || py > H + 24) return;
    ctx.save();
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.arc(px, py, RULER_STYLE_PX.vertexRadius, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
  };

  const drawSegment = (p0, p1, { preview = false, isPoly = false, first = true, last = true } = {}) => {
    const x0 = sx(p0[0]), y0 = sy(p0[1]);
    const x1 = sx(p1[0]), y1 = sy(p1[1]);
    const clipped = clipSegment(x0, y0, x1, y1, -40, -40, W + 40, H + 40);
    if (!clipped) return;
    const [cx0, cy0, cx1, cy1] = clipped;
    const dx = x1 - x0;
    const dy = y1 - y0;
    const screenLen = Math.hypot(dx, dy);
    const color = preview ? pal.previewStroke : pal.stroke;

    ctx.save();
    ctx.strokeStyle = color;
    ctx.lineWidth = RULER_STYLE_PX.lineWidth;
    ctx.setLineDash(preview ? [5, 3] : []);
    ctx.beginPath();
    ctx.moveTo(cx0, cy0);
    ctx.lineTo(cx1, cy1);
    ctx.stroke();
    ctx.restore();

    if (screenLen > 1e-3) {
      const nx = -dy / screenLen;
      const ny = dx / screenLen;
      if (first) drawTick(x0, y0, nx, ny, color);
      if (last) drawTick(x1, y1, nx, ny, color);
      if (isPoly) {
        if (!first) drawVertexDot(x0, y0, color);
        if (!last) drawVertexDot(x1, y1, color);
      }
      const label = formatSegmentLabel(p0, p1, dbuUm, isPoly && screenLen < 120);
      const mx = (cx0 + cx1) / 2;
      const my = (cy0 + cy1) / 2;
      // Offset pill cleanly perpendicular to the segment so it never obscures the ruler line.
      const off = 14;
      const lx = mx + nx * off;
      const ly = my + ny * off;
      const box = drawPill(label, lx, ly, false);
      rendered.segments.push({ label, preview, ...box });
    }
  };

  const drawRulerPath = (pts, isPoly, previewLast = false) => {
    if (!pts.length) return;
    if (pts.length === 1) {
      const px = sx(pts[0][0]), py = sy(pts[0][1]);
      if (px >= -24 && px <= W + 24 && py >= -24 && py <= H + 24) {
        ctx.save();
        ctx.strokeStyle = pal.stroke;
        ctx.lineWidth = RULER_STYLE_PX.lineWidth;
        ctx.beginPath();
        ctx.moveTo(px - 6, py);
        ctx.lineTo(px + 6, py);
        ctx.moveTo(px, py - 6);
        ctx.lineTo(px, py + 6);
        ctx.stroke();
        ctx.restore();
      }
      return;
    }
    const segCount = pts.length - 1;
    for (let i = 0; i < segCount; i++) {
      drawSegment(pts[i], pts[i + 1], {
        preview: previewLast && i === segCount - 1,
        isPoly,
        first: i === 0,
        last: i === segCount - 1
      });
    }
    if (isPoly && pts.length >= 3) {
      const end = pts[pts.length - 1];
      const ex = sx(end[0]), ey = sy(end[1]);
      if (ex >= -80 && ex <= W + 80 && ey >= -80 && ey <= H + 80) {
        const totalLabel = formatTotalLabel(pts, dbuUm);
        const box = drawPill(totalLabel, ex + 8, ey - 18, true);
        rendered.totals.push({ label: totalLabel, preview: previewLast, ...box });
      }
    }
  };

  // 1) Committed rulers
  for (const r of state.rulers) {
    drawRulerPath(r.points, r.kind === 'polyline', false);
  }

  // 2) Active live draft + rubber-band preview
  if (state.draft && state.draft.points.length > 0) {
    const pts = state.draft.points.slice();
    const previewPt = state.hover?.pt;
    const hasPreview =
      previewPt &&
      Math.hypot(previewPt[0] - pts[pts.length - 1][0], previewPt[1] - pts[pts.length - 1][1]) > 1e-9;
    if (hasPreview) pts.push(previewPt);
    drawRulerPath(pts, state.draft.kind === 'polyline', hasPreview);
  }

  // 3) Crisp screen-invariant snap reticle when Ruler mode is active
  if (state.active && state.hover?.snap && state.hover.snap.kind !== 'none') {
    const snap = state.hover.snap;
    const px = sx(snap.pt[0]);
    const py = sy(snap.pt[1]);
    const r = RULER_STYLE_PX.reticleRadius;

    // Alignment projection guide when angle-lock projected an off-ray snap point onto the locked ray.
    if (snap.refPt) {
      const rx = sx(snap.refPt[0]);
      const ry = sy(snap.refPt[1]);
      if (Math.hypot(rx - px, ry - py) > 1.5) {
        ctx.save();
        ctx.strokeStyle = pal.guide;
        ctx.lineWidth = 1;
        ctx.setLineDash([3, 3]);
        ctx.beginPath();
        ctx.moveTo(rx, ry);
        ctx.lineTo(px, py);
        ctx.stroke();
        ctx.setLineDash([]);
        ctx.beginPath();
        ctx.moveTo(rx, ry - 3);
        ctx.lineTo(rx + 3, ry);
        ctx.lineTo(rx, ry + 3);
        ctx.lineTo(rx - 3, ry);
        ctx.closePath();
        ctx.stroke();
        ctx.restore();
      }
    }

    if (px >= -24 && px <= W + 24 && py >= -24 && py <= H + 24) {
      ctx.save();
      ctx.strokeStyle = pal.snap;
      ctx.fillStyle = pal.snap;
      ctx.lineWidth = RULER_STYLE_PX.lineWidth;
      ctx.setLineDash([]);
      if (snap.kind === 'vertex') {
        // Crisp square reticle + center dot for vertex snap.
        ctx.strokeRect(Math.round(px - r) + 0.5, Math.round(py - r) + 0.5, r * 2, r * 2);
        ctx.fillRect(Math.round(px - 1), Math.round(py - 1), 2, 2);
      } else if (snap.kind === 'midpoint') {
        // Diamond reticle for edge midpoint snap.
        ctx.beginPath();
        ctx.moveTo(px, py - r - 1);
        ctx.lineTo(px + r + 1, py);
        ctx.lineTo(px, py + r + 1);
        ctx.lineTo(px - r - 1, py);
        ctx.closePath();
        ctx.stroke();
      } else {
        // Circle + X reticle for edge snap.
        ctx.beginPath();
        ctx.arc(px, py, r, 0, Math.PI * 2);
        ctx.moveTo(px - r + 1, py - r + 1);
        ctx.lineTo(px + r - 1, py + r - 1);
        ctx.moveTo(px - r + 1, py + r - 1);
        ctx.lineTo(px + r - 1, py - r + 1);
        ctx.stroke();
      }
      ctx.restore();
      rendered.snap = { kind: snap.kind, px, py, radius: r };
    }
  }

  // 4) Touch aiming offset crosshair + subtle finger anchor ring + dashed guide stem
  if (state.active && state.hover?.touchAim) {
    const { finger, target } = state.hover.touchAim;
    const [fx, fy] = finger;
    const [tx, ty] = target;
    const snapped = !!(state.hover.snap && state.hover.snap.kind !== 'none');
    const spx = state.hover.pt ? sx(state.hover.pt[0]) : tx;
    const spy = state.hover.pt ? sy(state.hover.pt[1]) : ty;
    const fingerR = 10;
    const ringR = 8;
    const armOuter = 16;
    const armInner = 4;

    ctx.save();
    // Finger anchor ring
    ctx.fillStyle = pal.aimFingerBg;
    ctx.strokeStyle = pal.aimFingerStroke;
    ctx.lineWidth = 1.25;
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.arc(fx, fy, fingerR, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();

    // Dashed guide stem connecting finger ring edge to crosshair ring edge
    const stemDx = tx - fx;
    const stemDy = ty - fy;
    const stemLen = Math.hypot(stemDx, stemDy);
    if (stemLen > fingerR + ringR + 2) {
      const ux = stemDx / stemLen;
      const uy = stemDy / stemLen;
      ctx.strokeStyle = pal.aimStem;
      ctx.lineWidth = 1.25;
      ctx.setLineDash([3, 3]);
      ctx.beginPath();
      ctx.moveTo(fx + ux * fingerR, fy + uy * fingerR);
      ctx.lineTo(tx - ux * ringR, ty - uy * ringR);
      ctx.stroke();
    }

    // Subtle snap tether if snapped point differs from raw offset crosshair
    if (snapped && Math.hypot(spx - tx, spy - ty) > 2) {
      ctx.strokeStyle = pal.guide;
      ctx.lineWidth = 1;
      ctx.setLineDash([2, 2]);
      ctx.beginPath();
      ctx.moveTo(tx, ty);
      ctx.lineTo(spx, spy);
      ctx.stroke();
    }

    // Precision crosshair with contrasting halo
    const drawCrosshair = (strokeStyle, width) => {
      ctx.strokeStyle = strokeStyle;
      ctx.lineWidth = width;
      ctx.setLineDash([]);
      ctx.beginPath();
      ctx.arc(tx, ty, ringR, 0, Math.PI * 2);
      ctx.moveTo(tx - armOuter, ty);
      ctx.lineTo(tx - armInner, ty);
      ctx.moveTo(tx + armInner, ty);
      ctx.lineTo(tx + armOuter, ty);
      ctx.moveTo(tx, ty - armOuter);
      ctx.lineTo(tx, ty - armInner);
      ctx.moveTo(tx, ty + armInner);
      ctx.lineTo(tx, ty + armOuter);
      ctx.stroke();
    };
    drawCrosshair(pal.aimHalo, 3.2);
    drawCrosshair(snapped ? pal.snap : pal.stroke, 1.5);
    ctx.fillStyle = snapped ? pal.snap : pal.stroke;
    ctx.beginPath();
    ctx.arc(tx, ty, 1.5, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();

    rendered.touchAim = { finger: [fx, fy], target: [tx, ty], snapped };
  }

  ctx.restore();
  state.lastRendered = rendered;
}

// DOM controller for floating #rulerBar, #rulerToggle, and gesture/keyboard hooks.
export function createRulerController({ stage, renderer, onChange = null, onVisibleChange = null }) {
  const state = createRulerState();
  renderer.rulerState = state;

  const bar = node('div', '', 'ruler-bar');
  bar.id = 'rulerBar';
  bar.setAttribute('role', 'toolbar');
  bar.hidden = true;
  // Prevent pointer interactions on the floating toolbar from propagating to canvas/menus.
  bar.addEventListener('pointerdown', (e) => e.stopPropagation());

  const labels = {};
  const buttons = { angle: new Map(), snap: new Map(), mode: new Map() };

  function makeGroup(groupKey, zhTitle, enTitle, items, onSelect) {
    const wrap = node('div', '', 'ruler-group');
    wrap.dataset.rulerGroup = groupKey;
    const lbl = node('span', t(zhTitle, enTitle), 'ruler-group-label');
    labels[groupKey] = { el: lbl, zh: zhTitle, en: enTitle };
    const seg = node('div', '', 'ruler-seg');
    seg.setAttribute('role', 'group');
    for (const [val, zh, en] of items) {
      const btn = node('button', t(zh, en), 'ruler-seg-btn');
      btn.type = 'button';
      btn.dataset['ruler' + groupKey[0].toUpperCase() + groupKey.slice(1)] = val;
      btn.onclick = () => {
        onSelect(val);
        syncUi();
        (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
        onChange?.();
      };
      buttons[groupKey].set(val, { el: btn, zh, en });
      seg.append(btn);
    }
    wrap.append(lbl, seg);
    return wrap;
  }

  const bitmapMode = () => isBitmapRulerScene(renderer.scene);
  const bitmapHasSel = () => bitmapMode() && !!extractSelectionSnapGeometry(renderer.sel);
  const snapLocked = () => bitmapMode() && !bitmapHasSel();
  const effectiveSnap = () =>
    snapLocked() ? 'off' : snapName(state.snapPoint, state.snapEdge);
  const bitmapDisabledTooltip = () =>
    t(
      '位图模式下未选中对象时无法吸附；选中图形后可临时吸附，或切回矢量模式',
      'Snap is unavailable in bitmap mode without a selection; select a shape to snap temporarily, or switch to Vectors'
    );
  const bitmapSelectedTooltip = () =>
    t(
      '位图模式：当前仅吸附到已选中对象',
      'Bitmap mode: snapping to selected object only'
    );

  const angleGroup = makeGroup(
    'angle',
    '角度',
    'Angle',
    [
      ['4way', '四向', '4-Way'],
      ['8way', '八向', '8-Way'],
      ['free', '自由', 'Free']
    ],
    (v) => state.setAngle(v)
  );
  const snapGroup = makeGroup(
    'snap',
    '吸附',
    'Snap',
    [
      ['point', '吸附点', 'Point'],
      ['edge', '吸附边', 'Edge']
    ],
    (v) => {
      if (snapLocked()) return;
      if (v === 'point') state.toggleSnapPoint();
      else if (v === 'edge') state.toggleSnapEdge();
    }
  );
  const modeGroup = makeGroup(
    'mode',
    '模式',
    'Mode',
    [
      ['single', '单线段', 'Single'],
      ['polyline', '连续折线', 'Polyline']
    ],
    (v) => state.setMode(v)
  );

  const actions = node('div', '', 'ruler-actions');
  const doneBtn = node('button', '', 'ruler-act-btn ruler-done-btn');
  doneBtn.type = 'button';
  doneBtn.id = 'rulerDoneBtn';
  doneBtn.hidden = true;
  doneBtn.onclick = () => finishDraft();

  const undoBtn = node('button', '', 'ruler-act-btn');
  undoBtn.type = 'button';
  undoBtn.id = 'rulerUndoBtn';
  undoBtn.onclick = () => undoDraft();

  const clearBtn = node('button', '', 'ruler-act-btn');
  clearBtn.type = 'button';
  clearBtn.id = 'rulerClearBtn';
  clearBtn.onclick = () => clearAll();

  const exitBtn = node('button', '', 'ruler-act-btn');
  exitBtn.type = 'button';
  exitBtn.id = 'rulerExitBtn';
  exitBtn.onclick = () => setActive(false);

  actions.append(doneBtn, undoBtn, clearBtn, exitBtn);
  bar.append(
    angleGroup,
    node('span', '', 'ruler-sep'),
    snapGroup,
    node('span', '', 'ruler-sep'),
    modeGroup,
    node('span', '', 'ruler-sep'),
    actions
  );
  stage.append(bar);

  function relabel() {
    bar.setAttribute('aria-label', t('标尺工具栏', 'Ruler controls'));
    for (const info of Object.values(labels)) info.el.textContent = t(info.zh, info.en);
    for (const map of Object.values(buttons)) {
      for (const info of map.values()) info.el.textContent = t(info.zh, info.en);
    }
    doneBtn.textContent = t('完成', 'Done');
    tip(doneBtn, t('完成折线测量 · Enter', 'Finish polyline · Enter'));
    undoBtn.textContent = t('撤销', 'Undo');
    tip(undoBtn, t('撤销上一个草稿点或取消起点', 'Undo last draft point or cancel start'));
    clearBtn.textContent = t('清除', 'Clear');
    tip(clearBtn, t('清除所有标尺 · Shift+K', 'Clear all rulers · Shift+K'));
    exitBtn.textContent = t('退出', 'Exit');
    tip(exitBtn, t('退出标尺 · Esc', 'Exit ruler · Esc'));
    const toggleBtn = el('rulerToggle');
    if (toggleBtn) {
      tip(toggleBtn, (state.active ? t('退出标尺', 'Exit ruler') : t('标尺', 'Ruler')) + ' · K');
    }
    syncUi();
  }

  function syncUi() {
    const bitmap = bitmapMode();
    const hasSel = bitmap && !!extractSelectionSnapGeometry(renderer.sel);
    const locked = bitmap && !hasSel;
    const snapTip = locked ? bitmapDisabledTooltip() : hasSel ? bitmapSelectedTooltip() : '';
    bar.hidden = !state.active;
    stage.classList.toggle('ruler-active', state.active);
    const toggleBtn = el('rulerToggle');
    if (toggleBtn) {
      toggleBtn.setAttribute('aria-pressed', String(state.active));
      tip(toggleBtn, (state.active ? t('退出标尺', 'Exit ruler') : t('标尺', 'Ruler')) + ' · K');
    }
    for (const [val, info] of buttons.angle) {
      info.el.setAttribute('aria-pressed', String(state.angle === val));
    }
    for (const [val, info] of buttons.snap) {
      const pressed = !locked && (val === 'point' ? state.snapPoint : state.snapEdge);
      info.el.disabled = locked;
      info.el.setAttribute('aria-pressed', String(pressed));
      if (snapTip) {
        tip(info.el, snapTip);
      } else {
        info.el.removeAttribute?.('title');
        info.el.removeAttribute?.('aria-label');
      }
    }
    for (const [val, info] of buttons.mode) {
      info.el.setAttribute('aria-pressed', String(state.mode === val));
    }
    const canDone = !!(state.draft && state.draft.kind === 'polyline' && state.draft.points.length >= 2);
    doneBtn.hidden = !canDone;
    doneBtn.disabled = !canDone;
    undoBtn.disabled = !state.hasDraft();
    clearBtn.disabled = state.rulers.length === 0 && !state.hasDraft();
    if (locked && state.hover?.snap && state.hover.snap.kind !== 'none') {
      state.hover = {
        ...state.hover,
        pt: state.hover.pt,
        snap: { pt: state.hover.pt, kind: 'none', refPt: null, distPx: Infinity }
      };
      (renderer.drawOverlayOnly ?? renderer.frame)?.call(renderer);
    }
  }

  function resolveScreenPoint(sx, sy, opts = {}) {
    const snapRadiusPx = opts.snapRadiusPx ?? DEFAULT_SNAP_RADIUS_PX;
    const worldPt = renderer.toWorld(sx, sy);
    const snap = findSnap(
      renderer.scene,
      renderer.lastFrame,
      renderer.vis,
      worldPt,
      renderer.view.s,
      effectiveSnap(),
      {
        snapRadiusPx,
        anchor: state.anchor(),
        angleMode: state.angle,
        selection: renderer.sel,
        objectFilter: renderer.objectFilter
      }
    );
    return { pt: snap.pt, snap };
  }

  function stageSize() {
    const w = renderer.ov?.clientWidth || renderer.cv?.clientWidth || stage?.clientWidth || 0;
    const h = renderer.ov?.clientHeight || renderer.cv?.clientHeight || stage?.clientHeight || 0;
    return [w, h];
  }

  function setVisible(on) {
    const wasActive = state.active;
    if (!state.setVisible(on)) return false;
    if (wasActive !== state.active) syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onVisibleChange?.(state.visible);
    onChange?.();
    return true;
  }

  function setActive(on) {
    const wasVisible = state.visible;
    state.setActive(on);
    if (state.visible !== wasVisible) onVisibleChange?.(state.visible);
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
  }

  function toggle() {
    setActive(!state.active);
  }

  function clearAll() {
    state.clearAll();
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
  }

  function onMove(sx, sy) {
    if (!state.active || !renderer.scene) return null;
    const hit = resolveScreenPoint(sx, sy);
    state.hover = hit;
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    return hit;
  }

  function onLeave() {
    if (!state.hover) return;
    state.hover = null;
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  }

  function onClick(sx, sy) {
    if (!state.active || !renderer.scene) return false;
    const hit = resolveScreenPoint(sx, sy);
    state.hover = hit;
    state.placePoint(hit.pt);
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
    return true;
  }

  function onTouchAimMove(fx, fy) {
    if (!state.active || !renderer.scene) return null;
    const [w, h] = stageSize();
    const target = computeTouchAimTarget(fx, fy, w, h);
    const hit = resolveScreenPoint(target[0], target[1], { snapRadiusPx: TOUCH_SNAP_RADIUS_PX });
    state.hover = { ...hit, touchAim: { finger: [fx, fy], target } };
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    return state.hover;
  }

  function onTouchAimCommit(fx, fy, { aimed = true } = {}) {
    if (!state.active || !renderer.scene) return false;
    let pt;
    if (aimed) {
      const [w, h] = stageSize();
      const target = computeTouchAimTarget(fx, fy, w, h);
      pt = resolveScreenPoint(target[0], target[1], { snapRadiusPx: TOUCH_SNAP_RADIUS_PX }).pt;
    } else {
      pt = resolveScreenPoint(fx, fy, { snapRadiusPx: TOUCH_SNAP_RADIUS_PX }).pt;
    }
    state.placePoint(pt);
    state.hover = null;
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
    return true;
  }

  function onTouchAimCancel() {
    if (!state.hover) return false;
    state.hover = null;
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    return true;
  }

  function undoDraft() {
    if (!state.active || !state.undoDraft()) return false;
    if (state.hover?.touchAim) state.hover = null;
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
    return true;
  }

  function onDoubleClick() {
    if (!state.active) return false;
    if (state.draft?.kind === 'polyline') {
      state.finishDraft();
      syncUi();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
      onChange?.();
    }
    return true;
  }

  function onRightClick() {
    if (!state.active) return false;
    state.handleRightClick();
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
    return true;
  }

  function finishDraft() {
    if (!state.active || !state.draft) return false;
    state.finishDraft();
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
    return true;
  }

  function handleEscape() {
    if (!state.handleEscape()) return false;
    syncUi();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    onChange?.();
    return true;
  }

  relabel();
  syncUi();

  return {
    state,
    get active() {
      return state.active;
    },
    get visible() {
      return state.visible;
    },
    get angle() {
      return state.angle;
    },
    get snap() {
      return state.snap;
    },
    get snapPoint() {
      return state.snapPoint;
    },
    get snapEdge() {
      return state.snapEdge;
    },
    get effectiveSnap() {
      return effectiveSnap();
    },
    get mode() {
      return state.mode;
    },
    count: () => state.count(),
    hasDraft: () => state.hasDraft(),
    setVisible,
    setActive,
    toggle,
    setAngle: (v) => {
      state.setAngle(v);
      syncUi();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    },
    setSnap: (v) => {
      state.setSnap(v);
      syncUi();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    },
    setSnapPoint: (v) => {
      state.setSnapPoint(v);
      syncUi();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    },
    setSnapEdge: (v) => {
      state.setSnapEdge(v);
      syncUi();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    },
    setMode: (v) => {
      state.setMode(v);
      syncUi();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    },
    clearAll,
    resolveScreenPoint,
    onMove,
    onLeave,
    onClick,
    onTouchAimMove,
    onTouchAimCommit,
    onTouchAimCancel,
    undoDraft,
    onDoubleClick,
    onRightClick,
    finishDraft,
    handleEscape,
    relabel,
    syncUi
  };
}
