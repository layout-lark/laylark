// The reference rasterizer (viewer/styles/raster.js, draw.js, reference.js) against the
// rules of viewer/style-format.md 8, on scenes made here, and against the reference
// pictures of tests/styles/pixels/ (looked at by a person when first written; written
// again with LAYLARK_WRITE_PNG=1). Run at the repository root:
// node --test "viewer/tests/*.test.mjs"

import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync, existsSync} from 'node:fs';
import zlib from 'node:zlib';
import {parseScene} from '../ui/scene.js';
import {resolve} from '../styles/resolve.js';
import {referenceImage, compareImages} from '../styles/reference.js';
import {encodePng, decodePng} from '../styles/png.js';
import {walk} from '../ui/render/geometry.js';
import {phaseOffset,worldPhase} from '../ui/styles/draw.js';

// the placements of the roots that meet the view, all drawn in full
function placements(sc, view, W, H) {
  const inst = new Map(), area = [view.cx - W / 2 / view.s, view.cy - H / 2 / view.s, view.cx + W / 2 / view.s, view.cy + H / 2 / view.s];
  walk(sc.structs, sc.roots, view.s, area, {
    inst(si, m) { if (!inst.has(si)) inst.set(si, []); inst.get(si).push(m); }, box() {},
  }, false, Infinity);
  return inst;
}

const F = 'laylark-layer-styles/1';

// a scene of one structure with rectangles (and edges) on layer 0, placed by `ms`
function sceneOf(rects, ms = [[1, 0, 0, 1, 0, 0]], edges = null) {
  const l = {l: 0, rectsArr: Int32Array.from(rects.flat()), rectElArr: Int32Array.from(rects.map((r, i) => i)),
    trisArr: null, triElArr: null, edgesArr: edges ? Int32Array.from(edges.flat()) : null,
    edgeElArr: edges ? Int32Array.from(edges.map(() => rects.length)) : null};
  return {layers: [{ld: [1, 0], names: []}], roots: [0],
    structs: [{bbox: [0, 0, 100, 100], layers: [l], refs: [], texts: []}], inst: new Map([[0, ms]])};
}

function draw(sc, entry, {W = 12, H = 8, dpr = 1, view = {cx: W / 2, cy: H / 2, s: 1}, tick = 0, colors} = {}) {
  const res = resolve({files: [{level: 'pdk', name: 't', doc: {format: F, colors, layers: [Object.assign({source: {ld: [1, 0]}}, entry)]}}], scene: sc});
  assert.deepEqual(res.problems.filter(p => p.error), []);
  return referenceImage(sc, res, {view, W, H, dpr, inst: sc.inst, tick});
}

// the image as rows of characters, top row first: '.' background, '#' frame, 'f' fill
function rows(t, map = {0x000000: '.', 0xffffff: '#', 0x808080: 'f'}) {
  const out = [];
  for (let y = 0; y < t.h; y++) {
    let s = '';
    for (let x = 0; x < t.w; x++) {
      const o = 4 * (y * t.w + x), c = (t.data[o] << 16) | (t.data[o + 1] << 8) | t.data[o + 2];
      s += map[c] ?? '?';
    }
    out.push(s);
  }
  return out;
}

test('coverage by pixel centres, frames on the inner ring (8.1, 8.4)', () => {
  const t = draw(sceneOf([[2, 1, 7, 5]]), {fill: '#808080', frame: '#ffffff'});
  assert.deepEqual(rows(t), [
    '............', '............', '............',
    '..#####.....', '..#fff#.....', '..#fff#.....', '..#####.....', '............']);
  // half-pixel coordinates: 2.5..6.4 covers the centres 2.5? no: [2.5, 6.4) has centres 2.5..5.5
  const h = draw(sceneOf([[2.5, 1, 6.4, 5]]), {fill: '#808080', frame: null});
  assert.equal(rows(h)[4], '..ffff......');
});

test('the union within a pass: overlaps are not darker (8.5)', () => {
  const t = draw(sceneOf([[1, 1, 6, 6], [3, 3, 9, 7]]), {color: '#ffffff', frame: null, opacity: 0.5});
  const px = (x, y) => t.data[4 * ((t.h - 1 - y) * t.w + x)];
  assert.equal(px(2, 2), 128);            // one shape
  assert.equal(px(4, 4), 128);            // two shapes overlapping: still once
});

test('patterns share world zero across different shape origins (8.1)', () => {
  const pat = {bitmap: ['*.', '..']};
  const a = draw(sceneOf([[0, 0, 12, 8]]), {fill: '#ffffff', frame: null, pattern: pat});
  const b = draw(sceneOf([[1, 1, 12, 8]]), {fill: '#ffffff', frame: null, pattern: pat});
  const r = rows(a);
  assert.equal(r[r.length - 1], '............');     // bitmap row 1 ('..') at the bottom row
  assert.equal(r[r.length - 2], '#.#.#.#.#.#.');     // row 0 above it
  assert.equal(rows(b)[r.length - 2], '..#.#.#.#.#.');   // same phase, shape moved
});

