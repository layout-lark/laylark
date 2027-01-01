import {Completion, Surface, snapshot as rgbaSnapshot, cacheSurround, webSurfaceBudget, webMaxSurfaceSide} from './render/rgba.js';
import { panel, level } from './assertions.js';

import { el, button, explorer, logical, diagnostics, fileInputs } from './explorer.js';
import { createRenderer } from './render/index.js';
import { inventory, assemble, vectorPlacements } from './render/scene.js';
import { inspector } from './render/inspector.js';
import { resolve } from './styles/resolve.js';

import { viewport } from './shells/session.js';

function modal(message) {
  el('message').textContent = message;
  if (!el('modal').open) el('modal').showModal();
}
const decode = (b) => (typeof b === 'string' ? b : new TextDecoder('utf-8', { fatal: true }).decode(b));

import { chrome, icon, localized, node, t } from './render/chrome.js';
import { docksUI } from './render/docks.js';
import { gestures } from './render/gestures.js';
import { createMinimal } from './render/minimal.js';
import { createAgentAPI, exportPng, rejectCommand } from './render/agent-api.js';
import { openFileAssociationsDialog } from './render/file-associations.js';
import { checkForUpdates } from './render/updates.js';
import { commands } from './render/commands.js';
import { createColorScheme, loadGridPrefs } from './render/color-scheme.js';
import { createGridSettings, dbuFactor, rationalDiv, rationalRatio, formatUmCoords } from './render/grid.js';
import { applyTechLayerNames } from './render/layer-names.js';
import { createLayerEditor, shouldAllowNativeContextMenu } from './render/layer-editor.js';
import { createDimSettings, loadDimPrefs, createDimmingController } from './render/dimming.js';
import { canReuseVectors, decideAtomicMode, estimateScopeElements, fitsZoomedVectors, sameVectorScope,
  vectorLimitReason, vectorBlockBytes, vectorByteBudget } from './render/scope-mode.js';
import { createCacheSettingsController, memoryStatus, resourceLimits } from './render/cache-settings.js';
import { createEnvelopeApprovalController } from './render/envelope-approval.js';
import { revealStartup, setStartupStatus, setStartupVersion } from './startup.js';
import {
  isGdsFilename,
  validateWebOpenUrl,
  fetchWebUrlBytes,
  classifyWebUrlPayload,
  createOpenUrlController,
  createClipboardDialogController
} from './render/open-dialogs.js';
import {
  isEnvelopeText,
  parseEnvelope,
  inspectEnvelope,
  assertWasmQuotas,
  materializeEnvelope,
  fetchEnvelopeManifest,
  validatePublicHttpsUrl
} from './shells/envelope.js';
import {centerRegion, coversViewport, overlapsResident, renderedRects} from './render/residency.js';
import {
  COARSE_WEB_ELEMENT_THRESHOLD,
  tileProgress, expandedGrid, containsGrid, missingLayers, sameScope,
  createLayerFrameBuffer, createCoveragePreview, sameGrid, visibleFirst,
  formatOpenProgress,
  isMemoryLimitDiagnostic,
  formatMemoryLimitMessage,
  formatRuntimeFailureMessage,
  classifySourceOnlyState,
  describeSourceOnlyCard,
  planProgressivePasses,
  sameDesktopPathKey
} from './render/progressive.js';
import { createRulerController } from './render/ruler.js';
import { createLayerPickerController } from './render/layer-picker.js';
import {
  createDisplayFilterController,
  effectiveObjectFilter,
  needsVectorForFilter,
  renderFilterKey,
  wireObjectFilter
} from './render/display-filter.js';
import { DEFAULT_TEXT_SIZE_UM, MIN_VISIBLE_TEXT_PX } from './render/text-layout.js';
import { layerPanel, hierarchy, inspectCards } from './render/panels.js';
import {
  Recordings,
  collectLocalPages,
  createArtifactsHydrator,
  createScheduler,
  hasUnsupportedBitmapTransforms,
  isCoverageUnavailable,
  recovery,
  queryGuards,
  reports,
  converge,
  descendStep,
  ascendTo,
  occurrence
} from './render/queries.js';
export * from './render/queries.js';

export function parallelLayerJob(layerIndex, layer, pass, requestedBitmap, preference, coveredBox, wholeScope = false) {
  return {
    layerIndex,
    layer,
    bitmap: pass.coarse || requestedBitmap,
    wholeScope,
    preferVectors: !pass.coarse && preference === 1,
    previewStep: pass.coarse ? pass.step : null,
    coveredBox
  };
}

export function formatRenderProgress(coarse, multiPass, visibleHD, t, bitmap = true) {
  if (!bitmap) return t('渲染中…', 'Rendering…');
  if (coarse) return t('粗略预览…', 'Coarse preview…');
  if (visibleHD) return t('预绘周边…', 'Caching surround…');
  return multiPass ? t('高清精绘…', 'Refining…') : t('高清渲染…', 'Rendering…');
}

export function setRenderProgress(text, done=0, total=0, coarse=false, multiPass=false) {
  const pill = el('renderProgress');
  if (!pill) return;
  const indeterminate = !!text && !(total > 0);
  const pct = text && total > 0 ? Math.max(0, Math.min(100, 100 * done / total)) : 0;
  const coarsePct = coarse ? pct : text && multiPass ? 100 : 0;
  const finePct = coarse ? 0 : pct;
  pill.classList?.toggle?.('indeterminate', indeterminate);
  pill.querySelector('.render-progress-label').textContent = text;
  pill.querySelector('.coarse').style.width = coarsePct + '%';
  pill.querySelector('.fine').style.width = finePct + '%';
  pill.hidden = !text;
}

export function updateCursor(ruler, minimal, point, screenPt, dbuUm) {
  const hit = ruler.active && screenPt ? ruler.onMove(...screenPt) : null;
  if (minimal?.active()) return;
  const [x, y] = hit?.pt ?? point;
  const cursor = el('cursor'), text = formatUmCoords(x, y, dbuUm);
  if (cursor.textContent !== text) cursor.textContent = text;
}

