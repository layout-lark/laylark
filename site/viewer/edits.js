// The texts of the files of the project shown, per file by its project path:
//   read     the text on disk as the page last read or saved it, with its md5;
//   held     the text the page holds, which edit mode changes;
//   applied  the text the scene shown was built from.
// A file has changes not applied when held != applied, and changes not saved when
// held != read. A build sends the held text of every file that differs from what was read.
// Files that the scene names but the project does not list (the prelude) are read only.
// Text is kept with "\n" line ends, as a text box gives it. No DOM: tested with node.

export class Texts {
  constructor() { this.files = new Map(); this.order = []; }

  // the project's files, as the shell opened them
  load(files) {
    this.files = new Map(); this.order = [];
    for (const f of files) this.add(f.path, f.text, f.md5, !!f.readonly);
  }

  add(path, text, md5 = null, readonly = true) {
    text = text.replace(/\r\n/g, '\n');
    if (!this.files.has(path)) this.order.push(path);
    this.files.set(path, {path, read: text, md5, held: text, applied: text, readonly});
  }

  has(path) { return this.files.has(path); }
  get(path) { return this.files.get(path); }
  text(path) { const f = this.files.get(path); return f ? f.held : null; }

  hold(path, text) {
    const f = this.files.get(path);
    if (f && !f.readonly) f.held = text;
  }

  // paths with changes not applied / not saved
  pending() { return this.order.filter(p => { const f = this.files.get(p); return f.held !== f.applied; }); }
  unsaved() { return this.order.filter(p => { const f = this.files.get(p); return !f.readonly && f.held !== f.read; }); }
  isPending(path) { const f = this.files.get(path); return !!f && f.held !== f.applied; }
  isUnsaved(path) { const f = this.files.get(path); return !!f && !f.readonly && f.held !== f.read; }

  // {path: text} to build with: every file whose held text is not what was read
  edits() {
    const out = {};
    for (const p of this.unsaved()) out[p] = this.files.get(p).held;
    return out;
  }

  // the held texts were built from (whether the build succeeded or not)
  markApplied() { for (const f of this.files.values()) f.applied = f.held; }

  // drop the changes not applied
  discard() { for (const f of this.files.values()) f.held = f.applied; }

  // `text` of `path` was written, with `md5`; typing since the save stays held
  saved(path, text, md5) {
    const f = this.files.get(path);
    if (f) { f.read = text; f.md5 = md5; }
  }

  // the file as on disk now, replacing what the page held
  reread(file) {
    const f = this.files.get(file.path), text = file.text.replace(/\r\n/g, '\n');
    if (!f) { this.add(file.path, text, file.md5, !!file.readonly); return; }
    f.read = f.held = f.applied = text; f.md5 = file.md5;
  }
}
