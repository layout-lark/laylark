// Layer Style Editor modal, Layer Context Menu, per-layer visibility shortcuts,
// preset persistence, style JSON export, and global contextmenu allowlist predicate.
// Zero <style> injection (100% CSP style-src 'self' compliant), and ?embed=1 never
// reads or writes browser storage.
import { el, node, t } from './chrome.js';
import { readPref, writePref } from './color-scheme.js';
import { hex } from '../styles/color.js';
import { autoColor, entryDisplayName } from '../styles/resolve.js';
import { FORMAT } from '../styles/validate.js';
import {
  BUILTIN_VIEWER_SHORTCUTS,
  normalizeShortcutEvent,
  normalizeShortcutString,
  checkShortcutConflict
} from '../styles/shortcuts.js';
import builtin from '../styles/builtin.json' with { type: 'json' };

export {
  BUILTIN_VIEWER_SHORTCUTS,
  normalizeShortcutEvent,
  normalizeShortcutString,
  checkShortcutConflict
};

const PRESET_KEY = 'laylark.viewer.stylePreset.v1';
const OVERRIDES_KEY = 'laylark.viewer.layerOverrides.v1';
const SHORTCUTS_KEY = 'laylark.viewer.layerShortcuts.v1';

// Builtin patterns exposed in the visual swatch grid (exclude duplicate alias 'none').
export const EDITOR_PATTERNS = builtin.patterns.filter((p) => p.name !== 'none');
export const EDITOR_LINES = builtin.lines;

const PATTERN_BY_SIG = new Map(
  EDITOR_PATTERNS.map((p) => [p.bitmap.join('/'), p.name])
);
const LINE_BY_DASH = new Map(
  EDITOR_LINES.map((l) => [l.dash, l.name])
);

const LINE_LABELS = {
  solid: ['实线', 'Solid'],
  dotted: ['点线', 'Dotted'],
  dashed: ['虚线', 'Dashed'],
  dash_dotted: ['点划线', 'Dash-dotted'],
  short_dashed: ['短虚线', 'Short dashed'],
  short_dash_dotted: ['短点划线', 'Short dash-dotted'],
  long_dashed: ['长虚线', 'Long dashed'],
  dash_double_dotted: ['双点划线', 'Dash double-dotted']
};

const BUILTIN_PATTERN_NAMES = new Set(EDITOR_PATTERNS.map((p) => p.name));
const BUILTIN_LINE_NAMES = new Set(EDITOR_LINES.map((l) => l.name));

export function normalizeHex(value) {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return /^#?[0-9a-f]{6}$/i.test(trimmed) ? '#' + trimmed.replace(/^#/, '').toUpperCase() : null;
}

// Predicate for global browser default contextmenu suppression:
// preserve native browser context menus ONLY inside genuinely text-selectable/editable controls.
export function shouldAllowNativeContextMenu(target) {
  const elTarget = target && typeof target.closest === 'function' ? target : target?.parentElement;
  if (!elTarget || typeof elTarget.closest !== 'function') return false;
  return !!elTarget.closest(
    'input[type="text"], input[type="search"], input[type="number"], input:not([type]), textarea, [contenteditable], #editor .cm-content, #editor .cm-scroller'
  );
}

function sanitizeOverride(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const out = {};
  if (typeof raw.name === 'string' && raw.name.trim()) out.name = raw.name.trim();
  if (raw.fill === null) out.fill = null;
  else if (typeof raw.fill === 'string') {
    const h = normalizeHex(raw.fill);
    if (h) out.fill = h;
  }
  if (raw.frame === null) out.frame = null;
  else if (typeof raw.frame === 'string') {
    const h = normalizeHex(raw.frame);
    if (h) out.frame = h;
  }
  if (typeof raw.pattern === 'string' && BUILTIN_PATTERN_NAMES.has(raw.pattern)) {
    out.pattern = raw.pattern;
  }
  if (typeof raw.opacity === 'number' && Number.isFinite(raw.opacity)) {
    out.opacity = Math.max(0, Math.min(1, raw.opacity));
  }
  if (typeof raw.line === 'string' && BUILTIN_LINE_NAMES.has(raw.line)) {
    out.line = raw.line;
  }
  if (Number.isInteger(raw.width) && raw.width >= 0 && raw.width <= 4) {
    out.width = raw.width;
  }
  if (typeof raw.cross === 'boolean') {
    out.cross = raw.cross;
  }
  if (typeof raw.disabled === 'boolean') {
    out.disabled = raw.disabled;
  }
  return Object.keys(out).length ? out : null;
}

export function diffLayerDraft(draft, initial, existingOverride, touched, baseDisplayName) {
  if (draft.resetToBase) return null;
  const out = existingOverride ? { ...existingOverride } : {};
  const changed = (k) => (touched ? touched.has(k) : true);

  if (changed('name')) {
    const trimmedName = (draft.name ?? '').trim();
    if (trimmedName && trimmedName !== baseDisplayName) out.name = trimmedName;
    else delete out.name;
  }
  if (changed('fill')) {
    const nextFill = draft.fillEnabled ? draft.fillHex : null;
    const baseFill = initial?.fillEnabled ? initial.fillHex : null;
    if (nextFill !== baseFill || existingOverride?.fill !== undefined) out.fill = nextFill;
  }
  if (changed('frame')) {
    const nextFrame = draft.width === 0 ? null : draft.frameHex;
    const baseFrame = initial?.frameEnabled ? initial.frameHex : null;
    if (nextFrame !== baseFrame || existingOverride?.frame !== undefined) out.frame = nextFrame;
  }
  if (changed('pattern')) {
    if (draft.pattern && BUILTIN_PATTERN_NAMES.has(draft.pattern)) {
      if (draft.pattern !== initial?.pattern || existingOverride?.pattern !== undefined) {
        out.pattern = draft.pattern;
      }
    }
  }
  if (changed('opacity')) {
    const nextOp = Math.max(0, Math.min(1, Math.round(draft.opacity) / 100));
    if (draft.opacity !== initial?.opacity || existingOverride?.opacity !== undefined) {
      out.opacity = nextOp;
    }
  }
  if (changed('line')) {
    if (draft.line && BUILTIN_LINE_NAMES.has(draft.line)) {
      if (draft.line !== initial?.line || existingOverride?.line !== undefined) {
        out.line = draft.line;
      }
    }
  }
  if (changed('width')) {
    if (draft.width !== initial?.width || existingOverride?.width !== undefined) {
      out.width = draft.width;
      if (draft.width === 0) out.frame = null;
      else if (!('frame' in out) && !initial?.frameEnabled) out.frame = draft.frameHex;
    }
  }
  if (changed('cross')) {
    if (draft.cross !== initial?.cross || existingOverride?.cross !== undefined) {
      out.cross = draft.cross;
    }
  }
  return Object.keys(out).length ? out : null;
}

