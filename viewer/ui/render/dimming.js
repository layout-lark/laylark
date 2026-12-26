// Unified configurable dimming settings, safe non-embed persistence, and live-preview dialog.
// Strictly skips browser storage when embedded (?embed=1) and avoids inline styles for strict CSP.
import { el, node, t } from './chrome.js';
import { readStorage, writeStorage } from './color-scheme.js';
import {
  DIM_NONE,
  DIM_DARKEN,
  DIM_GRAYSCALE,
  DIM_BOTH,
  DEFAULT_DIM_STRENGTH,
  clampDimStrength,
  dimModeCode,
  dimAlphaMul,
  dimColor
} from '../styles/draw.js';

export {
  DIM_NONE,
  DIM_DARKEN,
  DIM_GRAYSCALE,
  DIM_BOTH,
  DEFAULT_DIM_STRENGTH,
  clampDimStrength,
  dimModeCode,
  dimAlphaMul,
  dimColor
};

export const DIM_STORAGE_KEY = 'laylark.viewer.dimSettings.v1';
export const DIM_MODES = ['darken', 'grayscale', 'both'];

export function createDimSettings() {
  return {
    onSelect: true,
    onInPlace: true,
    mode: 'darken',
    strength: DEFAULT_DIM_STRENGTH
  };
}

export function normalizeDimSettings(raw) {
  return {
    onSelect: typeof raw?.onSelect === 'boolean' ? raw.onSelect : true,
    onInPlace: typeof raw?.onInPlace === 'boolean' ? raw.onInPlace : true,
    mode: DIM_MODES.includes(raw?.mode) ? raw.mode : 'darken',
    strength: clampDimStrength(raw?.strength)
  };
}

export function resolveDimStrength(settings) {
  return clampDimStrength(settings?.strength);
}

export function resolveDimMode(settings, reason) {
  const cfg = settings || createDimSettings();
  if (reason === 'select') return cfg.onSelect === false ? DIM_NONE : dimModeCode(cfg.mode ?? 'darken');
  if (reason === 'inPlace') return cfg.onInPlace === false ? DIM_NONE : dimModeCode(cfg.mode ?? 'darken');
  return DIM_NONE;
}

export function loadDimPrefs(settings, embedded = false) {
  const saved = readStorage(DIM_STORAGE_KEY, embedded);
  if (saved && typeof saved === 'object') Object.assign(settings, normalizeDimSettings(saved));
  return settings;
}

export function saveDimPrefs(settings, embedded = false) {
  return writeStorage(DIM_STORAGE_KEY, normalizeDimSettings(settings), embedded);
}

