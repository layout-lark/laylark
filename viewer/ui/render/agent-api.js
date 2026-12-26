// Public values cross a JSON boundary. Session counters and placement ordinals can exceed 2^53.
function copy(value) {
  return JSON.parse(JSON.stringify(value, (key, v) => {
    if (typeof v === 'bigint' || (v != null && ['revision', 'ordinal', 'place_seq', 'flatten_copy'].includes(key)))
      return String(v);
    if (v instanceof Set) return [...v];
    if (v instanceof Map) return Object.fromEntries(v);
    return v;
  }));
}

export function rejectCommand(reason, message) {
  throw Object.assign(Error(message), { reason });
}

const finite = Number.isFinite;
const integer = n => Number.isSafeInteger(n) && n >= 0;
const coord = n => finite(n) && Math.abs(n) <= Number.MAX_SAFE_INTEGER;
const tuple = (v, size, valid) => Array.isArray(v) && v.length === size && [...v].every(valid);
const types = {
  string: v => typeof v === 'string',
  pickMode: v => pickMode.includes(v),
  cellDisplay: v => ['full', 'frame', 'hide'].includes(v),
  text: v => typeof v === 'string' && v.length > 0,
  boolean: v => typeof v === 'boolean',
  positive: n => finite(n) && n > 0,
  coord, integer,
  limit: n => integer(n) && n > 0 && n <= 10000,
  depth: n => n === null || integer(n),
  level: n => ['auto', 'full'].includes(n) || integer(n) || (typeof n === 'string' && /^(0|[1-9]\d{0,19})$/.test(n) && BigInt(n) <= 0xffffffffffffffffn),
  padding: n => finite(n) && n >= 0 && n < 0.5,
  center: v => tuple(v, 2, coord),
  box: v => tuple(v, 4, coord) && v[0] <= v[2] && v[1] <= v[3],
  layer: v => tuple(v, 2, integer) || (typeof v === 'string' && /^\d+\/\d+$/.test(v)),
  setting: (v, a) => ({
    background: ['dark', 'light'], uiTheme: ['dark', 'light', 'system'], language: ['zh', 'en'],
    grid: [true, false], dimming: [true, false, 'darken', 'grayscale', 'both']
  })[a.name]?.includes(v)
};
const zoom = { padding: 'padding?', zoom: 'positive?', factor: 'positive?' };
const pickMode = ['through', 'level'];
const catalog = [
  ['fit', 'Fit to window', {}, 'F'],
  ['zoom-in', 'Zoom in', {}, 'Ctrl++'],
  ['zoom-out', 'Zoom out', {}, 'Ctrl+-'],
  ['set-view', 'Set view', { center: 'center?', bounds: 'box?', ...zoom }],
  ['focus', 'Focus region or cell', { cell: 'text?', box: 'box?', ...zoom }],
  ['go-cell', 'Go to cell', { name: 'text', inPlace: 'boolean?' }],
  ['descend', 'Descend into selection', { inPlace: 'boolean?' }, 'X'],
  ['ascend', 'Return to ancestor', { depth: 'integer?' }, 'Shift+B'],
  ['set-depth', 'Set display depth', { depth: 'depth' }],
  ['pick', 'Pick at DBU point', { x: 'coord', y: 'coord', mode: 'pickMode?', select: 'boolean?' }],
  ['pick-layers', 'List visible layers at DBU point', { x: 'coord', y: 'coord' }],
  ['select', 'Select region or cell', { box: 'box?', cell: 'text?', clear: 'boolean?' }],
  ['clear-selection', 'Clear selection', {}, 'Escape'],
  ['set-pick-mode', 'Set pick mode', { mode: pickMode }, 'H'],
  ['list-layers', 'List style entries'],
  ['set-layer', 'Edit layer visibility', { layer: 'layer?', entryIndex: 'integer?', visible: 'boolean?', solo: 'boolean?', disabled: 'boolean?' }],
  ['all-layers-on', 'Show all layers', {}, 'Shift+A'],
  ['all-layers-off', 'Hide all layers', {}, 'Ctrl+A'],
  ['list-styles', 'List style presets'],
  ['set-style', 'Set style preset', { name: 'text' }],
  ['set-render-mode', 'Set render preference', { mode: ['auto', 'vectors', 'coverage'] }],
  ['set-object-filter', 'Set object display filter', {
    shapes: 'boolean?', text: 'boolean?', pins: 'boolean?',
    cells: 'cellDisplay?', externalGds: 'cellDisplay?',
    rulers: 'boolean?', assertions: 'boolean?'
  }],
  ['set-setting', 'Change viewer setting', { name: ['background', 'uiTheme', 'language', 'grid', 'dimming'], value: 'setting' }],
  ['toggle-grid', 'Toggle grid', {}, 'G', 'grid'],
  ['toggle-ruler', 'Toggle ruler', {}, 'K', 'ruler'],
  ['toggle-layer-pick', 'Toggle pick layers tool', {}, '', 'layerPick'],
  ['toggle-minimal', 'Toggle minimal mode', {}, 'M', 'minimal'],
  ['run-assertions', 'Run offline assertions', { root: 'text?', level: 'level?' }],
  ['list-cells', 'List cells', { query: 'string?', limit: 'limit?' }],
  ['find', 'Find text in current source and locate first match', { text: 'text', limit: 'limit?' }],
  ['export-png', 'Export viewport or DBU crop', { comments: 'boolean?', crop: 'box?' }],
  ['open-file', 'Open file', {}, 'Ctrl+O', null, 'person'],
  ['save-file', 'Save source', {}, 'Ctrl+S', null, 'person'],
  ['export-gds', 'Export GDS', {}, '', null, 'person']
].map(([id, label, args = {}, key, check, agent]) => ({
  id, label, args, keys: key ? [key] : [], check, agent: agent ?? (Object.keys(args).length ? 'args' : 'run')
}));

