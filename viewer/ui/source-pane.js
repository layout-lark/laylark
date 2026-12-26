// The source pane: a tab per file, line numbers, and the text of the file shown.
//
// Read mode, the usual one: the text is coloured (syntax.js) and cannot be changed; a
// transparent read-only <textarea> lies over the coloured lines, so that the caret, the
// selection and copying are the browser's own. Edit mode (editing.js): the same text box
// takes input and shows its text plain, as RNL's viewer does; nothing is built while typing.
// Marks on lines: the cursor line, the source of the selection, an error.
// Text from files enters the page with textContent only.

import {highlightFile} from './syntax.js';

const LINE_PX = 20;

const mk = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};

export const fileLabel = path => path.replace('<prelude>', '前导库');

export class SourcePane {
  // `tabs` and `body` are elements of the page; `texts` an edits.js Texts
  constructor(tabs, body, texts, {onCursor, onInput, onShow} = {}) {
    this.tabsEl = tabs; this.texts = texts;
    this.onCursor = onCursor || (() => {});
    this.onInput = onInput || (() => {});
    this.onShow = onShow || (() => {});
    this.gutter = mk('div', 'gutter');
    this.wrap = mk('div', 'ed-wrap');
    this.back = mk('div', 'ed-back');
    this.ta = mk('textarea', 'ed-text');
    this.ta.spellcheck = false;
    this.ta.readOnly = true;
    for (const [k, v] of [['autocapitalize', 'off'], ['autocomplete', 'off'], ['wrap', 'off'], ['aria-label', '源码']])
      this.ta.setAttribute(k, v);
    this.wrap.append(this.back, this.ta);
    body.append(this.gutter, this.wrap);
    this.cur = null;
    this.editing = false;
    this.views = new Map();     // path -> {sel, top, left}
    this.rows = [];
    this.marks = new Map();     // line -> 'sel' | 'err'
    this.curLine = 0;
    this.pending = false;
    this.ta.addEventListener('input', () => {
      if (!this.editing || this.ta.readOnly || !this.cur) return;
      this.texts.hold(this.cur, this.ta.value);
      this.schedule();
      this.onInput(this.cur);
    });
    this.ta.addEventListener('scroll', () => this.sync());
    for (const ev of ['keyup', 'click', 'select', 'focus']) this.ta.addEventListener(ev, () => this.cursorMoved());
    this.ta.addEventListener('keydown', e => this.key(e));
  }

  // ---- files and tabs ------------------------------------------------------------------
  renderTabs() {
    const tabs = this.tabsEl;
    tabs.replaceChildren();
    for (const path of this.texts.order) {
      const f = this.texts.get(path);
      const b = mk('button', null, fileLabel(path));
      b.type = 'button'; b.setAttribute('role', 'tab'); b.title = path + (f.readonly ? '（只读）' : '');
      b.setAttribute('aria-selected', String(path === this.cur));
      if (this.texts.isPending(path)) b.classList.add('pending');
      else if (this.texts.isUnsaved(path)) b.classList.add('unsaved');
      if (this.markFile === path && path !== this.cur) b.classList.add('mark');
      b.addEventListener('click', () => this.show(path));
      tabs.append(b);
      if (path === this.cur) requestAnimationFrame(() => b.scrollIntoView({block: 'nearest', inline: 'nearest'}));
    }
  }

  // Show `path`, with the caret at (line, col) when given (1-based), scrolled to the middle.
  show(path, line, col) {
    if (!this.texts.has(path)) return false;
    if (this.cur && this.texts.has(this.cur)) this.views.set(this.cur, this.state());
    this.cur = path;
    const f = this.texts.get(path), v = this.views.get(path) || {};
    this.ta.value = f.held;
    this.ta.readOnly = !this.editing || f.readonly;
    this.render();
    this.ta.selectionStart = this.ta.selectionEnd = Math.min(v.sel || 0, f.held.length);
    this.ta.scrollTop = v.top || 0;
    this.ta.scrollLeft = v.left || 0;
    this.sync();
    if (line) this.reveal(line, col);
    else this.cursorMoved(true);
    this.renderTabs();
    this.onShow(path);
    return true;
  }

