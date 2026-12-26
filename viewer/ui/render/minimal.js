import { el, icon, node, t } from './chrome.js';
import { button } from '../explorer.js';

// Unified compact chrome shared by minimal mode (M), web embed (?embed=1), and sidebar panel.
// Reuses the single floating #tools rail; never creates a second toolbar.
export function createMinimal({ layers, listStyles, setStyle, ascend, ruler, embedded = false, onChange }) {
  const body = document.body, stage = el('stage'), toolbar = el('tools');
  const path = node('nav'), popover = node('section');
  path.id = 'minimal-path';
  popover.id = 'quick-layers';
  popover.hidden = true;
  if (toolbar) toolbar.setAttribute('role', 'toolbar');
  stage.append(path, popover);
  for (const part of [path, popover]) {
    for (const type of ['pointerdown', 'pointerup', 'dblclick', 'wheel'])
      part.addEventListener(type, e => e.stopPropagation());
  }
  let locked = !!embedded;
  const active = () => body.classList.contains('viewer-minimal') || body.classList.contains('embed');
  function toggle() {
    if (locked) return;
    const focused = document.activeElement;
    close();
    document.dispatchEvent(new CustomEvent('panel-popover-open', { detail: { source: 'minimal-toggle' } }));
    body.classList.toggle('viewer-minimal');
    if (focused && focused !== body && !focused.getClientRects().length) el('overlay').focus();
    onChange();
  }
  function setMinimalLocked(value) {
    if (value && !active()) toggle();
    locked = !!value || !!embedded;
    full.hidden = locked;
    onChange();
  }

  const labels = [];
  function ensureTool(id, glyph, zh, en, action) {
    let b = el(id);
    if (!b || !b.tagName) {
      b = button(toolbar, '', action);
      b.id = id;
      b.append(icon(glyph));
    } else {
      if (toolbar && b.parentElement !== toolbar) toolbar.append(b);
      b.onclick = action;
      if (!b.children?.length) b.append(icon(glyph));
    }
    labels.push(() => {
      const label = t(zh, en);
      b.title = label;
      b.setAttribute('aria-label', label);
    });
    return b;
  }

  const quick = ensureTool('minimal-layers', 'layers', '快捷图层', 'Quick Layers', () => {
    if (close()) return;
    document.dispatchEvent(new CustomEvent('panel-popover-open', { detail: { source: quick } }));
    quick.setAttribute('aria-expanded', 'true');
    popover.hidden = false;
    renderLayers(layers.snapshot());
  });
  quick.setAttribute('aria-haspopup', 'true');
  quick.setAttribute('aria-controls', popover.id);
  quick.setAttribute('aria-expanded', 'false');

  const full = ensureTool('minimal-full', 'side', '完整查看器 · M', 'Full Viewer · M', toggle);
  full.hidden = locked;

  function sync() {
    for (const label of labels) label();
    if (!popover.hidden) renderLayers(layers.snapshot());
  }
  sync();

  function close(restoreFocus = false) {
    if (popover.hidden) return false;
    popover.hidden = true;
    quick.setAttribute('aria-expanded', 'false');
    if (restoreFocus) quick.focus();
    return true;
  }
  document.addEventListener('pointerdown', e => {
    if (!popover.contains(e.target) && !quick.contains(e.target)) close();
  }, true);
  document.addEventListener('panel-popover-open', e => {
    if (e.detail?.source !== quick) close();
  });
  function renderLayers({ entries, visibleCount, totalCount }) {
    if (popover.hidden) return;
    const scroll = popover.lastElementChild?.scrollTop ?? 0;
    const head = node('div', '', 'row');
    head.append(node('strong', visibleCount + ' / ' + totalCount));
    button(head, t('全显', 'Show all'), () => layers.setAll(true, { ignoreSearch: true }));
    button(head, t('全隐', 'Hide all'), () => layers.setAll(false, { ignoreSearch: true }));
    popover.replaceChildren(head);
    const styles = listStyles();
    if (styles.length) {
      const select = node('select');
      select.setAttribute('aria-label', t('样式', 'Style'));
      for (const s of styles) select.add(new Option(s.label, s.name, false, s.selected));
      select.onchange = () => setStyle(select.value);
      popover.append(select);
    }
    const list = node('div', '', 'quick-list');
    for (const { entryIndex: i, visible, disabled, solo, name, layers: pairs } of entries) {
      const row = node('div', '', disabled ? 'row is-disabled' : 'row'), label = node('label'), box = node('input');
      box.type = 'checkbox';
      box.disabled = !!disabled;
      box.checked = !disabled && visible;
      box.onchange = () => layers.setVisible(i, box.checked);
      label.title = pairs.map(pair => pair.join('/')).join(', ');
      label.append(box, layers.sample(i), node('span', name || label.title));
      row.append(label);
      const b = button(row, 'S', () => layers.solo(i, !solo), t('独显 / 恢复', 'Solo / restore'));
      b.disabled = !!disabled;
      b.setAttribute('aria-pressed', String(!disabled && solo));
      list.append(row);
    }
    popover.append(list);
    list.scrollTop = scroll;
  }
  layers.subscribe(renderLayers);

  function crumbs(names, inPlace, canBack) {
    path.replaceChildren();
    if (canBack) button(path, '', () => ascend(), t('返回 · Shift+B', 'Back · Shift+B')).append(icon('back'));
    names.forEach((name, i) => {
      if (i) path.append(node('span', '›', 'mut'));
      if (i + 1 < names.length) button(path, name, () => ascend(i));
      else path.append(node('strong', name));
    });
    if (inPlace) path.append(node('span', t('原地', 'In-place'), 'crumb-badge'));
  }
  function mountPanelControls(mount) {
    const cleanup = mount(toolbar);
    return () => cleanup?.();
  }
  return { active, toggle, close, crumbs, sync, setMinimalLocked, mountPanelControls, get locked() { return locked; } };
}
