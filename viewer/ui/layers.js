// Layer styles on the page and the layer panel. The shell lists candidate style files of
// the project (shell.styles); discover.js chooses; resolve.js resolves them with the user
// level (the panel's own switches, kept in localStorage per tech package) for the scene and
// the page's theme; the renderer draws the result. The panel lists the entries of the
// styles by panel and group (viewer/style-format.md 5), with where each value comes from.

import {st, $, el} from './state.js';
import {resolve, BATCH1} from '../styles/resolve.js';
import {chooseStyles, loadUser, setUser, userKey, toolOf, toolKey} from '../styles/discover.js';
import {hex} from '../styles/color.js';
import {createTarget, paint, step, box} from '../styles/raster.js';
import {rgba, cssColor} from './render/palette.js';

const STEP = {explicit: '显式指定', project: '项目配置', tool_config: '工艺实现的 tool_config'};
const LEVEL = {auto: '默认样式', pdk: 'PDK', project: '项目', user: '本机'};
const store = {
  get: k => { try { return localStorage.getItem(k); } catch { return null; } },
  set: (k, v) => { try { localStorage.setItem(k, v); } catch { /* not kept */ } },
};
// "name (L, D)" of a scene layer, for the details of a selection
export function layerLabel(l) {
  const ld = '(' + l.ld[0] + ', ' + l.ld[1] + ')';
  return l.names.length ? l.names[0] + ' ' + ld : ld;
}

const styles = {found: null, project: null, panel: 0, all: false, res: null, choice: null, forced: null, asked: new Set()};

// Use these style files instead of the shell's (window.laylark.loadScene, for tests).
export function forceStyles(files) { styles.forced = files; }

// The candidate style files of project `id` (asked once per opening).
export async function loadStyles(id, again = false) {
  if (!again) { styles.found = null; styles.project = id; styles.panel = 0; styles.asked = new Set(); }
  if (!st.shell.styles) return;
  try { styles.found = await st.shell.styles(id); } catch (e) {
    styles.found = {candidates: [], project: null, error: e.message};
  }
  if (styles.project === id && st.scene) applyStyles();
}

// the medium of the page's theme: the canvas background's lightness
function medium() {
  const c = rgba(cssColor('--canvas', '#f7f8fb'), 1);
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2] > 0.5 ? 'light' : 'dark';
}

// Resolve the styles for the scene shown and hand them to the renderer.
export function applyStyles() {
  const sc = st.scene;
  if (!sc) return;
  const tech = sc.tech || null;
  const choice = styles.forced ? {files: styles.forced, chosen: {step: 'explicit', name: styles.forced[0] ? styles.forced[0].name : '-'}, problems: []}
    : chooseStyles(styles.found, tech);
  // a build named a tool_config file the shell had not listed: ask once more for it
  const key = toolKey(toolOf(tech));
  if (choice.missing && styles.found && !styles.asked.has(key)) {
    styles.asked.add(key);
    loadStyles(styles.project, true);
  }
  const user = loadUser(store, tech);
  const files = choice.files.concat(user.layers.length ? [{level: 'user', name: '本机', doc: user}] : []);
  const res = resolve({files, scene: sc, medium: medium(), supports: BATCH1});
  res.problems = choice.problems.concat(res.problems);
  styles.res = res; styles.choice = choice;
  st.renderer.setStyles(res);
  renderLayers();
}

function setVisible(ids, on) {
  const tech = st.scene.tech || null;
  let doc = loadUser(store, tech);
  for (const id of ids) doc = setUser(doc, id, 'visible', on);
  store.set(userKey(tech), JSON.stringify(doc));
  applyStyles();
}

function restore(id) {
  const tech = st.scene.tech || null;
  store.set(userKey(tech), JSON.stringify(setUser(loadUser(store, tech), id, 'visible', undefined)));
  applyStyles();
}

