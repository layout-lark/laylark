// Resolving layer styles for one scene (viewer/style-format.md 9): the files of every level
// checked, merged, the medium's variant applied (written or derived), names and selectors
// expanded against the scene's layer table, brightness applied, and every feature the
// renderer does not support degraded (9.2). The result is the table the renderers and the
// reference rasterizer draw from (9.3):
//
//   {medium, bg, passes: [pass], entries: [entry], layers: [layer], patterns: [pattern],
//    lines: [dash], panels, problems, files}
//   pass    {entry, order, layers: [scene layer index], shapes, texts, fill, opacity, pattern,
//            frame, line, width, dashScale, cross, blink, text}   colours are 0xrrggbb or null;
//            cross is the diagonals' colour or null; blink {fill, frame, cross, text} says
//            which colours blink (style-format.md 8.8), or null; pattern and line are
//            indices into `patterns` and `lines`, null for solid
//   entry   {id, name, visible, selectable, layers, passes, from: {field: level}, degraded,
//            file, auto}
//   layer   {ld, name, names, entries, text: {color, visible, blink}, pickable, styled}
//   pattern {w, h, rows, density}
//
// One implementation, shared by the viewer and the export (docs/design/layer-styles.md 6.1).

import {validate, defaultId, BUILTIN_PATTERNS, BUILTIN_LINES, FEATURE_LEVEL} from './validate.js';
import {BUILTIN_VIEWER_SHORTCUTS, normalizeShortcutString} from './shortcuts.js';
import {emptySet, mergeFile, applyVariant} from './merge.js';
import {BG, parseHex, brighten, adjust, hex} from './color.js';
import DEFAULT from './default.styles.json' with {type: 'json'};

// what the batch-1 renderers draw beyond level 1 (docs/design/layer-styles.md 10)
// (blink and dash_scale since the drf fixes, pm/tickets/layer-styles-drf-fixes.md)
export const BATCH1 = new Set(['pattern', 'line', 'width', 'dash_scale', 'cross', 'blink', 'text_size']);
export const LEVELS = ['auto', 'pdk', 'project', 'user'];

const isObj = v => v && typeof v === 'object' && !Array.isArray(v);
// the viewer's own styles (default.styles.json): colours auto0, auto1, ... and the style
// package `auto`; used when no file of the PDK or project level applies
export const DEFAULT_STYLES = DEFAULT;
const AUTO_NAMES = Object.keys(DEFAULT.colors).filter(n => /^auto\d+$/.test(n))
  .sort((a, b) => a.slice(4) - b.slice(4));
const GRAY = 0x808080;

// The default colour of layer (L, D): the default file's colour `auto<(5·L + 3·D + ⌊D/16⌋) mod n>`,
// so a layer has the same colour in every scene and every tool. Linear rather than hashed:
// layers whose numbers are close (as a process's usually are) never share a colour, which
// a hash cannot promise (with 16 colours, 4 layers collide one time in three).
export function autoIndex(L, D) {
  const n = AUTO_NAMES.length;
  return ((5 * L + 3 * D + Math.floor(D / 16)) % n + n) % n;   // ⌊D/16⌋: D and D + 16 differ
}
export const autoColor = (L, D) => DEFAULT.colors[AUTO_NAMES[autoIndex(L, D)]];

// 16 high-clarity distinct KLayout builtin stipple patterns for unnamed fallback layers.
export const CLASSIC_STIPPLE_CYCLE = [
  'left_hatched',
  'right_hatched',
  'lightly_left_hatched',
  'lightly_right_hatched',
  'dotted',
  'coarsely_dotted',
  'cross_hatched',
  'lightly_cross_hatched',
  'hatch_22_5_down',
  'hatch_22_5_up',
  'vertical',
  'horizontal',
  'grid_sparse',
  'strongly_left_hatched_sparse',
  'strongly_right_hatched_sparse',
  'zig_zag'
];

const METAL_STIPPLES = [
  'lightly_left_hatched',          // m1
  'lightly_right_hatched',         // m2
  'hatch_22_5_down',               // m3
  'hatch_22_5_up',                 // m4
  'strongly_left_hatched_sparse',  // m5
  'strongly_right_hatched_sparse', // m6
  'hatch_67_5_down',               // m7
  'hatch_67_5_up'                  // m8
];

