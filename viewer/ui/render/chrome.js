// Shared strings, icons, decoupled UI/canvas themes, locale registry, and cascading menus.
// Only static messages go through translation.
export const el = (id) => document.getElementById(id);

export const LOCALES = [
  { code: 'zh', label: '中文' },
  { code: 'en', label: 'English' }
];

export const t = (zh, en) => (document.documentElement.lang === 'zh' ? zh : en);

export function node(tag, text = '', cls = '') {
  const n = document.createElement(tag);
  n.textContent = text;
  n.className = cls;
  return n;
}

const icons = {
  close: 'M6 6l12 12M6 18L18 6',
  file: 'M5 3h9l5 5v13H5z M13 3v6h6 M8 13h8m-8 4h6',
  folder: 'M2 6h8l2 2h10v12H2z M2 11h20',
  lock: 'M5 10h14v11H5z M8 10V7a4 4 0 0 1 8 0v3 M12 14v3',
  code: 'M8 6l-6 6 6 6M16 6l6 6-6 6M14 3l-4 18',
  save: 'M4 3h13l4 4v14H4z M8 3v6h8V3M8 21v-8h9v8',
  edit: 'M3 21l5-1L21 7l-4-4L4 16z M14 6l4 4',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0 M15 15l6 6',
  layers: 'M2 7l10-5 10 5-10 5z M2 12l10 5 10-5M2 17l10 5 10-5',
  depth: 'M4 5h16 M6 5v5h3 M11 10h9 M11 10v5h3 M16 15h4 M16 15v4h4',
  tree: 'M9 3h6v5H9z M12 8v4M5 16v-4h14v4M2 16h6v5H2zM16 16h6v5h-6z',
  eye: 'M2 12Q12-4 22 12 12 28 2 12z M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0',
  eyeOff: 'M3 3l18 18 M10.6 10.6a2 2 0 0 0 2.8 2.8 M9.9 5.1A10.4 10.4 0 0 1 12 5c6 0 10 7 10 7a17.6 17.6 0 0 1-4.2 5.2 M6.6 6.6C4 8.4 2 12 2 12s4 7 10 7a10.4 10.4 0 0 0 5.4-1.6',
  layerPick: 'M19 3a2.8 2.8 0 0 1 2 4.8l-2.4 2.4 1 1-1.4 1.4-1.4-1.4-6.4 6.4a2 2 0 0 1-1 .55L5 19l.85-4.4a2 2 0 0 1 .55-1l6.4-6.4-1.4-1.4 1.4-1.4 1 1 2.4-2.4A2.8 2.8 0 0 1 19 3z M4 21h4',
  up: 'M6 15l6-6 6 6',
  down: 'M6 9l6 6 6-6',
  leftChevron: 'M15 6l-6 6 6 6',
  right: 'M9 6l6 6-6 6',
  cube: 'M3 7l9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5M12 12v10',
  fit: 'M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6 M8 8h8v8H8z',
  plus: 'M5 12h14M12 5v14',
  minus: 'M5 12h14',
  grid: 'M3 3h18v18H3zM9 3v18M15 3v18M3 9h18M3 15h18',
  ruler: 'M3 17L17 3l4 4L7 21z M7 13l2 2 M10 10l2 2 M13 7l2 2',
  aim: 'M12 2v6m0 8v6M2 12h6m8 0h6M20 12a8 8 0 1 1-16 0 8 8 0 1 1 16 0',
  check: 'M4 12l5 5L20 6',
  alert: 'M12 3L2 21h20z M12 9v5m0 3v.3',
  sun: 'M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0M12 1v3m0 16v3M1 12h3m16 0h3M4 4l2 2m12 12 2 2M4 20l2-2M18 6l2-2',
  moon: 'M20 15A9 9 0 0 1 9 3a9.2 9.2 0 1 0 11 12z',
  contrast: 'M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20zM12 2v20M12 6l4 4M12 11l6 6M12 16l3 3',
  globe: 'M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20zM2 12h20M12 2a14 14 0 0 1 4 10a14 14 0 0 1-4 10a14 14 0 0 1-4-10a14 14 0 0 1 4-10z',
  help: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M9 9a3 3 0 1 1 4 3q-1 .5-1 2m0 3v.2',
  left: 'M3 4h18v16H3zM9 4v16',
  side: 'M3 4h18v16H3zM15 4v16',
  info: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M12 11v6m0-10v.5',
  chip: 'M5 5h14v14H5z M9 9h6v6H9z M9 2v3m6-3v3M9 19v3m6-3v3M2 9h3m-3 6h3m14-6h3m-3 6h3',
  play: 'M6 3l14 9-14 9z',
  back: 'M19 12H5m7-7-7 7 7 7',
  open: 'M14 4h6v6M10 14L20 4M18 13v6a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h6'
};

