// RNL-inspired Color Scheme manager & live-preview dialog, plus safe non-embed preference
// persistence. All colors apply strictly via CSSOM custom properties (zero <style> injection,
// 100% CSP style-src 'self' compliant), and ?embed=1 never touches browser storage.
import { el, node, t } from './chrome.js';

export const COLOR_FIELDS = [
  ['keyword', '关键字 (def / class / for)', 'Keywords (def / class / for)', '#7C22CE', '#C792EA'],
  ['definition', '定义与函数 (@cell / place)', 'Definitions & functions', '#0B5CAD', '#6CB6FF'],
  ['decorator', '装饰器与注解 (@entry)', 'Decorators & metadata', '#B45309', '#F6B756'],
  ['string', '字符串', 'Strings', '#0A7B4F', '#7EE787'],
  ['number', '数值与字面量', 'Numbers & literals', '#C2410C', '#FFAB70'],
  ['comment', '注释', 'Comments', '#64748B', '#8B949E'],
  ['operator', '运算符与标点', 'Operators & punctuation', '#475569', '#A5B4C6'],
  ['text', '正文代码', 'Plain code text', '#18181B', '#E6EDF3'],
  ['background', '编辑器背景', 'Editor background', '#FFFFFF', '#1D1F24'],
  ['hlBg', '高亮行背景', 'Highlighted line background', '#FFE8C2', '#4D3514'],
  ['hlAccent', '高亮行边条', 'Highlighted line accent', '#E8590C', '#FF922B'],
  ['selection', '画布选中高亮色', 'Canvas selection highlight', '#E8590C', '#FFB24D'],
  ['grid', '网格 / 原点 / 坐标轴', 'Grid / Origin / Axes', '#000000', '#FFFFFF']
];

const CSS_VARS = {
  keyword: '--code-keyword',
  definition: '--code-definition',
  decorator: '--code-decorator',
  string: '--code-string',
  number: '--code-number',
  comment: '--code-comment',
  operator: '--code-operator',
  text: '--code-text',
  background: '--code-bg',
  hlBg: '--code-hl-bg',
  hlAccent: '--code-hl-accent'
};

export function canvasGridDefault(canvasDark) {
  return canvasDark ? '#FFFFFF' : '#000000';
}

export function defaultsFor(dark) {
  const idx = dark ? 4 : 3;
  return Object.fromEntries(COLOR_FIELDS.map((row) => [row[0], row[idx]]));
}

export function normalizeHex(value) {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return /^#?[0-9a-f]{6}$/i.test(trimmed) ? '#' + trimmed.replace(/^#/, '').toUpperCase() : null;
}

export function normalizeScheme(raw, dark) {
  const defs = defaultsFor(dark);
  const out = {};
  for (const [key] of COLOR_FIELDS) out[key] = normalizeHex(raw?.[key]) ?? defs[key];
  return out;
}

const SCHEME_KEY = 'laylark.viewer.colorScheme.v1';
const GRID_KEY = 'laylark.viewer.gridSettings.v1';

