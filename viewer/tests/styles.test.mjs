// The layer style resolver (viewer/styles/: validate, merge, resolve, discover, color):
// checks, levels, variants, names, selectors, degrading, panels. Run at the repository
// root: node --test "viewer/tests/*.test.mjs"

import {test} from 'node:test';
import assert from 'node:assert/strict';
import {validate} from '../styles/validate.js';
import {resolve, BATCH1, autoColor, autoIndex} from '../styles/resolve.js';
import {chooseStyles, setUser, loadUser} from '../styles/discover.js';
import {brighten, adjust, contrast, parseHex, hex} from '../styles/color.js';

const F = 'laylark-layer-styles/1';
const scene = {layers: [{ld: [68, 20], names: ['m1', 'metals[1]']}, {ld: [68, 16], names: []},
  {ld: [69, 20], names: ['m2']}, {ld: [235, 4], names: []}]};
const codes = r => r.problems.map(p => p.code);
const pdk = (doc, extra = {}) => ({files: [{level: 'pdk', name: 'pdk', doc: Object.assign({format: F}, doc)}], scene, ...extra});

test('checks: format, types, references, duplicates, levels', () => {
  assert.deepEqual(validate(null).problems.map(p => p.code), ['S1']);
  assert.deepEqual(validate({format: 'x'}).problems.map(p => p.code), ['S2']);
  const bad = validate({format: F, colors: {a: '#12345'}, layers: [
    {source: {ld: [1, 0]}, color: 'nope'},
    {source: {ld: [1, 0]}},
    {source: {ld: [2, 0], depth: [0, 0]}},
    {source: {ld: [3, 0]}, paint: [{color: '#ffffff'}], style: 'x'},
    {source: {ld: [4, 0]}, width: 40, opacity: 2},
    {id: 'q', source: {ld: [5, 0]}, pattern: 'diag', zzz: 1},
  ]});
  const c = bad.problems.map(p => p.code + ' ' + p.pointer);
  for (const want of ['S3 /colors/a', 'S4 /layers/0/color', 'S5 /layers/1/id', 'S6 /layers/2/id', 'S6 /layers/3/paint',
    'S4 /layers/3/style', 'S3 /layers/4/width', 'S3 /layers/4/opacity', 'W5 /layers/5/pattern', 'W1 /layers/5/zzz'])
    assert.ok(c.includes(want), want + ' in ' + c.join(', '));
  assert.equal(bad.ok, false);
  const s7 = validate({format: F, level: 1, layers: [{source: {ld: [1, 0]}, pattern: 'dotted'}]});
  assert.deepEqual(s7.problems.map(p => p.code), ['S7']);
  const loop = validate({format: F, styles: {a: {style: 'b'}, b: {style: 'a'}}, layers: []});
  assert.ok(loop.problems.some(p => p.code === 'S4' && /成环/.test(p.msg)));
  assert.deepEqual(validate({format: F, use: [], layers: []}, 'pdk').problems.map(p => p.code), ['S6']);
  assert.deepEqual(validate({format: F, base: 'light', layers: []}, 'project').problems.map(p => p.code), ['W4']);
  assert.deepEqual(validate({format: F, for: {package: 'p'}, layers: []}).problems.map(p => p.code), ['W1']);   // no longer a field
});

test('names are case-sensitive; a file\'s own table comes before builtin names (W6)', () => {
  const doc = {patterns: {x: {bitmap: ['*.', '..']}, solid: {bitmap: ['*.', '.*']}}, layers: [
    {source: {ld: [68, 20]}, color: '#ff0000', pattern: 'x'},
    {source: {ld: [68, 16]}, color: '#ff0000', pattern: 'X'},
    {source: {ld: [69, 20]}, color: '#ff0000', pattern: 'solid'},
  ]};
  const r = resolve(pdk(doc));
  assert.deepEqual(r.patterns.map(p => p.rows), [['*.', '..'], ['*.', '.*']]);
  assert.equal(r.passes[0].pattern, 0);
  assert.equal(r.passes[1].pattern, null);              // "X" is no name at all: solid
  assert.equal(r.passes[2].pattern, 1);                 // the table's "solid", not the builtin
  assert.ok(codes(r).includes('W6') && codes(r).includes('W5'));
});

