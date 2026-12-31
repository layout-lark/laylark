import { node, t, icon, tip } from './render/chrome.js';
import { isLaylarkPath } from './syntax.js';
import { sameDesktopPathKey } from './render/progressive.js';
import {
  EditorState,
  EditorSelection,
  EditorView,
  Decoration,
  Compartment,
  Prec,
  StateField,
  StateEffect,
  keymap,
  baseExtensions,
  pythonExtension,
  openSearchPanel,
  closeSearchPanel,
  searchPanelOpen,
  gotoLine
} from './render/codemirror.js';

const setMarkedLine = StateEffect.define();
const markedLineDeco = Decoration.line({ class: 'cm-hl-line' });
const markedLineField = StateField.define({
  create: () => Decoration.none,
  update(decos, tr) {
    let next = tr.docChanged ? Decoration.none : decos;
    for (const ef of tr.effects) {
      if (ef.is(setMarkedLine)) {
        next = ef.value == null ? Decoration.none : Decoration.set([markedLineDeco.range(ef.value)]);
      }
    }
    return next;
  },
  provide: (f) => EditorView.decorations.from(f)
});

export const logical = ({ root, file }) => root + '/' + file;

// Diagnostics can name a module by root-relative file, full logical key,
// or (for Worker drafts) a path in the submitted workspace.
export function diagnosticLocation(modules, loc) {
  if (!loc?.file) return;
  const keyed = modules.find((m) => logical(m) === loc.file);
  const relative = modules.find((m) => m.root === loc.root && m.file === loc.file);
  const plainFile = /^\d+:/.test(loc.file) ? loc.file.replace(/^\d+:/, '') : null;
  const byPlain = plainFile
    ? modules.find((m) => m.file === plainFile || m.path === plainFile)
    : null;
  const byUniqueFile =
    typeof loc.root !== 'string'
      ? (() => {
          const hits = modules.filter((m) => m.file === loc.file);
          return hits.length === 1 ? hits[0] : null;
        })()
      : null;
  const m =
    (keyed && keyed.root === loc.root ? keyed : (relative ?? keyed)) ??
    (typeof loc.root !== 'string' && modules.find((m) => m.path === loc.file)) ??
    byPlain ??
    byUniqueFile;
  if (m) return { ...loc, root: m.root, file: m.file };
}

export function groups(modules, roots) {
  const map = new Map();
  for (const m of modules) {
    if (!map.has(m.root)) map.set(m.root, { slots: [], modules: [] });
    map.get(m.root).modules.push(m);
  }
  for (const r of roots)
    for (const [slot, id] of Object.entries(r.mounts ?? {})) map.get(id)?.slots.push('@' + slot);
  return map;
}

export const el = (id) => document.getElementById(id);

export function button(parent, text, click, title = '') {
  const b = document.createElement('button');
  b.type = 'button';
  b.textContent = text;
  b.onclick = click;
  b.title = title;
  parent.append(b);
  return b;
}

