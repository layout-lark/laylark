// 7-item Display Filter panel & shared object-type visibility rules (vector, bitmap, pick, Agent API).
import { icon, node, t, tip } from './chrome.js';
import { readPref, writePref, readStorage, writeStorage } from './color-scheme.js';
import { ownToGdsOrdinal, rangeContains, resolveCellAction } from './geometry.js';
import {
  createTextSettings,
  normalizeTextSettings,
  isDefaultTextSettings,
  textSettingsKey
} from './text-layout.js';
export { resolveCellAction };

const TEXT_FIXED_SIZE_KEY = 'laylark.viewer.textFixedSize.v1';
export const TEXT_SETTINGS_KEY = 'laylark.viewer.textSettings.v1';

export const CELL_DISPLAY_MODES = Object.freeze(['full', 'frame', 'hide']);

export const DEFAULT_OBJECT_FILTER = Object.freeze({
  shapes: true,
  text: true,
  pins: true,
  cells: 'full',
  externalGds: 'full',
  rulers: true,
  assertions: true
});

export function createObjectFilter(initial = null) {
  return normalizeObjectFilter(initial, DEFAULT_OBJECT_FILTER);
}

export function normalizeObjectFilter(patch = null, base = DEFAULT_OBJECT_FILTER) {
  const out = {
    shapes: base?.shapes !== false,
    text: base?.text !== false,
    pins: base?.pins !== false,
    cells: CELL_DISPLAY_MODES.includes(base?.cells) ? base.cells : 'full',
    externalGds: CELL_DISPLAY_MODES.includes(base?.externalGds) ? base.externalGds : 'full',
    rulers: base?.rulers !== false,
    assertions: base?.assertions !== false
  };
  if (!patch || typeof patch !== 'object') return out;
  if (typeof patch.shapes === 'boolean') out.shapes = patch.shapes;
  if (typeof patch.text === 'boolean') out.text = patch.text;
  if (typeof patch.pins === 'boolean') out.pins = patch.pins;
  if (CELL_DISPLAY_MODES.includes(patch.cells)) out.cells = patch.cells;
  const ext = patch.externalGds ?? patch.external_gds;
  if (CELL_DISPLAY_MODES.includes(ext)) out.externalGds = ext;
  if (typeof patch.rulers === 'boolean') out.rulers = patch.rulers;
  if (typeof patch.assertions === 'boolean') out.assertions = patch.assertions;
  return out;
}

export function isDefaultObjectFilter(filter) {
  if (!filter) return true;
  return (
    filter.shapes !== false &&
    filter.text !== false &&
    filter.pins !== false &&
    (filter.cells ?? 'full') === 'full' &&
    (filter.externalGds ?? 'full') === 'full' &&
    filter.rulers !== false &&
    filter.assertions !== false
  );
}

export function isDefaultRenderFilter(filter) {
  if (!filter) return true;
  return (
    filter.shapes !== false &&
    filter.text !== false &&
    filter.pins !== false &&
    (filter.cells ?? 'full') === 'full' &&
    (filter.externalGds ?? 'full') === 'full'
  );
}

export function effectiveObjectFilter(scene, filter) {
  const f = normalizeObjectFilter(filter);
  if (scene?.readonlyGds) {
    return { ...f, pins: f.shapes, externalGds: 'full', assertions: true };
  }
  return f;
}

export function needsVectorForFilter(scene, filter) {
  const f = effectiveObjectFilter(scene, filter);
  return !f.shapes || !f.pins || f.cells !== 'full' || f.externalGds !== 'full';
}

export function wireObjectFilter(filter) {
  const f = normalizeObjectFilter(filter);
  return {
    shapes: f.shapes,
    text: f.text,
    pins: f.pins,
    cells: f.cells,
    externalGds: f.externalGds
  };
}

export function renderFilterKey(filter) {
  const f = normalizeObjectFilter(filter);
  return `${+f.shapes}${+f.text}${+f.pins}:${f.cells}:${f.externalGds}`;
}

export function shapeFilterKey(filter) {
  const f = normalizeObjectFilter(filter);
  return `${+f.shapes}${+f.pins}`;
}

export function geoFilterSignature(scene, filter) {
  const ef = effectiveObjectFilter(scene, filter);
  const base = shapeFilterKey(ef);
  if (ef.shapes === ef.pins || !scene?.structs) return base;
  let pinSig = '';
  for (let i = 0; i < scene.structs.length; i++) {
    const pr = scene.structs[i]?.pinRanges;
    if (pr?.length) pinSig += `;${i}:${pr.map((r) => `${r[0]}-${r[1]}`).join(',')}`;
  }
  return base + pinSig;
}

