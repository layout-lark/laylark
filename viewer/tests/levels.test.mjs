// Picking in the level shown, drilling down and back, and the box zoom: geometry.js
// pickLevel(), refBox(), viewForBox() and walk() from a drilled-into placement, and the
// level state of ui/levels.js. No browser.
// Run at the repository root: node --test viewer/tests/

import {test} from 'node:test';
import assert from 'node:assert/strict';
import {IDENT, walk, pick, pickLevel, refBox, viewForBox, pathMatrix} from '../ui/render/geometry.js';
import {TOP, target, levelStruct, drillIn, enter, back, atTop, crumbs, levelKey, restoreLevel} from '../ui/levels.js';

// a structure with one rectangle per entry of `rects` on layer 0
function struct(name, bbox, rects, refs = []) {
  const layers = rects.length ? [{l: 0, rectsArr: new Int32Array(rects.flat()), rectElArr: new Int32Array(rects.map((_, i) => i))}] : [];
  return {name, bbox, flat: rects.length, refs, texts: [], layers, elemsArr: new Int32Array(rects.length * 2)};
}

// top: its own rectangle at (100..120, 100..120); a 3 x 2 array of leaf (pitch 10) at the
// origin; mid at (200, 0). mid: leaf at (1, 1). leaf: one 5 x 5 square.
function scene() {
  const leaf = struct('leaf', [0, 0, 5, 5], [[0, 0, 5, 5]]);
  const mid = struct('mid', [1, 1, 6, 6], [], [{s: 2, m: [1, 0, 0, 1, 1, 1], src: 2}]);
  const top = struct('top', [0, 0, 206, 120], [[100, 100, 120, 120]], [
    {s: 2, m: [1, 0, 0, 1, 0, 0], cols: 3, rows: 2, dc: [10, 0], dr: [0, 10], src: 0},
    {s: 1, m: [1, 0, 0, 1, 200, 0], src: 1},
  ]);
  return [top, mid, leaf];
}
const VIS = [true];

test('level picking: own shapes and direct placements, not shapes inside placements', () => {
  const S = scene();
  // on the array element (1, 1): the placement, whole, with the element clicked
  const [h] = pickLevel(S, 0, IDENT, [{si: 0}], 1, VIS, 12, 12, 0);
  assert.equal(h.kind, 'inst');
  assert.deepEqual([h.si, h.ri, h.i, h.j], [0, 0, 1, 1]);
  assert.deepEqual(h.wb, [0, 0, 25, 15]);         // the whole array
  assert.deepEqual(h.eb, [10, 10, 15, 15]);       // the element clicked
  assert.deepEqual(h.path, [{si: 0}, {si: 0, ri: 0, i: 1, j: 1}]);
  // between the elements of the array: nothing
  assert.equal(pickLevel(S, 0, IDENT, [{si: 0}], 1, VIS, 7, 2, 0).length, 0);
  // the level's own rectangle is a shape of top
  const [own] = pickLevel(S, 0, IDENT, [{si: 0}], 1, VIS, 110, 110, 0);
  assert.deepEqual([own.kind, own.si, own.el], ['el', 0, 0]);
  // a plain placement: mid, not the leaf inside it
  const [m] = pickLevel(S, 0, IDENT, [{si: 0}], 1, VIS, 203, 3, 0);
  assert.deepEqual([m.kind, m.ri, m.i], ['inst', 1, null]);
  assert.deepEqual(m.wb, [201, 1, 206, 6]);
  // picking through the hierarchy finds the leaf's square there instead
  const deep = pick(S, [0], 1, VIS, 203, 3, 0);
  assert.deepEqual([deep[0].kind, deep[0].si], ['el', 2]);
});

test('refBox: a placement, a whole array, one element; under a parent matrix', () => {
  const S = scene();
  assert.deepEqual(refBox(S, 0, 1, IDENT), [201, 1, 206, 6]);
  assert.deepEqual(refBox(S, 0, 0, IDENT), [0, 0, 25, 15]);
  assert.deepEqual(refBox(S, 0, 0, IDENT, 2, 0), [20, 0, 25, 5]);
  assert.deepEqual(refBox(S, 1, 0, [1, 0, 0, 1, 200, 0]), [201, 1, 206, 6]);
});

test('picking and walking inside a placement drilled into', () => {
  const S = scene(), path = [{si: 0}, {si: 0, ri: 1}], m = pathMatrix(S, path);
  // inside mid, its placement of leaf is the direct placement
  const [h] = pickLevel(S, 1, m, path, 1, VIS, 203, 3, 0);
  assert.equal(h.kind, 'inst');
  assert.deepEqual(h.path, [{si: 0}, {si: 0, ri: 1}, {si: 1, ri: 0}]);
  assert.deepEqual(h.wb, [201, 1, 206, 6]);
  // deep picking from the drilled-into placement keeps the whole path
  const [d] = pick(S, [1], 1, VIS, 203, 3, 0, m, path);
  assert.deepEqual(d.path, [{si: 0}, {si: 0, ri: 1}, {si: 1, ri: 0}]);
  assert.deepEqual(d.m, [1, 0, 0, 1, 201, 1]);
  // the walk from there places leaf at (201, 1)
  const ms = [];
  walk(S, [1], 100, [0, 0, 1000, 1000], {inst: (si, mm) => { if (si === 2) ms.push(mm); }, box() {}}, false, undefined, m, path);
  assert.deepEqual(ms, [[1, 0, 0, 1, 201, 1]]);
});

