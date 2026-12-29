import { el, t as T, node, tip, icon } from './chrome.js';

export function relocate(docks, selected, n) {
  const from = docks.findIndex((list) => list.includes(n));
  if (from < 0) return;
  const to = 1 - from,
    list = docks[from],
    idx = list.indexOf(n);
  list.splice(idx, 1);
  docks[to].push(n);
  docks[to].sort((a, b) => a - b);
  if (selected[from] === n) selected[from] = list[Math.min(idx, list.length - 1)] ?? null;
  selected[to] = n;
}

// Reserve the canvas, divider pixels, and any collapsed edge expand rails.
// Keep requested widths separate so widening the window restores the user's split.
const reserve = 265;
export const RAIL_WIDTH = 18;
export const NARROW_BREAKPOINT = 960;
// Unified narrow-screen tab order: Layers first, then Hierarchy, Source, Library, Inspector, Assertions.
export const NARROW_TAB_ORDER = [4, 3, 2, 1, 5, 6];

export function isNarrowViewport(width = typeof innerWidth === 'number' ? innerWidth : 1280) {
  return width <= NARROW_BREAKPOINT;
}

export function dockWidths(width, left, right, extraReserve = 0) {
  const available = Math.max(0, width - reserve - extraReserve);
  const clamp = (n) => Math.min(n, Math.floor(width * 0.45));
  left = clamp(left);
  right = clamp(right);
  if (left + right <= available) return [left, right];
  const half = Math.floor(available / 2);
  left = Math.min(left, Math.max(half, available - right));
  return [left, available - left];
}

