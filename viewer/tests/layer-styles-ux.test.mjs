// Unit tests for Track A Viewer UX features:
//   - Tech layer name extraction (layer-names.js)
//   - Built-in Classic Stipple preset & name precedence (resolve.js)
//   - User-level style overrides, JSON export round-trip, shortcuts, conflict detection,
//     embed storage guard, and global contextmenu allowlist (layer-editor.js)
// Run from repository root: node --test viewer/tests/layer-styles-ux.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import {
  extractTechLayerNames,
  applyTechLayerNames,
  normalizeLayerName
} from '../ui/render/layer-names.js';
import {
  resolve,
  autoStyles,
  stippleForLayer,
  entryDisplayName,
  CLASSIC_STIPPLE_CYCLE
} from '../ui/styles/resolve.js';
import { validate, BUILTIN_PATTERNS, BUILTIN_LINES } from '../ui/styles/validate.js';
import {
  EDITOR_PATTERNS,
  EDITOR_LINES,
  BUILTIN_VIEWER_SHORTCUTS,
  normalizeShortcutEvent,
  checkShortcutConflict,
  shouldAllowNativeContextMenu,
  buildUserStyleDoc,
  diffLayerDraft,
  exportCurrentStylesDoc,
  createLayerEditor
} from '../ui/render/layer-editor.js';

const skySite = readFileSync('site/src/cases/lib/sky130.lyk', 'utf8');
const gfSite = readFileSync('site/src/cases/lib/gf180mcu.lyk', 'utf8');
const skyOpdk = readFileSync('examples/open-pdk/sky130/sky130_opdk/pkg.lyk', 'utf8');
const gfOpdk = readFileSync('examples/open-pdk/gf180mcu/gf180_opdk/pkg.lyk', 'utf8');
const skyStyles = JSON.parse(
  readFileSync('examples/open-pdk/sky130/sky130_opdk/display/sky130.styles.json', 'utf8')
);

test('normalizeLayerName strips leading l_ convention prefix and preserves non-l_ names', () => {
  assert.equal(normalizeLayerName('l_m1'), 'm1');
  assert.equal(normalizeLayerName('l_nwell'), 'nwell');
  assert.equal(normalizeLayerName('l_m1_pin'), 'm1_pin');
  assert.equal(normalizeLayerName('METAL'), 'METAL');
  assert.equal(normalizeLayerName('VIA'), 'VIA');
  assert.equal(normalizeLayerName('POLY'), 'POLY');
  assert.equal(normalizeLayerName('l_'), 'l_');
});

test('extractTechLayerNames extracts real Sky130 and Gf180 layer names with primary ahead of alias', () => {
  const skyMap = extractTechLayerNames([{ path: 'lib/sky130.lyk', text: skySite }], { class: 'Sky130' });
  assert.equal(skyMap.get('64/20')?.[0], 'nwell');
  assert.equal(skyMap.get('65/20')?.[0], 'diff');
  assert.equal(skyMap.get('66/20')?.[0], 'poly');
  assert.equal(skyMap.get('67/20')?.[0], 'li');
  assert.equal(skyMap.get('68/20')?.[0], 'm1');
  assert.equal(skyMap.get('68/44')?.[0], 'v1');
  assert.equal(skyMap.get('69/20')?.[0], 'm2');
  assert.equal(skyMap.get('70/20')?.[0], 'm3');
  assert.equal(skyMap.get('71/20')?.[0], 'm4');
  assert.equal(skyMap.get('72/20')?.[0], 'm5');
  assert.equal(skyMap.get('68/16')?.[0], 'm1_pin');
  // Direct alias `l_mtop = l_m5` is kept after primary `m5`
  assert.ok(skyMap.get('72/20')?.includes('mtop'));
  assert.equal(skyMap.get('72/20')?.indexOf('m5'), 0);

  const gfMap = extractTechLayerNames([{ path: 'lib/gf180mcu.lyk', text: gfSite }], { class: 'Gf180' });
  assert.ok(gfMap.size >= 10, `Expected >= 10 GF180 layers, got ${gfMap.size}`);
  const gfNames = [...gfMap.values()].map((v) => v[0]);
  assert.ok(gfNames.includes('nwell') && gfNames.includes('m1') && gfNames.includes('poly'));

  // Also works on full OpenPDK packages
  const skyPkgMap = extractTechLayerNames([{ path: 'pkg.lyk', text: skyOpdk }], { class: 'Sky130' });
  assert.equal(skyPkgMap.get('68/20')?.[0], 'm1');
  assert.equal(skyPkgMap.get('64/20')?.[0], 'nwell');

  const gfPkgMap = extractTechLayerNames([{ path: 'pkg.lyk', text: gfOpdk }], { class: 'Gf180' });
  assert.ok(gfPkgMap.size >= 10);
});