export function icon(key) {
  const ns = (el('mark') ?? document.querySelector('svg'))?.namespaceURI;
  const svg = document.createElementNS(ns, 'svg'),
    path = document.createElementNS(ns, 'path');
  for (const [k, v] of Object.entries({
    viewBox: '0 0 24 24',
    stroke: 'currentColor',
    fill: 'none',
    'stroke-width': 1.6,
    'stroke-linejoin': 'round',
    'stroke-linecap': 'round',
    'aria-hidden': 'true'
  }))
    svg.setAttribute(k, v);
  path.setAttribute('d', icons[key] ?? icons.info);
  svg.append(path);
  return svg;
}

export function tip(b, title) {
  b.title = title;
  b.setAttribute('aria-label', title);
}

// Position a left-opening #tools rail popover (#depthMenu / #precisionMenu) so it clears
// single- or double-column wrapped #tools and stays strictly inside #stage on short viewports.
export function positionRailMenu(rail, menu) {
  if (!rail || !menu) return;
  const stage = el('stage');
  const tools = el('tools');
  const sr = stage?.getBoundingClientRect?.();
  const rr = rail.getBoundingClientRect?.();
  const tr = tools?.getBoundingClientRect?.();
  if (!sr || !rr || !sr.height) return;
  const toolsLeft = tr && tr.width > 0 ? tr.left : rr.left;
  const rightOffset = Math.max(6, Math.round(rr.left - toolsLeft) + 6);
  menu.style.right = `calc(100% + ${rightOffset}px)`;
  menu.style.maxWidth = `${Math.max(120, Math.floor(toolsLeft - sr.left - 14))}px`;
  menu.style.top = '-4px';
  menu.style.bottom = 'auto';
  menu.style.maxHeight = `${Math.max(80, Math.floor(sr.height - 16))}px`;
  const mr = menu.getBoundingClientRect?.();
  const mh = mr?.height || 0;
  const spaceBelow = sr.bottom - rr.top - 8;
  const spaceAbove = rr.bottom - sr.top - 8;
  if (mh > spaceBelow && spaceAbove > spaceBelow) {
    menu.style.top = 'auto';
    menu.style.bottom = '-4px';
    menu.style.maxHeight = `${Math.max(80, Math.floor(spaceAbove))}px`;
  } else if (mh > 0 && rr.top - 4 + mh > sr.bottom - 8) {
    const shift = Math.min(rr.top - sr.top - 8, rr.top - 4 + mh - (sr.bottom - 8));
    if (shift > 0) menu.style.top = `${Math.round(-4 - shift)}px`;
  }
}

// Retained Inspector controls keep their original guarded actions on relabel.
export function localized(element, zh, en) {
  element.dataset.zh = zh;
  element.dataset.en = en;
  element.textContent = t(zh, en);
  return element;
}

export function translate() {
  for (const n of document.querySelectorAll('[data-zh]')) {
    n.dataset.en ??= n.textContent;
    n.textContent = t(n.dataset.zh, n.dataset.en);
  }
  for (const n of document.querySelectorAll('[data-tip]')) tip(n, t(...n.dataset.tip.split('|')));
}

// Normalize tuple `[label, action]` or structured menu entry (`'-'`, item, submenu).
function normalizeEntry(entry) {
  if (entry === '-') return { separator: true };
  if (Array.isArray(entry)) return { label: entry[0], action: entry[1] };
  return entry;
}