// a small picture of a pass: its fill (pattern included) and frame on the canvas colour
function swatch(ps, res) {
  const dpr = Math.max(1, Math.round(window.devicePixelRatio || 1)), n = 14 * dpr;
  const c = el('canvas', null, 'sw');
  c.width = c.height = n;
  const bgc = rgba(cssColor('--canvas', '#f7f8fb'), 1);
  const t = createTarget(n, n, (Math.round(bgc[0] * 255) << 16) | (Math.round(bgc[1] * 255) << 8) | Math.round(bgc[2] * 255));
  if (ps && ps.fill != null) { step(t); box(t, paint(ps.fill, ps.opacity, ps.pattern != null ? res.patterns[ps.pattern] : null, dpr), 0, 0, n, n); }
  if (ps && ps.frame != null) {
    const p = paint(ps.frame, 1, null, dpr), w = Math.max(1, Math.min(3, ps.width)) * dpr;
    step(t); box(t, p, 0, 0, n, w); box(t, p, 0, n - w, n, n); box(t, p, 0, 0, w, n); box(t, p, n - w, 0, n, n);
  }
  c.getContext('2d').putImageData(new ImageData(t.data, n, n), 0, 0);
  return c;
}

// The text of an entry row: the scene's layer name first (7.4), then the entry's own.
function rowName(ent, res) {
  if (ent.layers.length === 1) {
    const l = res.layers[ent.layers[0]], own = l.names.length ? l.names[0] : null;
    if (own && l.entries.length > 1 && ent.name) return own + ' · ' + ent.name;
    return own || ent.name || l.ld.join('/');
  }
  return ent.name || ent.id;
}

function entryRow(i, res) {
  const ent = res.entries[i], r = st.renderer, row = el('li'), lab = el('label'), cb = el('input');
  cb.type = 'checkbox'; cb.checked = r.entryVis[i];
  cb.addEventListener('change', () => setVisible([ent.id], cb.checked));
  const ps = res.passes[ent.passes[ent.passes.length - 1]];
  const nm = el('span', rowName(ent, res), 'nm' + (ent.layers.length && !res.layers[ent.layers[0]].names.length ? ' unnamed' : ''));
  const ld = el('span', ent.layers.length === 1 ? res.layers[ent.layers[0]].ld.join('/') : ent.layers.length + ' 层', 'ld');
  lab.append(cb, swatch(ps, res), nm);
  if (ent.degraded.length) lab.append(el('span', '⚠', 'deg'));
  lab.append(ld);
  const from = Object.entries(ent.from).filter(([f]) => ['color', 'fill', 'frame', 'pattern', 'line', 'width', 'visible', 'style'].includes(f))
    .map(([f, l]) => f + ' ' + LEVEL[l]).join('，');
  lab.title = [
    ent.layers.map(li => res.layers[li]).map(l => (l.names.length ? '名字：' + l.names.join('、') + ' ' : '') + 'layer(' + l.ld.join(', ') + ')').join('\n'),
    '条目 ' + ent.id + (ent.name ? '（' + ent.name + '）' : ''),
    ps ? '填充 ' + (ps.fill != null ? hex(ps.fill) : '无') + '，边框 ' + (ps.frame != null ? hex(ps.frame) : '无') + (ps.width > 1 ? '，线宽 ' + ps.width : '') : '',
    from ? '值来自：' + from : '',
    ent.degraded.map(d => '退化：' + d.feature + '，' + d.how).join('\n'),
    ent.auto && ent.id.startsWith('auto:') ? '样式文件里没有这一层' : '',
  ].filter(Boolean).join('\n');
  row.append(lab);
  if (ent.from.visible === 'user') {
    const b = el('button', '↺', 'reset');
    b.type = 'button'; b.title = '恢复为上一级的值';
    b.addEventListener('click', () => restore(ent.id));
    row.append(b);
  }
  return row;
}

// the entries under a panel item, shown or not
const shown = (i, res) => styles.all || res.entries[i].layers.length > 0;
function idsUnder(items, res, out = []) {
  for (const it of items) {
    if (it.entry != null) { if (shown(it.entry, res)) out.push(res.entries[it.entry].id); }
    else idsUnder(it.items, res, out);
  }
  return out;
}