test('extractTechLayerNames resolves multi-module inheritance, transitive aliases, and standalone fallbacks', () => {
  const mods = [
    {
      path: 'base.lyk',
      text: `
class BaseTechA:
    l_nwell = layer(10, 0)  # well comment
    l_diff = layer(11, 0)
    l_tap = l_diff
    def helper(self):
        l_ignored = layer(99, 99)
`
    },
    {
      path: 'derived.lyk',
      text: `
METAL = layer(1, 0)
TOP_M = METAL
class MyTech(IFC.BaseTechA):
    l_m1 = layer(20, 0)
    l_mtop = l_m1
    l_top_alias = l_mtop
`
    }
  ];
  const map = extractTechLayerNames(mods, 'pkg.MyTech');
  assert.deepEqual(map.get('10/0'), ['nwell']);
  assert.deepEqual(map.get('11/0'), ['diff', 'tap']);
  assert.deepEqual(map.get('20/0'), ['m1', 'mtop', 'top_alias']);
  assert.deepEqual(map.get('1/0'), ['METAL', 'TOP_M']);
  assert.equal(map.has('99/99'), false, 'method-local layer() calls must not pollute tech layer names');

  const scene = {
    layers: [
      { ld: [10, 0], names: [] },
      { ld: [20, 0], names: ['existing'] },
      { ld: [1, 0], names: [] }
    ]
  };
  applyTechLayerNames(scene, mods, { class: 'MyTech' });
  assert.deepEqual(scene.layers[0].names, ['nwell']);
  assert.deepEqual(scene.layers[1].names, ['existing', 'm1', 'mtop', 'top_alias']);
  assert.deepEqual(scene.layers[2].names, ['METAL', 'TOP_M']);
});

