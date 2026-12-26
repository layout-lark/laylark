// Read-only differential. Run after cargo xtask ci or pass a reference.bin path.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { drawLayer } from '../../../../viewer/styles/draw.js';
import * as ref from '../../../../viewer/styles/raster.js';
import { oracle, covered, diagonalProbe } from './oracle.mjs';

const source = process.argv[2] ??
  fileURLToPath(new URL('../../../target/equality/native/laylark-raster/reference.bin', import.meta.url));
const bytes = readFileSync(source);
const tiles = [[-8,-6,53,37],[-8,-6,23,17],[15,-6,30,17],[-8,11,23,20],[15,11,30,20]];
const stats = { tiles: 0, samples: 0, omitted: 0, full: 0, raw: 0, runs: 0 };
let pos = 0;

function pack(bits) {
  if (!bits.some(Boolean)) return null;
  if (bits.every(Boolean)) return [0, Buffer.alloc(0)];
  const raw = Buffer.alloc(Math.ceil(bits.length / 8));
  const runs = [];
  function variable(n) {
    while (n >= 128) {
      runs.push((n % 128) + 128);
      n = Math.floor(n / 128);
    }
    runs.push(n);
  }
  let cursor = 0;
  for (let i = 0; i < bits.length;) {
    if (!bits[i]) { i++; continue; }
    variable(i - cursor);
    const start = i;
    while (bits[i]) {
      raw[i >> 3] |= 1 << (i & 7);
      i++;
    }
    variable(i - start);
    cursor = i;
  }
  return runs.length < raw.length ? [2, Buffer.from(runs)] : [1, raw];
}

function compare(planes, [x,y,w,h], label) {
  const count = bytes.readUInt8(pos++);
  let found = 0;
  for (const [tag,t] of planes.entries()) {
    const bits = Array.from({length:w*h}, (_,i) =>
      covered(t, x + i%w, y + h - 1 - Math.floor(i/w)));
    stats.samples += bits.length;
    const expected = pack(bits);
    if (!expected) { stats.omitted++; continue; }
    const [code,payload] = expected;
    const key = label + ' tile ' + [x,y,w,h] + ' plane ' + tag;
    assert.ok(++found <= count, key);
    const b = bytes.subarray(pos, pos+56);
    assert.deepEqual([
      b.toString('ascii',0,4), b.readUInt32LE(4), b.readBigUInt64LE(8), b.readBigUInt64LE(16),
      b.readUInt16LE(24), b.readUInt16LE(26), b.readUInt32LE(28), b.readUInt32LE(32),
      b[36], b[37], b[38], b[39], b.readInt32LE(40), b.readInt32LE(44),
      b.readUInt16LE(48), b.readUInt16LE(50), b.readUInt32LE(52)
    ], ['LLDB',1,2n**64n-2n,2n**64n-1n,11,2,17,payload.length,1,tag,code,0,x,y,w,h,1], key);
    pos += 56;
    assert.deepEqual(bytes.subarray(pos, pos+payload.length), payload, key);
    pos += payload.length;
    stats[['full','raw','runs'][code]]++;
  }
  assert.equal(found, count, label);
  stats.tiles++;
}

assert.deepEqual(diagonalProbe(), [2,3]);
for (let n = 0; n < 45; n++) {
  for (const dpr of [1,1.5,2,3]) {
    const planes = oracle(n,dpr);
    for (const tile of tiles) compare(planes, tile, 'case ' + n + ' DPR ' + dpr);
  }
}
assert.equal(pos, bytes.length);
// Compare all nine 8x8 planes of the narrow tab. drawLayer takes the original
// edges, including the two distinct sides that both snap to x=3.
const tab = readFileSync(join(dirname(source), 'tab.bin'));
assert.equal(tab.length, 72);
const ring = [[0,0],[6,0],[6,2],[3.25,2],[3.25,6],[2.75,6],[2.75,2],[0,2]];
const tags = [2,4,1,4,1,3,1,3];
const identity = {a:1,b:0,c:0,d:1,x:x=>x,y:(_,y)=>y};
for (let tag = 0; tag < 9; tag++) {
  const t = ref.createTarget(8,8,0);
  ref.step(t);
  const paint = ref.paint(0xffffff);
  const edgesArr = ring.flatMap((a,i) => tags[i] === tag ? [...a,...ring[(i+1)%8]] : []);
  if (tag === 0) drawLayer(t, {rectsArr:[0,0,6,2,2.75,2,3.25,6]}, identity, 'fill', paint, 1);
  if (edgesArr.length) drawLayer(t, {edgesArr}, identity, 'frame', paint, 1);
  if (tag === 8) for (const point of ring) {
    const [x,y] = point.map(ref.snap);
    ref.box(t,paint,x,y,x+1,y+1);
  }
  for (let i = 0; i < 64; i++) {
    assert.equal((tab[tag*8+(i>>3)] >> (i&7)) & 1, Number(t.data[4*i] !== 0), 'tab ' + [tag,i]);
  }
}
console.log('Narrow tab passed, 576 plane samples including drawLayer outlines');
assert.ok(Object.values(stats).every(n => n > 0));
console.log('Strict LLDB pixel comparison passed', stats);
console.log('Diagonal probe, x=2 at k=1, covered rows (y-up)', diagonalProbe());
