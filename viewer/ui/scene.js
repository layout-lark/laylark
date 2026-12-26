// Reading laylark-scene/1 (viewer/scene-format.md) and the build response frame
// (viewer/protocol.md), and the two directions between objects and source: the source of
// an element or placement, and the sources at a range of lines. No DOM: tested with node.

const dec = new TextDecoder();

function arrayOf(buf, base, d) {
  if (!d) return null;
  const off = base + d.o;
  if (d.t === 'i4') return new Int32Array(buf, off, d.n);
  return new Float64Array(buf, off, d.n);
}

// Exact check/connectivity capabilities of a parsed scene (docs/design/viewer.md 10).
// Legacy laylark-scene/1 carries display geometry and seal gen_id strings only — never exact
// connectivity rules, versioned check evidence, or logical generation identity maps.
export function sceneCapabilities(scene) {
  if (!scene || scene.format === 'laylark-scene/1') {
    return {connectivity: false, assertions: false, check_full: false};
  }
  const c = scene.capabilities || {};
  return {connectivity: !!c.connectivity, assertions: !!c.assertions, check_full: !!c.check_full};
}

// The scene in `buf` from byte `start`: its header, with each array descriptor {o, n, t}
// also given as a typed array over the blob (`rects` -> `rectsArr`, ...), without copying.
export function parseScene(buf, start = 0) {
  const dv = new DataView(buf, start);
  if (dec.decode(new Uint8Array(buf, start, 4)) !== 'LLSC') throw new Error('不是 laylark-scene 数据');
  const version = dv.getUint32(4, true), hlen = dv.getUint32(8, true);
  if (version !== 1) throw new Error('场景版本 ' + version + ' 不认识');
  const header = JSON.parse(dec.decode(new Uint8Array(buf, start + 12, hlen)));
  let rel = 12 + hlen;
  rel += (8 - (rel % 8)) % 8;          // the padding is counted from the container's start
  let base = start + rel;
  // a typed array needs an aligned offset into its buffer; copy when the frame is not
  if (base % 8) { buf = buf.slice(base); base = 0; }
  header.srcArr = arrayOf(buf, base, header.src);
  header.locSrcArr = arrayOf(buf, base, header.loc_src);
  header.locStartArr = arrayOf(buf, base, header.loc_start);
  for (const s of header.structs) {
    s.elemsArr = arrayOf(buf, base, s.elems);
    for (const l of s.layers) {
      l.rectsArr = arrayOf(buf, base, l.rects);
      l.rectElArr = arrayOf(buf, base, l.rect_el);
      l.trisArr = arrayOf(buf, base, l.tris);
      l.triElArr = arrayOf(buf, base, l.tri_el);
      l.edgesArr = arrayOf(buf, base, l.edges);
      l.edgeElArr = arrayOf(buf, base, l.edge_el);
    }
  }
  return header;
}

// A build response: b"LLRS" | u32 meta length | meta JSON | scene container (when ok).
export function parseResponse(buf) {
  const head = dec.decode(new Uint8Array(buf, 0, 4));
  if (head !== 'LLRS') throw new Error('后端回复的格式不对');
  const n = new DataView(buf).getUint32(4, true);
  const meta = JSON.parse(dec.decode(new Uint8Array(buf, 8, n)));
  const scene = meta.ok && buf.byteLength > 8 + n ? parseScene(buf, 8 + n) : null;
  return {meta, scene};
}

// Source entry k as the view document had it: {kind, loc, place_seq, gen_id, struct, cell,
// stack, ...}.
export function sourceOf(scene, k) {
  const a = scene.srcArr;
  if (!a || k == null || k < 0 || 4 * k >= a.length) return {};
  const g = a[4 * k], kind = a[4 * k + 1], loc = a[4 * k + 2], seq = a[4 * k + 3];
  const s = Object.assign({}, g >= 0 ? scene.gens[g] : {}, scene.src_extra[k] || {});
  if (kind >= 0) s.kind = scene.kinds[kind];
  if (loc >= 0) { const l = scene.locs[loc]; s.loc = {file: l[0], line: l[1], col: l[2]}; }
  if (seq >= 0) s.place_seq = seq;
  return s;
}

// The source index of a hit (an element, a text, a placement drawn as its box, or a
// placement selected whole): for a placement, its place().
export function sourceOfHit(scene, hit) {
  if (!hit) return null;
  const S = scene.structs;
  if (hit.kind === 'box' || hit.kind === 'inst') {
    const seg = hit.path[hit.path.length - 1];
    return seg && seg.ri != null ? S[seg.si].refs[seg.ri].src : null;
  }
  return S[hit.si].elemsArr[2 * hit.el];
}

function cmpLoc(l, file, line) {
  return l[0] < file ? -1 : l[0] > file ? 1 : l[1] - line;
}

// The sources placed from lines `line0`..`line1` of `file` (a pin counts at its
// render_pin line too), as a Set; null when there are none. `locs` is sorted, so this is
// two binary searches and the sources between.
export function sourcesInLines(scene, file, line0, line1 = line0) {
  const L = scene.locs, S = scene.locStartArr, A = scene.locSrcArr;
  if (!L || !S || !A) return null;
  let lo = 0, hi = L.length;
  while (lo < hi) { const m = (lo + hi) >> 1; if (cmpLoc(L[m], file, line0) < 0) lo = m + 1; else hi = m; }
  const out = new Set();
  for (let i = lo; i < L.length && cmpLoc(L[i], file, line1) <= 0; i++)
    for (let k = S[i]; k < S[i + 1]; k++) out.add(A[k]);
  return out.size ? out : null;
}
