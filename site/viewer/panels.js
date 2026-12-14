// The page's frames: the side tabs (layers, structures), the bottom tabs (details,
// problems) and the splitter between the source and the layout.

import {$} from './state.js';

export function showBottom(which) {
  for (const b of document.querySelectorAll('[data-bottom]')) b.setAttribute('aria-selected', String(b.dataset.bottom === which));
  $('info').hidden = which !== 'info';
  $('problems').hidden = which !== 'problems';
  $('warnings').hidden = which !== 'warnings';
}

export function showSide(which) {
  for (const b of document.querySelectorAll('[data-side]')) b.setAttribute('aria-selected', String(b.dataset.side === which));
  $('side-layers').hidden = which !== 'layers';
  $('side-tree').hidden = which !== 'tree';
}

export function setupPanels() {
  for (const b of document.querySelectorAll('[data-side]')) b.addEventListener('click', () => showSide(b.dataset.side));
  for (const b of document.querySelectorAll('[data-bottom]')) b.addEventListener('click', () => showBottom(b.dataset.bottom));
  const sp = $('splitter');
  let on = false;
  sp.addEventListener('pointerdown', e => { on = true; sp.setPointerCapture(e.pointerId); sp.classList.add('drag'); });
  sp.addEventListener('pointermove', e => {
    if (!on) return;
    const r = $('app').getBoundingClientRect();
    document.documentElement.style.setProperty('--left-w', Math.max(240, Math.min(r.width - 320, e.clientX - r.left)) + 'px');
  });
  const stop = () => { on = false; sp.classList.remove('drag'); };
  sp.addEventListener('pointerup', stop);
  sp.addEventListener('pointercancel', stop);
}