test('selectors: ld, layer and datatype ranges, names, kinds', () => {
  const r = resolve(pdk({layers: [
    {id: 'metal', source: {layer: '68..69', datatype: 20}, color: '#0000ff'},
    {id: 'pins', source: {layer: [68], datatype: '*', kinds: ['texts']}, color: '#ffffff'},
    {source: {name: 'm2'}, color: '#00ff00'},
    {source: {name: 'nothing'}, color: '#00ff00'},
  ]}));
  // 68/16 has only texts styled: its shapes get the grey frame, like 235/4
  assert.deepEqual(r.entries.map(e => e.layers), [[0, 2], [0, 1], [2], [], [1], [3]]);
  assert.equal(r.passes.find(p => p.entry === 1).shapes, false);
  assert.ok(r.problems.some(p => p.code === 'W2' && /nothing/.test(p.msg)));
  // 235/4 has no entry: a grey frame, in a group of its own
  const auto = r.entries[5];
  assert.equal(auto.id, 'auto:235/4');
  assert.equal(r.passes.find(p => p.entry === 5).frame, 0x808080);
  assert.equal(r.panels[0].items.at(-1).group, '没有样式定义的层');
  // the panel shows the scene's name first (7.4)
  assert.equal(r.layers[0].name, 'm1');
  assert.equal(r.layers[1].name, '68/16');
  // a single physical layer with multiple alias names can be selected by any of its aliases
  const aliased = resolve(pdk({layers: [
    {id: 'by-primary', source: {name: 'm1'}, color: '#ff0000'},
    {id: 'by-alias', source: {name: 'metals[1]'}, color: '#00ff00'},
  ]}));
  assert.deepEqual(aliased.entries[0].layers, [0]);
  assert.deepEqual(aliased.entries[1].layers, [0]);
  assert.deepEqual(aliased.layers[0].names, ['m1', 'metals[1]']);
});

test('style packages, brightness, order, width 0, text colour', () => {
  const r = resolve(pdk({colors: {met: '#808080'}, styles: {base: {color: 'met', width: 2}, pin: {style: 'base', fill: null}},
    layers: [
      {source: {ld: [68, 20]}, style: 'base', fill_brightness: 128, order: 5},
      {source: {ld: [68, 16]}, style: 'pin', text: {color: '#ff00ff'}},
      {source: {ld: [69, 20]}, color: '#00ff00', width: 0, order: -1},
    ]}));
  const [m2, m1, pin] = r.passes;                        // sorted by order: -1, 1, 5
  assert.deepEqual([m2.entry, m1.entry, pin.entry], [2, 1, 0]);
  assert.equal(m2.frame, null);
  assert.equal(pin.fill, brighten(0x808080, 128));
  assert.equal(pin.fill, 0xc0c0c0);                       // halfway to white
  assert.deepEqual([m1.fill, m1.frame, m1.width, m1.text.color], [null, 0x808080, 2, 0xff00ff]);
});

test('levels merge by id and field; removed; the origin of each value', () => {
  const files = [
    {level: 'pdk', name: 'pdk', doc: {format: F, colors: {m: '#102030'}, layers: [
      {source: {ld: [68, 20]}, color: 'm', opacity: 0.4}, {source: {ld: [69, 20]}, color: '#ffffff'}]}},
    {level: 'project', name: 'proj', doc: {format: F, colors: {m: '#ff0000'}, layers: [
      {id: '68/20', opacity: 0.9}, {id: '69/20', removed: true}, {id: 'new', source: {name: 'm2'}, color: '#00ff00'}]}},
    {level: 'user', name: 'me', doc: {format: F, layers: [{id: '68/20', visible: false}, {id: 'gone', visible: false}]}},
  ];
  const r = resolve({files, scene});
  const e = r.entries.find(x => x.id === '68/20'), p = r.passes[e.passes[0]];
  assert.deepEqual([p.fill, p.opacity, e.visible], [0xff0000, 0.9, false]);
  assert.deepEqual([e.from.opacity, e.from.color, e.from.visible], ['project', 'project', 'user']);
  assert.ok(!r.entries.some(x => x.id === '69/20'));
  assert.ok(r.entries.some(x => x.id === 'new'));
  assert.ok(!codes(r).includes('S6'));                   // a stale user entry is dropped quietly
});