export function explorer(change, docks, native, initialDark = true, createView = (opts) => new EditorView(opts)) {
  const host = el('editor');
  let entry,
    roots = [],
    inputs = {},
    editing = false,
    locked = false,
    darkUi = !!initialDark,
    items = [],
    modules = [],
    active = null,
    suppressInput = false,
    pendingScroll = null,
    panelEscEvent = null;

  host?.addEventListener?.(
    'keydown',
    (e) => {
      if (e.key === 'Escape' && host.querySelector?.('.cm-panel')) panelEscEvent = e;
    },
    true
  );

  const views = new Map();
  const libRows = new Map();
  const collapsedSections = new Set();
  const fileListeners = [];
  const readOnlyComp = new Compartment();
  const languageComp = new Compartment();
  const themeComp = new Compartment();

  const updateListener = EditorView.updateListener.of((update) => {
    if (update.selectionSet || update.docChanged) position();
    if (update.docChanged && !suppressInput) {
      if (!active || active.readonly !== false || !editing || locked) return;
      active.text = update.state.doc.toString();
      setFindStatus('');
      change(active);
    }
  });

  function makeState(text, file, ro) {
    return EditorState.create({
      doc: text,
      extensions: [
        Prec.highest(
          keymap.of([
            {
              key: 'Mod-Enter',
              run: () => {
                if (!editing || active?.readonly !== false) return false;
                setEditing(false);
                return true;
              }
            },
            {
              key: 'Mod-g',
              run: (v) => (active != null ? gotoLine(v) : false)
            }
          ])
        ),
        baseExtensions,
        languageComp.of(isLaylarkPath(file) ? pythonExtension : []),
        readOnlyComp.of(EditorState.readOnly.of(ro || !editing)),
        EditorState.transactionFilter.of((tr) => (tr.docChanged && tr.startState.readOnly ? [] : tr)),
        themeComp.of(EditorView.darkTheme.of(darkUi)),
        markedLineField,
        EditorView.contentAttributes.of({ 'aria-label': 'Source' }),
        updateListener
      ]
    });
  }

  const view = createView({
    state: makeState('', 'main.lyk', true),
    parent: host
  });
  host.cm = view;

  function isReadOnly() {
    return active?.readonly !== false || !editing;
  }

  function range() {
    const doc = view.state.doc;
    const sel = view.state.selection.main;
    const startLine = doc.lineAt(sel.from).number;
    const endPos = sel.to > sel.from ? sel.to - 1 : sel.from;
    const endLine = doc.lineAt(endPos).number + 1;
    return [startLine, endLine];
  }

  function position() {
    const doc = view.state.doc;
    const head = view.state.selection.main.from;
    const line = doc.lineAt(head);
    const col = head - line.from + 1;
    el('position').textContent = 'Ln ' + line.number + ', Col ' + col;
  }

  function setFindStatus(text, tone = '') {
    const box = el('findStatus');
    if (!box) return;
    box.hidden = !text;
    box.textContent = text || '';
    box.className = tone ? 'find-status ' + tone : 'find-status';
  }

  function syncActiveRow() {
    const key = active ? logical(active) : '';
    for (const [k, row] of libRows) {
      row.classList.toggle('active', k === key);
      row.setAttribute('aria-current', k === key ? 'true' : 'false');
    }
  }

  function syncCompartments() {
    const ro = active?.readonly !== false;
    const blocked = ro || locked;
    const hasSource = active != null;
    view.dispatch({
      effects: [
        readOnlyComp.reconfigure(EditorState.readOnly.of(blocked || !editing)),
        themeComp.reconfigure(EditorView.darkTheme.of(darkUi))
      ]
    });
    host?.classList?.toggle('cm-ro', blocked || !editing);
    if (el('editText')) {
      el('editText').disabled = blocked;
      const span = el('editText').querySelector?.('span');
      if (span) span.textContent = editing && !blocked ? t('完成', 'Done') : t('编辑', 'Edit');
    }
    if (el('save')) el('save').disabled = blocked;
    if (el('find')) el('find').disabled = !hasSource;
    if (el('tabs')) el('tabs').disabled = modules.length === 0;
    if (el('permission')) {
      el('permission').textContent = ro ? '🔒 RO' : active === entry ? t('入口', 'Entry') : t('草稿', 'Draft');
    }
  }

  function scrollToOffset(pos, resetX = false) {
    if (el('p2')?.hidden || (docks && !docks.visible(2))) {
      pendingScroll = { pos, resetX };
      return;
    }
    pendingScroll = null;
    const anchor = resetX ? view.state.doc.lineAt(Math.min(pos, view.state.doc.length)).from : pos;
    view.dispatch({
      effects: EditorView.scrollIntoView(anchor, { y: 'center', x: 'start' })
    });
    if (resetX) view.scrollDOM.scrollLeft = 0;
  }

  docks?.onLayout?.(() => {
    if (pendingScroll != null && docks.visible(2)) {
      const target = pendingScroll;
      const pos = Math.min(target.pos, view.state.doc.length);
      pendingScroll = null;
      requestAnimationFrame(() => {
        view.requestMeasure();
        const anchor = target.resetX ? view.state.doc.lineAt(Math.min(pos, view.state.doc.length)).from : pos;
        view.dispatch({ effects: EditorView.scrollIntoView(anchor, { y: 'center', x: 'start' }) });
        if (target.resetX) view.scrollDOM.scrollLeft = 0;
      });
    }
  });

  function jump(loc, opts = {}) {
    if (!loc || !modules.length) return;
    const focus = opts.focus ?? false;
    const m = modules.find((x) => logical(x) === logical(loc));
    if (!m) return;
    const key = logical(m);
    const sameFile = active && logical(active) === key && view.state.doc.toString() === m.text;

    if (!sameFile) {
      if (active) {
        views.set(logical(active), {
          state: view.state,
          text: active.text,
          top: view.scrollDOM.scrollTop,
          left: view.scrollDOM.scrollLeft
        });
      }
      active = m;
      el('tabs').value = key;
      const ro = m.readonly !== false;
      const cached = views.get(key);
      suppressInput = true;
      try {
        if (cached && cached.text === m.text) {
          view.setState(cached.state);
          syncCompartments();
          if (!loc.line) {
            view.scrollDOM.scrollTop = cached.top;
            view.scrollDOM.scrollLeft = cached.left;
          }
        } else {
          view.setState(makeState(m.text, m.file, ro));
          syncCompartments();
        }
      } finally {
        suppressInput = false;
      }
      setFindStatus('');
      for (const fn of fileListeners) fn(m);
    } else {
      active = m;
      el('tabs').value = key;
      syncCompartments();
    }

    syncActiveRow();

    if (loc.line) {
      const doc = view.state.doc;
      const lineNo = Math.max(1, Math.min(loc.line, doc.lines));
      const lineObj = doc.line(lineNo);
      const col = Math.max(1, loc.column ?? loc.col ?? 1);
      const from = Math.min(lineObj.from + col - 1, lineObj.to);
      const to = lineObj.to;
      view.dispatch({
        selection: EditorSelection.range(to, from),
        effects: setMarkedLine.of(lineObj.from)
      });
      scrollToOffset(from, col <= 40);
    } else {
      view.dispatch({ effects: setMarkedLine.of(null) });
    }

    if (focus) view.focus();
    position();
  }

  function clearHighlight() {
    const sel = view.state.selection.main;
    const spec = { effects: setMarkedLine.of(null) };
    if (!editing && sel.from !== sel.to) spec.selection = EditorSelection.cursor(sel.from);
    view.dispatch(spec);
  }

  function setEditing(next) {
    if (locked || active?.readonly !== false) {
      editing = false;
      syncCompartments();
      return;
    }
    editing = !!next;
    syncCompartments();
    if (editing) view.focus();
    else view.contentDOM.blur();
  }

  function setLocked(next) {
    locked = !!next;
    if (locked) editing = false;
    syncCompartments();
    if (locked) view.contentDOM.blur();
  }

  el('editText').onclick = () => setEditing(!editing);

  el('tabs').onchange = () => {
    const target = modules.find((m) => logical(m) === el('tabs').value);
    if (target) jump(target, { focus: false });
  };

  let openedGdsList = [];
  let activeGdsRef = null;
  let openedGdsWindows = false;
  let openedGdsHandlers = {};
  let assemblyState = null;
  let resourceLibraryState = { roots: [], searchPaths: [] };
  let assemblyHandlers = {};

  function sameGdsPath(a, b) {
    return sameDesktopPathKey(a, b, openedGdsWindows);
  }

  function formatBytes(n) {
    if (typeof n !== 'number' || !Number.isFinite(n) || n < 0) return null;
    if (n < 1024) return n + ' B';
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KiB';
    if (n < 1024 * 1024 * 1024) return (n / (1024 * 1024)).toFixed(2) + ' MiB';
    return (n / (1024 * 1024 * 1024)).toFixed(2) + ' GiB';
  }

  function externalGdsTooltip(row) {
    const lines = [];
    if (row.path || row.rel_path || row.name) lines.push(row.path ?? row.rel_path ?? row.name);
    const size = formatBytes(row.bytes);
    if (size) lines.push(t('大小：', 'Size: ') + size);
    if (row.md5) lines.push('MD5: ' + row.md5);
    if (row.structures != null) lines.push(t('单元数：', 'Structures: ') + row.structures);
    if (row.layers != null) lines.push(t('图层数：', 'Layers: ') + row.layers);
    if (Array.isArray(row.roots) ? row.roots.length : row.roots != null) {
      const rootsText = Array.isArray(row.roots) ? row.roots.join(', ') : String(row.roots);
      lines.push(t('顶层单元：', 'Roots: ') + rootsText);
    }
    return lines.length > 1 ? lines.join('\n') : lines[0] ?? JSON.stringify(row);
  }

  function renderExternalSection() {
    const extEl = el('external');
    if (!extEl) return;
    extEl.replaceChildren();
    const readonlyGdsOnly = modules.length === 0 && (inputs.external_gds?.length ?? 0) > 0;
    const netlists = (inputs.netlists ?? []).flatMap((n) => n.files ?? []);
    const designGds = inputs.external_gds ?? [];
    const hasOpenedGds = openedGdsList.length > 0;

    // When a .lyk design references external netlists/GDS, keep those design references clearly
    // separated from the desktop multi-GDS standalone library list.
    const showDesignDeps = netlists.length > 0 || (designGds.length > 0 && !(readonlyGdsOnly && hasOpenedGds));
    if (showDesignDeps && hasOpenedGds) {
      extEl.append(node('strong', t('当前设计引用', 'Design references'), 'ext-subhead'));
    }
    if (showDesignDeps) {
      for (const row of netlists) {
        const item = node('p', (row.rel_path ?? row.file ?? row.name ?? 'Netlist') + ' · RO');
        item.title = JSON.stringify(row);
        extEl.append(item);
      }
      for (const row of designGds) {
        const item = node('p', (row.rel_path ?? row.file ?? row.name ?? 'GDS') + ' · RO', 'ext-item');
        item.prepend(icon('lock'));
        item.title = externalGdsTooltip(row);
        extEl.append(item);
      }
    }

    if (hasOpenedGds) {
      if (showDesignDeps) {
        extEl.append(node('strong', t('已打开 GDS', 'Opened GDS'), 'ext-subhead'));
      }
      const activeEvidence = readonlyGdsOnly ? designGds[0] ?? null : null;
      for (const entry of openedGdsList) {
        const isActive = sameGdsPath(entry, activeGdsRef);
        const row = node('div', '', 'lib-item gds-item' + (isActive ? ' active' : ''));
        row.dataset.gdsPath = entry.path;

        const merged = isActive && activeEvidence ? { ...entry, ...activeEvidence, path: entry.path } : entry;
        const tooltip = externalGdsTooltip(merged);
        const selectBtn = button(
          row,
          '',
          () => {
            openedGdsHandlers.onSelect?.(entry);
          },
          tooltip
        );
        selectBtn.className = 'lib-select';
        const nameSpan = node('span', entry.displayName || entry.path, 'gds-name');
        const meta = node('span', '', 'gds-meta');
        const sizeLabel = formatBytes(merged.bytes);
        if (sizeLabel) meta.append(node('small', sizeLabel, 'gds-size'));
        meta.append(node('span', 'RO', 'gds-ro'));
        selectBtn.append(icon('lock'), nameSpan, node('em'), meta);

        const removeBtn = button(
          row,
          '',
          (e) => {
            e.stopPropagation();
            openedGdsHandlers.onRemove?.(entry);
          }
        );
        removeBtn.className = 'lib-remove';
        removeBtn.append(icon('close'));
        tip(removeBtn, t('从列表移除', 'Remove from list'));

        extEl.append(row);
      }
    }
  }

  function sourceBadgeLabel(src) {
    switch (src) {
      case 'manifest':
        return t('清单', 'Manifest');
      case 'manual':
        return t('手动', 'Manual');
      case 'path':
        return 'PATH';
      case 'workspace':
        return t('工作区', 'Workspace');
      case 'library':
        return 'PATH';
      case 'missing':
        return t('缺失', 'Missing');
      default:
        return String(src || '');
    }
  }

  function syncCollapsibleGroup(groupKey, groupEl, toggleBtn, countEl, panelEl, countText, rerender) {
    const collapsed = collapsedSections.has(groupKey);
    if (panelEl) panelEl.hidden = collapsed;
    groupEl?.classList?.toggle?.('collapsed', collapsed);
    if (countEl) {
      countEl.textContent = countText;
      countEl.hidden = !countText;
    }
    if (toggleBtn) {
      toggleBtn.setAttribute?.('aria-expanded', String(!collapsed));
      const chev = toggleBtn.querySelector?.('.asm-chev');
      if (chev) chev.replaceChildren(icon(collapsed ? 'right' : 'down'));
      toggleBtn.onclick = () => {
        if (collapsedSections.has(groupKey)) collapsedSections.delete(groupKey);
        else collapsedSections.add(groupKey);
        rerender();
      };
    }
  }

  function createCollapsibleSubhead(sectionKey, label, count, actionEl, rerender) {
    const collapsed = collapsedSections.has(sectionKey);
    const head = node('div', '', 'asm-subhead');
    const toggle = document.createElement('button');
    toggle.type = 'button';
    toggle.className = 'asm-subhead-toggle';
    if (toggle.dataset) toggle.dataset.sectionKey = sectionKey;
    toggle.setAttribute?.('aria-expanded', String(!collapsed));
    const chev = node('span', '', 'asm-chev');
    chev.setAttribute?.('aria-hidden', 'true');
    chev.append(icon(collapsed ? 'right' : 'down'));
    const titleSpan = node('span', label, 'asm-subhead-title');
    toggle.append(chev, titleSpan);
    if (typeof count === 'number') {
      toggle.append(node('span', `(${count})`, 'asm-count'));
    }
    toggle.onclick = () => {
      if (collapsedSections.has(sectionKey)) collapsedSections.delete(sectionKey);
      else collapsedSections.add(sectionKey);
      rerender();
    };
    head.append(toggle);
    if (actionEl) head.append(actionEl);
    return { head, collapsed };
  }

  function renderAssemblySection() {
    const groupEl = el('assemblyGroup');
    const panelEl = el('assemblyPanel');
    const toggleBtn = el('assemblyGroupToggle');
    const countEl = el('assemblyGroupCount');
    const exportBtn = el('exportEvalConfigBtn');
    if (!groupEl || !panelEl) return;
    panelEl.replaceChildren();
    if (!assemblyState) {
      groupEl.hidden = true;
      if (exportBtn) {
        exportBtn.hidden = true;
        exportBtn.onclick = null;
      }
      if (toggleBtn) toggleBtn.onclick = null;
      return;
    }
    groupEl.hidden = false;
    if (exportBtn) {
      const canExport = !!assemblyState.can_export_config && typeof assemblyHandlers.onExportEvalConfig === 'function';
      exportBtn.hidden = !canExport;
      exportBtn.onclick = canExport ? () => assemblyHandlers.onExportEvalConfig?.() : null;
    }

    const mounts = Array.isArray(assemblyState.mounts) ? assemblyState.mounts : [];
    const missingMounts = Array.isArray(assemblyState.missing_mounts) ? assemblyState.missing_mounts : [];
    const netlists = Array.isArray(assemblyState.netlists) ? assemblyState.netlists : [];
    const gdsPaths = Array.isArray(assemblyState.gds_search_paths) ? assemblyState.gds_search_paths : [];
    const totalCount = mounts.length + missingMounts.length + netlists.length + gdsPaths.length;
    syncCollapsibleGroup(
      'group:assembly',
      groupEl,
      toggleBtn,
      countEl,
      panelEl,
      totalCount > 0 ? `(${totalCount})` : '',
      renderAssemblySection
    );

    const entryInfo = assemblyState.entry;
    if (entryInfo && (entryInfo.file || entryInfo.root)) {
      const sec = node('div', '', 'asm-section');
      const row = node('div', '', 'asm-row');
      const top = node('div', '', 'asm-row-top');
      const label = [entryInfo.root, entryInfo.file].filter(Boolean).join('/');
      top.append(node('code', label || assemblyState.kind));
      if (entryInfo.entry_name) {
        top.append(node('span', '@' + entryInfo.entry_name, 'asm-badge manifest'));
      }
      row.append(top);
      sec.append(row);
      panelEl.append(sec);
    }

    if (mounts.length || missingMounts.length) {
      const sec = node('div', '', 'asm-section');
      const { head, collapsed } = createCollapsibleSubhead(
        'asm:mounts',
        t('槽位挂载 (@slot)', 'Slot mounts (@slot)'),
        mounts.length + missingMounts.length,
        null,
        renderAssemblySection
      );
      sec.append(head);
      const list = node('div', '', 'asm-list');
      list.hidden = collapsed;
      for (const m of mounts) {
        const row = node('div', '', 'asm-row');
        const top = node('div', '', 'asm-row-top');
        const slotLabel = m.key && m.key.includes(':') ? m.key.replace(':', ' · @') : '@' + (m.slot || m.key);
        top.append(
          node('code', slotLabel),
          node('em'),
          node('span', sourceBadgeLabel(m.source), 'asm-badge ' + (m.source || ''))
        );
        row.append(top);
        if (m.path) {
          const pathLine = node('div', String(m.path), 'asm-row-path');
          pathLine.title = String(m.path);
          row.append(pathLine);
        }
        if (m.source === 'manual' && assemblyState.can_patch_mounts) {
          const acts = node('div', '', 'asm-row-actions');
          button(acts, t('更改…', 'Change…'), () => assemblyHandlers.onPickMount?.(m.key));
          button(acts, t('移除', 'Remove'), () => assemblyHandlers.onRemoveMount?.(m.key));
          row.append(acts);
        }
        list.append(row);
      }
      for (const m of missingMounts) {
        const row = node('div', '', 'asm-row missing');
        const top = node('div', '', 'asm-row-top');
        const slotLabel = m.key && m.key.includes(':') ? m.key.replace(':', ' · @') : '@' + (m.slot || m.key);
        top.append(
          node('code', slotLabel),
          node('em'),
          node('span', sourceBadgeLabel('missing'), 'asm-badge missing')
        );
        row.append(top);
        if (assemblyState.can_patch_mounts) {
          const acts = node('div', '', 'asm-row-actions');
          for (const cand of m.candidates ?? []) {
            const cBtn = button(
              acts,
              (cand.matched ? '✓ ' : '') + (cand.label || cand.path),
              () => assemblyHandlers.onMountCandidate?.(m.key, cand),
              cand.path || cand.label
            );
            if (cand.matched) cBtn.className = 'primary';
          }
          button(acts, t('浏览目录…', 'Browse…'), () => assemblyHandlers.onPickMount?.(m.key));
          row.append(acts);
        }
        list.append(row);
      }
      sec.append(list);
      panelEl.append(sec);
    }

    if (netlists.length) {
      const sec = node('div', '', 'asm-section');
      const { head, collapsed } = createCollapsibleSubhead(
        'asm:netlists',
        t('逻辑网表 (netlists)', 'Logical netlists'),
        netlists.length,
        null,
        renderAssemblySection
      );
      sec.append(head);
      const list = node('div', '', 'asm-list');
      list.hidden = collapsed;
      for (const nl of netlists) {
        const isMissing = nl.source === 'missing';
        const row = node('div', '', 'asm-row' + (isMissing ? ' missing' : ''));
        const top = node('div', '', 'asm-row-top');
        const title = nl.declared_path ? `${nl.name} (${nl.declared_path})` : nl.name;
        top.append(
          node('code', title),
          node('em'),
          node('span', sourceBadgeLabel(nl.source), 'asm-badge ' + (nl.source || ''))
        );
        row.append(top);
        if (nl.resolved_path) {
          const pathLine = node('div', String(nl.resolved_path), 'asm-row-path');
          pathLine.title = String(nl.resolved_path);
          row.append(pathLine);
        }
        if (assemblyState.can_patch_netlists && nl.source !== 'manifest') {
          const acts = node('div', '', 'asm-row-actions');
          if (isMissing && Array.isArray(nl.candidates) && nl.candidates.length >= 2) {
            const labelCounts = new Map();
            for (const cand of nl.candidates) {
              const raw = typeof cand === 'string' ? cand : cand?.label || cand?.id || '';
              const shortName = String(raw).split(/[\\/]/).slice(-2).join('/');
              labelCounts.set(shortName, (labelCounts.get(shortName) ?? 0) + 1);
            }
            const seenCounts = new Map();
            for (const cand of nl.candidates) {
              const raw = typeof cand === 'string' ? cand : cand?.label || cand?.id || '';
              const shortName = String(raw).split(/[\\/]/).slice(-2).join('/');
              const idx = (seenCounts.get(shortName) ?? 0) + 1;
              seenCounts.set(shortName, idx);
              const btnLabel = (labelCounts.get(shortName) ?? 0) > 1 ? `${shortName} (#${idx})` : shortName;
              const titleText = typeof cand === 'string' ? cand : cand?.id ? `${raw} (${cand.id})` : raw;
              button(
                acts,
                btnLabel,
                () => assemblyHandlers.onPickNetlistCandidate?.(nl.name, cand),
                titleText
              );
            }
          }
          if (isMissing || nl.source === 'manual' || nl.source === 'path' || nl.source === 'workspace') {
            button(
              acts,
              isMissing ? t('选择网表…', 'Choose…') : t('覆盖…', 'Override…'),
              () => assemblyHandlers.onPickNetlist?.(nl.name, nl.declared_path || '')
            );
          }
          if (nl.source === 'manual') {
            button(acts, t('移除', 'Remove'), () => assemblyHandlers.onRemoveNetlist?.(nl.name));
          }
          if (acts.childNodes.length) row.append(acts);
        }
        list.append(row);
      }
      sec.append(list);
      panelEl.append(sec);
    }

    if (gdsPaths.length) {
      const sec = node('div', '', 'asm-section');
      const { head, collapsed } = createCollapsibleSubhead(
        'asm:gdsPaths',
        t('GDS 搜索路径', 'GDS search paths'),
        gdsPaths.length,
        null,
        renderAssemblySection
      );
      sec.append(head);
      const list = node('div', '', 'asm-list');
      list.hidden = collapsed;
      for (const item of gdsPaths) {
        const row = node('div', '', 'asm-row');
        const top = node('div', '', 'asm-row-top');
        const pathSpan = node('div', String(item.path || ''), 'asm-row-path');
        pathSpan.title = String(item.path || '');
        top.append(pathSpan, node('span', sourceBadgeLabel(item.source), 'asm-badge ' + (item.source || '')));
        row.append(top);
        list.append(row);
      }
      sec.append(list);
      panelEl.append(sec);
    }
  }

  function renderResourceLibrarySection() {
    const groupEl = el('resourceLibraryGroup');
    const panelEl = el('resourceLibraryPanel');
    const toggleBtn = el('resourceLibraryGroupToggle');
    const countEl = el('resourceLibraryGroupCount');
    if (!groupEl || !panelEl) return;
    if (assemblyHandlers.hideResourceLibrary) {
      groupEl.hidden = true;
      panelEl.replaceChildren();
      if (toggleBtn) toggleBtn.onclick = null;
      return;
    }
    groupEl.hidden = false;
    panelEl.replaceChildren();

    const roots = Array.isArray(resourceLibraryState?.roots) ? resourceLibraryState.roots : [];
    const searchPaths = Array.isArray(resourceLibraryState?.searchPaths) ? resourceLibraryState.searchPaths : [];
    const libTotal = roots.length + searchPaths.length;
    syncCollapsibleGroup(
      'group:resourceLibrary',
      groupEl,
      toggleBtn,
      countEl,
      panelEl,
      libTotal > 0 ? `(${libTotal})` : '',
      renderResourceLibrarySection
    );

    const rootsSec = node('div', '', 'reslib-section');
    let addRootBtn = null;
    if (typeof assemblyHandlers.onAddResourceRoot === 'function') {
      addRootBtn = document.createElement('button');
      addRootBtn.type = 'button';
      addRootBtn.className = 'lib-mount-btn';
      addRootBtn.textContent = t('+ 添加…', '+ Add…');
      addRootBtn.onclick = () => assemblyHandlers.onAddResourceRoot?.();
    }
    const { head: rootsHead, collapsed: rootsCollapsed } = createCollapsibleSubhead(
      'reslib:roots',
      t('已登记资源根 (PDK / 库)', 'Registered roots (PDK / Libs)'),
      roots.length,
      addRootBtn,
      renderResourceLibrarySection
    );
    rootsSec.append(rootsHead);
    if (!roots.length) {
      const hint = node(
        'p',
        t(
          '登记常用 PDK / 单元库根目录；打开缺少 @slot 的工程时可一键手动选用（不自动绑定）。',
          'Register PDK / library directories for one-click manual selection on unbound @slots (never auto-bound).'
        ),
        'mut'
      );
      hint.hidden = rootsCollapsed;
      rootsSec.append(hint);
    } else {
      const list = node('div', '', 'asm-list reslib-list');
      list.hidden = rootsCollapsed;
      for (const root of roots) {
        const row = node('div', '', 'asm-row');
        const top = node('div', '', 'asm-row-top');
        top.append(node('code', root.label || root.id || root.path));
        if (Array.isArray(root.slots)) {
          for (const s of root.slots) {
            top.append(node('span', '@' + s, 'asm-badge manifest'));
          }
        }
        top.append(node('em'));
        if (typeof assemblyHandlers.onRemoveResourceRoot === 'function') {
          const rm = button(top, '', () => assemblyHandlers.onRemoveResourceRoot?.(root.id || root.path));
          rm.className = 'lib-remove';
          rm.append(icon('close'));
          tip(rm, t('移除资源根', 'Remove root'));
        }
        row.append(top);
        const pathLine = node('div', String(root.path || root.label || ''), 'asm-row-path');
        pathLine.title = String(root.path || root.label || '');
        row.append(pathLine);
        list.append(row);
      }
      rootsSec.append(list);
    }
    panelEl.append(rootsSec);

    const pathSec = node('div', '', 'reslib-section');
    let addPathBtn = null;
    if (typeof assemblyHandlers.onAddSearchPath === 'function') {
      addPathBtn = document.createElement('button');
      addPathBtn.type = 'button';
      addPathBtn.className = 'lib-mount-btn';
      addPathBtn.textContent = t('+ 添加…', '+ Add…');
      addPathBtn.onclick = () => assemblyHandlers.onAddSearchPath?.();
    }
    const { head: pathHead, collapsed: pathCollapsed } = createCollapsibleSubhead(
      'reslib:searchPaths',
      t('搜索路径 (PATH)', 'Search paths (PATH)'),
      searchPaths.length,
      addPathBtn,
      renderResourceLibrarySection
    );
    pathSec.append(pathHead);
    if (!searchPaths.length) {
      const hint = node(
        'p',
        t(
          '用于追加外部 GDS 搜索路径并按相对路径检索未映射网表（仅唯一命中时解析）。',
          'Appended to external GDS search paths and consulted for unmapped netlists (unique match only).'
        ),
        'mut'
      );
      hint.hidden = pathCollapsed;
      pathSec.append(hint);
    } else {
      const list = node('div', '', 'asm-list reslib-list');
      list.hidden = pathCollapsed;
      const labelCounts = new Map();
      for (const item of searchPaths) {
        const display = typeof item === 'string' ? item : item.label || item.path || '';
        labelCounts.set(display, (labelCounts.get(display) ?? 0) + 1);
      }
      const seenCounts = new Map();
      for (const item of searchPaths) {
        const rawDisplay = typeof item === 'string' ? item : item.label || item.path || '';
        const idx = (seenCounts.get(rawDisplay) ?? 0) + 1;
        seenCounts.set(rawDisplay, idx);
        const display = (labelCounts.get(rawDisplay) ?? 0) > 1 ? `${rawDisplay} (#${idx})` : rawDisplay;
        const removeKey = typeof item === 'string' ? item : item.id || item.label || item.path || '';
        const row = node('div', '', 'asm-row');
        const top = node('div', '', 'asm-row-top');
        const pathLine = node('div', display, 'asm-row-path');
        pathLine.title = typeof item === 'string' ? item : item.id ? `${rawDisplay} (${item.id})` : rawDisplay;
        top.append(pathLine);
        if (typeof assemblyHandlers.onRemoveSearchPath === 'function') {
          const rm = button(top, '', () => assemblyHandlers.onRemoveSearchPath?.(removeKey));
          rm.className = 'lib-remove';
          rm.append(icon('close'));
          tip(rm, t('移除搜索路径', 'Remove search path'));
        }
        row.append(top);
        list.append(row);
      }
      pathSec.append(list);
    }
    panelEl.append(pathSec);
  }

  function setAssemblyState(assembly = null, resourceLibrary = { roots: [], searchPaths: [] }, handlers = {}) {
    assemblyState = assembly && typeof assembly === 'object' ? assembly : null;
    resourceLibraryState =
      resourceLibrary && typeof resourceLibrary === 'object'
        ? resourceLibrary
        : { roots: [], searchPaths: [] };
    assemblyHandlers = handlers ?? {};
    renderAssemblySection();
    renderResourceLibrarySection();
  }

  function setOpenedGds(list, activeRef = null, handlers = {}) {
    openedGdsList = Array.isArray(list) ? list.slice() : [];
    activeGdsRef = activeRef ?? null;
    openedGdsWindows = !!handlers?.isWindows;
    openedGdsHandlers = handlers ?? {};
    renderAssemblySection();
    renderResourceLibrarySection();
    renderExternalSection();
  }

  function labels() {
    libRows.clear();
    for (const id of ['workspace', 'libraries', 'external', 'tabs']) el(id).replaceChildren();
    for (const [root, g] of groups(modules, roots)) {
      const prefix = g.slots.join(' ') || root;
      if (g.slots.length) el('libraries').append(node('strong', prefix + ' → ' + root));
      for (const m of g.modules) {
        const key = logical(m),
          ro = m.readonly !== false;
        const parent = el(
          m === entry
            ? 'workspace'
            : !m.file.endsWith('.lyk')
              ? 'external'
              : g.slots.length || root !== entry?.root
                ? 'libraries'
                : 'workspace'
        );
        const row = node('div', '', 'lib-item');
        row.dataset.file = key;
        const b = button(
          row,
          key,
          () => {
            // Single-click stays in Library and updates the active source file silently.
            jump(m, { focus: false });
          },
          key
        );
        b.className = 'lib-select';
        b.ondblclick = () => {
          docks.activate(2);
          jump(m, { focus: true });
        };
        b.prepend(icon('code'));
        b.append(
          node('em'),
          node('small', ro ? 'RO' : m === entry ? t('入口 · 可编辑', 'Entry · Editable') : t('草稿', 'Draft'))
        );
        if (ro) b.append(icon('lock'));

        const openBtn = button(
          row,
          '',
          (e) => {
            e.stopPropagation();
            docks.activate(2);
            jump(m, { focus: true });
          }
        );
        openBtn.className = 'lib-open';
        openBtn.append(icon('open'));
        tip(openBtn, t('在源码中打开', 'Open in Source'));

        parent.append(row);
        libRows.set(key, row);
        el('tabs').add(new Option(prefix + '/' + m.file, key));
      }
    }
    renderAssemblySection();
    renderResourceLibrarySection();
    renderExternalSection();
    const readonlyGdsOnly = modules.length === 0 && (inputs.external_gds?.length ?? 0) > 0;
    el('policy').textContent = readonlyGdsOnly
      ? t(
          '当前为直接打开的外部只读 GDS 文件（无 Laylark 源码）。',
          'Direct read-only external GDS file (no Laylark source).'
        )
      : native
        ? t(
            '仅普通入口可写。只读属性和重叠授权优先。',
            'Only the ordinary entry can be saved. Read-only and overlapping grants lock it.'
          )
        : t('浏览器草稿仅可下载，不能回写磁盘。', 'Browser drafts download only.');
    if (active) {
      el('tabs').value = logical(active);
      syncCompartments();
      syncActiveRow();
    } else {
      syncCompartments();
    }
    diagnostics(items);
  }

  function reset() {
    editing = false;
    inputs = {};
    modules = [];
    roots = [];
    entry = undefined;
    active = null;
    items = [];
    views.clear();
    libRows.clear();
    suppressInput = true;
    try {
      view.setState(makeState('', 'main.lyk', true));
      syncCompartments();
    } finally {
      suppressInput = false;
    }
    setFindStatus('');
    labels();
    position();
  }

  function load(list, grants, id, evidence = {}) {
    if (!list?.length) {
      const hasExternal = !!((evidence?.external_gds?.length ?? 0) > 0 || (evidence?.netlists?.length ?? 0) > 0);
      if (!hasExternal) {
        reset();
        return;
      }
      editing = false;
      inputs = evidence;
      modules = [];
      roots = Array.isArray(grants) ? grants : [];
      entry = undefined;
      active = null;
      items = [];
      views.clear();
      libRows.clear();
      suppressInput = true;
      try {
        view.setState(makeState('', '', true));
        syncCompartments();
      } finally {
        suppressInput = false;
      }
      setFindStatus('');
      labels();
      position();
      return;
    }
    inputs = evidence;
    const previous = active;
    modules = list;
    roots = grants;
    entry = list[id];
    const keep = list.find((m) => previous && logical(m) === logical(previous) && m.text === previous.text);
    if (!keep) {
      views.clear();
      active = null;
    }
    labels();
    jump(keep ?? entry ?? list[0], { focus: false });
  }

  function problemCounts() {
    const warnings = items.filter((d) => d.warning || d.severity === 'warning').length;
    return { errors: items.length - warnings, warnings };
  }

  function diagnostics(next) {
    items = next;
    const { errors, warnings } = problemCounts();
    el('counts').textContent = '× ' + errors + '　⚠ ' + warnings;
    function navigate(loc) {
      const target = diagnosticLocation(modules, loc);
      if (target) {
        docks.activate(2);
        jump(target, { focus: true });
      }
    }
    el('issues').replaceChildren();
    if (!items.length) el('issues').textContent = t('没有问题', 'No diagnostics');
    for (const d of items) {
      const loc = d.loc ?? d.location;
      const where = [loc?.file, loc?.line, loc?.col ?? loc?.column].filter(Boolean).join(':');
      button(
        el('issues'),
        [d.code ?? d.kind, where, d.message].filter(Boolean).join(' · '),
        () => navigate(loc),
        JSON.stringify(d)
      );
      for (const item of [...(d.related ?? []), ...(d.negative_locs ?? []), d.previous_loc].filter(Boolean))
        button(el('issues'), item.note ?? 'Related · ' + item.file + ':' + item.line, () =>
          navigate(item.loc ?? item)
        );
    }
  }

  function setTheme(dark) {
    darkUi = !!dark;
    view.dispatch({ effects: themeComp.reconfigure(EditorView.darkTheme.of(darkUi)) });
  }

  return {
    load,
    reset,
    labels,
    jump,
    diagnostics,
    problemCounts,
    range,
    setTheme,
    setFindStatus,
    setOpenedGds,
    setAssemblyState,
    onFileChange: (fn) => fileListeners.push(fn),
    setEditing,
    setLocked,
    isReadOnly,
    hasSource: () => active != null,
    isEditing: () => editing && !locked && active?.readonly === false,
    getText: () => view.state.doc.toString(),
    getSelection: () => {
      const sel = view.state.selection.main;
      return view.state.sliceDoc(sel.from, sel.to);
    },
    setCursor: (from, to = from) => {
      const len = view.state.doc.length;
      const a = Math.max(0, Math.min(from, len));
      const b = Math.max(0, Math.min(to, len));
      view.dispatch({ selection: EditorSelection.range(a, b) });
      position();
    },
    openSearch: () => openSearchPanel(view),
    closeSearch: () => closeSearchPanel(view),
    searchOpen: () => searchPanelOpen(view.state),
    consumePanelEscape: (e) => {
      if (panelEscEvent !== e) return false;
      panelEscEvent = null;
      return true;
    },
    openGotoLine: () => gotoLine(view),
    clearHighlight,
    hasHighlight: () => {
      try {
        return view.state.field(markedLineField, false)?.size > 0;
      } catch {
        return false;
      }
    },
    blur: () => view.contentDOM.blur(),
    view,
    get active() {
      return active;
    }
  };
}

