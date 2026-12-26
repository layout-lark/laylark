// Edit mode, after RNL's viewer ("Editing the text"). Edit (Ctrl+E) turns every file's
// text into an editable text box under the same tabs; nothing is built while typing.
// Leaving edit mode applies the changes: the entry is built again with them, and the
// layout redrawn; with nothing changed, nothing is built. Apply and Exit (Ctrl+Enter) does
// the same; Discard Changes restores the text last applied and leaves. A build that fails
// still closes editing: its problems go to Problems and the last layout stays, marked out
// of date. Texts not saved stay in the page and go with each build; Save writes them.

import {st, $} from './state.js';
import {ask} from './dialog.js';
import {rebuild} from './build.js';

export function setEditing(on) {
  if (on && !st.shell.canBuild) return;
  st.editing = on;
  st.pane.setEditing(on);
  document.body.classList.toggle('editing', on);
  $('edit').setAttribute('aria-pressed', String(on));
  $('edit').textContent = on ? '退出编辑' : '编辑';
  $('apply').hidden = !on;
  $('discard').hidden = !on;
  updateDirty();
}

export function toggleEdit() {
  if (st.editing) exitEdit(); else setEditing(true);
}

// leave edit mode, applying the changes not applied yet
export function exitEdit() {
  const pending = st.texts.pending().length > 0;
  setEditing(false);
  if (pending) rebuild(false);
}

export async function discard() {
  if (st.texts.pending().length) {
    const c = await ask('放弃修改', '放弃上次应用之后的修改，回到上次应用的文本吗？', [
      {id: 'discard', label: '放弃修改', primary: true}, {id: 'cancel', label: '取消'}]);
    if (c !== 'discard') return;
  }
  st.texts.discard();
  st.pane.refresh();
  setEditing(false);
}

// The marks of texts not applied or not saved: the tabs, Save, the page title, the shell.
export function updateDirty() {
  const unsaved = st.texts.unsaved().length > 0, pending = st.texts.pending().length > 0;
  $('save').disabled = !st.shell || !st.shell.canSave || !unsaved;
  $('apply').disabled = !pending;
  $('dirty').textContent = pending ? '有未应用的修改' : unsaved ? '有未保存的修改' : '';
  document.title = (unsaved ? '● ' : '') + (st.project ? st.project.title + ' — ' : '') + 'Laylark viewer';
  if (st.shell) st.shell.setDirty(unsaved);
}
