// Checking one laylark-layer-styles/1 file (viewer/style-format.md 11): errors S1-S7 make
// the file unusable, warnings W1, W4, W6 do not. Every problem carries a JSON pointer.
// Also: which features a file uses, and at which capability level (9.1).

import builtin from './builtin.json' with {type: 'json'};
import {BUILTIN_VIEWER_SHORTCUTS, normalizeShortcutString} from './shortcuts.js';

export const FORMAT = 'laylark-layer-styles/1';
export const BUILTIN_PATTERNS = new Map(builtin.patterns.map(p => [p.name, p]));
export const BUILTIN_LINES = new Map(builtin.lines.map(l => [l.name, l]));

// feature -> capability level (9.1); level 1 features are not listed
export const FEATURE_LEVEL = {
  pattern: 2, line: 2, width: 2, dash_scale: 2, cross: 2, marked: 2, paint: 2, depth: 2, special: 2, text_size: 2,
  hatch: 3, blink: 3, animation: 3, transparent: 3, mix: 3, pale: 3, depth_mode: 3, cells: 3,
  transform: 3, props: 3, cellview: 3,
};

const TOP = new Set(['format', 'title', 'description', 'origin', 'level', 'base', 'colors',
  'patterns', 'lines', 'styles', 'colormap', 'layers', 'panels', 'variants', 'use', 'x']);
export const STYLE_FIELDS = new Set(['color', 'fill', 'frame', 'fill_brightness', 'frame_brightness',
  'pattern', 'opacity', 'line', 'width', 'dash_scale', 'cross', 'marked', 'transparent', 'animation', 'mix', 'pale',
  'text', 'style', 'x']);
const ENTRY_FIELDS = new Set([...STYLE_FIELDS, 'id', 'source', 'paint', 'name', 'visible',
  'disabled', 'shortcut', 'selectable', 'order', 'removed']);
const SOURCE_FIELDS = new Set(['ld', 'layer', 'datatype', 'name', 'kinds', 'special', 'depth',
  'depth_from', 'depth_mode', 'cells', 'transform', 'props', 'cellview', 'x']);
const TEXT_FIELDS = new Set(['color', 'size', 'unit', 'font', 'visible', 'x']);
const BIT_ROW = /^[*.]+$/;

