// Manufacturing grid (`grid`) and database-unit grid (`dbu`) settings and canvas painter.
// Drawn in world dbu coordinates on the 2D overlay so both WebGL2 and Canvas 2D share it.
import { cssColor, rgba } from './palette.js';

export const MIN_GRID_PX = 8;

const DOT_PX = 2;
const DBU_DOT_PX = 1.5;
const MAX_GRID_STEPS = 4000;
const SAFE_INDEX_LIMIT = Number.MAX_SAFE_INTEGER - MAX_GRID_STEPS - 2;

function gcd(a, b) {
  let x = a < 0n ? -a : a;
  let y = b < 0n ? -b : b;
  while (y !== 0n) {
    const t = x % y;
    x = y;
    y = t;
  }
  return x || 1n;
}

export function parseRational(v) {
  if (v == null) return null;
  try {
    if (typeof v === 'object' && v.num != null && v.den != null) {
      const den = BigInt(v.den);
      if (den === 0n) return null;
      return reduceRational(BigInt(v.num), den);
    }
    if (typeof v === 'bigint') return { num: v, den: 1n };
    const text = typeof v === 'number' ? (Number.isFinite(v) ? String(v) : '') : String(v).trim();
    if (!text) return null;
    const frac = /^([+-]?\d+)\s*\/\s*(\d+)$/.exec(text);
    if (frac) return reduceRational(BigInt(frac[1]), BigInt(frac[2]));
    const dec = /^([+-]?)(\d+)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/.exec(text);
    if (!dec) return null;
    const sign = dec[1] === '-' ? -1n : 1n;
    const digits = dec[2] + (dec[3] ?? '');
    const exp = (dec[4] ? Number(dec[4]) : 0) - (dec[3]?.length ?? 0);
    if (!Number.isSafeInteger(exp) || Math.abs(exp) > 1000) return null;
    const raw = sign * BigInt(digits);
    return exp >= 0 ? reduceRational(raw * 10n ** BigInt(exp), 1n) : reduceRational(raw, 10n ** BigInt(-exp));
  } catch {
    return null;
  }
}

function reduceRational(num, den) {
  if (den === 0n) return null;
  const n = den < 0n ? -num : num;
  const d = den < 0n ? -den : den;
  const g = gcd(n, d);
  return { num: n / g, den: d / g };
}

export function rationalDiv(numRat, denRat) {
  const a = parseRational(numRat);
  const b = parseRational(denRat);
  if (!a || !b || b.num <= 0n || a.num <= 0n) return null;
  return reduceRational(a.num * b.den, a.den * b.num);
}

export function formatRational(rat) {
  const r = parseRational(rat);
  if (!r) return '—';
  const neg = r.num < 0n;
  const absNum = neg ? -r.num : r.num;
  let rem = r.den;
  let p2 = 0;
  let p5 = 0;
  while (rem % 2n === 0n) {
    rem /= 2n;
    p2++;
  }
  while (rem % 5n === 0n) {
    rem /= 5n;
    p5++;
  }
  if (rem !== 1n) return (neg ? '-' : '') + absNum.toString() + '/' + r.den.toString();
  const k = Math.max(p2, p5);
  const scaled = absNum * 2n ** BigInt(k - p2) * 5n ** BigInt(k - p5);
  if (k === 0) return (neg ? '-' : '') + scaled.toString();
  const s = scaled.toString().padStart(k + 1, '0');
  const intPart = s.slice(0, s.length - k);
  const fracPart = s.slice(s.length - k).replace(/0+$/, '');
  return (neg ? '-' : '') + (fracPart ? intPart + '.' + fracPart : intPart);
}

export function rationalRatio(numRat, denRat) {
  const r = rationalDiv(numRat, denRat);
  if (!r) return 1;
  const v = Number(r.num) / Number(r.den);
  return Number.isFinite(v) && v > 0 ? v : 1;
}

export function formatPitch(umRat, dbuCount = null) {
  const um = parseRational(umRat);
  const count = dbuCount != null ? parseRational(dbuCount) : null;
  if (!um || um.num <= 0n) return count ? formatRational(count) + ' dbu' : '—';
  const umText = formatRational(um);
  const phys =
    um.num < um.den
      ? formatRational({ num: um.num * 1000n, den: um.den }) + ' nm (' + umText + ' µm)'
      : umText + ' µm';
  return count ? phys + ' · ' + formatRational(count) + ' dbu' : phys;
}