// Build a valid `user`-level laylark-layer-styles/1 document for overrides matching the current scene.
export function buildUserStyleDoc(scene, overridesMap, livePreview = null, entryIdByLd = null, baseDisabledByLd = null) {
  if (!scene || !Array.isArray(scene.layers) || !scene.layers.length) return null;
  const combined = new Map(overridesMap);
  if (livePreview && livePreview.ldKey) {
    if (livePreview.style) combined.set(livePreview.ldKey, livePreview.style);
    else combined.delete(livePreview.ldKey);
  }
  if (!combined.size) return null;

  const layers = [];
  const usedIds = new Set();
  for (const sl of scene.layers) {
    const ldKey = sl.ld[0] + '/' + sl.ld[1];
    const ov = combined.get(ldKey);
    if (!ov) continue;
    const knownId = entryIdByLd?.get?.(ldKey) || null;
    const isAutoMissing = !!(knownId && knownId.startsWith('auto:'));
    const hasVisualOverride = ['name', 'fill', 'frame', 'pattern', 'opacity', 'line', 'width', 'cross'].some((k) => k in ov);
    // Keep pure enable/disable toggles on unstyled `auto:L/D` layers attached to their `auto:L/D`
    // entry so they remain inside the unstyled group rather than being promoted out of it.
    const keepAsAuto = isAutoMissing && !hasVisualOverride;
    const id = keepAsAuto ? knownId : (knownId && !isAutoMissing ? knownId : ldKey);
    if (usedIds.has(id)) continue;
    usedIds.add(id);

    const entry = { id };
    if (!keepAsAuto && (!knownId || isAutoMissing)) entry.source = { ld: [sl.ld[0], sl.ld[1]] };
    if ('name' in ov) entry.name = ov.name;
    if ('fill' in ov) entry.fill = ov.fill;
    if ('frame' in ov) entry.frame = ov.frame;
    if ('pattern' in ov) entry.pattern = ov.pattern;
    if ('opacity' in ov) entry.opacity = ov.opacity;
    if ('line' in ov) entry.line = ov.line;
    if ('width' in ov) entry.width = ov.width;
    if ('cross' in ov) entry.cross = ov.cross;
    // When promoting a default-disabled unstyled `auto:L/D` entry due to visual edits,
    // explicitly carry its disabled baseline so visual edits never silently enable it.
    const promotedAutoDisabled =
      isAutoMissing && !keepAsAuto && (baseDisabledByLd ? baseDisabledByLd.get(ldKey) !== false : true);
    if ('disabled' in ov) entry.disabled = ov.disabled;
    else if (promotedAutoDisabled) entry.disabled = true;
    layers.push(entry);
  }
  if (!layers.length) return null;
  return { format: FORMAT, layers };
}

// Export the currently resolved styles as a standalone laylark-layer-styles/1 JSON object
// that passes validate(doc, 'pdk') with zero errors and zero warnings and re-imports cleanly.
export function exportCurrentStylesDoc(scene, res, title = 'Laylark Layer Styles', opts = null) {
  const layers = [];
  const usedIds = new Set();
  const usedShortcuts = new Set();
  const getShortcut = typeof opts?.getShortcut === 'function' ? opts.getShortcut : null;
  const entryVis = Array.isArray(opts?.entryVis) ? opts.entryVis : null;
  const logicalVis = Array.isArray(opts?.logicalVis) ? opts.logicalVis : null;
  if (scene && res && Array.isArray(res.entries)) {
    const ldCounts = new Map();
    const pendingItems = [];
    res.entries.forEach((entry, ei) => {
      if (!entry.layers || !entry.layers.length) return;
      const p = res.passes[entry.passes.at(-1)];
      if (!p) return;
      const kinds =
        p.shapes && !p.texts ? ['shapes'] : !p.shapes && p.texts ? ['texts'] : null;
      const kindsTag = kinds ? kinds.join('+') : 'all';
      for (const j of entry.layers) {
        const sl = scene.layers[j];
        if (!sl || !Array.isArray(sl.ld)) continue;
        const ldKey = sl.ld[0] + '/' + sl.ld[1];
        ldCounts.set(ldKey, (ldCounts.get(ldKey) || 0) + 1);
        pendingItems.push({ entry, ei, p, sl, ldKey, kinds, kindsTag });
      }
    });

    // Reserve active (enabled) layers' shortcuts first so disabled layers never steal an active key.
    const assignedShortcut = new Map();
    const tryAssignShortcut = (idx, rec) => {
      const rawSc = getShortcut
        ? getShortcut(rec.ldKey, rec.entry)
        : (rec.entry.layers.length === 1 ? rec.entry.shortcut : null);
      const normSc = rawSc ? normalizeShortcutString(rawSc) : null;
      if (normSc && !BUILTIN_VIEWER_SHORTCUTS.has(normSc) && !usedShortcuts.has(normSc)) {
        usedShortcuts.add(normSc);
        assignedShortcut.set(idx, normSc);
      }
    };
    pendingItems.forEach((rec, idx) => {
      if (!rec.entry.disabled) tryAssignShortcut(idx, rec);
    });
    pendingItems.forEach((rec, idx) => {
      if (rec.entry.disabled) tryAssignShortcut(idx, rec);
    });

    pendingItems.forEach((rec, idx) => {
      const { entry, ei, p, sl, ldKey, kinds, kindsTag } = rec;
      const baseName = entryDisplayName(entry, scene.layers);
      const sourceObj = { ld: [sl.ld[0], sl.ld[1]] };
      if (kinds) sourceObj.kinds = kinds;

      const multiOnLd = (ldCounts.get(ldKey) || 0) > 1;
      const rawId =
        entry.id && !entry.id.startsWith('auto:')
          ? (entry.layers.length === 1 ? entry.id : `${entry.id}:${ldKey}`)
          : (multiOnLd ? `${ldKey}:${kindsTag}` : ldKey);
      let finalId = rawId;
      let suffix = 2;
      while (usedIds.has(finalId)) finalId = `${rawId}#${suffix++}`;
      usedIds.add(finalId);

      const item = {};
      if (multiOnLd || finalId !== ldKey) item.id = finalId;
      item.source = sourceObj;

      const layerName =
        entry.layers.length === 1
          ? baseName
          : sl.names?.[0] || baseName || ldKey;
      if (layerName && layerName !== ldKey) item.name = layerName;

      item.fill = p.fill != null ? hex(p.fill) : null;
      item.frame = p.frame != null ? hex(p.frame) : null;

      if (p.pattern != null && res.patterns[p.pattern]) {
        const rows = res.patterns[p.pattern].rows;
        const builtinName = PATTERN_BY_SIG.get(rows.join('/'));
        item.pattern = builtinName || { bitmap: rows.slice() };
      } else {
        item.pattern = p.fill == null ? 'hollow' : 'solid';
      }

      item.opacity =
        typeof p.opacity === 'number' && Number.isFinite(p.opacity)
          ? Math.max(0, Math.min(1, p.opacity))
          : 1;

      if (p.line != null && res.lines[p.line]) {
        const dash = res.lines[p.line];
        const builtinLine = LINE_BY_DASH.get(dash);
        item.line = builtinLine || { dash };
      } else {
        item.line = 'solid';
      }

      item.width = Number.isInteger(p.width) ? Math.max(0, Math.min(16, p.width)) : 1;
      if (p.dashScale === false) item.dash_scale = false;
      if (p.cross != null) {
        item.cross = p.frame != null && p.cross === p.frame ? true : hex(p.cross);
      } else {
        item.cross = false;
      }

      const logicalVisible = logicalVis
        ? logicalVis[ei] !== false
        : entry.disabled
          ? (entryVis ? (entryVis[ei] !== false || entry.visible !== false) && entry.visible !== false : entry.visible !== false)
          : (entryVis ? entryVis[ei] !== false : entry.visible !== false);
      if (entry.disabled === true) item.disabled = true;
      if (!logicalVisible) item.visible = false;
      if (entry.selectable === false) item.selectable = false;

      if (p.text) {
        const textOut = {};
        const defaultTextColor = p.frame ?? p.fill;
        if (p.text.color != null && p.text.color !== defaultTextColor) {
          textOut.color = hex(p.text.color);
        }
        if (p.text.visible === false) textOut.visible = false;
        if (typeof p.text.size === 'number' && p.text.size > 0) {
          textOut.size = p.text.size;
          if (p.text.unit === 'um' || p.text.unit === 'px') textOut.unit = p.text.unit;
        }
        if (typeof p.text.font === 'string' && p.text.font.trim()) {
          textOut.font = p.text.font.trim();
        }
        if (Object.keys(textOut).length) item.text = textOut;
      }

      const sc = assignedShortcut.get(idx);
      if (sc) item.shortcut = sc;

      layers.push(item);
    });
  }
  return {
    format: FORMAT,
    title: title || 'Laylark Layer Styles',
    base: res?.medium === 'light' ? 'light' : 'dark',
    layers
  };
}