test('dashes take their phase from the pixel coordinate; width w stretches them (8.4)', () => {
  const t = draw(sceneOf([[0, 0, 12, 4]]), {frame: '#ffffff', fill: null, line: {dash: '**.'}}, {H: 6, view: {cx: 6, cy: 3, s: 1}});
  // the top edge at device row y = 3; its last pixel is also the right edge's, dashed by y
  assert.equal(rows(t)[2], '##.##.##.###');
  const w = draw(sceneOf([[0, 0, 12, 4]]), {frame: '#ffffff', fill: null, line: {dash: '*.'}, width: 2}, {H: 6, view: {cx: 6, cy: 3, s: 1}});
  assert.deepEqual(rows(w).slice(2, 4), ['##..##..##..', '##..##..##..']);
});

test('frames stay inside under mirrored placements; crosses only on whole rectangles', () => {
  const m = draw(sceneOf([[1, 1, 5, 5]], [[-1, 0, 0, 1, 11, 0]]), {fill: null, frame: '#ffffff'});
  assert.deepEqual(rows(m).slice(2, 7), ['............', '......####..', '......#..#..', '......#..#..', '......####..']);
  const c = draw(sceneOf([[1, 1, 6, 6]]), {fill: null, frame: '#ffffff', cross: true});
  assert.deepEqual(rows(c).slice(2, 7), ['.#####......', '.##.##......', '.#.#.#......', '.##.##......', '.#####......']);
  // an L-shaped element (two rectangles and its outline): no frame on the cut between them
  const l = sceneOf([[1, 1, 7, 3], [1, 3, 3, 6]], undefined, [[1, 1, 7, 1], [7, 1, 7, 3], [7, 3, 3, 3], [3, 3, 3, 6], [3, 6, 1, 6], [1, 6, 1, 1]]);
  l.structs[0].layers[0].rectElArr = Int32Array.from([0, 0]);
  l.structs[0].layers[0].edgeElArr = Int32Array.from([0, 0, 0, 0, 0, 0]);
  const lr = draw(l, {fill: '#808080', frame: '#ffffff'});
  assert.deepEqual(rows(lr).slice(2, 7), ['.##.........', '.##.........', '.##.........', '.#f####.....', '.######.....']);
});

test('a style pixel is round(dpr) device pixels (8.1)', () => {
  const t = draw(sceneOf([[0, 0, 12, 8]]), {fill: '#ffffff', frame: null, pattern: {bitmap: ['*.', '..']}}, {dpr: 2});
  assert.equal(t.w, 24);
  const r = rows(t);
  assert.deepEqual([r[r.length - 1], r[r.length - 3]], ['........................', '##..##..##..##..##..##..']);
});

test('a cross in its own colour, with the line and width of the pass (drf fixes)', () => {
  const c = draw(sceneOf([[1, 1, 6, 6]]), {fill: null, frame: '#ffffff', cross: '#808080'});
  // the cross is drawn after the frame (8.5), so it covers the corners
  assert.deepEqual(rows(c).slice(2, 7), ['.f###f......', '.#f.f#......', '.#.f.#......', '.#f.f#......', '.f###f......']);
  // no frame at all: the cross alone
  const n = draw(sceneOf([[1, 1, 6, 6]]), {fill: null, frame: null, cross: '#ffffff'});
  assert.deepEqual(rows(n).slice(2, 7), ['.#...#......', '..#.#.......', '...#........', '..#.#.......', '.#...#......']);
});

test('dash_scale false: one style pixel per dash character at any width (drf fixes)', () => {
  const at = (width, dash_scale, dpr = 1) => rows(draw(sceneOf([[0, 0, 24, 4]]),
    {frame: '#ffffff', fill: null, line: {dash: '**.'}, width, dash_scale}, {W: 24, H: 6, dpr, view: {cx: 12, cy: 3, s: 1}}));
  assert.equal(at(2, true)[2], '####..####..####..######');      // stretched to w (KLayout)
  assert.equal(at(2, false)[2], '##.##.##.##.##.##.##.###');      // not stretched (Virtuoso)
  // width 3: a band three rows deep, still a period of three pixels along the edge (the ends
  // of the rows are the left and right edges, dashed along y)
  const w3 = at(3, false);
  assert.equal(w3[3], '##.##.##.##.##.##.##.##.');
  assert.deepEqual([w3[2].slice(6, 18), w3[4].slice(6, 18)], [w3[3].slice(6, 18), w3[3].slice(6, 18)]);
  assert.equal(at(2, false, 2)[4].slice(0, 12), '####..####..');  // a style pixel is still k device pixels
});