  // the file shown again, after its text changed outside the pane (discard, reread)
  refresh() {
    if (!this.cur || !this.texts.has(this.cur)) return;
    const st = this.state();
    this.ta.value = this.texts.get(this.cur).held;
    this.render();
    this.ta.selectionStart = this.ta.selectionEnd = Math.min(st.sel, this.ta.value.length);
    this.ta.scrollTop = st.top; this.ta.scrollLeft = st.left;
    this.sync();
    this.renderTabs();
  }

  state() { return {sel: this.ta.selectionStart, top: this.ta.scrollTop, left: this.ta.scrollLeft}; }

  // ---- modes -----------------------------------------------------------------------------
  setEditing(on) {
    this.editing = on;
    this.wrap.classList.toggle('editing', on);
    const f = this.cur && this.texts.get(this.cur);
    this.ta.readOnly = !on || !f || f.readonly;
    this.render();
    this.sync();
    if (on) this.ta.focus({preventScroll: true});
  }

  // ---- drawing -----------------------------------------------------------------------------
  schedule() {
    if (this.pending) return;
    this.pending = true;
    requestAnimationFrame(() => { this.pending = false; this.render(); this.cursorMoved(); });
  }

  render() {
    const text = this.ta.value;
    const lines = this.editing ? text.split('\n').map(t => [[t, '']]) : highlightFile(this.cur, text);
    const frag = document.createDocumentFragment(), gfrag = document.createDocumentFragment();
    this.rows = lines.map((pieces, i) => {
      const row = mk('div');
      if (!this.editing) for (const [t, c] of pieces) row.append(c ? mk('span', c, t) : document.createTextNode(t));
      else row.textContent = '​';
      frag.append(row);
      gfrag.append(mk('div', null, String(i + 1)));
      return row;
    });
    this.back.replaceChildren(frag);
    this.gutter.replaceChildren(gfrag);
    this.applyMarks();
  }

  sync() {
    this.back.style.transform = `translate(${-this.ta.scrollLeft}px, ${-this.ta.scrollTop}px)`;
    this.gutter.scrollTop = this.ta.scrollTop;
  }

  lineCol(pos) {
    const before = this.ta.value.slice(0, pos);
    const line = before.split('\n').length;
    return [line, pos - before.lastIndexOf('\n')];
  }

  cursorMoved(force) {
    const [line, col] = this.lineCol(this.ta.selectionStart);
    if (line === this.curLine && !force) return;
    this.curLine = line;
    this.applyMarks();
    this.onCursor(this.cur, line, col);
  }

  setMarks(marks) { this.marks = marks; this.applyMarks(); }

  applyMarks() {
    const g = this.gutter.children;
    this.rows.forEach((row, i) => {
      const m = this.marks.get(i + 1) || (i + 1 === this.curLine ? 'cur' : '');
      if (row.className !== m) row.className = m;
      if (g[i] && g[i].className !== m) g[i].className = m;
    });
  }

  // Put the caret at (line, col), 1-based, and scroll it to the middle; the focus stays.
  reveal(line, col) {
    const lines = this.ta.value.split('\n');
    let pos = 0;
    for (let i = 0; i < Math.min(line - 1, lines.length); i++) pos += lines[i].length + 1;
    pos += Math.max(0, Math.min((col || 1) - 1, (lines[line - 1] || '').length));
    this.ta.selectionStart = this.ta.selectionEnd = pos;
    this.ta.scrollTop = Math.max(0, (line - 1) * LINE_PX - this.ta.clientHeight / 2);
    this.sync();
    this.cursorMoved(true);
  }

  // Tab puts in four spaces; through the browser's insertion, so Undo takes it back
  key(e) {
    if (!this.editing || this.ta.readOnly || e.key !== 'Tab' || e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return;
    e.preventDefault();
    if (!document.execCommand('insertText', false, '    ')) {
      this.ta.setRangeText('    ', this.ta.selectionStart, this.ta.selectionEnd, 'end');
      this.ta.dispatchEvent(new Event('input'));
    }
  }
}
