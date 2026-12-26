// Shared layer-visibility shortcut normalization and conflict checking
// used by style schema validation/resolution and the Layer Style Editor.

// Built-in non-Ctrl viewer shortcuts that custom per-layer shortcuts must not shadow.
export const BUILTIN_VIEWER_SHORTCUTS = new Map([
  ['1', ['切至工作区面板', 'Workspace panel']],
  ['2', ['切至源码面板', 'Source panel']],
  ['3', ['切至层次面板', 'Hierarchy panel']],
  ['4', ['切至图层面板', 'Layers panel']],
  ['5', ['切至检视面板', 'Inspector panel']],
  ['6', ['切至断言面板', 'Assertions panel']],
  ['F', ['适应窗口', 'Fit to Window']],
  ['F5', ['重新加载', 'Reload']],
  ['G', ['显示 / 隐藏网格', 'Toggle Grid']],
  ['H', ['穿透 / 层次选择', 'Through / Level Pick']],
  ['M', ['极简模式', 'Minimal Mode']],
  ['K', ['标尺工具', 'Ruler Tool']],
  ['X', ['原地进入单元', 'Descend in Place']],
  ['?', ['快捷键说明', 'Keyboard Shortcuts']],
  ['Shift+A', ['显示全部图层', 'Show All Layers']],
  ['Shift+B', ['返回上一级', 'Return to Parent']],
  ['Shift+F5', ['重新加载', 'Reload']],
  ['Shift+K', ['清除所有标尺', 'Clear All Rulers']],
  ['Shift+X', ['进入选中单元', 'Descend into Cell']]
]);

const DISALLOWED_KEYS = new Set([
  'Shift',
  'Control',
  'Alt',
  'Meta',
  'Dead',
  'Unidentified',
  'Process',
  'Escape',
  'Tab',
  'Enter',
  'Backspace',
  'Delete',
  ' '
]);

// Normalize a KeyboardEvent (or test stub) into a canonical shortcut string such as
// "Q", "Shift+Q", "Alt+1", "F2", or null if modifier-only / Ctrl+Meta / disallowed.
export function normalizeShortcutEvent(e) {
  if (!e || e.isComposing) return null;
  if (e.ctrlKey || e.metaKey) return null;
  const rawKey = e.key;
  if (!rawKey || DISALLOWED_KEYS.has(rawKey)) return null;
  if (/^F([1-9]|1[0-2])$/i.test(rawKey)) {
    const parts = [];
    if (e.altKey) parts.push('Alt');
    if (e.shiftKey) parts.push('Shift');
    parts.push(rawKey.toUpperCase());
    return parts.join('+');
  }
  if (/^[a-zA-Z]$/.test(rawKey)) {
    const parts = [];
    if (e.altKey) parts.push('Alt');
    if (e.shiftKey) parts.push('Shift');
    parts.push(rawKey.toUpperCase());
    return parts.join('+');
  }
  if (/^Digit[0-9]$/.test(e.code || '')) {
    const parts = [];
    if (e.altKey) parts.push('Alt');
    if (e.shiftKey) parts.push('Shift');
    parts.push(e.code.slice(5));
    return parts.join('+');
  }
  if (/^[0-9]$/.test(rawKey)) {
    const parts = [];
    if (e.altKey) parts.push('Alt');
    if (e.shiftKey) parts.push('Shift');
    parts.push(rawKey);
    return parts.join('+');
  }
  if (rawKey.length === 1 && !e.altKey) {
    return rawKey;
  }
  return null;
}

// Normalize a serialized shortcut string from `.styles.json` or stored settings into
// the same canonical form as `normalizeShortcutEvent`, or null when invalid/disallowed.
export function normalizeShortcutString(raw) {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.length === 1) {
    if (/\s/.test(trimmed)) return null;
    return /^[a-zA-Z]$/.test(trimmed) ? trimmed.toUpperCase() : trimmed;
  }
  const tokens = trimmed.split('+');
  if (tokens.some((tok) => !tok)) return null;
  const key = tokens.pop();
  let alt = false;
  let shift = false;
  for (const mod of tokens) {
    const low = mod.toLowerCase();
    if (low === 'alt') {
      if (alt) return null;
      alt = true;
    } else if (low === 'shift') {
      if (shift) return null;
      shift = true;
    } else {
      // Ctrl / Meta / Cmd / unknown modifier is disallowed for layer shortcuts.
      return null;
    }
  }
  if (/^F([1-9]|1[0-2])$/i.test(key)) {
    const parts = [];
    if (alt) parts.push('Alt');
    if (shift) parts.push('Shift');
    parts.push(key.toUpperCase());
    return parts.join('+');
  }
  if (/^[a-zA-Z]$/.test(key)) {
    const parts = [];
    if (alt) parts.push('Alt');
    if (shift) parts.push('Shift');
    parts.push(key.toUpperCase());
    return parts.join('+');
  }
  if (/^[0-9]$/.test(key)) {
    const parts = [];
    if (alt) parts.push('Alt');
    if (shift) parts.push('Shift');
    parts.push(key);
    return parts.join('+');
  }
  return null;
}

// Check whether a normalized shortcut conflicts with a built-in viewer shortcut or another layer.
export function checkShortcutConflict(combo, currentLdKey, shortcutsMap, labelByLd = null) {
  if (!combo) return null;
  const builtinInfo = BUILTIN_VIEWER_SHORTCUTS.get(combo);
  if (builtinInfo) {
    return {
      kind: 'builtin',
      combo,
      zh: builtinInfo[0],
      en: builtinInfo[1]
    };
  }
  for (const [ldKey, bound] of shortcutsMap.entries()) {
    if (ldKey !== currentLdKey && bound === combo) {
      return {
        kind: 'layer',
        combo,
        otherLdKey: ldKey,
        otherLabel: labelByLd?.get?.(ldKey) || ldKey
      };
    }
  }
  return null;
}