test('a blinking colour: lit two beats, then dark two beats, halfway to the background (drf fixes)', () => {
  const colors = {bl: {rgb: '#c800c8', blink: true}};
  const px = t => [...t.data.slice(4 * (4 * t.w + 4), 4 * (4 * t.w + 4) + 3)];
  const at = tick => px(draw(sceneOf([[1, 1, 9, 7]]), {color: 'bl', frame: null}, {tick, colors}));
  assert.deepEqual([0, 1, 2, 3, 4].map(at), [[200, 0, 200], [200, 0, 200], [100, 0, 100], [100, 0, 100], [200, 0, 200]]);
  // over a background that is not black: floor((c + bg) / 2) per channel
  const sc = sceneOf([[1, 1, 9, 7]]);
  const res = resolve({files: [{level: 'pdk', name: 't', doc: {format: F, colors, layers: [{source: {ld: [1, 0]}, color: 'bl', frame: null}]}}], scene: sc});
  const t = referenceImage(sc, res, {view: {cx: 6, cy: 4, s: 1}, W: 12, H: 8, inst: sc.inst, tick: 2, bg: 0x0b1017});
  assert.deepEqual(px(t), [105, 8, 111]);
});

test('shapes overhanging a smaller declared_bbox are rasterized without clipping', () => {
  const sc = sceneOf([[0, 2, 10, 5]]);
  sc.structs[0].bbox = [0, 2, 10, 5];
  sc.structs[0].declared_bbox = [3, 2, 7, 5];
  const t = draw(sc, {fill: '#808080', frame: '#ffffff'});
  // Row y=3 (index 4 from top) spans x=0..9: edges at 0 and 9, fill across 1..8 — unclipped beyond [3, 7)
  assert.equal(rows(t)[4], '#ffffffff#..');
});

test('world phase retains low bits beyond i32 and binary64 integer precision',()=>{
  const v={cx:2**45+1,cy:-(2**45+3),s:9999};
  const phase=worldPhase(v,101,90,1.5);
  const expected=[v.cx,v.cy].map((c,i)=>(BigInt(c)*29997n-BigInt([101,90][i])+1n)>>1n);
  assert.deepEqual(phase,expected);
  assert.deepEqual(phaseOffset(phase,15,21),expected.map((x,i)=>{
    const n=[15n,21n][i];
    return Number((x%n+n)%n);
  }));
});

test('panning carries non-square stipple and both dash axes with a rectangle',()=>{
  const sc=sceneOf([[-10,-8,10,8]]);
  const style={fill:'#808080',frame:'#ffffff',width:2,
    pattern:{bitmap:['*..','.*.','..*','.*.','*..']},line:{dash:'**..*'}};
  for (const dpr of [1,1.25,1.5,2]) {
    const at=(x,y)=>rows(draw(sc,style,{W:44,H:40,dpr,view:{cx:x/dpr,cy:y/dpr,s:1}}));
    const before=at(0,0),after=at(-3,5);
    assert.ok(before.join('').includes('f') && before.join('').includes('#'));
    for(let i=0;i<before.length-5;i++) assert.equal(before[i].slice(0,-3),after[i+5].slice(3));
  }
});

// ---- reference pictures of the feature scene ---------------------------------------------
const DIR = new URL('./styles/pixels/', import.meta.url);
const sceneBytes = readFileSync(new URL('features.llsc', DIR));
const feat = parseScene(sceneBytes.buffer.slice(sceneBytes.byteOffset, sceneBytes.byteOffset + sceneBytes.byteLength));
const styles = JSON.parse(readFileSync(new URL('features.styles.json', DIR), 'utf8'));
export const VIEWS = {
  'features-fit': {W: 240, H: 200, dpr: 1, fit: 0.9},
  'features-zoom-2x': {W: 120, H: 90, dpr: 2, fit: 2.6, shift: [0.123, -0.37]},
};

export function viewOf(sc, v) {
  const b = sc.structs[sc.roots[0]].bbox, s = Math.min(v.W / (b[2] - b[0]), v.H / (b[3] - b[1])) * v.fit;
  const [dx, dy] = v.shift || [0, 0];
  return {cx: (b[0] + b[2]) / 2 + dx / s, cy: (b[1] + b[3]) / 2 + dy / s, s};
}

for (const [name, v] of Object.entries(VIEWS)) {
  test('reference picture ' + name, () => {
    const res = resolve({files: [{level: 'pdk', name: 'features', doc: styles}], scene: feat});
    const view = viewOf(feat, v);
    const t = referenceImage(feat, res, {view, W: v.W, H: v.H, dpr: v.dpr, inst: placements(feat, view, v.W, v.H)});
    const file = new URL(name + '.png', DIR), got = new Uint8Array(t.data.buffer);
    if (process.env.LAYLARK_WRITE_PNG || !existsSync(file)) {
      writeFileSync(file, encodePng(t.w, t.h, got, d => zlib.deflateSync(d, {level: 9})));
      return;
    }
    const want = decodePng(readFileSync(file), d => zlib.inflateSync(d));
    assert.deepEqual([want.w, want.h], [t.w, t.h]);
    assert.deepEqual(compareImages(want.rgba, got, t.w, t.h, 0), {count: 0, box: null, first: null});
  });
}