export function readStorage(key, embedded) {
  if (embedded || typeof globalThis === 'undefined') return null;
  try {
    const raw = globalThis.localStorage?.getItem(key);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

export function writeStorage(key, value, embedded) {
  if (embedded || typeof globalThis === 'undefined') return false;
  try {
    globalThis.localStorage?.setItem(key, JSON.stringify(value));
    return true;
  } catch {
    return false;
  }
}

export function readPref(key, embedded) {
  return readStorage(key, embedded);
}

export function writePref(key, value, embedded) {
  return writeStorage(key, value, embedded);
}

export function loadGridPrefs(settings, embedded) {
  const saved = readStorage(GRID_KEY, embedded);
  if (!saved || typeof saved !== 'object') return;
  if (typeof saved.shown === 'boolean') settings.shown = saved.shown;
  if (saved.grid && typeof saved.grid === 'object') {
    if (typeof saved.grid.enabled === 'boolean') settings.grid.enabled = saved.grid.enabled;
    if (saved.grid.mode === 'dots' || saved.grid.mode === 'lines') settings.grid.mode = saved.grid.mode;
  }
  if (saved.dbu && typeof saved.dbu === 'object') {
    if (typeof saved.dbu.enabled === 'boolean') settings.dbu.enabled = saved.dbu.enabled;
    if (saved.dbu.mode === 'dots' || saved.dbu.mode === 'lines') settings.dbu.mode = saved.dbu.mode;
  }
  if (saved.origin && typeof saved.origin === 'object') {
    if (typeof saved.origin.enabled === 'boolean') settings.origin.enabled = saved.origin.enabled;
    if (saved.origin.style === 'crosshair' || saved.origin.style === 'circle-x') settings.origin.style = saved.origin.style;
  }
  if (saved.axes && typeof saved.axes === 'object') {
    if (typeof saved.axes.enabled === 'boolean') settings.axes.enabled = saved.axes.enabled;
  }
}

export function saveGridPrefs(settings, embedded) {
  writeStorage(GRID_KEY, settings, embedded);
}

export function createColorScheme({ ui, renderer, embedded = false }) {
  const stored = readStorage(SCHEME_KEY, embedded) || {};
  const schemes = {
    light: normalizeScheme(stored.light, false),
    dark: normalizeScheme(stored.dark, true)
  };
  // Grid/Origin/Axes default follows canvas background (#000000 on light, #FFFFFF on dark),
  // decoupled from the outer UI theme, while supporting per-canvas custom overrides.
  const gridColors = {
    light: normalizeHex(stored.grid?.light) ?? canvasGridDefault(false),
    dark: normalizeHex(stored.grid?.dark) ?? canvasGridDefault(true)
  };

  function activeMode() {
    return ui.isDarkUi() ? 'dark' : 'light';
  }

  function activeCanvas() {
    return ui.canvasTheme?.() === 'light' ? 'light' : 'dark';
  }

  function apply(scheme, mode = activeMode(), canvasMode = activeCanvas(), gridHex = gridColors[canvasMode]) {
    const root = document.documentElement.style;
    const defs = defaultsFor(mode === 'dark');
    for (const [key, cssVar] of Object.entries(CSS_VARS)) {
      root.setProperty(cssVar, scheme[key]);
    }
    // Keep decoupled canvas --sel when selection stays at theme default; override only when customized.
    if (scheme.selection === defs.selection) root.removeProperty('--sel');
    else root.setProperty('--sel', scheme.selection);
    const gridDef = canvasGridDefault(canvasMode === 'dark');
    if (!gridHex || gridHex === gridDef) root.removeProperty('--grid-color');
    else root.setProperty('--grid-color', gridHex);
    renderer?.frame?.();
  }

  function syncTheme() {
    const mode = activeMode(),
      canvasMode = activeCanvas();
    apply(schemes[mode], mode, canvasMode, gridColors[canvasMode]);
  }

  ui.onUiTheme(() => syncTheme());
  ui.onCanvasTheme?.(() => syncTheme());
  syncTheme();

  function openDialog() {
    const dialog = el('colorSchemeModal');
    if (!dialog) return;
    dialog.replaceChildren();
    const title = node('h3', t('配色方案', 'Color Scheme'));
    const hint = node(
      'p',
      t(
        '修改即刻生效预览。点击「保存」保留配置，「取消」恢复之前配色。',
        'Preview changes immediately. Save keeps them; Cancel restores the previous scheme.'
      ),
      'cs-hint'
    );
    const body = node('div', '', 'cs-rows');
    body.id = 'colorSchemeRows';
    const actions = node('div', '', 'cs-actions');
    const resetBtn = node('button', t('恢复默认', 'Restore Defaults'));
    resetBtn.type = 'button';
    resetBtn.id = 'csReset';
    const cancelBtn = node('button', t('取消', 'Cancel'));
    cancelBtn.type = 'button';
    cancelBtn.id = 'csCancel';
    const saveBtn = node('button', t('保存', 'Save'), 'primary');
    saveBtn.type = 'button';
    saveBtn.id = 'csSave';
    actions.append(resetBtn, node('em'), cancelBtn, saveBtn);
    dialog.append(title, hint, body, actions);

    const mode = activeMode();
    const canvasMode = activeCanvas();
    const before = { ...schemes[mode], grid: gridColors[canvasMode] };
    const draft = { ...schemes[mode], grid: gridColors[canvasMode] };
    const fields = [];

    for (const [key, zh, en] of COLOR_FIELDS) {
      const row = node('div', '', 'cs-row');
      row.dataset.color = key;
      const label = document.createElement('label');
      label.htmlFor = 'cs-' + key;
      label.textContent = t(zh, en);

      const text = document.createElement('input');
      text.type = 'text';
      text.id = 'cs-' + key;
      text.className = 'cs-hex';
      text.value = draft[key];
      text.maxLength = 7;
      text.spellcheck = false;
      text.autocomplete = 'off';

      const picker = document.createElement('input');
      picker.type = 'color';
      picker.className = 'cs-picker';
      picker.value = draft[key];
      picker.setAttribute('aria-label', t(zh, en));

      const update = () => {
        const valid = normalizeHex(text.value);
        text.setCustomValidity(valid ? '' : t('请输入 6 位十六进制颜色，例如 #1A67CC', 'Enter a 6-digit hex color such as #1A67CC'));
        text.setAttribute('aria-invalid', String(!valid));
        if (valid) {
          draft[key] = valid;
          picker.value = valid;
          apply(draft, mode, canvasMode, draft.grid);
        }
      };
      text.addEventListener('input', update);
      text.addEventListener('change', () => {
        update();
        if (normalizeHex(text.value)) text.value = draft[key];
      });
      picker.addEventListener('input', () => {
        text.value = picker.value.toUpperCase();
        update();
      });
      picker.addEventListener('change', () => {
        text.value = picker.value.toUpperCase();
        update();
      });

      fields.push({ key, text, picker });
      row.append(label, text, picker);
      body.append(row);
    }

    let committed = false;
    resetBtn.onclick = () => {
      Object.assign(draft, defaultsFor(mode === 'dark'), { grid: canvasGridDefault(canvasMode === 'dark') });
      for (const { key, text, picker } of fields) {
        text.value = draft[key];
        picker.value = draft[key];
        text.setCustomValidity('');
        text.setAttribute('aria-invalid', 'false');
      }
      apply(draft, mode, canvasMode, draft.grid);
    };
    cancelBtn.onclick = () => {
      committed = false;
      dialog.close('cancel');
    };
    saveBtn.onclick = () => {
      const invalid = fields.find(({ text }) => !normalizeHex(text.value));
      if (invalid) {
        invalid.text.reportValidity();
        invalid.text.focus();
        return;
      }
      schemes[mode] = { ...draft };
      gridColors[canvasMode] = draft.grid;
      writeStorage(SCHEME_KEY, { ...schemes, grid: gridColors }, embedded);
      apply(schemes[mode], mode, canvasMode, gridColors[canvasMode]);
      committed = true;
      dialog.close('save');
    };
    dialog.onclose = () => {
      if (!committed) {
        schemes[mode] = { ...before };
        gridColors[canvasMode] = before.grid;
        apply(before, mode, canvasMode, before.grid);
      }
    };
    dialog.showModal();
    fields[0]?.text.focus();
  }

  return {
    openDialog,
    syncTheme,
    current: () => ({ ...schemes[activeMode()], grid: gridColors[activeCanvas()] })
  };
}
