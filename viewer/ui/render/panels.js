import { inventoryRefs } from './scene.js';
import { node, icon, el, t, localized } from './chrome.js';
import { button } from '../explorer.js';
import { hex } from '../styles/color.js';
import { entryDisplayName } from '../styles/resolve.js';
import { dbuFactor, formatUmBox, formatUmSize, formatUmArea } from './grid.js';
import { ownElToGdsKey } from './geometry.js';
import { textStringFromLogical } from './text-layout.js';

function swatch(res, p) {
  const canvas = node('canvas');
  canvas.width = 38;
  canvas.height = 19;
  const ctx = canvas.getContext('2d');
  const frameColor = p && p.width > 0 && p.frame != null ? hex(p.frame) : null;
  canvas.style.borderColor = frameColor ?? (p?.fill != null ? hex(p.fill) : 'transparent');
  if (p?.fill != null) {
    ctx.fillStyle = hex(p.fill);
    ctx.globalAlpha = p.opacity;
    const pattern = res.patterns[p.pattern];
    if (pattern) {
      for (let y = 0; y < 19; y++)
        for (let x = 0; x < 38; x++)
          if (pattern.rows[y % pattern.h][x % pattern.w] === '*') ctx.fillRect(x, y, 1, 1);
    } else ctx.fillRect(0, 0, 38, 19);
  }
  if (p?.cross != null) {
    ctx.save();
    ctx.globalAlpha = 1;
    ctx.strokeStyle = hex(p.cross);
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0.5, 0.5);
    ctx.lineTo(37.5, 18.5);
    ctx.moveTo(37.5, 0.5);
    ctx.lineTo(0.5, 18.5);
    ctx.stroke();
    ctx.restore();
  }
  return canvas;
}

// Pure multi-token AND search matcher for Layer Panel entries:
// matches layer names, GDS L/D (`150/1`, `150/`, `/7`, `150`, `17 7`), group names, and shortcuts.
export function matchesLayerSearch(item, rawQuery) {
  const tokens = String(rawQuery || '').trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!tokens.length) return true;
  const lds = Array.isArray(item?.lds) ? item.lds : [];
  const ldStrings = lds.map(([l, d]) => `${l}/${d}`);
  const ldSet = new Set(ldStrings);
  const isBareLdName = (s) => {
    const trimmed = s.trim();
    if (!trimmed) return true;
    if (ldSet.has(trimmed)) return true;
    return /^\d+\/\d+(?:\s*,\s*\d+\/\d+)*$/.test(trimmed);
  };
  const rawNames = (item?.names || []).map((s) => String(s || '').toLowerCase());
  const realNames = rawNames.filter((n) => !isBareLdName(n));
  const groups = (item?.groups || []).map((s) => String(s || '').toLowerCase());
  const shortcut = String(item?.shortcut || '').toLowerCase();

  // Two pure-integer tokens (e.g. `17 7` or `150 1`): prioritize exact GDS `[L, D]` pair,
  // avoiding prefix/auto-L/D false hits on unnamed `17/0` or `150/*`. Only fall back to
  // real (non-auto-L/D) layer or group names when both tokens match.
  if (tokens.length === 2 && /^\d+$/.test(tokens[0]) && /^\d+$/.test(tokens[1])) {
    const [t0, t1] = tokens;
    if (lds.some(([l, d]) => String(l) === t0 && String(d) === t1)) return true;
    const textHit = (tok) =>
      realNames.some((n) => n.includes(tok)) || groups.some((g) => g.includes(tok));
    return textHit(t0) && textHit(t1);
  }

  for (const tok of tokens) {
    let hit = false;
    const ldExact = /^(\d+)\/(\d+)$/.exec(tok);
    if (ldExact) {
      hit = lds.some(([l, d]) => String(l) === ldExact[1] && String(d) === ldExact[2]);
    } else if (/^(\d+)\/$/.test(tok)) {
      const lNum = tok.slice(0, -1);
      hit = lds.some(([l]) => String(l) === lNum);
    } else if (/^\/(\d+)$/.test(tok)) {
      const dNum = tok.slice(1);
      hit = lds.some(([, d]) => String(d) === dNum);
    } else if (/^\d+$/.test(tok)) {
      hit =
        lds.some(([l, d]) => String(l) === tok || String(d) === tok || String(l).startsWith(tok)) ||
        realNames.some((n) => n.includes(tok)) ||
        groups.some((g) => g.includes(tok)) ||
        (shortcut && shortcut.includes(tok));
    } else {
      hit =
        rawNames.some((n) => n.includes(tok)) ||
        groups.some((g) => g.includes(tok)) ||
        (shortcut && shortcut.includes(tok)) ||
        ldStrings.some((s) => s.includes(tok));
    }
    if (!hit) return false;
  }
  return true;
}

