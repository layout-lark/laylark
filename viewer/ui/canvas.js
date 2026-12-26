// The layout canvas's pointer: drag to pan, wheel or pinch to zoom, right-drag a box to
// zoom to it, click to select, double-click to drill into a placement (with Ctrl or Shift,
// to show it alone); the coordinates under the pointer in μm.

import {st, $} from './state.js';
import {clickAt} from './selection.js';
import {drill} from './hierarchy.js';

export function setupCanvas() {
  const cv = $('stage'), ptrs = new Map();
  let drag = null, pinch = null, box = null;
  const r = () => st.renderer;
  const pos = e => { const b = cv.getBoundingClientRect(); return [e.clientX - b.left, e.clientY - b.top]; };
  cv.addEventListener('contextmenu', e => e.preventDefault());
  cv.addEventListener('pointerdown', e => {
    if (e.target.closest('.stale, .empty')) return;
    if (e.button === 2 && e.pointerType === 'mouse' && !ptrs.size) {   // the zoom box
      cv.setPointerCapture(e.pointerId);
      const [x, y] = pos(e);
      box = {id: e.pointerId, x0: x, y0: y};
      return;
    }
    if (e.button !== 0) return;
    cv.setPointerCapture(e.pointerId);
    const [x, y] = pos(e);
    ptrs.set(e.pointerId, [x, y]);
    if (ptrs.size === 1) drag = {x, y, moved: false};
    else if (ptrs.size === 2) {
      const [a, b] = [...ptrs.values()];
      pinch = {d: Math.hypot(a[0] - b[0], a[1] - b[1])}; drag = null;
    }
  });
  cv.addEventListener('pointermove', e => {
    const [x, y] = pos(e);
    if (box && e.pointerId === box.id) { r().setRubber([box.x0, box.y0, x, y]); return; }
    if (st.scene) {
      const [wx, wy] = r().toWorld(x, y), u = st.scene.dbu_um;
      $('coord').textContent = 'x ' + (wx * u).toFixed(3) + '  y ' + (wy * u).toFixed(3) + ' μm';
    }
    if (!ptrs.has(e.pointerId)) return;
    ptrs.set(e.pointerId, [x, y]);
    if (pinch && ptrs.size === 2) {
      const [a, b] = [...ptrs.values()], d = Math.hypot(a[0] - b[0], a[1] - b[1]);
      if (pinch.d > 0) r().zoomAt(d / pinch.d, (a[0] + b[0]) / 2, (a[1] + b[1]) / 2);
      pinch.d = d; return;
    }
    if (!drag) return;
    const dx = x - drag.x, dy = y - drag.y;
    if (!drag.moved && Math.hypot(dx, dy) < 4) return;
    drag.moved = true;
    r().panBy(dx, dy);
    drag.x = x; drag.y = y;
  });
  cv.addEventListener('pointerup', e => {
    if (box && e.pointerId === box.id) {
      const [x, y] = pos(e);
      r().setRubber(null);
      r().zoomToBox(box.x0, box.y0, x, y);
      box = null;
      return;
    }
    if (drag && !drag.moved && ptrs.size === 1) { const [x, y] = pos(e); clickAt(x, y); }
    ptrs.delete(e.pointerId);
    if (ptrs.size < 2) pinch = null;
    if (!ptrs.size) drag = null;
  });
  cv.addEventListener('pointercancel', e => {
    ptrs.delete(e.pointerId); drag = null; pinch = null;
    if (box) { box = null; r().setRubber(null); }
  });
  cv.addEventListener('dblclick', e => {
    if (!st.scene || e.target.closest('.stale, .empty')) return;
    const [x, y] = pos(e), inst = r().pick(x, y, 'level').find(h => h.kind === 'inst');
    if (inst) drill(inst, e.ctrlKey || e.metaKey || e.shiftKey);
  });
  cv.addEventListener('wheel', e => {
    e.preventDefault();
    const dy = e.deltaY * (e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? 400 : 1), [x, y] = pos(e);
    r().zoomAt(Math.exp(-dy * 0.0015), x, y);
  }, {passive: false});
  new ResizeObserver(() => r().frame()).observe(cv);
  matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => r().frame());
}