function valid({ id, args }, a) {
  if (!a || Object.getPrototypeOf(a) !== Object.prototype || Object.keys(a).some(k => !Object.hasOwn(args, k))) return false;
  for (const [key, spec] of Object.entries(args)) {
    if (Array.isArray(spec)) {
      if (!spec.includes(a[key])) return false;
    } else {
      if (spec.endsWith('?') && !Object.hasOwn(a, key)) continue;
      if (!types[spec.replace(/\?$/, '')]?.(a[key], a)) return false;
    }
  }
  const count = (...keys) => keys.filter(k => Object.hasOwn(a, k)).length;
  if (count('zoom', 'factor') > 1) return false;
  switch (id) {
    case 'set-view': return count('center', 'bounds') < 2 && count('center', 'bounds', 'zoom', 'factor') > 0 && (a.padding == null || !!a.bounds);
    case 'focus': return count('cell', 'box') === 1;
    case 'select': return count('cell', 'box', 'clear') === 1 && a.clear !== false;
    case 'set-layer': return count('entryIndex', 'layer') === 1 && count('visible', 'solo', 'disabled') === 1;
    case 'set-object-filter': return count('shapes', 'text', 'pins', 'cells', 'externalGds', 'rulers', 'assertions') > 0;
    case 'export-png': return !a.crop || (a.crop[0] < a.crop[2] && a.crop[1] < a.crop[3]);
    default: return true;
  }
}

export function createAgentAPI({ shell, snapshot, execute, locked, busy, enabled, checked }) {
  let tail = Promise.resolve(), queued = 0, notifying = false, comments = null, capture = null;
  const listeners = new Set();
  function changed() {
    if (notifying || !listeners.size) return;
    notifying = true;
    queueMicrotask(() => {
      notifying = false;
      for (const fn of listeners) {
        try { fn(); } catch (e) { console.error(e); }
      }
    });
  }
  function on(event, fn) {
    if (event !== 'changed' || typeof fn !== 'function') throw TypeError('Expected a changed listener');
    listeners.add(fn);
    return () => listeners.delete(fn);
  }
  const capabilities = () => ({ version: 1, shell, minimalLocked: locked(), comments: !!comments, exports: ['png'] });
  function state() {
    const current = snapshot();
    return copy({
      ...current, version: 1, shell, busy: !!(current.busy || queued || busy()),
      comments: comments?.state() ?? { supported: false, count: 0, pendingCount: 0 }
    });
  }
  const all = () => [...catalog, ...(comments?.commands ?? [])];
  const available = c => !(c.id === 'toggle-minimal' && locked()) && (c.enabled?.() ?? enabled(c.id));
  function commands() {
    return copy(all().map(c => ({
      id: c.id, label: c.label, args: c.args, keys: c.keys ?? [], agent: c.agent,
      check: !!c.check, checked: !!(c.check && checked(c.check)), enabled: available(c)
    })));
  }

  async function dispatch(id, args) {
    const c = all().find(cmd => cmd.id === id);
    if (!c) rejectCommand('not-found', 'Unknown command');
    if (c.agent === 'person' || (id === 'toggle-minimal' && locked())) rejectCommand('refused', 'This command needs user control');
    if (!valid(c, args)) rejectCommand('invalid-args', 'Invalid arguments for ' + id);
    if (id === 'export-png' && args.comments && !comments?.paint) rejectCommand('unsupported', 'Comments are unavailable');
    if (busy()) rejectCommand('busy', 'Viewer is busy');
    if (!available(c)) rejectCommand('disabled', 'Command unavailable in the current view');
    const result = c.run ? await c.run(args) : await execute(id, args, { capture, comments });
    return { ok: true, result: copy(result ?? null) };
  }
  // This FIFO never owns an RPC scheduler lane. Snapshot arguments before yielding.
  function run(id, args = {}, opts = null) {
    let input;
    try { input = structuredClone(args); } catch { input = null; }
    const shouldRun = typeof opts?.shouldRun === 'function' ? opts.shouldRun : null;
    const cancelMessage = opts?.cancelMessage ?? 'Command cancelled before execution';
    queued++;
    changed();
    tail = tail
      .then(() => {
        if (shouldRun && !shouldRun()) {
          return { ok: false, reason: 'cancelled', message: cancelMessage };
        }
        return dispatch(id, input);
      })
      .catch(e => ({ ok: false, reason: e?.reason ?? 'failed', message: String(e?.message ?? e) }))
      .finally(() => { queued--; changed(); });
    return tail;
  }
  const api = Object.freeze({ version: 1, capabilities, commands, run, state, on });
  return {
    api, changed,
    setExportCapture(fn) { capture = fn; },
    registerCommentExtension(extension) {
      if (comments || extension.commands?.some(c => catalog.some(b => b.id === c.id))) throw Error('Duplicate extension');
      comments = extension;
      changed();
      return () => {
        if (comments === extension) comments = null;
        changed();
      };
    }
  };
}