test('Classic Stipple preset validates cleanly, assigns EDA-authentic patterns, and falls back deterministically', () => {
  const scene = {
    layers: [
      { ld: [64, 20], names: ['nwell'] },
      { ld: [65, 20], names: ['diff'] },
      { ld: [66, 20], names: ['poly'] },
      { ld: [67, 20], names: ['li'] },
      { ld: [67, 44], names: ['mcon'] },
      { ld: [68, 20], names: ['m1'] },
      { ld: [68, 44], names: ['via'] },
      { ld: [69, 20], names: ['m2'] },
      { ld: [70, 20], names: ['m3'] },
      { ld: [71, 20], names: ['m4'] },
      { ld: [68, 16], names: ['m1_pin'] },
      { ld: [99, 0], names: [] }
    ]
  };
  const doc = autoStyles(scene.layers, 'stipple');
  const check = validate(doc, 'auto');
  assert.equal(check.ok, true);
  assert.deepEqual(check.problems, []);

  // Every cycle pattern must be a valid KLayout builtin in builtin.json
  for (const name of CLASSIC_STIPPLE_CYCLE) {
    assert.ok(BUILTIN_PATTERNS.has(name), `Unknown builtin pattern ${name}`);
  }
  assert.equal(stippleForLayer({ ld: [64, 20], names: ['nwell'] }).pattern, 'coarsely_dotted');
  assert.equal(stippleForLayer({ ld: [66, 20], names: ['poly'] }).pattern, 'strongly_right_hatched_dense');
  assert.equal(stippleForLayer({ ld: [68, 20], names: ['m1'] }).pattern, 'lightly_left_hatched');
  assert.equal(stippleForLayer({ ld: [69, 20], names: ['m2'] }).pattern, 'lightly_right_hatched');
  assert.equal(stippleForLayer({ ld: [68, 44], names: ['via'] }).cross, true);
  assert.equal(stippleForLayer({ ld: [67, 44], names: ['mcon'] }).cross, true);
  assert.equal(stippleForLayer({ ld: [68, 16], names: ['m1_pin'] }).line, 'dashed');

  const res = resolve({ scene, autoPreset: 'stipple', medium: 'dark' });
  assert.deepEqual(res.problems, []);
  for (const pass of res.passes) {
    assert.equal(pass.opacity, 1);
    assert.equal(pass.width, 1);
  }
  // m1 and m2 get distinct stipple pattern indices; via gets diagonal cross
  const passOf = (ld) => {
    const idx = scene.layers.findIndex((l) => l.ld[0] === ld[0] && l.ld[1] === ld[1]);
    const e = res.entries.find((x) => x.layers.includes(idx));
    return res.passes[e.passes[0]];
  };
  assert.notEqual(passOf([68, 20]).pattern, null);
  assert.notEqual(passOf([69, 20]).pattern, null);
  assert.notEqual(passOf([68, 20]).pattern, passOf([69, 20]).pattern);
  assert.notEqual(passOf([68, 44]).cross, null);
  assert.equal(passOf([68, 44]).fill, null); // hollow via with cross
  assert.notEqual(passOf([68, 16]).line, null); // dashed pin

  // Unnamed layers cycle through 16 distinct patterns across neighboring layer numbers
  const unnamedPatterns = new Set(
    Array.from({ length: 16 }, (_, k) => stippleForLayer({ ld: [10 + k, 0], names: [] }).pattern)
  );
  assert.equal(unnamedPatterns.size, 16);

  // Translucent default stays unchanged (opacity 0.35, solid fill)
  const trans = resolve({ scene, autoPreset: 'translucent', medium: 'dark' });
  assert.equal(trans.passes[0].opacity, 0.35);
  assert.equal(trans.passes[0].pattern, null);
});

test('layer name precedence: user custom > imported style > tech-extracted > L/D', () => {
  const scene = {
    layers: [
      { ld: [68, 20], names: ['m1'] },
      { ld: [69, 20], names: ['m2'] },
      { ld: [70, 20], names: [] }
    ]
  };
  // Default auto preset: tech name beats L/D
  const rAuto = resolve({ scene, autoPreset: 'stipple' });
  assert.equal(entryDisplayName(rAuto.entries[0], scene.layers), 'm1');
  assert.equal(entryDisplayName(rAuto.entries[1], scene.layers), 'm2');
  assert.equal(entryDisplayName(rAuto.entries[2], scene.layers), '70/20');

  // Imported style JSON name beats tech name; user override beats imported style JSON name
  const pdkDoc = {
    format: 'laylark-layer-styles/1',
    layers: [
      { source: { ld: [68, 20] }, color: '#3b82f6', name: 'met1.drawing - 68/20' },
      { source: { ld: [69, 20] }, color: '#10b981' }
    ]
  };
  const userDoc = buildUserStyleDoc(
    scene,
    new Map([['68/20', { name: 'My Custom M1', fill: '#FF3366', opacity: 0.85, cross: true }]])
  );
  const vUser = validate(userDoc, 'user');
  assert.equal(vUser.ok, true);
  assert.deepEqual(vUser.problems, []);

  const rMerged = resolve({
    scene,
    files: [
      { level: 'pdk', name: 'pdk.json', doc: pdkDoc },
      { level: 'user', name: 'layer-overrides', doc: userDoc }
    ]
  });
  const e68 = rMerged.entries.find((e) => e.id === '68/20');
  const e69 = rMerged.entries.find((e) => e.id === '69/20');
  const e70 = rMerged.entries.find((e) => e.layers.includes(2));
  assert.equal(entryDisplayName(e68, scene.layers), 'My Custom M1');
  assert.equal(rMerged.layers[0].name, 'My Custom M1');
  assert.equal(entryDisplayName(e69, scene.layers), 'm2');
  assert.equal(entryDisplayName(e70, scene.layers), '70/20');

  // Without user override, imported style JSON explicit name takes precedence over tech name
  const rPdkOnly = resolve({
    scene,
    files: [{ level: 'pdk', name: 'pdk.json', doc: pdkDoc }]
  });
  assert.equal(entryDisplayName(rPdkOnly.entries[0], scene.layers), 'met1.drawing - 68/20');
  assert.equal(rPdkOnly.layers[0].name, 'met1.drawing - 68/20');
});