const isObj = v => v && typeof v === 'object' && !Array.isArray(v);
const isInt = v => Number.isInteger(v);
const esc = k => String(k).replace(/~/g, '~0').replace(/\//g, '~1');

// The id an entry gets when it does not write one (4): "L/D", or "name:..." , else null.
export function defaultId(src) {
  if (!isObj(src)) return null;
  const keys = Object.keys(src).filter(k => k !== 'kinds' && k !== 'x');
  if (keys.length === 1 && keys[0] === 'ld' && Array.isArray(src.ld)) return src.ld.join('/');
  if (keys.length === 1 && keys[0] === 'name') return 'name:' + src.name;
  return null;
}

// A layer or datatype selector: an integer, "*", "a..b", or a list of integers and "a..b".
export function selectorOk(v) {
  const one = x => isInt(x) || (typeof x === 'string' && /^\d+\.\.\d+$/.test(x));
  return v === '*' || one(v) || (Array.isArray(v) && v.length > 0 && v.every(one));
}

// Check `doc` (already parsed) as a file of `level` ('pdk', 'project', 'user', 'auto').
// Returns {ok, problems: [{code, error, pointer, msg}], features: Map(feature -> pointer)}.
export function validate(doc, level = 'pdk') {
  const problems = [], features = new Map();
  const err = (code, p, msg) => problems.push({code, error: true, pointer: p, msg});
  const warn = (code, p, msg) => problems.push({code, error: false, pointer: p, msg});
  const use = (f, p) => { if (!features.has(f)) features.set(f, p); };
  if (!isObj(doc)) { err('S1', '', '顶层不是 JSON 对象'); return {ok: false, problems, features}; }
  if (doc.format !== FORMAT) { err('S2', '/format', 'format 缺失或不认识：' + JSON.stringify(doc.format)); return {ok: false, problems, features}; }
  for (const k of Object.keys(doc)) if (!TOP.has(k)) warn('W1', '/' + esc(k), '认不出的字段，忽略');
  if (level !== 'pdk' && level !== 'auto' && 'base' in doc) warn('W4', '/base', 'base 只在 PDK 一级起作用');
  if ('use' in doc && level === 'pdk') err('S6', '/use', 'use 只能写在项目一级');
  if ('base' in doc && doc.base !== 'dark' && doc.base !== 'light') err('S3', '/base', 'base 只能是 "dark" 或 "light"');
  if ('level' in doc && !(isInt(doc.level) && doc.level >= 1 && doc.level <= 3)) err('S3', '/level', 'level 是 1–3');

  const tables = {colors: doc.colors, patterns: doc.patterns, lines: doc.lines, styles: doc.styles};
  for (const [t, v] of Object.entries(tables)) if (v !== undefined && !isObj(v)) err('S3', '/' + t, t + ' 是对象');
  const has = (t, n) => isObj(tables[t]) && Object.prototype.hasOwnProperty.call(tables[t], n);

  const color = (v, p) => {
    if (v === null) return;
    if (typeof v === 'string') {
      if (v[0] === '#') { if (!/^#[0-9a-fA-F]{6}$/.test(v)) err('S3', p, '颜色不是 #rrggbb：' + v); }
      else if (!has('colors', v) && level !== 'user' && level !== 'project') err('S4', p, '颜色名不存在：' + v);
      return;
    }
    if (isObj(v) && typeof v.rgb === 'string' && /^#[0-9a-fA-F]{6}$/.test(v.rgb)) { if (v.blink) use('blink', p); return; }
    err('S3', p, '颜色写法不对');
  };
  const bitmap = (rows, p, max) => {
    if (!Array.isArray(rows) || !rows.length || rows.length > max || !rows.every(r => typeof r === 'string' && BIT_ROW.test(r))
      || rows.some(r => r.length !== rows[0].length) || rows[0].length > max) err('S3', p, `位图是 1–${max} 行等长的 '*' '.' 串`);
  };
  const pattern = (v, p) => {
    if (typeof v === 'string') { if (v !== 'solid' && v !== 'none') use('pattern', p); return; }
    if (isObj(v) && 'bitmap' in v) { bitmap(v.bitmap, p + '/bitmap', 64); use('pattern', p); return; }
    if (isObj(v) && isObj(v.hatch)) {
      const h = v.hatch;
      if (!(Array.isArray(h.angles) && h.angles.length && h.angles.every(Number.isFinite) && h.spacing > 0 && (h.width ?? 1) > 0))
        err('S3', p + '/hatch', 'hatch 要有 angles、spacing、width');
      use('hatch', p); return;
    }
    err('S3', p, '花纹写法不对');
  };
  const line = (v, p) => {
    if (typeof v === 'string') { if (v !== 'solid') use('line', p); return; }
    if (isObj(v) && typeof v.dash === 'string' && BIT_ROW.test(v.dash) && v.dash.length <= 32) { use('line', p); return; }
    err('S3', p, '线型是名字或 {"dash": "**.."}，长 1–32');
  };
  const text = (v, p) => {
    if (!isObj(v)) { err('S3', p, 'text 是对象'); return; }
    for (const k of Object.keys(v)) if (!TEXT_FIELDS.has(k)) warn('W1', p + '/' + esc(k), '认不出的字段，忽略');
    if ('color' in v) color(v.color, p + '/color');
    if ('size' in v || 'font' in v) use('text_size', p);
    if ('size' in v && !(v.size > 0)) err('S3', p + '/size', 'size 是正数');
    if ('unit' in v && v.unit !== 'px' && v.unit !== 'um') err('S3', p + '/unit', 'unit 是 "px" 或 "um"');
  };
  // the fields of a style package (or of an entry, or of one pass of `paint`)
  const style = (s, p, fields = STYLE_FIELDS) => {
    for (const k of Object.keys(s)) if (!fields.has(k)) warn('W1', p + '/' + esc(k), '认不出的字段，忽略');
    for (const k of ['color', 'fill', 'frame']) if (k in s) color(s[k], p + '/' + k);
    for (const k of ['fill_brightness', 'frame_brightness'])
      if (k in s && !(isInt(s[k]) && s[k] >= -255 && s[k] <= 255)) err('S3', p + '/' + k, k + ' 是 -255–255 的整数');
    if ('pattern' in s) pattern(s.pattern, p + '/pattern');
    if ('line' in s) line(s.line, p + '/line');
    if ('opacity' in s && !(typeof s.opacity === 'number' && s.opacity >= 0 && s.opacity <= 1)) err('S3', p + '/opacity', 'opacity 是 0–1');
    if ('width' in s) {
      if (!(isInt(s.width) && s.width >= 0 && s.width <= 16)) err('S3', p + '/width', 'width 是 0–16 的整数');
      else if (s.width > 1) use('width', p + '/width');
    }
    for (const k of ['marked', 'transparent', 'dash_scale'])
      if (k in s && typeof s[k] !== 'boolean') err('S3', p + '/' + k, k + ' 是布尔值');
    for (const k of ['marked', 'transparent']) if (s[k] === true) use(k, p + '/' + k);
    if (s.dash_scale === false) use('dash_scale', p + '/dash_scale');
    if ('cross' in s) {                    // false, true (the frame colour) or a colour
      if (typeof s.cross !== 'boolean') { if (s.cross === null) err('S3', p + '/cross', 'cross 是布尔值或颜色'); else color(s.cross, p + '/cross'); }
      if (s.cross) use('cross', p + '/cross');
    }
    if ('animation' in s) {
      if (!['none', 'scroll', 'blink', 'blink_inverse'].includes(s.animation)) err('S3', p + '/animation', 'animation 的取值不对');
      else if (s.animation !== 'none') use('animation', p + '/animation');
    }
    if ('mix' in s && s.mix !== 'over') use('mix', p + '/mix');
    if ('pale' in s) use('pale', p + '/pale');
    if ('text' in s) text(s.text, p + '/text');
    if ('style' in s) styleRef(s.style, p + '/style');
  };
  const styleRef = (v, p) => {
    if (typeof v === 'string') { if (!has('styles', v) && level !== 'user' && level !== 'project') err('S4', p, '样式包不存在：' + v); }
    else if (isObj(v)) style(v, p);
    else err('S3', p, 'style 是名字或样式包');
  };
  // ---- the named tables (3) --------------------------------------------------------------
  if (isObj(doc.colors)) for (const [n, v] of Object.entries(doc.colors)) {
    if (typeof v === 'string' && v[0] !== '#') err('S3', '/colors/' + esc(n), '表里的颜色要写字面量');
    else color(v, '/colors/' + esc(n));
  }
  if (isObj(doc.patterns)) for (const [n, v] of Object.entries(doc.patterns)) {
    const p = '/patterns/' + esc(n);
    if (BUILTIN_PATTERNS.has(n)) warn('W6', p, `表里的花纹 ${n} 与内置名相同，以表为准`);
    if (typeof v === 'string') { if (!has('patterns', v) && !BUILTIN_PATTERNS.has(v)) warn('W5', p, '花纹名找不到：' + v); }
    else pattern(v, p);
  }
  if (isObj(doc.lines)) for (const [n, v] of Object.entries(doc.lines)) {
    const p = '/lines/' + esc(n);
    if (BUILTIN_LINES.has(n)) warn('W6', p, `表里的线型 ${n} 与内置名相同，以表为准`);
    if (typeof v === 'string') { if (!has('lines', v) && !BUILTIN_LINES.has(v)) warn('W5', p, '线型名找不到：' + v); }
    else line(v, p);
  }
  if (isObj(doc.styles)) {
    for (const [n, v] of Object.entries(doc.styles)) {
      if (isObj(v)) style(v, '/styles/' + esc(n)); else err('S3', '/styles/' + esc(n), '样式包是对象');
    }
    // `style` chains must not loop
    for (const n of Object.keys(doc.styles)) {
      const seen = new Set();
      for (let k = n; typeof k === 'string' && isObj(doc.styles[k]); k = doc.styles[k].style) {
        if (seen.has(k)) { err('S4', '/styles/' + esc(n) + '/style', 'style 引用成环：' + [...seen, k].join(' → ')); break; }
        seen.add(k);
      }
    }
  }
  // names of patterns and lines used in styles and entries: table first, then builtin (W5)
  const nameCheck = (v, p, kind) => {
    if (typeof v !== 'string') return;
    const tbl = kind === 'pattern' ? 'patterns' : 'lines', b = kind === 'pattern' ? BUILTIN_PATTERNS : BUILTIN_LINES;
    if (!has(tbl, v) && !b.has(v)) warn('W5', p, (kind === 'pattern' ? '花纹' : '线型') + '名找不到，画' + (kind === 'pattern' ? '实心' : '实线') + '：' + v);
  };
  const walkNames = (s, p) => {
    if (!isObj(s)) return;
    if ('pattern' in s) nameCheck(s.pattern, p + '/pattern', 'pattern');
    if ('line' in s) nameCheck(s.line, p + '/line', 'line');
    if (isObj(s.style)) walkNames(s.style, p + '/style');
  };
  if (isObj(doc.styles)) for (const [n, v] of Object.entries(doc.styles)) walkNames(v, '/styles/' + esc(n));

  // ---- layer entries (4) -----------------------------------------------------------------
  const ids = new Map();
  const seenShortcuts = new Map();
  if (!Array.isArray(doc.layers)) err('S3', '/layers', 'layers 是列表（可以为空）');
  else doc.layers.forEach((e, i) => {
    const p = '/layers/' + i;
    if (!isObj(e)) { err('S3', p, '条目是对象'); return; }
    style(e, p, ENTRY_FIELDS);
    walkNames(e, p);
    if ('id' in e && (typeof e.id !== 'string' || !e.id)) err('S3', p + '/id', 'id 是非空字符串');
    if ('removed' in e && e.removed !== true) err('S3', p + '/removed', 'removed 只能写 true');
    for (const k of ['visible', 'selectable', 'disabled']) if (k in e && typeof e[k] !== 'boolean') err('S3', p + '/' + k, k + ' 是布尔值');
    if ('shortcut' in e && e.shortcut !== null) {
      if (typeof e.shortcut !== 'string' || !e.shortcut.trim()) {
        err('S3', p + '/shortcut', 'shortcut 是非空快捷键字符串或 null');
      } else {
        const norm = normalizeShortcutString(e.shortcut);
        if (!norm) err('S3', p + '/shortcut', 'shortcut 格式无效或包含保留修饰键：' + e.shortcut);
        else if (BUILTIN_VIEWER_SHORTCUTS.has(norm)) warn('W7', p + '/shortcut', `shortcut ${norm} 与内置快捷键冲突，已忽略`);
        else if (seenShortcuts.has(norm)) warn('W7', p + '/shortcut', `shortcut ${norm} 与 ${seenShortcuts.get(norm)} 重复，已忽略`);
        else seenShortcuts.set(norm, p);
      }
    }
    if ('order' in e && typeof e.order !== 'number') err('S3', p + '/order', 'order 是数');
    if ('name' in e && typeof e.name !== 'string') err('S3', p + '/name', 'name 是字符串');
    if ('paint' in e) {
      if ('style' in e || [...STYLE_FIELDS].some(k => k !== 'x' && k !== 'style' && k in e)) err('S6', p + '/paint', 'paint 与 style 及就地的样式字段不能同时写');
      if (!Array.isArray(e.paint) || !e.paint.length) err('S3', p + '/paint', 'paint 是非空列表');
      else {
        use('paint', p + '/paint');
        e.paint.forEach((s, k) => {
          const q = p + '/paint/' + k;
          if (typeof s === 'string') styleRef(s, q);
          else if (isObj(s)) {
            style(s, q, new Set([...STYLE_FIELDS, 'order']));
            walkNames(s, q);
            if ('order' in s && typeof s.order !== 'number') err('S3', q + '/order', 'order 是数');
          } else err('S3', q, '一遍是样式包');
        });
      }
    }
    if ('source' in e) source(e.source, p + '/source');
    const id = 'id' in e ? e.id : defaultId(e.source);
    if (id == null) {
      if ('source' in e) err('S6', p + '/id', 'source 除了 ld、name 还有别的条件时，要手写 id');
      else err('S6', p + '/source', '条目要有 source 或 id');
    } else if (ids.has(id)) err('S5', p + '/id', `id ${id} 与 ${ids.get(id)} 重复`);
    else ids.set(id, p);
    if (!('source' in e) && (level === 'pdk' || level === 'auto') && !e.removed) err('S6', p + '/source', 'PDK 一级的条目要有 source');
  });

  function source(s, p) {
    if (!isObj(s)) { err('S3', p, 'source 是对象'); return; }
    for (const k of Object.keys(s)) if (!SOURCE_FIELDS.has(k)) warn('W1', p + '/' + esc(k), '认不出的字段，忽略');
    if (!['ld', 'layer', 'datatype', 'name', 'special'].some(k => k in s)) err('S6', p, 'source 要有 ld、layer、datatype、name、special 之一');
    if ('ld' in s && !(Array.isArray(s.ld) && s.ld.length === 2 && s.ld.every(v => isInt(v) && v >= 0))) err('S3', p + '/ld', 'ld 是 [L, D]');
    for (const k of ['layer', 'datatype']) if (k in s && !selectorOk(s[k])) err('S3', p + '/' + k, k + ' 是整数、"*"、"a..b" 或它们的列表');
    if ('name' in s && (typeof s.name !== 'string' || !s.name)) err('S3', p + '/name', 'name 是非空字符串');
    if ('kinds' in s && !(Array.isArray(s.kinds) && s.kinds.length && s.kinds.every(k => k === 'shapes' || k === 'texts')))
      err('S3', p + '/kinds', 'kinds 是 "shapes"、"texts" 的列表');
    if ('special' in s) { if (s.special !== 'cell_frame') err('S3', p + '/special', 'special 只有 "cell_frame"'); use('special', p + '/special'); }
    if ('depth' in s) {
      const d = s.depth;
      if (!(Array.isArray(d) && d.length === 2 && isInt(d[0]) && d[0] >= 0 && (d[1] === null || (isInt(d[1]) && d[1] >= d[0]))))
        err('S3', p + '/depth', 'depth 是 [最小, 最大]，最大可以为 null');
      use('depth', p + '/depth');
    }
    if ('depth_from' in s && s.depth_from !== 'shown' && s.depth_from !== 'context') err('S3', p + '/depth_from', 'depth_from 是 "shown" 或 "context"');
    for (const k of ['depth_mode', 'cells', 'transform', 'props', 'cellview']) if (k in s) use(k, p + '/' + k);
  }

  // ---- panels, variants ------------------------------------------------------------------
  if ('panels' in doc) {
    if (!Array.isArray(doc.panels)) err('S3', '/panels', 'panels 是列表');
    else doc.panels.forEach((pn, i) => {
      const p = '/panels/' + i;
      if (!isObj(pn) || !Array.isArray(pn.items)) { err('S3', p, '面板要有 items'); return; }
      const seen = new Set();
      const items = (list, q) => list.forEach((it, k) => {
        const r = q + '/' + k;
        if (typeof it === 'string') {
          if (seen.has(it)) err('S5', r, `条目 ${it} 在同一个面板里出现两次`);
          seen.add(it);
        } else if (isObj(it) && typeof it.group === 'string' && Array.isArray(it.items)) items(it.items, r + '/items');
        else err('S3', r, '面板的项是条目 id 或分组');
      });
      items(pn.items, p + '/items');
    });
  }
  if ('variants' in doc) {
    if (!isObj(doc.variants)) err('S3', '/variants', 'variants 是对象');
    else for (const [m, v] of Object.entries(doc.variants)) {
      const p = '/variants/' + esc(m);
      if (!['dark', 'light', 'print'].includes(m)) { warn('W1', p, '认不出的媒介，忽略'); continue; }
      if (!isObj(v)) { err('S3', p, '变体是对象'); continue; }
      if (isObj(v.colors)) for (const [n, c] of Object.entries(v.colors)) color(c, p + '/colors/' + esc(n));
      if (isObj(v.styles)) for (const [n, s] of Object.entries(v.styles)) if (isObj(s)) style(s, p + '/styles/' + esc(n));
      if (isObj(v.patterns)) for (const [n, s] of Object.entries(v.patterns)) if (typeof s !== 'string') pattern(s, p + '/patterns/' + esc(n));
      if (isObj(v.lines)) for (const [n, s] of Object.entries(v.lines)) if (typeof s !== 'string') line(s, p + '/lines/' + esc(n));
      if ('layers' in v) {
        if (!isObj(v.layers)) err('S3', p + '/layers', '变体的 layers 是 {id: 字段}');
        else for (const [id, s] of Object.entries(v.layers)) if (isObj(s)) style(s, p + '/layers/' + esc(id), ENTRY_FIELDS);
      }
    }
  }
  // ---- the level written against the features used (S7) --------------------------------
  if (isInt(doc.level)) for (const [f, p] of features)
    if (FEATURE_LEVEL[f] > doc.level) err('S7', p, `用到第 ${FEATURE_LEVEL[f]} 级的特性 ${f}，超出 level ${doc.level}`);
  return {ok: !problems.some(q => q.error), problems, features};
}

// The capability level a file actually uses.
export function levelOf(features) {
  let l = 1;
  for (const f of features.keys()) l = Math.max(l, FEATURE_LEVEL[f] || 1);
  return l;
}
