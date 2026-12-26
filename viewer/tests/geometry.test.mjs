// The renderer's geometry (ui/render/geometry.js): transforms, the visible part of an AREF,
// the walk with its level of detail, picking, and highlights by source. No browser.
// Run at the repository root: node --test viewer/tests/

import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {IDENT, mul, inverse, apply, xbox, geomBox, latticeRange, walk, pick, pickLevel, refBox,
  pathMatrix, pieces, bySources, lodPx, MAX_BOXES, MAX_ELEMENT_BOXES} from '../ui/render/geometry.js';
import {needsDouble} from '../ui/render/webgl.js';
import {Renderer} from '../ui/render/renderer.js';
import {parseScene} from '../ui/scene.js';

const close = (a, b) => a.every((x, i) => Math.abs(x - b[i]) < 1e-9);

test('matrices', () => {
  const r90 = [0, 1, -1, 0, 5, 7];
  assert.ok(close(mul(r90, inverse(r90)), IDENT));
  assert.deepEqual(apply(r90, 1, 0), [5, 8]);
  assert.deepEqual(xbox(r90, [0, 0, 2, 1]), [4, 7, 5, 9]);
});

// a leaf of one 5 x 5 square, placed as an n x n array with pitch 10
function arrayScene(n) {
  const leaf = {name: 'leaf', bbox: [0, 0, 5, 5], flat: 1, refs: [], texts: [], layers: [], elemsArr: new Int32Array(0)};
  const ref = {s: 1, m: [1, 0, 0, 1, 0, 0], cols: n, rows: n, dc: [10, 0], dr: [0, 10], src: 0};
  const top = {name: 'top', bbox: [0, 0, 10 * n - 5, 10 * n - 5], flat: n * n, refs: [ref], texts: [], layers: [], elemsArr: new Int32Array(0)};
  return [top, leaf];
}

test('the visible rows and columns of an array are conservative and tight', () => {
  const r = arrayScene(1000)[0].refs[0], area = [100, 100, 150, 150];
  const [i0, i1, j0, j1] = latticeRange(r, IDENT, area, [0, 0, 5, 5]);
  assert.deepEqual([i0, i1, j0, j1], [10, 15, 10, 15]);
  for (let i = 0; i < 40; i++) {
    const meets = 10 * i <= 150 && 10 * i + 5 >= 100;
    assert.equal(meets, i >= i0 && i <= i1, 'column ' + i);
  }
  // rotated parent: the range is computed in the parent's own coordinates
  const m = [0, 1, -1, 0, 0, 0];
  const [a0, a1] = latticeRange(r, inverse(m), xbox(m, area), [0, 0, 5, 5]);
  assert.deepEqual([a0, a1], [10, 15]);
});

test('an array is walked over its visible elements only', () => {
  const S = arrayScene(1000);
  const inst = [], boxes = [];
  // zoomed in: 6 x 6 elements meet the area, each drawn in full
  walk(S, [0], 100, [100, 100, 150, 150], {inst: (si) => inst.push(si), box: (b) => boxes.push(b)}, false);
  assert.equal(inst.filter(si => si === 1).length, 6 * 6);
  assert.equal(boxes.length, 0);
});

test('level of detail: small elements as boxes, a huge array as one box', () => {
  const S = arrayScene(1000);
  let inst = 0, boxes = 0;
  const cb = {inst: () => inst++, box: () => boxes++};
  // each element about 2.5 px: one box per visible element (here 10 x 10)
  walk(S, [0], 0.5, [0, 0, 95, 95], cb, false);
  assert.equal(boxes, 100);
  assert.ok(lodPx(S[1]) > 2.5);
  // the whole array on screen, elements below 2 px: the array is one box
  inst = 0; boxes = 0;
  walk(S, [0], 0.0002, [-1e6, -1e6, 1e6, 1e6], cb, false);
  assert.equal(boxes, 1);
  assert.equal(inst, 1);                        // the root itself
  assert.ok(MAX_ELEMENT_BOXES < 1000 * 1000);
});

const fixture = () => {
  const b = readFileSync(new URL('./fixtures/small.llsc', import.meta.url));
  return parseScene(b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength));
};