test('box zoom: the box fills the view, centred; a click is not a box', () => {
  const v = {cx: 0, cy: 0, s: 1}, W = 800, H = 600;
  // the box (400, 300)-(600, 400) on screen: 200 x 100 px, centred at (500, 350)
  const z = viewForBox(v, W, H, 400, 300, 600, 400);
  assert.equal(z.s, 4);                           // min(800 / 200, 600 / 100)
  assert.equal(z.cx, 100);                        // 100 px right of the centre
  assert.equal(z.cy, -50);                        // 50 px below it, y up in the world
  // dragged the other way round: the same
  assert.deepEqual(viewForBox(v, W, H, 600, 400, 400, 300), z);
  assert.equal(viewForBox(v, W, H, 10, 10, 13, 40), null);
});

test('drilling down and back', () => {
  const S = scene();
  let L = TOP;
  assert.ok(atTop(L));
  assert.equal(levelStruct(S, L), null);
  // in place into mid, then into the leaf inside it
  L = drillIn(L, [{si: 0}, {si: 0, ri: 1}]);
  assert.equal(levelStruct(S, L), 1);
  L = drillIn(L, [{si: 0}, {si: 0, ri: 1}, {si: 1, ri: 0}]);
  assert.equal(levelStruct(S, L), 2);
  assert.deepEqual(crumbs(S, L).map(c => c.label), ['输出根', 'mid', 'leaf']);
  // a path that does not end at a placement does not drill
  assert.equal(drillIn(L, [{si: 0}]), L);
  // back: one in-place step at a time
  L = back(L);
  assert.equal(levelStruct(S, L), 1);
  L = back(L);
  assert.ok(atTop(L));
  assert.equal(back(L), L);
  // entering the array element shows leaf alone; drilling inside continues from there
  L = enter(S, TOP, [{si: 0}, {si: 0, ri: 0, i: 2, j: 1}]);
  assert.deepEqual(L, {entered: [2], path: null});
  L = enter(S, TOP, [{si: 0}, {si: 0, ri: 1}]);
  L = drillIn(L, [{si: 1}, {si: 1, ri: 0}]);
  const cs = crumbs(S, L);
  assert.deepEqual(cs.map(c => [c.label, c.kind]), [['输出根', 'top'], ['mid', 'enter'], ['leaf', 'inplace']]);
  assert.deepEqual(cs[1].level, {entered: [1], path: null});
  L = back(L);
  assert.deepEqual(L, {entered: [1], path: null});
  L = back(L);
  assert.ok(atTop(L));
  // an array element's crumb names the element
  const A = drillIn(TOP, [{si: 0}, {si: 0, ri: 0, i: 2, j: 1}]);
  assert.equal(crumbs(S, A)[1].label, 'leaf[2,1]');
  assert.equal(target(S, A.path[1]), 2);
});

test('the level is found again in a rebuilt scene by names', () => {
  const S = scene();
  const L = drillIn(TOP, [{si: 0}, {si: 0, ri: 1}, {si: 1, ri: 0}]);
  const key = JSON.parse(JSON.stringify(levelKey(S, L)));
  assert.deepEqual(restoreLevel(S, [0], key), L);
  // the rebuild put mid first and a new reference before it: found by what it places
  const T = scene(), [top, mid, leaf] = T;
  top.refs.unshift({s: 2, m: IDENT, src: 9});
  for (const r of top.refs) r.s = r.s === 1 ? 0 : r.s === 2 ? 2 : r.s;
  const T2 = [mid, top, leaf];
  const got = restoreLevel(T2, [1], key);
  assert.deepEqual(got.path.map(g => [T2[g.si].name, g.ri]), [['top', undefined], ['top', 2], ['mid', 0]]);
  // a structure gone: as deep as it still resolves
  const U = scene();
  U[1].name = 'mid2';
  assert.deepEqual(restoreLevel(U, [0], key), {entered: [], path: null});
  // an array element beyond the new array's size is clamped
  const A = drillIn(TOP, [{si: 0}, {si: 0, ri: 0, i: 2, j: 1}]), k2 = levelKey(S, A);
  const V = scene();
  V[0].refs[0].cols = 2;
  assert.deepEqual(restoreLevel(V, [0], k2).path[1], {si: 0, ri: 0, i: 1, j: 1});
});
