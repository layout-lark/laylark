// The texts of a project in edit mode (ui/edits.js) and the syntax colouring
// (ui/syntax.js). Run at the repository root: node --test viewer/tests/

import {test} from 'node:test';
import assert from 'node:assert/strict';
import {Texts} from '../ui/edits.js';
import {highlight, highlightFile, isLaylarkPath} from '../ui/syntax.js';

test('held, applied, read', () => {
  const t = new Texts();
  t.load([{path: 'a.lyk', text: 'x = 1\r\n', md5: 'm1'}, {path: 'b.lyk', text: 'y', md5: 'm2'}]);
  assert.equal(t.text('a.lyk'), 'x = 1\n');            // line ends as a text box has them
  assert.deepEqual([t.pending(), t.unsaved(), t.edits()], [[], [], {}]);
  t.hold('a.lyk', 'x = 2\n');
  assert.deepEqual([t.pending(), t.unsaved()], [['a.lyk'], ['a.lyk']]);
  assert.deepEqual(t.edits(), {'a.lyk': 'x = 2\n'});
  t.markApplied();                                      // built: applied, not saved
  assert.deepEqual([t.pending(), t.unsaved()], [[], ['a.lyk']]);
  t.hold('a.lyk', 'x = 3\n');
  t.discard();                                          // back to the text applied
  assert.equal(t.text('a.lyk'), 'x = 2\n');
  t.saved('a.lyk', 'x = 2\n', 'm3');
  assert.deepEqual([t.unsaved(), t.get('a.lyk').md5], [[], 'm3']);
});

test('typing during a save stays not saved', () => {
  const t = new Texts();
  t.load([{path: 'a.lyk', text: 'a', md5: 'm'}]);
  t.hold('a.lyk', 'ab');
  const sent = t.text('a.lyk');
  t.hold('a.lyk', 'abc');
  t.saved('a.lyk', sent, 'm2');
  assert.deepEqual(t.unsaved(), ['a.lyk']);
});

test('read-only files (prelude and .spi netlists) are never edited nor sent', () => {
  const t = new Texts();
  t.load([{path: 'a.lyk', text: 'a', md5: 'm'}, {path: 'ota.spi', text: '.subckt ota\n', md5: 'ms', readonly: true}]);
  t.add('<prelude>', 'p');
  t.hold('<prelude>', 'q');
  t.hold('ota.spi', '* mutated\n');
  assert.equal(t.text('<prelude>'), 'p');
  assert.equal(t.text('ota.spi'), '.subckt ota\n');
  assert.deepEqual(t.edits(), {});
  assert.deepEqual(t.unsaved(), []);
  t.reread({path: 'a.lyk', text: 'disk', md5: 'm9'});
  t.reread({path: 'new.spi', text: '* new\n', md5: 'mn', readonly: true});
  assert.equal(t.get('new.spi').readonly, true);
  assert.deepEqual([t.text('a.lyk'), t.get('a.lyk').applied, t.get('a.lyk').md5], ['disk', 'disk', 'm9']);
});

test('highlightFile renders .spi netlists as plain text and .lyk/prelude with syntax colours', () => {
  assert.equal(isLaylarkPath('top.lyk'), true);
  assert.equal(isLaylarkPath('<prelude>'), true);
  assert.equal(isLaylarkPath('ota.spi'), false);
  const spi = '* def Layer set_bbox in M1\n.subckt ota inp inn\n\n.ends ota';
  const spiLines = highlightFile('ota.spi', spi);
  assert.equal(spiLines.length, 4);
  assert.deepEqual(spiLines[2], []);
  assert.ok(spiLines.flat().every(([, c]) => c === ''));
  assert.ok(highlightFile('top.lyk', 'set_bbox(box((0, 0), (1, 1)))').flat().some(([t, c]) => t === 'set_bbox' && c === 'c-bi'));
  assert.ok(highlightFile('<prelude>', 'class BaseTech: pass').flat().some(([t, c]) => t === 'BaseTech' && c === 'c-def'));
});

test('syntax colouring', () => {
  const lines = highlight('@cell(tech=T)\ndef A():\n    # c\n    place(box((0, 0), (1, 2)), layer="x")');
  assert.equal(lines.length, 4);
  const cls = lines.flat().filter(([, c]) => c).map(([t, c]) => c + ':' + t);
  for (const x of ['c-dec:@cell', 'c-kw:def', 'c-def:A', 'c-com:# c', 'c-num:0', 'c-str:"x"'])
    assert.ok(cls.includes(x), x);
});