export function dbuFactor(dbuUm) {
  const r = parseRational(dbuUm);
  if (!r || r.num <= 0n) return null;
  const f = Number(r.num) / Number(r.den);
  return Number.isFinite(f) && f > 0 ? f : null;
}

function decimalsFor(factor) {
  return Math.min(6, Math.max(2, Math.ceil(-Math.log10(factor))));
}

function trimFixed(v, dec) {
  const s = v.toFixed(dec);
  if (!s.includes('.')) return s;
  return s.replace(/(\.\d*?[1-9])0+$/, '$1').replace(/\.0+$/, '');
}

export function formatUmValue(dbuVal, dbuUm, fixed = false) {
  const n = Number(dbuVal);
  if (!Number.isFinite(n)) return '—';
  const f = dbuFactor(dbuUm);
  if (!f) return String(Math.round(n));
  const um = n * f;
  const dec = decimalsFor(f);
  const text = fixed ? um.toFixed(dec) : trimFixed(um, dec);
  return text === '-0' || /^-0\.0+$/.test(text) ? text.slice(1) : text;
}

export function formatUmCoords(x, y, dbuUm) {
  const f = dbuFactor(dbuUm);
  if (!f) return Math.round(x) + ', ' + Math.round(y) + ' dbu';
  return formatUmValue(x, dbuUm, true) + ', ' + formatUmValue(y, dbuUm, true) + ' µm';
}

export function formatUmBox(box, dbuUm) {
  if (!Array.isArray(box) || box.length < 4) return '—';
  return box.slice(0, 4).map((v) => formatUmValue(v, dbuUm, false)).join(', ');
}

export function formatUmSize(w, h, dbuUm, withUnit = true) {
  const unit = dbuFactor(dbuUm) ? ' µm' : ' dbu';
  return formatUmValue(w, dbuUm, false) + ' × ' + formatUmValue(h, dbuUm, false) + (withUnit ? unit : '');
}

export function formatUmArea(areaDbu2, dbuUm) {
  const r = parseRational(dbuUm);
  if (!r || r.num <= 0n) {
    const n = Number(areaDbu2);
    return Number.isFinite(n) ? String(areaDbu2) : '—';
  }
  const a = parseRational(areaDbu2);
  if (a) {
    const exact = reduceRational(a.num * r.num * r.num, a.den * r.den * r.den);
    const text = formatRational(exact);
    if (text !== '—' && !text.includes('/')) return text === '-0' ? '0' : text;
  }
  const n = Number(areaDbu2);
  if (!Number.isFinite(n)) return '—';
  const f = Number(r.num) / Number(r.den);
  if (!Number.isFinite(f) || f <= 0) return String(areaDbu2);
  const areaUm2 = n * f * f;
  const dec = Math.min(12, Math.max(6, 2 * decimalsFor(f)));
  const text = trimFixed(areaUm2, dec);
  return text === '-0' || /^-0\.0+$/.test(text) ? '0' : text;
}

// Integer multiple of `baseDbu` (1, 2, 5, 10, 20, 50, ...) whose screen pitch is >= minPx.
export function adaptiveStep(baseDbu, scale, minPx = MIN_GRID_PX) {
  const base = Number.isFinite(baseDbu) && baseDbu > 0 ? baseDbu : 1;
  if (!Number.isFinite(scale) || scale <= 0) return { step: base, mult: 1, majorMult: 5 };
  let mult = 1;
  for (let decade = 1; decade <= 1e12; decade *= 10) {
    for (const k of [1, 2, 5]) {
      mult = k * decade;
      if (base * mult * scale >= minPx) {
        let majorMult = mult * 5;
        for (let md = decade; md <= decade * 100; md *= 10) {
          for (const mk of [1, 2, 5]) {
            const cand = mk * md;
            if (cand >= mult * 5 && cand % mult === 0) {
              majorMult = cand;
              return { step: base * mult, mult, majorMult };
            }
          }
        }
        return { step: base * mult, mult, majorMult };
      }
    }
  }
  return { step: base * mult, mult, majorMult: mult * 5 };
}

export function dbuVisible(scale, minPx = MIN_GRID_PX) {
  return Number.isFinite(scale) && scale >= minPx;
}

export function createGridSettings() {
  return {
    shown: false,
    grid: { enabled: true, mode: 'dots' },
    dbu: { enabled: false, mode: 'dots' },
    origin: { enabled: false, style: 'crosshair' },
    axes: { enabled: false }
  };
}