export function layerPanel(renderer, changed, opts = {}) {
  let solo = null, remember = null, currentEntries = [], currentGroups = [], emptyRowEl = null, currentApply, styleName = '';
  let searchQuery = '';
  const overrides = new Map(), listeners = new Set();

  function syncSearchChrome() {
    const inp = el('layerSearch');
    const clr = el('layerSearchClear');
    if (inp) {
      inp.placeholder = t('搜索图层名或层号 (如 150/1)…', 'Filter layers by name or L/D (e.g. 150/1)…');
      inp.setAttribute('aria-label', t('搜索图层', 'Search layers'));
      if (inp.value !== searchQuery && document.activeElement !== inp) inp.value = searchQuery;
    }
    if (clr) {
      clr.hidden = !searchQuery;
      clr.title = t('清空搜索 (Esc)', 'Clear search (Esc)');
      clr.setAttribute('aria-label', t('清空搜索', 'Clear search'));
    }
    if (emptyRowEl) emptyRowEl.textContent = t('无匹配图层', 'No matching layers');
  }

  function bindSearchControls() {
    const inp = el('layerSearch');
    const clr = el('layerSearchClear');
    if (inp && !inp._layerSearchBound) {
      inp._layerSearchBound = true;
      inp.oninput = () => setSearch(inp.value);
      inp.onkeydown = (e) => {
        if (e.key === 'Escape') {
          e.stopPropagation();
          if (searchQuery || inp.value) {
            e.preventDefault();
            setSearch('');
          } else {
            inp.blur?.();
          }
        }
      };
    }
    if (clr && !clr._layerSearchBound) {
      clr._layerSearchBound = true;
      clr.onclick = () => {
        setSearch('');
        el('layerSearch')?.focus?.();
      };
    }
    syncSearchChrome();
  }

  function applySearchFilter() {
    const hasQuery = !!searchQuery.trim();
    let totalCount = 0;
    let visibleCount = 0;
    let matchedCount = 0;
    let matchedVisibleCount = 0;
    for (const item of currentEntries) {
      const hasLayers = item.entry.layers.length > 0;
      const matched = hasLayers && (!hasQuery || matchesLayerSearch(item.searchMeta, searchQuery));
      item.matched = matched;
      if (item.row) item.row.hidden = !hasLayers || !matched;
      if (hasLayers) {
        totalCount++;
        const checked = !item.entry.disabled && item.input.checked;
        if (checked) visibleCount++;
        if (matched) {
          matchedCount++;
          if (checked) matchedVisibleCount++;
        }
      }
    }
    for (const grp of currentGroups) {
      const anyVisible = grp.items.some((it) => it.matched);
      grp.head.hidden = !anyVisible;
    }
    if (emptyRowEl) {
      emptyRowEl.hidden = !hasQuery || matchedCount > 0 || totalCount === 0;
    }
    const visEl = el('visible');
    if (visEl) {
      visEl.textContent = hasQuery
        ? `${matchedVisibleCount} / ${matchedCount} · ${t('共', 'of')} ${totalCount}`
        : `${visibleCount} / ${totalCount}`;
    }
  }

  function setSearch(q) {
    searchQuery = String(q ?? '');
    const inp = el('layerSearch');
    if (inp && inp.value !== searchQuery) inp.value = searchQuery;
    syncSearchChrome();
    applySearchFilter();
  }

  function reset({ keepSearch = false } = {}) {
    solo = remember = null;
    overrides.clear();
    currentEntries = [];
    currentGroups = [];
    emptyRowEl = null;
    currentApply = null;
    styleName = '';
    if (!keepSearch) {
      searchQuery = '';
      const inp = el('layerSearch');
      if (inp) inp.value = '';
    }
    syncSearchChrome();
    publish();
  }
  function publish() {
    if (!listeners.size) return;
    const state = snapshot();
    for (const fn of listeners) fn(state);
  }
  function snapshot() {
    const entries = currentEntries.filter(x => x.entry.layers.length).map(({ i, key, entry, input, name }) => ({
      entryIndex: i, name, visible: !entry.disabled && input.checked, disabled: !!entry.disabled,
      solo: !entry.disabled && solo === key,
      layers: entry.layers.map(j => [...renderer.scene.layers[j].ld]),
      selectable: entry.selectable
    }));
    return { entries, visibleCount: entries.filter(e => e.visible).length, totalCount: entries.length, styleName };
  }
  function setSolo(index, on) {
    const item = currentEntries[index];
    if (!item?.entry.layers.length || item.entry.disabled) return false;
    if (on) {
      if (solo === null) remember = new Map(overrides);
      solo = item.key;
      for (const { key, entry } of currentEntries) {
        if (entry.disabled) continue;
        overrides.set(key, key === solo);
      }
    } else if (solo === item.key) {
      overrides.clear();
      for (const [key, value] of remember) overrides.set(key, value);
      solo = remember = null;
    } else return true;
    currentApply(true);
    return true;
  }
  function setVisible(index, visible) {
    const item = currentEntries[index];
    if (!item?.entry.layers.length || item.entry.disabled) return false;
    solo = remember = null;
    overrides.set(item.key, visible);
    currentApply(true);
    return true;
  }
  function setAll(visible, { ignoreSearch = false } = {}) {
    solo = remember = null;
    const scoped = !ignoreSearch && !!searchQuery.trim();
    for (const item of currentEntries) {
      const { key, entry } = item;
      if (entry.disabled) continue;
      if (scoped && !item.matched) continue;
      overrides.set(key, visible);
    }
    currentApply?.(true);
  }
  function isDisabled(index) {
    return !!currentEntries[index]?.entry?.disabled;
  }
  function isDisabledByLayer(ld) {
    const target = Array.isArray(ld) ? ld.join('/') : ld;
    const item = currentEntries.find(({ entry }) =>
      entry.layers.some(j => renderer.scene.layers[j].ld.join('/') === target));
    return item ? !!item.entry.disabled : null;
  }
  function setByLayer(ld, opts) {
    const index = currentEntries.findIndex(({ entry }) =>
      entry.layers.some(j => renderer.scene.layers[j].ld.join('/') === (Array.isArray(ld) ? ld.join('/') : ld)));
    if (opts.visible !== undefined) return setVisible(index, opts.visible);
    return setSolo(index, opts.solo);
  }
  function subscribe(fn) {
    listeners.add(fn);
    return () => listeners.delete(fn);
  }
  function sample(index) {
    const entry = currentEntries[index].entry;
    return swatch(renderer.res, renderer.res.passes[entry.passes.at(-1)]);
  }
  function display(res, source) {
    bindSearchControls();
    const list = el('layers'),
      scroll = list.scrollTop;
    list.replaceChildren();
    const groupMap = new Map();
    const panelSections = [];
    let hasExplicitGroups = false;
    const walkPanelItems = (items, activeGroups, sectionItems) => {
      for (const it of items || []) {
        if (typeof it?.entry === 'number') {
          if (!groupMap.has(it.entry)) groupMap.set(it.entry, []);
          const listOfGroups = groupMap.get(it.entry);
          for (const g of activeGroups) {
            if (!listOfGroups.includes(g)) listOfGroups.push(g);
          }
          sectionItems.push(it.entry);
        } else if (it && Array.isArray(it.items)) {
          hasExplicitGroups = true;
          const label = it.missing ? t('没有样式定义的层', 'Unstyled layers') : (it.group || '');
          const searchAliases = it.missing ? [it.group || '没有样式定义的层', 'Unstyled layers'] : (label ? [label] : []);
          const nextGroups = [...activeGroups, ...searchAliases];
          const childIds = [];
          walkPanelItems(it.items, nextGroups, childIds);
          if (childIds.length) panelSections.push({ label, missing: !!it.missing, entryIds: childIds });
        }
      }
    };
    const rootItems = [];
    for (const p of res.panels || []) walkPanelItems(p.items, [], rootItems);
    if (hasExplicitGroups && rootItems.length) {
      panelSections.unshift({ label: '', missing: false, entryIds: rootItems });
    }

    const entries = res.entries.map((entry, i) => {
      const lds = entry.layers.map((j) => renderer.scene.layers[j].ld);
      const ld = lds.map((pair) => pair.join('/')).join(', ');
      const key = entry.id ?? entry.name ?? ld;
      const disabled = !!entry.disabled;
      const row = node('div', '', disabled ? 'row layer is-disabled' : 'row layer'),
        label = node('label'),
        input = node('input');
      const fullName = entryDisplayName(entry, renderer.scene.layers);
      const shortName = fullName.split(' - ')[0];
      row.hidden = entry.layers.length === 0;
      if (entry.layers.length === 1) row.dataset.ld = ld;
      input.type = 'checkbox';
      input.dataset.entry = String(i);
      input.disabled = disabled;
      input.setAttribute('aria-label', shortName);
      label.title = [
        fullName,
        ld,
        disabled ? t('已禁用', 'Disabled') : null,
        source,
        JSON.stringify(entry.from),
        ...entry.degraded.map((d) => d.feature)
      ].filter(Boolean).join(' · ');
      const shortcut = entry.layers.length === 1 ? opts.getShortcut?.(ld) : '';
      const labelNodes = [
        input,
        icon('eye'),
        swatch(res, res.passes[entry.passes.at(-1)]),
        node('span', shortName),
        node('em')
      ];
      if (shortcut) {
        const kbd = node('kbd', shortcut, 'layer-key');
        kbd.title = t(`显隐快捷键：${shortcut}`, `Visibility shortcut: ${shortcut}`);
        labelNodes.push(kbd);
      }
      labelNodes.push(node('small', ld));
      label.append(...labelNodes);
      row.append(label);
      const s = button(row, 'S', () => setSolo(i, solo !== key), t('独显 / 恢复', 'Solo / restore'));
      s.disabled = disabled;
      input.onchange = () => setVisible(i, input.checked);
      row.oncontextmenu = (e) => {
        if (!opts.onContextMenu || entry.layers.length !== 1) return;
        e.preventDefault();
        e.stopPropagation();
        opts.onContextMenu(e.clientX, e.clientY, {
          ldKey: ld,
          entryIndex: i,
          entry,
          isDisabled: !!entry.disabled,
          isSolo: !entry.disabled && solo === key,
          isVisible: !entry.disabled && input.checked,
          toggle: () => {
            if (entry.disabled) return;
            input.checked = !input.checked;
            input.onchange();
          },
          solo: () => {
            if (entry.disabled) return;
            s.click();
          }
        });
      };
      const techNames = entry.layers.flatMap((j) => renderer.scene.layers[j]?.names || []);
      const searchMeta = {
        names: [shortName, fullName, ...techNames],
        lds,
        groups: groupMap.get(i) || [],
        shortcut: shortcut || ''
      };
      return { key, ld, row, input, s, entry, i, name: shortName, searchMeta, matched: entry.layers.length > 0 };
    });

    const groups = [];
    if (hasExplicitGroups && panelSections.length) {
      const placed = new Set();
      for (const sec of panelSections) {
        const secItems = [];
        for (const ei of sec.entryIds) {
          if (placed.has(ei) || !entries[ei]) continue;
          placed.add(ei);
          secItems.push(entries[ei]);
        }
        if (!secItems.length) continue;
        if (sec.label) {
          const head = node('div', sec.label, sec.missing ? 'layer-group-head is-missing' : 'layer-group-head');
          head.dataset.group = sec.label;
          list.append(head);
          groups.push({ head, items: secItems, missing: sec.missing });
        }
        for (const item of secItems) list.append(item.row);
      }
      for (const item of entries) {
        if (!placed.has(item.i)) list.append(item.row);
      }
    } else {
      for (const item of entries) list.append(item.row);
    }

    const empty = node('div', t('无匹配图层', 'No matching layers'), 'layer-search-empty');
    empty.hidden = true;
    list.append(empty);
    emptyRowEl = empty;
    currentGroups = groups;

    function apply(notify) {
      let dirty = false;
      for (const { input, key, s, entry, i } of entries) {
        const isDisabled = !!entry.disabled;
        const checked = isDisabled ? false : (overrides.get(key) ?? entry.visible);
        input.disabled = isDisabled;
        input.checked = checked;
        s.disabled = isDisabled;
        if (renderer.entryVis[i] !== checked) {
          renderer.entryVis[i] = checked;
          dirty = true;
        }
        const isSolo = !isDisabled && solo === key;
        s.setAttribute('aria-pressed', String(isSolo));
        s.className = isSolo ? 'solo on' : 'solo';
      }
      if (dirty) renderer.syncVisibility();
      applySearchFilter();
      if (notify) changed();
      publish();
    }
    if (solo !== null) {
      const soloEntry = entries.find((x) => x.key === solo);
      if (!soloEntry || soloEntry.entry.disabled) {
        overrides.clear();
        if (remember) {
          for (const [key, value] of remember) overrides.set(key, value);
        }
        solo = remember = null;
      }
    }
    currentEntries = entries;
    currentApply = apply;
    styleName = source;
    el('all').onclick = () => setAll(true);
    el('none').onclick = () => setAll(false);
    apply(false);
    list.scrollTop = scroll;
    el('styleName').textContent = source;
    el('provenance').textContent =
      source +
      ' · ' +
      res.medium +
      ' · ' +
      t('悬停查看来源', 'Hover for provenance') +
      (res.problems.length ? ' ⚠ ' + res.problems.length : '');
    el('provenance').title = res.problems.map((p) => p.msg).join('\n');
  }
  function toggleByLd(ldKey) {
    const item = currentEntries.find((x) => x.entry.layers.length === 1 && x.ld === ldKey);
    return !!item && !item.entry.disabled && setVisible(item.i, !item.input.checked);
  }
  function visibility(res, scene, reset) {
    return res.entries.map(entry => {
      if (entry.disabled) return false;
      const key = entry.id ?? entry.name ?? entry.layers.map(j => scene.layers[j].ld.join('/')).join(', ');
      return reset ? entry.visible : overrides.get(key) ?? entry.visible;
    });
  }
  function logicalVisibility() {
    return currentEntries.map(({ key, entry }) => overrides.get(key) ?? entry.visible);
  }
  function relabel() {
    syncSearchChrome();
    for (const grp of currentGroups) {
      if (grp.missing) grp.head.textContent = t('没有样式定义的层', 'Unstyled layers');
    }
    applySearchFilter();
  }
  return {
    visibility, logicalVisibility, display, reset, toggleByLd, snapshot, setVisible, setAll, solo: setSolo,
    setByLayer, isDisabled, isDisabledByLayer, subscribe, sample,
    setSearch, getSearch: () => searchQuery, relabel
  };
}

