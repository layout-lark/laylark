// Pure GDSII TEXT transform composition, physical/style/fixed-size layout,
// oriented bounding box (OBB) hit-testing, and Canvas2D rendering helpers.
import { apply } from './geometry.js';
import { dbuFactor } from './grid.js';
import { measureStickTextWidth, paintStickText, stickVerticalMetrics } from './stick-font.js';

export const MIN_PHYSICAL_TEXT_PX = 4;
export const MIN_VISIBLE_TEXT_PX = 2;
export const DEFAULT_TEXT_FONT = 'ui-monospace, Consolas, monospace';
export const SANS_TEXT_FONT = 'system-ui, -apple-system, "Segoe UI", sans-serif';
export const DEFAULT_TEXT_SIZE_UM = 1;
export const DEFAULT_TEXT_SIZE_PX = 11;
export const TEXT_FONT_MODES = Object.freeze(['stick', 'mono', 'sans', 'custom']);

export function createTextSettings() {
  return {
    fontMode: 'mono',
    customFont: '',
    defaultSizeUm: DEFAULT_TEXT_SIZE_UM,
    fixedSizePx: DEFAULT_TEXT_SIZE_PX
  };
}

export function normalizeTextSettings(raw = null) {
  const fontMode = TEXT_FONT_MODES.includes(raw?.fontMode) ? raw.fontMode : 'mono';
  const customFont =
    typeof raw?.customFont === 'string'
      ? raw.customFont.replace(/[\r\n;"\\]/g, '').trim().slice(0, 120)
      : '';
  const rawUm = Number(raw?.defaultSizeUm);
  const defaultSizeUm =
    Number.isFinite(rawUm) && rawUm > 0 ? Math.min(1000, Math.max(0.01, rawUm)) : DEFAULT_TEXT_SIZE_UM;
  const rawPx = Number(raw?.fixedSizePx);
  const fixedSizePx =
    Number.isFinite(rawPx) && rawPx > 0 ? Math.min(72, Math.max(6, Math.round(rawPx))) : DEFAULT_TEXT_SIZE_PX;
  return { fontMode, customFont, defaultSizeUm, fixedSizePx };
}

export function isDefaultTextSettings(settings) {
  const s = normalizeTextSettings(settings);
  return (
    s.fontMode === 'mono' &&
    s.customFont === '' &&
    s.defaultSizeUm === DEFAULT_TEXT_SIZE_UM &&
    s.fixedSizePx === DEFAULT_TEXT_SIZE_PX
  );
}

export function textSettingsKey(settings) {
  const s = normalizeTextSettings(settings);
  return `${s.fontMode}|${s.customFont}|${s.defaultSizeUm}|${s.fixedSizePx}`;
}

function formatCustomFontFamily(raw) {
  const clean = String(raw || '').replace(/[\r\n;"\\]/g, '').trim();
  if (!clean) return DEFAULT_TEXT_FONT;
  const quoted = clean
    .split(',')
    .map((part) => part.trim())
    .filter(Boolean)
    .map((part) => (/^[a-zA-Z0-9_-]+$/.test(part) ? part : `"${part.replace(/"/g, '')}"`))
    .join(', ');
  return quoted ? `${quoted}, ${DEFAULT_TEXT_FONT}` : DEFAULT_TEXT_FONT;
}

export function resolveEffectiveTextFont(textSettings, styleFont = null) {
  const cfg = normalizeTextSettings(textSettings);
  if (cfg.fontMode === 'stick') {
    return { isStick: true, fontFamily: DEFAULT_TEXT_FONT };
  }
  if (cfg.fontMode === 'sans') {
    return { isStick: false, fontFamily: SANS_TEXT_FONT };
  }
  if (cfg.fontMode === 'custom') {
    return { isStick: false, fontFamily: formatCustomFontFamily(cfg.customFont) };
  }
  const styleFam = typeof styleFont === 'string' && styleFont.trim() ? styleFont.trim() : null;
  return { isStick: false, fontFamily: styleFam || DEFAULT_TEXT_FONT };
}

const HORIZ_ALIGN = ['left', 'center', 'right'];
const VERT_ALIGN = ['top', 'middle', 'bottom'];

// Decode an 8-byte GDSII Real8 byte array (as emitted by `exact` query `transform.mag/angle`).
export function gdsReal8FromBytes(bytes) {
  if (!bytes || bytes.length !== 8) return null;
  const head = bytes[0] & 0xff;
  let mant = 0;
  for (let i = 1; i < 8; i++) mant = mant * 256 + (bytes[i] & 0xff);
  if (mant === 0) return 0;
  const sign = head & 0x80 ? -1 : 1;
  const exp = (head & 0x7f) - 64;
  const val = sign * (mant / 72057594037927936) * Math.pow(16, exp);
  return Number.isFinite(val) ? val : null;
}

export function textStringFromLogical(text) {
  if (typeof text === 'string') return text;
  if (text && typeof text.utf8 === 'string') return text.utf8;
  if (text && typeof text.bytes_hex === 'string') {
    const out = [];
    for (let i = 0; i + 1 < text.bytes_hex.length; i += 2) {
      out.push(parseInt(text.bytes_hex.slice(i, i + 2), 16));
    }
    try {
      return new TextDecoder('utf-8').decode(new Uint8Array(out));
    } catch {
      return '';
    }
  }
  return '';
}

export function textAttrsFromExact(element) {
  if (!element) return null;
  const hasPres = Number.isInteger(element.presentation);
  const tr = element.transform;
  if (!hasPres && !tr) return null;
  const flags = Number.isInteger(tr?.flags) ? tr.flags : 0;
  const mag = Array.isArray(tr?.mag) ? gdsReal8FromBytes(tr.mag) : typeof tr?.mag === 'number' ? tr.mag : null;
  const angle = Array.isArray(tr?.angle) ? (gdsReal8FromBytes(tr.angle) ?? 0) : typeof tr?.angle === 'number' ? tr.angle : 0;
  return {
    presentation: hasPres ? element.presentation : null,
    reflect: (flags & 0x8000) !== 0,
    absMag: (flags & 0x0004) !== 0,
    absAngle: (flags & 0x0002) !== 0,
    mag: mag != null && mag > 0 ? mag : null,
    angle
  };
}

export function presentationAlign(presentation) {
  if (!Number.isInteger(presentation)) return null;
  const h = HORIZ_ALIGN[presentation & 3] ?? 'left';
  const v = VERT_ALIGN[(presentation >> 2) & 3] ?? 'bottom';
  return { hAlign: h, vAlign: v };
}

// Compose a TEXT element's local attributes with its parent placement matrix `m`.
// Mirrors laylark-geom/src/records/fields.rs `TextFields::oriented`.
export function composeTextTransform(m, lx, ly, attrs = null, dbuUm = null) {
  const [wx, wy] = apply(m, lx, ly);
  const a = m[0], b = m[1], c = m[2], d = m[3];
  const parentScale = Math.hypot(a, b) || 1;
  const parentReflect = a * d - b * c < 0;
  const parentAngleDeg = Math.atan2(b, a) * (180 / Math.PI);

  const ownReflect = !!attrs?.reflect;
  const ownAngle = Number.isFinite(attrs?.angle) ? attrs.angle : 0;
  const ownMag = Number.isFinite(attrs?.mag) && attrs.mag > 0 ? attrs.mag : null;
  const absMag = !!attrs?.absMag;
  const absAngle = !!attrs?.absAngle;

  const reflect = parentReflect !== ownReflect;
  let angleDeg = absAngle
    ? ownAngle
    : parentReflect
      ? parentAngleDeg - ownAngle
      : parentAngleDeg + ownAngle;
  // Normalize cleanly to (-180, 180] and snap near-zero floating drift.
  angleDeg = ((((angleDeg + 180) % 360) + 360) % 360) - 180;
  if (Math.abs(angleDeg) < 1e-9 || Math.abs(Math.abs(angleDeg) - 180) < 1e-9) {
    angleDeg = Math.abs(angleDeg) < 1e-9 ? 0 : 180;
  }

  let heightDbu = null;
  if (ownMag != null) {
    const umPerDbu = dbuFactor(dbuUm);
    const baseDbu = umPerDbu ? ownMag / umPerDbu : ownMag;
    heightDbu = absMag ? baseDbu : baseDbu * parentScale;
  }

  return {
    wx,
    wy,
    parentScale,
    angleDeg,
    angleRad: angleDeg * (Math.PI / 180),
    reflect,
    heightDbu
  };
}

// Resolve final screen-space font, alignment, transform, and cross-only / too-small fallback
// for one visible text occurrence (shared by vector and RGBA overlay paths).
export function resolveTextRenderSpec({
  m,
  lx,
  ly,
  text,
  attrs = null,
  style = null,
  scale = 1,
  dbuUm = null,
  fixedSize = false,
  textSettings = null
}) {
  const cfg = normalizeTextSettings(textSettings);
  const composed = composeTextTransform(m, lx, ly, attrs, dbuUm);
  const str = text == null ? '' : String(text);
  const { isStick, fontFamily } = resolveEffectiveTextFont(cfg, style?.font);

  if (fixedSize) {
    return {
      wx: composed.wx,
      wy: composed.wy,
      text: str,
      fontPx: cfg.fixedSizePx,
      fontFamily,
      isStick,
      angleRad: 0,
      reflect: false,
      hAlign: 'left',
      vAlign: 'bottom',
      offsetX: 4,
      offsetY: -1,
      isPhysical: false,
      crossOnly: false,
      tooSmall: false
    };
  }

  const umPerDbu = dbuFactor(dbuUm);
  let fontPx = cfg.fixedSizePx;
  let isPhysical = false;
  if (composed.heightDbu != null) {
    fontPx = composed.heightDbu * scale;
    isPhysical = true;
  } else if (Number.isFinite(style?.size) && style.size > 0) {
    if (style.unit === 'um') {
      const sizeDbu = umPerDbu ? style.size / umPerDbu : style.size;
      fontPx = sizeDbu * composed.parentScale * scale;
      isPhysical = true;
    } else {
      fontPx = style.size;
    }
  } else if (umPerDbu) {
    // No GDS MAG and no explicit style text.size: default physical height (1 um by default),
    // scaling naturally with instance parentScale and viewport scale.
    const defaultDbu = cfg.defaultSizeUm / umPerDbu;
    fontPx = defaultDbu * composed.parentScale * scale;
    isPhysical = true;
  } else {
    // Scene has no physical DBU scale: fall back to screen-space fixedSizePx.
    fontPx = cfg.fixedSizePx;
  }

  const pres = presentationAlign(attrs?.presentation);
  const hAlign = pres ? pres.hAlign : 'left';
  const vAlign = pres ? pres.vAlign : 'bottom';
  const hasTransform = composed.angleRad !== 0 || composed.reflect;
  const plainAnchored = !isPhysical && !pres && !hasTransform;
  const offsetX = plainAnchored ? 4 : 0;
  const offsetY = plainAnchored ? -1 : 0;
  const tooSmall = isPhysical && fontPx < MIN_VISIBLE_TEXT_PX;
  const crossOnly = isPhysical && fontPx < MIN_PHYSICAL_TEXT_PX;

  return {
    wx: composed.wx,
    wy: composed.wy,
    text: str,
    fontPx,
    fontFamily,
    isStick,
    angleRad: composed.angleRad,
    reflect: composed.reflect,
    hAlign,
    vAlign,
    offsetX,
    offsetY,
    isPhysical,
    crossOnly,
    tooSmall
  };
}

export function fontString(fontPx, fontFamily = DEFAULT_TEXT_FONT) {
  const px = Math.max(1, Math.min(2048, fontPx));
  return `${px}px ${fontFamily}`;
}

export function computeTextObb(spec, sx, sy, measureWidth = null) {
  if (spec.crossOnly || !spec.text) {
    const r = 4;
    return {
      crossOnly: true,
      sx,
      sy,
      u0: -r,
      v0: -r,
      u1: r,
      v1: r,
      cos: 1,
      sin: 0,
      reflect: false,
      corners: [
        [sx - r, sy - r],
        [sx + r, sy - r],
        [sx + r, sy + r],
        [sx - r, sy + r]
      ],
      aabb: [sx - r, sy - r, sx + r, sy + r]
    };
  }

  const px = Math.max(1, Math.min(2048, spec.fontPx));
  const rawTw = spec.isStick
    ? measureStickTextWidth(
        spec.text,
        px,
        typeof measureWidth === 'function' ? (ch, fpx) => measureWidth(ch, fpx, DEFAULT_TEXT_FONT) : null
      )
    : typeof measureWidth === 'function'
      ? measureWidth(spec.text, px, spec.fontFamily)
      : spec.text.length * px * 0.62;
  const tw = Math.max(px * 0.5, rawTw);
  const th = px * 1.15;
  const ox = spec.offsetX;
  const oy = spec.offsetY;

  let u0, u1;
  if (spec.hAlign === 'center') {
    u0 = ox - tw / 2;
    u1 = ox + tw / 2;
  } else if (spec.hAlign === 'right') {
    u0 = ox - tw;
    u1 = ox;
  } else {
    u0 = ox;
    u1 = ox + tw;
  }

  let v0, v1;
  if (spec.isStick) {
    const sm = stickVerticalMetrics(px, spec.vAlign);
    u0 -= sm.halfStroke;
    u1 += sm.halfStroke;
    v0 = oy + sm.vTop;
    v1 = oy + sm.vBottom;
  } else if (spec.vAlign === 'top') {
    v0 = oy;
    v1 = oy + th;
  } else if (spec.vAlign === 'middle') {
    v0 = oy - th / 2;
    v1 = oy + th / 2;
  } else {
    v0 = oy - th;
    v1 = oy;
  }

  // Canvas rotation is -angleRad (world is Y-up, canvas is Y-down).
  const cos = Math.cos(-spec.angleRad);
  const sin = Math.sin(-spec.angleRad);
  const reflect = !!spec.reflect;
  const toScreen = (u, v) => {
    const vy = reflect ? -v : v;
    return [sx + u * cos - vy * sin, sy + u * sin + vy * cos];
  };
  const corners = [toScreen(u0, v0), toScreen(u1, v0), toScreen(u1, v1), toScreen(u0, v1)];
  let minX = corners[0][0],
    maxX = minX,
    minY = corners[0][1],
    maxY = minY;
  for (let i = 1; i < 4; i++) {
    const [cx, cy] = corners[i];
    if (cx < minX) minX = cx;
    if (cx > maxX) maxX = cx;
    if (cy < minY) minY = cy;
    if (cy > maxY) maxY = cy;
  }

  return {
    crossOnly: false,
    sx,
    sy,
    u0,
    v0,
    u1,
    v1,
    cos,
    sin,
    reflect,
    corners,
    aabb: [minX, minY, maxX, maxY]
  };
}

export function hitTestTextObb(obb, clickX, clickY, tolPx = 3) {
  if (!obb) return false;
  const dx = clickX - obb.sx;
  const dy = clickY - obb.sy;
  if (Math.hypot(dx, dy) <= Math.max(6, tolPx * 2)) return true;
  if (obb.crossOnly) return false;
  // Inverse rotation by +angleRad (transpose of [[cos, -sin], [sin, cos]]).
  const u = dx * obb.cos + dy * obb.sin;
  const vy = -dx * obb.sin + dy * obb.cos;
  const v = obb.reflect ? -vy : vy;
  return u >= obb.u0 - tolPx && u <= obb.u1 + tolPx && v >= obb.v0 - tolPx && v <= obb.v1 + tolPx;
}

export function paintTextOnCanvas(ctx, spec, sx, sy, color) {
  if (spec.tooSmall) return;
  ctx.strokeStyle = ctx.fillStyle = color;
  ctx.lineWidth = 1;
  ctx.beginPath?.();
  ctx.moveTo?.(sx - 3, sy);
  ctx.lineTo?.(sx + 3, sy);
  ctx.moveTo?.(sx, sy - 3);
  ctx.lineTo?.(sx, sy + 3);
  ctx.stroke?.();

  if (spec.crossOnly || !spec.text) return;
  if (spec.isStick) {
    if (spec.angleRad === 0 && !spec.reflect) {
      paintStickText(ctx, spec.text, sx + spec.offsetX, sy + spec.offsetY, spec.fontPx, spec.hAlign, spec.vAlign, spec.fontFamily);
      return;
    }
    ctx.save?.();
    ctx.translate?.(sx, sy);
    if (spec.angleRad) ctx.rotate?.(-spec.angleRad);
    if (spec.reflect) ctx.scale?.(1, -1);
    paintStickText(ctx, spec.text, spec.offsetX, spec.offsetY, spec.fontPx, spec.hAlign, spec.vAlign, spec.fontFamily);
    ctx.restore?.();
    return;
  }
  const font = fontString(spec.fontPx, spec.fontFamily);
  if (spec.angleRad === 0 && !spec.reflect) {
    if (ctx.font !== font) ctx.font = font;
    ctx.textAlign = spec.hAlign;
    ctx.textBaseline = spec.vAlign;
    ctx.fillText?.(spec.text, sx + spec.offsetX, sy + spec.offsetY);
    return;
  }
  ctx.save?.();
  ctx.translate?.(sx, sy);
  if (spec.angleRad) ctx.rotate?.(-spec.angleRad);
  if (spec.reflect) ctx.scale?.(1, -1);
  ctx.font = font;
  ctx.textAlign = spec.hAlign;
  ctx.textBaseline = spec.vAlign;
  ctx.fillText?.(spec.text, spec.offsetX, spec.offsetY);
  ctx.restore?.();
}

export function paintSelectedTextObb(ctx, obb, color, lineWidth = 2) {
  if (!obb) return;
  ctx.save?.();
  ctx.strokeStyle = color;
  ctx.lineWidth = lineWidth;
  ctx.setLineDash?.([]);
  const c = obb.corners;
  if (typeof ctx.beginPath === 'function') {
    ctx.beginPath();
    ctx.moveTo(c[0][0], c[0][1]);
    ctx.lineTo(c[1][0], c[1][1]);
    ctx.lineTo(c[2][0], c[2][1]);
    ctx.lineTo(c[3][0], c[3][1]);
    ctx.closePath();
    ctx.stroke();
    // Highlight the registration point cross clearly inside/at the anchor.
    ctx.lineWidth = Math.max(1.5, lineWidth * 0.75);
    ctx.beginPath();
    ctx.moveTo(obb.sx - 5, obb.sy);
    ctx.lineTo(obb.sx + 5, obb.sy);
    ctx.moveTo(obb.sx, obb.sy - 5);
    ctx.lineTo(obb.sx, obb.sy + 5);
    ctx.stroke();
  } else {
    const [x0, y0, x1, y1] = obb.aabb;
    ctx.strokeRect?.(x0, y0, Math.max(8, x1 - x0), Math.max(8, y1 - y0));
  }
  ctx.restore?.();
}