function drawPatternPreview(canvas, bitmap, fillHex, frameHex, opacity, cross, width) {
  const ctx = canvas.getContext('2d');
  const w = canvas.width;
  const h = canvas.height;
  ctx.clearRect(0, 0, w, h);
  canvas.style.borderColor = width > 0 && frameHex ? frameHex : 'transparent';

  if (fillHex && bitmap) {
    const isHollow = bitmap.every((r) => !r.includes('*'));
    if (!isHollow) {
      ctx.save();
      ctx.fillStyle = fillHex;
      ctx.globalAlpha = opacity;
      const isSolid = bitmap.every((r) => !r.includes('.'));
      if (isSolid) {
        ctx.fillRect(0, 0, w, h);
      } else {
        const bh = bitmap.length;
        const bw = bitmap[0].length;
        for (let y = 0; y < h; y++) {
          const row = bitmap[y % bh];
          for (let x = 0; x < w; x++) {
            if (row[x % bw] === '*') ctx.fillRect(x, y, 1, 1);
          }
        }
      }
      ctx.restore();
    }
  }

  if (cross && width > 0 && frameHex) {
    ctx.save();
    ctx.strokeStyle = frameHex;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0.5, 0.5);
    ctx.lineTo(w - 0.5, h - 0.5);
    ctx.moveTo(w - 0.5, 0.5);
    ctx.lineTo(0.5, h - 0.5);
    ctx.stroke();
    ctx.restore();
  }
}

