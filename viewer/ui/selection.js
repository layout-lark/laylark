// Clicking and pointing, both ways between the layout and the source.
// - A click on the layout selects what is under the pointer (the smallest shape first; a
//   second click at the same place goes to the next one) and shows the place() that made
//   it in the source pane.
// - Picking is "穿透" (deep: any shape, through the hierarchy) or "层次" (level: the level
//   shown only, its own shapes and its direct placements; a placement is selected whole and
//   shows the @cell that made the structure it places).
// - The caret on a line of the source highlights what that line placed; on an @cell
//   definition, the placements of that cell in the level shown.
// - A selection is found again after a rebuild: by its structure, layer and source.

import {st, $} from './state.js';
import {sourceOf, sourceOfHit, sourcesInLines} from './scene.js';
import {showInfo} from './details.js';
import {refBox} from './render/geometry.js';
import {fileLabel} from './source-pane.js';

export const source = k => sourceOf(st.scene, k);

export function clickAt(sx, sy) {
  const hits = st.renderer.pick(sx, sy, st.mode), last = st.lastClick;
  const same = last && Math.hypot(last[0] - sx, last[1] - sy) < 5 && hits.length === st.hits.length
    && hits.every((h, i) => h.si === st.hits[i].si && h.el === st.hits[i].el && h.ri === st.hits[i].ri && h.kind === st.hits[i].kind);
  st.hitIdx = same && hits.length ? (st.hitIdx + 1) % hits.length : 0;
  st.hits = hits; st.lastClick = [sx, sy];
  select(hits[st.hitIdx] || null, true);
}

// Select a hit (or nothing); with `jump`, show its source line.
export function select(hit, jump) {
  st.sel = hit;
  st.renderer.select(hit);
  showInfo(hit);
  st.selLoc = null;
  st.pane.markFile = null;
  if (hit && st.scene) {
    // a placement selected whole shows where its structure was defined; a shape its place()
    const d = hit.kind === 'inst' ? definitionOf(st.scene.structs[instTarget(hit)]) : null;
    const loc = d ? d.loc : source(sourceOfHit(st.scene, hit)).loc;
    if (loc) {
      st.selLoc = loc; st.pane.markFile = loc.file;
      if (jump) {
        st.suppressCursor = true;               // the jump itself must not re-highlight
        st.pane.show(loc.file, loc.line, loc.col);
        st.suppressCursor = false;
        st.renderer.highlightSources(null);
        st.renderer.setMarks([]);
        $('cursor-info').textContent = '第 ' + loc.line + ' 行：' + (d ? d.what : '选中对象的 place()。');
      }
    }
  }
  applyMarks();
  st.pane.renderTabs();
}

// the structure an 'inst' hit places
export const instTarget = hit => st.scene.structs[hit.si].refs[hit.ri].s;

// Where a structure came from: its @cell, or the gds_file() call for an external one.
export function definitionOf(s) {
  if (s.external && s.external_loc)
    return {loc: s.external_loc, what: '外部 GDS ' + s.external_path + ' 中的结构 ' + s.original_strname + '，由这一行的 gds_file() 引入。'};
  if (s.cell_loc) return {loc: s.cell_loc, what: '@cell ' + s.cell + ' 的定义（结构 ' + s.name + '）。'};
  return null;
}

// The structures whose @cell definition head spans `line` of `file`: from the decorator to
// the `def` line, as the scene gives them (`cell_lines`: decorator, def, end of body).
export function cellsAtLine(file, line) {
  const S = st.scene.structs, out = [];
  for (let si = 0; si < S.length; si++) {
    const l = S[si].cell_loc, r = S[si].cell_lines;
    if (!l || l.file !== file) continue;
    const [a, b] = r || [l.line, l.line];   // a scene without cell_lines: the decorator only
    if (line >= a && line <= b) out.push(si);
  }
  return out;
}

// The world boxes of the direct placements of structures `set` in the level shown.
function placementsInLevel(set) {
  const S = st.scene.structs, L = st.renderer.level(), out = [];
  for (const r of L.roots) {
    const m = L.m || [1, 0, 0, 1, 0, 0];
    S[r].refs.forEach((ref, ri) => {
      if (!set.has(ref.s)) return;
      const b = refBox(S, r, ri, m);
      if (b) out.push(b);
    });
  }
  return out;
}