// EDA-authentic stipple / cross / line mapping for the built-in Classic Stipple preset.
export function stippleForLayer(layer) {
  const name = (layer?.names?.[0] || '').toLowerCase();
  const [L, D] = layer?.ld || [0, 0];

  if (name) {
    if (/(?:^|_)(?:pin|port)(?:$|_)/.test(name)) {
      return {pattern: 'hollow', line: 'dashed', width: 1};
    }
    if (/(?:^|_)(?:lbl|label|txt|text)(?:$|_)/.test(name)) {
      return {pattern: 'hollow', line: 'dotted', width: 1};
    }
    if (/(?:^|_)(?:cont\d*|licon\d*|mcon\d*|ct\d*)(?:$|_)/.test(name)) {
      return {pattern: 'dotted', cross: true, width: 1};
    }
    if (/(?:^|_)(?:via\d*|v\d+|cut)(?:$|_)/.test(name)) {
      return {pattern: 'hollow', cross: true, width: 1};
    }
    if (/(?:prbound|prbndry|boundary|bbox|areaid)/.test(name)) {
      return {pattern: 'hollow', line: 'dashed', width: 1};
    }
    if (/nwell/.test(name)) {
      return {pattern: 'coarsely_dotted', width: 1};
    }
    if (/(?:pwell|dnwell|well|sub|iso)/.test(name)) {
      return {pattern: 'grid_sparse', width: 1};
    }
    if (/(?:nsdm|nplus|nimp)/.test(name)) {
      return {pattern: 'horizontal_sparse', width: 1};
    }
    if (/(?:psdm|pplus|pimp)/.test(name)) {
      return {pattern: 'vertical_sparse', width: 1};
    }
    if (/(?:implant|sab|salicide|npc|hvi|hvntm|urpm|dualgate|dg|hv|mv)/.test(name)) {
      return {pattern: 'lightly_cross_hatched', line: 'dashed', width: 1};
    }
    if (/(?:^|_)tap(?:$|_)/.test(name)) {
      return {pattern: 'cross_hatched', width: 1};
    }
    if (/(?:^|_)(?:diff|ndiff|pdiff|active|act|od|comp)(?:$|_)/.test(name)) {
      return {pattern: 'dotted', width: 1};
    }
    if (/(?:^|_)(?:poly\d*|po\d*|gate)(?:$|_)/.test(name)) {
      return {pattern: 'strongly_right_hatched_dense', width: 1};
    }
    if (/(?:^|_)(?:li\d*|m0)(?:$|_)/.test(name)) {
      return {pattern: 'left_hatched', width: 1};
    }
    const mm = /(?:^|_)(?:m|met|metal)(\d+|top)(?:$|_)/.exec(name);
    if (mm) {
      if (mm[1] === 'top') return {pattern: 'cross_hatched_22_5', width: 1};
      const idx = Math.max(0, Number(mm[1]) - 1);
      return {pattern: METAL_STIPPLES[idx % METAL_STIPPLES.length], width: 1};
    }
    if (/(?:^|_)(?:metal|met)(?:$|_)/.test(name)) {
      return {pattern: 'left_hatched', width: 1};
    }
    if (/(?:mim|cap)/.test(name)) {
      return {pattern: 'checkerboard_2px', width: 1};
    }
    if (/(?:^|_)res(?:$|_)/.test(name)) {
      return {pattern: 'zig_zag', width: 1};
    }
    if (/(?:^|_)ind(?:$|_)/.test(name)) {
      return {pattern: 'grid', width: 1};
    }
  }

  const n = CLASSIC_STIPPLE_CYCLE.length;
  const idx = ((5 * L + 3 * D + Math.floor(D / 16)) % n + n) % n;
  return {pattern: CLASSIC_STIPPLE_CYCLE[idx], width: 1};
}