export function diagnostics(report) {
  const codes = { bbox_redefined: 'bbox-redefined', int_from_num: 'int-from-num' };
  return [
    ...(report?.diagnostics ?? []),
    ...Object.entries(report?.warnings ?? {}).flatMap(([key, group]) =>
      (group?.items ?? []).map((w) => ({ warning: true, code: codes[key] ?? key, ...w }))
    )
  ];
}

const MAX_LOCAL_GDS_BYTES = 32 * 1024 * 1024;
const isLocalGdsName = (name) => typeof name === 'string' && /\.(?:gds|gdsii|gds2)$/i.test(name);
const isLocalWorkspaceFile = (name) =>
  typeof name === 'string' && (/(^|\/)eval-config\.json$/i.test(name) || /\.lyk$/i.test(name));

export function assertLocalFileSizes(pairs) {
  if (pairs.some(([name]) => isLocalWorkspaceFile(name))) return;
  for (const [name, f] of pairs) {
    if (isLocalGdsName(name) && typeof f?.size === 'number' && f.size > MAX_LOCAL_GDS_BYTES) {
      const sizeMiB = (f.size / (1024 * 1024)).toFixed(1);
      const limitMiB = Math.round(MAX_LOCAL_GDS_BYTES / (1024 * 1024));
      const hintZh = `所选 GDS 文件过大（${sizeMiB} MiB），超过浏览器单文件上限（${limitMiB} MiB）。请改用桌面版 Laylark Desktop 打开（支持流式分页落盘与原生渲染）。`;
      const hintEn = `Selected GDS file (${sizeMiB} MiB) exceeds the browser limit (${limitMiB} MiB). Open it in Laylark Desktop for disk-backed streaming support.`;
      const msg = typeof document === 'undefined' ? hintEn : t(hintZh, hintEn);
      throw Object.assign(new Error(msg), {
        code: 'GDS_SIZE_LIMIT',
        memory_limit: true,
        suggest_desktop: true,
        diagnostic: {
          error_code: 'memory_limit',
          memory_limit: true,
          suggest_desktop: true,
          hint_zh: hintZh,
          hint_en: hintEn
        }
      });
    }
  }
}