export async function start(session, native, channel, options = {}) {
  const desktop = !!session?.desktop;
  const atomic = desktop && !!session.supportsParallelRender;
  const params = new URLSearchParams(location.search);
  const boot = desktop ? await session.start() : null;
  if (desktop && boot?.info?.version) setStartupVersion(boot.info.version);
  const panelMode = options.shellName === 'panel';
  const minimalStart = !channel && (params.get('minimal') === '1' || boot?.info?.minimal || options.minimalLocked);
  if (minimalStart) document.body.classList.add('viewer-minimal');
  let agent;
  const changed = () => agent?.changed();
  const ui = chrome(params, !!channel),
    docks = docksUI();
  if (desktop && !params.get('theme') && typeof boot?.settings?.uiTheme === 'string') {
    ui.setUiTheme(boot.settings.uiTheme);
  }
  if (desktop) document.body.classList.add('desktop');
  session.bitmap = params.get('bitmap') === '1';
  session.preference = session.bitmap ? 2 : 0;
  const overlay = el('overlay'),
    renderer = createRenderer(el('canvas'), overlay, params.get('renderer'));
  const limits=resourceLimits(desktop&&!channel&&!panelMode,!!channel||panelMode,renderer.gl);
  if (renderer.pool) renderer.pool.limit=limits.bytes;
  if (!desktop) renderer.rgbaSurfaceOptions = { budget: webSurfaceBudget, maxSide: webMaxSurfaceSide };
  const grid = createGridSettings();
  loadGridPrefs(grid, !!channel);
  renderer.gridSettings = grid;
  const dimSettings = createDimSettings();
  loadDimPrefs(dimSettings, !!channel);
  renderer.dimSettings = dimSettings;
  const dimming = createDimmingController({ settings: dimSettings, renderer, session, embedded: !!channel });
  let layerPicker = null;
  let displayFilter = null;
  let minimal = null;
  let cmd = null;
  let prevRulerActive = false;
  const ruler = createRulerController({
    stage: el('stage'),
    renderer,
    onChange: () => {
      const nowActive = !!ruler.active;
      if (nowActive) {
        layerPicker?.setActive(false);
        if (!prevRulerActive) {
          document.dispatchEvent?.(new CustomEvent('panel-popover-open', { detail: { source: el('rulerToggle') } }));
        }
      }
      prevRulerActive = nowActive;
      changed();
    },
    onVisibleChange: (v) => displayFilter?.syncFromRuler(v)
  });
  renderer.onSelectionChange = () => ruler.syncUi();
  displayFilter = createDisplayFilterController({
    container: el('displayFilter'),
    renderer,
    ruler,
    getMarksButton: () => el('marks'),
    isCompact: () => !!(channel || minimal?.active?.()),
    embedded: !!channel,
    onChange: () => changed(),
    onTextFixedSizeChange: (on) => {
      if (desktop) session.saveSetting?.('textFixedSize', on);
      if (scene?.rgbaMode) scheduleRgbaTexts(true);
    },
    onTextSettingsChange: (next, prev) => {
      if (desktop) session.saveSetting?.('textSettings', next);
      if (scene?.rgbaMode && next.defaultSizeUm !== prev?.defaultSizeUm) {
        scheduleRgbaTexts(true);
      }
    },
    onRenderFilterChange: () => {
      scheduleRgbaTexts(true);
      if (invalidateRgba()) return;
      if (scene?.coverage && !scene.rgbaMode && needsVectorForFilter(scene, renderer.objectFilter)) {
        schedule();
        return;
      }
      if (scene && !scene.rgbaMode && !scene.coverage && session.preference === 2 && !needsVectorForFilter(scene, renderer.objectFilter)) {
        schedule();
        return;
      }
      reconcileLayers();
    }
  });
  docks.onLayout(() => {
    if (!docks.visible(4)) displayFilter?.closeTextFontPopover?.();
  });
  const colorScheme = createColorScheme({ ui, renderer, embedded: !!channel });
  const envelopeApproval = createEnvelopeApprovalController({ embedded: !!channel });
  const openUrlDialog = createOpenUrlController({ embedded: !!channel });
  const clipboardDialog = createClipboardDialogController({ embedded: !!channel });
  el('backend').textContent = (desktop ? 'Desktop' : native ? 'Native' : 'Worker') + ' · ' + (renderer.gl ? 'WebGL2' : 'Canvas 2D');

  const scheduler = createScheduler(desktop || !native ? () => !!pending?.rgba && !!session.supportsRgbaStream : null);
  let version = 0,
    scene,
    input,
    entry,
    base,
    savedEntry = null,
    dirty = false,
    stopped = false;
  let activeEntry = '',
    entryList = [],
    nativeHasEntryField = true,
    baselineText = new Map(),
    workerDrafts = null,
    wasmMountHelpers = null,
    lastDraftModules = [];
  let selectionGen = 0,
    workspace = 0;
  const currentRecording = () => scene && scene.recordingId === session.recordingId;
  let editTimer,
    viewTimer,
    stale = '',
    styles = [],
    trail = [],
    drillStack = [],
    viewVersion = 0,
    modeVersion = 0,
    renderTokenSeq = 0;
  let summaryRecords = null,
    reportTab = 'manifest',
    artifactsState = 'idle',
    checkingAssertions = false;

  const { capture, action } = queryGuards(
    () => [session.recordingId, version, selectionGen, dirty, stale, trail, renderer.submission, renderer.context?.si ?? null],
    () => viewVersion
  );

  renderer.onDeselect = () => {
    selectionGen++;
    clearCues?.();
    editor.clearHighlight?.();
    el('hits').replaceChildren();
    el('actions').replaceChildren();
    inspectCards();
    ui.menu.close();
    channel?.emit('selection', null);
  };

  let lastDiagnostics = [],
    displayFailure = '',
    lastResolved = null,
    lastBaseResolved = null;
  const recordings = new Recordings();
  const layerEditor = createLayerEditor({
    ui,
    session,
    embedded: !!channel,
    getScene: () => scene,
    getResolved: () => lastResolved,
    getBaseResolved: () => lastBaseResolved,
    getEntryVis: () => layers.logicalVisibility(),
    onStyleChange: () => {
      if (scene) {
        style();
        renderer.frame();
      }
    },
    onApplyStyle: () => {
      if (scene) {
        style();
      }
    },
    onToggleByLd: (ldKey) => layers.toggleByLd(ldKey),
    onExportSaved: (saved) => {
      el('state').textContent = t('已导出样式：', 'Exported styles: ') + saved;
    }
  });
  const layers = layerPanel(
    renderer,
    () => {
      ui.menu.close();
      scheduleRgbaTexts(true);
      if (!invalidateRgba()) reconcileLayers();
    },
    {
      getShortcut: (ldKey) => layerEditor.getShortcut(ldKey),
      onContextMenu: (x, y, ctx) => layerEditor.openContextMenu(x, y, ctx)
    }
  );
  const palettes = new Map();
  let notice = '';

  session.onReduce = () => {
    el('actual').textContent = t('已降载 (Reduce)', 'Reduce');
    banner(stale || t('已降载 (Reduce) · 减少查询结果并重试', 'Reduce · retrying with fewer results'));
  };

  function banner(text, kind = '') {
    const b = el('banner');
    b.hidden = !text;
    b.textContent = text;
    if (text && kind) b.dataset.kind = kind;
    else delete b.dataset.kind;
  }

  const recordingKeyOf = (s = scene) =>
    s ? `${s.recordingId ?? ''}:${s.generation ?? ''}:${s.revision ?? ''}` : null;

  function syncArtifactsStatus() {
    const cue = el('artifactsStatus');
    if (!cue) return;
    const show = !!(scene && (artifactsState === 'loading' || artifactsState === 'error'));
    cue.hidden = !show;
    cue.dataset.state = artifactsState;
    if (!show) {
      cue.textContent = '';
      cue.title = '';
      cue.onclick = null;
      cue.style.cursor = '';
      return;
    }
    if (artifactsState === 'loading') {
      cue.textContent = t('证据/清单准备中…', 'Preparing evidence…');
      cue.title = t(
        '画布、点击溯源与运行检查已就绪；完整清单、证据与摘要正在后台准备。',
        'Canvas, click provenance, and Run Check are ready; full manifest, evidence, and summary are preparing in background.'
      );
      cue.onclick = null;
      cue.style.cursor = '';
    } else {
      cue.textContent = t('摘要待重试', 'Summary unavailable · Retry');
      cue.title = t(
        '后台清单/证据加载未完成，点击此处或运行检查重试。',
        'Background manifest/evidence hydration did not finish; click here or run check to retry.'
      );
      cue.onclick = () => artifactsHydrator.retry();
      cue.style.cursor = 'pointer';
    }
  }

  const artifactsHydrator = createArtifactsHydrator({
    scheduler,
    hydrate: (snap, step) => session.hydrateArtifacts(snap, step),
    getRecordingKey: () => recordingKeyOf(scene),
    onStateChange: (nextState) => {
      artifactsState = nextState;
      syncArtifactsStatus();
      if (el('summaryModal')?.open) syncSummaryModal(true);
      syncDesktopChrome?.();
    },
    onHydrated: (snap) => {
      lastDiagnostics = diagnostics(snap.report);
      if (!stale && !dirty) {
        editor.diagnostics(snap.status.diagnostics?.length ? snap.status.diagnostics : lastDiagnostics);
      }
      summaryRecords = reports(snap, scene.revision);
      if (!assertionReport && !checkingAssertions && !stale && !scene?.readonlyGds) {
        checks.clear('');
      }
    }
  });

  function syncTextSampledCue(truncated = !!renderer.textsTruncated) {
    const cue = el('textSampledCue');
    if (!cue) return;
    const show = !!(truncated && scene);
    cue.hidden = !show;
    if (show) {
      cue.textContent = t('文字已抽样显示，放大查看全部', 'Texts sampled — zoom in for all');
      cue.title = t(
        '当前视口文字较多已抽样显示，放大查看全部（点击拾取不受限制）',
        'Texts are sampled for display; zoom in to see all (click picking remains exact)'
      );
    } else {
      cue.textContent = '';
      cue.title = '';
    }
  }
  renderer.onTextTruncateChange = (truncated) => syncTextSampledCue(truncated);

  let rgbaTextSeq = 0;
  let rgbaTextTimer = null;
  let rgbaTextScopeKey = '';
  let rgbaTextPromise = null;
  function computeRgbaTextScopeKey() {
    if (!scene?.rgbaMode || !currentRecording() || !renderer.res) return '';
    const effFilter = effectiveObjectFilter(scene, renderer.objectFilter);
    if (!effFilter.text) return '';
    const shownTextLayers = [];
    for (let li = 0; li < scene.layers.length; li++) {
      const ts = renderer.textStyle(li);
      if (ts.visible) shownTextLayers.push([li, ts.size ?? null, ts.unit ?? 'px']);
    }
    if (!shownTextLayers.length) return '';
    return JSON.stringify([
      session.recordingId,
      scene.generation,
      renderer.root ?? null,
      renderer.maxDepth ?? null,
      renderFilterKey(effFilter),
      !!renderer.fixedTextSize,
      renderer.textSettings?.defaultSizeUm ?? DEFAULT_TEXT_SIZE_UM,
      shownTextLayers
    ]);
  }
  function clearRgbaTexts() {
    rgbaTextSeq++;
    clearTimeout(rgbaTextTimer);
    rgbaTextTimer = null;
    rgbaTextScopeKey = '';
    rgbaTextPromise = null;
    renderer.setRgbaTexts(null, false, '');
    if (!scene) {
      syncTextSampledCue(false);
    } else if (scene.rgbaMode && renderer.textsTruncated) {
      renderer.textsTruncated = false;
      syncTextSampledCue(false);
    }
  }
  function fetchRgbaTexts() {
    rgbaTextTimer = null;
    if (!(desktop || !native) || typeof session.viewportTexts !== 'function') return null;
    const scopeKey = computeRgbaTextScopeKey();
    if (!scopeKey) {
      clearRgbaTexts();
      return null;
    }
    if (scopeKey !== rgbaTextScopeKey) {
      rgbaTextScopeKey = scopeKey;
      renderer.setRgbaTexts(null, false, '');
    }
    const textLayers = [];
    const fixedPxLayers = [];
    const layerDefaultHeightDbu = [];
    const umPerDbu = dbuFactor(scene.dbuUm);
    const defaultUm = renderer.textSettings?.defaultSizeUm ?? DEFAULT_TEXT_SIZE_UM;
    const defaultTextHeightDbu = umPerDbu ? defaultUm / umPerDbu : defaultUm;
    for (let li = 0; li < scene.layers.length; li++) {
      const ts = renderer.textStyle(li);
      if (ts.visible) {
        const ld = scene.layers[li].ld;
        textLayers.push(ld);
        if (Number.isFinite(ts.size) && ts.size > 0) {
          if (ts.unit === 'um') {
            layerDefaultHeightDbu.push([ld, umPerDbu ? ts.size / umPerDbu : ts.size]);
          } else {
            fixedPxLayers.push(ld);
          }
        }
      }
    }
    if (!textLayers.length) {
      clearRgbaTexts();
      return null;
    }
    const W = overlay.clientWidth || 800;
    const H = overlay.clientHeight || 600;
    const area = renderer.viewArea(W, H);
    const padX = (area[2] - area[0]) * 0.15;
    const padY = (area[3] - area[1]) * 0.15;
    const win = [
      Math.floor(area[0] - padX),
      Math.floor(area[1] - padY),
      Math.ceil(area[2] + padX),
      Math.ceil(area[3] + padY)
    ].map(String);
    const effFilter = effectiveObjectFilter(scene, renderer.objectFilter);
    const scale = renderer.view?.s > 0 ? renderer.view.s : 1;
    const minHeightDbu = renderer.fixedTextSize ? null : MIN_VISIBLE_TEXT_PX / scale;
    const req = {
      root: renderer.root == null ? null : scene.structs[renderer.root].node,
      maxDepth: renderer.maxDepth ?? null,
      window: win,
      layers: textLayers,
      objectFilter: wireObjectFilter(effFilter),
      limit: 2000,
      minHeightDbu,
      defaultTextHeightDbu,
      fixedPxLayers,
      layerDefaultHeightDbu
    };
    const mySeq = ++rgbaTextSeq;
    const snapScene = scene;
    const p = Promise.resolve()
      .then(() => session.viewportTexts(req))
      .then((reply) => {
        if (
          mySeq !== rgbaTextSeq ||
          scene !== snapScene ||
          !scene?.rgbaMode ||
          !currentRecording() ||
          computeRgbaTextScopeKey() !== scopeKey
        ) return;
        renderer.setRgbaTexts(reply?.items ?? [], !!reply?.truncated, scopeKey);
      })
      .catch(() => {
        if (mySeq === rgbaTextSeq) {
          renderer.setRgbaTexts(null, false, '');
        }
      })
      .finally(() => {
        if (rgbaTextPromise === p) rgbaTextPromise = null;
      });
    rgbaTextPromise = p;
    return p;
  }
  function scheduleRgbaTexts(immediate = false) {
    if (!(desktop || !native) || typeof session.viewportTexts !== 'function') return;
    clearTimeout(rgbaTextTimer);
    rgbaTextTimer = null;
    const nextKey = computeRgbaTextScopeKey();
    if (!nextKey) {
      clearRgbaTexts();
      return;
    }
    if (nextKey !== rgbaTextScopeKey) {
      rgbaTextSeq++;
      rgbaTextScopeKey = nextKey;
      rgbaTextPromise = null;
      renderer.setRgbaTexts(null, false, '');
    }
    rgbaTextTimer = setTimeout(fetchRgbaTexts, immediate ? 0 : 80);
  }

  function handleError(e) {
    channel?.emit('error', e.message);
    el('state').textContent = e.message;
    if (e?.diagnostic?.memory_limit || e?.memory_limit) banner(e.message, 'memory-limit');
    else if (recovery(e) !== e.message) banner(recovery(e));
    if (e.status === 409 && e.message.startsWith('save')) return conflict().catch((err) => modal(err.message));
  }

  function run(fn) {
    return scheduler.exclusive(fn).catch(handleError);
  }

  const editor = explorer(
    (m) => {
      selectionGen++;
      checks.setStale(true);
      if (scene) {
        renderer.select(null);
        renderer.highlightSources(null);
      }
      el('actions').replaceChildren();
      el('hits').replaceChildren();
      inspectCards();
      ui.menu.close();
      dirty = true;
      cancelPending();
      if (native) {
        version++;
        el('state').textContent = t('入口未保存', 'Unsaved entry');
        syncDesktopChrome?.();
        return;
      }
      input.files[m.path] = m.text;
      version++;
      clearTimeout(editTimer);
      editTimer = setTimeout(reload, 200);
    },
    docks,
    native,
    ui.isDarkUi()
  );

  ui.onUiTheme((isDark) => editor.setTheme(isDark));

  const checks = panel(renderer, (loc, mark) => {
    if (dirty || stale) return;
    if (scene && (renderer.lineHl || (!channel && renderer.sel))) {
      cancelSearch(true);
      editor.setFindStatus('');
      if (!channel && renderer.sel) {
        selectionGen++;
        clearCues();
        el('hits').replaceChildren();
        el('actions').replaceChildren();
        inspectCards();
        renderer.setFocus({ sel: null, lineHl: null });
      } else {
        renderer.setFocus({ lineHl: null });
      }
    }
    if (!channel) docks.activate(2);
    editor.jump(loc, { focus: false });
    if (!mark) return;
    trail = [];
    drillStack = [];
    renderer.submission = null;
    renderer.setRoot(null, true, null);
    const [x, y, X, Y] = mark.box;
    const desiredScale = 0.72 * Math.min(overlay.clientWidth / Math.max(1, X - x), overlay.clientHeight / Math.max(1, Y - y));
    renderer.view = {
      cx: (x + X) / 2,
      cy: (y + Y) / 2,
      s: renderer.clampScale(desiredScale)
    };
    renderer.frame();
    crumbs();
    schedule();
  });

  let assertionReport = null, replacing = false;
  async function runAssertions({ root, level: value } = {}) {
    if (root !== undefined && !scene?.ids.includes(root)) throw Error('Unknown top');
    return check(root, value === undefined ? undefined : String(value));
  }

  async function check(root, value) {
    if (!scene || el('check').disabled || !currentRecording()) throw Error('No current recording');
    const rev = version;
    assertionReport = null;
    checkingAssertions = true;
    // Never await low-priority hydration inside `scheduler.exclusive` (deadlock hazard):
    // backend `/check` already holds full recording evidence, and first-frame `SnapshotMeta`
    // has already initialized `effective_dbu_um` and `logical_roots`. If a prior hydration
    // failed, re-queue it non-blockingly so it resumes after exclusive check completes.
    if (artifactsState === 'error') artifactsHydrator.retry();
    checks.clear(t('正在检查…', 'Checking…'));
    try {
      const report = await session.check(root, value === undefined ? undefined : level(value));
      const status = native && (await session.status());
      if (status && (status.stale || status.generation !== scene.generation)) throw Error('Recording changed');
      if (rev !== version) throw Error('Recording changed');
      checks.show(report);
      assertionReport = report;
      changed();
      channel?.emit('check', report);
      return report;
    } catch (e) {
      checks.clear(e.message);
      throw e;
    } finally {
      checkingAssertions = false;
    }
  }
  el('check').onclick = () => run(() => check(el('tops').value || undefined, el('level').value));

  function resolveStyles(targetScene) {
    const autoPreset = layerEditor.getPreset();
    const medium = ui.canvasTheme();
    const baseRes = resolve({
      scene: targetScene,
      files: styles,
      medium,
      autoPreset
    });
    const userFile = layerEditor.userStyleFile(targetScene, baseRes);
    const res = userFile
      ? resolve({
          scene: targetScene,
          files: [...styles, userFile],
          medium,
          autoPreset
        })
      : baseRes;
    return {baseRes, res, autoPreset};
  }

  function style(targetScene = scene) {
    if (!targetScene) return;
    const {baseRes, res, autoPreset} = resolveStyles(targetScene);
    lastBaseResolved = baseRes;
    lastResolved = res;
    renderer.setStyles(res);
    const translucentLabel = t('默认 · 半透明', 'Default · Translucent');
    const stippleLabel = t('默认 · 传统花纹', 'Default · Classic Stipple');
    const defaultLabel = autoPreset === 'stipple' ? stippleLabel : translucentLabel;
    const name = styles[0]?.name ?? defaultLabel;
    const list = el('styleChoice');
    if (styles.length) palettes.set(name, styles);
    list.replaceChildren(
      new Option(translucentLabel, ''),
      new Option(stippleLabel, '__auto:stipple'),
      ...[...palettes.keys()].map((k) => new Option(k, k))
    );
    list.value = styles.length ? name : autoPreset === 'stipple' ? '__auto:stipple' : '';
    layers.display(res, styles.length ? styles[0].level + ' · ' + name : defaultLabel);
    if (el('exportStyles')) el('exportStyles').disabled = false;
    scheduleRgbaTexts(true);
    if (!invalidateRgba()) reconcileLayers();
  }

  function listStyles() {
    return Array.from(el('styleChoice').options, o => ({
      name: o.value === '' ? 'translucent' : o.value === '__auto:stipple' ? 'stipple' : o.value,
      label: o.text, selected: o.selected
    }));
  }

  function setStyle(name) {
    const val = name === 'translucent' ? '' : name === 'stipple' ? '__auto:stipple' : name;
    if (val && val !== '__auto:stipple' && !palettes.has(val)) throw Error('Unknown style');
    const wasExternal = styles.length > 0;
    if (val === '') {
      layerEditor.setPreset('translucent');
      styles = [];
    } else if (val === '__auto:stipple') {
      layerEditor.setPreset('stipple');
      styles = [];
    } else {
      styles = palettes.get(val) ?? [];
    }
    if (wasExternal || styles.length > 0) {
      layerPicker?.closePopup();
      layers.reset({ keepSearch: true });
    }
    if (scene) {
      style();
    }
  }
  el('styleChoice').onchange = e => setStyle(e.target.value);
  el('toStyles').onclick = () => docks.activate(4);

  function jumpToTrailStep(path, index) {
    if (!path.length || !currentRecording() || dirty || stale || scene?.readonlyGds) return;
    const step = path.at(-1);
    const snapRec = session.recordingId;
    const snapVer = version;
    const snapSel = selectionGen;
    const snapRoot = renderer.root;
    const snapSub = renderer.submission;
    const snapCtx = renderer.context?.si ?? null;
    const live = () =>
      session.recordingId === snapRec &&
      version === snapVer &&
      selectionGen === snapSel &&
      !dirty &&
      !stale &&
      trail === path &&
      renderer.root === snapRoot &&
      renderer.submission === snapSub &&
      (renderer.context?.si ?? null) === snapCtx &&
      !renderer.sel &&
      !renderer.lineHl;
    scheduler
      .step(1, () =>
        live()
          ? session.query(
              'source',
              { node: step.owner, ordinal: step.element, path: path.slice(0, -1), root: index, tier: 'default' },
              live
            )
          : undefined
      )
      .then((src) => {
        if (!live() || !src || src.status === 'unavailable') return;
        const loc = src.trace?.[0]?.source ?? src.definition;
        if (loc) editor.jump(loc, { focus: false });
      })
      .catch(() => {});
  }

  function visit(index, path) {
    if (!scene) return;
    const targetNode = path.at(-1)?.child ?? scene.roots[index];
    if (!path.length && scene.roots.length === 1) {
      clear();
      trail = [];
      drillStack = [];
      renderer.submission = null;
      renderer.setRoot(null, false, null);
      crumbs();
      schedule();
      docks.closeDrawers?.();
      return;
    }
    if (!canScopeDirect(targetNode)) return;
    clear();
    trail = path;
    drillStack = [];
    renderer.submission = index;
    renderer.setRoot(targetNode, false, null);
    crumbs();
    schedule();
    jumpToTrailStep(path, index);
    docks.closeDrawers?.();
  }

  function canScopeInPlace() {
    if (!scene) return false;
    if (!native || !scene.coverage) return true;
    banner(
      t(
        '本机位图覆盖仅支持顶层原地查看，请按 Shift+X 直接进入子单元或切回矢量模式。',
        'Native coverage is limited to the submitted roots for in-place descend. Press Shift+X to open the child directly or switch to Vectors.'
      )
    );
    return false;
  }

  function hasRgbaStream() {
    return (desktop || !native) && !!session.supportsRgbaStream && !!renderer.ringTexture;
  }
  function scopedRgba(target) {
    return hasRgbaStream() && !renderer.context && canExpand(target);
  }
  function canScopeDirect(targetNode = null) {
    if (!scene) return false;
    if (native && targetNode != null && scene.structs[targetNode]?.refsOnDisk && !scopedRgba(scene)) {
      banner(
        t(
          '该单元引用索引在磁盘上，暂不支持直接进入；请在顶层缩放或选择具体子单元进入。',
          'This cell keeps references on disk and cannot be opened directly; zoom in at the top level or descend into a child cell.'
        )
      );
      return false;
    }
    return true;
  }

  function hierarchyNames() {
    if (!scene) return [];
    const roots = renderer.submission == null ? scene.roots : [scene.roots[renderer.submission]];
    return [roots.map(id => scene.structs[id].name).join(' · '), ...trail.map(step => scene.structs[step.child].name)];
  }

  function crumbs() {
    minimal?.crumbs(hierarchyNames(), !!renderer.context, trail.length > 0 || renderer.root != null);
    el('crumb').replaceChildren();
    if (!scene) return;
    renderer.drilled = trail.length > 0 || !!renderer.context;
    checks.label();
    scene.roots.forEach((root, i) => {
      const id = scene.ids[i];
      const b = button(el('crumb'), scene.structs[root].name + ' · ' + id, () => {
        visit(i, []);
      });
      b.classList.toggle('active', i === renderer.submission);
    });
    trail.forEach((r, i) =>
      button(el('crumb'), '› ' + scene.structs[r.child].name, () => {
        if (i + 1 < trail.length) ascend(i + 1);
      })
    );
    if (renderer.context) {
      const badge = node('span', '', 'crumb-badge');
      badge.id = 'inplaceBadge';
      localized(badge, '原地', 'In-place');
      el('crumb').append(badge);
    }
  }

  function navState() {
    return {
      trail,
      stack: drillStack,
      root: renderer.root,
      submission: renderer.submission,
      context: renderer.context,
      view: renderer.view
    };
  }

  function applyNav(nextNav) {
    if (!nextNav) return;
    clear();
    trail = nextNav.trail;
    drillStack = nextNav.stack;
    renderer.submission = nextNav.submission;
    renderer.setRoot(nextNav.root, !nextNav.fit, nextNav.context);
    if (nextNav.restoreView) {
      renderer.view = { ...nextNav.restoreView };
      renderer.frame();
    }
    crumbs();
    schedule();
    jumpToTrailStep(trail, renderer.submission ?? 0);
  }

  function descendInPlace(stepOverride = null, subOverride = null) {
    if (!scene || !canScopeInPlace()) return;
    const step = stepOverride ?? renderer.sel?.path?.[trail.length];
    if (!step) return;
    const sub = subOverride ?? renderer.sel?.root ?? renderer.submission;
    const next = descendStep(navState(), scene.structs, step, sub, 'inplace');
    if (!next) {
      if (scene.structs[step.owner]?.refsOnDisk) {
        banner(
          t(
            '该引用位于磁盘索引大单元内，不支持原地进入；请按 Shift+X 直接进入子单元',
            'Disk-indexed placement cannot descend in place; press Shift+X to open child directly'
          )
        );
      }
      return;
    }
    applyNav(next);
  }

  function descendDirect() {
    if (!scene) return;
    const step = renderer.sel?.path?.[trail.length];
    if (!step) return;
    if (!canScopeDirect(step.child)) return;
    const sub = renderer.sel?.root ?? renderer.submission;
    applyNav(descendStep(navState(), scene.structs, step, sub, 'direct'));
  }

  function ascend(targetDepth = null) {
    if (!scene) return;
    if (targetDepth == null) {
      if (trail.length === 0 && renderer.root == null && !renderer.context) return;
      targetDepth = trail.length > 0 ? trail.length - 1 : -1;
    }
    const nextNav = ascendTo(navState(), targetDepth, scene.roots);
    if (!nextNav) return;
    if (
      (nextNav.trail.length === 0 && nextNav.context == null && scene.roots.length === 1) ||
      (native && nextNav.root != null && scene.structs[nextNav.root]?.refsOnDisk && !scopedRgba(scene))
    ) {
      nextNav.trail = [];
      nextNav.stack = [];
      nextNav.root = null;
      nextNav.submission = null;
      nextNav.context = null;
      if (!nextNav.restoreView) nextNav.fit = true;
    }
    applyNav(nextNav);
  }

  function syncSummaryModal(force = false) {
    if (!force && !el('summaryModal')?.open) return;
    const showTab = (id) => {
      if (!summaryRecords) return;
      reportTab = id;
      for (const key of ['manifest', 'evidence']) el(key).classList.toggle('active', key === id);
      el('record').textContent = JSON.stringify(summaryRecords[id], null, 2);
    };
    if (!summaryRecords) {
      for (const id of ['manifest', 'evidence']) {
        el(id).disabled = true;
        el(id).classList.remove('active');
        el(id).onclick = null;
      }
      el('record').textContent =
        artifactsState === 'loading'
          ? t(
              '正在后台准备运行摘要（Manifest / Evidence）… 完成后将自动显示。',
              'Preparing Run Summary (Manifest / Evidence) in background… It will appear automatically when ready.'
            )
          : t('当前没有可查看的运行摘要。', 'No recording summary available yet.');
      return;
    }
    for (const id of ['manifest', 'evidence']) {
      el(id).disabled = false;
      el(id).onclick = () => showTab(id);
    }
    showTab(reportTab);
  }

  function openSummary() {
    if (artifactsState === 'error') artifactsHydrator.retry();
    if (!summaryRecords && artifactsState !== 'loading') {
      modal(t('当前没有可查看的运行摘要。', 'No recording summary available yet.'));
      return;
    }
    syncSummaryModal(true);
    el('summaryModal').showModal();
  }

  function bitmapUnavailableMessage(err, targetScene) {
    const msg = err?.message ?? '';
    const unsupported =
      /transformed/i.test(msg) || (!/instance count/i.test(msg) && hasUnsupportedBitmapTransforms(targetScene));
    return unsupported
      ? t(
          '当前设计含缩放或非正交旋转实例，暂不支持位图覆盖，已保持矢量渲染',
          'This design uses scaled or non-orthogonal instance transforms; bitmap coverage is unavailable, staying on vectors'
        )
      : t(
          '当前设计超出位图覆盖限制，已保持矢量渲染',
          'Bitmap coverage is unavailable for this design; staying on vectors'
        );
  }

  function resetGeometry(target) {
    Object.assign(target, cloneSceneShell(target), {coverage:false, vectorBytes:0, vectorLayout:[], vectorLayers:[], hasVectorContent:false});
  }

  function setRenderPreference(pref,engine=null) {
    cacheSettings.syncMode(engine ?? ['auto','vectors','direct'][pref]);
    cancelPending();
    modeVersion++;
    session.preference = pref;
    session.bitmap = pref === 2;
    if (!atomic && native && pref === 2 && (renderer.root != null || renderer.context)) {
      clear();
      trail = [];
      drillStack = [];
      renderer.submission = null;
      renderer.setRoot(null);
      crumbs();
      notice = t(
        '本机位图覆盖已返回全部顶层',
        'Native coverage requires the submitted roots. Returning to the top level.'
      );
      banner(notice);
    }
    if (currentRecording()) schedule();
  }

  function cloneSceneShell(baseScene) {
    // Pure coverage never writes structure-local geometry.
    return { ...baseScene, simplified:false, rgbaMode:false, centerDone:false, rgbaSummary:null, tiles: [], tileLayers: [], regions: null, slots: null, geometryKey: null,
      incomplete:false, deferred:null, streamingCoarse:false, backdrop:null, completedTiles:null, partialGroups:null, replaced:null, renderedRects:null,
      vectorScopeComplete: false, vectorReusable: false, vectorScope: null, vectorRefs: null, structs: baseScene.inventoryStructs };
  }

  let pending = null, wakeDraw = null, activeDraw = null, presented = null, sessionGrid = null;

  // Cache the transform walk across passes and gestures for this inventory.
  const bitmapSupport = new WeakMap();
  function canExpand(scene) {
    const inventory = scene.inventoryStructs ?? scene.structs;
    if (!bitmapSupport.has(inventory))
      bitmapSupport.set(inventory, !hasUnsupportedBitmapTransforms({...scene, displayRoot:null}));
    return bitmapSupport.get(inventory);
  }
  const instanceWarning = () => t('当前范围实例数超出矢量上限，部分图形已省略，请放大查看或减少可见图层',
    'Visible instances exceed the vector limit; some shapes are omitted. Zoom in or show fewer layers.');
  // A reused vector scene can encounter the traversal cap on a later pan.
  renderer.onVectorTruncate = () => {
    if (pending || !scene || scene !== renderer.scene || !atomic) return;
    banner(instanceWarning());
    const canScoped = scopedRgba(scene);
    if (renderer.context || (!canScoped && (renderer.root != null || renderer.maxDepth != null)) || !canExpand(scene)) return;
    const st = scopeStats(scene);
    st.instanceOverflow = true;
    if (canScoped) st.vectorOverflow = true;
    if (!renderer.dragging && !viewTimer) draw(cloneSceneShell(scene),version,viewVersion,true).catch(handleError);
  };
  let pointerDown = false;
  if (desktop) {
    overlay.addEventListener('pointerdown',()=>{ pointerDown = true; },true);
    const released = () => {
      pointerDown = false;
      queueMicrotask(()=>pending?.preview?.refresh());
    };
    window.addEventListener('pointerup',released,true);
    window.addEventListener('pointercancel',released,true);
    const recoverPointer = () => {
      if (!pointerDown && !renderer.dragging) return;
      released();
      cancel();
    };
    window.addEventListener('blur',recoverPointer);
    window.addEventListener('contextmenu',recoverPointer,true);
    window.addEventListener('pointermove',e=>{ if (e.pointerType !== 'touch' && e.buttons === 0) recoverPointer(); },true);
    document.addEventListener('visibilitychange',recoverPointer);
    overlay.addEventListener('lostpointercapture',released,true);
  }

  // Track the whole transaction, including retries and any subset scheduled by finally.
  function draw(...args) {
    presented = null;
    const task = renderTransaction(...args);
    activeDraw = task;
    const done = () => {
      if (activeDraw === task) activeDraw = null;
      changed();
    };
    task.then(done, done);
    return task;
  }

  function completed(id, view) {
    presented = { scene, id, view, version };
  }

  // Call outside scheduler.exclusive. Preemptible draws need the scheduler's RPC lane.
  async function awaitPresented() {
    const startScene = scene, id = viewVersion, rev = version, view = liveView();
    if (!startScene || !currentRecording() || renderer.dragging || stale || dirty) throw Error('No current view');
    const expected = scope(scene);
    if (viewTimer) {
      clearTimeout(viewTimer);
      flushView(id);
    }
    while (activeDraw && id === viewVersion && rev === version) await activeDraw;
    // A fallback changes mode within this view. User mode edits also change viewVersion.
    expected.mode = modeVersion;
    const now = liveView();
    if (pending || viewTimer || renderer.dragging || dirty || stale || !currentRecording() ||
        scene?.inventoryStructs !== startScene.inventoryStructs || renderer.scene !== scene ||
        id !== viewVersion || rev !== version || presented?.scene !== scene ||
        presented.id !== id || presented.version !== rev || !sameScope(expected, scope(scene)) ||
        !sameScope(scene.frameKey, expected) || scene.coarse || scene.displayRoot !== renderer.root ||
        !view.width || !view.height || renderer.cv.clientWidth !== view.width || renderer.cv.clientHeight !== view.height ||
        Object.keys(view).some(k => view[k] !== now[k] || view[k] !== presented.view[k]))
      throw Error('Display cancelled, stale or unavailable');
    if (scene.rgbaMode) {
      if (!scene.centerDone || scene.incomplete) throw Error('Incomplete RGBA center');
      if ((desktop || !native) && typeof session.viewportTexts === 'function') {
        while (id === viewVersion && rev === version && (rgbaTextTimer || rgbaTextPromise)) {
          if (rgbaTextTimer) {
            clearTimeout(rgbaTextTimer);
            rgbaTextTimer = null;
            fetchRgbaTexts();
          }
          if (rgbaTextPromise) await rgbaTextPromise;
        }
        if (id !== viewVersion || rev !== version || renderer.scene !== scene || !scene.rgbaMode) {
          throw Error('Display cancelled, stale or unavailable');
        }
      }
      return scene;
    }
    if (scene.layers.some((_, i) => isLayerShown(i) && !['ready', 'ready-empty'].includes(scene.slots?.[i]?.status)))
      throw Error('Incomplete display for visible layers');
    return scene;
  }

  function scope(next) {
    return {
      recordingId: session.recordingId, revision: session.stamp.revision,
      generation: next.generation, mode: modeVersion, root: renderer.root,
      ...(atomic ? {maxDepth: renderer.maxDepth, threshold: cacheSettings.current().vectorAutoThreshold}
        : !native ? {maxDepth: renderer.maxDepth} : {}),
      submission: renderer.submission, context: renderer.context
        ? renderer.context.path.map(p => `${p.si}/${p.ri ?? ''}:${p.i ?? 0},${p.j ?? 0}`).join('>') : ''
    };
  }
  function liveView() {
    return { ...renderer.view, dpr: devicePixelRatio || 1, width: overlay.clientWidth, height: overlay.clientHeight };
  }
  function isLayerShown(li) {
    const entries = renderer.res?.layers?.[li]?.entries;
    return !entries || entries.some(ei => !renderer.res.entries[ei]?.disabled && renderer.entryVis[ei]);
  }
  // The inventory is immutable across frame replacements. Camera and in-place
  // context changes never invalidate the expanded count or an overflow decision.
  let lastScope;
  function scopeStats(target, shown = isLayerShown) {
    const key = scope(target);
    const visible = target.layers.map((_, i) => +shown(i)).join('');
    if (lastScope?.inventory !== target.inventoryStructs || lastScope.visible !== visible ||
        !sameVectorScope(lastScope.key, key)) {
      const roots = key.root == null ? target.roots : [key.root];
      const estimate = estimateScopeElements({...target, structs:target.inventoryStructs}, roots, key.maxDepth, shown, key.threshold);
      lastScope = { inventory: target.inventoryStructs, key, visible, estimate, vectorOverflow: false };
    }
    if (session.preference===0 && session.supportsRgbaStream && key.maxDepth==null &&
        lastScope.estimate.overLimit && !lastScope.estimate.hasDiskRefs && !lastScope.vectorOverflow) {
      const area=renderer.viewArea(overlay.clientWidth,overlay.clientHeight);
      if (area && lastScope.camera!==area.join()) {
        lastScope.camera=area.join();
        lastScope.smallView=fitsZoomedVectors({...target,structs:target.inventoryStructs},
          key.root==null?target.roots:[key.root],area,shown,key.threshold);
      }
    }
    return lastScope;
  }
  function atomicMode(target, stats, threshold = stats.key.threshold, preference = session.preference) {
    const scoped=scopedRgba(target);
    if (scoped && !stats.bitmapUnavailable && target.structs[renderer.root]?.refsOnDisk) return 'coverage';
    if (preference===0 && stats.smallView && !stats.vectorOverflow && threshold===stats.key.threshold)
      return 'vectors';
    return decideAtomicMode({ preference, estimate: stats.estimate, threshold,
      maxDepth: scoped ? null : renderer.maxDepth, localRoot: scoped ? null : renderer.root, inPlaceContext: renderer.context,
      unsupportedBitmap: stats.bitmapUnavailable || !canExpand(target),
      vectorOverflow: stats.vectorOverflow && threshold === stats.key.threshold });
  }
  function scopeReadout(threshold, preference = 0) {
    if (!scene || !atomic) return '';
    const stats = scopeStats(scene);
    const {count, hasDiskRefs} = stats.estimate;
    const size = count.toLocaleString(), limit = threshold.toLocaleString();
    const reason = stats.vectorOverflow && threshold === stats.key.threshold
      ? t('超出矢量预算', 'vector budget exceeded') : hasDiskRefs ? t('含磁盘引用', 'disk references') : '';
    const mode = atomicMode(scene, stats, threshold, preference) === 'vectors'
      ? t('纯矢量', 'Pure vectors') : t('纯位图', 'Pure bitmap');
    return t('当前范围：约 ' + size + ' 个图形', 'Current scope ≈ ' + size + ' elements') +
      (count <= threshold ? ' ≤ ' : ' > ') + limit + (reason ? ' · ' + reason : '') + ' → ' + mode;
  }
  function previewScene(next, snapshot) {
    const {backdrop,completedTiles} = snapshot;
    return {...next, ...snapshot, tiles:[], renderedRects:panelMode ? null : completedTiles,
      regions:null, coverage:true, structs:backdrop?.structs ?? next.inventoryStructs,
      hasVectorContent:!!backdrop?.hasVectorContent};
  }

  let styleRevision=0, stopSurround, installingRgba=false;
  function stopBackground() {
    stopSurround?.();
    stopSurround=null;
  }
  function invalidateRgba() {
    if (installingRgba || !(scene?.rgbaMode || pending?.rgba)) return false;
    styleRevision++;
    if (currentRecording()) schedule();
    return true;
  }
  renderer.onRgbaRestore = () => {
    if (scene?.rgbaMode || pending?.rgba) {
      if (scene) scene.centerDone=false;
      schedule();
    }
  };

  async function renderRgbaFrame(next,rev,id,key,view,step,preemptible,res,visibility,stats) {
    const ring=renderer.ringTexture();
    const settings=cacheSettings.current();
    const engineMode=!desktop ? 'direct' : settings.engineMode==='vectors'?'auto':settings.engineMode ?? 'auto', precisionPx=settings.precisionPx ?? 254;
    const root=key.root == null ? null : next.structs[key.root].node, maxDepth=key.maxDepth ?? null;
    const effFilter = effectiveObjectFilter(next, renderer.objectFilter);
    const filterKey = renderFilterKey(effFilter);
    const snapshot=rgbaSnapshot(next,res,visibility,styleRevision,0,null,effFilter,maxDepth,{drawTextOrigins:false});
    const frameKey = snapshot.cellFrames
      ? [snapshot.cellFrames.cellStroke, snapshot.cellFrames.extStroke, snapshot.cellFrames.visibleLayers.length]
      : null;
    const signature=JSON.stringify([key.generation,key.recordingId,styleRevision,view.s,view.dpr,
      view.width,view.height,root,maxDepth,engineMode,precisionPx,snapshot.background,filterKey,frameKey]);
    const reuse=ring.surface?.key===signature && ring.surface.relative(view).every(n=>Math.abs(n)<2**30);
    const bg=snapshot.background.join(',');
    const centerBytes=4*Math.max(1,Math.round(view.width*view.dpr))*Math.max(1,Math.round(view.height*view.dpr));
    const keep=ring.surface?.recordingId===key.recordingId && ring.surface?.root===key.root &&
      ring.surface?.bg===bg && ring.surface?.filterKey===filterKey && ring.surface?.maxDepth===maxDepth &&
      ring.available()>=Math.min(ring.limit,centerBytes);
    const surface=reuse ? ring.surface : new Surface(view,ring.max,signature,keep ? ring.available() : ring.limit,ring.maxSide);
    Object.assign(surface,{bg,recordingId:key.recordingId,root:key.root,filterKey,maxDepth});
    const buffered=[];
    if (reuse) ring.clear(surface.move(view));
    else ring.install(surface,keep);
    const request={...surface.request(),...snapshot,engineMode,precisionPx,root,maxDepth,generation:String(key.generation),attempt:1};
    const job=pending={next,mode:'coverage',rgba:true,renderToken:key.renderToken,replacement:!preemptible};
    const current=()=>pending===job && !job.cancelled && rev===version && id===viewVersion &&
      next.recordingId===session.recordingId && sameScope(key,scope(next)) && !renderer.gl.isContextLost();
    let showProgress=false, retry, fraction=0, activeArea=0, base=0;
    const progress=()=>{
      if (!current() || !showProgress) return;
      const total=surface.cw*surface.ch;
      const missing=surface.done.missing(surface.center).reduce((n,[x,y,r,t])=>n+(r-x)*(t-y),0);
      const done=retry ? activeArea-retry.missing().reduce((n,[x,y,r,t])=>n+(r-x)*(t-y),0) : total-missing-base;
      // Mailbox band order can differ from worker completion order.
      const estimate=activeArea*Math.min(.99,fraction);
      setRenderProgress(t('渲染中…','Rendering…'),base+Math.max(done,estimate),total);
    };
    const timer=setTimeout(()=>{ showProgress=true; progress(); },200);
    job.stopProgress=()=>{ clearTimeout(timer); if (pending===job) setRenderProgress(''); };
    const degraded=new Set();
    let summary;
    const preserve=renderer.scene?.layers===next.layers && !!renderer.res;
    resetGeometry(next);
    Object.assign(next,{coverage:true,rgbaMode:true,displayRoot:key.root,submission:key.submission,contextKey:key.context,
      revision:key.revision,frameKey:key,coarse:false,centerDone:false,tileView:null});
    const preview=()=>{
      if (job.previewFrame) return;
      job.previewFrame=requestAnimationFrame(()=>{
        job.previewFrame=null;
        if (!current() || renderer.rubber) return;
        renderer.frame();
      });
    };
    try {
      installingRgba=true;
      try {
        renderer.setScene(next,true,{incremental:preserve});
        scene=next;
        ruler.syncUi();
        displayFilter.syncUi();
        cmd?.syncCompactAssertions?.();
        if (!preserve) {
          if (next.resetLayers) {
            layerPicker?.closePopup();
            layers.reset();
          }
          renderer.setRoot(key.root,true,null);
          style();
        }
        if (computeRgbaTextScopeKey() !== rgbaTextScopeKey) clearRgbaTexts();
      } finally { installingRgba=false; }
      crumbs();
      // Session tickets still use the legacy view control. The RGBA stream
      // and the query lane share its fixed anchor and device-grid ratio.
      const wire=viewport(surface.cw,surface.ch,...surface.anchorDbu,1,view.dpr);
      wire.grid.dbu_per_pixel={num:String(surface.dbuPerPx[0]),den:surface.dbuPerPx[1]};
      wire.grid.offset=[0,1].map(i=>-surface.center[i]-Math.floor([surface.cw,surface.ch][i]/2));
      const wireKey=key.recordingId+':'+JSON.stringify(wire);
      await scheduler.step(1,async()=>{ if (current() && sessionGrid!==wireKey) {sessionGrid=null; await session.view(wire); sessionGrid=wireKey;} });
      if (!current()) return;
      for (const rect of surface.done.missing(surface.center)) {
        job.renderToken=++renderTokenSeq;
        const begin=buffered.length;
        retry=null; fraction=0;
        activeArea=(rect[2]-rect[0])*(rect[3]-rect[1]);
        base=surface.cw*surface.ch-surface.done.missing(surface.center).reduce((n,[x,y,r,t])=>n+(r-x)*(t-y),0);
        summary=await step(()=>current() && session.renderRgba({...request,stage:'center',rectRelPx:rect,token:job.renderToken},patch=>{
          if (!current()) return;
          if (patch.kind==='restart') {
            // Keep the last frame stable until this entire replacement is ready.
            buffered.length=begin;
            surface.done.invalidate(rect);
            retry=new Completion(rect); fraction=0; progress();
            return;
          }
          if (patch.progressTotal) fraction=Math.max(fraction,patch.progressDone/patch.progressTotal);
          if (patch.kind==='progress') { progress(); return; }
          if (retry) {
            if (patch.kind==='final') buffered.push(patch);
          } else {
            ring.upload(patch.rect,patch.data);
            preview();
          }
          if (patch.kind==='final') (retry ?? surface.done).finish(patch.rect);
          progress();
        }));
        if (!current()) return;
        if (summary.cancelled) throw Error('RGBA render cancelled');
        if (summary.unsupported) {
          if (stats) stats.bitmapUnavailable=true;
          job.stopProgress();
          pending=null;
          notice=bitmapUnavailableMessage(null,next);
          resetGeometry(next);
          if (renderer.scene===next && renderer.res) renderer.stylesChanged();
          return renderTransaction(next,rev,id,preemptible,null,true);
        }
        if (retry) {
          if (retry.missing().length) throw Error('Incomplete RGBA retry');
          for (const patch of buffered.splice(begin)) ring.upload(patch.rect,patch.data);
          surface.done.finish(rect);
        }
        for (const layer of summary.degradedLayers) degraded.add(layer.join('/'));
      }
      if (!current()) return;
      if (surface.done.missing(surface.center).length) throw Error('Incomplete RGBA center');
      if (native && (await step(()=>session.status())).generation!==key.generation) throw Error('Stale RGBA recording');
      if (!current()) return;
      ring.releaseBackdrop();
      next.centerDone=true;
      next.incomplete=degraded.size>0;
      next.rgbaSummary=summary ?? scene?.rgbaSummary;
      renderer.frame();
      scheduleRgbaTexts(true);
      completed(id,view);
      crumbs();
      el('actual').dataset.preview=String(next.incomplete);
      el('state').textContent='r'+session.stamp.revision+' · v'+session.stamp.view+' · RGBA';
      updateRenderReadout();
      banner(stale || (degraded.size ? t('渲染不完整，已省略图层 ','Incomplete render, omitted layers ')+[...degraded].join(', ') : notice));
      notice='';
      publishStatus();
      if (degraded.size) surface.done.reset();
      else if (surface.done.missing().length) {
        stopSurround=cacheSurround(session,surface,request,()=>++renderTokenSeq,
          patch=>ring.upload(patch.rect,patch.data),handleError);
      }
    } finally {
      job.stopProgress();
      if (pending===job) pending=null;
    }
  }

  function cancelPending({keepPreview = false} = {}) {
    stopBackground();
    if (!pending || pending.cancelled) return;
    pending.cancelled = true;
    pending.stopProgress?.();
    const {next,preview,renderToken} = pending;
    if (!pending.aborted) session.cancelRender?.(renderToken);
    if (pending.rgba) return;
    const snapshot = keepPreview && preview && scene?.layers === next.layers && scene.coverage &&
      sameScope(scene.frameKey,next.frameKey) && sameScope(next.frameKey,scope(next)) && preview.freeze();
    if (snapshot) {
      const fine = next.unified && !snapshot.coarse;
      const slots = createLayerFrameBuffer(next.layers.length,'tiles');
      if (fine) for (const li of pending.active) {
        slots.setLayer(li,{begin:{target:'tiles',step:1},blocks:snapshot.tileLayers[li] ?? []});
      }
      scene = {...previewScene(next,snapshot), incomplete:true, coarse:!fine, slots:slots.snapshot()};
      renderer.freezeCoverage(scene);
    } else {
      preview?.close();
      renderer.pool?.cancel(renderToken);
    }
    setRenderProgress('');
  }
  function canReuseCoverage() {
    if (!scene?.slots || scene.rgbaMode || renderer.maxDepth > 0 || !scene.coverage || scene.coarse ||
        needsVectorForFilter(scene, renderer.objectFilter) || !sameScope(scene.frameKey,scope(scene))) return false;
    const halo = Math.max(3, ...renderer.res.passes.map(p =>
      (p.width - 1) * Math.max(1, Math.round(devicePixelRatio || 1))));
    // A missing center layer can be filled by reconcileLayers without
    // invalidating the other resident slots. It stays grey until then.
    if (scene.incomplete) return !missingLayers(scene.slots,isLayerShown).length &&
      coversViewport(scene,liveView(),halo,isLayerShown);
    if (containsGrid(scene.tileView,liveView(),halo) && missingLayers(scene.slots,isLayerShown).length)
      return true;
    return scene.regions ? coversViewport(scene,liveView(),halo,isLayerShown)
      : containsGrid(scene.tileView,liveView(),halo);
  }
  function reconcileLayers() {
    if (!scene?.slots || !currentRecording() || renderer.dragging || viewTimer ||
        !sameScope(scene.frameKey, scope(scene))) return;
    if (pending) {
      if (atomic && !pending.cancelled && !pending.replacement &&
          pending.mode !== atomicMode(scene,scopeStats(scene))) {
        cancelPending();
        schedule();
      }
      return;
    }
    if (atomic) {
      updateRenderReadout();
      const mode = atomicMode(scene, scopeStats(scene));
      if ((mode === 'coverage') !== scene.coverage) {
        draw(cloneSceneShell(scene), version, viewVersion, true).catch(handleError);
        return;
      }
    }
    const missing = missingLayers(scene.slots, isLayerShown);
    // Recenter if the new layer is missing under a panned viewport.
    const outside = scene.tileView.center && !containsGrid(scene.tileView,liveView(),0);
    if ((scene.incomplete || outside) && !canReuseCoverage()) draw(cloneSceneShell(scene),version,viewVersion,true).catch(handleError);
    else if (missing.length) draw(cloneSceneShell(scene), version, viewVersion, true, missing).catch(handleError);
  }
  function schedule() {
    ui.menu.close();
    cancelSearch?.();
    const id = ++viewVersion;
    cancelPending({keepPreview:true});
    pruneCues?.();
    clearTimeout(viewTimer);
    viewTimer = setTimeout(() => flushView(id), 150);
    if (scene?.rgbaMode) scheduleRgbaTexts(false);
    changed();
  }

  function flushView(id) {
    viewTimer = null;
    if (renderer.dragging) return;
    if (renderer.interacting) renderer.frame();
    if (wakeDraw) {
      wakeDraw();
      wakeDraw = null;
      return;
    }
    if (id !== viewVersion || !currentRecording() || pending?.replacement) return;
    const key = scope(scene);
    if (scene.vectorScopeComplete && atomic && (scopeStats(scene).instanceOverflow ||
        atomicMode(scene,scopeStats(scene))==='coverage')) {
      draw(cloneSceneShell(scene),version,id,true).catch(handleError);
      return;
    }
    const hasReusableVectors = !!(scene.vectorScopeComplete || scene.vectorReusable);
    const reusable = canReuseVectors(scene, key, isLayerShown);
    if (!reusable && hasReusableVectors && sameVectorScope(scene.vectorScope, key)) {
      // A visibility edit may have landed during the gesture debounce.
      Object.assign(scene.frameKey, key);
      reconcileLayers();
      return;
    }
    if (reusable || canReuseCoverage()) {
      // In-place navigation changes the active occurrence, not the displayed roots.
      if (hasReusableVectors) Object.assign(scene.frameKey, key);
      completed(id, liveView());
      reconcileLayers();
      publishStatus();
      return;
    }
    draw(cloneSceneShell(scene), version, id, true).catch(handleError);
  }

  async function renderTransaction(next, rev, id, preemptible = false, subset = null, retried = false) {
    // An interrupted replacement remains owned by converge(). Wait for the
    // gesture to settle instead of starting another RPC on every move.
    if (!preemptible && (renderer.dragging || viewTimer)) {
      await new Promise(resolve => { wakeDraw = resolve; });
      if (rev !== version || id !== viewVersion) return;
    }
    const step = (fn) => (preemptible ? scheduler.step(2, fn) : fn());
    const renderToken = ++renderTokenSeq;
    const key = { ...scope(next), renderToken };
    const currentView = liveView();
    const { dpr, s } = currentView;
    const root = renderer.root, ctx = renderer.context;
    const localRoot = native && renderer.root != null ? renderer.root : null;
    const canSkipHidden = scene?.layers === next.layers && !!renderer.res;
    const rgbaAllowed = hasRgbaStream() && !ctx && canExpand(next);
    const previewStyle = (atomic || rgbaAllowed) && !canSkipHidden ? resolveStyles(next).res : null;
    const initialVisibility = previewStyle && layers.visibility(previewStyle, next, next.resetLayers);
    const shown = canSkipHidden ? isLayerShown : li => !previewStyle ||
      previewStyle.layers[li].entries.some(i => initialVisibility[i]);
    const stats = atomic && scopeStats(next, shown);
    const mode = atomic && atomicMode(next, stats);
    stopBackground();
    const webEstimate = !atomic && !native && !retried && rgbaAllowed && session.preference === 0
      ? estimateScopeElements(next, root != null ? [root] : next.roots, renderer.maxDepth, shown, limits.threshold)
      : null;
    const webRgba = !atomic && !native && !retried && rgbaAllowed &&
      (session.preference === 2 || (session.preference === 0 && !!webEstimate && webEstimate.count > limits.threshold));
    if (rgbaAllowed && (atomic ? mode === 'coverage' : webRgba)) {
      return renderRgbaFrame(next,rev,id,key,currentView,step,preemptible,
        previewStyle ?? renderer.res,initialVisibility ?? renderer.entryVis,stats);
    }
    const filterNeedsVectors = needsVectorForFilter(next, renderer.objectFilter);
    const whole = mode === 'vectors' || (atomic && filterNeedsVectors);
    const byteLimit = desktop ? options.vectorByteBudget ?? vectorByteBudget(cacheSettings.current().memoryLimitMb) : null;
    // Subset fetches only fill missing slots. The earlier packets were discarded at commit.
    let vectorBytes = whole && subset ? scene.vectorBytes ?? 0 : 0;
    const vectorBytesLeft = whole ? () => byteLimit - vectorBytes : undefined;
    const byteOverflow = () => Object.assign(Error('Vector byte budget exceeded'),
      {code:'VECTOR_LIMIT', reason:'vector_bytes'});
    function fitsBudget(blocks) {
      if (!whole) return true;
      for (const block of blocks) {
        vectorBytes += vectorBlockBytes(block);
        if (vectorBytes > byteLimit) return false;
      }
      return true;
    }
    const localPages = localRoot != null || (atomic && native && renderer.maxDepth != null);
    const localViewArea = !whole && localRoot != null
      ? renderer.viewArea(overlay.clientWidth, overlay.clientHeight) : null;
    const preference = whole || renderer.maxDepth > 0 || filterNeedsVectors || (!atomic && retried) ? 1 : session.preference;
    const constrainedEstimate = !desktop && preference === 0 && !retried && !ctx && localRoot == null
      ? (root == null && renderer.maxDepth == null && webEstimate
          ? webEstimate
          : estimateScopeElements(next, next.roots, null, shown, limits.threshold))
      : null;
    const constrainedBitmap = !!constrainedEstimate && constrainedEstimate.count > limits.threshold && canExpand(next);
    const requestedBitmap = filterNeedsVectors ? false : (atomic ? mode === 'coverage' : constrainedBitmap || preference === 2 && !ctx && localRoot == null);
    const isReduceError = (err) => /\b(?:Reduce|Capacity)\b/i.test(err?.message ?? '') || err?.status === 503;
    const isBitmapRejected = (err) =>
      isCoverageUnavailable(err) || /\b(?:Unsupported|Unavailable)\b/i.test(err?.message ?? '');
    if (subset && requestedBitmap !== !!scene?.coverage) subset = null;
    const same = scene?.layers === next.layers && sameScope(scene.frameKey,key);
    const active = subset ?? next.layers.map((_,li)=>li).filter(shown);
    const previous = same && (!atomic || scene.coverage === requestedBitmap) && scene.tileView;
    const overlap = previous && overlapsResident(scene,currentView);
    const usable = overlap && previous.dpr === dpr && s/previous.s >= 0.5 && s/previous.s <= 2;
    const completeVectors = new Set(subset ? scene.completeVectors : []);
    const plannedActive = active.length;
    let unsupported;
    const unsupportedBitmap = () => (unsupported ??= !canExpand(next));
    const estimatedElements = !whole && !usable && !subset && !desktop && !next.refsOnDisk && requestedBitmap && (plannedActive >= 4 || (next.hasInventory && next.layers.length >= 4))
      ? (constrainedEstimate && root == null
          ? constrainedEstimate.count
          : estimateScopeElements(
              next.inventoryStructs ? { ...next, structs: next.inventoryStructs } : next,
              root != null ? [root] : next.roots,
              null,
              shown,
              COARSE_WEB_ELEMENT_THRESHOLD
            ).count)
      : null;
    let passes = whole || usable || subset ? [{step:1,coarse:false}] : planProgressivePasses({
      requestedBitmap,
      activeLayers: plannedActive,
      totalLayers: next.layers.length,
      hasInventory: !!next.hasInventory,
      refsOnDisk: !!next.refsOnDisk,
      localRoot,
      desktop,
      preference,
      unsupportedBitmap: desktop && unsupportedBitmap(),
      estimatedElements
    });
    const aligned = desktop && (next.readonlyGds || previous?.center) ? previous : null;
    const useParallel = atomic && !localPages && plannedActive >= 1;
    const surround = limits.surround && useParallel && requestedBitmap && !panelMode && renderer.maxDepth == null &&
      !(desktop && unsupportedBitmap());
    if (surround && !subset && !usable) passes = [{step:4,coarse:true},{step:1,coarse:false}];
    next.unified = surround;
    const grid = subset ? scene.tileView : expandedGrid(currentView,passes[0].step,renderer.pool,aligned,surround,options.outerLimit);
    const center = grid.center ?? [0,0,grid.w,grid.h];
    const covered = surround ? [0,0,grid.w,grid.h] : center;
    key.grid = grid;
    const [wireX,wireY]=grid.anchor??[grid.cx,grid.cy];
    const view = viewport(grid.w,grid.h,wireX,wireY,1/(grid.s*grid.dpr),grid.dpr);
    if (grid.offset) view.grid.offset=grid.offset;
    next.displayRoot = root;
    next.submission = key.submission;
    next.contextKey = key.context;
    next.tileView = grid;
    next.frameKey = key;
    // A cancelled refinement can leave a complete tile preview on this exact grid.
    // Seed only active preview slots so hidden skipped layers remain 'missing' for later step-1 fetch.
    const retryPreview = !subset && previous && scene.coarse && !scene.incomplete && !passes[0].coarse &&
      sameGrid(previous, grid);
    const activeSet = retryPreview ? new Set(active) : null;
    const seedSlots = subset ? scene.slots
      : retryPreview
        ? scene.slots.map((slot, li) => (activeSet.has(li) && slot?.status === 'preview' ? slot : null))
        : null;
    let vectorRefs = whole && subset ? scene.vectorRefs : null;
    let diskOverflow = false;
    let buffer = createLayerFrameBuffer(next.layers.length, atomic && requestedBitmap ? 'tiles' : 'vectors', seedSlots);
    pending?.stopProgress?.();
    const job = pending = { next, active, mode, renderToken, replacement: !preemptible, cancelled: false };
    const isCurrent = () => pending === job && !job.cancelled && rev === version && id === viewVersion &&
      next.recordingId === session.recordingId && sameScope(key,scope(next));
    const validGeneration = async () => {
      if (!isCurrent()) return false;
      if (!native) return true;
      const status = await step(() => isCurrent() ? session.status() : null);
      return status?.generation === key.generation && isCurrent();
    };
    const stage = (li,set,coarse=false) => {
      if(set.simplified) next.simplified=true;
      buffer.setLayer(li,set,coarse);
      if (!job.preview) renderer.pool?.stage(set,renderToken);
    };
    const commitFrame = (target,coarse) => {
      target.coarse = coarse;
      target.slots = buffer.snapshot();
      target.coverage = atomic ? requestedBitmap : target.slots.some(slot => slot.set.begin.target === 'tiles');
      target.revision = key.revision;
      const preserve = renderer.scene?.layers === target.layers && !!renderer.res;
      const sets = buffer.snapshotSets();
      target.completeVectors=new Set(completeVectors);
      const allShownVectorsReady = !coarse && !target.coverage && !target.simplified &&
        target.slots.every((slot, li) => ['ready','ready-empty'].includes(slot.status) ||
          (slot.status === 'missing' && !shown(li)));
      target.vectorScopeComplete = whole && allShownVectorsReady;
      target.vectorReusable = target.vectorScopeComplete || (!native && allShownVectorsReady);
      target.vectorScope = target.vectorScopeComplete ? stats.key : (target.vectorReusable ? key : null);
      const previous = subset ? scene : null;
      if (!previous?.hasVectorContent && sets.some(set => set.blocks.length && set.begin.target !== 'tiles')) {
        target.structs = target.inventoryStructs.map(s => s && { ...s, layers: [], texts: [], _byLayer: null });
      }
      assemble(target,sets,previous,whole && useParallel);
      target.vectorBytes = vectorBytes;
      target.vectorRefs = vectorRefs;
      if (vectorRefs?.size) {
        if (target.structs === target.inventoryStructs) target.structs = target.structs.slice();
        for (const [node, refs] of vectorRefs) target.structs[node] = {...target.structs[node], refs};
      }
      target.regions = target.coverage && !panelMode ? new Map([['0,0',centerRegion(target)]]) : null;
      for (const [li,slot] of target.slots.entries()) {
        if (slot.set.begin.target !== 'tiles' && slot.set.blocks.length) {
          target.slots[li] = { ...slot, set: { begin: slot.set.begin, blocks: [] } };
        }
      }
      // If the compact-block cap stopped the fine ring, keep its coarse
      // backdrop and only clear rectangles complete on every visible layer.
      if (!coarse && surround && sets.some(set=>set.areas) && scene?.coarse && sameGrid(scene.tileView,grid)) {
        target.backdrop = scene;
        target.completedTiles = renderedRects(target,shown,true);
      }
      renderer.vectorByteLimit = byteLimit;
      renderer.setScene(target,true,{incremental:preserve});
      renderer.stats.render = timings;
      scene = target;
      ruler.syncUi();
      displayFilter.syncUi();
      cmd?.syncCompactAssertions?.();
      if (!preserve && next.resetLayers) {
        layerPicker?.closePopup();
        layers.reset();
      }
      job.preview?.close(true);
      job.preview = null;
      if (!preserve) {
        renderer.setRoot(root,true,ctx);
        style();
      }
      if (coarse) {
        el('actual').dataset.preview = 'true';
        updateRenderReadout();
      }
    };
    const abortBatch = () => {
      job.preview?.close();
      if (!job.aborted) session.cancelRender?.(renderToken);
      job.aborted = true;
      buffer = null;
      vectorRefs = null;
    };
    // A rejected bitmap and an oversized vector frame must never retry each other.
    const canFallBack = () => (!filterNeedsVectors || scopedRgba(next)) && !retried && whole &&
      (!localPages || scopedRgba(next)) && !ctx && (renderer.maxDepth == null || scopedRgba(next)) &&
      (session.preference === 0 || session.preference === 1) && canExpand(next);
    function retry() {
      job.stopProgress();
      job.preview?.close();
      renderer.pool?.cancel(renderToken);
      buffer = null;
      vectorRefs = null;
      const target = next === scene ? {...next} : next;
      resetGeometry(target);
      return draw(target, rev, id, preemptible, null, true);
    }
    function retryBitmap(reason = 'backend_reduce') {
      stats.vectorOverflow = true;
      notice = reason === 'instance_limit'
        ? t('展开实例数超出矢量上限，已自动切换为纯位图模式', 'Expanded instances exceed the vector limit; switched to pure bitmap.')
        : reason === 'disk_refs'
        ? t('磁盘引用超出矢量上限，已自动切换为纯位图模式', 'Disk references exceed the vector limit; switched to pure bitmap.')
        : reason === 'texture_size'
          ? t('矢量几何规模超出 GPU 纹理上限，已自动切换为纯位图模式', 'Vector geometry exceeded the GPU MAX_TEXTURE_SIZE limit; switched to pure bitmap.')
          : reason === 'vector_bytes' || reason === 'gpu_bytes'
            ? t('矢量几何数据超出前端内存上限，已自动切换为纯位图模式', 'Vector geometry exceeded the frontend memory budget; switched to pure bitmap.')
            : t('矢量内存预算不足，已自动切换为纯位图模式', 'Vector memory budget exceeded; switched to pure bitmap.');
      return retry();
    }
    function vectorLimit(reason) {
      abortBatch();
      if (canFallBack()) return retryBitmap(reason);
      resetGeometry(next);
      notice = '';
      const message = filterNeedsVectors
        ? t('当前显示过滤需要矢量模式，但设计超出矢量预算，请减少可见图层或重置显示过滤',
            'Active display filters require vector mode, which exceeded the vector budget. Show fewer layers or reset display filters.')
        : reason === 'texture_size'
        ? t('矢量几何规模超出 GPU 纹理上限，请减少可见图层', 'Vector geometry exceeded GPU MAX_TEXTURE_SIZE. Show fewer layers.')
        : t('矢量几何数据超出前端内存上限，请减少可见图层', 'Vector geometry exceeded the frontend memory budget. Show fewer layers.');
      banner(message);
      throw Error(message);
    }
    const vectorBlocker = () => vectorLimitReason(stats, next.inventoryStructs,
      new Set(next.layers.flatMap(({ld},li)=>shown(li) ? [String(ld)] : [])));
    const startedAt = performance.now();
    const timings = {firstPartialMs:null,coarseMs:null,maxBatchWaitMs:0,chunks:0,totalBytes:0};
    let progress, progressFrame, showProgress = false;
    const showCue = () => {
      progressFrame = null;
      if (!isCurrent() || !showProgress || !plannedActive) return;
      if (!progress) return setRenderProgress(t('渲染中…', 'Rendering…'));
      const {coarse} = progress;
      const outer = job.visibleHD && progress.outerTotal > 0;
      const done = outer ? progress.outerDone : progress.centerDone;
      const total = outer ? progress.outerTotal : progress.centerTotal;
      const multi = passes.length > 1;
      setRenderProgress(formatRenderProgress(coarse,multi,outer,t,requestedBitmap),done,total,coarse,multi);
    };
    const progressTimer = setTimeout(() => {
      showProgress = true;
      showCue();
    }, 200);
    const updateCue = () => {
      if (showProgress && progressFrame == null) progressFrame = requestAnimationFrame(showCue);
    };
    job.stopProgress = () => {
      clearTimeout(progressTimer);
      showProgress = false;
      if (progressFrame != null) cancelAnimationFrame(progressFrame);
      if (pending === job) setRenderProgress('');
    };
    let finished = false;
    try {
      const blocker = whole && !localPages && vectorBlocker();
      if (blocker && canFallBack()) return retryBitmap(blocker);
      if (blocker && !ctx && (stats.bitmapUnavailable || unsupportedBitmap())) {
        throw Error(t('位图覆盖不可用且超出矢量上限，请减少可见图层',
          'Bitmap coverage unavailable and vector limit exceeded. Show fewer layers.'));
      }
      if (blocker) notice = instanceWarning();
      const viewOk = await step(async () => {
        if (!isCurrent()) return false;
        if (whole && subset && sessionGrid === grid) return true;
        // A cancelled foreground request may already have moved the wire
        // viewport. Never prefetch an old frame against a different grid.
        sessionGrid = null;
        await session.view(view);
        sessionGrid = grid;
        return isCurrent();
      });
      if (!viewOk) return;
      if (whole && !localPages && stats.estimate.hasDiskRefs) {
        const loaded = await vectorPlacements(next, active, vectorRefs, (node, offset) =>
          step(() => isCurrent() && session.nodeRefs(node, offset, 500, next.inventoryStatus)));
        if (!isCurrent()) return;
        if (loaded) vectorRefs = loaded;
        else if (canFallBack()) return retryBitmap('disk_refs');
        else diskOverflow = true;
      }
      const projectable = overlap && (scene.coverage || scene.hasVectorContent);
      let outerBytes = 0;
      const outerLimit = Math.min(options.outerLimit ?? 256*1024*1024, renderer.pool?.limit ?? Infinity);
      function beginPreview(coarse) {
        if (whole || renderer.maxDepth != null || job.preview) return;
        const base = scene?.coverage && !scene.incomplete && sameGrid(scene?.tileView,grid) && sameScope(scene.frameKey,key) ? scene : null;
        const backdrop = base ?? (projectable && !(retried && scene.hasVectorContent) ? scene : null);
        job.preview = createCoveragePreview({
          base, backdrop, current:isCurrent, restore:() => renderer.frame(),
          release:() => renderer.pool?.cancel(renderToken),
          center:covered, focus:center, unified:surround, coarse,
          paused:()=>pointerDown || renderer.dragging,
          contextLost:()=>renderer.gl?.isContextLost(),
          upload:renderer.pool && ((blocks,area,outer)=>{
            timings.chunks += renderer.pool.chunks(blocks).length;
            return renderer.pool.stage({begin:{target:'tiles'},blocks},renderToken,outer);
          }),
          active:() => active.filter(li => renderer.scene?.layers === next.layers ? isLayerShown(li) :
            shown(li)),
          paint(tileLayers,partialGroups,completedTiles,backdrop,replaced,approximate) {
            const preview = previewScene(next,{tileLayers,partialGroups,completedTiles,backdrop,replaced,streamingCoarse:coarse});
            const res = renderer.scene?.layers === next.layers ? renderer.res : previewStyle;
            renderer.previewCoverage(preview, res, renderToken);
            if (surround && !coarse && !job.visibleHD && coversViewport({...preview,coarse:false},currentView,3,shown)) {
              job.visibleHD = true;
              updateCue();
              el('actual').dataset.preview = String(approximate);
              updateRenderReadout();
            }
          }
        });
      }

      try {
        for (const pass of passes) {
          let completedActive = 0;
          const passStart = performance.now();
          progress = tileProgress(covered,plannedActive,!pass.coarse && surround ? center : null);
          progress.coarse = pass.coarse;
          updateCue();
          const complete = li => {
            completedActive++;
            progress.finish(li);
            updateCue();
          };
          const commitCoarse = async () => {
            if (!pass.coarse || (!surround && !buffer.hasContent()) || completedActive !== plannedActive ||
                buffer.filledCount() !== plannedActive) return;
            if (!(await validGeneration()) || !isCurrent()) return false;
            if (native && (root != null || ctx)) return;
            commitFrame(cloneSceneShell(next),true);
            timings.coarseMs = performance.now() - passStart;
          };

          if (useParallel) {
            beginPreview(pass.coarse);
            const res = renderer.scene?.layers === next.layers ? renderer.res : previewStyle;
            const visibility = res === renderer.res ? renderer.entryVis : initialVisibility;
            const passJobs = visibleFirst(active, res.entries, visibility).map(li =>
              parallelLayerJob(li, next.layers[li].ld, pass, requestedBitmap, preference, covered.map(String), whole)
            );
            if (surround) for (const job of passJobs) job.focusBox = center.map(String);
            let sawCancelled = false;
            let fatalError = null;
            let passActive = true;
            try {
              await step(async () => {
                if (!passActive || !isCurrent()) return;
                const batchResult = await session.renderLayersParallel(passJobs, {
                  renderToken, vectorBytesLeft,
                  current: () => passActive && !fatalError && isCurrent(),
                  onTile: job.preview?.wantsTiles?.() ? ({layerIndex,attempt,area,blocks,step}) => {
                    if (!passActive || !isCurrent() || fatalError) return false;
                    progress.tile(layerIndex,attempt,area);
                    updateCue();
                    timings.firstPartialMs ??= performance.now() - startedAt;
                    const [x,y,r,t] = area;
                    if (surround && (x>=center[2] || y>=center[3] || r<=center[0] || t<=center[1])) {
                      outerBytes += blocks.reduce((n,b)=>n+56+(b.data?.byteLength ?? 0),0);
                      if (outerBytes>outerLimit) return false;
                    }
                    job.preview?.stagePartial(layerIndex,attempt,area,blocks,step);
                  } : undefined,
                  onLayer: (ev) => {
                    if (!passActive || !isCurrent() || fatalError) return;
                    if (ev.status === 'cancelled') {
                      job.preview?.close();
                      sawCancelled = true;
                      return;
                    }
                    const li = ev.layerIndex;
                    if (ev.status === 'ready') {
                      if ((ev.set.begin.target === 'tiles') !== requestedBitmap) {
                        fatalError = Error(whole ? 'Reduce' : 'Expected bitmap coverage');
                        abortBatch();
                        return;
                      }
                      if (!fitsBudget(ev.set.blocks)) {
                        fatalError = byteOverflow();
                        abortBatch();
                        return;
                      }
                      stage(li,ev.set,pass.coarse);
                      job.preview?.stage(li,ev.set);
                      complete(li);
                      return;
                    }
                    if (ev.status === 'reduce' || ev.status === 'unsupported') job.preview?.stage(li,null);
                    if (ev.status === 'unsupported') {
                      if (requestedBitmap && next.hasInventory && !unsupportedBitmap()) {
                        buffer.reduce(li,false,ev.reason || 'Unsupported');
                        complete(li);
                        return;
                      }
                      if (pass.coarse && !requestedBitmap) {
                        complete(li);
                        return;
                      }
                      fatalError = Error('Unsupported');
                      abortBatch();
                      return;
                    }
                    if (ev.status === 'reduce') {
                      if (pass.coarse && !requestedBitmap) {
                        complete(li);
                        return;
                      }
                      if (canFallBack() || (requestedBitmap && (!next.hasInventory || unsupportedBitmap()))) {
                        fatalError = Error('Reduce');
                        abortBatch();
                        return;
                      }
                      buffer.reduce(li);
                      complete(li);
                      return;
                    }
                    const err = ev.error ?? Error('Layer render error');
                    if (isReduceError(err) && canFallBack()) {
                      fatalError = err;
                      abortBatch();
                      return;
                    }
                    if (pass.coarse && !requestedBitmap) {
                      complete(li);
                      return;
                    }
                    const allowBitmapFallback =
                      requestedBitmap &&
                      isBitmapRejected(err) &&
                      (!native || !next.hasInventory || unsupportedBitmap() || !isReduceError(err));
                    if (allowBitmapFallback) {
                      fatalError = err;
                      abortBatch();
                      return;
                    }
                    if (native && next.hasInventory && isReduceError(err)) {
                      buffer.reduce(li);
                      complete(li);
                      return;
                    }
                    fatalError = err;
                    abortBatch();
                  }
                });
                timings.maxBatchWaitMs = Math.max(timings.maxBatchWaitMs,batchResult?.stats?.maxBatchWaitMs ?? 0);
                timings.totalBytes += batchResult?.stats?.totalBytes ?? 0;
                if (batchResult?.cancelled) sawCancelled = true;
                if (!pass.coarse) for (const i of batchResult?.stats?.completeVectors ?? []) {
                  completeVectors.add(passJobs[i].layerIndex);
                }
              });
            } catch (err) {
              // Cancellation of the native invocation must not mask the original limit.
              throw fatalError ?? err;
            } finally {
              passActive = false;
            }
            if (fatalError) throw fatalError;
            if (sawCancelled || !isCurrent()) return;
            await job.preview?.drain();
            if (!isCurrent()) return;
            if (completedActive !== plannedActive) throw Error('Incomplete parallel render batch');
            if (await commitCoarse() === false) return;
            if (pass.coarse && job.preview) {
              job.preview.close();
              job.preview = null;
            }
            continue;
          }

          for (const li of active) {
            const { ld } = next.layers[li];
            if (!isCurrent()) return;
            if (localPages) {
              const roots = localRoot ?? next.roots;
              const options = whole ? {maxDepth: ctx ? null : renderer.maxDepth, maxPages: 4096} : {};
              let { pages, incomplete, overflow } = collectLocalPages(next, roots, String(ld), localViewArea, options);
              if (whole && overflow && localRoot != null && (ctx || renderer.maxDepth == null)) {
                const area = renderer.viewArea(overlay.clientWidth, overlay.clientHeight);
                pages = collectLocalPages(next, localRoot, String(ld), area).pages;
              }
              const blocks = [];
              let aborted = false;
              let reduced = false;
              for (const [nodeId, pageIdx] of pages) {
                if (!isCurrent()) return;
                let pageSet;
                try {
                  pageSet = await step(async () => {
                    if (!isCurrent()) return null;
                    return session.displayPage(ld, view.device_box, nodeId, pageIdx, { renderToken, vectorBytesLeft });
                  });
                } catch (e) {
                  if (e?.cancelled || !isCurrent()) return;
                  if (isReduceError(e)) {
                    if (canFallBack()) throw e;
                    reduced = true;
                    break;
                  }
                  throw e;
                }
                if (!pageSet || !isCurrent()) {
                  aborted = true;
                  break;
                }
                if (!fitsBudget(pageSet.blocks)) return vectorLimit('vector_bytes');
                blocks.push(...pageSet.blocks);
              }
              if (aborted) return;
              if ((incomplete || overflow || reduced) && canFallBack()) {
                return retryBitmap(incomplete ? 'disk_refs' : 'backend_reduce');
              }
              // Retain all delivered pages even when dense/disk-indexed descendants are omitted.
              stage(li,{begin:{target:'vectors'},blocks});
              if (incomplete || overflow || reduced) buffer.reduce(li,blocks.length > 0);
              complete(li);
              continue;
            }

            let set;
            try {
              set = await step(async () => {
                if (!isCurrent()) return null;
                return session.display(ld, view.device_box, next, requestedBitmap, {
                  step: pass.step, grid, precisionPx:cacheSettings.current().precisionPx,
                  renderToken, vectorBytesLeft
                });
              });
            } catch (e) {
              if (e?.cancelled || !isCurrent()) return;
              const allowBitmapFallback =
                requestedBitmap &&
                isCoverageUnavailable(e) &&
                (!native || !next.hasInventory || unsupportedBitmap() || !isReduceError(e));
              if (allowBitmapFallback) throw e;
              if (isReduceError(e) && canFallBack()) throw e;
              if (native && next.hasInventory && isReduceError(e)) {
                buffer.reduce(li);
                complete(li);
                continue;
              }
              throw e;
            }
            if (!set || !isCurrent()) return;
            if (!fitsBudget(set.blocks)) throw byteOverflow();
            stage(li,set,pass.coarse);
            complete(li);
          }
          await commitCoarse();
        }
      } catch (e) {
        if (e?.cancelled || !isCurrent()) return;
        if (isReduceError(e) && canFallBack()) return retryBitmap();
        if (requestedBitmap && isBitmapRejected(e)) {
          if (retried || (atomic && ((next.hasInventory && !unsupportedBitmap()) || vectorBlocker()))) {
            notice = '';
            const message = t('矢量超出预算且位图覆盖不可用，请减少可见图层',
              'Vector limit exceeded and bitmap coverage is unavailable. Show fewer layers.');
            banner(message);
            throw Error(message);
          }
          if (atomic) stats.bitmapUnavailable = true;
          notice = bitmapUnavailableMessage(e, next);
          return retry();
        }
        throw e;
      }

      if (!(await validGeneration()) || !isCurrent()) return;
      if (diskOverflow) {
        for (const li of active) {
          const ld = String(next.layers[li].ld);
          if (next.inventoryStructs.some(s => s?.refsOnDisk && (!s.diskLayers || s.diskLayers.has(ld))))
            buffer.reduce(li, true);
        }
      }
      if (canFallBack() && buffer.snapshot().some(slot => slot.status === 'reduced')) return retryBitmap();
      next.coverage = buffer.snapshotSets().some((t) => t.begin.target === 'tiles');
      if (native && (next.displayRoot != null || renderer.context) && next.coverage) {
        clear();
        trail = [];
        drillStack = [];
        renderer.submission = null;
        renderer.setRoot(null);
        notice = t(
          '本机位图覆盖已返回全部顶层',
          'Native coverage requires the submitted roots. Returning to the top level.'
        );
        banner(notice);
        schedule();
        return;
      }
      commitFrame(next,false);
      if (whole) {
        await new Promise(requestAnimationFrame);
        if (!isCurrent()) return;
        if (renderer.lastFrame?.truncated) {
          if (canFallBack()) return retryBitmap('instance_limit');
          notice = instanceWarning();
        }
      }
      completed(id, currentView);
      finished = true;
      crumbs();
      const preview = scene.simplified || scene.slots.some(slot => slot.status === 'preview' || slot.status === 'reduced');
      el('state').textContent =
        'r' +
        session.stamp.revision +
        ' · v' +
        session.stamp.view +
        ' · ' +
        (preview ? 'Preview' : scene.coverage ? 'Coverage' : 'Vectors');
      el('actual').dataset.preview = String(preview);
      updateRenderReadout();
      const reducedLayers = [];
      const unsupportedLayers = [];
      const partialLocalLayers = [];
      let activeLayers = 0;
      scene.slots.forEach((slot,li) => {
        if (!isLayerShown(li)) return;
        activeLayers++;
        if (slot.status === 'reduced') {
          (slot.unsupported ? unsupportedLayers : slot.partialLocal ? partialLocalLayers : reducedLayers).push(scene.layers[li].ld.join('/'));
        }
      });
      const reduceBanner = unsupportedLayers.length
        ? t(`以下图层含暂不支持的图形，保留可用预览或省略：${unsupportedLayers.join(', ')}`,
            `Unsupported geometry on layers ${unsupportedLayers.join(', ')}. Preview retained where available, otherwise omitted.`)
        : diskOverflow
        ? t('磁盘引用超过矢量预算，部分实例已省略。请使用位图覆盖。',
            'Disk references exceed the vector budget. Some instances are omitted. Use bitmap coverage.')
        : reducedLayers.length
        ? reducedLayers.length >= activeLayers
          ? t('当前区域实例过多，请放大查看', 'Too many instances in this view — zoom in to inspect')
          : t(
              `当前区域部分极密图层（${reducedLayers.slice(0, 3).join(', ')}${reducedLayers.length > 3 ? '…' : ''}）实例过多，请放大查看`,
              `Some dense layers (${reducedLayers.slice(0, 3).join(', ')}${reducedLayers.length > 3 ? '…' : ''}) have too many instances in this view — zoom in to inspect`
            )
        : partialLocalLayers.length
          ? t(
              `子单元视图已省略部分磁盘引用或超密集页（${partialLocalLayers.slice(0, 3).join(', ')}${partialLocalLayers.length > 3 ? '…' : ''}），请放大或按 Shift+B 返回顶层覆盖`,
              `Some disk-indexed or dense pages were omitted in direct subcell view (${partialLocalLayers.slice(0, 3).join(', ')}${partialLocalLayers.length > 3 ? '…' : ''}); zoom in or press Shift+B for full top-level coverage`
            )
          : '';
      const filterCoverageNote =
        filterNeedsVectors && next.coverage
          ? t(
              '当前区域超出矢量预算，已退回传统位图覆盖（部分对象显示过滤需放大至矢量模式生效）',
              'Viewport exceeded the vector budget and fell back to legacy bitmap coverage (zoom in for vector display filtering).'
            )
          : '';
      banner(
        stale ||
          reduceBanner ||
          filterCoverageNote ||
          notice ||
          (next.coverage && !session.bitmap ? t('自动切换位图覆盖', 'Automatic bitmap coverage') : '')
      );
      notice = '';
      publishStatus();
    } catch (err) {
      if (err?.code === 'VECTOR_LIMIT' && isCurrent()) return vectorLimit(err.reason);
      throw err;
    } finally {
      job.stopProgress();
      job.preview?.close();
      renderer.pool?.cancel(renderToken);
      if (pending === job) {
        pending = null;
        if (finished || (subset && job.cancelled && rev === version && canReuseCoverage())) reconcileLayers();
      }
    }
  }

  function updateRenderReadout() {
    ruler.syncUi();
    if (!scene) return;
    el('actual').textContent =
      el('actual').dataset.preview === 'true'
        ? t('预览', 'Preview')
        : scene.coverage
          ? t('位图覆盖', 'Bitmap coverage')
          : t('矢量', 'Vectors');
    if (atomic) {
      const mode = [t('自动模式', 'Auto'), t('矢量模式', 'Vectors'), t('位图模式', 'Bitmap')][session.preference];
      el('actual').title = mode + ' · ' + scopeReadout(cacheSettings.current().vectorAutoThreshold, session.preference);
    }
  }

  function publishStatus() {
    changed();
    channel?.emit('status', {
      state: stale || el('state').textContent,
      view: renderer.view,
      generation: workspace,
      stale: !!stale,
      layers: scene?.layers.map((l) => l.ld) ?? [],
      roots: scene?.ids ?? []
    });
  }

  async function refresh(rev, opts = {}) {
    const targetInput = opts.input ?? input;
    if (!native && targetInput && (opts.preloadDrafts || opts.freshOpen)) {
      if (opts.input) {
        clearTimeout(editTimer);
        input = targetInput;
        if (panelMode) {
          palettes.clear();
          styles = targetInput.styles ?? [];
          for (const file of styles) palettes.set(file.name, [file]);
        }
        if (opts.snapshotBaseline && !targetInput.gdsFile) {
          snapshotBaseline(targetInput.files);
          dirty = false;
        }
      }
      if (!targetInput.gdsFile && opts.preloadDrafts && workerDrafts) {
        const initial = workerDrafts(targetInput);
        if (channel) {
          for (const m of initial.modules) m.readonly = true;
        }
        lastDraftModules = initial.modules;
        editor.load(initial.modules, initial.roots, initial.entry);
        entry = initial.modules.find((m) => m.readonly === false) ?? null;
        const mainDraft = initial.modules[initial.entry] ?? initial.modules[0];
        if (mainDraft) el('project').textContent = logical(mainDraft);
      }
      if (opts.freshOpen) {
        clearCanvasForSourceOnly();
        clearEntrySelectors();
      }
    }
    let evalTimer = null;
    let showedEvalCue = false;
    if (!desktop) {
      el('state').textContent = t('求值渲染中…', 'Evaluating & rendering…');
      evalTimer = setTimeout(() => {
        if (rev !== version || pending) return;
        showedEvalCue = true;
        setRenderProgress(t('求值渲染中…', 'Evaluating & rendering…'));
      }, 120);
    }
    let snap;
    try {
      snap = native ? await session.snapshot() : await session.record(targetInput);
    } finally {
      clearTimeout(evalTimer);
      if (showedEvalCue && !pending) setRenderProgress('');
    }
    if (snap.noRecording) {
      const modules = snap.load.modules ?? [];
      for (const m of modules) {
        if (native) {
          Object.assign(m, await session.file(m));
          if (
            m.readonly === false &&
            savedEntry &&
            savedEntry.key === logical(m) &&
            savedEntry.base === snap.status.base &&
            snap.status.base !== snap.status.recorded_base
          ) {
            m.text = savedEntry.text;
          }
        }
      }
      if (rev !== version) return;
      clearCanvasForSourceOnly();
      const entryIdx = Number.isInteger(snap.load.entry) ? snap.load.entry : 0;
      lastDraftModules = modules;
      editor.load(modules, [], entryIdx, {});
      if (desktop) syncOpenedGds();
      const main = modules[entryIdx] ?? modules[0];
      el('project').textContent = main ? logical(main) : (session.opened?.displayName ?? '');
      syncEntrySelectors(snap, main);
      entry = modules.find((m) => m.readonly === false) ?? null;
      base = snap.status.base ?? null;
      dirty = false;
      recordings.handled = snap.status.generation;
      const diags = snap.status.diagnostics?.length
        ? snap.status.diagnostics
        : [{ message: t('求值失败 · 仅加载源码', 'Evaluation failed · source loaded only') }];
      lastDiagnostics = diags;
      editor.diagnostics(diags);
      const firstDiag = diags[0];
      const msg =
        (firstDiag && [firstDiag.code, firstDiag.message].filter(Boolean).join(' · ')) ||
        t('求值失败 · 仅加载源码', 'Evaluation failed · source loaded only');
      stale = '';
      displayFailure = msg;
      notice = '';
      banner(msg);
      el('state').textContent = t('仅源码 · 未生成版图', 'Source only · No layout');
      activeAssembly = snap.load.assembly ?? snap.status.assembly ?? null;
      activeMissingNetlists = Array.isArray(activeAssembly?.missing_netlists)
        ? activeAssembly.missing_netlists
        : Array.isArray(snap.load.missing_netlists)
          ? snap.load.missing_netlists
          : [];
      sourceOnlyState = {
        assembly: activeAssembly,
        message: msg,
        code: firstDiag?.code ?? null,
        diagnostics: diags,
        isMemoryLimit: false
      };
      syncAssemblyUi();
      renderSourceOnlyCard();
      renderMissingNetlistBanner();
      if (!channel && el('p2') && !el('p2').hidden && !docks.visible(2)) {
        docks.activate(2);
      }
      cmd.syncGridDialog();
      syncDesktopChrome?.();
      publishStatus();
      return;
    }
    const next = inventory(snap),
      modules = snap.load.modules;
    for (const m of modules) {
      if (native) {
        Object.assign(m, await session.file(m));
        if (
          m.readonly === false &&
          savedEntry &&
          savedEntry.key === logical(m) &&
          savedEntry.base === snap.status.base &&
          snap.status.base !== snap.status.recorded_base
        ) {
          m.text = savedEntry.text;
        }
      } else {
        m.text = decode(targetInput.files[m.path]);
        if (channel || targetInput?.readonly || targetInput?.envelope) m.readonly = true;
      }
    }
    if (rev !== version) return;
    if (opts.input) {
      clearTimeout(editTimer);
      input = targetInput;
      if (panelMode) {
        palettes.clear();
        styles = targetInput.styles ?? [];
        for (const file of styles) palettes.set(file.name, [file]);
      }
      if (opts.snapshotBaseline) {
        snapshotBaseline(targetInput.files);
        dirty = false;
      }
    }
    next.ids = snap.manifest.logical_roots.map((r) => r.logical_root_id);
    next.generation = snap.status.generation;
    next.recordingId = session.recordingId;
    next.dbuUm = snap.evidence.effective_dbu_um;
    next.gridUm = snap.evidence.effective_grid_um;
    next.gridDbuRat = rationalDiv(next.gridUm, next.dbuUm);
    next.gridDbu = rationalRatio(next.gridUm, next.dbuUm);
    renderer.gridDbu = next.gridDbu;
    next.input = targetInput;
    if (!native && targetInput.evalConfig) {
      const path = targetInput.evalConfig;
      modules.push({ root: 'config', file: path, path, readonly: true, text: decode(targetInput.files[path]) });
    }
    const inputs = snap.evidence.source_inputs ?? { roots: [], sources: [], netlists: [], external_gds: [] };
    const isReadonlyGds = !!snap.load.readonly_gds || (modules.length === 0 && (inputs.external_gds?.length ?? 0) > 0);
    next.readonlyGds = isReadonlyGds;
    next.envelope =
      !!targetInput?.envelope ||
      !!snap.load.readonly_envelope ||
      !!snap.load.envelope ||
      session.opened?.kind === 'envelope';
    next.readonlyClipboard = !!snap.load.readonly_clipboard || session.opened?.kind === 'clipboard';
    editor.load(modules, inputs.roots ?? [], snap.load.entry, inputs);
    if (desktop) {
      if (isReadonlyGds && session.opened?.kind === 'gds' && session.opened.path) {
        const gdsInfo = inputs.external_gds?.[0];
        const enriched = {
          path: session.opened.path,
          displayName: session.opened.displayName || gdsInfo?.rel_path || gdsInfo?.name || session.opened.path,
          bytes: typeof snap.load.gds_bytes === 'number' ? snap.load.gds_bytes : gdsInfo?.bytes,
          structures: next.structs.filter(Boolean).length,
          layers: next.layers.length,
          roots: next.ids?.slice(0, 16)
        };
        session.addOpenedGds([enriched]).then(() => syncOpenedGds()).catch(() => {});
      }
      syncOpenedGds();
    }
    const main = modules[snap.load.entry] ?? modules[0];
    el('project').textContent = main
      ? logical(main)
      : (inputs.external_gds?.[0]?.rel_path ?? inputs.external_gds?.[0]?.name ?? '');
    syncEntrySelectors(snap, main);
    next.entryFile = targetInput?.entryFile ?? main?.path ?? main?.file ?? session.opened?.path ?? null;
    next.entryName = activeEntry;
    const entryChanged = !!scene && scene.entryName !== activeEntry;
    const first = !scene || input !== scene.input || entryChanged || !!opts.fitView;
    if (first && isReadonlyGds && !channel && el('p2') && !el('p2').hidden) {
      if (docks.isNarrow?.() && !docks.isExpanded(0)) docks.select(1);
      else docks.activate(1);
    }
    next.resetLayers = entryChanged || opts.resetLayers || (!native && input !== scene?.input);
    const tech = snap.evidence.bound_tech_impl;
    applyTechLayerNames(next, modules, tech);
    el('preset').textContent = tech?.class ?? next.ids.join(' · ');
    el('preset').title = tech ? JSON.stringify(tech) : '';
    if ((inputs.sources?.length ?? 0) === 0 && (inputs.external_gds?.length ?? 0) > 0) {
      el('digest').textContent = 'GDS · ' + inputs.external_gds.length + ' × MD5';
      el('digest').title = inputs.external_gds
        .map((g) => (g.rel_path ?? g.name ?? 'GDS') + ' · ' + (g.md5 ?? ''))
        .join('\n');
    } else {
      el('digest').textContent = 'Manifest · ' + (inputs.sources?.length ?? 0) + ' × MD5';
      el('digest').title = (inputs.sources ?? []).map((m) => logical(m) + ' · ' + m.md5).join('\n');
    }
    next.inventoryStructs = next.structs;
    const inventoryStatus = snap.status;
    if (atomic && next.refsOnDisk) next.inventoryStatus = inventoryStatus;
    next.cells = hierarchy({ structs: next.structs, ids: next.ids, roots: next.roots }, visit, session.nodeRefs && ((node, offset, limit) =>
      scheduler.step(1, () => session.nodeRefs(node, offset, limit, inventoryStatus))));
    entry = modules.find((m) => m.readonly === false);
    next.recordedBase = snap.status.recorded_base;
    base = snap.status.base ?? snap.status.recorded_base;
    if (savedEntry && snap.status.recorded_base === savedEntry.base) savedEntry = null;

    lastDiagnostics = diagnostics(snap.report);
    editor.diagnostics(snap.status.diagnostics?.length ? snap.status.diagnostics : lastDiagnostics);
    renderer.root = null;
    renderer.context = null;
    renderer.submission = null;
    const recordingChanged =
      !scene ||
      scene.recordingId !== next.recordingId ||
      scene.revision !== next.revision ||
      scene.generation !== next.generation;
    if (first || recordingChanged) ruler.clearAll();
    if (first || recordingChanged) layerPicker?.closePopup();
    if (first) {
      const bounds = next.roots.map((id) => next.structs[id].bbox).filter(Boolean);
      if (bounds.length) {
        const [x, y, X, Y] = bounds.reduce((a, b) =>
          a.map((v, i) => (i < 2 ? Math.min(v, b[i]) : Math.max(v, b[i])))
        );
        renderer.view = {
          cx: (x + X) / 2,
          cy: (y + Y) / 2,
          s: 0.92 * Math.min(overlay.clientWidth / Math.max(1, X - x), overlay.clientHeight / Math.max(1, Y - y))
        };
      }
    }
    trail = [];
    drillStack = [];
    renderer.setMarks([]);
    if (scene) {
      renderer.select(null);
      renderer.highlightSources(null);
    }
    el('incomplete').hidden = true;
    el('actions').replaceChildren();
    el('hits').replaceChildren();
    inspectCards();
    ui.menu.close();
    stale = snap.status.stale
      ? 'Stale · last successful recording'
      : snap.status.base && snap.status.recorded_base && snap.status.base !== snap.status.recorded_base
        ? 'Stale · waiting for recording'
        : '';
    notice = '';
    cancelSearch?.(true);
    clearCues?.();
    ++viewVersion;
    cancelPending();
    try {
      await recordings.display(next, () =>
        converge(
          () => rev === version && (scene !== next || (next.rgbaMode && !next.centerDone)),
          () => viewVersion,
          (id) => draw(next, rev, id, false)
        )
      );
    } catch (e) {
      if (rev === version) {
        if (scene && (scene !== next || (!scene.centerDone && !scene.slots)) && !(desktop && session.supportsParallelRender)) {
          scene = null;
          ruler.clearAll();
          renderer.clear();
          syncTextSampledCue(false);
          minimal?.crumbs([], false, false);
          layerPicker?.closePopup();
          layers.reset();
          el('crumb').replaceChildren();
          el('layers').replaceChildren();
        }
        hierarchy(null);
        summaryRecords = null;
        artifactsHydrator.reset();
        notice = '';
        syncSummaryModal();
        el('actual').textContent = '';
        cmd.syncGridDialog();
      }
      throw e;
    }
    if (scene === next && rev === version) {
      assertionReport = null;
      checks.reset(snap, scene);
      if (stale) checks.setStale(true);
      dirty = false;
      displayFailure = '';
      sourceOnlyState = null;
      if (desktop) {
        activeAssembly = snap.load?.assembly ?? snap.status?.assembly ?? null;
        activeMissingNetlists = Array.isArray(activeAssembly?.missing_netlists)
          ? activeAssembly.missing_netlists
          : Array.isArray(snap.status?.missing_netlists)
            ? snap.status.missing_netlists
            : Array.isArray(snap.load?.missing_netlists)
              ? snap.load.missing_netlists
              : [];
      } else if (!native && wasmMountHelpers) {
        const rtMissing = Array.isArray(snap.status?.missing_netlists)
          ? snap.status.missing_netlists
          : Array.isArray(snap.load?.missing_netlists)
            ? snap.load.missing_netlists
            : [];
        activeAssembly = wasmMountHelpers.buildWebAssembly(
          targetInput,
          modules,
          lastDiagnostics,
          rtMissing,
          webResourceLibrary
        );
        activeMissingNetlists = Array.isArray(activeAssembly?.missing_netlists)
          ? activeAssembly.missing_netlists
          : rtMissing;
      } else {
        activeAssembly = null;
        activeMissingNetlists = Array.isArray(snap.status?.missing_netlists)
          ? snap.status.missing_netlists
          : Array.isArray(snap.load?.missing_netlists)
            ? snap.load.missing_netlists
            : [];
      }
      syncAssemblyUi();
      renderSourceOnlyCard();
      renderMissingNetlistBanner();
      if (snap.deferredArtifacts && typeof session.hydrateArtifacts === 'function') {
        summaryRecords = null;
        if (!stale && !scene.readonlyGds) {
          checks.clear(
            t(
              '证据与清单后台准备中… 画布、点击溯源与运行检查已就绪。',
              'Preparing evidence & manifest in background… Canvas, provenance, and Run Check are ready.'
            )
          );
        }
        artifactsHydrator.start(snap, recordingKeyOf(scene));
      } else {
        artifactsHydrator.reset();
        summaryRecords = reports(snap, scene.revision);
      }
      syncSummaryModal();
      cmd.syncGridDialog();
      syncDesktopChrome?.();
    }
  }

  async function replace(rev, prepare, opts = {}) {
    replacing = true;
    changed();
    const prevStale = stale;
    const callOpts = { ...opts };
    if (!callOpts.keepPriorOnFailure) checks.setStale(true);
    try {
      await prepare?.(callOpts);
      if (rev !== version) return;
      await refresh(rev, callOpts);
      if (rev !== version) return;
      callOpts.onSuccess?.();
      return { ok: !stale && !displayFailure, error: stale || displayFailure || null, diagnostics: lastDiagnostics };
    } catch (e) {
      if (rev !== version) return;
      opts.onFailure?.(e);
      const d = e.diagnostic;
      const isMemLimit = isMemoryLimitDiagnostic(d) || isMemoryLimitDiagnostic(e);
      const runtimeMsg = !d ? formatRuntimeFailureMessage(e, t) : null;
      const msg = isMemLimit
        ? formatMemoryLimitMessage(d ?? e, t)
        : runtimeMsg || (d && [d.code, d.message].filter(Boolean).join(' · ')) || recovery(e);
      if (opts.keepPriorOnFailure && scene) {
        if (presented?.scene === scene && currentRecording()) presented.version = rev;
        stale = prevStale;
        checks.setStale(!!prevStale);
        banner(msg, isMemLimit ? 'memory-limit' : '');
        editor.diagnostics([e.diagnostic ?? { message: msg }]);
        return;
      }
      const errCode = d?.code ?? e?.code ?? null;
      const currentDiagnostics = e.diagnostics?.length ? e.diagnostics : [d ?? { ...(errCode ? { code: errCode } : {}), message: msg }];
      const failureClass = classifySourceOnlyState({
        assembly: null,
        message: msg,
        code: errCode,
        diagnostics: currentDiagnostics,
        isMemoryLimit: isMemLimit
      });
      displayFailure = msg;
      const sourceOnly = !native && !scene && (!!editor.active || (failureClass.isInfra && !!input));
      stale = sourceOnly ? '' : 'Stale · ' + displayFailure;
      banner(isMemLimit || sourceOnly ? msg : stale, isMemLimit ? 'memory-limit' : '');
      editor.diagnostics(currentDiagnostics);
      el('state').textContent = isMemLimit
        ? t('超出浏览器内存上限 · 请改用桌面端', 'Web memory limit exceeded · Use Laylark Desktop')
        : failureClass.kind === 'wasm-start-timeout' || failureClass.kind === 'eval-timeout'
          ? t('运行超时 · 可重试', 'Timed out · Retry available')
          : failureClass.kind === 'wasm-load'
            ? t('运行时加载失败 · 可重试', 'Runtime failed to load · Retry available')
            : sourceOnly
              ? t('仅源码 · 未生成版图', 'Source only · No layout')
              : 'Recording unavailable';
      if (sourceOnly && !failureClass.isInfra && !channel && el('p2') && !el('p2').hidden && !docks.visible(2)) {
        docks.activate(2);
      }
      if (sourceOnly) {
        activeAssembly =
          !failureClass.isInfra && wasmMountHelpers
            ? wasmMountHelpers.buildWebAssembly(input, lastDraftModules, currentDiagnostics, [], webResourceLibrary)
            : null;
        activeMissingNetlists = Array.isArray(activeAssembly?.missing_netlists) ? activeAssembly.missing_netlists : [];
        sourceOnlyState = {
          assembly: activeAssembly,
          message: msg,
          code: errCode,
          diagnostics: currentDiagnostics,
          isMemoryLimit: isMemLimit
        };
        syncAssemblyUi();
        renderSourceOnlyCard();
        renderMissingNetlistBanner();
      }
      channel?.emit('error', displayFailure);
      publishStatus();
      return { ok: false, error: msg, diagnostics: currentDiagnostics };
    } finally {
      replacing = false;
      changed();
    }
  }

  // Accept the same materialized workspace as Wasm.record (including envelopes and standalone GDS).
  async function loadWorkspace(data) {
    if (native || channel) return { ok: false, error: 'Worker shell required', diagnostics: [] };
    clearTimeout(editTimer);
    cancelPending();
    webWelcomeDismissed = true;
    renderWelcome();
    const rev = ++version;
    try {
      const result = await scheduler.exclusive(() => replace(rev, async opts => {
        const { project } = await import('./shells/wasm.js');
        const rawInput = data.entryFile || data.evalConfig || data.gdsFile ? data : { ...project(data.files), ...data };
        opts.input = applyWebPathResolutionToInput(rawInput);
      }, { fitView: true, resetLayers: true, snapshotBaseline: true, preloadDrafts: true, freshOpen: true }));
      if (rev !== version || !result) throw Error('Load superseded');
      if (result.ok) await awaitPresented();
      return result;
    } catch (e) {
      return { ok: false, error: e.message, diagnostics: e.diagnostics ?? [e.diagnostic ?? { message: e.message }] };
    }
  }

  function reload(opts) {
    if (desktop && !session.opened) return Promise.resolve();
    if (!native && !input) return Promise.resolve();
    cancelPending();
    const rev = ++version;
    return run(async () => {
      if (desktop && opts?.forceRefresh) await session.refresh();
      await replace(rev, null, opts);
    });
  }

  function requestReload(opts) {
    if (desktop && !session.opened) return Promise.resolve();
    if (!native && !input) return Promise.resolve();
    if (scene?.envelope || session.opened?.kind === 'envelope') return Promise.resolve();
    if (native && dirty) {
      confirmUnsaved(
        () => {
          reload(opts);
        },
        {
          message: t(
            '当前源文件有尚未保存的更改。重新加载将从磁盘重新读取并丢弃未保存的草稿。',
            'The current source file has unsaved edits. Reloading will re-read from disk and discard your unsaved draft.'
          ),
          discardLabel: t('放弃并重新加载', 'Discard & Reload'),
          saveLabel: t('保存并重新加载', 'Save & Reload')
        }
      );
      return Promise.resolve();
    }
    return reload(opts);
  }

  function snapshotBaseline(files) {
    baselineText = new Map();
    for (const [k, v] of Object.entries(files ?? {})) {
      if (isGdsFilename(k)) continue;
      try {
        baselineText.set(k, decode(v));
      } catch {}
    }
  }

  function hasWorkerEdits() {
    if (!input?.files || !baselineText.size) return false;
    for (const [k, orig] of baselineText) {
      if (!Object.hasOwn(input.files, k)) continue;
      try {
        if (decode(input.files[k]) !== orig) return true;
      } catch {}
    }
    return false;
  }

  function configEntryName() {
    if (native || !input?.evalConfig) return null;
    try {
      const raw = input.files?.[input.evalConfig];
      return raw ? JSON.parse(decode(raw)).entry_name ?? null : null;
    } catch {
      return null;
    }
  }

  function inferEntryFromSource(main, names, snap) {
    if (!main?.text || names.length < 2) return '';
    const tech = snap.evidence?.bound_tech_impl?.class;
    const rootName = snap.manifest?.logical_roots?.[0]?.final_strname?.utf8 ?? '';
    const rootBase = rootName.split('_')[0].toLowerCase();
    if (!tech && !rootBase) return '';
    const blocks = main.text.split(/(?=@entry\b)/);
    const hits = [];
    for (const blk of blocks) {
      const m = /^@entry[\s\S]*?\bdef\s+(\w+)\s*\(/.exec(blk);
      if (!m || !names.includes(m[1])) continue;
      if (tech && !blk.includes(tech)) continue;
      if (rootBase && !blk.toLowerCase().includes(rootBase)) continue;
      hits.push(m[1]);
    }
    return hits.length === 1 ? hits[0] : '';
  }

  function clearEntrySelectors() {
    activeEntry = '';
    entryList = [];
    for (const [wrapId, selId] of [
      ['entryWrap', 'entrySelect'],
      ['entryLibRow', 'entryLibSelect']
    ]) {
      const wrap = el(wrapId),
        sel = el(selId);
      if (!wrap || !sel) continue;
      wrap.hidden = true;
      sel.replaceChildren();
      sel.value = '';
      sel.disabled = true;
    }
  }

  function syncEntrySelectors(snap, main) {
    if (
      snap.load.readonly_gds ||
      (!main && (snap.evidence?.source_inputs?.external_gds?.length ?? 0) > 0)
    ) {
      clearEntrySelectors();
      return;
    }
    const hasEntryField = Object.hasOwn(snap.load, 'entry_name');
    const singleCell = hasEntryField && snap.load.entry_name === null;
    nativeHasEntryField = !native || hasEntryField;
    entryList = singleCell ? [] : (main?.exports ?? []).filter((ex) => ex.kind === 'entry').map((ex) => ex.name);
    const chosen = singleCell
      ? ''
      : (hasEntryField && snap.load.entry_name ? snap.load.entry_name : null) ??
        snap.evidence?.entry_name ??
        (!native ? input?.entryName ?? configEntryName() : null) ??
        (entryList.length === 1
          ? entryList[0]
          : activeEntry && entryList.includes(activeEntry)
            ? activeEntry
            : inferEntryFromSource(main, entryList, snap) ||
              (!input?.evalConfig && entryList.includes('main') ? 'main' : ''));
    activeEntry = chosen || '';
    const show = !channel && (singleCell || entryList.length > 0 || !!activeEntry);
    const options = [...entryList];
    if (activeEntry && !options.includes(activeEntry)) options.unshift(activeEntry);
    entryList = singleCell ? [] : options;
    for (const [wrapId, selId] of [
      ['entryWrap', 'entrySelect'],
      ['entryLibRow', 'entryLibSelect']
    ]) {
      const wrap = el(wrapId),
        sel = el(selId);
      if (!wrap || !sel) continue;
      wrap.hidden = !show;
      sel.replaceChildren();
      if (singleCell) {
        sel.add(new Option(t('单单元模式', 'Single-cell'), ''));
        sel.value = '';
        sel.disabled = true;
      } else {
        if (!activeEntry && options.length > 1) sel.add(new Option(t('（默认入口）', '(default)'), ''));
        for (const name of options) sel.add(new Option(name, name));
        sel.value = activeEntry;
        const envelopeLocked =
          !!input?.envelope ||
          !!snap.load.readonly_envelope ||
          !!snap.load.envelope ||
          session.opened?.kind === 'envelope';
        sel.disabled = envelopeLocked || options.length <= 1;
      }
    }
  }

  function confirmEntryDiscard(nextName, onConfirm, onCancel) {
    let dialog = el('entryConfirmModal');
    if (!dialog) {
      dialog = document.createElement('dialog');
      dialog.id = 'entryConfirmModal';
      const h = document.createElement('h3');
      const p = document.createElement('p');
      p.id = 'entryConfirmText';
      const form = document.createElement('form');
      form.method = 'dialog';
      const cancelBtn = document.createElement('button');
      cancelBtn.value = 'cancel';
      const okBtn = document.createElement('button');
      okBtn.value = 'discard';
      okBtn.className = 'primary';
      form.append(cancelBtn, okBtn);
      dialog.append(h, p, form);
      document.body.append(dialog);
    }
    dialog.querySelector('h3').textContent = t('未保存的源码更改', 'Unsaved source edits');
    el('entryConfirmText').textContent = t(
      `切换到 @entry ${nextName} 将丢弃当前未保存的源码更改。是否继续？`,
      `Switching to @entry ${nextName} will discard unsaved edits in the current source file. Continue?`
    );
    dialog.querySelector('button[value="cancel"]').textContent = t('取消', 'Cancel');
    dialog.querySelector('button[value="discard"]').textContent = t('放弃更改并切换', 'Discard edits and switch');
    dialog.returnValue = 'cancel';
    dialog.onclose = () => {
      if (dialog.returnValue === 'discard') onConfirm();
      else onCancel();
    };
    dialog.showModal();
  }

  function switchEntry(nextName) {
    if (!nextName || nextName === activeEntry) return;
    const prev = activeEntry;
    const revert = () => {
      activeEntry = prev;
      for (const id of ['entrySelect', 'entryLibSelect']) if (el(id)) el(id).value = prev;
    };
    if (input?.envelope || scene?.envelope || session.opened?.kind === 'envelope') {
      revert();
      notice = t(
        '工作区封套为只读快照，不支持在查看器中切换 @entry。',
        'Workspace envelopes are read-only snapshots; switch @entry by re-exporting from TOA.'
      );
      banner(notice);
      return;
    }
    if (!native) {
      const prevInput = input;
      let nextInput = input;
      let nextConfigText = null;
      if (input?.evalConfig) {
        try {
          const cfg = JSON.parse(decode(input.files[input.evalConfig]));
          cfg.entry_name = nextName;
          nextConfigText = JSON.stringify(cfg, null, 2);
          nextInput = {
            ...input,
            files: { ...input.files, [input.evalConfig]: nextConfigText }
          };
        } catch (err) {
          revert();
          handleError(err);
          return;
        }
      } else if (input) {
        nextInput = { ...input, entryName: nextName };
      }
      nextInput = applyWebPathResolutionToInput(nextInput);
      if (nextInput?.evalConfig && nextInput.files?.[nextInput.evalConfig] !== undefined) {
        nextConfigText = decode(nextInput.files[nextInput.evalConfig]);
      }
      for (const id of ['entrySelect', 'entryLibSelect']) if (el(id)) el(id).value = nextName;
      lockEditor();
      run(async () => {
        try {
          await replace(
            ++version,
            () => {
              input = nextInput;
            },
            {
              fitView: true,
              keepPriorOnFailure: true,
              onSuccess: () => {
                if (nextConfigText != null && input?.evalConfig) baselineText.set(input.evalConfig, nextConfigText);
              },
              onFailure: () => {
                input = prevInput;
                revert();
              }
            }
          );
        } finally {
          unlockEditor();
        }
      });
      return;
    }
    const legacyNotice = () => {
      notice = t(
        '当前本机 laylark serve 版本暂不支持在线切换 @entry，请升级 CLI 或在启动参数中指定。',
        'Live @entry switching is unavailable in this laylark serve build; restart with the target entry or upgrade CLI.'
      );
      banner(notice);
    };
    if (!nativeHasEntryField) {
      revert();
      legacyNotice();
      return;
    }
    const executeNativeSwitch = () => {
      lockEditor();
      return run(async () => {
        try {
          await session.entry(nextName);
          editor.setEditing(false);
          activeEntry = nextName;
          for (const id of ['entrySelect', 'entryLibSelect']) if (el(id)) el(id).value = nextName;
          layerPicker?.closePopup();
          layers.reset();
          await replace(++version, null, { fitView: true });
        } catch (err) {
          revert();
          if (err.status === 422) {
            const list = err.diagnostics?.length ? err.diagnostics : [{ message: err.error || err.message }];
            editor.diagnostics(list);
            notice = err.error || [list[0].code, list[0].message].filter(Boolean).join(' · ');
            banner(notice);
            return;
          }
          if (err.status === 403) {
            notice =
              err.error ||
              t('当前会话模式不支持切换 @entry。', 'Current session mode does not allow switching @entry.');
            banner(notice);
            return;
          }
          if (err.status === 404 || err.status === 405 || err.status === 501 || (err.status === 400 && !err.error)) {
            legacyNotice();
            return;
          }
          if (err.status === 400 && err.error) {
            banner(err.error);
            return;
          }
          throw err;
        } finally {
          unlockEditor();
        }
      });
    };
    if (dirty) {
      revert();
      confirmEntryDiscard(nextName, executeNativeSwitch, revert);
      return;
    }
    executeNativeSwitch();
  }

  for (const id of ['entrySelect', 'entryLibSelect']) {
    if (el(id)) el(id).onchange = (e) => switchEntry(e.target.value);
  }

  function discardChanges() {
    clearTimeout(editTimer);
    editor.setEditing(false);
    if (native) {
      if (!dirty) return;
      dirty = false;
      syncDesktopChrome?.();
      reload();
      return;
    }
    if (!hasWorkerEdits()) return;
    dirty = false;
    for (const [k, orig] of baselineText) if (Object.hasOwn(input.files, k)) input.files[k] = orig;
    if (workerDrafts) {
      const initial = workerDrafts(input);
      editor.load(initial.modules, initial.roots, initial.entry);
    }
    reload();
  }

  const { pick, pickForDescend, inspect, findText, mark, cancelSearch, clearCues, pruneCues } = inspector({
    ui,
    docks,
    editor,
    renderer,
    overlay,
    channel,
    session,
    scheduler,
    capture,
    action,
    schedule,
    valid: () => currentRecording() && !dirty && !stale,
    path: () => trail,
    onError: handleError
  });
  layerPicker = createLayerPickerController({
    stage: el('stage'),
    renderer,
    layers,
    session,
    scheduler,
    valid: () => currentRecording() && !dirty && !stale,
    onActivate: () => ruler.setActive(false),
    onChange: changed
  });
  editor.onFileChange?.(() => cancelSearch(true));

  function clear() {
    if (pending && !pending.rgba && !pending.cancelled) {
      cancelPending();
      schedule();
    }
    selectionGen++;
    cancel();
    cancelSearch(true);
    clearCues();
    ui.menu.close();
    channel?.emit('selection', null);
    editor.clearHighlight?.();
    editor.blur();
    editor.setFindStatus('');
    el('incomplete').hidden = true;
    el('incomplete').textContent = '';
    el('hits').replaceChildren();
    el('actions').replaceChildren();
    if (scene) {
      renderer.setFocus({ sel: null, lineHl: null });
    }
    inspectCards();
  }

  const cancel = gestures(overlay, renderer, {
    pick(box, xy, screenPt, mods) {
      if (!scene) return;
      if (xy && mods?.shiftKey) {
        ui.menu.close();
        layerPicker.pickAt(box, screenPt);
        return;
      }
      if (layerPicker.active) {
        if (!xy) layerPicker.pickAt(box, screenPt);
        else layerPicker.closePopup();
        return;
      }
      if (ruler.active) {
        if (xy) ruler.onRightClick();
        else if (screenPt) ruler.onClick(screenPt[0], screenPt[1]);
        return;
      }
      const current = capture(),
        popup = xy ? { xy, id: ui.menu.generation } : null;
      pick(box, current, popup).catch((e) => {
        if (current()) handleError(e);
      });
    },
    dblclick(box) {
      if (layerPicker.active) return false;
      if (ruler.active) return ruler.onDoubleClick();
      if (!scene || el('mode').value !== 'level') return false;
      const current = capture();
      const direct=scene.rgbaMode && scopedRgba(scene);
      pickForDescend(box, current, (step, sub) => direct ?
        applyNav(descendStep(navState(),scene.structs,step,sub,'direct')) : descendInPlace(step,sub),
        direct ? canScopeDirect : canScopeInPlace).catch((e) => {
        if (current()) handleError(e);
      });
      return true;
    },
    cursor: (point, screenPt) => updateCursor(ruler, minimal, point, screenPt, scene?.dbuUm),
    leave: () => {
      ruler.onLeave();
    },
    schedule,
    scheduleWheel:schedule,
    changing: () => {
      viewVersion++;
      cancelPending({keepPreview:true});
      clearTimeout(viewTimer);
      viewTimer = null;
      pruneCues();
    },
    touchAim: {
      active: () => !!(scene && ruler.active),
      move: (pt) => ruler.onTouchAimMove(pt[0], pt[1]),
      commit: (pt, opts) => ruler.onTouchAimCommit(pt[0], pt[1], opts),
      cancel: () => ruler.onTouchAimCancel()
    },
    close: ui.menu.close
  });
  window.addEventListener('blur', cancel);

  let desktopWelcome = null;
  let sourceOnlyOverlay = null;
  let sourceOnlyState = null;
  let activeAssembly = null;
  let activeMissingNetlists = [];
  let rememberPickedRoot = true;
  let webResourceLibrary = { roots: [], searchPaths: [] };
  let nextWebSearchPathSeq = 1;
  let webWelcomeDismissed = false;
  let webActions = null;
  let lastDesktopMenuSig = '';
  let menuSyncSeq = 0;
  let openProgressState = null;
  let openTargetSeq = 0;

  function showOpenProgress(ev) {
    if (!desktop) return;
    openProgressState = ev;
    renderSourceOnlyCard();
    renderMissingNetlistBanner();
    const card = el('openProgressCard');
    if (!card) return;
    const info = formatOpenProgress(ev, t);
    card.hidden = false;
    card.replaceChildren();
    const head = node('div', '', 'open-progress-head');
    const titleBox = node('div', '', 'open-progress-title');
    titleBox.append(
      node('span', info.fileName || t('正在打开…', 'Opening…'), 'open-progress-file'),
      node('span', info.label, 'open-progress-stage')
    );
    const cancelBtn = node('button', t('取消', 'Cancel'), 'open-progress-cancel');
    cancelBtn.type = 'button';
    cancelBtn.id = 'openProgressCancel';
    cancelBtn.disabled = info.stage === 'cancelling' || info.stage === 'drawing';
    cancelBtn.onclick = () => {
      cancelBtn.disabled = true;
      showOpenProgress({ ...ev, stage: 'cancelling', indeterminate: true });
      session.cancelOpen?.();
    };
    head.append(titleBox, cancelBtn);

    const track = node('div', '', 'open-progress-track' + (info.indeterminate ? ' indeterminate' : ''));
    const fill = node('div', '', 'open-progress-fill');
    if (!info.indeterminate && info.percent != null) fill.style.width = info.percent + '%';
    track.append(fill);

    card.append(head, track);
    if (info.detail || info.percent != null) {
      const meta = node('div', '', 'open-progress-meta');
      meta.append(
        node('span', info.detail),
        node('span', info.percent != null ? info.percent + '%' : '')
      );
      card.append(meta);
    }
  }

  function hideOpenProgress() {
    openProgressState = null;
    const card = el('openProgressCard');
    if (card) {
      card.hidden = true;
      card.replaceChildren();
    }
    renderSourceOnlyCard();
    renderMissingNetlistBanner();
  }

  function sameDesktopPath(a, b) {
    return sameDesktopPathKey(a, b, !!session.isWindows);
  }

  function clearCanvasForSourceOnly() {
    cancelPending();
    clearRgbaTexts();
    selectionGen++;
    cancel?.();
    cancelSearch?.(true);
    clearCues?.();
    ui.menu.close();
    channel?.emit('selection', null);
    scene = null;
    if (el('exportStyles')) el('exportStyles').disabled = true;
    lastScope = null;
    trail = [];
    drillStack = [];
    renderer.root = null;
    renderer.submission = null;
    renderer.context = null;
    renderer.drilled = false;
    renderer.clear();
    syncTextSampledCue(false);
    minimal?.crumbs([], false, false);
    layerPicker?.closePopup();
    layerPicker?.setActive(false);
    layers.reset();
    assertionReport = null;
    checks.clear('');
    if (el('check')) el('check').disabled = true;
    ruler.setActive(false);
    ruler.clearAll();
    ruler.syncUi();
    displayFilter.syncUi();
    cmd?.syncCompactAssertions?.();
    el('preset').textContent = '';
    el('preset').title = '';
    el('digest').textContent = '';
    el('digest').title = '';
    el('actual').textContent = '';
    el('actual').title = '';
    el('incomplete').hidden = true;
    el('incomplete').textContent = '';
    el('crumb').replaceChildren();
    el('layers').replaceChildren();
    el('hits').replaceChildren();
    el('actions').replaceChildren();
    inspectCards();
    hierarchy(null);
    summaryRecords = null;
    artifactsHydrator.reset();
    sourceOnlyState = null;
    activeMissingNetlists = [];
    renderSourceOnlyCard();
    renderMissingNetlistBanner();
    syncSummaryModal();
  }

  function resetToWelcomeState() {
    webWelcomeDismissed = false;
    cancelPending();
    clearRgbaTexts();
    clear();
    scene = null;
    if (el('exportStyles')) el('exportStyles').disabled = true;
    lastScope = null;
    entry = null;
    base = null;
    savedEntry = null;
    dirty = false;
    stale = '';
    displayFailure = '';
    trail = [];
    drillStack = [];
    renderer.root = null;
    renderer.submission = null;
    renderer.context = null;
    renderer.drilled = false;
    minimal?.crumbs([], false, false);
    layerPicker?.closePopup();
    layers.reset();
    assertionReport = null;
    lastDiagnostics = [];
    editor.reset();
    checks.clear('');
    if (el('check')) el('check').disabled = true;
    ruler.setActive(false);
    ruler.clearAll();
    layerPicker?.closePopup();
    layerPicker?.setActive(false);
    renderer.clear();
    syncTextSampledCue(false);
    ruler.syncUi();
    displayFilter.syncUi();
    cmd?.syncCompactAssertions?.();
    clearEntrySelectors();
    el('project').textContent = '';
    el('preset').textContent = '';
    el('digest').textContent = '';
    el('actual').textContent = '';
    el('crumb').replaceChildren();
    el('layers').replaceChildren();
    hierarchy(null);
    summaryRecords = null;
    artifactsHydrator.reset();
    sourceOnlyState = null;
    activeAssembly = null;
    activeMissingNetlists = [];
    lastDraftModules = [];
    syncAssemblyUi();
    renderSourceOnlyCard();
    renderMissingNetlistBanner();
    syncSummaryModal();
  }

  function currentResourceLibrary() {
    return desktop ? (session.resourceLibrary ?? { roots: [], searchPaths: [] }) : webResourceLibrary;
  }

  function pickWebNetlistFile() {
    return new Promise((resolve) => {
      const picker = document.createElement('input');
      picker.type = 'file';
      picker.accept = '.sp,.spi,.cir,.scs,.cdl,.net,.ckt,.subckt,.inc,.txt,*/*';
      let settled = false;
      const done = (val) => {
        if (settled) return;
        settled = true;
        resolve(val);
      };
      picker.onchange = async () => {
        const f = picker.files?.[0];
        if (!f) return done(null);
        try {
          done({ fileName: f.name, bytes: new Uint8Array(await f.arrayBuffer()) });
        } catch (err) {
          handleError(err);
          done(null);
        }
      };
      picker.oncancel = () => done(null);
      picker.click();
    });
  }

  function pickWebMountFolder() {
    return new Promise((resolve) => {
      const picker = document.createElement('input');
      picker.type = 'file';
      picker.multiple = true;
      picker.webkitdirectory = true;
      let settled = false;
      const done = (val) => {
        if (settled) return;
        settled = true;
        resolve(val);
      };
      picker.onchange = async () => {
        const list = picker.files ? [...picker.files] : [];
        if (!list.length) return done(null);
        try {
          const folderName = (list[0].webkitRelativePath || '').split('/')[0] || '';
          const files = {};
          for (const f of list) {
            const relFull = f.webkitRelativePath || f.name;
            const slash = relFull.indexOf('/');
            const rel = slash >= 0 ? relFull.slice(slash + 1) : relFull;
            if (!rel || rel.split('/').some((seg) => seg === '.git' || seg === '..')) continue;
            files[rel] = new Uint8Array(await f.arrayBuffer());
          }
          done({ files, label: folderName || t('已选目录', 'Selected folder') });
        } catch (err) {
          handleError(err);
          done(null);
        }
      };
      picker.oncancel = () => done(null);
      picker.click();
    });
  }

  function applyWebPathResolutionToInput(baseInput) {
    if (!baseInput || !wasmMountHelpers || baseInput.gdsFile) return baseInput;
    let next = baseInput;
    if (typeof wasmMountHelpers.applyWebGdsSearchPaths === 'function') {
      next = wasmMountHelpers.applyWebGdsSearchPaths(next, webResourceLibrary.searchPaths);
    }
    for (const name of Object.keys(next.pathNetlists ?? {})) {
      if (!next.userNetlists?.[name]) {
        try {
          next = wasmMountHelpers.applyWebNetlist(next, name, null, null, 'path');
        } catch {}
      }
    }
    const dr = workerDrafts ? workerDrafts(next) : null;
    const entryMod = dr?.modules?.[dr.entry] ?? dr?.modules?.[0];
    if (!entryMod?.text) return next;
    const res = wasmMountHelpers.resolveWebPathNetlists(next, entryMod.text, webResourceLibrary);
    for (const [name, hit] of res.unique) {
      try {
        next = wasmMountHelpers.applyWebNetlist(next, name, hit.label, hit.bytes, 'path', hit.meta ?? null);
      } catch {}
    }
    return next;
  }

  function guardDesktopUnsaved(message) {
    if (!desktop || !dirty) return Promise.resolve(true);
    return new Promise((resolve) => {
      confirmUnsaved(() => resolve(true), {
        message:
          message ||
          t(
            '更新装配将重新加载当前设计，当前源文件有未保存的更改。要在继续之前保存吗？',
            'Updating assembly will reload the design from disk, and the current source file has unsaved edits. Save before continuing?'
          ),
        onAbort: () => resolve(false)
      });
    });
  }

  async function applyDesktopAssemblyPatch(patch, { skipUnsavedGuard = false } = {}) {
    if (!desktop || channel) return;
    if (!skipUnsavedGuard && !(await guardDesktopUnsaved())) return;
    lockEditor();
    try {
      await run(async () => {
        try {
          await session.assembly(patch);
        } catch (err) {
          modal(err?.message || String(err));
          return;
        }
        layerPicker?.closePopup();
        layers.reset();
        recordings.handled = undefined;
        await replace(++version, null, { fitView: true });
        syncDesktopChrome();
      });
    } finally {
      unlockEditor();
    }
  }

  async function reloadWebAfterAssemblyChange() {
    if (workerDrafts && input) {
      const initial = workerDrafts(input);
      lastDraftModules = initial.modules;
      editor.load(initial.modules, initial.roots, initial.entry);
      entry = initial.modules.find((m) => m.readonly === false) ?? null;
    }
    await reload({ fitView: true });
  }

  async function applyMountChange(slotKey, pickedValue) {
    if (!slotKey || channel) return;
    if (desktop) {
      await applyDesktopAssemblyPatch({ mounts: { [slotKey]: pickedValue ?? null } });
      return;
    }
    if (!native && wasmMountHelpers && input) {
      try {
        input = wasmMountHelpers.applyWebMount(
          input,
          slotKey,
          pickedValue ? pickedValue.files : null,
          pickedValue ? pickedValue.label : ''
        );
      } catch (err) {
        modal(err?.message || String(err));
        return;
      }
      await reloadWebAfterAssemblyChange();
    }
  }

  async function applyNetlistChange(name, pickedValue) {
    if (!name || channel) return;
    if (desktop) {
      await applyDesktopAssemblyPatch({ netlist_map: { [name]: pickedValue ?? null } });
      return;
    }
    if (!native && wasmMountHelpers && input) {
      try {
        input = wasmMountHelpers.applyWebNetlist(
          input,
          name,
          pickedValue ? pickedValue.fileName : null,
          pickedValue ? pickedValue.bytes : null,
          'manual'
        );
      } catch (err) {
        modal(err?.message || String(err));
        return;
      }
      await reloadWebAfterAssemblyChange();
    }
  }

  async function pickAndApplyMount(slotKey, { remember = false } = {}) {
    if (!slotKey || channel) return;
    const slotLabel = slotKey.includes(':') ? slotKey.slice(slotKey.indexOf(':') + 1) : slotKey;
    if (desktop) {
      if (!(await guardDesktopUnsaved())) return;
      const dir = await session.pickMountFolder?.(slotLabel);
      if (!dir) return;
      if (remember) {
        await session.addResourceRoot?.(dir, null, [slotLabel]).catch(() => {});
      }
      await applyMountChange(slotKey, dir);
    } else if (!native) {
      const picked = await pickWebMountFolder();
      if (!picked) return;
      if (remember) {
        registerWebRoot(picked.label, picked.files, [slotLabel]);
      }
      await applyMountChange(slotKey, picked);
    }
  }

  async function mountCandidateRoot(slotKey, cand) {
    if (!slotKey || !cand || channel) return;
    if (desktop) {
      await applyMountChange(slotKey, cand.path);
    } else if (!native) {
      const root = webResourceLibrary.roots.find((r) => r.id === cand.id || r.label === cand.label);
      if (!root) return;
      await applyMountChange(slotKey, { files: root.files, label: root.label });
    }
  }

  async function pickAndApplyNetlist(name, defaultPath = '') {
    if (!name || channel) return;
    if (desktop) {
      if (!(await guardDesktopUnsaved())) return;
      const filePath = await session.pickNetlistFile?.(name, defaultPath);
      if (!filePath) return;
      await applyNetlistChange(name, filePath);
    } else if (!native) {
      const picked = await pickWebNetlistFile();
      if (!picked) return;
      await applyNetlistChange(name, picked);
    }
  }

  async function pickNetlistCandidate(name, cand) {
    if (!name || !cand || channel) return;
    if (desktop) {
      const candPath = typeof cand === 'string' ? cand : cand.path || cand.label;
      if (!candPath) return;
      await applyNetlistChange(name, candPath);
    } else if (!native) {
      let sp = null;
      let rel = '';
      if (typeof cand === 'object' && cand.id) {
        sp = webResourceLibrary.searchPaths.find((s) => s.id === cand.id);
        rel = cand.rel || '';
      } else {
        const candStr = String(cand);
        const slash = candStr.indexOf('/');
        const spLabel = slash > 0 ? candStr.slice(0, slash) : '';
        rel = slash > 0 ? candStr.slice(slash + 1) : candStr;
        sp = webResourceLibrary.searchPaths.find((s) => s.id === spLabel || s.label === spLabel);
      }
      const bytes = sp?.files?.[rel];
      if (!bytes) return;
      await applyNetlistChange(name, { fileName: rel.split('/').pop() || rel, bytes });
    }
  }

  function registerWebRoot(label, files, slots = []) {
    const cleanLabel = label || t('资源库', 'Library');
    const existing = webResourceLibrary.roots.find((r) => r.label === cleanLabel);
    if (existing) {
      existing.files = files;
      for (const s of slots) if (s && !existing.slots.includes(s)) existing.slots.push(s);
    } else {
      const id = 'web_root_' + (webResourceLibrary.roots.length + 1) + '_' + Date.now();
      webResourceLibrary.roots.push({ id, label: cleanLabel, path: cleanLabel, slots: [...slots], files });
    }
  }

  async function refreshActiveAssemblyAfterLibraryChange({ skipUnsavedGuard = false } = {}) {
    if (desktop) {
      syncAssemblyUi();
      if (session.opened && !scene?.readonlyGds && session.opened.kind !== 'gds') {
        await applyDesktopAssemblyPatch({ refresh_library: true }, { skipUnsavedGuard });
      } else {
        renderSourceOnlyCard();
        renderMissingNetlistBanner();
      }
      return;
    }
    if (!native && input && !input.gdsFile) {
      input = applyWebPathResolutionToInput(input);
      await reloadWebAfterAssemblyChange();
    } else {
      if (activeAssembly && wasmMountHelpers && input) {
        activeAssembly = wasmMountHelpers.buildWebAssembly(
          input,
          lastDraftModules,
          lastDiagnostics,
          activeMissingNetlists,
          webResourceLibrary
        );
      }
      syncAssemblyUi();
      renderSourceOnlyCard();
      renderMissingNetlistBanner();
    }
  }

  async function addResourceRootFlow() {
    if (channel) return;
    if (desktop) {
      const hasEditableProject = !!(session.opened && !scene?.readonlyGds && session.opened.kind !== 'gds');
      if (hasEditableProject && !(await guardDesktopUnsaved())) return;
      const dir = await session.pickResourceRootFolder?.();
      if (!dir) return;
      try {
        await session.addResourceRoot(dir);
      } catch (err) {
        modal(err?.message || String(err));
        return;
      }
      await refreshActiveAssemblyAfterLibraryChange({ skipUnsavedGuard: true });
    } else if (!native) {
      const picked = await pickWebMountFolder();
      if (!picked) return;
      registerWebRoot(picked.label, picked.files, []);
      await refreshActiveAssemblyAfterLibraryChange();
    }
  }

  async function removeResourceRootFlow(idOrPath) {
    if (!idOrPath || channel) return;
    if (desktop) {
      const hasEditableProject = !!(session.opened && !scene?.readonlyGds && session.opened.kind !== 'gds');
      if (hasEditableProject && !(await guardDesktopUnsaved())) return;
      try {
        await session.removeResourceRoot(idOrPath);
      } catch (err) {
        modal(err?.message || String(err));
        return;
      }
      await refreshActiveAssemblyAfterLibraryChange({ skipUnsavedGuard: true });
    } else if (!native) {
      webResourceLibrary.roots = webResourceLibrary.roots.filter((r) => r.id !== idOrPath && r.label !== idOrPath);
      await refreshActiveAssemblyAfterLibraryChange();
    }
  }

  async function addSearchPathFlow() {
    if (channel) return;
    if (desktop) {
      const hasEditableProject = !!(session.opened && !scene?.readonlyGds && session.opened.kind !== 'gds');
      if (hasEditableProject && !(await guardDesktopUnsaved())) return;
      const dir = await session.pickSearchPathFolder?.();
      if (!dir) return;
      try {
        await session.addSearchPath(dir);
      } catch (err) {
        modal(err?.message || String(err));
        return;
      }
      await refreshActiveAssemblyAfterLibraryChange({ skipUnsavedGuard: true });
    } else if (!native) {
      const picked = await pickWebMountFolder();
      if (!picked) return;
      webResourceLibrary.searchPaths.push({
        id: 'sp_' + nextWebSearchPathSeq++,
        label: picked.label,
        files: picked.files
      });
      await refreshActiveAssemblyAfterLibraryChange();
    }
  }

  async function removeSearchPathFlow(pathOrId) {
    if (!pathOrId || channel) return;
    if (desktop) {
      const hasEditableProject = !!(session.opened && !scene?.readonlyGds && session.opened.kind !== 'gds');
      if (hasEditableProject && !(await guardDesktopUnsaved())) return;
      try {
        await session.removeSearchPath(pathOrId);
      } catch (err) {
        modal(err?.message || String(err));
        return;
      }
      await refreshActiveAssemblyAfterLibraryChange({ skipUnsavedGuard: true });
    } else if (!native) {
      webResourceLibrary.searchPaths = webResourceLibrary.searchPaths.filter((s) => s.id !== pathOrId);
      await refreshActiveAssemblyAfterLibraryChange();
    }
  }

  async function exportEvalConfigFlow() {
    if (channel) return;
    if (desktop) {
      try {
        const saved = await session.exportEvalConfig();
        if (saved) el('state').textContent = t('已导出 eval-config.json：', 'Exported eval-config.json: ') + saved;
      } catch (err) {
        modal(err?.message || String(err));
      }
      return;
    }
    if (!native && wasmMountHelpers && input) {
      try {
        const text = wasmMountHelpers.exportWebEvalConfig(input);
        const usesVirtual = !!wasmMountHelpers.webEvalConfigUsesVirtualPaths?.(input, text);
        const blob = new Blob([text], { type: 'application/json;charset=utf-8' });
        const url = URL.createObjectURL(blob);
        const a = document.createElement('a');
        a.href = url;
        a.download = 'eval-config.json';
        a.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
        el('state').textContent = usesVirtual
          ? t(
              '已下载 eval-config.json（含浏览器虚拟路径；移回 CLI 使用时请替换为本机路径，或改用桌面版直接导出本机路径配置）',
              'Downloaded eval-config.json (contains browser virtual paths; replace with local paths for CLI use, or use Desktop Viewer to export native paths)'
            )
          : t('已下载 eval-config.json', 'Downloaded eval-config.json');
      } catch (err) {
        modal(err?.message || String(err));
      }
    }
  }

  function syncAssemblyUi() {
    editor.setAssemblyState?.(activeAssembly, currentResourceLibrary(), {
      hideResourceLibrary: !!channel,
      onMountCandidate: (slotKey, cand) => {
        void mountCandidateRoot(slotKey, cand);
      },
      onPickMount: (slotKey) => {
        void pickAndApplyMount(slotKey, { remember: rememberPickedRoot });
      },
      onRemoveMount: (slotKey) => {
        void applyMountChange(slotKey, null);
      },
      onPickNetlist: (name, defaultPath) => {
        void pickAndApplyNetlist(name, defaultPath);
      },
      onPickNetlistCandidate: (name, candPath) => {
        void pickNetlistCandidate(name, candPath);
      },
      onRemoveNetlist: (name) => {
        void applyNetlistChange(name, null);
      },
      onAddResourceRoot: () => {
        void addResourceRootFlow();
      },
      onRemoveResourceRoot: (idOrPath) => {
        void removeResourceRootFlow(idOrPath);
      },
      onAddSearchPath: () => {
        void addSearchPathFlow();
      },
      onRemoveSearchPath: (pathOrId) => {
        void removeSearchPathFlow(pathOrId);
      },
      onExportEvalConfig: () => {
        void exportEvalConfigFlow();
      }
    });
  }

  function renderMissingNetlistBanner() {
    const bar = el('missingNetlistBanner');
    if (!bar) return;
    const hide =
      !scene ||
      !!sourceOnlyState ||
      !!openProgressState ||
      !!channel ||
      !Array.isArray(activeMissingNetlists) ||
      activeMissingNetlists.length === 0;
    bar.hidden = hide;
    if (hide) {
      bar.replaceChildren();
      return;
    }
    bar.replaceChildren();
    const summaryList = activeMissingNetlists
      .map((m) => (m.declared_path ? `${m.name} (${m.declared_path})` : m.name))
      .join(', ');
    const head = node('div', '', 'missing-netlist-head');
    head.append(
      node('strong', t('⚠ 缺少网表 ', '⚠ Missing netlist ') + summaryList + '：'),
      node(
        'span',
        t(
          '当前仅预览几何，网表参数断言与导出已停用。',
          'Geometry preview only; netlist parameter assertions and GDS export are disabled.'
        )
      )
    );
    bar.append(head);

    const canPatch = activeAssembly ? !!activeAssembly.can_patch_netlists : !native;
    const acts = node('div', '', 'missing-netlist-actions');
    for (const item of activeMissingNetlists) {
      if (!canPatch || item.manifest_bound) continue;
      if (Array.isArray(item.candidates) && item.candidates.length >= 2) {
        acts.append(node('small', t(`${item.name} 候选：`, `${item.name} candidates:`)));
        const labelCounts = new Map();
        for (const cand of item.candidates) {
          const raw = typeof cand === 'string' ? cand : cand?.label || cand?.id || '';
          const shortName = String(raw).split(/[\\/]/).slice(-2).join('/');
          labelCounts.set(shortName, (labelCounts.get(shortName) ?? 0) + 1);
        }
        const seenCounts = new Map();
        for (const cand of item.candidates) {
          const raw = typeof cand === 'string' ? cand : cand?.label || cand?.id || '';
          const shortName = String(raw).split(/[\\/]/).slice(-2).join('/');
          const idx = (seenCounts.get(shortName) ?? 0) + 1;
          seenCounts.set(shortName, idx);
          const btnLabel = (labelCounts.get(shortName) ?? 0) > 1 ? `${shortName} (#${idx})` : shortName;
          const titleText = typeof cand === 'string' ? cand : cand?.id ? `${raw} (${cand.id})` : raw;
          const cBtn = button(
            acts,
            btnLabel,
            () => {
              void pickNetlistCandidate(item.name, cand);
            },
            titleText
          );
          cBtn.className = 'primary';
        }
      }
      const chooseBtn = button(acts, t(`选择 ${item.name} 网表…`, `Choose ${item.name} Netlist…`), () => {
        void pickAndApplyNetlist(item.name, item.declared_path || '');
      });
      if (!Array.isArray(item.candidates) || item.candidates.length < 2) chooseBtn.className = 'primary';
    }
    button(acts, t('添加搜索路径…', 'Add Search Path…'), () => {
      void addSearchPathFlow();
    });
    bar.append(acts);
  }

  function renderSourceOnlyCard() {
    if (!sourceOnlyOverlay) {
      sourceOnlyOverlay = node('div', '', 'source-only-overlay');
      sourceOnlyOverlay.id = 'sourceOnlyCard';
      sourceOnlyOverlay.hidden = true;
      el('stage')?.append(sourceOnlyOverlay);
    }
    const hide = !sourceOnlyState || !!scene || (desktop && !session.opened) || !!openProgressState;
    sourceOnlyOverlay.hidden = hide;
    if (hide) return;

    sourceOnlyOverlay.replaceChildren();
    const card = node('div', '', 'source-only-card');
    const asm = sourceOnlyState.assembly ?? activeAssembly;
    const missing = Array.isArray(asm?.missing_mounts) ? asm.missing_mounts : [];
    const missingNets = Array.isArray(asm?.missing_netlists) ? asm.missing_netlists : [];
    const manualMounts = Array.isArray(asm?.mounts) ? asm.mounts.filter((m) => m.source === 'manual') : [];
    const manualNetlists = Array.isArray(asm?.netlists) ? asm.netlists.filter((n) => n.source === 'manual') : [];
    const canPickMounts = !!asm?.can_patch_mounts && !channel;
    const canPickNetlists = !!asm?.can_patch_netlists && !channel;
    const canRetry = (!native && !!input) || (desktop && !!session.opened);
    const cardInfo = describeSourceOnlyCard(
      { ...sourceOnlyState, assembly: asm },
      { canPick: canPickMounts || canPickNetlists, canRetry, readonly: !!channel || !entry },
      t
    );

    if (cardInfo.showMissingDeps) {
      card.append(node('h3', cardInfo.title), node('p', cardInfo.description, 'mut'));

      const list = node('div', '', 'source-only-mounts');
      missing.forEach((item, idx) => {
        const slot = item.slot || item.key;
        const key = item.key || slot;
        const row = node('div', '', 'source-only-mount-row' + (item.from_diagnostic ? ' required' : ''));
        const top = node('div', '', 'source-only-mount-top');
        const meta = node('div', '', 'source-only-mount-meta');
        const label =
          item.root && item.root !== 'workspace' && key.includes(':') ? `${item.root} · @${slot}` : `@${slot}`;
        meta.append(
          node('code', label),
          node(
            'small',
            item.from_diagnostic
              ? t('当前求值缺少此槽位（E4-9）', 'Required by current evaluation (E4-9)')
              : t('源码 load() 引用了此槽位', 'Referenced by load() in source'),
            'mut'
          )
        );
        top.append(meta);
        if (canPickMounts) {
          const actions = node('div', '', 'source-only-mount-actions');
          const pickBtn = button(actions, t('浏览新目录…', 'Browse Folder…'), () => {
            void pickAndApplyMount(key, { remember: rememberPickedRoot });
          });
          const hasMatchedCand = Array.isArray(item.candidates) && item.candidates.some((c) => c.matched);
          if ((idx === 0 || item.from_diagnostic) && !hasMatchedCand) pickBtn.className = 'primary';
          pickBtn.prepend(icon('folder'));
          top.append(actions);
        }
        row.append(top);
        if (canPickMounts && Array.isArray(item.candidates) && item.candidates.length > 0) {
          const candsWrap = node('div', '', 'source-only-candidates');
          for (const cand of item.candidates) {
            const matchHint =
              Array.isArray(cand.matched_files) && cand.matched_files.length
                ? ` (${cand.matched_files[0]})`
                : '';
            const cBtn = button(
              candsWrap,
              (cand.matched ? '✓ ' : '') + (cand.label || cand.path) + matchHint,
              () => {
                void mountCandidateRoot(key, cand);
              },
              cand.path || cand.label
            );
            cBtn.className = 'source-only-cand-btn' + (cand.matched ? ' matched primary' : '');
          }
          row.append(candsWrap);
        }
        list.append(row);
      });

      if (missing.length > 0 && canPickMounts) {
        const rememberLabel = node('label', '', 'source-only-remember');
        const cb = document.createElement('input');
        cb.type = 'checkbox';
        cb.checked = rememberPickedRoot;
        cb.onchange = () => {
          rememberPickedRoot = cb.checked;
        };
        rememberLabel.append(
          cb,
          node('span', t('浏览新目录时记住到资源库', 'Remember newly browsed folder in Resource Library'))
        );
        list.append(rememberLabel);
      }

      missingNets.forEach((item, idx) => {
        const netName = item.name;
        const defPath = item.declared_path || item.default_path || '';
        const row = node('div', '', 'source-only-mount-row' + (item.from_diagnostic ? ' required' : ''));
        const top = node('div', '', 'source-only-mount-top');
        const meta = node('div', '', 'source-only-mount-meta');
        meta.append(
          node('code', t('网表 ', 'netlist ') + netName + (defPath ? ` (${defPath})` : '')),
          node(
            'small',
            item.from_diagnostic
              ? t('当前求值需要读取此网表内容（E14-1）', 'Evaluation reads netlist contents (E14-1)')
              : t('@entry 声明需要此网表文件', 'Declared by @entry netlists'),
            'mut'
          )
        );
        top.append(meta);
        if (canPickNetlists && !item.manifest_bound) {
          const actions = node('div', '', 'source-only-mount-actions');
          const pickBtn = button(actions, t(`选择 ${netName} 网表…`, `Choose ${netName} Netlist…`), () => {
            void pickAndApplyNetlist(netName, defPath);
          });
          if ((missing.length === 0 && idx === 0) || item.from_diagnostic) pickBtn.className = 'primary';
          pickBtn.prepend(icon('file'));
          button(actions, t('添加搜索路径…', 'Add PATH…'), () => {
            void addSearchPathFlow();
          });
          top.append(actions);
        }
        row.append(top);
        if (canPickNetlists && !item.manifest_bound && Array.isArray(item.candidates) && item.candidates.length >= 2) {
          const candsWrap = node('div', '', 'source-only-candidates');
          const labelCounts = new Map();
          for (const cand of item.candidates) {
            const raw = typeof cand === 'string' ? cand : cand?.label || cand?.id || '';
            const shortName = String(raw).split(/[\\/]/).slice(-2).join('/');
            labelCounts.set(shortName, (labelCounts.get(shortName) ?? 0) + 1);
          }
          const seenCounts = new Map();
          for (const cand of item.candidates) {
            const raw = typeof cand === 'string' ? cand : cand?.label || cand?.id || '';
            const shortName = String(raw).split(/[\\/]/).slice(-2).join('/');
            const cIdx = (seenCounts.get(shortName) ?? 0) + 1;
            seenCounts.set(shortName, cIdx);
            const btnLabel = (labelCounts.get(shortName) ?? 0) > 1 ? `${shortName} (#${cIdx})` : shortName;
            const titleText = typeof cand === 'string' ? cand : cand?.id ? `${raw} (${cand.id})` : raw;
            const cBtn = button(
              candsWrap,
              btnLabel,
              () => {
                void pickNetlistCandidate(netName, cand);
              },
              titleText
            );
            cBtn.className = 'source-only-cand-btn matched';
          }
          row.append(candsWrap);
        }
        list.append(row);
      });
      card.append(list);
    } else {
      card.append(node('h3', cardInfo.title), node('p', cardInfo.description, 'mut'));
      if (cardInfo.showRetry) {
        const actRow = node('div', '', 'source-only-actions');
        const retryBtn = button(actRow, t('重试', 'Retry'), () => {
          retryBtn.disabled = true;
          sourceOnlyState = null;
          renderSourceOnlyCard();
          void reload({ fitView: true, freshOpen: true, forceRefresh: desktop });
        });
        retryBtn.className = 'primary source-only-retry';
        card.append(actRow);
      }
      if (cardInfo.kind === 'source-only' && entryList.length > 1 && !activeEntry && !channel) {
        const entryRow = node('div', '', 'source-only-entries');
        for (const name of entryList) {
          const b = button(entryRow, `@entry ${name}`, () => switchEntry(name));
          b.className = 'primary';
        }
        card.append(entryRow);
      }
    }

    if (manualMounts.length > 0 || manualNetlists.length > 0) {
      const mountedBox = node('div', '', 'source-only-mounts');
      for (const m of manualMounts) {
        const row = node('div', '', 'source-only-mount-row');
        const top = node('div', '', 'source-only-mount-top');
        const meta = node('div', '', 'source-only-mount-meta');
        const label = m.key && m.key.includes(':') ? m.key.replace(':', ' · @') : '@' + (m.slot || m.key);
        meta.append(node('code', label), node('small', String(m.path || ''), 'mut'));
        meta.title = String(m.path || '');
        top.append(meta);
        if (canPickMounts) {
          const actions = node('div', '', 'source-only-mount-actions');
          button(actions, t('更改', 'Change'), () => {
            void pickAndApplyMount(m.key, { remember: rememberPickedRoot });
          });
          button(actions, t('移除', 'Remove'), () => {
            void applyMountChange(m.key, null);
          });
          top.append(actions);
        }
        row.append(top);
        mountedBox.append(row);
      }
      for (const n of manualNetlists) {
        const row = node('div', '', 'source-only-mount-row');
        const top = node('div', '', 'source-only-mount-top');
        const meta = node('div', '', 'source-only-mount-meta');
        meta.append(node('code', t('网表 ', 'netlist ') + n.name), node('small', String(n.resolved_path || ''), 'mut'));
        meta.title = String(n.resolved_path || '');
        top.append(meta);
        if (canPickNetlists) {
          const actions = node('div', '', 'source-only-mount-actions');
          button(actions, t('更改', 'Change'), () => {
            void pickAndApplyNetlist(n.name, n.declared_path || '');
          });
          button(actions, t('移除', 'Remove'), () => {
            void applyNetlistChange(n.name, null);
          });
          top.append(actions);
        }
        row.append(top);
        mountedBox.append(row);
      }
      card.append(mountedBox);
    }

    if (sourceOnlyState.message) {
      card.append(node('p', sourceOnlyState.message, 'source-only-diag'));
    }

    sourceOnlyOverlay.append(card);
  }

  async function closeDesktopToWelcome() {
    if (!desktop) return;
    await session.closeTarget().catch(() => {});
    resetToWelcomeState();
    banner('');
    el('state').textContent = t('就绪 · 请打开 .lyk / .gds 文件或工作区', 'Ready · Open a .lyk / .gds file or workspace');
    syncOpenedGds();
    await syncDesktopMenu(true);
    syncDesktopChrome();
  }

  function syncOpenedGds() {
    if (!desktop) return;
    const activeRef = session.opened?.kind === 'gds' ? session.opened : null;
    editor.setOpenedGds(session.openedGds ?? [], activeRef, {
      isWindows: !!session.isWindows,
      onSelect: (item) => {
        if (!item?.path || sameDesktopPath(item, session.opened)) return;
        openDesktopPath(item.path);
      },
      onRemove: (item) => {
        if (!item?.path) return;
        desktopRemoveGds(item);
      }
    });
  }

  async function desktopAddGdsFiles() {
    if (!desktop) return;
    const paths = await session.pickOpenGdsFiles();
    if (!paths.length) return;
    const entries = paths.map((p) => ({
      path: p,
      displayName: p.split(/[\\/]/).filter(Boolean).pop() || p
    }));
    await session.addOpenedGds(entries);
    syncOpenedGds();
    await openDesktopPath(paths[0]);
  }

  async function desktopRemoveGds(target) {
    const targetPath = typeof target === 'string' ? target : target?.path;
    if (!desktop || !targetPath) return;
    const prevList = session.openedGds ?? [];
    const idx = prevList.findIndex((item) => sameDesktopPath(item, target));
    const wasActive = session.opened?.kind === 'gds' && sameDesktopPath(session.opened, target);
    if (!wasActive) {
      await session.removeOpenedGds(targetPath);
      syncOpenedGds();
      return;
    }
    const remainingCandidates = prevList.filter((item) => !sameDesktopPath(item, target));
    if (remainingCandidates.length > 0) {
      const next = remainingCandidates[Math.min(Math.max(0, idx), remainingCandidates.length - 1)];
      const switched = await openDesktopPath(next.path);
      if (!switched?.ok) {
        syncOpenedGds();
        return;
      }
      await session.removeOpenedGds(targetPath);
      syncOpenedGds();
    } else {
      await closeDesktopToWelcome();
      await session.removeOpenedGds(targetPath);
      syncOpenedGds();
    }
  }

  function renderWelcome() {
    if (channel || panelMode || (!desktop && native)) return;
    if (!desktopWelcome) {
      desktopWelcome = node('div', '', 'desktop-welcome');
      desktopWelcome.id = 'desktopWelcome';
      el('stage').append(desktopWelcome);
    }
    const hideWelcome = desktop
      ? !!session.opened || !!openProgressState
      : !!scene || !!replacing || webWelcomeDismissed;
    desktopWelcome.hidden = hideWelcome;
    if (hideWelcome) return;
    desktopWelcome.replaceChildren();
    const card = node('div', '', 'desktop-welcome-card');
    const brandRow = node('div', '', 'desktop-welcome-brand');
    const markSvg = (el('brandLogo') ?? el('mark'))?.cloneNode(true);
    if (markSvg) {
      markSvg.removeAttribute('id');
      markSvg.removeAttribute('hidden');
      markSvg.removeAttribute('aria-hidden');
      brandRow.append(markSvg);
    }
    const titles = node('div', '', 'desktop-welcome-titles');
    titles.append(
      node('h2', 'Laylark Viewer'),
      node(
        'p',
        desktop
          ? t('Laylark 0.2 · 本机离线桌面端', 'Laylark 0.2 · Offline Native Desktop')
          : t('Laylark 0.2 · 浏览器在线查看器', 'Laylark 0.2 · WebAssembly Browser Viewer'),
        'mut'
      )
    );
    brandRow.append(titles);
    if (desktop && cacheSettings.enabled) {
      const label = t('缓存与内存设置', 'Cache & Memory Settings');
      const gear = button(brandRow, '⚙', cacheSettings.openDialog, label);
      gear.id = 'welcomeCache';
      gear.setAttribute('aria-label', label);
    }

    const actions = node('div', '', 'desktop-welcome-actions');
    const openFileBtn = button(
      actions,
      t('打开文件…', 'Open File…'),
      () => (desktop ? desktopOpenFile() : el('files')?.click())
    );
    openFileBtn.id = 'welcomeOpenFile';
    openFileBtn.className = 'primary';
    openFileBtn.prepend(icon('file'));
    const openFolderBtn = button(
      actions,
      t('打开文件夹 / 工作区…', 'Open Folder / Workspace…'),
      () => (desktop ? desktopOpenFolder() : el('dir')?.click())
    );
    openFolderBtn.id = 'welcomeOpenFolder';
    openFolderBtn.prepend(icon('folder'));
    const openManifestBtn = button(
      actions,
      t('打开清单 (TOA)…', 'Open Manifest (TOA)…'),
      () => (desktop ? desktopOpenManifest() : el('manifestFile')?.click())
    );
    openManifestBtn.id = 'welcomeOpenManifest';
    openManifestBtn.prepend(icon('file'));
    if (!desktop) {
      const openUrlBtn = button(actions, t('打开 URL…', 'Open URL…'), () => webActions?.openUrl?.());
      openUrlBtn.id = 'welcomeOpenUrl';
      openUrlBtn.prepend(icon('globe'));
    }
    const openClipBtn = button(actions, t('从剪贴板加载…', 'Load from Clipboard…'), () => openClipboardFlow());
    openClipBtn.id = 'welcomeOpenClipboard';
    openClipBtn.prepend(icon('code'));

    const cardChildren = [brandRow, actions];
    if (desktop) {
      const recentBox = node('div', '', 'desktop-welcome-recent');
      recentBox.id = 'welcomeRecent';
      const recentHead = node('div', '', 'desktop-welcome-recent-head');
      recentHead.append(node('h4', t('最近打开', 'Recent Files')));
      const recentList = (Array.isArray(session.recent) ? session.recent : []).filter(
        (item) => item && typeof item === 'object' && typeof item.path === 'string' && item.path.trim().length > 0
      );
      if (recentList.length) {
        const clearBtn = button(recentHead, t('清除', 'Clear'), () => desktopClearRecent());
        clearBtn.id = 'welcomeClearRecent';
      }
      recentBox.append(recentHead);
      if (!recentList.length) {
        recentBox.append(node('p', t('暂无最近打开的设计。', 'No recent designs yet.'), 'mut'));
      } else {
        for (const item of recentList) {
          const displayName =
            typeof item.displayName === 'string' && item.displayName.trim().length > 0 ? item.displayName : item.path;
          const entryTag = typeof item.entryName === 'string' && item.entryName.trim().length > 0 ? item.entryName : null;
          const row = button(recentBox, '', () => openDesktopPath(item.path, entryTag), item.path);
          row.className = 'desktop-recent-row';
          const rowItems = [
            icon(item.kind === 'folder' ? 'folder' : 'file'),
            node('strong', displayName + (entryTag ? ' · @entry ' + entryTag : ''))
          ];
          if (item.kind === 'gds') {
            rowItems.push(node('span', 'GDS', 'recent-kind-tag'));
          }
          rowItems.push(node('small', item.path, 'mut'));
          row.append(...rowItems);
        }
      }
      cardChildren.push(recentBox);
    }

    const hint = node(
      'p',
      desktop
        ? t(
            '可将 .lyk 源文件、.gds 版图文件、eval-config.json、TOA 工作区封套或工作区文件夹拖放到窗口中打开。所有求值、检查与导出均在本地完成，零网络外发。',
            'Drag & drop a .lyk source file, .gds layout file, eval-config.json, TOA workspace envelope, or workspace folder anywhere in this window. All evaluation, checks, and exports stay strictly offline.'
          )
        : t(
            '可将 .lyk 源文件、独立 .gds 版图、TOA 工作区封套 (.json) 或工作区文件夹拖放到窗口中打开；也支持通过菜单「文件 ▸ 打开」加载公开 HTTPS URL 或剪贴板内容。',
            'Drag & drop a .lyk source file, standalone .gds layout, TOA workspace envelope (.json), or workspace folder anywhere in this window, or use File ▸ Open for HTTPS URLs and clipboard text.'
          ),
      'desktop-welcome-hint mut'
    );
    cardChildren.push(hint);
    card.append(...cardChildren);
    desktopWelcome.append(card);
  }

  function applyDesktopMenuEnabled() {
    if (!desktop) return;
    const hasDesign = !!session.opened;
    const readonlyGds = !!scene?.readonlyGds || session.opened?.kind === 'gds';
    const readonlyEnvelope = !!scene?.envelope || session.opened?.kind === 'envelope';
    const readonlyClipboard = !!scene?.readonlyClipboard || session.opened?.kind === 'clipboard';
    const editable = hasDesign && !readonlyGds && !readonlyEnvelope && !readonlyClipboard && (!!scene || !!entry);
    session.setMenuEnabled('export-gds', hasDesign && !readonlyGds && !!scene && !stale && activeMissingNetlists.length === 0);
    session.setMenuEnabled('edit-source', editable);
    session.setMenuEnabled('apply-edit', editable);
    session.setMenuEnabled('save-file', editable && !el('save').disabled);
    session.setMenuEnabled('discard-changes', editable && dirty);
    session.setMenuEnabled('find-source', hasDesign && !readonlyGds);
    session.setMenuEnabled('goto-line', hasDesign && !readonlyGds);
    session.setMenuEnabled('find-layout', hasDesign && !readonlyGds && !!scene);
    session.setMenuEnabled('reload', hasDesign && !readonlyEnvelope);
    session.setMenuEnabled(
      'run-summary',
      hasDesign && (!!summaryRecords || artifactsState === 'loading' || artifactsState === 'error')
    );
  }

  function syncDesktopMenu(force = false) {
    if (!desktop) return Promise.resolve();
    const hasDesign = !!session.opened;
    const readonlyGds = !!scene?.readonlyGds || session.opened?.kind === 'gds';
    const readonlyEnvelope = !!scene?.envelope || session.opened?.kind === 'envelope';
    const entries = hasDesign && !readonlyGds && !readonlyEnvelope ? [...entryList] : [];
    const curEntry = hasDesign && !readonlyGds && !readonlyEnvelope && activeEntry ? activeEntry : null;
    const lang = ui.language();
    const sig = JSON.stringify([lang, hasDesign, entries, curEntry, readonlyGds, readonlyEnvelope]);
    if (!force && sig === lastDesktopMenuSig) {
      applyDesktopMenuEnabled();
      return Promise.resolve();
    }
    lastDesktopMenuSig = sig;
    const seq = ++menuSyncSeq;
    session.readonlyEnvelope = readonlyEnvelope;
    return session.syncMenu(lang, hasDesign, entries, curEntry, readonlyGds).then(() => {
      if (seq === menuSyncSeq) applyDesktopMenuEnabled();
    });
  }

  function syncDesktopChrome() {
    if (!desktop) return;
    const hasDesign = !!session.opened;
    session.setDirty(dirty);
    const name = session.opened?.displayName || '';
    const entryTag = activeEntry ? ' (' + activeEntry + ')' : '';
    const title = hasDesign ? (dirty ? '• ' : '') + name + entryTag + ' — Laylark Viewer' : 'Laylark Viewer';
    session.setTitle(title);
    document.title = title;
    syncDesktopMenu(false);
    renderWelcome();
    renderSourceOnlyCard();
    renderMissingNetlistBanner();
  }

  function confirmUnsaved(onProceed, opts = {}) {
    if (!dirty) {
      onProceed('clean');
      return;
    }
    let dialog = el('unsavedModal');
    if (!dialog) {
      dialog = document.createElement('dialog');
      dialog.id = 'unsavedModal';
      const h = document.createElement('h3');
      const p = document.createElement('p');
      p.id = 'unsavedText';
      const form = document.createElement('form');
      form.method = 'dialog';
      const cancelBtn = document.createElement('button');
      cancelBtn.value = 'cancel';
      const discardBtn = document.createElement('button');
      discardBtn.value = 'discard';
      const saveBtn = document.createElement('button');
      saveBtn.value = 'save';
      saveBtn.className = 'primary';
      form.append(cancelBtn, discardBtn, saveBtn);
      dialog.append(h, p, form);
      document.body.append(dialog);
    }
    if (dialog.open) {
      opts.onAbort?.();
      return;
    }
    dialog.querySelector('h3').textContent = opts.title || t('未保存的更改', 'Unsaved Changes');
    el('unsavedText').textContent =
      opts.message ||
      t('当前源文件有尚未保存的更改。要在继续之前保存吗？', 'The current source file has unsaved edits. Save before continuing?');
    dialog.querySelector('button[value="cancel"]').textContent = opts.cancelLabel || t('取消', 'Cancel');
    dialog.querySelector('button[value="discard"]').textContent = opts.discardLabel || t('不保存', "Don't Save");
    dialog.querySelector('button[value="save"]').textContent = opts.saveLabel || t('保存', 'Save');
    dialog.returnValue = 'cancel';
    dialog.onclose = () => {
      if (dialog.returnValue === 'discard') {
        dirty = false;
        editor.setEditing(false);
        syncDesktopChrome();
        onProceed('discard');
      } else if (dialog.returnValue === 'save') {
        let proceeded = false;
        run(async () => {
          const ok = await saveActiveEntry({ allowInactiveTab: true });
          if (ok && !dirty) {
            proceeded = true;
            onProceed('save');
          }
        }).finally(() => {
          if (!proceeded) opts.onAbort?.();
        });
      } else {
        opts.onAbort?.();
      }
    };
    dialog.showModal();
  }

  let editorLocks = 0;

  function lockEditor() {
    editorLocks++;
    editor.setLocked(true);
  }

  function unlockEditor() {
    editorLocks = Math.max(0, editorLocks - 1);
    if (editorLocks === 0) {
      editor.setLocked(false);
      syncDesktopChrome();
      changed();
    }
  }

  function openDesktopPath(path, entryName = null, approval = null) {
    if (!desktop || !path) return Promise.resolve({ ok: false });
    const execute = (reason = 'clean') => {
      const mySeq = ++openTargetSeq;
      if (openProgressState) session.cancelOpen?.();
      lockEditor();
      let outcome = { ok: false };
      return run(async () => {
        try {
          if (mySeq !== openTargetSeq) return;
          const prevState = el('state').textContent;
          const fileName = path.split(/[\\/]/).filter(Boolean).pop() || path;
          const isGdsTarget = /\.(?:gds|gdsii|gds2)$/i.test(path);
          el('state').textContent = isGdsTarget ? t('正在打开…', 'Opening…') : t('求值渲染中…', 'Evaluating & rendering…');
          showOpenProgress({
            fileName,
            stage: isGdsTarget ? 'checking_cache' : 'evaluating',
            indeterminate: true
          });
          if (desktopWelcome) desktopWelcome.hidden = true;
          let curApproval = approval;
          for (let attempt = 0; attempt < 2; attempt++) {
            let reply = null;
            let pendingInspection = null;
            try {
              reply = await session.openTarget(path, entryName, curApproval);
            } catch (err) {
              if (mySeq !== openTargetSeq) return;
              if (attempt === 0 && err.approvalRequired && err.inspection) {
                pendingInspection = err.inspection;
              } else {
                hideOpenProgress();
                const isCancelled = err.status === 499 || err.error === 'cancelled';
                outcome = { ok: false, cancelled: isCancelled };
                if (err.restored && session.opened) {
                  savedEntry = null;
                  recordings.handled = undefined;
                  await syncDesktopMenu(true);
                  await replace(++version, null, { fitView: false });
                  syncOpenedGds();
                  syncDesktopChrome();
                  if (isCancelled) banner(t('已取消打开', 'Open cancelled'));
                  else modal(err.message);
                  return;
                }
                if (session.opened && !err.activeCleared) {
                  if (reason === 'discard') {
                    await replace(++version, null, { fitView: false });
                  } else {
                    el('state').textContent = prevState;
                    if (isCancelled) banner(t('已取消打开', 'Open cancelled'));
                  }
                  syncOpenedGds();
                  syncDesktopChrome();
                  if (!isCancelled) modal(err.message);
                  return;
                }
                resetToWelcomeState();
                if (err.diagnostics?.length) editor.diagnostics(err.diagnostics);
                banner(isCancelled ? '' : err.message);
                el('state').textContent = isCancelled
                  ? t('已取消打开', 'Open cancelled')
                  : err.message;
                syncOpenedGds();
                await syncDesktopMenu(true);
                syncDesktopChrome();
                if (!isCancelled) modal(err.message);
                return;
              }
            }
            if (mySeq !== openTargetSeq) return;
            if (!pendingInspection && reply?.approvalRequired && reply.inspection && attempt === 0) {
              pendingInspection = reply.inspection;
            }
            if (pendingInspection) {
              hideOpenProgress();
              el('state').textContent = prevState;
              const approved = await envelopeApproval.prompt({
                inspection: pendingInspection,
                sourceName: fileName
              });
              if (mySeq !== openTargetSeq) return;
              if (!approved) {
                await session.cancelPendingEnvelope?.();
                outcome = { ok: false, cancelled: true };
                if (reason === 'discard' && session.opened) {
                  await replace(++version, null, { fitView: false });
                } else if (session.opened) {
                  banner(t('已取消打开工作区封套', 'Workspace envelope open cancelled'));
                }
                syncOpenedGds();
                syncDesktopChrome();
                return;
              }
              const origins = pendingInspection.remoteOrigins ?? pendingInspection.remote_origins ?? [];
              const envSha = pendingInspection.envelopeSha256 ?? pendingInspection.envelope_sha256 ?? null;
              const hasLocal = !!(pendingInspection.hasLocal ?? pendingInspection.has_local);
              curApproval = {
                approvedOrigins: Array.isArray(origins) ? origins : [],
                envelopeSha256: typeof envSha === 'string' ? envSha : null,
                approvedLocal: hasLocal
              };
              el('state').textContent = t('正在打开…', 'Opening…');
              showOpenProgress({ fileName, stage: 'building', indeterminate: true });
              if (desktopWelcome) desktopWelcome.hidden = true;
              continue;
            }
            break;
          }
          if (mySeq !== openTargetSeq) return;
          editor.setEditing(false);
          savedEntry = null;
          dirty = false;
          stale = '';
          displayFailure = '';
          layerPicker?.closePopup();
          layers.reset();
          clearEntrySelectors();
          recordings.handled = undefined;
          showOpenProgress({ fileName, stage: 'drawing', indeterminate: true });
          await replace(++version, null, { fitView: true });
          if (mySeq === openTargetSeq) hideOpenProgress();
          syncOpenedGds();
          syncDesktopChrome();
          outcome = { ok: true };
        } finally {
          if (mySeq === openTargetSeq) hideOpenProgress();
          unlockEditor();
        }
      }).then(() => outcome);
    };
    if (dirty) {
      return new Promise((resolve) => {
        confirmUnsaved((reason) => resolve(execute(reason)), {
          onAbort: () => resolve({ ok: false, cancelled: true })
        });
      });
    }
    return execute('clean');
  }

  async function desktopOpenFile() {
    if (!desktop) return;
    const path = await session.pickOpenFile();
    if (path) await openDesktopPath(path);
  }

  async function desktopOpenFolder() {
    if (!desktop) return;
    const path = await session.pickOpenFolder();
    if (path) await openDesktopPath(path);
  }

  async function desktopOpenManifest() {
    if (!desktop) return;
    const path = await session.pickOpenManifest();
    if (path) await openDesktopPath(path);
  }

  function openDesktopClipboard(kind, text, approval = null) {
    if (!desktop || !text) return Promise.resolve({ ok: false });
    const fileName = kind === 'json' ? 'clipboard.json' : 'clipboard.lyk';
    const execute = (reason = 'clean') => {
      const mySeq = ++openTargetSeq;
      if (openProgressState) session.cancelOpen?.();
      lockEditor();
      let outcome = { ok: false };
      return run(async () => {
        try {
          if (mySeq !== openTargetSeq) return;
          const prevState = el('state').textContent;
          el('state').textContent = t('求值渲染中…', 'Evaluating & rendering…');
          showOpenProgress({ fileName, stage: 'evaluating', indeterminate: true });
          if (desktopWelcome) desktopWelcome.hidden = true;
          let curApproval = approval;
          for (let attempt = 0; attempt < 2; attempt++) {
            let reply = null;
            let pendingInspection = null;
            try {
              reply = await session.openClipboard(kind, text, curApproval);
            } catch (err) {
              if (mySeq !== openTargetSeq) return;
              if (attempt === 0 && err.approvalRequired && err.inspection) {
                pendingInspection = err.inspection;
              } else {
                hideOpenProgress();
                const isCancelled = err.status === 499 || err.error === 'cancelled';
                outcome = { ok: false, cancelled: isCancelled };
                if (err.restored && session.opened) {
                  savedEntry = null;
                  recordings.handled = undefined;
                  await syncDesktopMenu(true);
                  await replace(++version, null, { fitView: false });
                  syncOpenedGds();
                  syncDesktopChrome();
                  if (isCancelled) banner(t('已取消打开', 'Open cancelled'));
                  else modal(err.message);
                  return;
                }
                if (session.opened && !err.activeCleared) {
                  if (reason === 'discard') {
                    await replace(++version, null, { fitView: false });
                  } else {
                    el('state').textContent = prevState;
                    if (isCancelled) banner(t('已取消打开', 'Open cancelled'));
                  }
                  syncOpenedGds();
                  syncDesktopChrome();
                  if (!isCancelled) modal(err.message);
                  return;
                }
                resetToWelcomeState();
                if (err.diagnostics?.length) editor.diagnostics(err.diagnostics);
                banner(isCancelled ? '' : err.message);
                el('state').textContent = isCancelled ? t('已取消打开', 'Open cancelled') : err.message;
                syncOpenedGds();
                await syncDesktopMenu(true);
                syncDesktopChrome();
                if (!isCancelled) modal(err.message);
                return;
              }
            }
            if (mySeq !== openTargetSeq) return;
            if (!pendingInspection && reply?.approvalRequired && reply.inspection && attempt === 0) {
              pendingInspection = reply.inspection;
            }
            if (pendingInspection) {
              hideOpenProgress();
              el('state').textContent = prevState;
              const approved = await envelopeApproval.prompt({
                inspection: pendingInspection,
                sourceName: fileName
              });
              if (mySeq !== openTargetSeq) return;
              if (!approved) {
                await session.cancelPendingEnvelope?.();
                outcome = { ok: false, cancelled: true };
                if (reason === 'discard' && session.opened) {
                  await replace(++version, null, { fitView: false });
                } else if (session.opened) {
                  banner(t('已取消打开工作区封套', 'Workspace envelope open cancelled'));
                }
                syncOpenedGds();
                syncDesktopChrome();
                return;
              }
              const origins = pendingInspection.remoteOrigins ?? pendingInspection.remote_origins ?? [];
              const envSha = pendingInspection.envelopeSha256 ?? pendingInspection.envelope_sha256 ?? null;
              const hasLocal = !!(pendingInspection.hasLocal ?? pendingInspection.has_local);
              curApproval = {
                approvedOrigins: Array.isArray(origins) ? origins : [],
                envelopeSha256: typeof envSha === 'string' ? envSha : null,
                approvedLocal: hasLocal
              };
              el('state').textContent = t('正在打开…', 'Opening…');
              showOpenProgress({ fileName, stage: 'building', indeterminate: true });
              if (desktopWelcome) desktopWelcome.hidden = true;
              continue;
            }
            break;
          }
          if (mySeq !== openTargetSeq) return;
          editor.setEditing(false);
          savedEntry = null;
          dirty = false;
          stale = '';
          displayFailure = '';
          layerPicker?.closePopup();
          layers.reset();
          clearEntrySelectors();
          recordings.handled = undefined;
          showOpenProgress({ fileName, stage: 'drawing', indeterminate: true });
          await replace(++version, null, { fitView: true });
          if (mySeq === openTargetSeq) hideOpenProgress();
          syncOpenedGds();
          syncDesktopChrome();
          outcome = { ok: true };
        } finally {
          if (mySeq === openTargetSeq) hideOpenProgress();
          unlockEditor();
        }
      }).then(() => outcome);
    };
    if (dirty) {
      return new Promise((resolve) => {
        confirmUnsaved((reason) => resolve(execute(reason)), {
          onAbort: () => resolve({ ok: false, cancelled: true })
        });
      });
    }
    return execute('clean');
  }

  async function openClipboardFlow() {
    if (channel || panelMode) return;
    const picked = await clipboardDialog.prompt();
    if (!picked) return;
    if (desktop) {
      await openDesktopClipboard(picked.kind, picked.text);
    } else if (!native) {
      await webActions?.openClipboard?.(picked);
    }
  }

  async function desktopClearRecent() {
    if (!desktop) return;
    await session.clearRecent();
    renderWelcome();
  }

  async function desktopExportGds() {
    if (!desktop) return;
    if (scene?.readonlyGds) {
      modal(
        t(
          '当前文件本身为只读外部 GDS，无需再次导出。',
          'The opened file is already a read-only external GDS.'
        )
      );
      return;
    }
    if (activeMissingNetlists.length > 0) {
      const names = activeMissingNetlists.map((m) => m.name).join(', ');
      modal(
        t(
          `当前设计缺少网表（${names}），处于只读几何预览模式，已停用 GDS 导出。请先提供全部缺失网表。`,
          `Cannot export GDS while netlists are missing (${names}). Provide all required netlists first.`
        )
      );
      return;
    }
    try {
      const saved = await session.exportGds();
      if (saved) el('state').textContent = t('已导出 GDS：', 'Exported GDS: ') + saved;
    } catch (err) {
      modal(err.message);
    }
  }

  const isClipboardSession = () =>
    !!session.opened &&
    (session.opened.kind === 'clipboard' || session.opened.path === 'clipboard://clipboard.json');
  const cacheSettings = createCacheSettingsController({
    session,
    desktop,
    embedded: !!channel,
    hasDesign: () => !!session.opened && !isClipboardSession(),
    scopeReadout,
    precisionAvailable:!native || !!session.supportsRgbaStream,
    gpuStats:()=>scene?.rgbaMode ? renderer.rgbaSurface : renderer.pool,
    onThresholdChange(_,modeChanged) {
      const mode=cacheSettings.current().engineMode;
      if (modeChanged) setRenderPreference(mode==='vectors'?1:mode==='auto'?0:2,mode);
      else if (currentRecording()) { modeVersion++; schedule(); }
    },
    onReload: () => {
      if (desktop && session.opened?.path && !isClipboardSession()) {
        openDesktopPath(session.opened.path, session.opened.entryName ?? null);
      }
    },
    modal
  });

  if (session.bitmap) cacheSettings.syncMode('direct');
  else {
    const mode=cacheSettings.current().engineMode;
    session.preference=mode==='vectors'?1:['direct','cached'].includes(mode)?2:0;
    session.bitmap=session.preference===2;
  }
  async function updateMemory() {
    const pill = el('memPill');
    if (!cacheSettings.enabled || !pill || renderer.dragging) return;
    const stats = await session.memoryStats?.();
    const gpu=scene?.rgbaMode ? renderer.rgbaSurface : renderer.pool;
    const { text, title } = memoryStatus(stats,gpu);
    pill.textContent = text;
    pill.title = title;
    pill.hidden = false;
    pill.onclick = cacheSettings.openDialog;
  }

  const agentBridge = desktop && !channel
    ? (await import('./render/agent-bridge.js')).createAgentBridgeController({
        session,
        desktop,
        embedded: !!channel,
        getApi: () => window.laylarkViewer,
        getLang: () => document.documentElement.lang || 'en'
      })
    : { enabled: false, openDialog() {}, handleExecEvent() {}, handleStoppedEvent() {}, syncStatus() {}, relabel() {} };

  minimal = createMinimal({
    layers, listStyles, setStyle, ascend, ruler, embedded: !!channel,
    onChange() {
      ui.menu.close();
      displayFilter?.closeTextFontPopover?.();
      if (minimal.active()) {
        layerPicker?.closePopup?.();
        layerPicker?.setActive?.(false);
      }
      if (!minimal.active() && !channel) docks.layout();
      cmd?.syncCompactAssertions?.();
      if (!minimal.active() && !channel) displayFilter?.syncMarksButton?.();
      resize();
      changed();
    }
  });
  cmd = commands({
    panel: panelMode,
    minimal,
    ui,
    docks,
    editor,
    renderer,
    session,
    hasPending: () => !!pending,
    grid,
    colorScheme,
    dimming,
    cacheSettings,
    agentBridge,
    openFileAssociations: () => {
      if (desktop && !channel) void openFileAssociationsDialog(session);
    },
    checkForUpdates: () => {
      if (desktop && !channel) void checkForUpdates(session);
    },
    ruler,
    layerPicker,
    displayFilter,
    channel,
    native,
    desktopActions: desktop
      ? {
          openFile: desktopOpenFile,
          openFolder: desktopOpenFolder,
          clearRecent: desktopClearRecent,
          exportGds: desktopExportGds,
          hasMissingNetlists: () => activeMissingNetlists.length > 0
        }
      : null,
    openActions: desktop
      ? {
          openFile: desktopOpenFile,
          openFolder: desktopOpenFolder,
          openManifest: desktopOpenManifest,
          openClipboard: () => openClipboardFlow()
        }
      : !native
        ? {
            openFile: () => el('files')?.click(),
            openFolder: () => el('dir')?.click(),
            openManifest: () => el('manifestFile')?.click(),
            openUrl: () => webActions?.openUrl?.(),
            openClipboard: () => openClipboardFlow()
          }
        : null,
    schedule,
    setRenderPreference,
    modal,
    openSummary,
    clear,
    reloadDesign: requestReload,
    discardChanges,
    canDiscard: () => (native ? dirty : hasWorkerEdits()),
    canDescend: () => !!(scene && renderer.sel?.path?.[trail.length]),
    canAscend: () => !!(scene && (trail.length > 0 || renderer.root != null || renderer.context != null)),
    refreshLanguage() {
      minimal?.sync();
      cmd.syncCompactAssertions?.();
      editor.labels();
      checks.translate();
      cmd.syncGridDialog();
      cmd.syncDepthControl();
      ruler.relabel();
      layerPicker?.relabel();
      layers.relabel();
      displayFilter.relabel();
      agentBridge.relabel();
      syncTextSampledCue();
      syncArtifactsStatus();
      dimming.syncDialog();
      cacheSettings.syncDialog();
      envelopeApproval.syncDialog();
      openUrlDialog.syncDialog();
      clipboardDialog.syncDialog();
      if (openProgressState) showOpenProgress(openProgressState);
      if (el('summaryModal').open) syncSummaryModal();
      if (desktop) {
        syncOpenedGds();
        renderWelcome();
        syncDesktopMenu(true);
      } else if (!native && !channel && !panelMode) {
        renderWelcome();
      }
      syncAssemblyUi();
      renderSourceOnlyCard();
      renderMissingNetlistBanner();
      if (scene) {
        style();
        crumbs();
        updateRenderReadout();
      }
    },
    refreshCanvas() {
      colorScheme.syncTheme();
      if (scene) style();
      else renderer.frame();
    },
    descendInPlace,
    descendDirect,
    ascend,
    onLayerShortcut: (e) => (scene ? layerEditor.handleShortcut(e) : false)
  });

  document.addEventListener('contextmenu', (e) => {
    if (e.defaultPrevented) return;
    if (shouldAllowNativeContextMenu(e.target)) return;
    e.preventDefault();
  });

  el('fit').onclick = () => {
    renderer.fit();
    schedule();
  };
  el('styles').onclick = () => el('styleFile').click();
  if (el('exportStyles')) {
    el('exportStyles').onclick = () => Promise.resolve(layerEditor.exportStyles()).catch(handleError);
  }
  el('styleFile').onchange = async (e) => {
    try {
      const f = e.target.files[0];
      if (!f) return;
      const doc = JSON.parse(await f.text());
      e.target.value = '';
      layerPicker?.closePopup();
      layers.reset({ keepSearch: true });
      styles = [{ level: doc && typeof doc === 'object' && 'use' in doc ? 'project' : 'pdk', name: f.name, doc }];
      if (scene) style();
    } catch (err) {
      handleError(err);
    }
  };

  async function conflict() {
    const status = await session.status();
    const disk = await session.file(entry);
    el('overwrite').disabled = disk.readonly !== false || status.stale || status.base !== status.recorded_base;
    el('conflictText').textContent =
      logical(entry) +
      ' · ' +
      t(
        '磁盘文件已变化。覆盖将替换该版本。取消保留草稿。',
        'File changed on disk. Overwrite replaces this version. Cancel keeps your draft.'
      );
    const dialog = el('conflict');
    dialog.returnValue = 'cancel';
    dialog.onclose = () => {
      if (dialog.returnValue === 'reload') reload();
      if (dialog.returnValue === 'overwrite' && !el('overwrite').disabled) {
        base = status.base;
        run(() => saveActiveEntry({ allowInactiveTab: true }));
      }
    };
    dialog.showModal();
  }

  async function saveActiveEntry({ allowInactiveTab = false } = {}) {
    if (!native) {
      if (editor.active?.readonly !== false) return false;
      const a = document.createElement('a');
      a.download = editor.active.file;
      a.href = URL.createObjectURL(new Blob([editor.active.text]));
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 1000);
      if (editor.active.path) baselineText.set(editor.active.path, editor.active.text);
      return true;
    }
    if (!entry || entry.readonly !== false) return false;
    if (!allowInactiveTab && editor.active !== entry) return false;
    const text = entry.text;
    const saved = await session.save(base, text);
    base = saved.saved;
    savedEntry = { key: logical(entry), base: saved.saved, text };
    dirty = text !== entry.text;
    syncDesktopChrome();
    if (!dirty && scene && base === scene.recordedBase && !stale) checks.setStale(false);
    else if (!dirty && scene) {
      stale = 'Stale · waiting for recording';
      banner(stale);
    }
    el('state').textContent = scene
      ? t('已保存 · 等待录制', 'Saved · waiting for recording')
      : t('已保存 · 正在重新求值…', 'Saved · re-evaluating…');
    if (desktop && !dirty && !scene) {
      setTimeout(() => {
        if (!dirty && !scene && session.opened) reload({ forceRefresh: true });
      }, 0);
    }
    return !dirty;
  }

  el('save').onclick = () => run(() => saveActiveEntry());

  let lastDpr = devicePixelRatio || 1, lastW = Math.round(overlay.clientWidth),
    lastH = Math.round(overlay.clientHeight);
  function resize() {
    const w = Math.round(overlay.clientWidth),
      h = Math.round(overlay.clientHeight);
    if (w === lastW && h === lastH && lastDpr === (devicePixelRatio || 1)) return;
    lastDpr = devicePixelRatio || 1;
    lastW = w;
    lastH = h;
    if (scene) {
      renderer.frame();
      if (!renderer.dragging) schedule();
    }
  }
  new ResizeObserver(resize).observe(overlay);
  window.addEventListener('resize', resize);

  const renderModes = ['auto', 'vectors', 'coverage'];
  const dialog = () => document.querySelector('dialog[open]');
  function selection(hit) {
    if (!hit) return null;
    return {
      kind: hit.kind, node: hit.si, cell: scene.structs[hit.si].name, ordinal: hit.el ?? null,
      root: hit.root, path: hit.path, box: hit.wb, layers: hit.layers ?? []
    };
  }
  function snapshot() {
    const modal = dialog(), view = liveView(), names = hierarchyNames();
    const approximate = scene?.rgbaMode ? !!(pending || viewTimer || !scene.centerDone || scene.incomplete) : !!scene && !pending?.visibleHD && (scene.simplified || scene.coarse || scene.layers.some((_, i) =>
      isLayerShown(i) && !['ready', 'ready-empty'].includes(scene.slots?.[i]?.status)));
    return {
      minimal: minimal.active(), busy: !!(viewTimer || activeDraw),
      dialog: modal ? { title: modal.querySelector('h2,h3')?.textContent ?? '', text: modal.innerText } : null,
      design: {
        loaded: !!scene, entryFile: scene?.entryFile ?? null, entryName: activeEntry || null, entries: entryList,
        evalConfig: scene?.input?.evalConfig ?? null, revision: scene?.revision ?? null,
        readonly: !!(scene?.readonlyGds || scene?.envelope || scene?.readonlyClipboard || scene?.input?.readonly || !entry)
      },
      hierarchy: {
        roots: scene?.roots.map((id, i) => ({ id: scene.ids[i], node: id, name: scene.structs[id].name })) ?? [],
        root: scene?.ids[renderer.submission ?? 0] ?? null, rootName: names[0] ?? null, path: names.slice(1),
        inPlace: !!renderer.context, maxDepth: renderer.maxDepth
      },
      view: { ...view, bounds: renderer.viewArea(view.width, view.height),
        dbuUm: dbuFactor(scene?.dbuUm), gridUm: dbuFactor(scene?.gridUm) },
      layers: layers.snapshot(), selected: selection(renderer.sel), pickMode: el('mode').value,
      objectFilter: displayFilter.current,
      render: {
        backend: renderer.gl ? 'webgl2' : 'canvas2d', mode: renderModes[session.preference],
        actual: !scene ? null : scene.coverage ? 'coverage' : 'vectors', approximate
      },
      problems: editor.problemCounts(), assertions: assertionReport,
      settings: {
        background: ui.canvasTheme(), uiTheme: ui.uiTheme(), language: ui.language(),
        grid: grid.shown, dimming: dimSettings, ruler: ruler.active, layerPick: layerPicker.active,
        textFixedSize: displayFilter.textFixedSize,
        textSettings: displayFilter.textSettings
      }
    };
  }

  function cellRoute(name, local = false) {
    const id = scene.cells.ids.find(i => scene.structs[i].name === name);
    if (id == null) rejectCommand('not-found', 'Unknown cell');
    let { root, path } = scene.cells.route(id);
    const start = renderer.context?.si ?? renderer.root;
    if (local && start != null) {
      const matches = root === renderer.submission && trail.every((step, i) => path[i]?.child === step.child);
      const suffix = matches ? path.slice(trail.length) : scene.cells.pathFrom(start, id);
      if (!suffix) rejectCommand('disabled', 'Cell outside current hierarchy');
      root = renderer.submission;
      path = [...trail, ...suffix];
    }
    return { node: id, root, path, ordinal: null, kind: 'inst', layers: [] };
  }

  function setView({ center, bounds, box, cell, zoom, factor = 1, padding = 0.04 }) {
    if (cell) {
      box = occurrence(scene, cellRoute(cell, true), trail.length, null, renderer.context?.m).wb;
      if (!box) rejectCommand('disabled', 'Cell bounds unavailable');
    }
    let { cx, cy, s } = renderer.view;
    if (bounds || box) {
      const [x, y, X, Y] = bounds ?? box;
      cx = (x + X) / 2;
      cy = (y + Y) / 2;
      s = (1 - 2 * padding) * Math.min(overlay.clientWidth / Math.max(1, X - x), overlay.clientHeight / Math.max(1, Y - y));
    } else if (center) [cx, cy] = center;
    renderer.view = { cx, cy, s: renderer.clampScale(zoom ?? s * factor) };
    renderer.frame();
    schedule();
  }

  function goCell({ name, inPlace }) {
    const { node, root, path } = cellRoute(name, inPlace);
    if (!inPlace || !path.length) {
      if (!canScopeDirect(node)) rejectCommand('unsupported', 'Direct descent unavailable');
      visit(root, path);
      return;
    }
    if (!canScopeInPlace()) rejectCommand('unsupported', 'In-place descent unavailable');
    let nav = navState();
    for (const step of path.slice(trail.length)) {
      nav = descendStep(nav, scene.structs, step, root, 'inplace');
      if (!nav) rejectCommand('unsupported', 'Placement unavailable');
    }
    applyNav(nav);
  }

  function setSetting({ name, value }) {
    if (name === 'grid') cmd.toggleGrid(value);
    else if (name === 'dimming') {
      dimming.applyStored({ ...dimSettings, onSelect: !!value, onInPlace: !!value,
        mode: typeof value === 'string' ? value : dimSettings.mode });
      dimming.persist();
    } else cmd.dispatch(({ language: 'lang-', background: 'canvas-', uiTheme: 'ui-' })[name] + value);
  }

  function enabled(id) {
    if (panelMode && ['open-file', 'save-file', 'export-gds'].includes(id)) return false;
    if (['toggle-minimal', 'toggle-grid', 'toggle-ruler', 'toggle-layer-pick', 'set-object-filter', 'set-setting', 'set-pick-mode', 'open-file'].includes(id)) return true;
    if (!scene || !currentRecording() || stale || dirty) return false;
    if (id === 'ascend') return !!(trail.length || renderer.root != null || renderer.context);
    if (id === 'descend') return !!renderer.sel?.path?.[trail.length];
    if (id === 'run-assertions') return !el('check').disabled;
    if (id === 'find') return !!editor.active && !scene.readonlyGds;
    if (id === 'export-gds') return desktop && !scene.readonlyGds;
    if (id === 'save-file') return !el('save').disabled;
    return true;
  }

  async function execute(id, a, hooks) {
    let result;
    switch (id) {
      case 'list-layers': return layers.snapshot();
      case 'list-styles': return listStyles();
      case 'list-cells': {
        const query = a.query?.toLowerCase() ?? '', matches = [];
        for (const node of scene.cells.ids) {
          const { name, bbox } = scene.structs[node];
          if (name.toLowerCase().includes(query)) matches.push({ node, name, box: bbox });
          if (matches.length >= (a.limit ?? 100)) break;
        }
        return matches;
      }
      case 'export-png': return exportPng(renderer, awaitPresented, a, hooks);
      case 'run-assertions':
        if (a.root !== undefined && !scene.ids.includes(a.root)) rejectCommand('not-found', 'Unknown root');
        return scheduler.exclusive(() => runAssertions(a));
      case 'find': result = await findText(a.text, a.limit); break;
      case 'fit': case 'zoom-in': case 'zoom-out': case 'toggle-minimal': cmd.dispatch(id); break;
      case 'set-view': case 'focus': setView(a); break;
      case 'go-cell': goCell(a); break;
      case 'descend': {
        const depth = trail.length;
        if (a.inPlace === false) descendDirect();
        else descendInPlace();
        if (trail.length === depth) rejectCommand('unsupported', 'Descent unavailable');
        break;
      }
      case 'ascend':
        if (a.depth != null && a.depth >= trail.length) rejectCommand('invalid-args', 'Expected an ancestor depth');
        ascend(a.depth);
        break;
      case 'set-depth': cmd.setDisplayDepth(a.depth); break;
      case 'pick': case 'select': {
        if (a.clear) { clear(); return null; }
        await awaitPresented();
        if (a.cell) {
          if (!await inspect(cellRoute(a.cell, true), capture())) rejectCommand('disabled', 'Cell not visible');
          return selection(renderer.sel);
        }
        const box = a.box ?? [a.x, a.y, a.x, a.y];
        const pickBox = box.map((v, i) => i < 2 ? Math.floor(v) : Math.ceil(v));
        return selection(await pick(pickBox, capture(), null, false, { ...a, agent: true, exactBox: !!a.box }));
      }
      case 'pick-layers': {
        await awaitPresented();
        return await layerPicker.queryAtPoint([a.x, a.y]);
      }
      case 'clear-selection': clear(); return null;
      case 'set-pick-mode':
        if (el('mode').value !== a.mode) el('mode').click();
        return a.mode;
      case 'set-layer': {
        if (a.disabled !== undefined) {
          let ldKey = null;
          if (a.layer !== undefined) {
            ldKey = Array.isArray(a.layer) ? a.layer.join('/') : a.layer;
          } else {
            const ent = renderer.res?.entries?.[a.entryIndex];
            if (ent?.layers?.length === 1) {
              ldKey = scene.layers[ent.layers[0]]?.ld?.join('/') ?? null;
            }
          }
          if (!ldKey || !scene.layers.some(l => l.ld.join('/') === ldKey)) rejectCommand('not-found', 'Unknown layer');
          layerEditor.setDisabled(ldKey, a.disabled);
          break;
        }
        const disabledState = a.layer !== undefined ? layers.isDisabledByLayer(a.layer) : layers.isDisabled(a.entryIndex);
        if (disabledState === true) rejectCommand('disabled', 'Layer is disabled');
        const found = a.layer !== undefined ? layers.setByLayer(a.layer, a)
          : a.visible !== undefined ? layers.setVisible(a.entryIndex, a.visible) : layers.solo(a.entryIndex, a.solo);
        if (!found) rejectCommand('not-found', 'Unknown layer');
        break;
      }
      case 'all-layers-on': case 'all-layers-off': layers.setAll(id === 'all-layers-on', { ignoreSearch: true }); break;
      case 'set-style':
        if (!listStyles().some(s => s.name === a.name)) rejectCommand('not-found', 'Unknown style');
        setStyle(a.name);
        break;
      case 'set-render-mode': setRenderPreference(renderModes.indexOf(a.mode)); break;
      case 'set-object-filter': {
        const disabled = displayFilter.disabledReason?.(a);
        if (disabled) rejectCommand('disabled', disabled);
        displayFilter.apply(a);
        result = displayFilter.current;
        break;
      }
      case 'set-setting': setSetting(a); break;
      case 'toggle-grid': cmd.toggleGrid(); break;
      case 'toggle-ruler': ruler.toggle(); break;
      case 'toggle-layer-pick': layerPicker.toggle(); break;
      default: rejectCommand('unsupported', 'No handler');
    }
    if (scene && !stale && !dirty) await awaitPresented();
    return result;
  }

  let bridge;
  if (!channel) {
    agent = createAgentAPI({
      shell: options.shellName ?? options.shell ?? (desktop ? 'desktop' : native ? 'serve' : 'web'), snapshot, execute,
      locked: () => minimal.locked, enabled,
      busy: () => !!(dialog() || renderer.dragging || editorLocks || (!pending?.rgba && (replacing || openProgressState || pending?.replacement))),
      checked: key => ({ grid: grid.shown, ruler: ruler.active, layerPick: layerPicker.active, minimal: minimal.active() })[key]
    });
    if (options.minimalLocked) minimal.setMinimalLocked(true);
    bridge = Object.freeze({
      ...(panelMode && {
        minimal, listStyles, clearWorkspace: resetToWelcomeState,
        navigation: () => structuredClone(navState()),
        restoreNavigation: nav => applyNav({ ...nav, restoreView: nav.view })
      }),
      loadWorkspace, awaitPresented, setMinimalLocked: minimal.setMinimalLocked,
      mountPanelControls: minimal.mountPanelControls, registerCommentExtension: agent.registerCommentExtension,
      setExportCapture: agent.setExportCapture
    });
    window.laylarkViewer = agent.api;
    renderer.onDraw = changed;
    layers.subscribe(changed);
    ui.onUiTheme(changed);
    ui.onCanvasTheme(changed);
    new MutationObserver(changed).observe(document.body, { attributes: true, subtree: true, attributeFilter: ['open'] });
    options.onReady?.(bridge);
  }


  if (desktop) updateMemory();
  if (native) {
    if (desktop) {
      const prefs = boot.settings ?? {};
      if (!params.get('lang') && typeof prefs.language === 'string') {
        ui.setLanguage(prefs.language);
        minimal?.sync();
        cmd.modeLabel();
        cmd.gridLabel();
        cmd.syncDepthControl();
        cmd.syncCompactAssertions?.();
        cmd.syncGridDialog();
        checks.translate();
        cacheSettings.syncDialog();
        ruler.relabel();
        layerPicker?.relabel();
        layers.relabel();
        displayFilter.relabel();
        agentBridge.relabel();
        syncTextSampledCue();
      syncArtifactsStatus();
        docks.layout();
      }
      if (!params.get('theme') && typeof prefs.uiTheme === 'string') ui.setUiTheme(prefs.uiTheme);
      if (!params.get('canvas') && typeof prefs.canvasTheme === 'string') {
        ui.setCanvasTheme(prefs.canvasTheme);
        colorScheme.syncTheme();
      }
      if (prefs.gridSettings && typeof prefs.gridSettings === 'object') {
        const gs = prefs.gridSettings;
        if (typeof gs.shown === 'boolean') grid.shown = gs.shown;
        if (gs.grid) Object.assign(grid.grid, gs.grid);
        if (gs.dbu) Object.assign(grid.dbu, gs.dbu);
        if (gs.origin) Object.assign(grid.origin, gs.origin);
        if (gs.axes) Object.assign(grid.axes, gs.axes);
        cmd.gridLabel();
        cmd.syncGridDialog();
      }
      if (prefs.dimSettings && typeof prefs.dimSettings === 'object') {
        dimming.applyStored(prefs.dimSettings);
      }
      if (prefs.performance && typeof prefs.performance === 'object') {
        cacheSettings.applyStored(prefs.performance);
      }
      if (typeof prefs.textFixedSize === 'boolean') {
        displayFilter.setTextFixedSize(prefs.textFixedSize, { persist: false });
      }
      if (prefs.textSettings && typeof prefs.textSettings === 'object') {
        displayFilter.setTextSettings(prefs.textSettings, { persist: false });
      }
      if (
        typeof prefs.stylePreset === 'string' ||
        (prefs.layerOverrides && typeof prefs.layerOverrides === 'object') ||
        (prefs.layerShortcuts && typeof prefs.layerShortcuts === 'object')
      ) {
        layerEditor.applyStored(prefs);
      }
      if (el('addGdsBtn') && !channel) {
        el('addGdsBtn').hidden = false;
        el('addGdsBtn').onclick = () => desktopAddGdsFiles();
      }
      syncOpenedGds();
      syncAssemblyUi();
      await syncDesktopMenu(true);
      syncDesktopChrome();
      await session.onEvent('open-progress', (ev) => {
        if (openProgressState && ev && typeof ev === 'object') showOpenProgress(ev);
      });
      await session.onEvent('agent-bridge-exec', (ev) => {
        if (ev && typeof ev === 'object') void agentBridge.handleExecEvent(ev);
      });
      await session.onEvent('agent-bridge-stopped', (ev) => {
        agentBridge.handleStoppedEvent(ev);
      });
      void agentBridge.syncStatus();
      await session.onEvent('menu', (id) => {
        if (typeof id === 'string') cmd.dispatch(id);
      });
      await session.onEvent('switch-entry', (name) => {
        if (typeof name === 'string' && name) switchEntry(name);
      });
      await session.onEvent('open-recent', (item) => {
        if (item?.path) openDesktopPath(item.path, item.entryName ?? null);
      });
      await session.onEvent('close-requested', () => {
        confirmUnsaved(() => session.quit());
      });
      await session.onEvent('desktop-drop-hover', (hovering) => {
        document.body.classList.toggle('drop-hover', !!hovering);
      });
      let incomingOpenQueue = Promise.resolve();
      const normalizeIncomingPaths = (rawPaths) =>
        Array.isArray(rawPaths) ? rawPaths.filter((p) => typeof p === 'string' && p.trim()) : [];
      const handleIncomingDesktopPaths = async (rawPaths) => {
        const paths = normalizeIncomingPaths(rawPaths);
        if (!paths.length) return;
        const chosen =
          paths.find((p) => /(?:^|[\\/])eval-config\.json$/i.test(p)) ??
          paths.find((p) => /\.lyk$/i.test(p)) ??
          paths.find((p) => /\.(?:gds|gdsii|gds2)$/i.test(p)) ??
          paths.find((p) => /\.json$/i.test(p)) ??
          paths[0];
        const gdsPaths = paths.filter((p) => /\.(?:gds|gdsii|gds2)$/i.test(p));
        if (gdsPaths.length > 1 && chosen === gdsPaths[0]) {
          await session
            .addOpenedGds(
              gdsPaths.map((p) => ({
                path: p,
                displayName: p.split(/[\\/]/).filter(Boolean).pop() || p
              }))
            )
            .catch(() => {});
          syncOpenedGds();
        }
        if (chosen) await openDesktopPath(chosen);
      };
      const enqueueIncomingDesktopPaths = (rawPaths) => {
        const paths = normalizeIncomingPaths(rawPaths);
        if (!paths.length) return;
        if (!dirty && !dialog() && openProgressState) session.cancelOpen?.();
        incomingOpenQueue = incomingOpenQueue
          .catch(() => {})
          .then(() => handleIncomingDesktopPaths(paths));
      };
      await session.onEvent('desktop-drop', (paths) => {
        enqueueIncomingDesktopPaths(paths);
      });
      await session.onOpenedFiles((paths) => {
        enqueueIncomingDesktopPaths(paths);
      });
      await revealStartup();
      if (boot.initialTarget?.path) {
        await openDesktopPath(boot.initialTarget.path, boot.initialTarget.entryName ?? null);
      } else {
        el('state').textContent = t('就绪 · 请打开 .lyk / .gds 文件或工作区', 'Ready · Open a .lyk / .gds file or workspace');
        renderWelcome();
      }
      await session.openEventsReady();
    } else {
      try {
        await reload();
      } finally {
        await revealStartup();
      }
    }
    const poll = async () => {
      if (stopped) return;
      if (desktop && !scheduler.busy) updateMemory();
      if (!renderer.dragging && !scheduler.busy && (!desktop || session.opened)) {
        try {
          await scheduler.step(3, async () => {
            if (stopped || scheduler.hasHighPriority || (desktop && !session.opened)) return;
            const s = await session.status();
            if (desktop && (s.epoch !== session.epoch || !session.opened)) return;
            if (s.no_recording) {
              if (recordings.changed(s) && !dirty) reload();
              else if (dirty && recordings.changed(s)) {
                stale = 'Stale · disk changed, unsaved edits retained';
                banner(stale);
                syncDesktopChrome();
              }
            } else if (s.stale || (dirty && recordings.changed(s))) {
              stale =
                'Stale · ' +
                (s.stale ? 'evaluation failed, showing last good recording' : 'disk changed, unsaved edits retained');
              banner(stale);
              checks.setStale(true);
              if (s.stale) {
                editor.diagnostics(s.diagnostics?.length ? s.diagnostics : [{ message: stale }]);
                changed();
              }
              syncDesktopChrome();
            } else if (recordings.changed(s)) reload();
            else if (displayFailure) banner('Stale · ' + displayFailure);
            else if (stale && !dirty && scene && s.base === s.recorded_base) {
              stale = '';
              savedEntry = null;
              checks.setStale(false);
              banner('');
              editor.diagnostics(lastDiagnostics);
              changed();
              syncDesktopChrome();
            }
          });
        } catch (e) {
          handleError(e);
        }
      }
      setTimeout(poll, desktop ? 800 : 1200);
    };
    setTimeout(poll, desktop ? 800 : 1200);
  } else {
    const {
      project,
      drafts,
      extractMissingMounts,
      applyWebMount,
      extractMissingNetlists,
      applyWebNetlist,
      applyWebGdsSearchPaths,
      resolveWebPathNetlists,
      buildWebAssembly,
      exportWebEvalConfig,
      webEvalConfigUsesVirtualPaths
    } = await import('./shells/wasm.js');
    workerDrafts = drafts;
    wasmMountHelpers = {
      extractMissingMounts,
      applyWebMount,
      extractMissingNetlists,
      applyWebNetlist,
      applyWebGdsSearchPaths,
      resolveWebPathNetlists,
      buildWebAssembly,
      exportWebEvalConfig,
      webEvalConfigUsesVirtualPaths
    };
    syncAssemblyUi();
    if (channel) {
      channel.listen(({ type, data }) =>
        run(async () => {
          if (type === 'load') {
            workspace++;
            return replace(
              ++version,
              (callOpts) => {
                const files = typeof data?.source === 'string' ? { 'main.lyk': data.source } : data?.files;
                if (
                  !files ||
                  Array.isArray(files) ||
                  typeof files !== 'object' ||
                  !Object.values(files).every((v) => typeof v === 'string')
                )
                  throw Error('Expected UTF-8 files');
                callOpts.input = project(files);
              },
              { fitView: true, resetLayers: true, preloadDrafts: true, freshOpen: true }
            );
          }
          if (type === 'load_envelope') {
            workspace++;
            const rev = ++version;
            return replace(
              rev,
              async (callOpts) => {
                const materialized = await materializeEnvelope(data.envelope, {
                  mode: 'embed',
                  attachments: data.attachments
                });
                if (rev !== version) return;
                callOpts.input = materialized;
              },
              { fitView: true, resetLayers: true, preloadDrafts: true, freshOpen: true }
            );
          }
          if (!scene) throw Error('Load a workspace first');
          if (stale && type !== 'fit' && type !== 'view') throw Error(stale);
          if (type === 'check') {
            if (data?.root !== undefined && !scene.ids.includes(data.root)) throw Error('Unknown top');
            return check(data?.root, data?.level);
          }
          if (type === 'fit') renderer.fit();
          else if (type === 'view') {
            const { cx, cy, s } = data;
            if (
              ![cx, cy, s].every(Number.isFinite) ||
              Math.max(Math.abs(cx), Math.abs(cy)) > Number.MAX_SAFE_INTEGER ||
              s < 1e-7 ||
              s > 1e4
            )
              throw Error('Invalid viewport');
            renderer.view = { cx, cy, s };
            renderer.frame();
          } else if (type === 'layer') {
            if (!Array.isArray(data.layer) || data.layer.length !== 2 || !data.layer.every(Number.isInteger))
              throw Error('Expected layer pair');
            const index = scene.layers.findIndex((l) => String(l.ld) === String(data.layer));
            const entry = renderer.res.entries.findIndex((e) => e.layers.includes(index));
            const box = el('layers').querySelector('input[data-entry="' + entry + '"]') ?? el('layers').querySelectorAll('input')[entry];
            if (!box || typeof data.visible !== 'boolean') throw Error('Unknown layer');
            box.checked = data.visible;
            box.onchange();
          } else if (type === 'select' || type === 'highlight') {
            if (type === 'select') return pick(data.box, capture(), null, true, { exactBox: true });
            renderer.setMarks([data.box]);
          } else throw Error('Unknown command');
          if (type !== 'layer' && type !== 'highlight') schedule();
        })
      );
      await revealStartup();
      return;
    }

    function showEvalConfigWebGuidance(name = 'eval-config.json') {
      const msg = t(
        `检测到本地工作区配置 ${name}（引用相对目录路径）。\n\n浏览器无法凭单个 JSON 文件读取本地磁盘目录，请采用以下方式之一：\n1. 使用「文件 ▸ 打开 ▸ 打开文件夹 / 工作区…」选择包含 eval-config.json 的整个目录；\n2. 使用 toa lay export --mode web 导出工作区封套后再通过「打开清单」加载；\n3. 在 Laylark Desktop 桌面端直接打开此 eval-config.json。`,
        `Detected a local workspace config (${name}) referencing local directory paths.\n\nBrowsers cannot read local directories from a single JSON file. Please either:\n1. Use File ▸ Open ▸ Open Folder / Workspace… to select the folder containing eval-config.json;\n2. Export a browser workspace envelope via "toa lay export --mode web" and open it with Open Manifest;\n3. Open this eval-config.json directly in Laylark Desktop.`
      );
      modal(msg);
      el('state').textContent = t(
        'eval-config.json 需要选择整个文件夹、改用 --mode web 封套或桌面端打开',
        'eval-config.json requires Open Folder, a --mode web envelope, or Laylark Desktop'
      );
    }

    let webOpenSeq = 0;

    async function openWebEnvelopeText(text, sourceLabel, { manifestUrl = null, seq = ++webOpenSeq } = {}) {
      let parsed;
      let inspection;
      try {
        parsed = parseEnvelope(text);
        inspection = inspectEnvelope(parsed);
        if (inspection.hasLocal) {
          throw Error(
            t(
              '该工作区封套包含本机目录引用（mixed 模式），浏览器无法直接读取本地磁盘路径。请改用 Laylark Desktop 桌面端打开，或使用 toa lay export --mode web 重新导出。',
              'Local path/allow directories are forbidden in web mode. Open this mixed envelope in Laylark Desktop, or re-export with "toa lay export --mode web".'
            )
          );
        }
        if (inspection.hasBlobs) {
          throw Error('Blob attachments are forbidden in web mode');
        }
        assertWasmQuotas(inspection);
      } catch (err) {
        if (seq !== webOpenSeq) return;
        await run(async () => {
          if (seq !== webOpenSeq) return;
          webWelcomeDismissed = true;
          renderWelcome();
          await replace(++version, () => {
            throw err;
          });
        });
        return;
      }
      if (inspection.hasRemote) {
        await revealStartup();
        const approved = await envelopeApproval.prompt({
          inspection,
          sourceName: sourceLabel,
          manifestUrl
        });
        if (seq !== webOpenSeq) return;
        if (!approved) {
          const msg = t('已取消打开工作区封套', 'Workspace envelope open cancelled');
          if (scene) {
            banner(msg);
          } else {
            el('state').textContent = msg;
            renderWelcome();
          }
          return;
        }
      }
      if (seq !== webOpenSeq) return;
      await run(async () => {
        if (seq !== webOpenSeq) return;
        webWelcomeDismissed = true;
        renderWelcome();
        const rev = ++version;
        await replace(
          rev,
          async (callOpts) => {
            const materialized = await materializeEnvelope(parsed, {
              mode: 'web',
              allowedOrigins: inspection.remoteOrigins
            });
            if (rev !== version || seq !== webOpenSeq) return;
            callOpts.input = applyWebPathResolutionToInput(materialized);
          },
          { fitView: true, resetLayers: true, snapshotBaseline: true, preloadDrafts: true, freshOpen: true }
        );
      });
    }

    async function openWebManifestText(text, sourceLabel) {
      const seq = ++webOpenSeq;
      if (isEnvelopeText(text)) {
        await openWebEnvelopeText(text, sourceLabel, { seq });
        return;
      }
      let parsed = null;
      try {
        parsed = JSON.parse(text);
      } catch {}
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed) && parsed.schema === 'laylark.eval_config') {
        showEvalConfigWebGuidance(sourceLabel || 'eval-config.json');
        return;
      }
      const err = Error(
        t(
          '所选 JSON 不是有效的 TOA / Laylark 工作区封套（laylark.workspace_envelope 0.1）或 eval-config.json。',
          'Selected JSON is neither a valid TOA / Laylark workspace envelope (laylark.workspace_envelope 0.1) nor eval-config.json.'
        )
      );
      modal(err.message);
      el('state').textContent = err.message;
    }

    async function openWebManifestUrl(rawUrl) {
      const seq = ++webOpenSeq;
      let url;
      try {
        url = validatePublicHttpsUrl(rawUrl);
      } catch (err) {
        if (seq !== webOpenSeq) return;
        await run(async () => {
          if (seq !== webOpenSeq) return;
          webWelcomeDismissed = true;
          renderWelcome();
          await replace(++version, () => {
            throw err;
          });
        });
        return;
      }
      if (url.origin !== location.origin) {
        await revealStartup();
        const approved = await envelopeApproval.prompt({
          manifestUrl: url.href,
          manifestOrigin: url.origin,
          sourceName: url.href,
          title: t('批准加载远端封套清单', 'Approve Remote Envelope Manifest')
        });
        if (seq !== webOpenSeq) return;
        if (!approved) {
          const msg = t('已取消加载远端封套清单', 'Remote envelope manifest cancelled');
          if (scene) {
            banner(msg);
          } else {
            el('state').textContent = msg;
            renderWelcome();
          }
          return;
        }
      }
      let fetched;
      try {
        fetched = await fetchEnvelopeManifest(url.href, { allowedOrigins: [url.origin] });
      } catch (err) {
        if (seq !== webOpenSeq) return;
        await run(async () => {
          if (seq !== webOpenSeq) return;
          webWelcomeDismissed = true;
          renderWelcome();
          await replace(++version, () => {
            throw err;
          });
        });
        return;
      }
      if (seq !== webOpenSeq) return;
      await openWebEnvelopeText(fetched.text, url.href, { manifestUrl: url.href, seq });
    }

    async function openWebUrl(rawUrl) {
      const seq = ++webOpenSeq;
      let url;
      try {
        url = validateWebOpenUrl(rawUrl);
      } catch (err) {
        if (seq !== webOpenSeq) return;
        await run(async () => {
          if (seq !== webOpenSeq) return;
          webWelcomeDismissed = true;
          renderWelcome();
          await replace(++version, () => {
            throw err;
          });
        });
        return;
      }
      if (url.origin !== location.origin) {
        await revealStartup();
        const approved = await envelopeApproval.prompt({
          manifestUrl: url.href,
          manifestOrigin: url.origin,
          sourceName: url.href,
          title: t('批准加载远端 URL', 'Approve Remote URL')
        });
        if (seq !== webOpenSeq) return;
        if (!approved) {
          const msg = t('已取消加载远端 URL', 'Remote URL load cancelled');
          if (scene) {
            banner(msg);
          } else {
            el('state').textContent = msg;
            renderWelcome();
          }
          return;
        }
      }
      let fetched;
      let classified;
      try {
        fetched = await fetchWebUrlBytes(url.href);
        if (seq !== webOpenSeq) return;
        classified = classifyWebUrlPayload(fetched.bytes, fetched.fileName, fetched.contentType);
      } catch (err) {
        if (seq !== webOpenSeq) return;
        await run(async () => {
          if (seq !== webOpenSeq) return;
          webWelcomeDismissed = true;
          renderWelcome();
          await replace(++version, () => {
            throw err;
          });
        });
        return;
      }
      if (seq !== webOpenSeq) return;
      if (classified.kind === 'envelope') {
        await openWebEnvelopeText(classified.text, url.href, { manifestUrl: url.href, seq });
        return;
      }
      if (classified.kind === 'eval-config') {
        await revealStartup();
        if (seq !== webOpenSeq) return;
        showEvalConfigWebGuidance(classified.name);
        return;
      }
      if (classified.kind === 'json-unknown') {
        await run(async () => {
          if (seq !== webOpenSeq) return;
          webWelcomeDismissed = true;
          renderWelcome();
          await replace(++version, () => {
            throw Error(
              t(
                '远端 JSON 不是有效的 TOA / Laylark 工作区封套（laylark.workspace_envelope 0.1）。',
                'Remote JSON is not a valid TOA / Laylark workspace envelope (laylark.workspace_envelope 0.1).'
              )
            );
          });
        });
        return;
      }
      await run(async () => {
        if (seq !== webOpenSeq) return;
        prepareWorkspace({
          [classified.name]: classified.kind === 'gds' ? classified.bytes : classified.text
        });
        cancelPending();
        await replace(++version, null, { fitView: true, freshOpen: true });
      });
    }

    function prepareWorkspace(files) {
      webWelcomeDismissed = true;
      renderWelcome();
      clearTimeout(editTimer);
      clearEntrySelectors();
      input = applyWebPathResolutionToInput(project(files));
      snapshotBaseline(input.files);
      dirty = false;
      // Allow the first failed load to be repaired before a module list exists.
      const initial = drafts(input);
      lastDraftModules = initial.modules;
      editor.load(initial.modules, initial.roots, initial.entry);
      entry = initial.modules.find((m) => m.readonly === false) ?? null;
      const mainDraft = initial.modules[initial.entry] ?? initial.modules[0];
      if (mainDraft) el('project').textContent = logical(mainDraft);
    }

    function open(files) {
      const seq = ++webOpenSeq;
      const names = Object.keys(files ?? {});
      if (names.length === 1 && /\.json$/i.test(names[0])) {
        try {
          const text = decode(files[names[0]]);
          if (isEnvelopeText(text)) {
            return openWebEnvelopeText(text, names[0], { seq });
          }
          const parsed = JSON.parse(text);
          if (parsed && typeof parsed === 'object' && !Array.isArray(parsed) && parsed.schema === 'laylark.eval_config') {
            showEvalConfigWebGuidance(names[0]);
            return Promise.resolve();
          }
        } catch {}
      }
      prepareWorkspace(files);
      return reload({ fitView: true, freshOpen: true });
    }

    webActions = {
      openUrl: async () => {
        const pickedUrl = await openUrlDialog.prompt();
        if (pickedUrl) await openWebUrl(pickedUrl);
      },
      openClipboard: async ({ kind, text }) => {
        if (kind === 'json') {
          await openWebManifestText(text, 'clipboard.json');
        } else {
          await open({ 'clipboard.lyk': text });
        }
      }
    };

    if (panelMode) {
      for (const type of ['dragover', 'drop']) window.addEventListener(type, event => event.preventDefault());
      await revealStartup();
      return bridge;
    }
    fileInputs(open, run);
    if (el('manifestFile')) {
      el('manifestFile').onchange = (e) => {
        const f = e.target.files?.[0];
        e.target.value = '';
        if (!f) return;
        f.text()
          .then((text) => openWebManifestText(text, f.name))
          .catch(handleError);
      };
    }
    if (options.skipSample) {
      await revealStartup();
      return bridge;
    }
    async function bootInitialWeb() {
      const manifestParam = params.get('manifest');
      const urlParam = params.get('url');
      try {
        if (manifestParam) {
          setStartupStatus(t('正在准备远端封套清单…', 'Preparing remote manifest…'));
          await openWebManifestUrl(manifestParam);
        } else if (urlParam) {
          setStartupStatus(t('正在准备远端资源…', 'Preparing remote resource…'));
          await openWebUrl(urlParam);
        } else {
          setStartupStatus(t('正在初始化工作台…', 'Initializing workbench…'));
          await session.warm?.().catch(() => {});
          el('state').textContent = t(
            '就绪 · 请打开 .lyk / .gds 文件、工作区、清单、URL 或剪贴板',
            'Ready · Open a .lyk / .gds file, workspace, manifest, URL, or clipboard'
          );
          renderWelcome();
        }
      } finally {
        await revealStartup();
      }
    }
    await bootInitialWeb();
  }
  return bridge;
}