test('buildUserStyleDoc scopes to scene layers and exportCurrentStylesDoc round-trips cleanly', () => {
  const scene = {
    layers: [
      { ld: [64, 20], names: ['nwell'] },
      { ld: [68, 20], names: ['m1'] },
      { ld: [68, 44], names: ['via'] }
    ]
  };
  // Include an unrelated override (99/99) that must NOT produce a phantom entry
  const overrides = new Map([
    [
      '68/20',
      {
        name: 'Power M1',
        fill: '#FF5500',
        frame: '#FFFF00',
        pattern: 'cross_hatched',
        opacity: 0.75,
        line: 'dashed',
        width: 2,
        cross: true
      }
    ],
    ['99/99', { name: 'Phantom', fill: '#123456' }]
  ]);
  const userDoc = buildUserStyleDoc(scene, overrides);
  assert.equal(userDoc.layers.length, 1);
  assert.equal(userDoc.layers[0].id, '68/20');

  // Resolve over Classic Stipple and export
  const resolved = resolve({
    scene,
    files: [{ level: 'user', name: 'layer-overrides', doc: userDoc }],
    autoPreset: 'stipple',
    medium: 'dark'
  });
  const exported = exportCurrentStylesDoc(scene, resolved, 'Exported Test Styles');
  const check = validate(exported, 'pdk');
  assert.equal(check.ok, true);
  assert.deepEqual(check.problems, []);
  assert.equal(exported.layers.length, 3);

  // Re-import exported JSON and confirm exact style fidelity
  const reimported = resolve({
    scene,
    files: [{ level: 'pdk', name: 'exported.json', doc: exported }],
    medium: 'dark'
  });
  assert.deepEqual(reimported.problems, []);
  const m1Orig = resolved.passes[resolved.entries[1].passes[0]];
  const m1Re = reimported.passes[reimported.entries[1].passes[0]];
  assert.equal(m1Re.fill, m1Orig.fill);
  assert.equal(m1Re.frame, m1Orig.frame);
  assert.equal(m1Re.opacity, m1Orig.opacity);
  assert.equal(m1Re.width, m1Orig.width);
  assert.equal(m1Re.cross, m1Orig.cross);
  assert.equal(reimported.entries[1].name, 'Power M1');
  assert.deepEqual(
    reimported.patterns[m1Re.pattern].rows,
    resolved.patterns[m1Orig.pattern].rows
  );
  assert.equal(reimported.lines[m1Re.line], resolved.lines[m1Orig.line]);

  // Also test export round-trip over imported SKY130 PDK styles (with custom bitmaps)
  const skyRes = resolve({
    scene,
    files: [
      { level: 'pdk', name: 'sky130.styles.json', doc: skyStyles },
      { level: 'user', name: 'layer-overrides', doc: userDoc }
    ],
    medium: 'dark'
  });
  const skyExported = exportCurrentStylesDoc(scene, skyRes, 'SKY130 Custom');
  const skyCheck = validate(skyExported, 'pdk');
  assert.equal(skyCheck.ok, true);
  assert.deepEqual(skyCheck.problems, []);
  assert.equal(EDITOR_PATTERNS.length, 47);
  assert.equal(EDITOR_LINES.length, 8);
  for (const ln of EDITOR_LINES) assert.ok(BUILTIN_LINES.has(ln.name));
});

