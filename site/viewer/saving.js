// Save (Ctrl+S): the shell writes the files with changes not saved, each given with the md5
// of the text the page read. When another program changed a file since, nothing is written
// and the page asks: Overwrite, Reload (read the files again, dropping the changes made
// here) or Cancel (RNL decision 0011).

import {st, status} from './state.js';
import {ask} from './dialog.js';
import {rebuild} from './build.js';
import {updateDirty} from './editing.js';

export async function save() {
  if (!st.shell.canSave || !st.project) return;
  const paths = st.texts.unsaved();
  if (!paths.length) return;
  const files = paths.map(p => { const f = st.texts.get(p); return {path: p, text: f.held, md5: f.md5}; });
  let r;
  try {
    r = await st.shell.save(st.project.id, files, false);
    if (r.conflicts && r.conflicts.length) {
      const names = r.conflicts.map(c => c.path).join('、');
      const c = await ask('文件在磁盘上被改过', names + ' 在页面读入之后被别的程序改过。', [
        {id: 'overwrite', label: '覆盖', primary: true}, {id: 'reload', label: '重读（丢掉这里的修改）'},
        {id: 'cancel', label: '取消'}]);
      if (c === 'overwrite') r = await st.shell.save(st.project.id, files, true);
      else if (c === 'reload') { await reload(r.conflicts.map(x => x.path)); return; }
      else return;
    }
  } catch (e) {
    status('保存失败：' + e.message);
    return;
  }
  const by = new Map(files.map(f => [f.path, f.text]));
  for (const f of r.files || []) st.texts.saved(f.path, by.get(f.path), f.md5);
  st.pane.renderTabs();
  updateDirty();
  status('已保存 ' + (r.files || []).map(f => f.path).join('、'));
}

// Read files again from disk, replacing what the page holds, and build again.
export async function reload(paths) {
  const files = await st.shell.read(st.project.id, paths);
  for (const f of files) st.texts.reread(f);
  st.pane.refresh();
  updateDirty();
  await rebuild(false);
}