export function docksUI() {
  const root = document.documentElement;
  let narrow = isNarrowViewport(innerWidth);
  const docks = [
      [1, 2, 3],
      [4, 5, 6]
    ],
    selected = [2, 4],
    desktopExpanded = [true, true],
    expanded = narrow ? [false, false] : [desktopExpanded[0], desktopExpanded[1]],
    owner = (n) => (docks[0].includes(n) ? 0 : 1);
  let narrowOpen = false;
  let narrowSelected = 4;
  const layoutListeners = [];
  const titles = () => [
    '',
    T('资源库', 'Library'),
    T('源码', 'Source'),
    T('层次', 'Hierarchy'),
    T('图层', 'Layers'),
    T('检查器', 'Inspector'),
    T('断言', 'Assertions')
  ];

  const sides = [el('left'), el('right')];
  const rails = [el('railL'), el('railR')];
  const narrowPanelsBtn = el('narrowPanels');
  const backdrop = el('dockBackdrop');
  const preferred = [null, null];

  function narrowTabs() {
    const all = new Set([...docks[0], ...docks[1]]);
    const ordered = NARROW_TAB_ORDER.filter((k) => all.has(k));
    for (const k of all) {
      if (!ordered.includes(k)) ordered.push(k);
    }
    return ordered;
  }

  function scrollActiveTabIntoView(tabId) {
    const btn = el('tab' + tabId);
    btn?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }

  function select(n) {
    if (n < 1 || n > 6) return;
    const side = owner(n);
    selected[side] = n;
    if (isNarrowViewport(innerWidth) && narrowSelected === 2 && n === 1) {
      narrowSelected = 1;
    }
    layout();
  }

  function activate(n) {
    if (document.body.classList.contains('viewer-minimal')) return;
    if (n < 1 || n > 6) return;
    if (isNarrowViewport(innerWidth)) {
      narrowSelected = n;
      narrowOpen = true;
      expanded[0] = false;
      expanded[1] = true;
      layout();
      scrollActiveTabIntoView(n);
      return;
    }
    const side = owner(n);
    selected[side] = n;
    expanded[side] = true;
    desktopExpanded[side] = true;
    layout();
  }

  function move(n) {
    relocate(docks, selected, n);
    activate(n);
  }

  function toggle(side) {
    if (document.body.classList.contains('viewer-minimal')) return;
    if (isNarrowViewport(innerWidth)) {
      if (narrowTabs().length === 0) return;
      narrowOpen = !narrowOpen;
      expanded[0] = false;
      expanded[1] = narrowOpen;
      layout();
      if (narrowOpen) scrollActiveTabIntoView(narrowSelected);
      return;
    }
    if (docks[side].length === 0) return;
    expanded[side] = !expanded[side];
    desktopExpanded[side] = expanded[side];
    layout();
  }

  function closeDrawers() {
    if (!isNarrowViewport(innerWidth)) return false;
    if (!narrowOpen && !expanded[0] && !expanded[1]) return false;
    narrowOpen = false;
    expanded[0] = false;
    expanded[1] = false;
    layout();
    return true;
  }

  rails[0].onclick = () => {
    if (docks[0].length) toggle(0);
  };
  rails[1].onclick = () => {
    if (docks[1].length) toggle(1);
  };
  if (narrowPanelsBtn) {
    narrowPanelsBtn.onclick = () => {
      toggle(1);
    };
  }
  if (backdrop) {
    backdrop.onclick = () => closeDrawers();
  }

  function railLabels() {
    for (const side of [0, 1]) {
      const rail = rails[side];
      const empty = docks[side].length === 0;
      rail.classList.toggle('empty', empty);
      rail.replaceChildren(icon(side ? 'leftChevron' : 'right'));
      tip(
        rail,
        empty
          ? T('拖动标签至此', 'Drag tab here')
          : side
            ? T('展开右侧栏 · Ctrl+Shift+B', 'Expand right sidebar · Ctrl+Shift+B')
            : T('展开左侧栏 · Ctrl+B', 'Expand left sidebar · Ctrl+B')
      );
    }
  }

  function requestedWidth(side) {
    if (!expanded[side]) return 0;
    if (preferred[side] != null) return preferred[side];
    // Measure natural CSS clamp width without disturbing current max-width if already unbounded.
    const elSide = sides[side];
    const prev = elSide.style.maxWidth;
    if (prev) elSide.style.removeProperty('max-width');
    const w = Math.ceil(elSide.getBoundingClientRect().width);
    if (prev) elSide.style.maxWidth = prev;
    return w;
  }

  function fitDocks() {
    if (document.body.classList.contains('viewer-minimal')) return;
    if (isNarrowViewport(innerWidth) || document.body.classList.contains('embed')) {
      for (const side of sides) {
        if (side.style.maxWidth) side.style.removeProperty('max-width');
      }
      return;
    }
    const collapsedCount = (expanded[0] ? 0 : 1) + (expanded[1] ? 0 : 1);
    const reqL = requestedWidth(0);
    const reqR = requestedWidth(1);
    const [wL, wR] = dockWidths(innerWidth, reqL, reqR, collapsedCount * RAIL_WIDTH);
    const next = [expanded[0] && wL < reqL ? wL + 'px' : '', expanded[1] && wR < reqR ? wR + 'px' : ''];
    sides.forEach((side, i) => {
      if (side.style.maxWidth !== next[i]) {
        if (next[i]) side.style.maxWidth = next[i];
        else side.style.removeProperty('max-width');
      }
    });
  }

  window.addEventListener('resize', () => {
    if (document.body.classList.contains('viewer-minimal') || document.body.classList.contains('embed')) return;
    const nextNarrow = isNarrowViewport(innerWidth);
    if (nextNarrow !== narrow) {
      layout();
      return;
    }
    if (!narrow) fitDocks();
  });

  function syncDrawerChrome() {
    const minimalOrEmbed =
      document.body.classList.contains('viewer-minimal') || document.body.classList.contains('embed');
    const anyDrawerOpen = narrow && !minimalOrEmbed && narrowOpen;
    document.body.classList.toggle('narrow-viewport', narrow);
    document.body.classList.toggle('drawer-open', anyDrawerOpen);
    if (backdrop) backdrop.hidden = !anyDrawerOpen;
    if (narrowPanelsBtn) {
      narrowPanelsBtn.disabled = narrowTabs().length === 0;
      narrowPanelsBtn.setAttribute('aria-expanded', String(anyDrawerOpen));
      narrowPanelsBtn.classList.toggle('on', anyDrawerOpen);
    }
  }

  function makeTabButton(k, activeTab) {
    const b = node('button', titles()[k]);
    b.prepend(node('span', k, 'tab-key'));
    b.dataset.tab = k;
    b.id = 'tab' + k;
    b.setAttribute('role', 'tab');
    b.setAttribute('aria-selected', String(activeTab === k));
    b.setAttribute('aria-controls', 'p' + k);
    b.setAttribute('aria-keyshortcuts', k);
    b.onclick = () => activate(k);
    return b;
  }

  function layout() {
    // An embed hides docks completely.
    if (document.body.classList.contains('embed')) {
      syncDrawerChrome();
      return;
    }
    const nextNarrow = isNarrowViewport(innerWidth);
    if (nextNarrow !== narrow) {
      narrow = nextNarrow;
      if (narrow) {
        narrowOpen = false;
        expanded[0] = false;
        expanded[1] = false;
      } else {
        narrowOpen = false;
        expanded[0] = desktopExpanded[0] && docks[0].length > 0;
        expanded[1] = desktopExpanded[1] && docks[1].length > 0;
      }
    }
    const isMinimal = document.body.classList.contains('viewer-minimal');
    if (narrow) {
      // Unified single drawer hosted inside #right: merges all tabs from both docks
      // while leaving desktop's docks[0]/docks[1] split and selected[] untouched.
      const tabs = narrowTabs();
      if (!tabs.includes(narrowSelected)) narrowSelected = tabs[0] ?? null;
      if (!narrowSelected) narrowOpen = false;
      expanded[0] = false;
      expanded[1] = narrowOpen;
      document.body.classList.add('noL');
      document.body.classList.toggle('noR', !narrowOpen);
      rails[0].hidden = true;
      rails[1].hidden = true;
      el('dock0')?.replaceChildren();

      const bar = el('dock1');
      const parent = bar.parentElement;
      const strip = node('div', '', 'strip');
      strip.setAttribute('role', 'tablist');
      for (const k of tabs) {
        const b = makeTabButton(k, narrowSelected);
        strip.append(b);
        const p = el('p' + k);
        if (p.parentElement !== parent) parent.append(p);
        p.hidden = k !== narrowSelected || (k === 6 && isMinimal);
        p.setAttribute('role', 'tabpanel');
        p.setAttribute('aria-labelledby', b.id);
      }
      const closeBtn = node('button', '×', 'drawer-close');
      tip(closeBtn, T('关闭面板', 'Close panel'));
      closeBtn.onclick = () => closeDrawers();
      bar.replaceChildren(strip, closeBtn);
    } else {
      for (const side of [0, 1]) {
        const n = selected[side],
          bar = el('dock' + side),
          parent = bar.parentElement;
        if (!n) expanded[side] = false;
        document.body.classList.toggle(side ? 'noR' : 'noL', !expanded[side]);
        rails[side].hidden = expanded[side];
        const strip = node('div', '', 'strip');
        strip.setAttribute('role', 'tablist');
        for (const k of docks[side]) {
          const b = makeTabButton(k, n);
          strip.append(b);
          const p = el('p' + k);
          if (p.parentElement !== parent) parent.append(p);
          p.hidden = k !== n || (k === 6 && isMinimal);
          p.setAttribute('role', 'tabpanel');
          p.setAttribute('aria-labelledby', b.id);
        }
        const flip = node('button', '⇆', 'move'),
          collapse = node('button', side ? '›' : '‹');
        tip(flip, side ? T('移至左侧', 'Move to left') : T('移至右侧', 'Move to right'));
        flip.onclick = () => move(n);
        tip(collapse, T('折叠', 'Collapse'));
        collapse.onclick = () => toggle(side);
        bar.replaceChildren(strip, flip, collapse);
      }
    }
    railLabels();
    syncDrawerChrome();
    fitDocks();
    for (const fn of layoutListeners) fn();
  }

  let tabDrag;
  function cancelDrag() {
    tabDrag = null;
    el('target').hidden = el('ghost').hidden = true;
    for (const rail of rails) rail.classList.remove('drop-hot');
  }
  document.addEventListener('pointerdown', (e) => {
    const b = e.target.closest?.('[role=tab]');
    if (!b || e.button || narrow || e.pointerType === 'touch') return;
    const n = Number(b.dataset.tab);
    tabDrag = { x: e.clientX, y: e.clientY, n, to: 1 - owner(n), id: e.pointerId };
  });
  document.addEventListener('pointermove', (e) => {
    const d = tabDrag;
    if (!d || d.id !== e.pointerId) return;
    if (!d.started && Math.hypot(e.clientX - d.x, e.clientY - d.y) < 5) return;
    d.started = true;
    const zone = el('target'),
      ghost = el('ghost'),
      bar = el('dock' + d.to),
      rail = rails[d.to],
      r = bar.getBoundingClientRect(),
      w = r.width || Math.min(300, innerWidth * 0.4),
      x = d.to ? innerWidth - w : 0;
    zone.hidden = ghost.hidden = false;
    zone.textContent = d.to ? T('移至右侧', 'Move to right') : T('移至左侧', 'Move to left');
    zone.style.left = x + 'px';
    zone.style.width = w + 'px';
    ghost.textContent = d.n + ' ' + titles()[d.n];
    ghost.style.left = Math.min(innerWidth - 100, e.clientX + 10) + 'px';
    ghost.style.top = e.clientY + 10 + 'px';
    const inHeader = e.clientX >= x && e.clientX <= x + w && e.clientY >= 32 && e.clientY <= 40 + Math.max(48, r.height);
    const rr = !rail.hidden ? rail.getBoundingClientRect() : null;
    const inRail =
      rr &&
      e.clientY >= rr.top &&
      e.clientY <= rr.bottom &&
      (d.to ? e.clientX >= rr.left - 36 : e.clientX <= rr.right + 36);
    d.hot = !!(inHeader || inRail);
    zone.className = d.hot ? 'hot' : '';
    rail.classList.toggle('drop-hot', !!(d.hot && !rail.hidden));
  });
  document.addEventListener('pointerup', () => {
    const d = tabDrag;
    if (!d) return;
    cancelDrag();
    if (d.started) {
      if (d.hot) move(d.n);
      else layout();
    }
  });
  window.addEventListener('blur', cancelDrag);
  document.addEventListener('pointercancel', cancelDrag);

  for (const [id, prop, target, sideIdx] of [
    ['ls', '--l', 'left', 0],
    ['rs', '--r', 'right', 1],
    ['hsplit', '--ph', 'problems', -1],
    ['isplit', '--ih', 'cells', -1]
  ]) {
    const bar = el(id),
      vertical = id.endsWith('split'),
      size = () => (vertical ? el(target).offsetHeight : el(target).offsetWidth);
    const set = (n) => {
      if (id === 'hsplit' && el('issues').hidden) el('fold').click();
      const collapsedCount = (expanded[0] ? 0 : 1) + (expanded[1] ? 0 : 1);
      const cap = vertical
        ? bar.parentElement.offsetHeight * 0.67
        : Math.min(
            innerWidth * 0.45,
            innerWidth -
              reserve -
              collapsedCount * RAIL_WIDTH -
              (expanded[id === 'ls' ? 1 : 0] ? el(id === 'ls' ? 'right' : 'left').offsetWidth : 0)
          );
      const clamped = Math.max(vertical ? 68 : 290, Math.min(n, cap));
      root.style.setProperty(prop, clamped + 'px');
      if (sideIdx >= 0) preferred[sideIdx] = Math.ceil(clamped);
      if (!vertical) fitDocks();
    };
    bar.onpointerdown = (e) => {
      e.preventDefault();
      const start = size(),
        moveDrag = (f) =>
          set(start + (vertical ? e.clientY - f.clientY : (f.clientX - e.clientX) * (id === 'ls' ? 1 : -1))),
        stop = () => {
          window.removeEventListener('pointermove', moveDrag);
          window.removeEventListener('pointerup', stop);
          window.removeEventListener('pointercancel', stop);
        };
      window.addEventListener('pointermove', moveDrag);
      window.addEventListener('pointerup', stop);
      window.addEventListener('pointercancel', stop);
    };
    bar.onkeydown = (e) => {
      if (e.key.startsWith('Arrow'))
        set(size() + (['ArrowRight', 'ArrowDown'].includes(e.key) ? 12 : -12) * (id === 'ls' ? 1 : -1));
    };
    bar.ondblclick = () => {
      root.style.removeProperty(prop);
      if (sideIdx >= 0) preferred[sideIdx] = null;
      if (!vertical) fitDocks();
    };
  }

  layout();
  return {
    activate,
    select,
    toggle,
    closeDrawers,
    layout,
    cancelDrag,
    isNarrow: () => narrow,
    isExpanded: (side) => (narrow ? side === 1 && narrowOpen : !!expanded[side]),
    hasTabs: (side) => (narrow ? narrowTabs().length > 0 : docks[side].length > 0),
    visible: (n) => (narrow ? narrowOpen && narrowSelected === n : selected[owner(n)] === n && expanded[owner(n)]),
    onLayout: (fn) => layoutListeners.push(fn)
  };
}
