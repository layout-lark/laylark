// laylark-scene/1 as the page reads it (ui/scene.js), on a scene the prototype's converter
// wrote (fixtures/small.llsc, from SRC of prototype/viewer/tests/test_scene.py; that test
// keeps it current). Run at the repository root: node --test viewer/tests/

import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {parseScene, parseResponse, sceneCapabilities, sourceOf, sourceOfHit, sourcesInLines} from '../ui/scene.js';
import {Renderer} from '../ui/render/renderer.js';
import {resolve} from '../ui/styles/resolve.js';

const bytes = readFileSync(new URL('./fixtures/small.llsc', import.meta.url));
const buffer = () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
const byName = (sc, n) => sc.structs.find(s => s.name === n);

test('header, roots, references and arrays', () => {
  const sc = parseScene(buffer());
  assert.equal(sc.format, 'laylark-scene/1');
  assert.deepEqual(sc.roots.map(i => sc.structs[i].name), ['top']);
  const top = byName(sc, 'top'), [aref, sref] = top.refs;
  assert.equal(sc.structs[aref.s].name, 'leaf');
  assert.deepEqual([aref.cols, aref.rows, aref.dc, aref.dr], [3, 2, [10000, 0], [0, 20000]]);
  assert.deepEqual(sref.m, [0, 1, 1, 0, 100000, 0]);
  assert.deepEqual(byName(sc, 'leaf').bbox, [0, 0, 4000, 4000]);
});

test('geometry arrays view the blob', () => {
  const sc = parseScene(buffer()), leaf = byName(sc, 'leaf');
  const m1 = leaf.layers.find(l => sc.layers[l.l].ld.join('/') === '1/0');
  assert.deepEqual([...m1.rectsArr], [0, 0, 2000, 1000]);
  assert.ok(m1.rectsArr instanceof Int32Array);
  assert.equal(leaf.elemsArr.length, 4);          // two elements: (source, layer) each
});

test('layer names, best first', () => {
  const sc = parseScene(buffer());
  const names = Object.fromEntries(sc.layers.map(l => [l.ld.join('/'), l.names]));
  assert.deepEqual(names['1/0'], ['m1', 'M1']);
  assert.deepEqual(names['2/0'], ['M2']);
});

test('from an object to its source, and from lines to sources', () => {
  const sc = parseScene(buffer()), leaf = byName(sc, 'leaf'), si = sc.structs.indexOf(leaf);
  const s = sourceOf(sc, sourceOfHit(sc, {kind: 'el', si, el: 0}));
  assert.deepEqual(s.loc, {file: 'top.lyk', line: 13, col: 5});
  assert.equal(s.cell, 'LEAF');
  // line 13 placed element 0 of leaf; line 18 placed the array
  const at13 = sourcesInLines(sc, 'top.lyk', 13);
  assert.deepEqual([...at13], [leaf.elemsArr[0]]);
  const at18 = sourcesInLines(sc, 'top.lyk', 18);
  assert.deepEqual([...at18], [byName(sc, 'top').refs[0].src]);
  assert.equal(sourcesInLines(sc, 'top.lyk', 15), null);
  assert.equal(sourcesInLines(sc, 'other.lyk', 13), null);
  assert.equal(sourcesInLines(sc, 'top.lyk', 13, 19).size, 4);
});

test('legacy line 18 highlights the placement and survives restyling a selection', () => {
  const scene = parseScene(buffer());
  const r = new Renderer({clientWidth: 800, clientHeight: 600}, {getContext() {}});
  r.frame = () => {};
  r.setScene(scene);
  const styles = resolve({scene, files: [], medium: 'dark'});
  r.setStyles(styles);
  const frame = {W: 800, H: 600, v: r.view};
  const boxes = () => r.collect(frame, scene.roots).refBoxes;
  assert.equal(r.highlightSources(sourcesInLines(scene, 'top.lyk', 18)).refs, 1);
  assert.equal(boxes().length, 1);
  const root = scene.roots[0];
  r.select({kind: 'inst', si: root, ri: 0, wb: boxes()[0]});
  r.setStyles(styles);
  assert.equal(r.sel.si, root);
  assert.equal(boxes().length, 1);
  styles.entries.forEach((_, i) => r.setEntryVisible(i, false));
  assert.equal(r.sel, null);
  assert.deepEqual(boxes(), []);
});

test('a response frame, whatever the alignment of the scene in it', () => {
  for (const pad of [0, 1, 3]) {
    const meta = new TextEncoder().encode(JSON.stringify({ok: true, problems: [], x: 'y'.repeat(pad)}));
    const frame = new Uint8Array(8 + meta.length + bytes.length);
    frame.set(new TextEncoder().encode('LLRS'));
    new DataView(frame.buffer).setUint32(4, meta.length, true);
    frame.set(meta, 8);
    frame.set(bytes, 8 + meta.length);
    const {meta: m, scene} = parseResponse(frame.buffer);
    assert.equal(m.ok, true);
    assert.deepEqual([...byName(scene, 'leaf').layers[0].rectsArr].length % 4, 0);
  }
});

test('a failed build has no scene', () => {
  const meta = new TextEncoder().encode(JSON.stringify({ok: false, problems: [{kind: 'error'}]}));
  const frame = new Uint8Array(8 + meta.length);
  frame.set(new TextEncoder().encode('LLRS'));
  new DataView(frame.buffer).setUint32(4, meta.length, true);
  frame.set(meta, 8);
  assert.equal(parseResponse(frame.buffer).scene, null);
  assert.throws(() => parseScene(new ArrayBuffer(16)), /laylark-scene/);
});

test('legacy laylark-scene/1 never enables connectivity, assertions, or check_full capabilities', () => {
  const sc = parseScene(buffer());
  assert.deepEqual(sceneCapabilities(sc), {connectivity: false, assertions: false, check_full: false});
  assert.deepEqual(sceneCapabilities(null), {connectivity: false, assertions: false, check_full: false});
  // Even if a legacy scene carries extra fields or gen_id strings, capabilities remain false.
  assert.deepEqual(
    sceneCapabilities(Object.assign({}, sc, {capabilities: {connectivity: true, assertions: true, check_full: true}})),
    {connectivity: false, assertions: false, check_full: false},
  );
});
