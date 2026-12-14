// Opening: the shell's projects, a project's entries. Opening another project with texts
// not saved asks first.

import {st, $, el, status} from './state.js';
import {ask} from './dialog.js';
import {rebuild} from './build.js';
import {setEditing, updateDirty} from './editing.js';
import {showProblems, showWarnings, showStale} from './problems.js';
import {loadStyles} from './layers.js';

export async function loadProjects() {
  st.projects = await st.shell.projects();
  const sel = $('project'), groups = new Map();
  sel.replaceChildren();
  for (const p of st.projects) {
    if (!groups.has(p.group)) { const g = el('optgroup'); g.label = p.group; groups.set(p.group, g); sel.append(g); }
    const o = el('option', p.title); o.value = p.id;
    groups.get(p.group).append(o);
  }
}

// Whether texts not saved may be left: true when there are none or the user says so.
export async function confirmLeave() {
  if (!st.texts.unsaved().length) return true;
  const c = await ask('有未保存的修改', '换项目会丢掉还没保存的修改。', [
    {id: 'discard', label: '丢掉修改', primary: true}, {id: 'cancel', label: '取消'}]);
  return c === 'discard';
}

export async function openProject(id, entry) {
  if (st.project && id !== st.project.id && !(await confirmLeave())) { $('project').value = st.project.id; return; }
  status('正在打开项目……');
  let p;
  try { p = await st.shell.open(id); } catch (e) { status('打不开项目：' + e.message); return; }
  if (st.editing) setEditing(false);
  st.project = p;
  $('project').value = id;
  st.texts.load(p.files);
  st.pane.views.clear();
  const es = $('entry');
  es.replaceChildren();
  for (const e of p.entries) { const o = el('option', e); o.value = e; es.append(o); }
  if (!p.entries.length) { const o = el('option', '（唯一入口）'); o.value = ''; es.append(o); }
  st.entry = p.entries.includes(entry) ? entry : (p.entries[0] || null);
  es.value = st.entry || '';
  st.shell.remember(id, st.entry);
  st.pane.show(p.main);
  showProblems([]); showWarnings(null); showStale(null);
  updateDirty();
  loadStyles(id);
  await rebuild(true);
}

export async function openEntry(entry) {
  st.entry = entry || null;
  st.shell.remember(st.project.id, st.entry);
  await rebuild(true);
}