// The default file made concrete for the scene's layers: an entry per (L, D) with either
// the translucent `auto` style package (default) or the KLayout/Virtuoso-style Classic
// Stipple preset (`preset === 'stipple'`).
export function autoStyles(layers, preset = 'translucent') {
  if (preset === 'stipple') {
    return {
      format: DEFAULT.format,
      title: 'Default · Classic Stipple',
      colors: DEFAULT.colors,
      styles: {classic: {opacity: 1, width: 1}},
      layers: layers.map(l => {
        const spec = stippleForLayer(l);
        const entry = {
          source: {ld: l.ld},
          style: 'classic',
          color: AUTO_NAMES[autoIndex(l.ld[0], l.ld[1])],
          pattern: spec.pattern
        };
        if (spec.cross) entry.cross = true;
        if (spec.line) entry.line = spec.line;
        if (spec.width != null && spec.width !== 1) entry.width = spec.width;
        return entry;
      })
    };
  }
  return Object.assign({}, DEFAULT, {title: DEFAULT.title,
    layers: layers.map(l => ({source: {ld: l.ld}, style: 'auto', color: AUTO_NAMES[autoIndex(l.ld[0], l.ld[1])]}))});
}

// Scene layer indices a selector (integer, "*", "a..b" or a list) accepts, as a predicate.
function selector(v) {
  if (v === undefined || v === '*') return () => true;
  const parts = (Array.isArray(v) ? v : [v]).map(x => {
    if (Number.isInteger(x)) return n => n === x;
    const [a, b] = x.split('..').map(Number);
    return n => n >= a && n <= b;
  });
  return n => parts.some(p => p(n));
}