test('media: written variants, derived ones, print', () => {
  const doc = {colors: {a: '#ffff00'}, layers: [{source: {ld: [68, 20]}, color: 'a'}],
    variants: {print: {colors: {a: '#000080'}}}};
  const dark = resolve(pdk(doc)), light = resolve(pdk(doc, {medium: 'light'})), print = resolve(pdk(doc, {medium: 'print'}));
  assert.equal(dark.passes[0].fill, 0xffff00);
  assert.ok(light.auto);
  assert.ok(contrast(light.passes[0].fill, 0xffffff) >= 3);
  assert.equal(print.passes[0].fill, 0x000080);
  const lightFirst = resolve(pdk(Object.assign({}, doc, {base: 'light', colors: {a: '#202020'}})));
  assert.ok(contrast(lightFirst.passes[0].fill, 0) >= 3);
});

test('the OKLCH adjustment keeps colours that contrast and is deterministic', () => {
  assert.equal(adjust(0x0050c0, 0xffffff), 0x0050c0);
  const y = adjust(0xffff00, 0xffffff);
  assert.ok(contrast(y, 0xffffff) >= 3 && contrast(y, 0xffffff) < 3.2, hex(y));
  assert.equal(adjust(0xffff00, 0xffffff), y);
  assert.equal(adjust(0x000000, 0x000000) !== 0, true);
  assert.equal(parseHex('#ABCDEF'), 0xabcdef);
});

test('degrading to what a renderer supports (9.2)', () => {
  const doc = {layers: [
    {source: {ld: [68, 20]}, color: '#ff0000', pattern: 'dotted', opacity: 0.8, line: 'dashed', width: 3, cross: true},
    {source: {ld: [68, 16]}, paint: [{color: '#00ff00'}, {color: '#0000ff'}]},
    {id: 'top', source: {ld: [69, 20], depth: [0, 0]}, color: '#ffffff', transparent: true, animation: 'blink'},
    {id: 'pr', source: {ld: [235, 4], props: 'a==1'}, color: '#ffffff'},
  ]};
  const full = resolve(pdk(doc));
  assert.deepEqual(full.problems.filter(x => x.error), []);
  assert.deepEqual([full.passes[0].pattern, full.passes[0].line, full.passes[0].width, full.passes[0].cross], [0, 0, 3, 0xff0000]);
  const l1 = resolve(pdk(doc, {supports: new Set()}));
  const p = l1.passes.find(x => x.entry === 0);
  assert.deepEqual([p.pattern, p.line, p.width, p.cross], [null, null, 1, null]);
  assert.equal(p.opacity, 0.8 * 0.5);                    // dotted is half its pixels
  assert.equal(l1.passes.filter(x => x.entry === 1).length, 1);
  assert.equal(l1.passes.find(x => x.entry === 1).fill, 0x0000ff);   // the last pass of paint
  const deg = l1.entries[2].degraded.map(d => d.feature).sort();
  assert.deepEqual(deg, ['animation', 'depth', 'transparent']);
  assert.deepEqual(l1.entries[2].layers, [2]);           // depth not looked at: all selected
  assert.deepEqual(l1.entries[3].layers, []);            // props: nothing selected
  assert.ok(BATCH1.has('pattern') && !BATCH1.has('paint'));
});