test('syntax colouring: review-r2 types, predeclared names, assertions, and ordinary identifiers', () => {
  const src = [
    'ota2 = use("opdk_ota2", version="0.1.0")',
    '@abstract',
    'class MiniCmos(BaseTech):',
    '    l_m1: Layer = ABSTRACT',
    '    m1_w: num = 1 * um + DBU + GRID',
    '    conn = connectivity([l_m1], connect=[connect(l_m1, l_m1, l_m1, stop=l_m1, within=l_m1)], pin_map={l_m1: l_m1})',
    'def make(n: int, shape: Shape, raw: bytes) -> Box | None:',
    '    set_bbox(box((0, 0), (n, m1_w)))',
    '    gds = layer(68, 20)',
    '    tag = name_layer(gds) + name_num(n) + cut_boxes + bbox_of + widen + legal_pad',
    '    legacy = REQUIRED + BOUNDARY + assert_short + assert_open + assert_same_net',
    '    bad_old = float + dir + getattr + hasattr',
    '    ref = p.layer + p.use + p.points',
    '    ext = gds_file("a.gds")',
    '    place(pin("VDD", layer=gds, use="power"))',
    '    assert_connected(sel.self_pins(name="VDD"))',
    '    assert_isolated(sel.self_nets())',
    '    assert_keepout(sel.own(gds), scope="own")',
    '    assert_symmetric(sel.own(gds), axis=("x", 0))',
    '    assert_inside_ring(sel.self_devices(), gds)',
    '    assert_param_match("M1", actual=1, expected=1)',
    '    assert_count(sel.self_pins(), 1)',
    '    assert_width(sel.own(gds), 1)',
    '    assert_space(sel.own(gds), 1)',
    '    assert_enclosure(sel.own(gds), sel.own(gds), 1)',
    '    waiver("ok")',
    '    return None',
  ].join('\n');
  const pieces = highlight(src).flat();
  const byToken = tok => pieces.filter(([t]) => t === tok).map(([, c]) => c);
  assert.deepEqual(byToken('@abstract'), ['c-dec']);
  assert.deepEqual(byToken('MiniCmos'), ['c-def']);
  assert.deepEqual(byToken('make'), ['c-def']);
  for (const c of ['ABSTRACT', 'um', 'DBU', 'GRID'])
    assert.deepEqual(byToken(c), ['c-const'], c);
  assert.deepEqual(byToken('None'), ['c-const', 'c-const']);
  for (const b of [
    'BaseTech', 'Layer', 'num', 'int', 'Shape', 'bytes', 'Box',
    'connectivity', 'set_bbox', 'name_layer', 'name_num', 'gds_file', 'place', 'box', 'pin', 'sel', 'waiver',
    'assert_connected', 'assert_isolated', 'assert_keepout', 'assert_symmetric',
    'assert_inside_ring', 'assert_param_match', 'assert_count',
    'assert_width', 'assert_space', 'assert_enclosure',
  ])
    assert.ok(byToken(b).every(cls => cls === 'c-bi') && byToken(b).length > 0, b);
  // `connect`: keyword arg (`connect=[...]`) is plain, builtin call (`connect(...)`) is c-bi
  assert.deepEqual(byToken('connect'), ['', 'c-bi']);
  // `layer`: builtin call is c-bi, dotted attribute (`p.layer`) and keyword arg (`layer=gds`) are plain
  assert.deepEqual(byToken('layer'), ['c-bi', '', '']);
  // 0.2 treats use as an ordinary identifier.
  assert.deepEqual(byToken('use'), ['', '', '']);
  // Ordinary identifiers, keyword args, attributes, and removed/superseded names stay plain
  for (const plain of [
    'ota2', 'l_m1', 'm1_w', 'conn', 'n', 'shape', 'raw', 'gds', 'tag', 'cut_boxes', 'bbox_of',
    'widen', 'legal_pad', 'legacy', 'REQUIRED', 'BOUNDARY',
    'assert_short', 'assert_open', 'assert_same_net', 'bad_old', 'float', 'dir', 'getattr',
    'hasattr', 'ref', 'p', 'ext', 'points', 'own', 'stop', 'within', 'pin_map', 'scope',
  ])
    assert.ok(byToken(plain).every(cls => cls === '') && byToken(plain).length > 0, plain);
});