// Resolve. `files`: [{level, name, doc}] in any order (sorted by LEVELS here); `scene`: at
// least {layers: [{ld, names}]}; `medium`: 'dark', 'light' or 'print'; `supports`: the
// renderer's features beyond level 1; `autoPreset`: 'translucent' (default) or 'stipple'.
export function resolve({files = [], scene, medium = 'dark', supports = BATCH1, autoPreset = 'translucent'}) {
  const problems = [], fileInfo = [];
  const sceneLayers = scene ? scene.layers : [];
  const ordered = files.slice().sort((a, b) => LEVELS.indexOf(a.level) - LEVELS.indexOf(b.level));
  const used = [];
  for (const f of ordered) {
    const v = validate(f.doc, f.level);
    for (const p of v.problems) problems.push(Object.assign({file: f.name, level: f.level}, p));
    fileInfo.push({name: f.name, level: f.level, used: v.ok, title: f.doc && f.doc.title, features: [...v.features.keys()]});
    if (v.ok) used.push(f);
  }
  if (!used.some(f => f.level !== 'auto' && f.level !== 'user') && !used.some(f => f.level === 'auto'))
    used.unshift({level: 'auto', name: autoPreset === 'stipple' ? 'default-stipple.styles.json' : 'default.styles.json',
      doc: autoStyles(sceneLayers, autoPreset)});
  const styled = used.some(f => f.level === 'pdk' || f.level === 'project');

  // ---- merge and the medium's variant --------------------------------------------------
  const set = emptySet();
  for (const f of used) mergeFile(set, f.doc, f.level, (code, msg) => problems.push({file: f.name, level: f.level, code, error: false, pointer: '', msg}));
  let auto = null;                         // the background colours are adjusted against
  if (medium === 'print') {
    if (!applyVariant(set, 'light') && set.base !== 'light') auto = BG.light;
    if (applyVariant(set, 'print')) auto = null;
  } else if (!applyVariant(set, medium) && set.base !== medium) auto = BG[medium];
  const bg = BG[medium];

  const ctx = {set, problems, supports, medium, auto, sceneLayers, patterns: [], patternIndex: new Map(),
    lines: [], lineIndex: new Map()};
  const entries = [], passes = [];
  const byLayer = sceneLayers.map(() => []);
  const namesToLayers = new Map();
  sceneLayers.forEach((l, i) => (l.names || []).forEach(n => {
    if (!namesToLayers.has(n)) namesToLayers.set(n, []);
    namesToLayers.get(n).push(i);
  }));

  const usedShortcuts = new Set();
  const resolveShortcut = (raw) => {
    if (typeof raw !== 'string') return null;
    const norm = normalizeShortcutString(raw);
    if (!norm || BUILTIN_VIEWER_SHORTCUTS.has(norm) || usedShortcuts.has(norm)) return null;
    usedShortcuts.add(norm);
    return norm;
  };

  set.entries.forEach((x, pos) => {
    const e = x.e, ent = {id: x.id, name: e.name ?? null, visible: e.visible !== false,
      disabled: e.disabled === true, shortcut: resolveShortcut(e.shortcut),
      selectable: e.selectable !== false, layers: [], passes: [], from: fromOf(set, x.id, e), degraded: [],
      auto: x.id.startsWith('auto:'), pos};
    entries.push(ent);
    const sel = selectLayers(e.source || {}, sceneLayers, namesToLayers, ent, ctx);
    ent.layers = sel.layers;
    const list = Array.isArray(e.paint) ? e.paint : [e];
    let packs = list.map(p => ({s: flatten(p === e ? entryStyle(e) : p, ctx, ent), order: isObj(p) && 'order' in p && p !== e ? p.order : null}));
    if (packs.length > 1 && !supports.has('paint')) { degrade(ent, 'paint', '只画最后一遍', ctx); packs = packs.slice(-1); }
    packs.forEach((pk, k) => {
      const ps = makePass(pk.s, ent, ctx, entries.length - 1);
      ps.order = pk.order ?? e.order ?? pos;
      ps.seq = [ps.order, pos, k];
      ps.layers = sel.layers; ps.shapes = sel.shapes; ps.texts = sel.texts;
      passes.push(ps);
    });
  });

  // layers no entry styles (5.3): a neutral grey frame when there are style files, disabled
  // by default so unstyled auxiliary layers do not obscure styled layers or get re-enabled
  // by Show All; the user level may explicitly enable (`disabled: false`) or show (`visible: true`) them.
  const userAuto = new Map();
  for (const f of used) if (f.level === 'user' && Array.isArray(f.doc.layers))
    for (const e of f.doc.layers) if (typeof e.id === 'string' && e.id.startsWith('auto:')) userAuto.set(e.id, e);
  sceneLayers.forEach((l, li) => {
    if (passes.some(p => p.shapes && p.layers.includes(li))) return;
    if (!styled) return;
    const id = 'auto:' + l.ld.join('/'), mine = userAuto.get(id) || {};
    const disabled = typeof mine.disabled === 'boolean' ? mine.disabled : (mine.visible === true ? false : true);
    const visible = typeof mine.visible === 'boolean' ? mine.visible : !disabled;
    const from = {};
    if (typeof mine.visible === 'boolean') from.visible = 'user';
    if (typeof mine.disabled === 'boolean') from.disabled = 'user';
    if (typeof mine.shortcut === 'string' || mine.shortcut === null) from.shortcut = 'user';
    const ent = {id, name: null, visible, disabled, shortcut: resolveShortcut(mine.shortcut), selectable: true, layers: [li],
      passes: [], from, degraded: [], auto: true, pos: entries.length};
    entries.push(ent);
    const ps = {entry: entries.length - 1, order: Infinity, seq: [Infinity, ent.pos, 0], layers: [li], shapes: true,
      texts: true, fill: null, opacity: 1, pattern: null, frame: GRAY, line: null, width: 1, dashScale: true, cross: null, blink: null,
      text: {color: GRAY, visible: true, size: null, unit: 'px', font: null}};
    passes.push(ps);
  });

  passes.sort((a, b) => a.seq[0] - b.seq[0] || a.seq[1] - b.seq[1] || a.seq[2] - b.seq[2]);
  passes.forEach((p, k) => { entries[p.entry].passes.push(k); for (const li of p.layers) byLayer[li].push(k); });
  const hidden = hiddenByGroups(set.panels, entries);
  for (const ent of entries) if (hidden.has(ent.id)) ent.visible = false;

  const layers = sceneLayers.map((l, li) => {
    const ps = byLayer[li], ents = [...new Set(ps.map(k => passes[k].entry))];
    const shown = ps.filter(k => !entries[passes[k].entry].disabled && entries[passes[k].entry].visible);
    const enabled = shown.length ? shown : ps.filter(k => !entries[passes[k].entry].disabled);
    const pool = enabled.length ? enabled : ps;
    const textPass = pool.find(k => passes[k].texts && passes[k].text?.visible !== false)
      ?? pool.find(k => passes[k].texts)
      ?? pool.find(k => passes[k].shapes);
    const t = textPass != null ? passes[textPass].text : null;
    const shownText = shown.some(k => passes[k].texts && passes[k].text?.visible !== false);
    return {ld: l.ld, names: l.names || [], entries: ents, passes: ps, styled: ents.some(i => !entries[i].auto) || !styled,
      name: displayName(l, ents.map(i => entries[i])),
      text: {color: t ? t.color : GRAY, visible: shownText,
        blink: textPass != null && !!passes[textPass].blink && passes[textPass].blink.text,
        size: t ? (t.size ?? null) : null, unit: t ? (t.unit ?? 'px') : 'px', font: t ? (t.font ?? null) : null},
      pickable: ps.some(k => (passes[k].shapes || (passes[k].texts && passes[k].text?.visible !== false)) && !entries[passes[k].entry].disabled && entries[passes[k].entry].visible && entries[passes[k].entry].selectable)};
  });
  for (const p of passes) delete p.text.unset;
  return {medium, bg, auto: auto != null, passes, entries, layers, patterns: ctx.patterns, lines: ctx.lines,
    panels: panelsOf(set.panels, entries), problems, files: fileInfo, styled};
}