// The caret is on `line` of `file`: highlight what that line placed.
export function cursorAt(file, line) {
  if (st.suppressCursor || !st.scene || !line) return;
  const srcs = sourcesInLines(st.scene, file, line);
  const n = st.renderer.highlightSources(srcs);
  const cells = cellsAtLine(file, line), info = $('cursor-info');
  let text;
  if (!srcs) {
    if (file && file.endsWith('.spi')) text = '第 ' + line + ' 行：只读网表文件（' + fileLabel(file) + '）。';
    else text = '第 ' + line + ' 行：' + (st.stale ? '（版图已过期）' : '') + (cells.length ? '' : '本次求值没有从这一行放下图形。');
  } else text = '第 ' + line + ' 行：放下 ' + n.elements + ' 个图形'
    + (n.refs ? '、' + n.refs + ' 处结构放置' : '') + '（' + srcs.size + ' 次执行），版图上已高亮。'
    + (st.stale ? '版图已过期。' : '');
  if (cells.length) {
    const boxes = placementsInLevel(new Set(cells)), S = st.scene.structs;
    st.renderer.setMarks(boxes);
    text += '@cell ' + S[cells[0]].cell + ' 的定义（' + cells.map(si => '结构 ' + S[si].name).join('、') + '）：'
      + (boxes.length ? '当前层次里有 ' + boxes.length + ' 处直接放置，已用虚线框标出。' : '当前层次里没有它的直接放置。');
  } else st.renderer.setMarks([]);
  info.textContent = text;
}

// Run the caret's highlight again, e.g. after the level shown changed.
export function refreshCursor() {
  if (st.pane && st.pane.cur) cursorAt(st.pane.cur, st.pane.curLine);
}

export function applyMarks() {
  const marks = new Map(), cur = st.pane.cur;
  if (st.selLoc && st.selLoc.file === cur) marks.set(st.selLoc.line, 'sel');
  if (st.errLoc && st.errLoc.file === cur) marks.set(st.errLoc.line, 'err');
  st.pane.setMarks(marks);
}

// ---- keeping the selection over a rebuild -----------------------------------------------
// What the selection is, without indices of the scene it was made in.
export function selectionKey() {
  const h = st.sel, sc = st.scene;
  if (!h || !sc) return null;
  const S = sc.structs, s = source(sourceOfHit(sc, h));
  const path = h.path.map(g => Object.assign({name: S[g.si].name}, g));
  return {kind: h.kind, struct: S[h.si].name, ld: h.li != null ? sc.layers[h.li].ld.join('/') : null,
    loc: s.loc || null, seq: s.place_seq, path, x: h.x, y: h.y,
    child: h.kind === 'inst' ? S[instTarget(h)].name : null};
}

// Find a selection key in the scene shown; null when it is gone.
export function findSelection(key) {
  const sc = st.scene;
  if (!key || !sc) return null;
  const by = new Map(sc.structs.map((s, i) => [s.name, i]));
  const path = [];
  for (const g of key.path) {
    const si = by.get(g.name);
    if (si == null) return null;
    const seg = Object.assign({}, g, {si});
    delete seg.name;
    if (seg.ri != null) {
      const r = sc.structs[si].refs[seg.ri];
      if (!r) return null;
    }
    path.push(seg);
  }
  // a segment {si, ri} is reference ri of structure si; it places the structure of the
  // next segment, and the last one places the structure of the hit
  const target = g => g.ri == null ? g.si : sc.structs[g.si].refs[g.ri].s;
  for (let k = 0; k + 1 < path.length; k++) if (target(path[k]) !== path[k + 1].si) return null;
  if (key.kind === 'box') return null;      // a placement drawn as its box: depends on the zoom
  if (key.kind === 'inst') {                 // a placement selected whole in the level shown
    const g = path[path.length - 1], r = g.ri != null && sc.structs[g.si].refs[g.ri];
    if (!r || sc.structs[r.s].name !== key.child) return null;
    const m = st.renderer.matrixOf(path.slice(0, -1));
    return {kind: 'inst', si: g.si, ri: g.ri, i: g.i == null ? null : g.i, j: g.j == null ? null : g.j,
      wb: refBox(sc.structs, g.si, g.ri, m), eb: g.i != null ? refBox(sc.structs, g.si, g.ri, m, g.i, g.j) : null, m, path};
  }
  const si = by.get(key.struct);
  if (si == null || si !== target(path[path.length - 1])) return null;
  const li = sc.layers.findIndex(l => l.ld.join('/') === key.ld);
  if (li < 0) return null;
  const E = sc.structs[si].elemsArr;
  let best = null, bestD = Infinity;
  for (let el = 0; 2 * el < E.length; el++) {
    if (E[2 * el + 1] !== li) continue;
    const s = source(E[2 * el]);
    if (!key.loc || !s.loc || s.loc.file !== key.loc.file || s.place_seq !== key.seq) continue;
    const d = Math.abs(s.loc.line - key.loc.line) + (s.loc.col === key.loc.col ? 0 : 0.5);
    if (d < bestD) { best = el; bestD = d; }
  }
  if (best == null) return null;
  if (key.kind === 'text' && !sc.structs[si].texts.some(t => t[4] === best)) return null;
  return {kind: key.kind, si, el: best, li, path, m: st.renderer.matrixOf(path), x: key.x, y: key.y};
}
