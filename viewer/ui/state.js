// The page's state, shared by its modules, and small DOM helpers. Every string from a
// shell, a file or a scene goes into the page with textContent.

import {Texts} from './edits.js';

export const st = {
  shell: null,          // shell.js
  renderer: null,       // render/index.js
  pane: null,           // source-pane.js
  texts: new Texts(),   // edits.js
  projects: [],
  project: null,        // the project opened: {id, title, main, entries, files}
  entry: null,
  scene: null,          // the scene shown (the last build that succeeded)
  stale: false,         // the scene shown is not of the texts applied
  meta: null,           // the meta of the last build
  building: null,       // AbortController of the build under way
  buildGen: 0,
  editing: false,
  problems: [],
  warnings: {supported: false, items: []},
  level: {entered: [], path: null},   // the level shown (levels.js)
  mode: 'deep',         // picking: 'deep' through the hierarchy, 'level' the level shown only
  hits: [], hitIdx: 0, lastClick: null,
  sel: null,            // the selected hit
  selLoc: null,         // its source location
  errLoc: null,         // the location of the first problem
  firstFrame: null, firstFrameMs: null,
};

export const $ = id => document.getElementById(id);

export function el(tag, text, cls) {
  const e = document.createElement(tag);
  if (text != null) e.textContent = text;
  if (cls) e.className = cls;
  return e;
}

export function li(...parts) {
  const p = el('li');
  for (const x of parts) p.append(typeof x === 'string' ? document.createTextNode(x) : x);
  return p;
}

export const ms = x => x == null ? '–' : x < 1 ? (x * 1000).toFixed(0) + ' ms' : x.toFixed(2) + ' s';
export const kb = n => n < 1 << 20 ? (n / 1024).toFixed(0) + ' KB' : (n / (1 << 20)).toFixed(1) + ' MB';

export function status(text) { $('status').textContent = text; }