// ---- helpers ----------------------------------------------------------------------------
const LEVEL_RANK = {auto: 0, pdk: 1, project: 2, user: 3};
const higher = (a, b) => (LEVEL_RANK[a] ?? -1) >= (LEVEL_RANK[b] ?? -1) ? a : b;

// The level each shown value of an entry comes from (7.2): written in the entry, in the
// style package it names, or in the named colour it uses, whichever level is highest.
function fromOf(set, id, e) {
  const out = Object.assign({}, set.origin.entries[id] || {});
  if (typeof e.style === 'string' && set.origin.styles[e.style])
    for (const [f, l] of Object.entries(set.origin.styles[e.style])) out[f] = higher(out[f], l);
  for (const f of ['color', 'fill', 'frame']) {
    const v = e[f] ?? (typeof e.style === 'string' && set.styles[e.style] ? set.styles[e.style][f] : undefined);
    if (typeof v === 'string' && v[0] !== '#' && set.origin.colors[v]) out[f] = higher(out[f], set.origin.colors[v]);
  }
  return out;
}

function degrade(ent, feature, how, ctx) {
  if (ent.degraded.some(d => d.feature === feature)) return;
  ent.degraded.push({feature, how});
  ctx.problems.push({code: 'W3', error: false, file: null, pointer: '', entry: ent.id,
    msg: `条目 ${ent.id} 用到第 ${FEATURE_LEVEL[feature] || 2} 级的 ${feature}，这里画不了：${how}`});
}

// Which scene layers, and which kinds, an entry's source selects (4.1).
function selectLayers(src, sceneLayers, namesToLayers, ent, ctx) {
  const kinds = Array.isArray(src.kinds) ? src.kinds : ['shapes', 'texts'];
  const none = {layers: [], shapes: false, texts: false};
  const sup = ctx.supports;
  if (src.special) { if (!sup.has('special')) degrade(ent, 'special', '单元外框不画', ctx); return none; }
  if (src.props !== undefined) { degrade(ent, 'props', '场景不带形状属性，条目不选中任何形状', ctx); return none; }
  if (src.cellview !== undefined && src.cellview !== 1 && src.cellview !== '*') return none;
  if (src.depth !== undefined && !sup.has('depth')) degrade(ent, 'depth', '不看深度，当作全部选中', ctx);
  if (src.depth_mode !== undefined && !sup.has('depth_mode')) degrade(ent, 'depth_mode', '当作 "set"', ctx);
  if (src.cells !== undefined && !sup.has('cells')) degrade(ent, 'cells', '不看结构名，当作全部选中', ctx);
  if (src.transform !== undefined && !sup.has('transform')) degrade(ent, 'transform', '不做显示变换', ctx);
  let cand = null;
  if (src.name !== undefined) {
    cand = namesToLayers.get(src.name) || [];
    if (!cand.length) ctx.problems.push({code: 'W2', error: false, file: null, pointer: '', entry: ent.id,
      msg: `条目 ${ent.id}：场景里没有叫 ${src.name} 的层`});
  }
  const L = selector(src.layer), D = selector(src.datatype);
  const out = [];
  sceneLayers.forEach((l, i) => {
    if (cand && !cand.includes(i)) return;
    if (src.ld && (l.ld[0] !== src.ld[0] || l.ld[1] !== src.ld[1])) return;
    if (!L(l.ld[0]) || !D(l.ld[1])) return;
    out.push(i);
  });
  return {layers: out, shapes: kinds.includes('shapes'), texts: kinds.includes('texts')};
}

const ENTRY_ONLY = new Set(['id', 'source', 'paint', 'name', 'visible', 'disabled', 'shortcut', 'selectable', 'order', 'removed', 'x']);
const entryStyle = e => Object.fromEntries(Object.entries(e).filter(([k]) => !ENTRY_ONLY.has(k)));