export function menuController() {
  const box = el('menu');
  let generation = 0;
  let readyToDismissOnScroll = false;
  let openSubs = [];
  let anchorEl = null;
  let subOf = new WeakMap();
  let parentOf = new WeakMap();
  let barTriggers = [];

  function enabledItems(container) {
    const out = [];
    for (const child of container.children) {
      const btn = child.classList.contains('menu-sub') ? child.firstElementChild : child;
      if (btn && btn.matches('button.menu-item:not(:disabled)')) out.push(btn);
    }
    return out;
  }

  function closeSubs(depth = 0) {
    for (const sub of openSubs.splice(depth)) {
      sub.trigger.setAttribute('aria-expanded', 'false');
      sub.trigger.classList.remove('sub-open');
      sub.panel.hidden = true;
    }
  }

  function close(restoreFocus = false) {
    const returnTo = restoreFocus ? (anchorEl ?? el('overlay')) : null;
    anchorEl = null;
    generation++;
    readyToDismissOnScroll = false;
    closeSubs(0);
    box.hidden = true;
    box.replaceChildren();
    subOf = new WeakMap();
    parentOf = new WeakMap();
    if (returnTo && returnTo.isConnected) returnTo.focus({ preventScroll: true });
  }

  function openSub(trigger, panel, depth, focusFirst = false) {
    if (openSubs[depth]?.trigger !== trigger) {
      closeSubs(depth);
      openSubs.push({ trigger, panel });
      trigger.setAttribute('aria-expanded', 'true');
      trigger.classList.add('sub-open');
      panel.hidden = false;
      panel.classList.remove('flip-left', 'inline');
      panel.style.left = '';
      panel.style.top = '';
      const tr = trigger.getBoundingClientRect();
      const pr = panel.getBoundingClientRect();
      const pad = 6;
      const fitsRight = tr.right + pr.width <= innerWidth - pad;
      const fitsLeft = tr.left - pr.width >= pad;
      const useInline = innerWidth <= 768 || (!fitsRight && !fitsLeft);
      if (useInline) {
        panel.classList.add('inline');
      } else {
        const flip = !fitsRight && fitsLeft;
        panel.classList.toggle('flip-left', flip);
        const left = flip ? Math.max(pad, tr.left - pr.width + 2) : Math.min(innerWidth - pr.width - pad, tr.right - 2);
        const top = Math.max(pad, Math.min(tr.top - 4, innerHeight - pr.height - pad));
        panel.style.left = left + 'px';
        panel.style.top = top + 'px';
      }
    }
    if (focusFirst) enabledItems(panel)[0]?.focus({ preventScroll: true });
  }

  function buildList(container, entries, depth) {
    const hasChecks = entries.some((e) => {
      const item = normalizeEntry(e);
      return item.role === 'menuitemcheckbox' || item.role === 'menuitemradio' || item.checked !== undefined;
    });
    container.classList.toggle('has-checks', hasChecks);
    for (const raw of entries) {
      const item = normalizeEntry(raw);
      if (item.separator) {
        const sep = node('div', '', 'menu-sep');
        sep.setAttribute('role', 'separator');
        container.append(sep);
        continue;
      }
      if (Array.isArray(item.items)) {
        const wrap = node('div', '', 'menu-sub');
        const b = node('button', '', 'menu-item opens');
        b.type = 'button';
        b.tabIndex = -1;
        b.setAttribute('role', 'menuitem');
        b.setAttribute('aria-haspopup', 'menu');
        b.setAttribute('aria-expanded', 'false');
        if (hasChecks) b.append(node('span', '', 'menu-check'));
        const lbl = node('span', item.label, 'menu-label');
        if (item.icon) lbl.prepend(icon(item.icon));
        const arrow = node('span', '▸', 'menu-arrow');
        arrow.setAttribute('aria-hidden', 'true');
        b.append(lbl, arrow);
        const sub = node('div', '', 'submenu');
        sub.setAttribute('role', 'menu');
        sub.hidden = true;
        buildList(sub, item.items, depth + 1);
        subOf.set(b, { panel: sub, depth });
        parentOf.set(sub, { trigger: b, container, depth });
        b.addEventListener('pointerenter', (e) => {
          if (e.pointerType === 'touch' || innerWidth <= 768) return;
          b.focus({ preventScroll: true });
          openSub(b, sub, depth, false);
        });
        b.addEventListener('click', (e) => {
          e.stopPropagation();
          if (openSubs[depth]?.trigger === b && sub.classList.contains('inline')) {
            closeSubs(depth);
            return;
          }
          openSub(b, sub, depth, e.detail === 0);
        });
        wrap.append(b, sub);
        container.append(wrap);
        continue;
      }
      const b = node('button', '', 'menu-item');
      b.type = 'button';
      b.tabIndex = -1;
      const role = item.role ?? 'menuitem';
      b.setAttribute('role', role);
      if (role === 'menuitemcheckbox' || role === 'menuitemradio') {
        b.setAttribute('aria-checked', String(!!item.checked));
      }
      if (hasChecks) {
        const mark = node('span', item.checked ? '✓' : '', 'menu-check');
        mark.setAttribute('aria-hidden', 'true');
        b.append(mark);
      }
      const lbl = node('span', item.label, 'menu-label');
      if (item.icon) lbl.prepend(icon(item.icon));
      b.append(lbl);
      if (item.shortcut) b.append(node('span', item.shortcut, 'menu-keys'));
      b.disabled = item.disabled || !item.action;
      if (item.id) b.dataset.menuId = item.id;
      b.addEventListener('pointerenter', (e) => {
        if (e.pointerType === 'touch' || innerWidth <= 768) return;
        closeSubs(depth);
        if (!b.disabled) b.focus({ preventScroll: true });
      });
      b.onclick = () => {
        if (b.disabled) return;
        close(false);
        item.action();
      };
      container.append(b);
    }
  }

  box.addEventListener('keydown', (e) => {
    if (box.hidden) return;
    const focused = document.activeElement;
    const active = focused?.closest('.submenu, #menu') || box;
    const depth = active === box ? 0 : (parentOf.get(active)?.depth ?? 0) + 1;
    const list = enabledItems(active);
    const idx = list.indexOf(focused);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      e.stopPropagation();
      if (!list.length) return;
      closeSubs(depth);
      const next =
        e.key === 'ArrowDown'
          ? idx < 0
            ? 0
            : (idx + 1) % list.length
          : idx < 0
            ? list.length - 1
            : (idx - 1 + list.length) % list.length;
      list[next].focus({ preventScroll: true });
    } else if (e.key === 'Home' || e.key === 'End') {
      e.preventDefault();
      e.stopPropagation();
      if (!list.length) return;
      closeSubs(depth);
      (e.key === 'Home' ? list[0] : list[list.length - 1]).focus({ preventScroll: true });
    } else if (e.key === 'ArrowRight') {
      const subInfo = subOf.get(focused);
      if (subInfo) {
        e.preventDefault();
        e.stopPropagation();
        openSub(focused, subInfo.panel, subInfo.depth, true);
      } else if (anchorEl && barTriggers.includes(anchorEl)) {
        e.preventDefault();
        e.stopPropagation();
        const next = barTriggers[(barTriggers.indexOf(anchorEl) + 1) % barTriggers.length];
        next.click();
      }
    } else if (e.key === 'ArrowLeft') {
      const pInfo = parentOf.get(active);
      if (pInfo) {
        e.preventDefault();
        e.stopPropagation();
        closeSubs(pInfo.depth);
        pInfo.trigger.focus({ preventScroll: true });
      } else if (anchorEl && barTriggers.includes(anchorEl)) {
        e.preventDefault();
        e.stopPropagation();
        const prev = barTriggers[(barTriggers.indexOf(anchorEl) - 1 + barTriggers.length) % barTriggers.length];
        prev.click();
      }
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close(true);
    } else if (e.key === 'Tab') {
      // Restore focus to the owning menubar trigger first without preventDefault() so the
      // browser advances Tab / Shift+Tab cleanly to the adjacent control.
      close(true);
    }
  });

  function open(entries, x, y, opts = {}) {
    close(false);
    const gen = generation;
    readyToDismissOnScroll = false;
    anchorEl = opts.anchor ?? null;
    box.hidden = false;
    buildList(box, entries, 0);
    const pad = 6;
    box.style.maxHeight = Math.max(120, innerHeight - pad * 2) + 'px';
    box.style.left = Math.max(pad, Math.min(x, innerWidth - box.offsetWidth - pad)) + 'px';
    box.style.top = Math.max(pad, Math.min(y, innerHeight - box.offsetHeight - pad)) + 'px';
    if (opts.focusFirst !== false) enabledItems(box)[0]?.focus({ preventScroll: true });
    if (typeof requestAnimationFrame === 'function') {
      requestAnimationFrame(() => {
        if (gen === generation) readyToDismissOnScroll = true;
      });
    } else {
      readyToDismissOnScroll = true;
    }
  }

  function at(id, entries) {
    const btn = el(id);
    const r = btn.getBoundingClientRect();
    open(entries, r.left, r.bottom + 2, { anchor: btn, focusFirst: true });
  }

  document.addEventListener(
    'pointerdown',
    (e) => {
      if (!box.hidden && !box.contains(e.target)) close(false);
    },
    true
  );

  // Replacing hits or scrolling a target row into view before contextmenu queues a scroll
  // event for the next animation frame. Those queued scroll events must not dismiss a
  // just-opened menu; wheel input still dismisses immediately.
  function dismissOnScroll(e) {
    if (box.hidden || box.contains(e.target)) return;
    if (e.type === 'scroll' && !readyToDismissOnScroll) return;
    if (e.type === 'scroll' && el('p5')?.contains(e.target) && e.target.scrollTop === 0) return;
    close(false);
  }
  document.addEventListener('scroll', dismissOnScroll, true);
  document.addEventListener('wheel', dismissOnScroll, { capture: true, passive: true });
  window.addEventListener('blur', () => close(false));

  function setBar(ids) {
    barTriggers = ids.map(el).filter(Boolean);
    for (const btn of barTriggers) {
      btn.addEventListener('pointerenter', (e) => {
        if (e.pointerType === 'touch') return;
        if (!box.hidden && anchorEl && anchorEl !== btn && barTriggers.includes(anchorEl)) {
          btn.click();
        }
      });
    }
  }

  return {
    open,
    close,
    at,
    setBar,
    get isOpen() {
      return !box.hidden;
    },
    get generation() {
      return generation;
    }
  };
}