export function fileInputs(open, run) {
  async function read(files) {
    const pairs = files.map((f) => [f.webkitRelativePath || f.name, f]);
    assertLocalFileSizes(pairs);
    const entries = [];
    for (const [name, f] of pairs) entries.push([name, new Uint8Array(await f.arrayBuffer())]);
    open(Object.fromEntries(entries));
  }
  el('files').onchange = el('dir').onchange = (e) => {
    const list = e.target.files ? [...e.target.files] : [];
    e.target.value = '';
    if (!list.length) return;
    run(() => read(list));
  };
  document.ondragover = (e) => e.preventDefault();
  document.ondrop = (e) => {
    e.preventDefault();
    const files = [...e.dataTransfer.files];
    const entries = [...e.dataTransfer.items].map((i) => i.webkitGetAsEntry?.()).filter(Boolean);
    if (!entries.some((e) => e.isDirectory)) return run(() => read(files));
    run(async () => {
      const pairs = [];
      async function visit(entry) {
        if (entry.isFile) {
          const f = await new Promise((ok, fail) => entry.file(ok, fail));
          pairs.push([entry.fullPath.slice(1), f]);
        } else {
          const reader = entry.createReader();
          for (;;) {
            const batch = await new Promise((ok, fail) => reader.readEntries(ok, fail));
            if (!batch.length) break;
            for (const child of batch) await visit(child);
          }
        }
      }
      for (const entry of entries) await visit(entry);
      assertLocalFileSizes(pairs);
      const data = Object.create(null);
      for (const [path, f] of pairs) data[path] = new Uint8Array(await f.arrayBuffer());
      open(data);
    });
  };
}