// A style package with its `style` chain resolved into one flat object (3.4).
function flatten(s, ctx, ent, seen = new Set()) {
  if (typeof s === 'string') {
    const pk = ctx.set.styles[s];
    if (!pk) {
      ctx.problems.push({code: 'S4', error: false, file: null, pointer: '', entry: ent.id, msg: `条目 ${ent.id}：样式包 ${s} 不存在`});
      return {};
    }
    if (seen.has(s)) return {};
    seen.add(s);
    return flatten(pk, ctx, ent, seen);
  }
  if (!isObj(s)) return {};
  const out = s.style !== undefined ? flatten(s.style, ctx, ent, seen) : {};
  for (const [k, v] of Object.entries(s)) {
    if (k === 'style' || k === 'x' || k === 'order' || ENTRY_ONLY.has(k)) continue;
    out[k] = k === 'text' && isObj(out.text) && isObj(v) ? Object.assign({}, out.text, v) : v;
  }
  return out;
}

// A colour (literal, name or {rgb, blink}) as 0xrrggbb; null for null; undefined when unset.
function colorOf(v, ctx, ent) {
  if (v === undefined || v === null) return v;
  if (typeof v === 'string' && v[0] !== '#') {
    const t = ctx.set.colors[v];
    if (t === undefined) {
      ctx.problems.push({code: 'S4', error: false, file: null, pointer: '', entry: ent.id, msg: `条目 ${ent.id}：颜色 ${v} 不存在`});
      return undefined;
    }
    v = t;
  }
  if (isObj(v)) {
    if (v.blink && !ctx.supports.has('blink')) degrade(ent, 'blink', '不闪，用颜色本身', ctx);
    v = v.rgb;
  }
  return parseHex(v) ?? undefined;
}

// Whether a colour (literal, name or {rgb, blink}) blinks and the renderer can make it.
function blinks(v, ctx) {
  if (typeof v === 'string' && v[0] !== '#') v = ctx.set.colors[v];
  return isObj(v) && v.blink === true && ctx.supports.has('blink');
}

// A pattern written by name, bitmap or hatch, as rows top to bottom; 'solid' or 'none'.
function patternRows(v, ctx, ent, depth = 0) {
  if (typeof v === 'string') {
    if (depth < 8 && Object.prototype.hasOwnProperty.call(ctx.set.patterns, v)) return patternRows(ctx.set.patterns[v], ctx, ent, depth + 1);
    const b = BUILTIN_PATTERNS.get(v);
    if (!b) {
      ctx.problems.push({code: 'W5', error: false, file: null, pointer: '', entry: ent.id, msg: `条目 ${ent.id}：花纹 ${v} 找不到，画实心`});
      return 'solid';
    }
    v = {bitmap: b.bitmap};
  }
  if (isObj(v) && Array.isArray(v.bitmap)) {
    const rows = v.bitmap;
    if (rows.every(r => !r.includes('.'))) return 'solid';
    if (rows.every(r => !r.includes('*'))) return 'none';
    return rows;
  }
  if (isObj(v) && isObj(v.hatch)) return hatchRows(v.hatch);
  return 'solid';
}

// A parametric hatch rasterized to 32 x 32 style pixels (8.3).
export function hatchRows({angles, spacing, width = 1, offset = 0}) {
  const rows = [];
  for (let r = 0; r < 32; r++) {
    const y = 31 - r;
    let s = '';
    for (let x = 0; x < 32; x++) {
      const on = angles.some(a => {
        const t = a * Math.PI / 180, d = (x + 0.5) * -Math.sin(t) + (y + 0.5) * Math.cos(t) - offset;
        return ((d % spacing) + spacing) % spacing < width;
      });
      s += on ? '*' : '.';
    }
    rows.push(s);
  }
  return rows;
}

function patternIndex(rows, ctx) {
  const key = rows.join('/');
  let i = ctx.patternIndex.get(key);
  if (i === undefined) {
    let n = 0;
    for (const r of rows) for (const ch of r) if (ch === '*') n++;
    i = ctx.patterns.length;
    ctx.patterns.push({w: rows[0].length, h: rows.length, rows, density: n / (rows.length * rows[0].length)});
    ctx.patternIndex.set(key, i);
  }
  return i;
}