let rowCanvas = null;

function safeRange(minW, maxW, step) {
  if (!Number.isFinite(minW) || !Number.isFinite(maxW) || !Number.isFinite(step) || step <= 0) return null;
  if (maxW < minW) return null;
  const maxAbs = Math.max(Math.abs(minW), Math.abs(maxW));
  if (maxAbs + step === maxAbs) return null;
  const i0 = Math.floor(minW / step);
  const i1 = Math.ceil(maxW / step);
  if (!Number.isFinite(i0) || !Number.isFinite(i1)) return null;
  if (Math.abs(i0) > SAFE_INDEX_LIMIT || Math.abs(i1) > SAFE_INDEX_LIMIT) return null;
  const span = i1 - i0;
  if (!Number.isFinite(span) || span < 0 || span > MAX_GRID_STEPS) return null;
  const count = Math.floor(span);
  if ((i0 + 1) * step - i0 * step <= 0) return null;
  return { i0, count };
}

function paintLayer(ctx, W, H, dpr, v, step, majorRatio, mode, dotColor, lineColor, majorColor, dotCssPx) {
  if (
    !Number.isFinite(W) ||
    !Number.isFinite(H) ||
    !Number.isFinite(dpr) ||
    !v ||
    !Number.isFinite(v.cx) ||
    !Number.isFinite(v.cy) ||
    !Number.isFinite(v.s) ||
    W <= 0 ||
    H <= 0 ||
    dpr <= 0 ||
    v.s <= 0
  )
    return false;
  const Wd = Math.max(1, Math.round(W * dpr));
  const Hd = Math.max(1, Math.round(H * dpr));
  const halfW = W / 2;
  const halfH = H / 2;
  const rx = safeRange(v.cx - halfW / v.s, v.cx + halfW / v.s, step);
  const ry = safeRange(v.cy - halfH / v.s, v.cy + halfH / v.s, step);
  if (!rx || !ry) return false;
  const px = (wx) => ((wx - v.cx) * v.s + halfW) * dpr;
  const py = (wy) => (halfH - (wy - v.cy) * v.s) * dpr;

  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  if (mode === 'dots') {
    const d = Math.max(1, Math.round(dotCssPx * dpr));
    const half = d / 2;
    if (typeof document !== 'undefined') {
      if (!rowCanvas) rowCanvas = document.createElement('canvas');
      if (rowCanvas.width !== Wd) rowCanvas.width = Wd;
      if (rowCanvas.height !== d) rowCanvas.height = d;
      const rc = rowCanvas.getContext('2d');
      rc.clearRect(0, 0, Wd, d);
      rc.fillStyle = dotColor;
      for (let k = 0; k <= rx.count; k++) {
        const x = Math.round(px((rx.i0 + k) * step) - half);
        if (x + d >= 0 && x <= Wd) rc.fillRect(x, 0, d, d);
      }
      for (let k = 0; k <= ry.count; k++) {
        const y = Math.round(py((ry.i0 + k) * step) - half);
        if (y + d >= 0 && y <= Hd) ctx.drawImage(rowCanvas, 0, y);
      }
    } else {
      ctx.fillStyle = dotColor;
      const xs = [];
      for (let k = 0; k <= rx.count; k++) {
        const x = Math.round(px((rx.i0 + k) * step) - half);
        if (x + d >= 0 && x <= Wd) xs.push(x);
      }
      for (let k = 0; k <= ry.count; k++) {
        const y = Math.round(py((ry.i0 + k) * step) - half);
        if (y + d < 0 || y > Hd) continue;
        for (const x of xs) ctx.fillRect(x, y, d, d);
      }
    }
  } else {
    const lw = Math.max(1, Math.round(dpr));
    const across = (p) => Math.round(p - lw / 2);
    for (const major of majorRatio ? [false, true] : [false]) {
      ctx.fillStyle = major ? majorColor : lineColor;
      for (let k = 0; k <= rx.count; k++) {
        const idx = rx.i0 + k;
        const isMajor = majorRatio ? idx % majorRatio === 0 : false;
        if (isMajor !== major) continue;
        const x = across(px(idx * step));
        if (x + lw >= 0 && x <= Wd) ctx.fillRect(x, 0, lw, Hd);
      }
      for (let k = 0; k <= ry.count; k++) {
        const idx = ry.i0 + k;
        const isMajor = majorRatio ? idx % majorRatio === 0 : false;
        if (isMajor !== major) continue;
        const y = across(py(idx * step));
        if (y + lw >= 0 && y <= Hd) ctx.fillRect(0, y, Wd, lw);
      }
    }
  }
  ctx.restore();
  return true;
}