// Decode `DefaultProvenance` binary runs (laylark-record/src/prov/runs/decode.rs)
// to extract merged `[start, end)` BigInt pin ranges (tag & 7 === 1) and whether
// any run originates from an external GDS structure (tag & 7 === 3).
export function decodeOriginsMeta(bytes) {
  if (!bytes?.length) return { pinRanges: [], hasExternal: false };
  let at = 0;
  const len = bytes.length;
  const readByte = () => {
    if (at >= len) throw Error('Truncated provenance');
    return bytes[at++];
  };
  const readVar = () => {
    let v = 0n;
    for (let shift = 0n; shift < 70n; shift += 7n) {
      const b = readByte();
      v |= BigInt(b & 0x7f) << shift;
      if (b < 0x80) return v;
    }
    throw Error('Invalid varint');
  };

  const pinRanges = [];
  let hasExternal = false;
  try {
    const runCount = Number(readVar());
    let firstElement = 0n;
    for (let r = 0; r < runCount; r++) {
      const tag = readByte();
      const hasFirstSeq = (tag & 8) !== 0;
      const gaps = (tag & 16) !== 0;
      if (hasFirstSeq) readVar();
      const rounds = readVar();
      if (rounds > 1n && hasFirstSeq) readVar();
      const count = Number(readVar());
      const kind = tag & 7;
      let roundElements = 0n;
      for (let i = 0; i < count; i++) {
        readVar(); // optional position id
        readVar(); // stack id
        const elems = readVar();
        roundElements += elems;
        if (gaps) readVar(); // delta
        if (kind === 1) {
          readVar(); // placement optional id
        } else if (kind === 2) {
          readVar(); // child node id
          readVar(); // first ordinal
        } else if (kind === 3) {
          hasExternal = true;
          readVar(); // file id
          const slen = Number(readVar());
          if (slen < 0 || at + slen > len) throw Error('Truncated external structure name');
          at += slen;
        }
      }
      const endElement = firstElement + rounds * roundElements;
      if (kind === 1 && endElement > firstElement) {
        const last = pinRanges.at(-1);
        if (last && last[1] === firstElement) last[1] = endElement;
        else pinRanges.push([firstElement, endElement]);
      }
      firstElement = endElement;
    }
  } catch {
    return { pinRanges: [], hasExternal: false };
  }
  return { pinRanges, hasExternal };
}

export function isPinOrdinal(s, gdsOrdinal) {
  if (!s?.pinRanges?.length || gdsOrdinal == null) return false;
  let n;
  try {
    n = BigInt(gdsOrdinal);
  } catch {
    return false;
  }
  return rangeContains(s.pinRanges, n);
}

export function isPinOwnOrdinal(s, ownOrdinal) {
  if (!s?.pinRanges?.length || ownOrdinal == null) return false;
  let n;
  try {
    n = BigInt(ownOrdinal);
  } catch {
    return false;
  }
  const gds = s.virtualFlattens?.length ? ownToGdsOrdinal(s, n) : n;
  return rangeContains(s.pinRanges, gds);
}

function spanOffsetToDonorGds(vf, offset) {
  const skipped = vf?.skipped;
  if (!skipped?.length) return offset;
  let ord = offset;
  for (let i = 0; i < skipped.length; i++) {
    const s = BigInt(skipped[i]);
    if (s <= ord) ord += 1n;
    else break;
  }
  return ord;
}

export function isPinHitOrdinal(scene, si, gdsOrdinal, depth = 0) {
  if (!scene?.structs || gdsOrdinal == null || depth > 32) return false;
  const s = scene.structs[si];
  if (!s) return false;
  let n;
  try {
    n = BigInt(gdsOrdinal);
  } catch {
    return false;
  }
  if (s.pinRanges?.length && rangeContains(s.pinRanges, n)) return true;
  const vfs = s.virtualFlattens;
  if (!vfs?.length) return false;
  for (let i = 0; i < vfs.length; i++) {
    const vf = vfs[i];
    const first = BigInt(vf.first);
    const count = BigInt(vf.count);
    if (n >= first && n < first + count) {
      const donorGds = spanOffsetToDonorGds(vf, n - first);
      return isPinHitOrdinal(scene, vf.donor, donorGds, depth + 1);
    }
  }
  return false;
}

export function isExternalMacro(scene, s) {
  if (!scene || !s || scene.readonlyGds) return false;
  return !!s.external;
}

function allowByFlags(filter, isText, isPin) {
  if (isText) return filter.text !== false && (!isPin || filter.pins !== false);
  return isPin ? filter.pins !== false : filter.shapes !== false;
}