function lineDash(v, ctx, ent, depth = 0) {
  if (typeof v === 'string') {
    if (depth < 8 && Object.prototype.hasOwnProperty.call(ctx.set.lines, v)) return lineDash(ctx.set.lines[v], ctx, ent, depth + 1);
    const b = BUILTIN_LINES.get(v);
    if (!b) {
      ctx.problems.push({code: 'W5', error: false, file: null, pointer: '', entry: ent.id, msg: `条目 ${ent.id}：线型 ${v} 找不到，画实线`});
      return null;
    }
    v = {dash: b.dash};
  }
  if (isObj(v) && typeof v.dash === 'string' && v.dash.includes('.')) {
    let i = ctx.lineIndex.get(v.dash);
    if (i === undefined) { i = ctx.lines.length; ctx.lines.push(v.dash); ctx.lineIndex.set(v.dash, i); }
    return i;
  }
  return null;
}

// One pass of an entry: the flat style package `s` turned into drawable values, degraded to
// what the renderer supports (9.2).
function makePass(s, ent, ctx, ei) {
  const sup = ctx.supports, ap = c => c == null || ctx.auto == null ? c : adjust(c, ctx.auto);
  const fillV = 'fill' in s ? s.fill : s.color, frameV = 'frame' in s ? s.frame : s.color;
  let fill = colorOf(fillV, ctx, ent);
  let frame = colorOf(frameV, ctx, ent);
  if (fill === undefined && frame === undefined) {      // no colour written: the default's
    const ld = ent.layers.length ? ctx.sceneLayers[ent.layers[0]].ld : (ent.source && ent.source.ld) || [ei, 0];
    fill = frame = parseHex(autoColor(ld[0], ld[1]));
  }
  if (fill === undefined) fill = null;
  if (frame === undefined) frame = null;
  if (fill != null) fill = ap(brighten(fill, s.fill_brightness || 0));
  if (frame != null) frame = ap(brighten(frame, s.frame_brightness || 0));
  let opacity = typeof s.opacity === 'number' ? s.opacity : 1, pattern = null;
  const isHatch = isObj(s.pattern) && isObj(s.pattern.hatch);
  const rows = patternRows(s.pattern ?? 'solid', ctx, ent);
  if (rows === 'none') fill = null;
  else if (rows !== 'solid') {
    const d = rows.reduce((n, r) => n + [...r].filter(c => c === '*').length, 0) / (rows.length * rows[0].length);
    if (isHatch && !sup.has('hatch') && sup.has('pattern')) degrade(ent, 'hatch', '栅格化成 32×32 的位图', ctx);
    if (!sup.has('pattern')) { degrade(ent, isHatch ? 'hatch' : 'pattern', '画实心，不透明度乘以花纹的密度', ctx); opacity *= d; }
    else pattern = patternIndex(rows, ctx);
  }
  let line = s.line !== undefined ? lineDash(s.line, ctx, ent) : null;
  if (line != null && !sup.has('line')) { degrade(ent, 'line', '画实线', ctx); line = null; }
  let width = Number.isInteger(s.width) ? s.width : 1;
  if (width > 1 && !sup.has('width')) { degrade(ent, 'width', '画 1 像素', ctx); width = 1; }
  // dash_scale false: one style pixel per dash character whatever the width (8.4)
  let dashScale = s.dash_scale !== false;
  if (!dashScale && (line == null || width <= 1)) dashScale = true;          // no difference
  else if (!dashScale && !sup.has('dash_scale')) { degrade(ent, 'dash_scale', '点划随线宽拉长', ctx); dashScale = true; }
  // cross: true draws in the frame colour (none without a frame), a colour in that colour
  let cross = null, crossV;
  if (s.cross === true) { cross = width === 0 ? null : frame; crossV = frameV; }
  else if (s.cross !== undefined && s.cross !== false) { cross = colorOf(s.cross, ctx, ent) ?? null; crossV = s.cross; if (cross != null) cross = ap(cross); }
  if (cross != null && !sup.has('cross')) { degrade(ent, 'cross', '不画', ctx); cross = null; }
  if (width === 0) frame = null;
  if (s.marked && !sup.has('marked')) degrade(ent, 'marked', '不画', ctx);
  if (s.transparent && !sup.has('transparent')) degrade(ent, 'transparent', '当作 false', ctx);
  if (s.animation && s.animation !== 'none' && !sup.has('animation')) degrade(ent, 'animation', '静止', ctx);
  if (s.mix && s.mix !== 'over' && !sup.has('mix')) degrade(ent, 'mix', '普通叠加', ctx);
  if (s.pale !== undefined && !sup.has('pale')) degrade(ent, 'pale', '用统一的变暗', ctx);
  const t = isObj(s.text) ? s.text : {};
  const allowTextSize = sup.has('text_size');
  if ((t.size !== undefined || t.font !== undefined) && !allowTextSize) degrade(ent, 'text_size', '缺省大小与字体', ctx);
  let tc = t.color !== undefined ? colorOf(t.color, ctx, ent) : undefined;
  tc = tc == null ? frame ?? fill ?? GRAY : ap(tc);
  const textV = t.color !== undefined ? t.color : frame != null ? frameV : fillV;
  const b = {fill: fill != null && blinks(fillV, ctx), frame: frame != null && blinks(frameV, ctx),
    cross: cross != null && blinks(crossV, ctx), text: blinks(textV, ctx)};
  return {entry: ei, order: 0, layers: [], shapes: true, texts: true, fill, opacity, pattern, frame, line, width,
    dashScale, cross, blink: b.fill || b.frame || b.cross || b.text ? b : null,
    text: {
      color: tc,
      visible: t.visible !== false,
      size: allowTextSize && typeof t.size === 'number' && t.size > 0 ? t.size : null,
      unit: allowTextSize && t.unit === 'um' ? 'um' : 'px',
      font: allowTextSize && typeof t.font === 'string' && t.font.trim() ? t.font.trim() : null
    }};
}

