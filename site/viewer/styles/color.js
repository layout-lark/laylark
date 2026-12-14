// Colour arithmetic of laylark-layer-styles/1 (viewer/style-format.md 8.2): KLayout's
// brightness, WCAG contrast, and the deterministic OKLCH adjustment that makes the media
// variants nobody wrote. Colours are integers 0xrrggbb. No DOM: shared by the viewer, the
// reference rasterizer and node.

export const BG = {dark: 0x000000, light: 0xffffff, print: 0xffffff};

export function parseHex(s) {
  return typeof s === 'string' && /^#[0-9a-fA-F]{6}$/.test(s) ? parseInt(s.slice(1), 16) : null;
}

export const hex = c => '#' + (c >>> 0).toString(16).padStart(6, '0');
export const rgbOf = c => [c >> 16 & 255, c >> 8 & 255, c & 255];
export const pack = (r, g, b) => (r << 16) | (g << 8) | b;

// KLayout's brighter(): x in -255..255, per 8-bit channel.
export function brighten(c, x) {
  if (!x) return c;
  const f = Math.LN2 / 128;
  return pack(...rgbOf(c).map(v => {
    if (x < 0) { const k = Math.floor(256 * Math.exp(f * x) + 0.5); return Math.floor(k * v / 256); }
    const k = Math.floor(256 * Math.exp(-f * x) + 0.5);
    return 255 - Math.floor(k * (255 - v) / 256);
  }));
}

const lin = v => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
const enc = v => v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055;

export function luminance(c) {
  const [r, g, b] = rgbOf(c).map(lin);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a, b) {
  const x = luminance(a), y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

// sRGB (linear) <-> OKLab, Ottosson's matrices
function toOklab(c) {
  const [r, g, b] = rgbOf(c).map(lin);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s];
}

function fromOklab(L, a, b) {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.2914855480 * b) ** 3;
  return [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s];
}

const inGamut = rgb => rgb.every(v => v >= -1e-9 && v <= 1 + 1e-9);

// the 8-bit colour of OKLCH (L, C, h), C bisected down into the sRGB gamut
function fromLch(L, C, h) {
  const at = c => fromOklab(L, c * Math.cos(h), c * Math.sin(h));
  let rgb = at(C);
  if (!inGamut(rgb)) {
    let lo = 0, hi = C;
    for (let i = 0; i < 16; i++) { const mid = (lo + hi) / 2; if (inGamut(at(mid))) lo = mid; else hi = mid; }
    rgb = at(lo);
  }
  return pack(...rgb.map(v => Math.round(Math.min(1, Math.max(0, enc(Math.min(1, Math.max(0, v))))) * 255)));
}

// Colour `c` made to contrast at least 3:1 with background `bg` (style-format.md 6, 8.2):
// unchanged when it already does; else, keeping the hue, its lightness bisected towards
// black (light background) or white (dark background), chroma scaled with lightness.
export function adjust(c, bg) {
  if (contrast(c, bg) >= 3) return c;
  const [L0, a, b] = toOklab(c), C0 = Math.hypot(a, b), h = Math.atan2(b, a);
  const darken = luminance(bg) > 0.5;
  const at = L => fromLch(L, L0 > 0 ? C0 * L / L0 : 0, h);
  let lo = darken ? 0 : L0, hi = darken ? L0 : 1;
  for (let i = 0; i < 16; i++) {
    const mid = (lo + hi) / 2, ok = contrast(at(mid), bg) >= 3;
    if (darken ? ok : !ok) lo = mid; else hi = mid;
  }
  return at(darken ? lo : hi);
}