test('picking: the smallest shape first; the path gives the placement back', () => {
  const sc = fixture(), vis = sc.layers.map(() => true);
  // world (500, 500): inside the M1 rectangle (2 x 1 um) of array element (0, 0), and in the
  // M2 ring's lower band
  const hits = pick(sc.structs, sc.roots, 1, vis, 500, 500);
  assert.ok(hits.length >= 2);
  assert.equal(sc.layers[hits[0].li].ld.join('/'), '1/0');
  assert.ok(hits[0].area <= hits[1].area);
  assert.deepEqual(pathMatrix(sc.structs, hits[0].path), hits[0].m);
  // a hidden layer is not picked
  const only2 = pick(sc.structs, sc.roots, 1, sc.layers.map(l => l.ld[0] === 2), 500, 500);
  assert.ok(only2.every(h => sc.layers[h.li].ld[0] === 2));
});

test('pieces of a layer, all or some elements', () => {
  const sc = fixture(), leaf = sc.structs.find(s => s.name === 'leaf');
  const ring = leaf.layers.find(l => sc.layers[l.l].ld[0] === 2);
  const all = pieces(ring, null);
  assert.equal(all.fill.length, 4 * 12);        // four rectangles, two triangles each
  assert.equal(pieces(ring, new Set([99])).fill.length, 0);
});

test('highlight by sources: elements and placements', () => {
  const sc = fixture(), leaf = sc.structs.find(s => s.name === 'leaf'), top = sc.structs.find(s => s.name === 'top');
  const b = bySources(sc.structs, new Set([leaf.elemsArr[0], top.refs[0].src]));
  assert.equal(b.elements, 1);
  assert.equal(b.nrefs, 1);
  assert.deepEqual([...b.structs.get(sc.structs.indexOf(leaf))], [0]);
});

test('set_bbox overhang: shapes outside declared_bbox are never clipped by walk, pick, or pickLevel', () => {
  // Power rail [-5, 0, 15, 2] overhangs a smaller declared_bbox [0, 0, 10, 5] on both sides.
  const leaf = {
    name: 'rail_cell',
    bbox: [-5, 0, 15, 5],
    declared_bbox: [0, 0, 10, 5],
    flat: 1,
    refs: [],
    texts: [],
    layers: [{l: 0, rectsArr: new Int32Array([-5, 0, 15, 2]), rectElArr: new Int32Array([0])}],
    elemsArr: new Int32Array([0, 0]),
  };
  const top = {
    name: 'top',
    bbox: [-5, 0, 45, 5],
    declared_bbox: [0, 0, 40, 5],
    flat: 2,
    refs: [
      {s: 1, m: [1, 0, 0, 1, 0, 0], src: 1},
      {s: 1, m: [1, 0, 0, 1, 30, 0], src: 2},
    ],
    texts: [],
    layers: [],
    elemsArr: new Int32Array(0),
  };
  const S = [top, leaf];
  assert.deepEqual(geomBox(leaf), [-5, 0, 15, 5]);
  assert.deepEqual(refBox(S, 0, 0, IDENT), [-5, 0, 15, 5]);
  assert.deepEqual(refBox(S, 0, 1, IDENT), [25, 0, 45, 5]);
  // Viewport covers only the left overhanging stub (-4..-1), strictly outside declared_bbox [0..10]
  const visited = [];
  walk(S, [0], 10, [-4, 0, -1, 2], {inst: si => visited.push(si), box: () => {}}, false);
  assert.deepEqual(visited, [0, 1]);
  // Deep pick hits the overhanging rail on both left (-3, 1) and right (43, 1) ends
  for (const [x, y] of [[-3, 1], [13, 1], [43, 1]]) {
    const hits = pick(S, [0], 10, [true], x, y, 0);
    assert.equal(hits.length, 1, `pick at (${x}, ${y})`);
    assert.deepEqual([hits[0].kind, hits[0].si, hits[0].el], ['el', 1, 0]);
  }
  // Level pick also hits the placement through its overhanging stub
  const [instHit] = pickLevel(S, 0, IDENT, [{si: 0}], 10, [true], -3, 1, 0);
  assert.equal(instHit.kind, 'inst');
  assert.deepEqual(instHit.wb, [-5, 0, 15, 5]);
  // If a scene ever provides explicit geom_bbox alongside a smaller bbox, geomBox prefers geom_bbox
  const dual = Object.assign({}, leaf, {bbox: [0, 0, 10, 5], geom_bbox: [-5, 0, 15, 5]});
  assert.deepEqual(geomBox(dual), [-5, 0, 15, 5]);
});