export function createLayerEditor({
  ui,
  session = null,
  embedded = false,
  getScene,
  getResolved,
  getBaseResolved,
  getEntryVis = null,
  onStyleChange,
  onApplyStyle,
  onToggleByLd,
  onExportSaved = null
}) {
  const desktop = !!session?.desktop;
  const savedPreset = readPref(PRESET_KEY, embedded);
  let preset = savedPreset === 'stipple' ? 'stipple' : 'translucent';

  const overrides = new Map();
  function loadOverridesObject(rawOverrides) {
    overrides.clear();
    if (rawOverrides && typeof rawOverrides === 'object' && !Array.isArray(rawOverrides)) {
      for (const [k, v] of Object.entries(rawOverrides)) {
        if (!/^\d+\/\d+$/.test(k)) continue;
        const clean = sanitizeOverride(v);
        if (clean) overrides.set(k, clean);
      }
    }
  }
  loadOverridesObject(readPref(OVERRIDES_KEY, embedded));

  // User shortcut overrides: absent = inherit style default; '' = explicitly cleared; combo = custom binding.
  const shortcuts = new Map();
  function loadShortcutsObject(rawShortcuts) {
    shortcuts.clear();
    if (rawShortcuts && typeof rawShortcuts === 'object' && !Array.isArray(rawShortcuts)) {
      for (const [k, v] of Object.entries(rawShortcuts)) {
        if (!/^\d+\/\d+$/.test(k) || typeof v !== 'string') continue;
        if (v === '') {
          shortcuts.set(k, '');
          continue;
        }
        const norm = normalizeShortcutString(v);
        if (norm && !BUILTIN_VIEWER_SHORTCUTS.has(norm)) {
          shortcuts.set(k, norm);
        }
      }
    }
  }
  loadShortcutsObject(readPref(SHORTCUTS_KEY, embedded));

  function styleDefaultsMap() {
    const out = new Map();
    const scene = getScene?.();
    const baseRes = getBaseResolved?.() || getResolved?.();
    if (!scene || !Array.isArray(baseRes?.entries)) return out;
    for (const entry of baseRes.entries) {
      if (entry.layers?.length !== 1 || !entry.shortcut) continue;
      const sl = scene.layers[entry.layers[0]];
      if (!sl) continue;
      const ldKey = sl.ld[0] + '/' + sl.ld[1];
      if (!out.has(ldKey)) out.set(ldKey, entry.shortcut);
    }
    return out;
  }

  function styleDefaultShortcut(ldKey) {
    return styleDefaultsMap().get(ldKey) || '';
  }

  function activeSceneLdSet() {
    const scene = getScene?.();
    const res = getResolved?.();
    if (!scene || !Array.isArray(scene.layers)) return null;
    const enabled = new Set();
    if (Array.isArray(res?.entries)) {
      for (const entry of res.entries) {
        if (entry.disabled || !entry.layers?.length) continue;
        for (const li of entry.layers) {
          const ld = scene.layers[li]?.ld;
          if (ld) enabled.add(ld[0] + '/' + ld[1]);
        }
      }
    } else {
      for (const sl of scene.layers) {
        if (sl?.ld) enabled.add(sl.ld[0] + '/' + sl.ld[1]);
      }
    }
    return enabled;
  }

  function effectiveShortcutsMap() {
    const activeLds = activeSceneLdSet();
    const out = new Map();
    const claimed = new Set();
    for (const [ldKey, bound] of shortcuts.entries()) {
      if (activeLds && !activeLds.has(ldKey)) continue;
      if (!bound || BUILTIN_VIEWER_SHORTCUTS.has(bound) || claimed.has(bound)) continue;
      out.set(ldKey, bound);
      claimed.add(bound);
    }
    for (const [ldKey, bound] of styleDefaultsMap().entries()) {
      if (activeLds && !activeLds.has(ldKey)) continue;
      if (shortcuts.has(ldKey)) continue;
      if (!bound || BUILTIN_VIEWER_SHORTCUTS.has(bound) || claimed.has(bound)) continue;
      out.set(ldKey, bound);
      claimed.add(bound);
    }
    return out;
  }

  function storedOrDefaultShortcut(ldKey) {
    if (shortcuts.has(ldKey)) return shortcuts.get(ldKey) || '';
    return styleDefaultShortcut(ldKey);
  }

  function baseEntryForLd(ldKey) {
    const scene = getScene?.();
    const baseRes = getBaseResolved?.();
    if (!scene || !Array.isArray(baseRes?.entries)) return null;
    return (
      baseRes.entries.find(
        (e) => e.layers?.length === 1 && scene.layers[e.layers[0]]?.ld?.join('/') === ldKey
      ) || null
    );
  }

  function setDisabled(ldKey, disabled) {
    if (!/^\d+\/\d+$/.test(ldKey)) return false;
    const nextDisabled = !!disabled;
    const baseEntry = baseEntryForLd(ldKey);
    const baseDisabled = !!baseEntry?.disabled;
    const cur = overrides.get(ldKey) ? { ...overrides.get(ldKey) } : {};
    if (nextDisabled === baseDisabled) {
      delete cur.disabled;
    } else {
      cur.disabled = nextDisabled;
    }
    if (Object.keys(cur).length) overrides.set(ldKey, cur);
    else overrides.delete(ldKey);
    persistOverrides();
    (onApplyStyle || onStyleChange)?.();
    return true;
  }

  function hasDisabledLayers() {
    const res = getResolved?.();
    return !!res?.entries?.some((e) => e.layers?.length && e.disabled);
  }

  function enableAllLayers() {
    const scene = getScene?.();
    const res = getResolved?.();
    let changedAny = false;
    if (scene && Array.isArray(res?.entries)) {
      for (const entry of res.entries) {
        if (!entry.disabled || !entry.layers?.length) continue;
        for (const li of entry.layers) {
          const sl = scene.layers[li];
          if (!sl) continue;
          const ldKey = sl.ld[0] + '/' + sl.ld[1];
          const baseEntry = baseEntryForLd(ldKey);
          const cur = overrides.get(ldKey) ? { ...overrides.get(ldKey) } : {};
          if (baseEntry?.disabled) {
            cur.disabled = false;
            overrides.set(ldKey, cur);
          } else {
            delete cur.disabled;
            if (Object.keys(cur).length) overrides.set(ldKey, cur);
            else overrides.delete(ldKey);
          }
          changedAny = true;
        }
      }
    }
    for (const [ldKey, ov] of Array.from(overrides.entries())) {
      if (ov.disabled === true) {
        const next = { ...ov };
        delete next.disabled;
        if (Object.keys(next).length) overrides.set(ldKey, next);
        else overrides.delete(ldKey);
        changedAny = true;
      }
    }
    if (!changedAny) return false;
    persistOverrides();
    (onApplyStyle || onStyleChange)?.();
    return true;
  }

  function persistOverrides() {
    const obj = Object.fromEntries(overrides);
    writePref(OVERRIDES_KEY, obj, embedded);
    if (desktop) session.saveSetting?.('layerOverrides', obj);
  }

  function persistShortcuts() {
    const obj = Object.fromEntries(shortcuts);
    writePref(SHORTCUTS_KEY, obj, embedded);
    if (desktop) session.saveSetting?.('layerShortcuts', obj);
  }

  function getPreset() {
    return preset;
  }

  function setPreset(next) {
    preset = next === 'stipple' ? 'stipple' : 'translucent';
    writePref(PRESET_KEY, preset, embedded);
    if (desktop) session.saveSetting?.('stylePreset', preset);
  }

  function applyStored(raw) {
    if (!raw || typeof raw !== 'object') return;
    if (typeof raw.stylePreset === 'string') {
      preset = raw.stylePreset === 'stipple' ? 'stipple' : 'translucent';
      writePref(PRESET_KEY, preset, embedded);
    }
    if (raw.layerOverrides && typeof raw.layerOverrides === 'object' && !Array.isArray(raw.layerOverrides)) {
      loadOverridesObject(raw.layerOverrides);
      writePref(OVERRIDES_KEY, Object.fromEntries(overrides), embedded);
    }
    if (raw.layerShortcuts && typeof raw.layerShortcuts === 'object' && !Array.isArray(raw.layerShortcuts)) {
      loadShortcutsObject(raw.layerShortcuts);
      writePref(SHORTCUTS_KEY, Object.fromEntries(shortcuts), embedded);
    }
    if (getScene?.()) onStyleChange?.();
  }

  function getShortcut(ldKey) {
    return effectiveShortcutsMap().get(ldKey) || '';
  }

  function hasAnyOverrides() {
    return overrides.size > 0 || shortcuts.size > 0;
  }

  function userStyleFile(scene, baseRes) {
    const entryIdByLd = new Map();
    const baseDisabledByLd = new Map();
    if (scene && baseRes && Array.isArray(baseRes.entries)) {
      for (const entry of baseRes.entries) {
        if (!entry.layers || entry.layers.length !== 1) continue;
        const sl = scene.layers[entry.layers[0]];
        if (!sl) continue;
        const ldKey = sl.ld[0] + '/' + sl.ld[1];
        if (!entryIdByLd.has(ldKey)) {
          entryIdByLd.set(ldKey, entry.id);
          baseDisabledByLd.set(ldKey, !!entry.disabled);
        }
      }
    }
    const doc = buildUserStyleDoc(scene, overrides, null, entryIdByLd, baseDisabledByLd);
    return doc ? { level: 'user', name: 'layer-overrides', doc } : null;
  }

  function exportStyles() {
    const scene = getScene?.();
    const res = getResolved?.();
    if (!scene || !res) return null;
    const title = t('Laylark 导出图层样式', 'Laylark Exported Layer Styles');
    const vis = getEntryVis?.() ?? null;
    const doc = exportCurrentStylesDoc(scene, res, title, {
      getShortcut: (ldKey, entry) =>
        entry?.disabled ? storedOrDefaultShortcut(ldKey) : getShortcut(ldKey),
      logicalVis: vis
    });
    const json = JSON.stringify(doc, null, 2) + '\n';
    if (desktop && typeof session?.saveStyleFile === 'function') {
      return session.saveStyleFile('laylark-styles.json', json).then((saved) => {
        if (saved) onExportSaved?.(saved);
        return { doc, saved };
      });
    }
    const a = document.createElement('a');
    a.download = 'laylark-styles.json';
    a.href = URL.createObjectURL(new Blob([json], { type: 'application/json' }));
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
    return doc;
  }

  function resetAll() {
    overrides.clear();
    shortcuts.clear();
    persistOverrides();
    persistShortcuts();
    (onApplyStyle || onStyleChange)?.();
  }

  function labelMapForScene() {
    const map = new Map();
    const scene = getScene?.();
    const res = getResolved?.();
    if (!scene) return map;
    for (const sl of scene.layers || []) {
      const ldKey = sl.ld[0] + '/' + sl.ld[1];
      map.set(ldKey, sl.names?.[0] ? `${sl.names[0]} (${ldKey})` : ldKey);
    }
    if (res && Array.isArray(res.entries)) {
      for (const e of res.entries) {
        if (e.layers?.length === 1) {
          const sl = scene.layers[e.layers[0]];
          if (!sl) continue;
          const ldKey = sl.ld[0] + '/' + sl.ld[1];
          const disp = entryDisplayName(e, scene.layers).split(' - ')[0];
          map.set(ldKey, disp && disp !== ldKey ? `${disp} (${ldKey})` : ldKey);
        }
      }
    }
    return map;
  }

  function openContextMenu(x, y, ctx) {
    const boundKey = getShortcut(ctx.ldKey);
    const isDisabled = !!ctx.isDisabled;
    ui.menu.open(
      [
        {
          id: 'layer-edit',
          label: t('编辑图层样式与快捷键…', 'Edit Layer Style & Shortcut…'),
          action: () => openEditor(ctx)
        },
        {
          id: 'layer-solo',
          label: ctx.isSolo ? t('取消独显（恢复）', 'Exit Solo (Restore)') : t('独显 / 恢复', 'Solo / Restore'),
          disabled: isDisabled,
          action: () => ctx.solo()
        },
        {
          id: 'layer-toggle',
          label: ctx.isVisible ? t('隐藏此层', 'Hide Layer') : t('显示此层', 'Show Layer'),
          shortcut: boundKey || undefined,
          disabled: isDisabled,
          action: () => ctx.toggle()
        },
        '-',
        {
          id: 'layer-disable',
          label: isDisabled ? t('启用图层', 'Enable Layer') : t('禁用图层', 'Disable Layer'),
          action: () => setDisabled(ctx.ldKey, !isDisabled)
        },
        {
          id: 'layer-enable-all',
          label: t('全部启用', 'Enable All Layers'),
          disabled: !hasDisabledLayers(),
          action: () => enableAllLayers()
        },
        '-',
        {
          id: 'layer-export-styles',
          label: t('导出当前样式 JSON…', 'Export Current Styles JSON…'),
          action: () => exportStyles()
        },
        {
          id: 'layer-reset-all',
          label: t('恢复全部默认图层样式', 'Reset All Custom Layer Overrides'),
          disabled: !hasAnyOverrides(),
          action: () => resetAll()
        }
      ],
      x,
      y
    );
  }

  function readStateFromPass(scene, res, entry, ldKey) {
    const p = res?.passes?.[entry?.passes?.at(-1)];
    const [L, D] = ldKey.split('/').map(Number);
    const fallbackHex = autoColor(L, D).toUpperCase();
    const fillEnabled = p ? p.fill != null : true;
    const frameHex = p?.frame != null ? hex(p.frame).toUpperCase() : (p?.fill != null ? hex(p.fill).toUpperCase() : fallbackHex);
    const fillHex = p?.fill != null ? hex(p.fill).toUpperCase() : frameHex;
    let pattern = 'solid';
    if (p) {
      if (p.pattern != null && res.patterns[p.pattern]) {
        const sig = res.patterns[p.pattern].rows.join('/');
        pattern = PATTERN_BY_SIG.get(sig) ?? null; // null = custom PDK bitmap
      } else {
        pattern = p.fill == null ? 'hollow' : 'solid';
      }
    }
    let line = 'solid';
    if (p && p.line != null && res.lines[p.line]) {
      line = LINE_BY_DASH.get(res.lines[p.line]) ?? ''; // '' = custom PDK dash
    }
    const frameEnabled = p ? p.frame != null && (p.width ?? 1) > 0 : true;
    const width = !frameEnabled ? 0 : p && Number.isInteger(p.width) ? Math.max(0, Math.min(4, p.width)) : 1;
    const opacity = p && typeof p.opacity === 'number' ? Math.round(p.opacity * 100) : 35;
    const cross = !!(p && p.cross != null);
    const displayName = entryDisplayName(entry, scene?.layers || []).split(' - ')[0];
    return {
      name: displayName,
      fillEnabled,
      frameEnabled,
      fillHex,
      frameHex,
      frameMatch: fillHex === frameHex,
      pattern,
      opacity,
      line,
      width,
      cross
    };
  }

  function openEditor(ctx) {
    const dialog = el('layerEditorModal');
    const scene = getScene?.();
    const res = getResolved?.();
    const baseRes = getBaseResolved?.() || res;
    if (!dialog || !scene || !res) return;

    const ldKey = ctx.ldKey;
    const entry = res.entries[ctx.entryIndex] || ctx.entry;
    const baseEntry =
      baseRes?.entries?.find((e) => e.id === entry.id) ||
      baseRes?.entries?.find((e) => e.layers?.length === 1 && scene.layers[e.layers[0]].ld.join('/') === ldKey) ||
      entry;

    const initial = readStateFromPass(scene, res, entry, ldKey);
    const baseState = readStateFromPass(scene, baseRes, baseEntry, ldKey);
    const existingOverride = overrides.get(ldKey) || null;
    const baseDisplayName = baseState.name;

    const touched = new Set();
    const draft = {
      name: existingOverride?.name ?? initial.name,
      fillEnabled: initial.fillEnabled,
      fillHex: initial.fillHex,
      frameHex: initial.frameHex,
      frameMatch: initial.frameMatch,
      pattern: initial.pattern,
      opacity: initial.opacity,
      line: initial.line,
      width: initial.width,
      cross: initial.cross,
      shortcut: entry?.disabled ? storedOrDefaultShortcut(ldKey) : getShortcut(ldKey),
      resetToBase: false,
      shortcutReset: false
    };

    dialog.replaceChildren();
    dialog.dataset.ld = ldKey;

    // Header: Title + live preview swatch
    const head = node('div', '', 'le-head');
    const title = node(
      'h3',
      t(`编辑图层样式 · ${initial.name} (${ldKey})`, `Edit Layer Style · ${initial.name} (${ldKey})`)
    );
    const previewCanvas = node('canvas', '', 'le-preview');
    previewCanvas.width = 64;
    previewCanvas.height = 28;
    head.append(title, previewCanvas);
    dialog.append(head);

    const body = node('div', '', 'le-body');

    // 1. Display name
    const nameRow = node('div', '', 'le-row');
    const nameLbl = node('label', t('显示名称', 'Display Name'));
    nameLbl.htmlFor = 'leName';
    const nameInput = node('input');
    nameInput.type = 'text';
    nameInput.id = 'leName';
    nameInput.className = 'le-text';
    nameInput.value = draft.name;
    nameInput.placeholder = baseDisplayName || ldKey;
    nameRow.append(nameLbl, nameInput);
    body.append(nameRow);

    // 2. Fill color row
    const fillRow = node('div', '', 'le-color-row');
    const fillChkWrap = node('label', '', 'le-chk');
    const fillEnable = node('input');
    fillEnable.type = 'checkbox';
    fillEnable.id = 'leFillEnable';
    fillEnable.checked = draft.fillEnabled;
    fillChkWrap.append(fillEnable, node('span', t('填充色', 'Fill Color')));
    const fillHex = node('input');
    fillHex.type = 'text';
    fillHex.id = 'leFillHex';
    fillHex.className = 'cs-hex';
    fillHex.value = draft.fillHex;
    fillHex.maxLength = 7;
    fillHex.setAttribute('aria-label', t('填充十六进制色值', 'Fill hex color'));
    const fillPick = node('input');
    fillPick.type = 'color';
    fillPick.id = 'leFillPick';
    fillPick.className = 'cs-picker';
    fillPick.value = draft.fillHex;
    fillPick.setAttribute('aria-label', t('选择填充色', 'Pick fill color'));
    fillRow.append(fillChkWrap, fillHex, fillPick);
    body.append(fillRow);

    // 3. Frame color row
    const frameRow = node('div', '', 'le-color-row');
    const frameLeft = node('div', '', 'le-frame-lbl');
    frameLeft.append(node('span', t('边框色', 'Frame Color')));
    const frameMatchWrap = node('label', '', 'le-chk le-subchk');
    const frameMatch = node('input');
    frameMatch.type = 'checkbox';
    frameMatch.id = 'leFrameMatch';
    frameMatch.checked = draft.frameMatch;
    frameMatchWrap.append(frameMatch, node('span', t('同步填充色', 'Match fill')));
    frameLeft.append(frameMatchWrap);
    const frameHex = node('input');
    frameHex.type = 'text';
    frameHex.id = 'leFrameHex';
    frameHex.className = 'cs-hex';
    frameHex.value = draft.frameHex;
    frameHex.maxLength = 7;
    frameHex.setAttribute('aria-label', t('边框十六进制色值', 'Frame hex color'));
    const framePick = node('input');
    framePick.type = 'color';
    framePick.id = 'leFramePick';
    framePick.className = 'cs-picker';
    framePick.value = draft.frameHex;
    framePick.setAttribute('aria-label', t('选择边框色', 'Pick frame color'));
    frameRow.append(frameLeft, frameHex, framePick);
    body.append(frameRow);

    // 4. Fill pattern visual swatch grid (all builtin KLayout patterns from builtin.json)
    const patSection = node('div', '', 'le-section');
    const patHead = node('div', '', 'le-sec-head');
    const patLbl = node('span', t('填充花纹', 'Fill Pattern'));
    const patName = node('code', draft.pattern || t('自定义 (PDK)', 'Custom (PDK)'), 'le-pat-name');
    patName.id = 'lePatternName';
    patHead.append(patLbl, patName);
    const patGrid = node('div', '', 'le-patterns');
    patGrid.id = 'lePatternGrid';
    patGrid.setAttribute('role', 'radiogroup');
    patGrid.setAttribute('aria-label', t('填充花纹', 'Fill Pattern'));

    const patButtons = EDITOR_PATTERNS.map((pat) => {
      const btn = node('button', '', 'le-pat-btn');
      btn.type = 'button';
      btn.dataset.pattern = pat.name;
      btn.title = pat.name;
      btn.setAttribute('role', 'radio');
      btn.setAttribute('aria-label', pat.name);
      const cv = node('canvas');
      cv.width = 30;
      cv.height = 16;
      btn.append(cv);
      btn.onclick = () => {
        draft.resetToBase = false;
        draft.pattern = pat.name;
        touched.add('pattern');
        if (pat.name === 'hollow') {
          draft.fillEnabled = false;
          fillEnable.checked = false;
          touched.add('fill');
        } else if (!draft.fillEnabled) {
          draft.fillEnabled = true;
          fillEnable.checked = true;
          touched.add('fill');
        }
        syncControls();
      };
      patGrid.append(btn);
      return { pat, btn, cv };
    });
    patSection.append(patHead, patGrid);
    body.append(patSection);

    // 5. Opacity slider
    const opRow = node('div', '', 'le-row');
    const opLbl = node('label', t('不透明度', 'Opacity'));
    opLbl.htmlFor = 'leOpacity';
    const opWrap = node('div', '', 'le-range-wrap');
    const opSlider = node('input');
    opSlider.type = 'range';
    opSlider.id = 'leOpacity';
    opSlider.min = '0';
    opSlider.max = '100';
    opSlider.step = '1';
    opSlider.value = String(draft.opacity);
    const opVal = node('code', draft.opacity + '%', 'le-op-val');
    opVal.id = 'leOpacityVal';
    opWrap.append(opSlider, opVal);
    opRow.append(opLbl, opWrap);
    body.append(opRow);

    // 6. Line style, Width, Cross
    const strokeRow = node('div', '', 'le-stroke-row');
    const lineWrap = node('label', '', 'le-field');
    lineWrap.append(node('span', t('线型', 'Line Style')));
    const lineSel = node('select');
    lineSel.id = 'leLine';
    if (draft.line === '') {
      lineSel.append(new Option(t('保持自定义', 'Keep Custom'), ''));
    }
    for (const ln of EDITOR_LINES) {
      const pair = LINE_LABELS[ln.name];
      const lbl = pair ? t(pair[0], pair[1]) : ln.name;
      lineSel.append(new Option(lbl, ln.name));
    }
    lineSel.value = draft.line;
    lineWrap.append(lineSel);

    const widthWrap = node('label', '', 'le-field');
    widthWrap.append(node('span', t('线宽', 'Width')));
    const widthSel = node('select');
    widthSel.id = 'leWidth';
    for (let w = 0; w <= 4; w++) {
      widthSel.append(new Option(w === 0 ? t('0 px (无边框)', '0 px (No frame)') : w + ' px', String(w)));
    }
    widthSel.value = String(draft.width);
    widthWrap.append(widthSel);

    const crossWrap = node('label', '', 'le-chk le-cross-chk');
    const crossChk = node('input');
    crossChk.type = 'checkbox';
    crossChk.id = 'leCross';
    crossChk.checked = draft.cross;
    crossWrap.append(crossChk, node('span', t('对角叉线 (Cross)', 'Diagonal Cross')));

    strokeRow.append(lineWrap, widthWrap, crossWrap);
    body.append(strokeRow);

    // 7. Visibility shortcut capture
    const keySection = node('div', '', 'le-section');
    const keyRow = node('div', '', 'le-row');
    const keyLbl = node('label', t('显隐快捷键', 'Visibility Shortcut'));
    keyLbl.htmlFor = 'leShortcut';
    const keyWrap = node('div', '', 'le-key-wrap');
    const keyInput = node('input');
    keyInput.type = 'text';
    keyInput.id = 'leShortcut';
    keyInput.className = 'le-key-input';
    keyInput.readOnly = true;
    keyInput.value = draft.shortcut;
    keyInput.placeholder = t('点击后按下按键…', 'Click & press key…');
    const keyClear = node('button', t('清除', 'Clear'));
    keyClear.type = 'button';
    keyClear.id = 'leShortcutClear';
    keyWrap.append(keyInput, keyClear);
    keyRow.append(keyLbl, keyWrap);
    const keyWarn = node('p', '', 'le-key-warn');
    keyWarn.id = 'leShortcutWarn';
    keyWarn.hidden = true;
    keySection.append(keyRow, keyWarn);
    body.append(keySection);

    dialog.append(body);

    // Actions footer
    const actions = node('div', '', 'le-actions');
    const resetBtn = node('button', t('恢复默认', 'Reset Layer'));
    resetBtn.type = 'button';
    resetBtn.id = 'leReset';
    const spacer = node('em');
    const cancelBtn = node('button', t('取消', 'Cancel'));
    cancelBtn.type = 'button';
    cancelBtn.id = 'leCancel';
    const applyBtn = node('button', t('应用', 'Apply'), 'primary');
    applyBtn.type = 'button';
    applyBtn.id = 'leApply';
    actions.append(resetBtn, spacer, cancelBtn, applyBtn);
    dialog.append(actions);

    let pendingReassignLd = null;

    function buildDraftStyle() {
      return diffLayerDraft(draft, initial, existingOverride, touched, baseDisplayName);
    }

    function updateSwatches() {
      const fillForPat = draft.fillEnabled ? draft.fillHex : draft.frameHex;
      const op = Math.max(0.25, draft.opacity / 100);
      for (const { pat, btn, cv } of patButtons) {
        const active = draft.pattern === pat.name;
        btn.classList.toggle('active', active);
        btn.setAttribute('aria-checked', String(active));
        drawPatternPreview(cv, pat.bitmap, fillForPat, fillForPat, op, false, 1);
      }
      const curPatObj = EDITOR_PATTERNS.find((p) => p.name === draft.pattern);
      const bm = curPatObj ? curPatObj.bitmap : ['*'];
      drawPatternPreview(
        previewCanvas,
        bm,
        draft.fillEnabled ? draft.fillHex : null,
        draft.width > 0 ? draft.frameHex : null,
        draft.opacity / 100,
        draft.cross,
        draft.width
      );
      patName.textContent = draft.pattern || t('自定义 (PDK)', 'Custom (PDK)');
    }

    function syncControls() {
      fillHex.disabled = !draft.fillEnabled;
      fillPick.disabled = !draft.fillEnabled;
      fillHex.value = draft.fillHex;
      fillPick.value = draft.fillHex;
      frameHex.value = draft.frameHex;
      framePick.value = draft.frameHex;
      frameMatch.checked = draft.frameMatch;
      opSlider.value = String(draft.opacity);
      opVal.textContent = draft.opacity + '%';
      widthSel.value = String(draft.width);
      crossChk.checked = draft.cross;
      keyInput.value = draft.shortcut;
      keyClear.disabled = !draft.shortcut;
      updateSwatches();
    }

    function showShortcutWarning(msg, isError = false) {
      keyWarn.textContent = msg;
      keyWarn.hidden = !msg;
      keyWarn.classList.toggle('error', isError);
    }

    nameInput.oninput = () => {
      draft.resetToBase = false;
      draft.name = nameInput.value;
      touched.add('name');
      updateSwatches();
    };

    fillEnable.onchange = () => {
      draft.resetToBase = false;
      draft.fillEnabled = fillEnable.checked;
      touched.add('fill');
      if (draft.fillEnabled && draft.pattern === 'hollow') {
        draft.pattern = 'solid';
        touched.add('pattern');
      }
      syncControls();
    };

    fillHex.oninput = () => {
      const h = normalizeHex(fillHex.value);
      fillHex.setAttribute('aria-invalid', String(!h));
      if (!h) return;
      draft.resetToBase = false;
      draft.fillHex = h;
      touched.add('fill');
      fillPick.value = h;
      if (draft.frameMatch) {
        draft.frameHex = h;
        touched.add('frame');
        frameHex.value = h;
        framePick.value = h;
      }
      updateSwatches();
    };

    fillPick.oninput = () => {
      const h = normalizeHex(fillPick.value);
      if (!h) return;
      draft.resetToBase = false;
      draft.fillHex = h;
      touched.add('fill');
      fillHex.value = h;
      fillHex.setAttribute('aria-invalid', 'false');
      if (draft.frameMatch) {
        draft.frameHex = h;
        touched.add('frame');
        frameHex.value = h;
        framePick.value = h;
      }
      updateSwatches();
    };

    frameMatch.onchange = () => {
      draft.resetToBase = false;
      draft.frameMatch = frameMatch.checked;
      if (draft.frameMatch) {
        draft.frameHex = draft.fillHex;
        touched.add('frame');
      }
      syncControls();
    };

    frameHex.oninput = () => {
      const h = normalizeHex(frameHex.value);
      frameHex.setAttribute('aria-invalid', String(!h));
      if (!h) return;
      draft.resetToBase = false;
      draft.frameHex = h;
      touched.add('frame');
      draft.frameMatch = h === draft.fillHex;
      frameMatch.checked = draft.frameMatch;
      framePick.value = h;
      updateSwatches();
    };

    framePick.oninput = () => {
      const h = normalizeHex(framePick.value);
      if (!h) return;
      draft.resetToBase = false;
      draft.frameHex = h;
      touched.add('frame');
      draft.frameMatch = h === draft.fillHex;
      frameMatch.checked = draft.frameMatch;
      frameHex.value = h;
      frameHex.setAttribute('aria-invalid', 'false');
      updateSwatches();
    };

    opSlider.oninput = () => {
      draft.resetToBase = false;
      draft.opacity = Number(opSlider.value);
      touched.add('opacity');
      opVal.textContent = draft.opacity + '%';
      updateSwatches();
    };

    lineSel.onchange = () => {
      draft.resetToBase = false;
      draft.line = lineSel.value;
      touched.add('line');
      updateSwatches();
    };

    widthSel.onchange = () => {
      draft.resetToBase = false;
      draft.width = Number(widthSel.value);
      touched.add('width');
      updateSwatches();
    };

    crossChk.onchange = () => {
      draft.resetToBase = false;
      draft.cross = crossChk.checked;
      touched.add('cross');
      updateSwatches();
    };

    keyInput.onkeydown = (e) => {
      if (e.key === 'Tab' || e.key === 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      if (e.key === 'Backspace' || e.key === 'Delete') {
        draft.shortcut = '';
        draft.shortcutReset = false;
        pendingReassignLd = null;
        showShortcutWarning('');
        syncControls();
        return;
      }
      if (e.ctrlKey || e.metaKey) {
        showShortcutWarning(
          t('Ctrl / Cmd 组合键为系统保留，请使用单键或 Shift / Alt 组合键', 'Ctrl / Cmd combos are reserved; use a single key or Shift / Alt combo'),
          true
        );
        return;
      }
      const combo = normalizeShortcutEvent(e);
      if (!combo) return;
      const conflict = checkShortcutConflict(combo, ldKey, effectiveShortcutsMap(), labelMapForScene());
      if (conflict?.kind === 'builtin') {
        showShortcutWarning(
          t(
            `与内置快捷键冲突（${conflict.combo} · ${conflict.zh}），请更换其他按键`,
            `Conflicts with built-in shortcut (${conflict.combo} · ${conflict.en}); choose another key`
          ),
          true
        );
        return;
      }
      if (conflict?.kind === 'layer') {
        pendingReassignLd = conflict.otherLdKey;
        draft.shortcut = combo;
        draft.shortcutReset = false;
        showShortcutWarning(
          t(
            `快捷键 ${combo} 当前已绑定至 ${conflict.otherLabel}；点击「应用」将改绑至此层`,
            `Shortcut ${combo} is currently bound to ${conflict.otherLabel}; clicking Apply will reassign it here`
          ),
          false
        );
        syncControls();
        return;
      }
      pendingReassignLd = null;
      draft.shortcut = combo;
      draft.shortcutReset = false;
      showShortcutWarning('');
      syncControls();
    };

    keyClear.onclick = () => {
      draft.shortcut = '';
      draft.shortcutReset = false;
      pendingReassignLd = null;
      showShortcutWarning('');
      syncControls();
    };

    resetBtn.onclick = () => {
      draft.resetToBase = true;
      draft.shortcutReset = true;
      touched.clear();
      draft.name = baseState.name;
      draft.fillEnabled = baseState.fillEnabled;
      draft.fillHex = baseState.fillHex;
      draft.frameHex = baseState.frameHex;
      draft.frameMatch = baseState.frameMatch;
      draft.pattern = baseState.pattern;
      draft.opacity = baseState.opacity;
      draft.line = baseState.line;
      draft.width = baseState.width;
      draft.cross = baseState.cross;
      draft.shortcut = styleDefaultShortcut(ldKey);
      pendingReassignLd = null;
      nameInput.value = draft.name;
      fillEnable.checked = draft.fillEnabled;
      lineSel.value = draft.line;
      showShortcutWarning('');
      syncControls();
    };

    cancelBtn.onclick = () => {
      dialog.close('cancel');
    };

    applyBtn.onclick = () => {
      const nextStyle = buildDraftStyle();
      if (nextStyle) overrides.set(ldKey, nextStyle);
      else overrides.delete(ldKey);
      if (pendingReassignLd && effectiveShortcutsMap().get(pendingReassignLd) === draft.shortcut) {
        if (styleDefaultShortcut(pendingReassignLd)) shortcuts.set(pendingReassignLd, '');
        else shortcuts.delete(pendingReassignLd);
      }
      const styleDef = styleDefaultShortcut(ldKey);
      if (draft.shortcutReset || draft.shortcut === styleDef) {
        shortcuts.delete(ldKey);
      } else if (draft.shortcut) {
        shortcuts.set(ldKey, draft.shortcut);
      } else if (styleDef) {
        shortcuts.set(ldKey, '');
      } else {
        shortcuts.delete(ldKey);
      }
      persistOverrides();
      persistShortcuts();
      dialog.close('apply');
      (onApplyStyle || onStyleChange)?.();
    };

    syncControls();
    dialog.showModal();
  }

  function handleShortcut(e) {
    const combo = normalizeShortcutEvent(e);
    if (!combo) return false;
    for (const [ldKey, bound] of effectiveShortcutsMap().entries()) {
      if (bound === combo) {
        return !!onToggleByLd?.(ldKey);
      }
    }
    return false;
  }

  return {
    getPreset,
    setPreset,
    applyStored,
    getShortcut,
    getEffectiveShortcuts: effectiveShortcutsMap,
    setDisabled,
    enableAllLayers,
    hasDisabledLayers,
    hasAnyOverrides,
    userStyleFile,
    openContextMenu,
    openEditor,
    exportStyles,
    resetAll,
    handleShortcut
  };
}
