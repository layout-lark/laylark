// Build warnings of laylark-build-result/1 (viewer/ui/warnings.js): omitted key vs [],
// interleaved dynamic order, duplicates kept, current & previous_loc jumps, warnings-then-error,
// stale-warning clearing on subsequent builds, and text-only rendering safety. No browser.
// Run at the repository root: node --test "viewer/tests/*.test.mjs"

import {test} from 'node:test';
import assert from 'node:assert/strict';
import {
  extractWarnings, warningBadge, warningEmptyHint, warningStatusText, renderWarningsInto,
} from '../ui/warnings.js';
import {parseResponse} from '../ui/scene.js';
import {Texts} from '../ui/edits.js';

// Minimal text-only fake DOM harness for Node testing (no innerHTML support by design).
function makeFakeDom(onJump) {
  const mkNode = (tag, text = null, cls = '') => {
    const node = {
      tag,
      className: cls,
      children: [],
      listeners: {},
      _text: text == null ? '' : String(text),
      get textContent() {
        return this.children.length
          ? this.children.map(c => c.textContent).join('')
          : this._text;
      },
      set textContent(v) {
        this.children = [];
        this._text = String(v);
      },
      replaceChildren(...items) {
        this._text = '';
        this.children = items;
      },
      append(...items) {
        this.children.push(...items);
      },
      addEventListener(ev, fn) {
        (this.listeners[ev] ||= []).push(fn);
      },
      click() {
        for (const fn of this.listeners.click || []) fn();
      },
    };
    return node;
  };
  const el = (tag, text, cls) => mkNode(tag, text, cls);
  const text = s => mkNode('#text', s);
  const locButton = loc => {
    const label = loc.file.replace('<prelude>', '前导库') + ':' + loc.line + ':' + loc.col;
    const b = el('button', label, 'loc');
    b.type = 'button';
    b.loc = loc;
    b.addEventListener('click', () => onJump(loc));
    return b;
  };
  return {el, text, locButton, box: mkNode('div'), badge: mkNode('span')};
}

function collectButtons(node, out = []) {
  if (node.tag === 'button') out.push(node);
  for (const c of node.children || []) collectButtons(c, out);
  return out;
}

function encodeResponseFrame(meta) {
  const m = new TextEncoder().encode(JSON.stringify(meta));
  const buf = new Uint8Array(8 + m.length);
  buf.set(new TextEncoder().encode('LLRS'));
  new DataView(buf.buffer).setUint32(4, m.length, true);
  buf.set(m, 8);
  return buf.buffer;
}

test('legacy response omitting warnings key works and does not claim warnings were collected', () => {
  const {meta} = parseResponse(encodeResponseFrame({format: 'laylark-build-result/1', ok: true, problems: []}));
  const st = extractWarnings(meta);
  assert.deepEqual(st, {supported: false, items: []});
  assert.equal(warningBadge(st), '');
  assert.equal(warningStatusText(st), '');
  assert.match(warningEmptyHint(st), /旧版后端|未提供告警/);

  const dom = makeFakeDom(() => {});
  renderWarningsInto(dom.box, dom.badge, st, dom);
  assert.equal(dom.badge.textContent, '');
  assert.equal(dom.box.children.length, 1);
  assert.equal(dom.box.children[0].className, 'hint');
  assert.equal(dom.box.children[0].textContent, warningEmptyHint(st));
});

test('new backend with empty warnings array distinguishes supported empty state from omitted key', () => {
  const st = extractWarnings({format: 'laylark-build-result/1', ok: true, problems: [], warnings: []});
  assert.deepEqual(st, {supported: true, items: []});
  assert.equal(warningBadge(st), '');
  assert.equal(warningStatusText(st), '');
  assert.equal(warningEmptyHint(st), '没有告警。');

  const dom = makeFakeDom(() => {});
  renderWarningsInto(dom.box, dom.badge, st, dom);
  assert.equal(dom.badge.textContent, '');
  assert.equal(dom.box.children.length, 1);
  assert.equal(dom.box.children[0].textContent, '没有告警。');
});