export function createDimmingController({ settings, renderer, session = null, embedded = false }) {
  const desktop = !!session?.desktop;

  function persist() {
    saveDimPrefs(settings, embedded);
    if (desktop) session.saveSetting?.('dimSettings', normalizeDimSettings(settings));
  }

  function applyAndRender() {
    persist();
    renderer?.frame?.();
  }

  function renderDialog(dialog) {
    dialog.replaceChildren();
    const h3 = node('h3', t('暗淡效果', 'Dimming Effects'));
    const hint = node(
      'p',
      t(
        '选择在选中对象或原地进入单元时如何暗淡其余图形，更改会实时预览。',
        'Choose when and how non-focused geometry dims. Changes preview immediately on the canvas.'
      ),
      'cs-hint'
    );

    const triggerGroup = node('fieldset', '', 'grid-group dim-group');
    const triggerLegend = document.createElement('legend');
    triggerLegend.textContent = t('触发场景', 'When to Dim');
    triggerGroup.append(triggerLegend);

    const makeCheckbox = (id, checked, zh, en, onChange) => {
      const label = node('label', '', 'grid-opt dim-opt');
      const input = document.createElement('input');
      input.type = 'checkbox';
      input.id = id;
      input.checked = checked;
      input.onchange = () => onChange(input.checked);
      label.append(input, node('span', t(zh, en)));
      return { label, input };
    };

    const selBox = makeCheckbox(
      'dimOnSelect',
      !!settings.onSelect,
      '选中图形时暗淡其他对象',
      'Dim other objects on selection',
      (checked) => {
        settings.onSelect = checked;
        applyAndRender();
      }
    );
    const inPlaceBox = makeCheckbox(
      'dimOnInPlace',
      !!settings.onInPlace,
      '原地进入单元时暗淡外部对象',
      'Dim outer layout on in-place descend',
      (checked) => {
        settings.onInPlace = checked;
        applyAndRender();
      }
    );
    triggerGroup.append(selBox.label, inPlaceBox.label);

    const styleGroup = node('fieldset', '', 'grid-group dim-group');
    const styleLegend = document.createElement('legend');
    styleLegend.textContent = t('暗淡方式', 'Dimming Style');
    styleGroup.append(styleLegend);

    const radioWrap = node('div', '', 'dim-radios');
    const radios = [
      ['dimModeDarken', 'darken', '变暗', 'Dim (Darken / Fade)'],
      ['dimModeGrayscale', 'grayscale', '变灰', 'Grayscale'],
      ['dimModeBoth', 'both', '变暗并变灰', 'Both (Dim + Grayscale)']
    ];
    const radioInputs = [];
    for (const [id, value, zh, en] of radios) {
      const label = node('label', '', 'dim-radio');
      const input = document.createElement('input');
      input.type = 'radio';
      input.name = 'dimStyle';
      input.id = id;
      input.value = value;
      input.checked = settings.mode === value;
      input.onchange = () => {
        if (!input.checked) return;
        settings.mode = value;
        applyAndRender();
      };
      radioInputs.push(input);
      label.append(input, node('span', t(zh, en)));
      radioWrap.append(label);
    }
    styleGroup.append(radioWrap);

    const strengthGroup = node('fieldset', '', 'grid-group dim-group');
    const strengthLegend = document.createElement('legend');
    strengthLegend.textContent = t('暗淡强度', 'Dimming Strength');
    strengthGroup.append(strengthLegend);

    const initPct = Math.min(95, Math.max(0, Math.round(resolveDimStrength(settings) * 100)));
    const sliderRow = node('div', '', 'dim-slider-row');
    const slider = document.createElement('input');
    slider.type = 'range';
    slider.id = 'dimStrength';
    slider.min = '0';
    slider.max = '95';
    slider.step = '1';
    slider.value = String(initPct);
    slider.setAttribute('aria-label', t('暗淡强度', 'Dimming Strength'));
    const valOut = document.createElement('output');
    valOut.id = 'dimStrengthValue';
    valOut.className = 'dim-slider-val';
    valOut.setAttribute('for', 'dimStrength');
    valOut.textContent = initPct + '%';

    const readSliderPct = () => {
      const n = Math.round(Number(slider.value));
      return Number.isFinite(n) ? Math.min(95, Math.max(0, n)) : Math.round(DEFAULT_DIM_STRENGTH * 100);
    };
    slider.oninput = () => {
      const pct = readSliderPct();
      settings.strength = pct / 100;
      valOut.textContent = pct + '%';
      renderer?.frame?.();
    };
    slider.onchange = () => {
      const pct = readSliderPct();
      settings.strength = pct / 100;
      valOut.textContent = pct + '%';
      applyAndRender();
    };
    sliderRow.append(slider, valOut);

    const scaleRow = node('div', '', 'dim-slider-scale');
    scaleRow.append(node('span', t('0% · 较淡', '0% · Lighter')), node('span', t('较暗 · 95%', 'Darker · 95%')));
    strengthGroup.append(sliderRow, scaleRow);

    const actions = node('div', '', 'cs-actions');
    const resetBtn = node('button', t('恢复默认', 'Reset Defaults'));
    resetBtn.type = 'button';
    resetBtn.id = 'dimReset';
    resetBtn.onclick = () => {
      Object.assign(settings, createDimSettings());
      selBox.input.checked = settings.onSelect;
      inPlaceBox.input.checked = settings.onInPlace;
      for (const r of radioInputs) r.checked = r.value === settings.mode;
      const defPct = Math.round(DEFAULT_DIM_STRENGTH * 100);
      slider.value = String(defPct);
      valOut.textContent = defPct + '%';
      applyAndRender();
    };
    const closeBtn = node('button', t('关闭', 'Close'), 'primary');
    closeBtn.type = 'button';
    closeBtn.id = 'dimClose';
    closeBtn.onclick = () => dialog.close();
    actions.append(resetBtn, node('em'), closeBtn);

    dialog.append(h3, hint, triggerGroup, styleGroup, strengthGroup, actions);
  }

  function openDialog() {
    const dialog = el('dimModal');
    if (!dialog) return;
    renderDialog(dialog);
    if (!dialog.open) dialog.showModal();
  }

  function syncDialog() {
    const dialog = el('dimModal');
    if (dialog?.open) renderDialog(dialog);
  }

  function applyStored(raw) {
    if (!raw || typeof raw !== 'object') return;
    Object.assign(settings, normalizeDimSettings(raw));
    syncDialog();
    renderer?.frame?.();
  }

  return {
    settings,
    persist,
    openDialog,
    syncDialog,
    applyStored
  };
}
