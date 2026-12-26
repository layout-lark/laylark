// Building and showing: the shell builds the entry with the texts held (a workspace in, a
// scene out), and the page shows the scene. A rebuild keeps the view, the level shown and
// the selection. A build that fails puts its problems in Problems and keeps the last good
// layout, marked as out of date. A newer build cancels the one under way.

import {st, $, ms, kb, status} from './state.js';
import {parseScene} from './scene.js';
import {showProblems, showWarnings, showStale, KIND} from './problems.js';
import {warningStatusText} from './warnings.js';
import {applyStyles} from './layers.js';
import {renderTree, renderCrumbs, levelNames, restoreLevel} from './hierarchy.js';
import {TOP} from './levels.js';
import {select, selectionKey, findSelection, cursorAt, applyMarks} from './selection.js';
import {showInfo} from './details.js';
import {updateDirty} from './editing.js';

// Build the entry shown. `fresh`: a project or entry just opened (fit the view, roots).
export async function rebuild(fresh) {
  if (!st.project) return;
  if (st.building) st.building.abort();
  const ctl = new AbortController(), gen = ++st.buildGen;
  st.building = ctl;
  const edits = st.texts.edits();
  st.texts.markApplied();
  st.pane.renderTabs();
  updateDirty();
  const keep = !fresh && !!st.scene;
  const level = keep ? levelNames() : null, selKey = keep ? selectionKey() : null;
  $('busy').hidden = false;
  status('正在求值……');
  const t0 = performance.now();
  let built;
  try {
    built = await st.shell.build(st.project.id, st.entry, edits, ctl.signal);
  } catch (e) {
    if (gen !== st.buildGen) return;
    built = {meta: {ok: false, problems: [{kind: 'transport', code: 'transport', message: e.message}]}, buffer: null};
  } finally {
    if (gen === st.buildGen) { st.building = null; $('busy').hidden = true; }
  }
  if (gen !== st.buildGen) return;
  const meta = built.meta, t1 = performance.now();
  const problems = meta.problems || [];
  if (problems.some(p => p.kind === 'cancelled')) return;
  let scene = null;
  if (meta.ok && built.buffer) {
    try { scene = parseScene(built.buffer, built.offset); } catch (e) {
      problems.push({kind: 'host', code: 'scene', message: '场景数据读不出：' + e.message});
    }
  }
  meta.client = {request: (t1 - t0) / 1000, parse: (performance.now() - t1) / 1000, bytes: built.bytes || 0};
  st.meta = meta;
  if (scene) show(scene, keep, level, selKey);
  else {
    showStale(problems[0] || {kind: 'host', message: '没有结果'});
    showProblems(problems);
    showWarnings(meta);
    showStatus();
    applyMarks();
    if (st.scene) cursorAt(st.pane.cur, st.pane.curLine);
  }
}

// Show a scene; with `keep`, at the same view, level and selection when they are still there.
export function show(scene, keep, level = null, selKey = null) {
  st.scene = scene;
  st.hits = []; st.lastClick = null;
  st.firstFrame = performance.now();
  st.renderer.setScene(scene, keep);
  $('empty').hidden = true;
  showStale(null);
  showProblems((st.meta && st.meta.problems) || []);
  showWarnings(st.meta);
  applyStyles(); renderTree();
  if (keep) restoreLevel(level); else { st.level = TOP; renderCrumbs(); }
  const hit = keep ? findSelection(selKey) : null;
  if (hit) select(hit, false); else { st.sel = null; showInfo(null); }
  for (const f of Object.keys(scene.files || {}))       // files the project does not list
    if (!st.texts.has(f)) st.texts.add(f, scene.files[f]);
  st.pane.renderTabs();
  cursorAt(st.pane.cur, st.pane.curLine);
  applyMarks();
  showStatus();
}

export function showStatus(frame) {
  const m = st.meta;
  if (!m) return;
  const t = m.timings || {}, c = m.client || {};
  const parts = [];
  const wt = warningStatusText(st.warnings);
  if (st.scene && !st.stale) {
    const s = st.scene.stats;
    if (st.shell.platform === 'static') parts.push('预先生成的场景', '读取 ' + ms(c.request));
    else if (t.eval != null) parts.push('求值 ' + ms(t.eval), '导出 ' + ms((t.view || 0) + (t.scene || 0)), '往返 ' + ms(c.request));
    parts.push(kb(c.bytes || 0), '解析 ' + ms(c.parse), '上传 ' + ms((st.renderer.stats.upload || 0) / 1000));
    if (st.firstFrameMs != null) parts.push('首帧 ' + ms(st.firstFrameMs / 1000));
    if (frame) parts.push('帧 ' + frame.frame.toFixed(1) + ' ms（' + frame.inst + ' 处放置，' + frame.boxes + ' 个外框）');
    if (wt) parts.push(wt);
    parts.push(s.structs + ' 个结构，' + s.elements + ' 个元素，摊平 ' + s.flat);
  } else {
    const p = (m.problems || [])[0];
    if (p) parts.push((KIND[p.kind] || '错误') + (t.eval != null ? '，求值 ' + ms(t.eval) : ''));
    if (wt) parts.push(wt);
  }
  status(parts.join(' · '));
}