test('interleaved and duplicate warnings preserve dynamic order and support current/previous_loc jumps', () => {
  const raw = [
    {
      severity: 'warning',
      code: 'warning:int-from-num',
      message: 'explicit int(num) conversion; consider floor(), ceil() or round()',
      loc: {file: 'top.lyk', line: 7, col: 5},
      previous_loc: null,
    },
    {
      severity: 'warning',
      code: 'warning:bbox-redefined',
      message: 'set_bbox() replaces the previous cell bounds',
      loc: {file: 'top.lyk', line: 9, col: 5},
      previous_loc: {file: 'top.lyk', line: 6, col: 5},
    },
    // Exact duplicate of the first int-from-num warning (e.g. loop/cache replay): must NOT deduplicate
    {
      severity: 'warning',
      code: 'warning:int-from-num',
      message: 'explicit int(num) conversion; consider floor(), ceil() or round()',
      loc: {file: 'top.lyk', line: 7, col: 5},
      previous_loc: null,
    },
    {
      severity: 'warning',
      code: 'warning:bbox-redefined',
      message: 'set_bbox() replaces the previous cell bounds',
      loc: {file: 'top.lyk', line: 10, col: 5},
      previous_loc: {file: 'top.lyk', line: 9, col: 5},
    },
  ];
  const st = extractWarnings({format: 'laylark-build-result/1', ok: true, problems: [], warnings: raw});
  assert.equal(st.supported, true);
  assert.equal(st.items.length, 4);
  assert.deepEqual(st.items.map(w => w.code), [
    'warning:int-from-num', 'warning:bbox-redefined', 'warning:int-from-num', 'warning:bbox-redefined',
  ]);
  assert.equal(warningBadge(st), '(4)');
  assert.equal(warningStatusText(st), '告警 4 条');

  const jumps = [];
  const dom = makeFakeDom(loc => jumps.push(loc));
  renderWarningsInto(dom.box, dom.badge, st, dom);
  assert.equal(dom.badge.textContent, '(4)');
  assert.equal(dom.box.children.length, 4);
  assert.ok(dom.box.children.every(r => r.className === 'prob warn'));

  // Row 0: int-from-num has only current loc button
  const b0 = collectButtons(dom.box.children[0]);
  assert.equal(b0.length, 1);
  assert.equal(b0[0].textContent, 'top.lyk:7:5');
  b0[0].click();

  // Row 1: bbox-redefined has BOTH current loc and previous_loc buttons
  const b1 = collectButtons(dom.box.children[1]);
  assert.equal(b1.length, 2);
  assert.equal(b1[0].textContent, 'top.lyk:9:5');
  assert.equal(b1[1].textContent, 'top.lyk:6:5');
  b1[0].click();
  b1[1].click();

  // Row 2: duplicate int-from-num still present with its own button
  const b2 = collectButtons(dom.box.children[2]);
  assert.equal(b2.length, 1);
  assert.equal(b2[0].textContent, 'top.lyk:7:5');

  // Row 3: third set_bbox points back to line 9
  const b3 = collectButtons(dom.box.children[3]);
  assert.equal(b3.length, 2);
  assert.equal(b3[0].textContent, 'top.lyk:10:5');
  assert.equal(b3[1].textContent, 'top.lyk:9:5');
  b3[1].click();

  assert.deepEqual(jumps, [
    {file: 'top.lyk', line: 7, col: 5},
    {file: 'top.lyk', line: 9, col: 5},
    {file: 'top.lyk', line: 6, col: 5},
    {file: 'top.lyk', line: 9, col: 5},
  ]);
});