test('cross: true is the frame colour, a colour is that colour; dash_scale; blink (drf fixes)', () => {
  const r = resolve(pdk({colors: {fillc: '#ffff00', bl: {rgb: '#c800c8', blink: true}}, layers: [
    {source: {ld: [68, 20]}, fill: 'fillc', frame: '#ff0000', cross: true},
    {source: {ld: [68, 16]}, fill: 'fillc', frame: '#ff0000', cross: 'fillc', line: 'dashed', width: 2, dash_scale: false},
    {source: {ld: [69, 20]}, color: '#00ff00', cross: '#0000ff', width: 0},
    {source: {ld: [235, 4]}, color: 'bl', cross: true, text: {color: 'bl'}},
  ]}));
  assert.deepEqual(codes(r).filter(c => c[0] === 'S'), []);
  const [a, b, c, d] = r.passes;
  assert.deepEqual([a.cross, a.dashScale, a.blink], [0xff0000, true, null]);
  assert.deepEqual([b.cross, b.dashScale], [0xffff00, false]);
  assert.deepEqual([c.frame, c.cross], [null, 0x0000ff]);    // no frame, the cross still drawn
  assert.deepEqual(d.blink, {fill: true, frame: true, cross: true, text: true});
  assert.equal(r.layers[3].text.blink, true);
  // dash_scale false only matters for dashed lines wider than 1
  const one = resolve(pdk({layers: [{source: {ld: [68, 20]}, color: '#ffffff', width: 1, line: 'dashed', dash_scale: false}]}));
  assert.equal(one.passes[0].dashScale, true);
  // a renderer without them
  const none = resolve(pdk({colors: {bl: {rgb: '#c800c8', blink: true}}, layers: [
    {source: {ld: [68, 20]}, color: 'bl', cross: '#0000ff', line: 'dashed', width: 2, dash_scale: false}]}, {supports: new Set(['line', 'width'])}));
  assert.deepEqual([none.passes[0].cross, none.passes[0].dashScale, none.passes[0].blink], [null, true, null]);
  assert.deepEqual(none.entries[0].degraded.map(x => x.feature).sort(), ['blink', 'cross', 'dash_scale']);
  // checks
  const v = validate({format: F, layers: [
    {source: {ld: [1, 0]}, cross: null}, {source: {ld: [2, 0]}, cross: 'nope'}, {source: {ld: [3, 0]}, cross: 3},
    {source: {ld: [4, 0]}, dash_scale: 'no'}, {source: {ld: [5, 0]}, cross: '#00ff00', dash_scale: false}]});
  assert.deepEqual(v.problems.map(p => p.code + ' ' + p.pointer),
    ['S3 /layers/0/cross', 'S4 /layers/1/cross', 'S3 /layers/2/cross', 'S3 /layers/3/dash_scale']);
  assert.deepEqual([...validate({format: F, layers: [{source: {ld: [5, 0]}, cross: '#00ff00', dash_scale: false}]}).features.keys()].sort(), ['cross', 'dash_scale']);
});

test('panels and groups; an invisible group hides its entries', () => {
  const r = resolve(pdk({layers: [{source: {ld: [68, 20]}, color: '#ffffff'}, {source: {ld: [69, 20]}, color: '#ffffff'},
    {source: {ld: [68, 16]}, color: '#ffffff'}],
  panels: [{title: 'a', items: [{group: 'metal', visible: false, items: ['68/20', '69/20']}, '68/16']}, {title: 'b', items: ['69/20']}]}));
  assert.equal(r.panels.length, 2);
  assert.deepEqual(r.panels[0].items[0].items, [{entry: 0}, {entry: 1}]);
  assert.deepEqual(r.entries.map(e => e.visible).slice(0, 3), [false, false, true]);
});

test('no styles at all: the default file, coloured by (L, D)', () => {
  const r = resolve({files: [], scene});
  assert.equal(r.entries.length, 4);
  assert.equal(r.passes[0].fill, parseHex(autoColor(68, 20)));
  assert.equal(r.passes[0].opacity, 0.35);
  // the same layer has the same colour in another scene, wherever it is in the layer table
  const other = resolve({files: [], scene: {layers: [{ld: [1, 0], names: []}, {ld: [68, 20], names: []}]}});
  assert.equal(other.passes[1].fill, r.passes[0].fill);
  // 16 neighbouring layer numbers, or one layer's usual datatypes, never share a colour
  for (const D of [0, 20]) assert.equal(new Set(Array.from({length: 16}, (_, k) => autoIndex(60 + k, D))).size, 16);
  assert.equal(new Set([0, 5, 10, 16, 20, 44].map(D => autoIndex(68, D))).size, 6);
});