export function chrome(params, embedded) {
  const root = document.documentElement;
  const mediaLight = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: light)') : null;
  const initialLang = (params.get('lang') || navigator.language || 'en').toLowerCase().startsWith('zh') ? 'zh' : 'en';
  root.lang = initialLang;
  document.body.classList.toggle('embed', embedded);
  for (const n of document.querySelectorAll('[data-icon]')) n.prepend(icon(n.dataset.icon));

  const themeParam = params.get('theme');
  let uiMode = themeParam === 'light' ? 'light' : themeParam === 'system' ? 'system' : 'dark';
  const canvasParam = params.get('canvas');
  let canvasMode =
    canvasParam === 'light' || canvasParam === 'dark'
      ? canvasParam
      : themeParam === 'light'
        ? 'light'
        : 'dark';

  const uiListeners = [];
  const canvasListeners = [];

  function resolveUiLight() {
    if (uiMode === 'system') return !!mediaLight?.matches;
    return uiMode === 'light';
  }

  function applyUiTheme() {
    const light = resolveUiLight();
    root.classList.toggle('light', light);
    root.classList.toggle('dark', !light);
    for (const fn of uiListeners) fn(!light);
  }

  function applyCanvasTheme() {
    root.dataset.canvas = canvasMode;
    const btn = el('canvasBg');
    if (btn) {
      const light = canvasMode === 'light';
      btn.setAttribute('aria-pressed', String(light));
      btn.replaceChildren(icon(light ? 'sun' : 'moon'));
      tip(btn, light ? t('画布背景：白色（切换为黑色）', 'Canvas: Light (switch to dark)') : t('画布背景：黑色（切换为白色）', 'Canvas: Dark (switch to light)'));
    }
    for (const fn of canvasListeners) fn(canvasMode);
  }

  function setUiTheme(mode) {
    if (!['light', 'dark', 'system'].includes(mode)) return;
    uiMode = mode;
    applyUiTheme();
  }

  function setCanvasTheme(mode) {
    if (!['light', 'dark'].includes(mode)) return;
    canvasMode = mode;
    applyCanvasTheme();
  }

  function setLanguage(code) {
    if (!LOCALES.some((l) => l.code === code)) return;
    root.lang = code;
    translate();
    applyCanvasTheme();
  }

  mediaLight?.addEventListener('change', () => {
    if (uiMode === 'system') applyUiTheme();
  });

  applyUiTheme();
  translate();
  applyCanvasTheme();

  el('fold').onclick = () => {
    const closed = el('problems').classList.toggle('folded');
    el('issues').hidden = closed;
    el('fold').setAttribute('aria-expanded', String(!closed));
  };

  return {
    uiTheme: () => uiMode,
    isDarkUi: () => !resolveUiLight(),
    setUiTheme,
    onUiTheme: (fn) => uiListeners.push(fn),
    canvasTheme: () => canvasMode,
    setCanvasTheme,
    onCanvasTheme: (fn) => canvasListeners.push(fn),
    language: () => root.lang,
    setLanguage,
    menu: menuController()
  };
}