// Match the I-07 pick path, including explicit nulls for absent identities.
// A tree/index entry for an array opens its first concrete member.
export function placementStep(owner, ref) {
  return {
    owner,
    element: ref.ordinal,
    child: ref.s,
    place_seq: ref.place_seq == null ? null : String(ref.place_seq),
    flatten_copy: ref.flatten_copy == null ? null : String(ref.flatten_copy),
    ...(ref.cols ? { kind: 'AREF', col: 0, row: 0 } : { kind: 'SREF' })
  };
}

// One parent edge per reachable cell. Only the selected route needs
// concrete placement steps, even in a deep hierarchy with shared cells.
export function hierarchyIndex(scene, stopAt = null) {
  const size = scene.structs.length;
  const parent = new Int32Array(size).fill(-1);
  const edge = new Int32Array(size);
  const ids = [], deferred = new Map();
  function add(id, owner, ri, ref) {
    if (!scene.structs[id] || parent[id] !== -1) return;
    parent[id] = owner;
    edge[id] = ri;
    if (ref) deferred.set(id, ref);
    ids.push(id);
  }
  function collect(start) {
    for (let i = start; i < ids.length; i++) {
      const id = ids[i], cell = scene.structs[id];
      if (cell.refsOnDisk) continue;
      const refs = cell.refs, child = refs.childAt, n = refs.length;
      for (let j = 0; j < n; j++) {
        const next = child ? child(j) : refs[j].s;
        add(next, id, j);
        if (next === stopAt) return;
      }
    }
  }
  // Preserve submission order when a child is also a later top-level root.
  scene.roots.forEach((id, root) => {
    const start = ids.length;
    add(id, id, root);
    collect(start);
  });
  return {
    ids,
    hydrate(owner, refs) {
      const start = ids.length;
      for (const ref of refs) add(ref.s, owner, -1, ref);
      collect(start);
    },
    route(id) {
      if (parent[id] === -1) return null;
      const path = [];
      while (parent[id] !== id) {
        const owner = parent[id];
        path.push(placementStep(owner, deferred.get(id) ?? scene.structs[owner].refs[edge[id]]));
        id = owner;
      }
      return { root: edge[id], path: path.reverse() };
    },
    // Reuse the breadth-first walk, visiting each reachable cell at most once.
    pathFrom(start, id) {
      if (start === id) return [];
      return hierarchyIndex({ structs: scene.structs, roots: [start] }, id).route(id)?.path;
    }
  };
}