// Entries inside an invisible group of any panel are not drawn (5).
function hiddenByGroups(panels, entries) {
  const out = new Set();
  const walk = (items, hide) => {
    for (const it of items || []) {
      if (typeof it === 'string') { if (hide) out.add(it); }
      else if (isObj(it)) walk(it.items, hide || it.visible === false);
    }
  };
  for (const p of panels || []) walk(p.items, false);
  return out;
}

// Display name for a layer panel entry following precedence:
//   (1) user-edited custom name, (2) explicit style JSON name, (3) tech-extracted name,
//   (4) fallback L/D.
export function entryDisplayName(entry, sceneLayers) {
  if (entry?.name) return entry.name;
  const names = [];
  for (const j of entry?.layers || []) {
    const first = sceneLayers?.[j]?.names?.[0];
    if (first && !names.includes(first)) names.push(first);
  }
  if (names.length) return names.join(', ');
  return (entry?.layers || []).map(j => sceneLayers[j].ld.join('/')).join(', ') || entry?.id || '';
}

// The name the layer panel shows for a scene layer: user override > explicit style name >
// scene/tech name > L/D.
function displayName(l, ents) {
  const userNamed = ents.find(x => x.name && x.from?.name === 'user');
  if (userNamed) return userNamed.name;
  const styledNamed = ents.find(x => x.name);
  if (styledNamed) return styledNamed.name;
  if (l.names && l.names.length) return l.names[0];
  return l.ld.join('/');
}

// Panels with entry ids turned into entry indices: [{title, items}], an item being
// {entry} or {group, expanded, visible, items}. Without panels: one, in list order. Layers
// that no entry styles go into a group of their own.
function panelsOf(panels, entries) {
  const index = new Map(entries.map((e, i) => [e.id, i]));
  const conv = items => (items || []).flatMap(it => {
    if (typeof it === 'string') return index.has(it) ? [{entry: index.get(it)}] : [];
    if (!isObj(it)) return [];
    return [{group: it.group, expanded: it.expanded !== false, visible: it.visible !== false, items: conv(it.items)}];
  });
  const out = panels && panels.length
    ? panels.map(p => ({title: p.title || '', items: conv(p.items)}))
    : [{title: '全部', items: entries.map((e, i) => ({entry: i})).filter(x => !entries[x.entry].auto || !entries[x.entry].id.startsWith('auto:'))}];
  const missing = entries.map((e, i) => i).filter(i => entries[i].id.startsWith('auto:'));
  if (missing.length) out[0].items.push({group: '没有样式定义的层', expanded: true, visible: true, missing: true,
    items: missing.map(i => ({entry: i}))});
  return out;
}
