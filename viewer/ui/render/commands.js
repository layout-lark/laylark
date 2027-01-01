import { el, node, t, icon, tip, positionRailMenu, LOCALES } from './chrome.js';
import { plainAnalogBadge } from './ecosystem-badges.js';
import { formatPitch } from './grid.js';
import { saveGridPrefs } from './color-scheme.js';

export function commands({
  panel = false,
  docks,
  ui,
  editor,
  renderer,
  session,
  hasPending = () => false,
  grid,
  colorScheme,
  dimming,
  cacheSettings,
  agentBridge,
  openFileAssociations,
  checkForUpdates,
  ruler,
  layerPicker,
  displayFilter,
  minimal,
  schedule,
  setRenderPreference,
  modal,
  openSummary,
  clear,
  reloadDesign,
  discardChanges,
  canDiscard,
  canDescend,
  canAscend,
  refreshLanguage,
  refreshCanvas,
  descendInPlace,
  descendDirect,
  ascend,
  onLayerShortcut,
  channel,
  native,
  desktopActions,
  openActions
}) {
  const { menu } = ui;
  const embedded = !!channel;
  const desktop = !!session?.desktop;
  const mode = el('mode');
  mode.value = 'through';

  function persistGrid() {
    saveGridPrefs(grid, embedded);
    if (desktop) session.saveSetting?.('gridSettings', grid);
  }

  function modeLabel() {
    const level = mode.value === 'level';
    mode.setAttribute('aria-pressed', String(level));
    mode.replaceChildren(icon(level ? 'tree' : 'aim'));
    tip(mode, (level ? t('层次选择', 'Level') : t('穿透选择', 'Through')) + ' · H');
  }

  function gridLabel() {
    const btn = el('gridToggle');
    if (!btn) return;
    btn.setAttribute('aria-pressed', String(grid.shown));
    tip(btn, (grid.shown ? t('隐藏网格', 'Hide grid') : t('显示网格', 'Show grid')) + ' · G');
  }

  const depthRail = el('depthRail');
  const depthToggle = el('depthToggle');
  const depthMenu = el('depthMenu');

  function closeDepthMenu(restoreFocus = false) {
    if (!depthMenu || depthMenu.hidden) return false;
    depthMenu.hidden = true;
    depthToggle?.setAttribute('aria-expanded', 'false');
    if (restoreFocus) depthToggle?.focus?.({ preventScroll: true });
    return true;
  }

  function syncDepthControl() {
    if (!depthToggle) return;
    const d = renderer.maxDepth;
    const limited = d != null;
    depthToggle.classList.toggle('on', limited);
    depthToggle.dataset.depth = limited ? String(d) : 'all';
    if (limited) {
      const label = d < 100 ? `L${d}` : String(d);
      depthToggle.dataset.long = label.length >= 3 ? '1' : '';
      depthToggle.replaceChildren(label);
    } else {
      depthToggle.dataset.long = '';
      depthToggle.replaceChildren(icon('depth'));
    }
    tip(
      depthToggle,
      limited ? t(`显示层次：${d}`, `Display depth: ${d}`) : t('显示层次：全部', 'Display depth: All')
    );
    if (!depthMenu) return;
    const presets = [
      [null, 'all', t('全部', 'All')],
      [0, '0', '0'],
      [1, '1', '1'],
      [2, '2', '2'],
      [3, '3', '3']
    ];
    const row = node('div', '', 'depth-options');
    for (const [val, key, label] of presets) {
      const active = d === val;
      const b = node('button', label);
      b.type = 'button';
      b.dataset.depth = key;
      b.setAttribute('role', 'menuitemradio');
      b.setAttribute('aria-checked', String(active));
      b.setAttribute('aria-pressed', String(active));
      b.onclick = () => {
        closeDepthMenu(true);
        setDisplayDepth(val);
      };
      row.append(b);
    }
    const isCustom = limited && d > 3;
    const customBtn = node(
      'button',
      isCustom ? t(`自定义 (${d})…`, `Custom (${d})…`) : t('自定义…', 'Custom…'),
      'depth-custom-btn'
    );
    customBtn.type = 'button';
    customBtn.dataset.depth = 'custom';
    customBtn.setAttribute('role', 'menuitemradio');
    customBtn.setAttribute('aria-checked', String(isCustom));
    customBtn.setAttribute('aria-pressed', String(isCustom));
    customBtn.onclick = () => {
      closeDepthMenu(false);
      openCustomDepthDialog();
    };
    depthMenu.replaceChildren(row, customBtn);
  }

  function setDisplayDepth(depth) {
    renderer.onInteraction?.();
    const previous = renderer.maxDepth;
    renderer.maxDepth = depth == null ? null : Math.max(0, Math.floor(depth));
    syncDepthControl();
    if (renderer.scene) renderer.reconcile();
    renderer.frame();
    const changed = previous !== renderer.maxDepth;
    // Flattened tiles cannot be clipped to a hierarchy depth. Reschedule when
    // desktop atomic, RGBA, an in-flight render (whose scope would otherwise
    // go stale), Web Auto RGBA re-estimation, or legacy coverage depth-crossing applies.
    if (renderer.scene && changed && (
      (desktop && session.supportsParallelRender) ||
      renderer.scene.rgbaMode ||
      hasPending() ||
      (!native && session.supportsRgbaStream && session.preference === 0) ||
      ((previous > 0) !== (renderer.maxDepth > 0) && (renderer.scene.coverage || session.bitmap))
    )) {
      schedule();
    } else if (renderer.scene?.frameKey && 'maxDepth' in renderer.scene.frameKey) {
      renderer.scene.frameKey.maxDepth = renderer.maxDepth;
      if (renderer.scene.vectorScope && 'maxDepth' in renderer.scene.vectorScope) {
        renderer.scene.vectorScope.maxDepth = renderer.maxDepth;
      }
    }
  }

  function openCustomDepthDialog() {
    const dlg = el('depthModal');
    if (!dlg) return;
    dlg.replaceChildren();
    const h3 = node('h3', t('自定义显示层次', 'Custom Display Depth'));
    const hint = node(
      'p',
      t(
        '输入非负整数深度（0 仅显示顶层边框，1 显示顶层图形与一层子单元边框）。',
        'Enter a non-negative integer depth (0 shows root box only; 1 shows top shapes and direct child boxes).'
      ),
      'cs-hint'
    );
    const row = node('div', '', 'row depth-input-row');
    const input = document.createElement('input');
    input.id = 'depthCustomInput';
    input.type = 'number';
    input.min = '0';
    input.step = '1';
    input.value = String(renderer.maxDepth != null ? renderer.maxDepth : 2);
    input.setAttribute('aria-label', t('自定义显示层次', 'Custom depth'));
    row.append(input);
    const actions = node('div', '', 'cs-actions');
    const cancelBtn = node('button', t('取消', 'Cancel'));
    cancelBtn.type = 'button';
    cancelBtn.id = 'depthCancel';
    const applyBtn = node('button', t('应用', 'Apply'), 'primary');
    applyBtn.type = 'button';
    applyBtn.id = 'depthApply';
    actions.append(node('em'), cancelBtn, applyBtn);
    dlg.append(h3, hint, row, actions);
    const restoreDepthFocus = () => depthToggle?.focus?.({ preventScroll: true });
    cancelBtn.onclick = () => {
      syncDepthControl();
      dlg.close();
      restoreDepthFocus();
    };
    applyBtn.onclick = () => {
      const n = Number(input.value);
      if (!Number.isInteger(n) || n < 0) {
        input.reportValidity();
        return;
      }
      setDisplayDepth(n);
      dlg.close();
      restoreDepthFocus();
    };
    dlg.oncancel = () => {
      syncDepthControl();
      restoreDepthFocus();
    };
    dlg.showModal();
    input.focus();
    input.select();
  }

  if (depthToggle && depthMenu) {
    syncDepthControl();
    for (const type of ['pointerdown', 'pointerup', 'dblclick', 'wheel']) {
      depthMenu.addEventListener?.(type, (e) => e.stopPropagation());
    }
    depthToggle.onclick = () => {
      const opening = depthMenu.hidden;
      if (opening) {
        document.dispatchEvent?.(new CustomEvent('panel-popover-open', { detail: { source: depthToggle } }));
      }
      depthMenu.hidden = !opening;
      depthToggle.setAttribute('aria-expanded', String(opening));
      if (opening) positionRailMenu(depthRail, depthMenu);
    };
    document.addEventListener?.('panel-popover-open', (e) => {
      if (e.detail?.source !== depthToggle) closeDepthMenu(false);
    });
    document.addEventListener?.(
      'pointerdown',
      (e) => {
        if (!depthMenu.hidden && !(depthRail?.contains?.(e.target) || depthMenu.contains?.(e.target) || depthToggle.contains?.(e.target))) {
          closeDepthMenu(false);
        }
      },
      true
    );
  }

  function syncGridDialog() {
    const scene = renderer.scene;
    const gridPitch = el('gridPitch');
    const dbuPitch = el('dbuPitch');
    const unavailable = t('不可用', 'Unavailable');
    if (gridPitch) {
      const text = scene?.gridUm ? formatPitch(scene.gridUm) : '—';
      gridPitch.textContent = text === '—' ? unavailable : text;
    }
    if (dbuPitch) {
      const text = scene?.dbuUm ? formatPitch(scene.dbuUm) : '—';
      dbuPitch.textContent = text === '—' ? unavailable : text;
    }
    el('gridMaster').checked = grid.shown;
    el('gridMfgOn').checked = grid.grid.enabled;
    el('gridMfgDots').checked = grid.grid.mode === 'dots';
    el('gridMfgLines').checked = grid.grid.mode === 'lines';
    el('gridDbuOn').checked = grid.dbu.enabled;
    el('gridDbuDots').checked = grid.dbu.mode === 'dots';
    el('gridDbuLines').checked = grid.dbu.mode === 'lines';
    if (el('originOn')) el('originOn').checked = !!grid.origin?.enabled;
    if (el('originCross')) el('originCross').checked = grid.origin?.style !== 'circle-x';
    if (el('originCircleX')) el('originCircleX').checked = grid.origin?.style === 'circle-x';
    if (el('axesOn')) el('axesOn').checked = !!grid.axes?.enabled;
  }

  function openGridSettings() {
    syncGridDialog();
    el('gridModal').showModal();
  }

  function toggleGrid(next = !grid.shown) {
    grid.shown = !!next;
    gridLabel();
    persistGrid();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  }

  function toggleAxes(next = !grid.axes.enabled) {
    grid.axes.enabled = !!next;
    if (el('axesOn')) el('axesOn').checked = grid.axes.enabled;
    persistGrid();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  }

  function toggleOrigin(next = !grid.origin.enabled) {
    grid.origin.enabled = !!next;
    if (el('originOn')) el('originOn').checked = grid.origin.enabled;
    persistGrid();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  }

  el('gridToggle').onclick = () => toggleGrid();
  if (el('rulerToggle')) el('rulerToggle').onclick = () => ruler?.toggle();
  if (el('layerPickToggle')) el('layerPickToggle').onclick = () => layerPicker?.toggle();
  el('gridMaster').onchange = (e) => toggleGrid(e.target.checked);
  el('gridMfgOn').onchange = (e) => {
    grid.grid.enabled = e.target.checked;
    if (grid.grid.enabled && !grid.shown) {
      grid.shown = true;
      el('gridMaster').checked = true;
      gridLabel();
    }
    persistGrid();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  };
  for (const [id, val] of [
    ['gridMfgDots', 'dots'],
    ['gridMfgLines', 'lines']
  ]) {
    el(id).onchange = (e) => {
      if (!e.target.checked) return;
      grid.grid.mode = val;
      if (!grid.shown) {
        grid.shown = true;
        el('gridMaster').checked = true;
        gridLabel();
      }
      persistGrid();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    };
  }
  el('gridDbuOn').onchange = (e) => {
    grid.dbu.enabled = e.target.checked;
    if (grid.dbu.enabled && !grid.shown) {
      grid.shown = true;
      el('gridMaster').checked = true;
      gridLabel();
    }
    persistGrid();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  };
  for (const [id, val] of [
    ['gridDbuDots', 'dots'],
    ['gridDbuLines', 'lines']
  ]) {
    el(id).onchange = (e) => {
      if (!e.target.checked) return;
      grid.dbu.mode = val;
      if (!grid.shown) {
        grid.shown = true;
        el('gridMaster').checked = true;
        gridLabel();
      }
      persistGrid();
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    };
  }
  if (el('originOn')) {
    el('originOn').onchange = (e) => toggleOrigin(e.target.checked);
  }
  for (const [id, val] of [
    ['originCross', 'crosshair'],
    ['originCircleX', 'circle-x']
  ]) {
    if (el(id)) {
      el(id).onchange = (e) => {
        if (!e.target.checked) return;
        grid.origin.style = val;
        if (!grid.origin.enabled) {
          grid.origin.enabled = true;
          el('originOn').checked = true;
        }
        persistGrid();
        (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
      };
    }
  }
  if (el('axesOn')) {
    el('axesOn').onchange = (e) => toggleAxes(e.target.checked);
  }

  el('canvasBg').onclick = () => {
    const next = ui.canvasTheme() === 'light' ? 'dark' : 'light';
    ui.setCanvasTheme(next);
    if (desktop) session.saveSetting?.('canvasTheme', next);
    refreshCanvas();
  };

  modeLabel();
  gridLabel();

  const marks = el('marks');
  const checksPanel = el('p6');
  const isCompactMode = () => !!(channel || minimal?.active?.());

  function syncCompactAssertions() {
    if (!marks || !checksPanel) return;
    const gds = !!renderer?.scene?.readonlyGds;
    if (isCompactMode()) {
      if (checksPanel.contains?.(document.activeElement)) {
        el('overlay')?.focus?.({ preventScroll: true });
      }
      checksPanel.hidden = true;
      checksPanel.removeAttribute?.('aria-label');
      marks.removeAttribute?.('aria-controls');
      marks.removeAttribute?.('aria-expanded');
      marks.disabled = gds;
    } else {
      checksPanel.removeAttribute?.('aria-label');
      marks.removeAttribute?.('aria-controls');
      marks.removeAttribute?.('aria-expanded');
      if (displayFilter?.syncMarksButton) {
        displayFilter.syncMarksButton();
      } else {
        marks.disabled = gds;
        marks.setAttribute('aria-pressed', String(!gds && !renderer.hideFindings));
      }
    }
  }

  if (marks) {
    syncCompactAssertions();
    marks.onclick = () => {
      if (isCompactMode()) return;
      if (displayFilter) {
        displayFilter.toggleAssertions();
        return;
      }
      renderer.hideFindings = !renderer.hideFindings;
      marks.setAttribute('aria-pressed', String(!renderer.hideFindings));
      (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
    };
  }

  mode.onclick = () => {
    mode.value = mode.value === 'through' ? 'level' : 'through';
    modeLabel();
    clear();
  };

  el('up').onclick = () => ascend();
  function zoomCenter(factor) {
    const c = el('overlay');
    renderer.zoomAt(factor, c.clientWidth / 2, c.clientHeight / 2);
    schedule();
  }
  el('plus').onclick = () => zoomCenter(1.25);
  el('minus').onclick = () => zoomCenter(0.8);

  const toggle = (id) => () => el(id).click();

  function openFileAction() {
    if (openActions?.openFile) {
      openActions.openFile();
      return;
    }
    if (desktop && desktopActions?.openFile) {
      desktopActions.openFile();
      return;
    }
    if (!native) {
      el('files').click();
      return;
    }
    modal(
      t(
        '当前使用本机 CLI 回环服务（laylark serve），会话范围限定于启动时指定的设计。\n\n如需打开其他文件或工作区，请在终端运行：\n  laylark view <file.lyk>\n  laylark view --config <eval-config.json>\n\n原生多文件打开由 Laylark Desktop 桌面端提供。',
        'This session runs on the local CLI loopback server (laylark serve), scoped to the launch design.\n\nTo open another file or workspace, launch from the terminal:\n  laylark view <file.lyk>\n  laylark view --config <eval-config.json>\n\nNative multi-file opening is provided by Laylark Desktop.'
      )
    );
  }

  function openFolderAction() {
    if (openActions?.openFolder) {
      openActions.openFolder();
      return;
    }
    if (desktop && desktopActions?.openFolder) {
      desktopActions.openFolder();
      return;
    }
    if (!native) el('dir').click();
  }

  function openManifestAction() {
    openActions?.openManifest?.();
  }

  function openUrlAction() {
    if (!desktop && !native) openActions?.openUrl?.();
  }

  function openClipboardAction() {
    openActions?.openClipboard?.();
  }

  function openShortcuts() {
    modal(
      t(
        '1–6　切换侧栏工具 · 拖动标签或 ⇆ 移栏\nCtrl+B / Ctrl+Shift+B　左 / 右侧栏\nCtrl+O　打开文件　Ctrl+Shift+V　从剪贴板加载　F5　重新加载\nCtrl+Q / Ctrl+E　编辑源码　Ctrl+Enter　应用并退出编辑\nCtrl+S　保存源码　Ctrl+Shift+Backspace　放弃更改\nCtrl+F　在源码中查找　Ctrl+G　跳转到行\nShift+A / Ctrl+A　全显 / 全隐图层 · 右击图层编辑样式与快捷键\n单击选择 · 左拖或中拖平移 · 滚轮缩放 · Ctrl++ / Ctrl+-\n右拖框选放大 · 右击选择重叠对象 · Shift+右击拾取层 · 层次模式双击原地进入\nH　穿透 / 层次选择　G　显示 / 隐藏网格　F　适应窗口\nK　标尺工具　Shift+K　清除所有标尺\nX　原地进入单元　Shift+X　进入选中单元　Shift+B　返回上一级　Esc　退出工具 / 清除高亮',
        '1–6  Select panel · Drag a tab or use ⇆ to move\nCtrl+B / Ctrl+Shift+B  Toggle left / right sidebar\nCtrl+O  Open file    Ctrl+Shift+V  Load from clipboard    F5  Reload\nCtrl+Q / Ctrl+E  Edit source    Ctrl+Enter  Apply & exit edit\nCtrl+S  Save source    Ctrl+Shift+Backspace  Discard changes\nCtrl+F  Find in source    Ctrl+G  Go to line\nShift+A / Ctrl+A  Show all / hide all layers · Right-click a layer to edit style & shortcut\nClick to pick · Left/middle drag to pan · Wheel / Ctrl++ / Ctrl+-\nRight-drag to zoom box · Right-click for overlapping hits · Shift+Right-click to pick layers · Level double-click descends in place\nH  Through / level    G  Toggle grid    F  Fit to window\nK  Ruler tool    Shift+K  Clear all rulers\nX  Descend in place    Shift+X  Descend into cell    Shift+B  Return to parent    Esc  Exit tool / clear highlight'
      ) + (minimal && !minimal.locked ? t('\nM　极简模式', '\nM  Minimal mode') : '')
    );
  }

  function openAbout() {
    const dlg = el('aboutModal');
    if (!dlg) return;
    dlg.replaceChildren();
    const brandRow = node('div', '', 'about-brand');
    const logoSvg = (el('brandLogo') ?? el('mark'))?.cloneNode(true);
    if (logoSvg) {
      logoSvg.removeAttribute('id');
      logoSvg.removeAttribute('hidden');
      logoSvg.removeAttribute('aria-hidden');
      brandRow.append(logoSvg);
    }
    const brandText = node('div', '', 'about-brand-text');
    const h3 = node('h3', t('关于 Laylark Viewer', 'About Laylark Viewer'));
    const title = node('p', '', 'about-title');
    const ver = typeof session?.info?.version === 'string' && session.info.version ? session.info.version : '';
    title.append(node('strong', ver ? `Laylark Viewer ${ver}` : 'Laylark Viewer'), ' · ', t('规范 0.2', 'Spec 0.2'));
    brandText.append(h3, title);
    brandRow.append(brandText);
    const rt = node(
      'p',
      t('运行后端：', 'Runtime: ') + (el('backend')?.textContent || (native ? 'Native' : 'Worker')),
      'mut'
    );
    const body = node(
      'p',
      t(
        '面向 Laylark 0.2 确定性版图语言的交互式版图查看与检查工作台，支持 WebGL2 / Canvas 2D 矢量与位图覆盖、源码双向定位、多根库与离线 E.4.2 断言。',
        'Interactive layout inspection workbench for Laylark 0.2, supporting WebGL2 / Canvas 2D vector and coverage rendering, bidirectional source probing, multi-root libraries, and offline E.4.2 assertions.'
      ),
      'about-body'
    );
    const badge = plainAnalogBadge(document.documentElement.lang);
    const eco = node('div', '', 'about-ecosystem');
    const ecoLink = document.createElement('a');
    ecoLink.className = 'about-pa-link';
    ecoLink.href = badge.href;
    ecoLink.target = '_blank';
    ecoLink.rel = 'noopener noreferrer';
    ecoLink.title = badge.alt;
    const makeBadgeImg = (cls, src) => {
      const img = document.createElement('img');
      img.className = cls;
      img.src = src;
      img.width = badge.width;
      img.height = badge.height;
      img.alt = badge.alt;
      img.decoding = 'async';
      return img;
    };
    ecoLink.append(
      makeBadgeImg('pa-badge-dark', badge.darkSrc),
      makeBadgeImg('pa-badge-light', badge.lightSrc)
    );
    if (typeof session?.browse === 'function') {
      ecoLink.onclick = (e) => {
        e?.preventDefault?.();
        void Promise.resolve(session.browse(badge.href)).catch(() => {});
      };
    }
    eco.append(ecoLink);
    const legal = node(
      'p',
      t(
        '内嵌 CodeMirror 6 离线代码编辑器组件（MIT 许可，完整第三方版权与许可声明随包附带于 render/codemirror.js）。',
        'Includes offline-bundled CodeMirror 6 editor components under the MIT License (full third-party copyright and permission notices are shipped verbatim in render/codemirror.js).'
      ),
      'about-legal mut'
    );
    const form = document.createElement('form');
    form.method = 'dialog';
    const closeBtn = node('button', t('关闭', 'Close'), 'primary');
    form.append(closeBtn);
    dlg.append(brandRow, rt, body, eco, legal, form);
    dlg.showModal();
  }

  const hasSource = () => !!(editor.hasSource ? editor.hasSource() : editor.active) && !renderer.scene?.readonlyGds;

  function findInSourceAction() {
    if (channel || !hasSource()) return;
    docks.activate(2);
    editor.openSearch?.();
  }

  function gotoLineAction() {
    if (channel || !hasSource()) return;
    docks.activate(2);
    editor.openGotoLine?.();
  }

  function renderItems() {
    return [
      [0, t('自动', 'Auto')],
      [1, t('矢量', 'Vectors')],
      [2, t('位图覆盖', 'Bitmap coverage')]
    ].map(([pref, label]) => ({
      id: 'render-' + pref,
      label,
      role: 'menuitemradio',
      checked: session.preference === pref,
      action: () => {
        if (setRenderPreference) setRenderPreference(pref);
        else {
          session.preference = pref;
          session.bitmap = pref === 2;
          schedule();
        }
      }
    }));
  }

  function depthItems() {
    const cur = renderer.maxDepth;
    return [
      { id: 'depth-all', label: t('全部', 'All'), role: 'menuitemradio', checked: cur == null, action: () => setDisplayDepth(null) },
      '-',
      ...[0, 1, 2, 3].map((d) => ({
        id: 'depth-' + d,
        label: String(d),
        role: 'menuitemradio',
        checked: cur === d,
        action: () => setDisplayDepth(d)
      })),
      '-',
      {
        id: 'depth-custom',
        label: t('自定义…', 'Custom…') + (cur != null && cur > 3 ? ' (' + cur + ')' : ''),
        role: 'menuitemradio',
        checked: cur != null && cur > 3,
        action: openCustomDepthDialog
      }
    ];
  }

  function panelItems() {
    const names = [
      '',
      t('资源库', 'Library'),
      t('源码', 'Source'),
      t('层次', 'Hierarchy'),
      t('图层', 'Layers'),
      t('检查器', 'Inspector'),
      t('断言', 'Assertions')
    ];
    return [1, 2, 3, 4, 5, 6].map((n) => ({
      id: 'panel-' + n,
      label: names[n],
      shortcut: String(n),
      role: 'menuitemcheckbox',
      checked: docks.visible(n),
      action: () => docks.activate(n)
    }));
  }


  function openSubmenuItems() {
    if (desktop) {
      return [
        { id: 'open-file', label: t('打开文件…', 'Open File…'), shortcut: 'Ctrl+O', action: openFileAction },
        {
          id: 'open-folder',
          label: t('打开文件夹 / 工作区…', 'Open Folder / Workspace…'),
          action: openFolderAction
        },
        {
          id: 'open-manifest',
          label: t('打开清单 (TOA / 工作区封套)…', 'Open Manifest (TOA / Workspace Envelope)…'),
          action: openManifestAction
        },
        '-',
        {
          id: 'open-clipboard',
          label: t('从剪贴板加载…', 'Load from Clipboard…'),
          shortcut: 'Ctrl+Shift+V',
          action: openClipboardAction
        }
      ];
    }
    return [
      { id: 'open-file', label: t('打开文件…', 'Open File…'), shortcut: 'Ctrl+O', action: openFileAction },
      {
        id: 'open-folder',
        label: t('打开文件夹 / 工作区…', 'Open Folder / Workspace…'),
        action: openFolderAction
      },
      {
        id: 'open-manifest',
        label: t('打开清单 (TOA / 工作区封套)…', 'Open Manifest (TOA / Workspace Envelope)…'),
        action: openManifestAction
      },
      {
        id: 'open-url',
        label: t('打开 URL…', 'Open URL…'),
        action: openUrlAction
      },
      '-',
      {
        id: 'open-clipboard',
        label: t('从剪贴板加载…', 'Load from Clipboard…'),
        shortcut: 'Ctrl+Shift+V',
        action: openClipboardAction
      }
    ];
  }

  el('fileMenu').onclick = () => {
    const items = desktop
      ? [
          { id: 'open-menu', label: t('打开', 'Open'), items: openSubmenuItems() },
          { id: 'reload', label: t('重新加载', 'Reload'), shortcut: 'F5', action: () => reloadDesign?.({ forceRefresh: true }) },
          '-',
          { id: 'export-gds', label: t('导出 GDS…', 'Export GDS…'), disabled: !renderer.scene || !!renderer.scene.readonlyGds || !!desktopActions?.hasMissingNetlists?.(), action: () => desktopActions?.exportGds?.() },
          { id: 'load-styles', label: t('导入图层样式…', 'Import Layer Styles…'), action: toggle('styles') },
          { id: 'run-summary', label: t('查看运行摘要…', 'Run Summary…'), action: openSummary },
          '-',
          { id: 'cache-settings', label: t('缓存与内存设置…', 'Cache & Memory Settings…'), action: () => cacheSettings?.openDialog() },
          { id: 'connect-agent', label: t('连接 Agent…', 'Connect to Agent…'), action: () => agentBridge?.openDialog() },
          ...(session?.info?.platform === 'windows'
            ? [{ id: 'file-associations', label: t('文件关联…', 'File Associations…'), action: () => openFileAssociations?.() }]
            : [])
        ]
      : native
        ? [
            { id: 'open-file', label: t('打开文件…', 'Open File…'), shortcut: 'Ctrl+O', action: openFileAction },
            { id: 'reload', label: t('重新加载', 'Reload'), shortcut: 'F5', action: () => reloadDesign?.() },
            '-',
            { id: 'load-styles', label: t('导入图层样式…', 'Import Layer Styles…'), action: toggle('styles') },
            { id: 'run-summary', label: t('查看运行摘要…', 'Run Summary…'), action: openSummary }
          ]
        : [
            { id: 'open-menu', label: t('打开', 'Open'), items: openSubmenuItems() },
            { id: 'reload', label: t('重新加载', 'Reload'), shortcut: 'F5', disabled: !renderer.scene || !!renderer.scene.envelope, action: () => reloadDesign?.() },
            '-',
            { id: 'load-styles', label: t('导入图层样式…', 'Import Layer Styles…'), action: toggle('styles') },
            { id: 'run-summary', label: t('查看运行摘要…', 'Run Summary…'), action: openSummary }
          ];
    menu.at('fileMenu', items);
  };

  el('editMenu').onclick = () => {
    const ro = editor.active?.readonly !== false;
    const isEditing = !!editor.isEditing?.();
    const saveDisabled = el('save').disabled;
    const discardable = !!canDiscard?.();
    menu.at('editMenu', [
      {
        id: 'edit-source',
        label: t('编辑源码', 'Edit Source'),
        shortcut: 'Ctrl+Q',
        role: 'menuitemcheckbox',
        checked: isEditing,
        disabled: ro,
        action: ro
          ? null
          : () => {
              docks.activate(2);
              editor.setEditing(!isEditing);
            }
      },
      {
        id: 'apply-edit',
        label: t('应用并退出编辑', 'Apply and Exit Editing'),
        shortcut: 'Ctrl+Enter',
        disabled: !isEditing,
        action: !isEditing ? null : () => editor.setEditing(false)
      },
      {
        id: 'save-file',
        label: native ? t('保存源码', 'Save Source') : t('下载当前文件', 'Download File'),
        shortcut: 'Ctrl+S',
        disabled: saveDisabled,
        action: saveDisabled ? null : toggle('save')
      },
      {
        id: 'discard-changes',
        label: t('放弃更改', 'Discard Changes'),
        shortcut: 'Ctrl+Shift+Backspace',
        disabled: !discardable,
        action: !discardable ? null : () => discardChanges?.()
      },
      '-',
      {
        id: 'find-source',
        label: t('在源码中查找…', 'Find in Source…'),
        shortcut: 'Ctrl+F',
        disabled: !hasSource(),
        action: !hasSource() ? null : findInSourceAction
      },
      {
        id: 'goto-line',
        label: t('跳转到行…', 'Go to Line…'),
        shortcut: 'Ctrl+G',
        disabled: !hasSource(),
        action: !hasSource() ? null : gotoLineAction
      },
      {
        id: 'find-layout',
        label: t('在版图中查找', 'Find in Layout'),
        disabled: !editor.active || !!el('find')?.disabled,
        action: () => {
          docks.activate(2);
          el('find').click();
        }
      },
      '-',
      {
        id: 'descend-inplace',
        label: t('原地进入单元', 'Descend in Place'),
        shortcut: 'X',
        disabled: !canDescend?.(),
        action: !canDescend?.() ? null : () => descendInPlace()
      },
      {
        id: 'descend-cell',
        label: t('进入选中单元', 'Descend into Cell'),
        shortcut: 'Shift+X',
        disabled: !canDescend?.(),
        action: !canDescend?.() ? null : () => descendDirect()
      },
      {
        id: 'ascend-cell',
        label: t('返回上一级', 'Return to Parent Level'),
        shortcut: 'Shift+B',
        disabled: !canAscend?.(),
        action: !canAscend?.() ? null : () => ascend()
      }
    ]);
  };

  el('viewMenu').onclick = () =>
    menu.at('viewMenu', [
      { id: 'fit', label: t('适应窗口', 'Fit to Window'), shortcut: 'F', action: toggle('fit') },
      { id: 'zoom-in', label: t('放大', 'Zoom In'), shortcut: 'Ctrl++', action: () => zoomCenter(1.25) },
      { id: 'zoom-out', label: t('缩小', 'Zoom Out'), shortcut: 'Ctrl+-', action: () => zoomCenter(0.8) },
      ...(!minimal ? [] : [{
        id: 'toggle-minimal', label: t('极简模式', 'Minimal Mode'), shortcut: 'M',
        role: 'menuitemcheckbox', checked: minimal.active(), disabled: minimal.locked, action: minimal.toggle
      }]),
      {
        id: 'pick-mode',
        label: mode.value === 'level' ? t('层次选择（切至穿透）', 'Level Pick (switch to Through)') : t('穿透选择（切至层次）', 'Through Pick (switch to Level)'),
        shortcut: 'H',
        role: 'menuitemcheckbox',
        checked: mode.value === 'level',
        action: () => mode.click()
      },
      {
        id: 'layer-pick-toggle',
        label: t('拾取层', 'Pick Layers'),
        shortcut: t('Shift+右键', 'Shift+Right-click'),
        role: 'menuitemcheckbox',
        checked: !!layerPicker?.active,
        action: () => layerPicker?.toggle()
      },
      {
        label: t('显示层次', 'Display Depth'),
        items: depthItems()
      },
      { id: 'layers-all', label: t('显示全部图层', 'Show All Layers'), shortcut: 'Shift+A', action: toggle('all') },
      { id: 'layers-none', label: t('隐藏全部图层', 'Hide All Layers'), shortcut: 'Ctrl+A', action: toggle('none') },
      '-',
      {
        label: t('渲染模式', 'Render Mode'),
        items: renderItems()
      },
      {
        label: t('网格与原点', 'Grid & Origin'),
        items: [
          {
            id: 'grid-show',
            label: t('显示网格', 'Show Grid'),
            shortcut: 'G',
            role: 'menuitemcheckbox',
            checked: grid.shown,
            action: () => toggleGrid()
          },
          {
            id: 'axes-show',
            label: t('显示坐标轴', 'Show Axes'),
            role: 'menuitemcheckbox',
            checked: !!grid.axes?.enabled,
            action: () => toggleAxes()
          },
          {
            id: 'origin-show',
            label: t('显示原点标记', 'Show Origin Marker'),
            role: 'menuitemcheckbox',
            checked: !!grid.origin?.enabled,
            action: () => toggleOrigin()
          },
          '-',
          {
            id: 'grid-settings',
            label: t('网格与原点设置…', 'Grid & Origin Settings…'),
            action: openGridSettings
          }
        ]
      },
      {
        label: t('画布背景', 'Canvas Background'),
        items: [
          {
            id: 'canvas-light',
            label: t('白色', 'Light'),
            role: 'menuitemradio',
            checked: ui.canvasTheme() === 'light',
            action: () => {
              ui.setCanvasTheme('light');
              if (desktop) session.saveSetting?.('canvasTheme', 'light');
              refreshCanvas();
            }
          },
          {
            id: 'canvas-dark',
            label: t('黑色', 'Dark'),
            role: 'menuitemradio',
            checked: ui.canvasTheme() === 'dark',
            action: () => {
              ui.setCanvasTheme('dark');
              if (desktop) session.saveSetting?.('canvasTheme', 'dark');
              refreshCanvas();
            }
          }
        ]
      },
      {
        label: t('界面主题', 'UI Theme'),
        items: [
          {
            id: 'ui-light',
            label: t('浅色', 'Light'),
            role: 'menuitemradio',
            checked: ui.uiTheme() === 'light',
            action: () => {
              ui.setUiTheme('light');
              if (desktop) session.saveSetting?.('uiTheme', 'light');
            }
          },
          {
            id: 'ui-dark',
            label: t('深色', 'Dark'),
            role: 'menuitemradio',
            checked: ui.uiTheme() === 'dark',
            action: () => {
              ui.setUiTheme('dark');
              if (desktop) session.saveSetting?.('uiTheme', 'dark');
            }
          },
          {
            id: 'ui-system',
            label: t('跟随系统', 'System'),
            role: 'menuitemradio',
            checked: ui.uiTheme() === 'system',
            action: () => {
              ui.setUiTheme('system');
              if (desktop) session.saveSetting?.('uiTheme', 'system');
            }
          }
        ]
      },
      {
        id: 'color-scheme',
        label: t('配色方案…', 'Color Scheme…'),
        action: () => colorScheme?.openDialog()
      },
      {
        id: 'dim-settings',
        label: t('暗淡效果…', 'Dimming Effects…'),
        action: () => dimming?.openDialog()
      },
      {
        label: t('语言', 'Language'),
        icon: 'globe',
        items: LOCALES.map((loc) => ({
          id: 'lang-' + loc.code,
          label: loc.label,
          role: 'menuitemradio',
          checked: ui.language() === loc.code,
          action: () => {
            ui.setLanguage(loc.code);
            if (desktop) session.saveSetting?.('language', loc.code);
            modeLabel();
            gridLabel();
            docks.layout();
            refreshLanguage();
          }
        }))
      },
      '-',
      {
        id: 'left-dock',
        label: t('左侧栏', 'Left Sidebar'),
        shortcut: 'Ctrl+B',
        role: 'menuitemcheckbox',
        checked: docks.isExpanded(0),
        disabled: !docks.hasTabs(0),
        action: () => docks.toggle(0)
      },
      {
        id: 'right-dock',
        label: t('右侧栏', 'Right Sidebar'),
        shortcut: 'Ctrl+Shift+B',
        role: 'menuitemcheckbox',
        checked: docks.isExpanded(1),
        disabled: !docks.hasTabs(1),
        action: () => docks.toggle(1)
      },
      {
        label: t('侧边面板', 'Side Panels'),
        items: panelItems()
      }
    ]);

  el('measureMenu').onclick = () =>
    menu.at('measureMenu', [
      {
        id: 'ruler-toggle',
        label: t('标尺', 'Ruler'),
        shortcut: 'K',
        role: 'menuitemcheckbox',
        checked: !!ruler?.active,
        action: () => ruler?.toggle()
      },
      {
        id: 'ruler-clear',
        label: t('清除所有标尺', 'Clear All Rulers'),
        shortcut: 'Shift+K',
        disabled: !ruler || ruler.count() === 0,
        action: !ruler || ruler.count() === 0 ? null : () => ruler.clearAll()
      },
      '-',
      {
        id: 'measure-area',
        label: t('面积测量（未实现）', 'Area Measurement (Planned)'),
        disabled: true
      },
      {
        id: 'measure-density',
        label: t('密度测量（未实现）', 'Density Measurement (Planned)'),
        disabled: true
      },
      {
        id: 'measure-connectivity-highlight',
        label: t('连通性高亮（未实现）', 'Connectivity Highlight (Planned)'),
        disabled: true
      },
      {
        id: 'measure-connectivity-check',
        label: t('连通测试（未实现）', 'Connectivity Check (Planned)'),
        disabled: true
      }
    ]);

  el('helpMenu').onclick = () =>
    menu.at('helpMenu', [
      { id: 'shortcuts', label: t('快捷键…', 'Keyboard Shortcuts…'), shortcut: '?', action: openShortcuts },
      '-',
      ...(desktop
        ? [{ id: 'check-updates', label: t('检查更新…', 'Check for Updates…'), action: () => checkForUpdates?.() }]
        : []),
      { id: 'about', label: t('关于 Laylark Viewer…', 'About Laylark Viewer…'), action: openAbout }
    ]);

  menu.setBar(['fileMenu', 'editMenu', 'viewMenu', 'measureMenu', 'helpMenu']);

  for (const id of ['fileMenu', 'editMenu', 'viewMenu', 'measureMenu', 'helpMenu']) {
    el(id)?.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        el(id).click();
      }
    });
  }

  document.onkeydown = (e) => {
    if (e.isComposing) return;
    const k = e.key.toLowerCase();
    const mod = e.ctrlKey || e.metaKey;
    if (panel) {
      if (e.key === 'F5' || (mod && k === 'r')) return;
      const tEl = e.target;
      const inEditable =
        !!tEl?.closest?.('input, textarea, select, [contenteditable]') || !!tEl?.isContentEditable;
      const modalOpen = !!document.querySelector('dialog[open]');
      if (
        (mod && ['o', 'f', 'g', 's', 'e', 'q', 'b', 'backspace', 'enter'].includes(k)) ||
        (!modalOpen && !inEditable && /^[1-6]$/.test(k))
      ) {
        e.preventDefault();
        return;
      }
    }
    // Always intercept F5 and Ctrl/Cmd+R BEFORE the dialog[open] early return so
    // WebView2 / browsers never execute a hard page reload while a modal is open.
    if (!channel && ((e.key === 'F5' && !e.altKey) || (mod && !e.altKey && k === 'r'))) {
      e.preventDefault();
      if (document.querySelector('dialog[open]')) return;
      reloadDesign?.({ forceRefresh: desktop });
      return;
    }
    if (document.querySelector('dialog[open]')) return;
    if (k === 'escape') {
      if (minimal?.close(true)) {
        e.preventDefault();
        return;
      }
      docks.cancelDrag();
      if (!el('menu').hidden) menu.close(true);
      else if (editor.consumePanelEscape?.(e) || editor.searchOpen?.()) {
        if (editor.searchOpen?.()) editor.closeSearch();
      } else if (closeDepthMenu(true)) {
        e.preventDefault();
      } else if (displayFilter?.handleEscape?.()) {
        // Consumed by open Text Font Settings popover.
      } else if (layerPicker?.handleEscape?.()) {
        // Consumed by open Pick Layers popup or active Pick Layers mode.
      } else if (ruler?.handleEscape?.()) {
        // Consumed by active ruler draft or mode exit.
      } else if (docks.closeDrawers?.()) {
        e.preventDefault();
      } else clear();
      return;
    }
    if (!channel && mod && k === 'o') {
      e.preventDefault();
      openFileAction();
      return;
    }
    if (!channel && !panel && mod && e.shiftKey && !e.altKey && k === 'v') {
      const target = e.target;
      const inInput = !!target?.closest?.('input, textarea, select, [contenteditable]');
      const inCodeEdit = !!target?.closest?.('#editor .cm-content, #editor .cm-scroller') && !!editor.isEditing?.();
      if (!inInput && !inCodeEdit && openActions?.openClipboard) {
        e.preventDefault();
        openClipboardAction();
        return;
      }
    }
    if (!channel && mod && k === 'f') {
      if (e.defaultPrevented) return;
      e.preventDefault();
      if (hasSource()) findInSourceAction();
      return;
    }
    if (!channel && mod && k === 'g') {
      if (e.defaultPrevented) return;
      e.preventDefault();
      if (hasSource()) gotoLineAction();
      return;
    }
    if (mod && (k === '=' || k === '+')) {
      e.preventDefault();
      zoomCenter(1.25);
      return;
    }
    if (mod && k === '-') {
      e.preventDefault();
      zoomCenter(0.8);
      return;
    }
    if (!channel && mod && e.shiftKey && k === 'backspace') {
      e.preventDefault();
      discardChanges?.();
      return;
    }
    if (!channel && mod && k === 'enter' && editor.isEditing?.()) {
      e.preventDefault();
      el('editText').click();
      return;
    }
    if (!channel && mod && !e.altKey && !e.shiftKey && k === 'a') {
      const target = e.target;
      const preserveSelectAll = !!target?.closest?.('#editor, input, textarea, select, [contenteditable], dialog[open]');
      if (preserveSelectAll) return;
      e.preventDefault();
      el('none')?.click();
      return;
    }
    if (!channel && mod && ['s', 'e', 'q', 'b'].includes(k)) {
      e.preventDefault();
      if (k === 'b') docks.toggle(+e.shiftKey);
      else if (k === 's') el('save').click();
      else if (hasSource()) {
        docks.activate(2);
        el('editText').click();
      }
      return;
    }
    // In non-edit mode, focusing CodeMirror source view must NOT block global viewer shortcuts,
    // while keeping text selection, Ctrl+C/A/F/G, search inputs, and active editing intact.
    const target = e.target;
    const inCodeView = !!target?.closest?.('#editor .cm-content, #editor .cm-scroller');
    const inSearchOrInput = !!target?.closest?.('.cm-panel, textarea, input, select');
    const inEditable = inSearchOrInput || (inCodeView ? !!editor.isEditing?.() : (!!target?.closest?.('[contenteditable]') || !!target?.isContentEditable));
    if (mod || inEditable) return;
    if (e.altKey) {
      if (!channel && onLayerShortcut?.(e)) e.preventDefault();
      return;
    }
    if (minimal && !e.shiftKey && k === 'm') {
      e.preventDefault();
      if (!e.repeat) minimal.toggle();
    } else if (minimal?.active() && ['+', '=', '-'].includes(k)) {
      e.preventDefault();
      zoomCenter(k === '-' ? 0.8 : 1.25);
    } else if (!channel && !e.shiftKey && /^[1-6]$/.test(k)) {
      e.preventDefault();
      docks.activate(+k);
    } else if (k === 'f' && !e.shiftKey) {
      e.preventDefault();
      el('fit').click();
    } else if (k === 'g' && !e.shiftKey) {
      e.preventDefault();
      toggleGrid();
      el('overlay').focus();
    } else if (k === 'h' && !e.shiftKey) {
      e.preventDefault();
      mode.click();
      el('overlay').focus();
    } else if (k === 'k') {
      e.preventDefault();
      if (e.shiftKey) ruler?.clearAll();
      else ruler?.toggle();
      el('overlay').focus();
    } else if (k === 'enter' && !e.shiftKey && ruler?.active) {
      if (ruler.finishDraft()) e.preventDefault();
    } else if (k === '?') {
      e.preventDefault();
      openShortcuts();
    } else if (k === 'x') {
      e.preventDefault();
      if (e.shiftKey) descendDirect();
      else descendInPlace();
    } else if (k === 'b' && e.shiftKey) {
      e.preventDefault();
      ascend();
    } else if (!channel && k === 'a' && e.shiftKey) {
      e.preventDefault();
      el('all')?.click();
    } else if (!channel && onLayerShortcut?.(e)) {
      e.preventDefault();
    }
  };

  function setLanguageCode(code) {
    ui.setLanguage(code);
    if (desktop) session.saveSetting?.('language', code);
    modeLabel();
    gridLabel();
    docks.layout();
    refreshLanguage();
  }

  function dispatch(id) {
    menu.close(false);
    switch (id) {
      case 'open-file':
        openFileAction();
        return;
      case 'open-folder':
        openFolderAction();
        return;
      case 'open-manifest':
        openManifestAction();
        return;
      case 'open-url':
        openUrlAction();
        return;
      case 'open-clipboard':
        openClipboardAction();
        return;
      case 'clear-recent':
        desktopActions?.clearRecent?.();
        return;
      case 'reload':
        reloadDesign?.({ forceRefresh: desktop });
        return;
      case 'export-gds':
        desktopActions?.exportGds?.();
        return;
      case 'load-styles':
        el('styles')?.click();
        return;
      case 'run-summary':
        openSummary?.();
        return;
      case 'edit-source': {
        if (editor.active?.readonly !== false) return;
        docks.activate(2);
        editor.setEditing(!editor.isEditing?.());
        return;
      }
      case 'apply-edit':
        if (editor.isEditing?.()) editor.setEditing(false);
        return;
      case 'save-file':
        if (!el('save').disabled) el('save').click();
        return;
      case 'discard-changes':
        if (canDiscard?.()) discardChanges?.();
        return;
      case 'find-source':
        findInSourceAction();
        return;
      case 'goto-line':
        gotoLineAction();
        return;
      case 'find-layout':
        if (!hasSource() || el('find')?.disabled) return;
        docks.activate(2);
        el('find')?.click();
        return;
      case 'descend-inplace':
        if (canDescend?.()) descendInPlace();
        return;
      case 'descend-cell':
        if (canDescend?.()) descendDirect();
        return;
      case 'ascend-cell':
        if (canAscend?.()) ascend();
        return;
      case 'toggle-minimal':
        minimal?.toggle();
        return;
      case 'fit':
        el('fit')?.click();
        return;
      case 'zoom-in':
        zoomCenter(1.25);
        return;
      case 'zoom-out':
        zoomCenter(0.8);
        return;
      case 'pick-mode':
        mode.click();
        return;
      case 'layer-pick-toggle':
        layerPicker?.toggle();
        return;
      case 'depth-all':
        setDisplayDepth(null);
        return;
      case 'depth-0':
      case 'depth-1':
      case 'depth-2':
      case 'depth-3':
        setDisplayDepth(Number(id.slice(6)));
        return;
      case 'depth-custom':
        openCustomDepthDialog();
        return;
      case 'layers-all':
        el('all')?.click();
        return;
      case 'layers-none':
        el('none')?.click();
        return;
      case 'render-0':
      case 'render-1':
      case 'render-2': {
        const pref = Number(id.slice(7));
        if (setRenderPreference) setRenderPreference(pref);
        else {
          session.preference = pref;
          session.bitmap = pref === 2;
          schedule();
        }
        return;
      }
      case 'grid-show':
        toggleGrid();
        return;
      case 'axes-show':
        toggleAxes();
        return;
      case 'origin-show':
        toggleOrigin();
        return;
      case 'grid-settings':
        openGridSettings();
        return;
      case 'color-scheme':
        colorScheme?.openDialog();
        return;
      case 'cache-settings':
        if (desktop && !channel) cacheSettings?.openDialog();
        return;
      case 'connect-agent':
        if (desktop && !channel) agentBridge?.openDialog();
        return;
      case 'file-associations':
        if (desktop && !channel) openFileAssociations?.();
        return;
      case 'check-updates':
        if (desktop && !channel) checkForUpdates?.();
        return;
      case 'dim-settings':
        dimming?.openDialog();
        return;
      case 'ruler-toggle':
        ruler?.toggle();
        return;
      case 'ruler-clear':
        ruler?.clearAll();
        return;
      case 'canvas-light':
      case 'canvas-dark': {
        const next = id === 'canvas-light' ? 'light' : 'dark';
        ui.setCanvasTheme(next);
        if (desktop) session.saveSetting?.('canvasTheme', next);
        refreshCanvas();
        return;
      }
      case 'ui-light':
      case 'ui-dark':
      case 'ui-system': {
        const next = id.slice(3);
        ui.setUiTheme(next);
        if (desktop) session.saveSetting?.('uiTheme', next);
        return;
      }
      case 'lang-zh':
      case 'lang-en':
        setLanguageCode(id.slice(5));
        return;
      case 'left-dock':
        docks.toggle(0);
        return;
      case 'right-dock':
        docks.toggle(1);
        return;
      case 'panel-1':
      case 'panel-2':
      case 'panel-3':
      case 'panel-4':
      case 'panel-5':
      case 'panel-6':
        docks.activate(Number(id.slice(6)));
        return;
      case 'shortcuts':
        openShortcuts();
        return;
      case 'about':
        openAbout();
        return;
    }
  }

  return {
    setDisplayDepth,
    toggleGrid,
    syncGridDialog,
    syncDepthControl,
    syncCompactAssertions,
    modeLabel,
    gridLabel,
    dispatch
  };
}