test('shortcut normalization and conflict detection protect built-in keys and detect layer collisions', () => {
  assert.equal(normalizeShortcutEvent({ key: 'm' }), 'M');
  assert.equal(normalizeShortcutEvent({ key: 'M', shiftKey: true }), 'Shift+M');
  assert.equal(normalizeShortcutEvent({ key: '1', altKey: true, code: 'Digit1' }), 'Alt+1');
  assert.equal(normalizeShortcutEvent({ key: '!', shiftKey: true, code: 'Digit1' }), 'Shift+1');
  assert.equal(normalizeShortcutEvent({ key: 'F2' }), 'F2');
  assert.equal(normalizeShortcutEvent({ key: '?', shiftKey: true, code: 'Slash' }), '?');
  assert.equal(normalizeShortcutEvent({ key: 'a', ctrlKey: true }), null);
  assert.equal(normalizeShortcutEvent({ key: 's', metaKey: true }), null);
  assert.equal(normalizeShortcutEvent({ key: 'Shift', shiftKey: true }), null);
  assert.equal(normalizeShortcutEvent({ key: 'Escape' }), null);

  const shortcuts = new Map([['69/20', 'J']]);
  const labels = new Map([['69/20', 'm2 (69/20)']]);

  for (const key of ['1', '6', 'F', 'F5', 'G', 'H', 'K', 'M', 'X', '?', 'Shift+A', 'Shift+B', 'Shift+F5', 'Shift+K', 'Shift+X']) {
    assert.ok(BUILTIN_VIEWER_SHORTCUTS.has(key));
    const c = checkShortcutConflict(key, '68/20', shortcuts, labels);
    assert.equal(c?.kind, 'builtin');
  }
  const layerClash = checkShortcutConflict('J', '68/20', shortcuts, labels);
  assert.equal(layerClash?.kind, 'layer');
  assert.equal(layerClash?.otherLdKey, '69/20');
  // Re-binding the same key on the same layer is NOT a conflict
  assert.equal(checkShortcutConflict('J', '69/20', shortcuts, labels), null);
  // Free keys including Shift+G / Shift+H have no conflict (dispatched to custom layer shortcuts)
  for (const free of ['Q', 'Shift+G', 'Shift+H']) {
    assert.equal(checkShortcutConflict(free, '68/20', shortcuts, labels), null);
  }
});

