// The structure tree and the level shown. The tree lists the output roots, then what each
// structure places, grouped by structure; a click shows that structure alone. A placement
// can also be drilled into in place, or shown alone (levels.js). The path over the drawing
// (the crumbs) goes back up. After a rebuild the level shown is found again by the
// structures' names.

import {st, $, el} from './state.js';
import {select, refreshCursor} from './selection.js';
import {TOP, drillIn, enter, back, atTop, crumbs, levelKey, restoreLevel as restoreLevelOf} from './levels.js';

function treeNode(si, chain) {
  const S = st.scene.structs, s = S[si], item = el('li');
  const groups = new Map();
  for (const r of s.refs) {
    if (r.s < 0) continue;
    const g = groups.get(r.s) || {n: 0, arrays: 0};
    g.n += (r.cols || 1) * (r.rows || 1); if (r.cols) g.arrays++;
    groups.set(r.s, g);
  }
  const open = el('button', s.name);
  open.type = 'button';
  open.title = '单独打开 ' + s.name + (s.cell ? '（@cell ' + s.cell + '）' : '') + (s.external ? '（外部 GDS）' : '');
  open.addEventListener('click', () => openStruct(chain.concat([si])));
  if (!groups.size) { item.append(open); return item; }
  const det = el('details'), sum = el('summary');
  sum.append(open, el('span', ' ' + groups.size + ' 种子结构', 'cnt'));
  det.append(sum);
  det.addEventListener('toggle', () => {
    if (!det.open || det.dataset.filled) return;
    det.dataset.filled = '1';
    const ul = el('ul');
    for (const [c, g] of groups) {
      const n = treeNode(c, chain.concat([si]));
      n.querySelector('button').after(el('span', ' ×' + g.n + (g.arrays ? '（阵列）' : ''), 'cnt'));
      ul.append(n);
    }
    det.append(ul);
  });
  item.append(det);
  return item;
}

export function renderTree() {
  const ul = $('tree');
  ul.replaceChildren();
  if (st.scene) for (const r of st.scene.roots) ul.append(treeNode(r, []));
}

export function openStruct(chain, keepView) {
  setLevel({entered: chain, path: null}, keepView);
}

// Show level `L` (levels.js). In-place levels keep the view; others fit unless `keepView`.
export function setLevel(L, keepView, keepSel) {
  st.level = L;
  const n = L.entered.length;
  st.renderer.setRoot(n ? L.entered[n - 1] : null, keepView || !!L.path);
  if (L.path) st.renderer.setContext(L.path);
  if (!keepSel) select(null);
  renderCrumbs();
  refreshCursor();
}

// Drill into the placement an 'inst' hit (or any hit's path) ends at: in place, or alone.
export function drill(hit, alone) {
  if (!st.scene || !hit || !hit.path || hit.path.length < 2) return false;
  const p = hit.kind === 'inst' ? hit.path : null;
  if (!p) return false;
  if (alone) setLevel(enter(st.scene.structs, st.level, p), false);
  else setLevel(drillIn(st.level, p), true);
  return true;
}

export function goBack() {
  if (!st.scene || atTop(st.level)) return false;
  const L = back(st.level);
  setLevel(L, !!st.level.path);           // leaving a structure shown alone fits its parent
  return true;
}

// The level shown, by the names of its structures, to find again in another scene.
export const levelNames = () => st.scene ? levelKey(st.scene.structs, st.level) : null;

export function restoreLevel(key) {
  setLevel(restoreLevelOf(st.scene.structs, st.scene.roots, key), true, true);
}

export function renderCrumbs() {
  const nav = $('crumbs');
  nav.replaceChildren();
  $('back').disabled = atTop(st.level);
  const cs = st.scene ? crumbs(st.scene.structs, st.level) : [{label: '输出根', level: TOP, kind: 'top'}];
  cs.forEach((c, k) => {
    if (k) nav.append(el('span', c.kind === 'inplace' ? '›' : '»'));
    const b = el('button', c.label, c.kind === 'inplace' ? 'inplace' : null);
    b.type = 'button';
    b.title = c.kind === 'inplace' ? '原位下钻的层次' : c.kind === 'enter' ? '单独打开的结构' : '全部输出根';
    if (k === cs.length - 1) b.setAttribute('aria-current', 'true');
    b.addEventListener('click', () => setLevel(c.level, c.level.entered.length === st.level.entered.length));
    nav.append(b);
  });
}