export const INDEX_PAGE = 180;
export function hierarchy(scene, visit, nodeRefs = null) {
  const tree = el('hier'), index = el('index'), field = el('filter');
  tree.replaceChildren();
  index.replaceChildren();
  if (!scene) {
    field.oninput = null;
    return;
  }
  const cells = hierarchyIndex(scene);
  function showIndex(offset = 0) {
    index.replaceChildren();
    const query = field.value.toLowerCase();
    const matches = query ? cells.ids.filter(id => scene.structs[id].name.toLowerCase().includes(query)) : cells.ids;
    if (offset) button(index, t('上一页', 'Previous'), () => showIndex(offset - INDEX_PAGE));
    for (const id of matches.slice(offset, offset + INDEX_PAGE)) {
      button(index, scene.structs[id].name, () => {
        const { root, path } = cells.route(id);
        visit(root, path);
      });
    }
    if (offset + INDEX_PAGE < matches.length)
      button(index, t('下一页', 'Next') + ' · ' + matches.length, () => showIndex(offset + INDEX_PAGE));
    index.scrollTop = 0;
  }
  field.oninput = () => showIndex();
  function branch(parent, id, root, path, label) {
    const cell = scene.structs[id], row = node('div', '', 'row'), children = node('div', '', 'children');
    parent.append(row, children);
    async function page(offset) {
      children.replaceChildren();
      let refs, total;
      if (cell.refsOnDisk) {
        children.textContent = '…';
        try {
          const data = await nodeRefs(id, offset, INDEX_PAGE);
          if (!children.isConnected) return;
          refs = inventoryRefs(id, data.refs, data.srefs);
          total = data.total;
          cells.hydrate(id, refs);
          showIndex();
        } catch {
          if (!children.isConnected) return;
          children.textContent = t('磁盘引用不可用', 'Disk references unavailable');
          return;
        }
        children.replaceChildren();
      } else {
        refs = cell.refs.slice(offset, offset + INDEX_PAGE);
        total = cell.refs.length;
      }
      if (offset) button(children, t('上一页', 'Previous'), () => page(Math.max(0, offset - INDEX_PAGE)));
      for (const r of refs) {
        branch(children, r.s, root, [...path, placementStep(id, r)],
          '#' + r.ordinal + (r.cols ? ' [' + r.cols + '×' + r.rows + ']' : ''));
      }
      if (refs.length && offset + refs.length < total)
        button(children, t('下一页', 'Next') + ' · ' + total, () => page(offset + refs.length));
    }
    function expand() {
      children.hidden = !children.hidden;
      fold.textContent = children.hidden ? '›' : '⌄';
      if (!children.hidden && !children.childElementCount) page(0);
    }
    const fold = button(row, '›', expand);
    fold.disabled = cell.refsOnDisk ? !nodeRefs : !cell.refs.length;
    children.hidden = true;
    if (fold.disabled) fold.textContent = '·';
    const title = cell.refsOnDisk
      ? `${cell.name} ${label} (${(cell.refCount ?? 0).toLocaleString()} refs · ${t('磁盘位图', 'disk bitmap')})`
      : cell.name + ' ' + label;
    button(row, title, () => visit(root, path));
    if (!path.length && !cell.refsOnDisk && cell.refs.length) expand();
  }
  scene.roots.forEach((id, i) => branch(tree, id, i, [], scene.ids[i]));
  showIndex();
  return cells;
}