test('PR #232 review fixes: triple-quoted strings stripped, diffLayerDraft avoids shortcut-only mutation, export preserves visible/selectable/opacity', () => {
  // Fix #7: triple-quoted docstrings & single-line strings must never inject phantom layer names.
  const srcWithDocstrings = `from __future__ import laylark_0_2
"""
FAKE_MULTI = layer(1, 0)
class BogusTech(BaseTech):
    l_bogus = layer(2, 0)
"""
'''FAKE_SINGLE = layer(1, 0)'''
"FAKE_QUOTED = layer(1, 0)"

class RealTech(BaseTech):
    """
    l_doc_fake = layer(2, 0)
    """
    l_real_m2 = layer(2, 0)

A = layer(1, 0)  # real layer
`;
  const names = extractTechLayerNames([{ text: srcWithDocstrings }], { class: 'RealTech' });
  assert.deepEqual(names.get('1/0'), ['A']);
  assert.deepEqual(names.get('2/0'), ['real_m2']);

  // Fix #4: diffLayerDraft with empty touched set (shortcut-only edit) must return null (no style override)
  // so frameless layers, full-precision opacity, and Classic Stipple <-> Translucent switching stay untouched!
  const initialFrameless = {
    name: 'm1',
    fillEnabled: true,
    frameEnabled: false,
    fillHex: '#33AAFF',
    frameHex: '#33AAFF',
    frameMatch: true,
    pattern: 'solid',
    opacity: 36,
    line: 'solid',
    width: 0,
    cross: false
  };
  const shortcutOnlyDraft = { ...initialFrameless, shortcut: 'M', resetToBase: false };
  assert.equal(diffLayerDraft(shortcutOnlyDraft, initialFrameless, null, new Set(), 'm1'), null);
  // Preserves existing partial override without adding untouched fields like pattern/opacity/frame.
  assert.deepEqual(
    diffLayerDraft(shortcutOnlyDraft, initialFrameless, { fill: '#FF0000' }, new Set(), 'm1'),
    { fill: '#FF0000' }
  );
  // Changing only fill color keeps frameless (no frame override) and does not freeze pattern.
  assert.deepEqual(
    diffLayerDraft(
      { ...initialFrameless, fillHex: '#00FF00', frameHex: '#00FF00', resetToBase: false },
      initialFrameless,
      null,
      new Set(['fill', 'frame']),
      'm1'
    ),
    { fill: '#00FF00' }
  );

  // Fix #6: exportCurrentStylesDoc preserves visible=false, selectable=false, and exact opacity 0.357.
  const scene = { layers: [{ ld: [1, 0], names: ['m1'] }] };
  const importedDoc = {
    format: 'laylark-layer-styles/1',
    layers: [
      {
        source: { ld: [1, 0] },
        name: 'CustomM1',
        fill: '#12AB34',
        frame: null,
        opacity: 0.357,
        visible: false,
        selectable: false
      }
    ]
  };
  const resolved = resolve({
    scene,
    files: [{ level: 'pdk', name: 'custom.json', doc: importedDoc }],
    medium: 'dark'
  });
  const exported = exportCurrentStylesDoc(scene, resolved, 'Exact Roundtrip');
  const v = validate(exported, 'pdk');
  assert.equal(v.ok, true);
  assert.deepEqual(v.problems, []);
  assert.equal(exported.layers[0].opacity, 0.357);
  assert.equal(exported.layers[0].visible, false);
  assert.equal(exported.layers[0].selectable, false);
  assert.equal(exported.layers[0].frame, null);

  const reRes = resolve({
    scene,
    files: [{ level: 'pdk', name: 're.json', doc: exported }],
    medium: 'dark'
  });
  assert.equal(reRes.entries[0].visible, false);
  assert.equal(reRes.entries[0].selectable, false);
  assert.equal(reRes.passes[reRes.entries[0].passes[0]].opacity, 0.357);
  assert.equal(reRes.passes[reRes.entries[0].passes[0]].frame, null);
});

test('shouldAllowNativeContextMenu preserves only text-selectable/editable controls', () => {
  const fakeEl = (matched) => ({
    closest(sel) {
      return matched && sel.includes(matched) ? {} : null;
    }
  });
  assert.equal(shouldAllowNativeContextMenu(null), false);
  assert.equal(shouldAllowNativeContextMenu({}), false);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('input[type="text"]')), true);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('input[type="search"]')), true);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('textarea')), true);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('#editor .cm-content')), true);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('#editor .cm-scroller')), true);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('[contenteditable]')), true);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('header')), false);
  assert.equal(shouldAllowNativeContextMenu(fakeEl('#layers')), false);
});

test('createLayerEditor with embedded=true never touches localStorage', () => {
  const accesses = [];
  const orig = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    get() {
      accesses.push('localStorage');
      return {
        getItem: () => null,
        setItem: () => {}
      };
    }
  });
  try {
    const ed = createLayerEditor({
      ui: { menu: { open: () => {} } },
      embedded: true,
      getScene: () => null,
      getResolved: () => null,
      getBaseResolved: () => null
    });
    assert.equal(ed.getPreset(), 'translucent');
    ed.setPreset('stipple');
    assert.equal(ed.getPreset(), 'stipple');
    ed.resetAll();
    assert.deepEqual(accesses, []);
  } finally {
    if (orig) Object.defineProperty(globalThis, 'localStorage', orig);
    else delete globalThis.localStorage;
  }
});