test('failed build preserves already-emitted warnings separately from problems, and new build clears stale warnings', () => {
  const failedFrame = encodeResponseFrame({
    format: 'laylark-build-result/1',
    ok: false,
    problems: [{severity: 'error', kind: 'error', code: 'E2-9', message: 'boom', loc: {file: 'top.lyk', line: 12, col: 5}}],
    warnings: [
      {
        severity: 'warning',
        code: 'warning:int-from-num',
        message: 'explicit int(num) conversion',
        loc: {file: 'top.lyk', line: 8, col: 5},
        previous_loc: null,
      },
      {
        severity: 'warning',
        code: 'warning:bbox-redefined',
        message: 'set_bbox() replaces the previous cell bounds',
        loc: {file: 'top.lyk', line: 10, col: 5},
        previous_loc: {file: 'top.lyk', line: 9, col: 5},
      },
    ],
  });
  const {meta, scene} = parseResponse(failedFrame);
  assert.equal(meta.ok, false);
  assert.equal(scene, null);
  assert.equal(meta.problems.length, 1);

  const dom = makeFakeDom(() => {});
  const stFail = extractWarnings(meta);
  renderWarningsInto(dom.box, dom.badge, stFail, dom);
  assert.equal(stFail.supported, true);
  assert.equal(stFail.items.length, 2);
  assert.equal(dom.badge.textContent, '(2)');
  assert.equal(dom.box.children.length, 2);

  // Subsequent clean build must clear all stale warnings
  const stClean = extractWarnings({format: 'laylark-build-result/1', ok: true, problems: [], warnings: []});
  renderWarningsInto(dom.box, dom.badge, stClean, dom);
  assert.equal(dom.badge.textContent, '');
  assert.equal(dom.box.children.length, 1);
  assert.equal(dom.box.children[0].textContent, '没有告警。');

  // Subsequent build with warnings followed by legacy response (omitted key) also clears old warnings
  renderWarningsInto(dom.box, dom.badge, stFail, dom);
  assert.equal(dom.badge.textContent, '(2)');
  const stLegacy = extractWarnings({format: 'laylark-build-result/1', ok: true, problems: []});
  renderWarningsInto(dom.box, dom.badge, stLegacy, dom);
  assert.equal(dom.badge.textContent, '');
  assert.equal(dom.box.children.length, 1);
  assert.match(dom.box.children[0].textContent, /未提供告警/);
});

test('warnings render unsafe text literally and jumping to read-only files keeps read-only state', () => {
  const payload = '<img src=x onerror=alert(1)>';
  const st = extractWarnings({
    format: 'laylark-build-result/1',
    ok: true,
    problems: [],
    warnings: [{
      severity: 'warning',
      code: 'warning:int-from-num',
      message: payload,
      loc: {file: '<prelude>', line: 3, col: 1},
      previous_loc: {file: 'ota.spi', line: 2, col: 1},
    }],
  });
  const texts = new Texts();
  texts.load([{path: 'ota.spi', text: '* net\n.subckt ota\n', md5: 'm', readonly: true}]);
  texts.add('<prelude>', 'x\ny\nz\n');

  const jumped = [];
  const dom = makeFakeDom(loc => {
    jumped.push(loc);
    texts.hold(loc.file, 'mutated');
  });
  renderWarningsInto(dom.box, dom.badge, st, dom);
  const row = dom.box.children[0];
  // Message stays literal text inside #text node, never parsed into extra elements
  assert.equal(row.children[1].tag, '#text');
  assert.equal(row.children[1].textContent, '：' + payload);
  const btns = collectButtons(row);
  assert.equal(btns[0].textContent, '前导库:3:1');
  assert.equal(btns[1].textContent, 'ota.spi:2:1');
  btns[0].click();
  btns[1].click();
  assert.equal(jumped.length, 2);
  assert.equal(texts.text('<prelude>'), 'x\ny\nz\n');
  assert.equal(texts.text('ota.spi'), '* net\n.subckt ota\n');
  assert.deepEqual(texts.edits(), {});
});