test('decorative boxes cap at 8000, while picking and depth stops keep all occurrences', () => {
  const S=arrayScene(1);
  S[0].refs=Array.from({length:MAX_BOXES+123},()=>({s:1,m:IDENT}));
  function count(scale,withPath,depth=null,dpr=1) {
    let n=0;
    walk(S,[0],scale,[-1,-1,10,10],{dpr,inst(){},box(){n++;}},withPath,undefined,IDENT,null,depth);
    return n;
  }
  assert.equal(count(0.5,false),8000);
  assert.equal(count(0.1,false),0);
  assert.equal(count(0.1,false,null,2),8000);
  assert.equal(count(0.1,true),8123);
  assert.equal(count(0.1,false,1),8123);
});

test('8000 hidden placements leave room for a visible decorative box', () => {
  const structs = arrayScene(1);
  structs.push({...structs[1], layers:[{l:0}]});
  structs[0].refs = [...Array.from({length:MAX_BOXES},()=>({s:1,m:IDENT})), {s:2,m:IDENT}];
  const renderer = Object.assign(Object.create(Renderer.prototype), {
    scene:{structs,layers:[{ld:[1,0]}]}, entryVis:[true],
    res:{passes:[{entry:0,layers:[0],shapes:true,fill:0}]},
    view:{cx:0,cy:0,s:0.5}
  });
  const frame = renderer.collect({W:100,H:100,dpr:1,v:renderer.view},[0]);
  assert.deepEqual(frame.boxes,[[0,0,5,5]]);
});

test('complete vector scopes draw and pick tiny references beyond the legacy placement budget',()=>{
  const structs=arrayScene(450);
  structs[1].layers=[{l:0,rectsArr:[0,0,5,5],rectElArr:[7]}];
  structs[0].refs.push({s:1,m:[1,0,0,1,4600,0]});
  structs[0].bbox[2]=4605;
  const view={s:0.25,cx:2300,cy:2250};
  const r=Object.assign(Object.create(Renderer.prototype),{
    scene:{structs,roots:[0],vectorScopeComplete:true},view,vis:[true],
    level:()=>({roots:[0]}),toWorld:(x,y)=>[x,y],drawnNode:()=>true
  });
  const frame={W:1200,H:1200,v:view,dpr:1};
  const full=r.collect(frame,[0]);
  assert.equal(full.inst.get(1).length,450*450+1);
  assert.equal(full.boxes.length,0);
  for (const x of [4492,4602]) {
    const hits=r.pick(x,2);
    assert.ok(hits.some(h=>h.kind==='el' && h.el===7));
    assert.ok(hits.every(h=>h.kind!=='box'));
  }
  const depth0=r.collect(frame,[0],null,null,true,0);
  assert.equal(depth0.frameBoxes.length,1);
  assert.equal(depth0.depthTruncated,true);
  assert.equal(depth0.boxes.length,0);
  assert.ok(!depth0.inst.has(0));
  const depth1=r.collect(frame,[0],null,null,true,1);
  assert.equal(depth1.frameBoxes.length,2);
  assert.equal(depth1.depthTruncated,true);
  assert.equal(depth1.boxes.length,0);
  assert.ok(depth1.inst.has(0) && !depth1.inst.has(1));
  let count=0;
  walk(structs,[0],view.s,structs[0].bbox,{noLod:true,inst:()=>count++,box:assert.fail},false,3);
  assert.equal(count,3);
  const overview={...frame,coverage:false,v:{cx:0,cy:0,s:0.0001},
    inst:new Map([[0,[[1,0,0,1,20_000_000,0]]]])};
  assert.equal(needsDouble(structs,overview),false);
});