// Element filter for own-segment ordinals (`rectElArr`, `triElArr`, `edgeElArr`, `texts[i][4]`).
// Maps own-segment ordinal through `ownToGdsOrdinal` when the structure has virtual flattens.
export function allowsOwnElement(filter, s, ownOrdinal, isText) {
  if (!filter) return true;
  const isPin = isPinOwnOrdinal(s, ownOrdinal);
  return allowByFlags(filter, isText, isPin);
}

// Alias preserved for compatibility; own-segment callers should prefer `allowsOwnElement`.
export const allowsElement = allowsOwnElement;

// Element filter for physical GDS ordinals (e.g. `renderer.sel` / `visibleHit(hit)`),
// without double-converting own->GDS and with virtual-flatten donor pin lookup.
export function allowsHitElement(filter, scene, si, gdsOrdinal, isText) {
  if (!filter) return true;
  const ef = effectiveObjectFilter(scene, filter);
  const isPin = !ef.pins || !ef.shapes ? isPinHitOrdinal(scene, si, gdsOrdinal) : false;
  return allowByFlags(ef, isText, isPin);
}

export function childDisplayMode(scene, filter, childSi) {
  if (!filter) return 'full';
  const ef = effectiveObjectFilter(scene, filter);
  const s = scene?.structs?.[childSi];
  const ext = isExternalMacro(scene, s);
  return ext ? (ef.externalGds ?? 'full') : (ef.cells ?? 'full');
}

export function countModifiedFilters(filter, { readonlyGds = false, embedded = false } = {}) {
  if (!filter) return 0;
  let n = 0;
  if (filter.shapes === false) n++;
  if (filter.text === false) n++;
  if (!readonlyGds && filter.pins === false) n++;
  if (filter.cells && filter.cells !== 'full') n++;
  if (!readonlyGds && filter.externalGds && filter.externalGds !== 'full') n++;
  if (filter.rulers === false) n++;
  if (!readonlyGds && !embedded && filter.assertions === false) n++;
  return n;
}

