// CSS colours resolved for drawing. Layer colours come from the resolved styles
// (viewer/styles/resolve.js).

let colorCtx = null;
const memo = new Map();

// Any CSS colour as [r, g, b, a] in 0..1.
export function rgba(css, a) {
  let n = memo.get(css);
  if (n === undefined) {
    if (!colorCtx) colorCtx = document.createElement('canvas').getContext('2d');
    colorCtx.fillStyle = '#000';
    colorCtx.fillStyle = css;
    const v = colorCtx.fillStyle;   // '#rrggbb', or 'rgba(...)' for colours with alpha
    n = v[0] === '#' ? parseInt(v.slice(1), 16)
      : (([r, g, b]) => (r << 16) | (g << 8) | b)(v.match(/\d+/g).map(Number));
    memo.set(css, n);
  }
  return [(n >> 16 & 255) / 255, (n >> 8 & 255) / 255, (n & 255) / 255, a];
}

// A CSS custom property of the page as a plain colour (light-dark() resolved), via a probe.
let probe = null;
export function cssColor(name, fallback) {
  if (!probe) {
    probe = document.createElement('span');
    probe.style.display = 'none';
    document.body.append(probe);
  }
  probe.style.color = fallback;
  probe.style.color = `var(${name}, ${fallback})`;
  return getComputedStyle(probe).color || fallback;
}
