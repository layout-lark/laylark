// The start of the page: the shell, the renderer, the source pane, the commands and keys,
// then the project to open.

import {st, $, status} from './state.js';
import {chooseShell} from './shell.js';
import {createRenderer} from './render/index.js';
import {SourcePane} from './source-pane.js';
import {setupPanels} from './panels.js';
import {setupCanvas} from './canvas.js';
import {cursorAt, applyMarks, select} from './selection.js';
import {setAllLayers} from './layers.js';
import {loadProjects, openProject, openEntry} from './open.js';
import {setEditing, toggleEdit, exitEdit, discard, updateDirty} from './editing.js';
import {save} from './saving.js';
import {rebuild} from './build.js';
import {showProblems, showWarnings} from './problems.js';
import {showInfo} from './details.js';
import {installDebug, onFrame} from './debug.js';
import {drill, goBack} from './hierarchy.js';
import {setMode, toggleMode, showShortcuts} from './shortcuts.js';

function commands() {
  $('edit').addEventListener('click', toggleEdit);
  $('apply').addEventListener('click', exitEdit);
  $('discard').addEventListener('click', discard);
  $('save').addEventListener('click', save);
  $('fit').addEventListener('click', () => st.renderer.fit());
  $('mode').addEventListener('click', toggleMode);
  $('help').addEventListener('click', showShortcuts);
  $('back').addEventListener('click', goBack);
  $('all-on').addEventListener('click', () => setAllLayers(true));
  $('all-off').addEventListener('click', () => setAllLayers(false));
  $('project').addEventListener('change', e => openProject(e.target.value));
  $('entry').addEventListener('change', e => openEntry(e.target.value));
  document.addEventListener('keydown', e => {
    const mod = e.ctrlKey || e.metaKey, k = e.key.toLowerCase();
    if (mod && k === 's') { e.preventDefault(); save(); return; }
    if (mod && k === 'e' && st.shell.canBuild) { e.preventDefault(); toggleEdit(); return; }
    if (mod && e.key === 'Enter' && st.editing) { e.preventDefault(); exitEdit(); return; }
    if (mod && e.key === 'Enter' && !st.editing && st.shell.canBuild) { e.preventDefault(); rebuild(false); return; }
    const t = e.target && e.target.tagName;
    if (t === 'TEXTAREA' && st.editing && e.key === 'Escape') { $('edit').focus(); return; }
    // the keys below work unless the caret is in a text box being typed in; the read-only
    // source view counts as not typing
    if ((t === 'TEXTAREA' && st.editing) || t === 'INPUT' || t === 'SELECT' || mod) return;
    if (document.querySelector('dialog[open]')) return;
    if (e.altKey) {
      if (e.key === 'ArrowUp') { e.preventDefault(); goBack(); }
      return;
    }
    if (k === 'f') st.renderer.fit();
    else if (k === 'h') toggleMode();
    else if (e.key === '?' || (e.key === '/' && e.shiftKey)) showShortcuts();
    else if (e.key === 'Escape') select(null);
    else if (e.key === 'Backspace') { e.preventDefault(); goBack(); }
    else if (e.key === 'Enter' && t !== 'BUTTON' && t !== 'SUMMARY' && t !== 'A' && st.sel && st.sel.kind === 'inst') {
      e.preventDefault(); drill(st.sel, e.shiftKey);
    }
  });
}

async function start() {
  try {
    st.shell = await chooseShell();
  } catch (e) {
    $('empty').textContent = e.message;
    return;
  }
  document.body.dataset.shell = st.shell.platform;
  $('edit').hidden = !st.shell.canBuild;
  $('save').hidden = !st.shell.canSave;
  const prefer = new URLSearchParams(location.search).get('renderer');
  st.renderer = createRenderer($('gl'), $('ov'), prefer);
  st.renderer.onDraw = onFrame;
  $('renderer').textContent = st.renderer.kind === 'webgl2' ? 'WebGL2' : 'Canvas 2D';
  st.pane = new SourcePane($('tabs'), $('editor'), st.texts, {
    onCursor: (file, line) => cursorAt(file, line),
    onInput: () => { st.pane.renderTabs(); updateDirty(); },
    onShow: () => applyMarks(),
  });
  setupPanels();
  setupCanvas();
  commands();
  installDebug();
  setEditing(false);
  setMode('deep');
  showInfo(null);
  showProblems([]);
  showWarnings(null);
  try {
    await loadProjects();
  } catch (e) {
    status('');
    $('empty').textContent = e.message;
    return;
  }
  const first = await st.shell.initial();
  let id = first && st.projects.some(p => p.id === first.project) ? first.project : null;
  if (!id && st.projects.length) id = st.projects[0].id;
  if (id) await openProject(id, first && first.entry);
}

start();
