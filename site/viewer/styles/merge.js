// Merging the levels of style files (viewer/style-format.md 7.2) and applying a media variant
// (6), keeping where each value came from. A merged set is
//   {colors, patterns, lines, styles, entries: [{id, e, pos}], panels, variants, base, for,
//    origin: {colors: {name: level}, styles: {name: {field: level}}, entries: {id: {field: level}}}}
// with plain objects copied, never the files' own.

import {defaultId, STYLE_FIELDS} from './validate.js';

const isObj = v => v && typeof v === 'object' && !Array.isArray(v);
const copy = v => v === undefined ? v : JSON.parse(JSON.stringify(v));
const STYLE_KEYS = [...STYLE_FIELDS].filter(k => k !== 'x');

export function emptySet() {
  return {colors: {}, patterns: {}, lines: {}, styles: {}, entries: [], panels: null, colormap: null,
    variants: {dark: [], light: [], print: []}, base: 'dark',
    origin: {colors: {}, patterns: {}, lines: {}, styles: {}, entries: {}}};
}

// field-wise merge of style package `b` over `a`; `text` one level deeper
function mergeStyle(a, b, org, level) {
  const out = Object.assign({}, a);
  for (const [k, v] of Object.entries(b)) {
    out[k] = k === 'text' && isObj(a[k]) && isObj(v) ? Object.assign({}, a[k], v) : copy(v);
    if (org) org[k] = level;
  }
  return out;
}

// Merge entry `e` of `level` into `set`; problems go to `report(code, msg)`.
function mergeEntry(set, e, level, report) {
  const id = e.id ?? defaultId(e.source);
  const k = set.entries.findIndex(x => x.id === id);
  if (e.removed) { if (k >= 0) set.entries.splice(k, 1); delete set.origin.entries[id]; return; }
  if (k < 0) {
    if (!e.source) {                     // the user level may name entries no longer there
      if (level !== 'user') report('S6', `条目 ${id} 在低一级里没有，又没写 source`);
      return;
    }
    const org = set.origin.entries[id] = {};
    for (const f of Object.keys(e)) org[f] = level;
    set.entries.push({id, e: copy(e), pos: set.entries.length});
    return;
  }
  const old = set.entries[k].e, org = set.origin.entries[id] || (set.origin.entries[id] = {});
  let merged = Object.assign({}, old);
  // paint and the single style exclude each other: the higher level's choice wins
  if ('paint' in e) for (const f of ['style', ...STYLE_KEYS]) delete merged[f];
  if ('style' in e || STYLE_KEYS.some(f => f in e)) delete merged.paint;
  merged = mergeStyle(merged, e, org, level);
  set.entries[k].e = merged;
}

// Merge one file `doc` of `level` ('auto', 'pdk', 'project', 'user') into `set`.
export function mergeFile(set, doc, level, report) {
  for (const t of ['colors', 'patterns', 'lines']) if (isObj(doc[t]))
    for (const [n, v] of Object.entries(doc[t])) { set[t][n] = copy(v); set.origin[t][n] = level; }
  if (isObj(doc.styles)) for (const [n, v] of Object.entries(doc.styles)) {
    const org = set.origin.styles[n] || (set.origin.styles[n] = {});
    set.styles[n] = mergeStyle(set.styles[n] || {}, v, org, level);
  }
  if (Array.isArray(doc.layers)) for (const e of doc.layers) mergeEntry(set, e, level, report);
  if (Array.isArray(doc.panels)) set.panels = copy(doc.panels);
  if (doc.colormap) set.colormap = copy(doc.colormap);
  if (isObj(doc.variants)) for (const m of ['dark', 'light', 'print'])
    if (isObj(doc.variants[m])) set.variants[m].push({level, v: doc.variants[m]});
  if (level === 'pdk' || level === 'auto') {
    if (doc.base) set.base = doc.base;
  }
}

// `set` with the written variant of medium `m` applied (6); false when none was written.
export function applyVariant(set, m) {
  const list = set.variants[m];
  if (!list.length) return false;
  for (const {level, v} of list) {
    for (const t of ['colors', 'patterns', 'lines']) if (isObj(v[t]))
      for (const [n, x] of Object.entries(v[t])) { set[t][n] = copy(x); set.origin[t][n] = level; }
    if (isObj(v.styles)) for (const [n, s] of Object.entries(v.styles)) {
      const org = set.origin.styles[n] || (set.origin.styles[n] = {});
      set.styles[n] = mergeStyle(set.styles[n] || {}, s, org, level);
    }
    if (isObj(v.layers)) for (const [id, s] of Object.entries(v.layers)) {
      const x = set.entries.find(y => y.id === id);
      if (x) x.e = mergeStyle(x.e, s, set.origin.entries[id] || (set.origin.entries[id] = {}), level);
    }
  }
  return true;
}

export function cloneSet(set) {
  return Object.assign(copy(Object.assign({}, set, {variants: null})), {variants: set.variants});
}