const MAX_BYTES = 24 * 1024 * 1024;
export async function exportPng(renderer, awaitPresented, args, { capture, comments } = {}) {
  const scene = await awaitPresented();
  if (scene?.rgbaMode && (!scene.centerDone || scene.incomplete)) throw Error('Incomplete RGBA center');
  const { cv, ov, gl, view } = renderer;
  if (!scene || scene !== renderer.scene || scene.displayRoot !== renderer.root ||
      !cv.clientWidth || !cv.clientHeight || !cv.width || !cv.height || gl?.isContextLost())
    throw Error('No exportable frame');
  // WebGL uses preserveDrawingBuffer:false. Copy the live surface in this same task.
  renderer.draw();
  if (renderer.maxDepth > 0 && renderer.lastFrame?.depthTruncated &&
      scene.tileLayers.some((tiles, li) => tiles?.length &&
        renderer.res.layers[li].entries.some(ei => renderer.entryVis[ei]) && !scene.vectorLayers.includes(li)))
    rejectCommand('unsupported', 'Display depth requires vector geometry for all visible layers');
  if (gl?.isContextLost() || !cv.width || !cv.height || cv.width !== ov.width || cv.height !== ov.height)
    throw Error('Invalid drawing surface');
  const out = document.createElement('canvas');
  let x = 0, y = 0, right = cv.width, bottom = cv.height;
  if (args.crop) {
    const [x0, y0, x1, y1] = args.crop;
    const px = v => cv.width / 2 + (v - view.cx) * view.s * cv.width / cv.clientWidth;
    const py = v => cv.height / 2 - (v - view.cy) * view.s * cv.height / cv.clientHeight;
    x = Math.max(0, Math.floor(px(x0)));
    y = Math.max(0, Math.floor(py(y1)));
    right = Math.min(right, Math.ceil(px(x1)));
    bottom = Math.min(bottom, Math.ceil(py(y0)));
    if (right <= x || bottom <= y) rejectCommand('invalid-args', 'Crop outside viewport');
  }
  out.width = right - x;
  out.height = bottom - y;
  const ctx = out.getContext('2d');
  ctx.drawImage(cv, -x, -y);
  ctx.drawImage(ov, -x, -y);
  if (args.comments) comments.paint(ctx, { x, y });
  const mime = 'image/png';
  const blob = out.toBlob
    ? await new Promise(resolve => out.toBlob(resolve, mime))
    : new Blob([Uint8Array.from(atob(out.toDataURL(mime).split(',')[1]), c => c.charCodeAt(0))], { type: mime });
  if (!blob?.size || blob.size > MAX_BYTES) throw Error('PNG encoding failed or exceeded 24 MiB');
  const info = { name: 'layout.png', mime, width: out.width, height: out.height, bytes: blob.size };
  if (capture && await capture(blob, { ...info })) return info;
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = '';
  for (let i = 0; i < bytes.length; i += 32768) binary += String.fromCharCode(...bytes.subarray(i, i + 32768));
  return { ...info, base64: btoa(binary) };
}