export function hitLabel(scene, h, mode) {
  const cell = scene.structs[h.node],
    box = cell.elements[h.ordinal]?.bbox ?? cell.bbox;
  const path = [
    scene.ids[h.root] + (!h.path.length ? ' › ' + cell.name : ''),
    ...h.path.map(
      (p) => scene.structs[p.child].name + '#' + p.element + (p.col != null ? '[' + p.col + ',' + p.row + ']' : '')
    )
  ].join(' › ');
  const kind =
    h.kind === 'inst'
      ? h.path.at(-1)?.col != null
        ? 'AREF'
        : h.path.length
          ? 'SREF'
          : cell.name
      : mode === 'level'
        ? cell.name
        : h.layers.map((l) => l.join('/')).join(', ') + ' · ' + (cell.elements[h.ordinal]?.kind ?? h.kind);
  const summary = box ? ' · ' + formatUmSize(box[2] - box[0], box[3] - box[1], scene.dbuUm, true) : '';
  return kind + ' · ' + path + (h.ordinal != null ? ' #' + h.ordinal : '') + summary;
}

// Concise, human-readable formatter for structured parameter/binding values (no raw JSON dump).
function formatArgValue(v) {
  if (v == null) return '—';
  if (typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean') return String(v);
  if (Array.isArray(v)) {
    if (v.length <= 4 && v.every((x) => typeof x !== 'object' || x === null)) return '[' + v.join(', ') + ']';
    return '[' + v.length + ' items]';
  }
  if (typeof v === 'object') {
    if (Array.isArray(v.region)) return 'Region (' + v.region.length + ' contours)';
    if (Array.isArray(v.box) && v.box.length === 4) return 'Box(' + v.box.join(', ') + ')';
    if (v.layer && Array.isArray(v.layer)) return 'Layer ' + v.layer.join('/');
    if (typeof v.text === 'string') return v.text;
    const keys = Object.keys(v);
    if (keys.length <= 3) {
      const parts = keys.map((k) => {
        const val = v[k];
        return k + '=' + (val && typeof val === 'object' ? '…' : String(val));
      });
      return parts.join(', ');
    }
    return '{' + keys.slice(0, 3).join(', ') + ', …}';
  }
  return String(v);
}

function decodeStrictHexText(hexStr) {
  if (!hexStr) return '';
  if (hexStr.length % 2 !== 0 || !/^[0-9a-fA-F]+$/.test(hexStr)) return '0x' + hexStr;
  const bytes = new Uint8Array(hexStr.length / 2);
  for (let i = 0; i < bytes.length; i++) {
    bytes[i] = parseInt(hexStr.slice(i * 2, i * 2 + 2), 16);
  }
  try {
    const decoded = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
    if (/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/.test(decoded)) return '0x' + hexStr;
    return decoded;
  } catch {
    return '0x' + hexStr;
  }
}

function resolveInspectedText(scene, hit, selected, elem) {
  if (elem?.text != null) {
    if (typeof elem.text === 'string' || typeof elem.text?.utf8 === 'string') {
      return textStringFromLogical(elem.text);
    }
    if (typeof elem.text?.bytes_hex === 'string') {
      return decodeStrictHexText(elem.text.bytes_hex);
    }
  }
  if (typeof selected?.text === 'string') return selected.text;
  if (typeof hit?.text === 'string') return hit.text;
  const st = scene?.structs?.[hit?.node];
  if (hit?.ordinal != null && st?.texts?.length) {
    const hitKey = String(hit.ordinal);
    const found = st.texts.find((item) => String(ownElToGdsKey(st, item[4])) === hitKey || String(item[4]) === hitKey);
    if (found && typeof found[3] === 'string') return found[3];
  }
  return null;
}

export function inspectCards(scene, hit, selected, extra = null) {
  const summary = el('summary');
  summary.replaceChildren();
  if (!hit) return;

  const elem = extra?.element;
  const dims = elem?.dimensions;
  const hasUm = !!dbuFactor(scene.dbuUm);
  const unit = hasUm ? 'µm' : 'dbu';
  const unit2 = hasUm ? 'µm²' : 'dbu²';
  const isText = (elem?.rawKind ?? elem?.kind ?? hit.kind) === 'text' || selected?.kind === 'text';
  const geomRows = [];
  if (isText) {
    const rawText = resolveInspectedText(scene, hit, selected, elem);
    geomRows.push([['文本', 'Text'], rawText === '' ? '""' : (rawText ?? '—'), 'pair-text']);
  }
  geomRows.push(
    [['图层', 'Layer'], hit.layers.map((l) => l.join('/')).join(', ') || '—'],
    [['边界框 · ' + unit, 'BBox · ' + unit], selected?.wb ? formatUmBox(selected.wb, scene.dbuUm) : '—']
  );
  if (dims?.width != null && dims?.height != null) {
    geomRows.push([['尺寸 · ' + unit, 'Size · ' + unit], formatUmSize(dims.width, dims.height, scene.dbuUm, false)]);
  } else if (selected?.wb) {
    geomRows.push([
      ['尺寸 · ' + unit, 'Size · ' + unit],
      formatUmSize(selected.wb[2] - selected.wb[0], selected.wb[3] - selected.wb[1], scene.dbuUm, false)
    ]);
  }
  if (elem?.area != null) {
    geomRows.push([['面积 · ' + unit2, 'Area · ' + unit2], formatUmArea(elem.area, scene.dbuUm)]);
  }

  const cards = [
    [
      ['对象', 'Element'],
      [
        [['单元', 'Cell'], scene.structs[hit.node].name],
        [['逻辑根', 'Root'], scene.ids[hit.root]],
        [['类别', 'Kind'], elem?.kind ?? hit.kind],
        [['序号', 'Ordinal'], hit.ordinal]
      ]
    ],
    [['几何', 'Geometry'], geomRows]
  ];

  const displayArgs = extra?.args?.display;
  if (displayArgs && typeof displayArgs === 'object' && !Array.isArray(displayArgs)) {
    const entries = Object.entries(displayArgs).slice(0, 8);
    if (entries.length) {
      cards.push([
        ['参数与绑定', 'Parameters & Bindings'],
        entries.map(([k, v]) => [[k, k], formatArgValue(v)])
      ]);
    }
  }

  if (extra?.source?.owner) {
    const bindRows = [[['生成节点', 'Generation'], extra.source.owner]];
    if (extra.source.cold != null) bindRows.push([['冷实例', 'Cold occurrence'], String(extra.source.cold)]);
    cards.push([['溯源信息', 'Provenance'], bindRows]);
  }

  for (const [title, rows] of cards) {
    const card = node('div', '', 'card');
    card.append(localized(node('h4'), ...title));
    for (const [key, value, valueClass] of rows) {
      const pair = node('div', '', 'pair');
      pair.append(localized(node('span'), ...key));
      pair.append(node('code', value ?? '—', valueClass || ''));
      card.append(pair);
    }
    summary.append(card);
  }
}