function gridShade(alpha, fallback = '#ffffff') {
  if (typeof document === 'undefined') return fallback;
  const base = cssColor('--grid-color', fallback);
  const [r, g, b] = rgba(base, 1);
  return `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${alpha})`;
}

export function paintGrid(ctx, frame, settings, gridDbu = 1) {
  if (!settings?.shown) return { gridDrawn: false, dbuDrawn: false };
  const { W, H, dpr, v } = frame;
  let dbuDrawn = false;
  let gridDrawn = false;

  if (settings.dbu?.enabled && dbuVisible(v.s, MIN_GRID_PX)) {
    const dot = gridShade(0.24);
    const line = gridShade(0.09);
    dbuDrawn = paintLayer(ctx, W, H, dpr, v, 1, 0, settings.dbu.mode, dot, line, line, DBU_DOT_PX);
  }

  if (settings.grid?.enabled) {
    const { step, mult, majorMult } = adaptiveStep(gridDbu, v.s, MIN_GRID_PX);
    const dot = gridShade(0.36);
    const line = gridShade(0.14);
    const major = gridShade(0.28);
    const ratio = majorMult > mult ? Math.round(majorMult / mult) : 0;
    gridDrawn = paintLayer(ctx, W, H, dpr, v, step, ratio, settings.grid.mode, dot, line, major, DOT_PX);
  }

  return { gridDrawn, dbuDrawn };
}

// Render world origin marker and X/Y coordinate axes independently of grid auto-hide.
export function paintOriginAndAxes(ctx, frame, settings) {
  const showAxes = !!settings?.axes?.enabled;
  const showOrigin = !!settings?.origin?.enabled;
  if (!showAxes && !showOrigin) return { axesDrawn: false, originDrawn: false };
  const { W, H, dpr, v } = frame;
  if (!Number.isFinite(W) || !Number.isFinite(H) || !Number.isFinite(dpr) || !v || !Number.isFinite(v.cx) || !Number.isFinite(v.cy) || !Number.isFinite(v.s) || v.s <= 0) {
    return { axesDrawn: false, originDrawn: false };
  }
  const ox = (0 - v.cx) * v.s + W / 2;
  const oy = H / 2 - (0 - v.cy) * v.s;
  let axesDrawn = false;
  let originDrawn = false;

  ctx.save();
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  if (showAxes) {
    ctx.strokeStyle = gridShade(0.45);
    ctx.lineWidth = 1;
    ctx.setLineDash([]);
    ctx.beginPath();
    if (ox >= -1 && ox <= W + 1) {
      const sx = Math.round(ox) + 0.5;
      ctx.moveTo(sx, 0);
      ctx.lineTo(sx, H);
      axesDrawn = true;
    }
    if (oy >= -1 && oy <= H + 1) {
      const sy = Math.round(oy) + 0.5;
      ctx.moveTo(0, sy);
      ctx.lineTo(W, sy);
      axesDrawn = true;
    }
    if (axesDrawn) ctx.stroke();
  }
  if (showOrigin && ox >= -16 && ox <= W + 16 && oy >= -16 && oy <= H + 16) {
    ctx.strokeStyle = gridShade(0.92);
    ctx.lineWidth = 1.5;
    ctx.setLineDash([]);
    const cx = Math.round(ox) + 0.5;
    const cy = Math.round(oy) + 0.5;
    ctx.beginPath();
    if (settings.origin.style === 'circle-x') {
      const r = 7;
      const d = 4.9;
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.moveTo(cx - d, cy - d);
      ctx.lineTo(cx + d, cy + d);
      ctx.moveTo(cx - d, cy + d);
      ctx.lineTo(cx + d, cy - d);
    } else {
      const arm = 10;
      ctx.moveTo(cx - arm, cy);
      ctx.lineTo(cx + arm, cy);
      ctx.moveTo(cx, cy - arm);
      ctx.lineTo(cx, cy + arm);
    }
    ctx.stroke();
    originDrawn = true;
  }
  ctx.restore();
  return { axesDrawn, originDrawn };
}