test('choosing: explicit, project, the tool_config file of the implementation, the default', () => {
  const tool = {package: ['sky130_opdk', '0.1.0'], path: 'display/sky130.styles.json'};
  const tech = {package: ['sky130_opdk', '0.1.0'], implementation: 'Sky130', interfaces: [], tool_config: {viewer: tool}};
  const doc = {format: F, layers: []};
  const pdk = {step: 'tool_config', name: 'sky130.styles.json', doc, tool};
  const other = {step: 'tool_config', name: 'gf180mcu.styles.json', doc, tool: {package: ['gf180_opdk', '0.1.0'], path: 'display/gf180mcu.styles.json'}};
  const pick = (cands, t = tech) => chooseStyles({candidates: cands, project: null}, t);
  assert.deepEqual(pick([other, pdk]).chosen, {step: 'tool_config', name: 'sky130.styles.json', converted: false});
  assert.equal(pick([pdk, {step: 'project', name: 'mine.json', doc}]).chosen.step, 'project');
  assert.equal(pick([pdk, {step: 'project', name: 'mine.json', doc}, {step: 'explicit', name: 'x.lyp', doc, converted: true}]).chosen.name, 'x.lyp');
  // a file with errors is reported and the next one used
  const c = pick([{step: 'explicit', name: 'bad.lyp', error: 'ParseError'}, {step: 'project', name: 'broken.json', doc: {format: F, layers: 3}}, pdk]);
  assert.equal(c.chosen.step, 'tool_config');
  assert.deepEqual(c.problems.filter(p => p.error).map(p => p.file), ['bad.lyp', 'broken.json']);
  // no tool_config in the scene, or a file the shell has not listed yet: the default
  assert.equal(pick([other]).chosen, null);
  assert.equal(pick([other]).missing, true);
  assert.equal(pick([pdk], Object.assign({}, tech, {tool_config: {}})).chosen, null);
  assert.equal(pick([pdk], null).missing, false);
  // the project configuration is the project level over whatever was chosen
  const both = chooseStyles({candidates: [pdk], project: {name: 'laylark.styles.json', doc}}, tech);
  assert.deepEqual(both.files.map(f => f.level), ['pdk', 'project']);
});

test('the user level: switches kept per entry', () => {
  let u = loadUser({get: () => null}, null);
  u = setUser(u, '68/20', 'visible', false);
  u = setUser(u, '69/20', 'visible', false);
  u = setUser(u, '68/20', 'visible', undefined);
  assert.deepEqual(u.layers, [{id: '69/20', visible: false}]);
});

test('unstyled auto:L/D layers default hidden after importing styles, honor user visible:true, and stay toggleable in panel', () => {
  const doc = {format: F, layers: [{source: {ld: [68, 20]}, color: '#ff0000'}]};
  const styledRes = resolve({files: [{level: 'pdk', name: 'pdk.styles.json', doc}], scene});
  assert.equal(styledRes.styled, true);
  assert.equal(styledRes.entries[0].visible, true);
  const autoEntries = styledRes.entries.filter(e => e.id.startsWith('auto:'));
  assert.deepEqual(autoEntries.map(e => e.id), ['auto:68/16', 'auto:69/20', 'auto:235/4']);
  for (const ent of autoEntries) {
    assert.equal(ent.disabled, true, `${ent.id} must default disabled when external style is loaded`);
    assert.equal(ent.visible, false, `${ent.id} must default hidden when external style is loaded`);
    const ps = styledRes.passes[ent.passes[0]];
    assert.equal(ps.frame, 0x808080);
    assert.equal(ps.order, Infinity);
  }
  const missingGroup = styledRes.panels[0].items.at(-1);
  assert.equal(missingGroup.group, '没有样式定义的层');
  assert.equal(missingGroup.visible, true);
  assert.equal(missingGroup.items.length, 3);

  // User-level override visible: true or disabled: false explicitly enables that auto layer while leaving others disabled.
  const overridden = resolve({
    files: [
      {level: 'pdk', name: 'pdk.styles.json', doc},
      {level: 'user', name: 'user', doc: {format: F, layers: [{id: 'auto:235/4', visible: true}, {id: 'auto:69/20', disabled: false}]}}
    ],
    scene
  });
  const shownAuto = overridden.entries.find(e => e.id === 'auto:235/4');
  assert.equal(shownAuto.disabled, false);
  assert.equal(shownAuto.visible, true);
  assert.equal(shownAuto.from.visible, 'user');
  const enabledAuto = overridden.entries.find(e => e.id === 'auto:69/20');
  assert.equal(enabledAuto.disabled, false);
  assert.equal(enabledAuto.visible, true);
  assert.equal(enabledAuto.from.disabled, 'user');
  assert.equal(overridden.entries.find(e => e.id === 'auto:68/16').disabled, true);
  assert.equal(overridden.entries.find(e => e.id === 'auto:68/16').visible, false);

  // Without external styles (styled === false), all layers remain enabled and visible by default.
  const unstyled = resolve({files: [], scene});
  assert.equal(unstyled.styled, false);
  assert.ok(unstyled.entries.every(e => e.disabled === false && e.visible === true));
});