function itemsInto(ul, items, res) {
  for (const it of items) {
    if (it.entry != null) { if (shown(it.entry, res)) ul.append(entryRow(it.entry, res)); continue; }
    const ids = idsUnder(it.items, res);
    if (!ids.length) continue;
    const li = el('li', null, 'group'), head = el('div', null, 'group-head'), tog = el('button', it.expanded ? '▾' : '▸', 'tog');
    const cb = el('input'), on = ids.filter(id => st.renderer.entryVis[res.entries.findIndex(e => e.id === id)]).length;
    cb.type = 'checkbox'; cb.checked = on === ids.length; cb.indeterminate = on > 0 && on < ids.length;
    cb.addEventListener('change', () => setVisible(ids, cb.checked));
    tog.type = 'button';
    const sub = el('ul', null, 'layers');
    sub.hidden = !it.expanded;
    tog.addEventListener('click', () => { sub.hidden = !sub.hidden; tog.textContent = sub.hidden ? '▸' : '▾'; it.expanded = !sub.hidden; });
    head.append(tog, cb, el('span', it.group + '（' + ids.length + '）', 'nm'));
    li.append(head, sub);
    itemsInto(sub, it.items, res);
    ul.append(li);
  }
}

export function renderLayers() {
  const ul = $('layers'), res = styles.res;
  ul.replaceChildren();
  const head = $('layer-source');
  head.replaceChildren();
  if (!st.scene || !res) return;
  const ch = styles.choice && styles.choice.chosen;
  head.append(el('span', ch ? '样式：' + ch.name.split(/[\\/]/).pop() + '（' + STEP[ch.step] + (ch.converted ? '，由 .lyp 转换' : '') + '）'
    : '样式：viewer 自带的默认样式（按层号配色）', 'src'));
  if (ch) head.title = ch.name + '\n媒介：' + res.medium + (res.auto ? '（颜色按底色自动调整）' : '');
  if (res.panels.length > 1) {
    const sel = el('select');
    res.panels.forEach((p, i) => { const o = el('option', p.title || '面板 ' + (i + 1)); o.value = String(i); sel.append(o); });
    sel.value = String(Math.min(styles.panel, res.panels.length - 1));
    sel.addEventListener('change', () => { styles.panel = Number(sel.value); renderLayers(); });
    head.append(sel);
  }
  const all = el('label', null, 'all'), cb = el('input');
  cb.type = 'checkbox'; cb.checked = styles.all;
  cb.addEventListener('change', () => { styles.all = cb.checked; renderLayers(); });
  all.append(cb, '列出场景里没有的层');
  head.append(all);
  const probs = res.problems.filter(p => p.code !== 'W6');
  if (probs.length) {
    const d = el('details', null, 'style-problems');
    d.append(el('summary', '样式提醒 ' + probs.length + ' 条'));
    const list = el('ul');
    for (const p of probs.slice(0, 200)) list.append(el('li', p.code + ' ' + (p.file ? p.file.split(/[\\/]/).pop() + (p.pointer ? ' ' + p.pointer : '') + '：' : '') + p.msg));
    d.append(list);
    head.append(d);
  }
  itemsInto(ul, res.panels[Math.min(styles.panel, res.panels.length - 1)].items, res);
  const impl = st.scene.tech ? st.scene.tech.implementation + (st.scene.tech.package ? '（' + st.scene.tech.package.join(' ') + '）' : '') : st.scene.implementation;
  $('layer-impl').textContent = impl ? '层名取自工艺实现 ' + impl : '';
}

export function setAllLayers(on) {
  const res = styles.res;
  if (!st.scene || !res) return;
  setVisible(idsUnder(res.panels[Math.min(styles.panel, res.panels.length - 1)].items, res), on);
}

// for the debug page: the styles state
export const stylesState = () => styles;