export function createDisplayFilterController({
  container,
  renderer,
  ruler,
  getMarksButton = null,
  embedded = false,
  isCompact = null,
  onChange = null,
  onRenderFilterChange = null,
  onTextFixedSizeChange = null,
  onTextSettingsChange = null
}) {
  let state = createObjectFilter();
  let expanded = true;
  let textFixedSize = readPref(TEXT_FIXED_SIZE_KEY, embedded) === true;
  let textSettings = normalizeTextSettings(readStorage(TEXT_SETTINGS_KEY, embedded));
  if (renderer) {
    renderer.objectFilter = { ...state };
    renderer.hideFindings = !state.assertions;
    if (typeof renderer.setFixedTextSize === 'function') {
      renderer.setFixedTextSize(textFixedSize);
    } else {
      renderer.fixedTextSize = textFixedSize;
    }
    if (typeof renderer.setTextSettings === 'function') {
      renderer.setTextSettings(textSettings);
    } else {
      renderer.textSettings = { ...textSettings };
    }
  }

  function isStandaloneGds() {
    return !!renderer?.scene?.readonlyGds;
  }

  function syncMarksButton() {
    const btn = getMarksButton?.();
    if (!btn) return;
    const gds = isStandaloneGds();
    btn.disabled = gds;
    if (embedded || isCompact?.()) {
      if (gds) tip(btn, t('纯 GDS 文件不包含断言', 'Assertions are unavailable for standalone GDS'));
      return;
    }
    btn.setAttribute('aria-pressed', String(!gds && state.assertions));
    tip(
      btn,
      gds
        ? t('纯 GDS 文件不包含断言', 'Assertions are unavailable for standalone GDS')
        : state.assertions
          ? t('隐藏断言标记', 'Hide findings')
          : t('显示断言标记', 'Show findings')
    );
  }

  function applyPatch(patch, { fromRuler = false } = {}) {
    const prev = state;
    const next = normalizeObjectFilter(patch, prev);
    const renderChanged =
      prev.shapes !== next.shapes ||
      prev.text !== next.text ||
      prev.pins !== next.pins ||
      prev.cells !== next.cells ||
      prev.externalGds !== next.externalGds;
    const rulersChanged = prev.rulers !== next.rulers;
    const assertionsChanged = prev.assertions !== next.assertions;
    if (!renderChanged && !rulersChanged && !assertionsChanged) {
      syncUi();
      return false;
    }
    state = next;
    if (renderer) {
      if (typeof renderer.setObjectFilter === 'function') {
        renderer.setObjectFilter(state);
      } else {
        renderer.objectFilter = { ...state };
      }
      if (assertionsChanged) {
        renderer.hideFindings = !state.assertions;
      }
    }
    if (rulersChanged && !fromRuler && ruler?.setVisible) {
      ruler.setVisible(state.rulers);
    }
    syncUi();
    if (renderChanged) {
      onRenderFilterChange?.({ ...state });
    } else if (assertionsChanged || rulersChanged) {
      (renderer?.drawOverlayOnly ?? renderer?.frame)?.call(renderer);
    }
    onChange?.({ ...state });
    return true;
  }

  // ---- Build compact collapsible panel DOM -------------------------------------------
  let headBtn = null;
  let headTitle = null;
  let headBadge = null;
  let resetBtn = null;
  let bodyEl = null;
  let textFontBtn = null;
  let textFixedBtn = null;
  let fontPopover = null;
  let fontPopoverOpen = false;
  let fontUi = null;
  const toggleBtns = {};
  const segBtns = { cells: {}, externalGds: {} };
  const rowLabels = {};

  function setTextFixedSize(on, { persist = true } = {}) {
    const next = !!on;
    if (textFixedSize === next) {
      syncUi();
      return false;
    }
    textFixedSize = next;
    if (persist) writePref(TEXT_FIXED_SIZE_KEY, textFixedSize, embedded);
    if (renderer) {
      if (typeof renderer.setFixedTextSize === 'function') {
        renderer.setFixedTextSize(textFixedSize);
      } else {
        renderer.fixedTextSize = textFixedSize;
      }
    }
    syncUi();
    if (persist) onTextFixedSizeChange?.(textFixedSize);
    onChange?.({ ...state });
    return true;
  }

  function setTextSettings(patch, { persist = true } = {}) {
    const prev = textSettings;
    const next = normalizeTextSettings(
      patch && typeof patch === 'object' ? { ...prev, ...patch } : createTextSettings()
    );
    if (textSettingsKey(prev) === textSettingsKey(next)) {
      syncUi();
      return false;
    }
    textSettings = next;
    if (persist) writeStorage(TEXT_SETTINGS_KEY, textSettings, embedded);
    if (renderer) {
      if (typeof renderer.setTextSettings === 'function') {
        renderer.setTextSettings(textSettings);
      } else {
        renderer.textSettings = { ...textSettings };
      }
    }
    syncUi();
    if (persist) onTextSettingsChange?.({ ...textSettings }, { ...prev });
    onChange?.({ ...state });
    return true;
  }

  function positionFontPopover() {
    if (!fontPopover || !textFontBtn || typeof textFontBtn.getBoundingClientRect !== 'function') return;
    const r = textFontBtn.getBoundingClientRect();
    const vw = typeof window !== 'undefined' ? window.innerWidth || 1024 : 1024;
    const vh = typeof window !== 'undefined' ? window.innerHeight || 768 : 768;
    const pr = typeof fontPopover.getBoundingClientRect === 'function' ? fontPopover.getBoundingClientRect() : null;
    const pw = pr?.width || fontPopover.offsetWidth || 256;
    const ph = pr?.height || fontPopover.offsetHeight || 276;
    const maxLeft = Math.max(8, vw - pw - 8);
    const maxTop = Math.max(8, vh - ph - 8);
    const left = Math.max(8, Math.min(maxLeft, r.left - pw - 8));
    const top = Math.max(8, Math.min(maxTop, r.bottom - ph));
    fontPopover.style.left = `${Math.round(left)}px`;
    fontPopover.style.top = `${Math.round(top)}px`;
  }

  function onWindowResize() {
    if (fontPopoverOpen) positionFontPopover();
  }

  function onOutsidePointerDown(e) {
    if (!fontPopoverOpen || !fontPopover) return;
    const tgt = e.target;
    if (fontPopover.contains?.(tgt) || textFontBtn?.contains?.(tgt)) return;
    closeTextFontPopover();
  }

  function ensureFontPopover() {
    if (fontPopover || typeof document === 'undefined' || !document.body) return fontPopover;
    const existing = document.getElementById?.('textFontPopover');
    if (existing) existing.remove?.();
    const pop = node('div', '', 'text-font-popover');
    pop.id = 'textFontPopover';
    pop.setAttribute('role', 'dialog');
    pop.setAttribute('aria-modal', 'false');
    pop.hidden = true;

    const head = node('div', '', 'tf-head');
    const title = node('strong', '', 'tf-title');
    const closeBtn = node('button', '×', 'tf-close');
    closeBtn.type = 'button';
    closeBtn.onclick = () => closeTextFontPopover();
    head.append(title, closeBtn);

    const fontSec = node('div', '', 'tf-section');
    const fontSecLabel = node('div', '', 'tf-sec-label');
    const radioList = node('div', '', 'tf-radios');
    const radios = {};
    const radioSpans = {};
    for (const mode of ['stick', 'mono', 'sans', 'custom']) {
      const lbl = node('label', '', 'tf-radio');
      const inp = node('input');
      inp.type = 'radio';
      inp.name = 'textFontMode';
      inp.value = mode;
      inp.id = `textFontMode_${mode}`;
      inp.onchange = () => {
        if (!inp.checked) return;
        setTextSettings({ fontMode: mode });
        if (mode === 'custom') fontUi?.customInput?.focus?.();
      };
      const sp = node('span', '');
      lbl.append(inp, sp);
      radioList.append(lbl);
      radios[mode] = inp;
      radioSpans[mode] = sp;
    }

    const customWrap = node('div', '', 'tf-custom-wrap');
    const customInput = node('input');
    customInput.type = 'text';
    customInput.id = 'textCustomFont';
    customInput.autocomplete = 'off';
    customInput.spellcheck = false;
    customInput.oninput = () => {
      setTextSettings({ fontMode: 'custom', customFont: customInput.value });
    };
    const customHint = node('small', '', 'tf-hint');
    customWrap.append(customInput, customHint);
    fontSec.append(fontSecLabel, radioList, customWrap);

    const sizeSec = node('div', '', 'tf-section tf-sizes');
    const defRow = node('label', '', 'tf-size-row');
    const defLabel = node('span', '', 'tf-size-lbl');
    const defInput = node('input');
    defInput.type = 'number';
    defInput.id = 'textDefaultSizeUm';
    defInput.min = '0.01';
    defInput.max = '1000';
    defInput.step = 'any';
    defInput.oninput = () => {
      const v = Number(defInput.value);
      if (Number.isFinite(v) && v > 0) setTextSettings({ defaultSizeUm: v });
    };
    const commitDefInput = () => {
      const v = Number(defInput.value);
      if (Number.isFinite(v) && v > 0) setTextSettings({ defaultSizeUm: v });
      defInput.value = String(textSettings.defaultSizeUm);
    };
    defInput.onchange = commitDefInput;
    defInput.onblur = commitDefInput;
    defRow.append(defLabel, defInput);

    const fixRow = node('label', '', 'tf-size-row');
    const fixLabel = node('span', '', 'tf-size-lbl');
    const fixInput = node('input');
    fixInput.type = 'number';
    fixInput.id = 'textFixedSizePx';
    fixInput.min = '6';
    fixInput.max = '72';
    fixInput.step = '1';
    fixInput.oninput = () => {
      const v = Number(fixInput.value);
      if (Number.isFinite(v) && v >= 6 && v <= 72) setTextSettings({ fixedSizePx: v });
    };
    const commitFixInput = () => {
      const v = Number(fixInput.value);
      if (Number.isFinite(v) && v > 0) setTextSettings({ fixedSizePx: v });
      fixInput.value = String(textSettings.fixedSizePx);
    };
    fixInput.onchange = commitFixInput;
    fixInput.onblur = commitFixInput;
    fixRow.append(fixLabel, fixInput);
    sizeSec.append(defRow, fixRow);

    const foot = node('div', '', 'tf-foot');
    const resetTextBtn = node('button', '', 'tf-reset');
    resetTextBtn.type = 'button';
    resetTextBtn.id = 'textFontReset';
    resetTextBtn.onclick = () => setTextSettings(createTextSettings());
    foot.append(resetTextBtn);

    pop.onkeydown = (e) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closeTextFontPopover();
      }
    };

    pop.append(head, fontSec, sizeSec, foot);
    document.body.append(pop);
    fontPopover = pop;
    fontUi = {
      title,
      closeBtn,
      fontSecLabel,
      radios,
      radioSpans,
      customWrap,
      customInput,
      customHint,
      defLabel,
      defInput,
      fixLabel,
      fixInput,
      resetTextBtn
    };
    syncFontPopoverUi();
    return fontPopover;
  }

  function syncFontPopoverUi() {
    if (!fontUi) return;
    fontUi.title.textContent = t('文字字体设置', 'Text Font Settings');
    tip(fontUi.closeBtn, t('关闭', 'Close'));
    fontUi.fontSecLabel.textContent = t('字体', 'Font');
    fontUi.radioSpans.stick.textContent = t('Stick (CAD 线框)', 'Stick (CAD Wireframe)');
    fontUi.radioSpans.mono.textContent = t('Monospace (等宽 · 默认)', 'Monospace (Default)');
    fontUi.radioSpans.sans.textContent = t('Sans-serif (无衬线)', 'Sans-serif');
    fontUi.radioSpans.custom.textContent = t('Custom (自定义字体)', 'Custom Font');
    for (const [mode, inp] of Object.entries(fontUi.radios)) {
      inp.checked = textSettings.fontMode === mode;
    }
    fontUi.customWrap.hidden = textSettings.fontMode !== 'custom';
    fontUi.customInput.placeholder = t('输入本机字体名，如 Consolas', 'System font name, e.g. Consolas');
    if (document.activeElement !== fontUi.customInput) {
      fontUi.customInput.value = textSettings.customFont;
    }
    fontUi.customHint.textContent = t('未命中时自动回退等宽字体', 'Falls back to monospace if unavailable');
    fontUi.defLabel.textContent = t('默认物理字高 (µm)', 'Default height (µm)');
    tip(fontUi.defInput, t('无 MAG 且样式未指定字号时的默认物理字高', 'Default physical height when MAG and style size are absent'));
    if (document.activeElement !== fontUi.defInput) {
      fontUi.defInput.value = String(textSettings.defaultSizeUm);
    }
    fontUi.fixLabel.textContent = t('固定尺寸字号 (px)', 'Fixed size (px)');
    tip(fontUi.fixInput, t('开启「固定尺寸」时的统一屏幕像素字号', 'Uniform screen pixel size when Fixed size is enabled'));
    if (document.activeElement !== fontUi.fixInput) {
      fontUi.fixInput.value = String(textSettings.fixedSizePx);
    }
    fontUi.resetTextBtn.textContent = t('恢复默认', 'Reset defaults');
    fontUi.resetTextBtn.disabled = isDefaultTextSettings(textSettings);
    if (fontPopoverOpen) positionFontPopover();
  }

  function openTextFontPopover() {
    const pop = ensureFontPopover();
    if (!pop) return;
    const wasOpen = fontPopoverOpen;
    fontPopoverOpen = true;
    pop.hidden = false;
    syncFontPopoverUi();
    textFontBtn?.setAttribute('aria-expanded', 'true');
    positionFontPopover();
    if (!wasOpen) {
      document.addEventListener?.('pointerdown', onOutsidePointerDown, true);
      if (typeof window !== 'undefined') window.addEventListener?.('resize', onWindowResize);
    }
  }

  function closeTextFontPopover() {
    if (!fontPopoverOpen) return false;
    fontPopoverOpen = false;
    if (fontPopover) fontPopover.hidden = true;
    textFontBtn?.setAttribute('aria-expanded', 'false');
    document.removeEventListener?.('pointerdown', onOutsidePointerDown, true);
    if (typeof window !== 'undefined') window.removeEventListener?.('resize', onWindowResize);
    return true;
  }

  function handleEscape() {
    return closeTextFontPopover();
  }

  function buildDom() {
    if (!container) return;
    container.replaceChildren();
    const header = node('div', '', 'df-header');
    headBtn = node('button', '', 'df-head');
    headBtn.type = 'button';
    headBtn.id = 'displayFilterToggle';
    headBtn.setAttribute('aria-expanded', String(expanded));
    headBtn.append(icon('down'));
    headTitle = node('span', '', 'df-title');
    headBadge = node('span', '', 'df-badge');
    headBadge.hidden = true;
    headBtn.append(headTitle, headBadge);
    headBtn.onclick = () => {
      expanded = !expanded;
      if (!expanded) closeTextFontPopover();
      syncUi();
    };
    resetBtn = node('button', '', 'df-reset');
    resetBtn.type = 'button';
    resetBtn.id = 'displayFilterReset';
    resetBtn.hidden = true;
    resetBtn.onclick = (e) => {
      e.stopPropagation();
      reset();
    };
    header.append(headBtn, resetBtn);

    bodyEl = node('div', '', 'df-body');
    bodyEl.id = 'displayFilterBody';

    const makeToggleRow = (key) => {
      const row = node('div', '', 'df-row');
      const lbl = node('span', '', 'df-label');
      rowLabels[key] = lbl;
      const btn = node('button', '', 'df-toggle');
      btn.type = 'button';
      btn.dataset.filterKey = key;
      btn.onclick = () => {
        if (btn.disabled) return;
        applyPatch({ [key]: !state[key] });
      };
      toggleBtns[key] = btn;
      row.append(lbl, btn);
      return row;
    };

    const makeSegRow = (key) => {
      const row = node('div', '', 'df-row df-row-seg');
      const lbl = node('span', '', 'df-label');
      rowLabels[key] = lbl;
      const group = node('div', '', 'df-seg');
      group.setAttribute('role', 'group');
      for (const mode of CELL_DISPLAY_MODES) {
        const b = node('button', '', 'df-seg-btn');
        b.type = 'button';
        b.dataset.filterKey = key;
        b.dataset.filterVal = mode;
        b.onclick = () => {
          if (b.disabled) return;
          applyPatch({ [key]: mode });
        };
        segBtns[key][mode] = b;
        group.append(b);
      }
      row.append(lbl, group);
      return row;
    };

    // Compact 2-column grid for 2-state switches + dedicated Text row with Fixed Size toggle
    // + full-width rows for 3-state controls.
    const togglesGrid = node('div', '', 'df-grid');
    const textRow = makeToggleRow('text');
    textRow.className = 'df-row df-row-text';
    const textControls = node('div', '', 'df-text-ctls');
    textFontBtn = node('button', 'Aa', 'df-toggle df-font-btn');
    textFontBtn.type = 'button';
    textFontBtn.id = 'displayFilterTextFont';
    textFontBtn.setAttribute('aria-haspopup', 'dialog');
    textFontBtn.setAttribute('aria-expanded', 'false');
    textFontBtn.onclick = (e) => {
      e.stopPropagation();
      if (fontPopoverOpen) closeTextFontPopover();
      else openTextFontPopover();
    };
    textFixedBtn = node('button', '', 'df-toggle df-fixed-toggle');
    textFixedBtn.type = 'button';
    textFixedBtn.id = 'displayFilterTextFixed';
    textFixedBtn.dataset.filterKey = 'textFixedSize';
    textFixedBtn.onclick = () => {
      if (textFixedBtn.disabled) return;
      setTextFixedSize(!textFixedSize);
    };
    textControls.append(textFontBtn, textFixedBtn, toggleBtns.text);
    textRow.append(textControls);
    togglesGrid.append(
      makeToggleRow('shapes'),
      makeToggleRow('pins'),
      makeToggleRow('rulers'),
      makeToggleRow('assertions'),
      textRow
    );

    bodyEl.append(
      togglesGrid,
      makeSegRow('cells'),
      makeSegRow('externalGds')
    );

    container.append(header, bodyEl);
  }

  function syncUi() {
    syncMarksButton();
    if (!container || !headBtn) return;
    const gds = isStandaloneGds();
    const extDisabled = gds;
    const assertDisabled = gds || embedded;
    const modified = countModifiedFilters(state, { readonlyGds: gds, embedded });

    container.classList.toggle('collapsed', !expanded);
    headBtn.setAttribute('aria-expanded', String(expanded));
    const chevron = headBtn.querySelector('svg');
    if (chevron) chevron.style.transform = expanded ? '' : 'rotate(-90deg)';
    headTitle.textContent = t('显示过滤', 'Display Filter');
    headBadge.hidden = modified === 0;
    headBadge.textContent = modified > 0 ? String(modified) : '';
    resetBtn.hidden = modified === 0;
    resetBtn.textContent = t('重置', 'Reset');
    tip(resetBtn, t('恢复全部默认显示过滤', 'Reset all display filters to default'));
    if (bodyEl) bodyEl.hidden = !expanded;

    const labels = {
      shapes: t('图形', 'Shapes'),
      text: t('文字', 'Text'),
      pins: t('引脚', 'Pins'),
      cells: t('子单元', 'Cells'),
      externalGds: t('外部 GDS', 'External GDS'),
      rulers: t('标尺', 'Rulers'),
      assertions: t('断言', 'Assertions')
    };
    for (const [k, elLbl] of Object.entries(rowLabels)) {
      if (elLbl) elLbl.textContent = labels[k];
    }

    const onTxt = t('开', 'On');
    const offTxt = t('关', 'Off');
    const syncToggle = (key, disabled, disabledTip, activeTip) => {
      const btn = toggleBtns[key];
      if (!btn) return;
      const active = !disabled && !!state[key];
      btn.disabled = disabled;
      btn.setAttribute('aria-pressed', String(active));
      btn.textContent = disabled ? '—' : active ? onTxt : offTxt;
      btn.closest('.df-row')?.classList.toggle('is-disabled', disabled);
      tip(btn, disabled ? disabledTip : activeTip);
    };

    syncToggle(
      'shapes',
      false,
      '',
      t('切换几何图形（多边形/矩形/路径）显示', 'Toggle geometry shapes (polygons, rects, paths)')
    );
    syncToggle(
      'text',
      false,
      '',
      t('切换文字与标签原点显示', 'Toggle text labels and text origins')
    );
    if (textFontBtn) {
      const nonDefault = !isDefaultTextSettings(textSettings);
      textFontBtn.classList.toggle('is-custom', nonDefault);
      textFontBtn.setAttribute('aria-expanded', String(fontPopoverOpen));
      tip(
        textFontBtn,
        t(
          '文字字体与尺寸设置（Stick 线框 / 等宽 / 无衬线 / 自定义）',
          'Text font & size settings (Stick CAD / Monospace / Sans-serif / Custom)'
        )
      );
    }
    syncFontPopoverUi();
    if (textFixedBtn) {
      const fixedDisabled = !state.text;
      textFixedBtn.disabled = fixedDisabled;
      textFixedBtn.setAttribute('aria-pressed', String(!fixedDisabled && textFixedSize));
      textFixedBtn.textContent = t('固定尺寸', 'Fixed size');
      tip(
        textFixedBtn,
        fixedDisabled
          ? t('文字已关闭，请先开启文字显示', 'Enable Text display first')
          : textFixedSize
            ? t(
                '固定尺寸已开启：统一默认字号、水平 0° 与左/底对齐（点击恢复按物理/样式规则绘制）',
                'Fixed size ON: uniform default px size, 0° horizontal, left/bottom align (click to restore physical/style rules)'
              )
            : t(
                '按物理字号/图层样式绘制（点击开启固定尺寸以便无障碍阅读小字或旋转字）',
                'Drawing by physical/style rules (click to enable fixed size for small or rotated labels)'
              )
      );
    }
    syncToggle(
      'pins',
      gds,
      t('纯 GDS 文件不包含引脚语义', 'Pins filter applies to .lyk layouts only'),
      t('切换 .lyk 引脚显示', 'Toggle .lyk pins visibility')
    );
    syncToggle(
      'rulers',
      false,
      '',
      t('切换标尺显示（不清除标尺数据）', 'Toggle ruler display without clearing rulers')
    );
    syncToggle(
      'assertions',
      assertDisabled,
      gds
        ? t('纯 GDS 文件不包含断言', 'Assertions are unavailable for standalone GDS')
        : t('内嵌模式下不提供断言界面开关', 'Assertions toggle is hidden in embedded mode'),
      t('切换断言标记显示（与工具栏断言开关同步）', 'Toggle assertion findings (synced with toolbar button)')
    );

    const modeLabels = {
      full: t('全显', 'Full'),
      frame: t('边框', 'Frame'),
      hide: t('隐藏', 'Hide')
    };
    const syncSeg = (key, disabled, disabledTip) => {
      const map = segBtns[key];
      const row = map.full?.closest('.df-row');
      row?.classList.toggle('is-disabled', disabled);
      for (const mode of CELL_DISPLAY_MODES) {
        const b = map[mode];
        if (!b) continue;
        b.disabled = disabled;
        b.textContent = modeLabels[mode];
        b.setAttribute('aria-pressed', String(!disabled && state[key] === mode));
        if (disabled) {
          tip(b, disabledTip);
        } else {
          const desc =
            mode === 'full'
              ? t('完整显示内部内容', 'Show full contents')
              : mode === 'frame'
                ? t('仅显示边框与名称', 'Show frame and name only')
                : t('完全隐藏', 'Hide completely');
          tip(b, `${labels[key]} · ${modeLabels[mode]} — ${desc}`);
        }
      }
    };

    syncSeg('cells', false, '');
    syncSeg(
      'externalGds',
      extDisabled,
      t('纯 GDS 文件不包含外部 GDS 宏引用', 'External GDS filter applies to .lyk layouts with external GDS macros')
    );
  }

  function disabledReason(patch) {
    if (!patch || typeof patch !== 'object') return null;
    if (isStandaloneGds()) {
      if (Object.hasOwn(patch, 'pins')) return 'Pins filter is unavailable for standalone GDS';
      if (Object.hasOwn(patch, 'externalGds') || Object.hasOwn(patch, 'external_gds')) {
        return 'External GDS filter is unavailable for standalone GDS';
      }
      if (Object.hasOwn(patch, 'assertions')) return 'Assertions filter is unavailable for standalone GDS';
    }
    if (embedded && Object.hasOwn(patch, 'assertions')) {
      return 'Assertions filter is unavailable in embedded mode';
    }
    return null;
  }

  function reset() {
    return applyPatch(DEFAULT_OBJECT_FILTER);
  }

  function syncFromRuler(visible) {
    if (state.rulers === !!visible) return;
    applyPatch({ rulers: !!visible }, { fromRuler: true });
  }

  function toggleAssertions() {
    if (isStandaloneGds() || embedded) return false;
    return applyPatch({ assertions: !state.assertions });
  }

  buildDom();
  syncUi();

  return {
    get current() {
      return { ...state };
    },
    get textFixedSize() {
      return textFixedSize;
    },
    get textSettings() {
      return { ...textSettings };
    },
    get expanded() {
      return expanded;
    },
    setExpanded(v) {
      expanded = !!v;
      if (!expanded) closeTextFontPopover();
      syncUi();
    },
    setTextFixedSize,
    setTextSettings,
    openTextFontPopover,
    closeTextFontPopover,
    handleEscape,
    apply: (patch) => applyPatch(patch),
    disabledReason,
    reset,
    syncFromRuler,
    syncMarksButton,
    toggleAssertions,
    syncUi,
    relabel: syncUi
  };
}
