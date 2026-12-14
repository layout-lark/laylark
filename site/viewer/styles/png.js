// A minimal PNG writer and reader for the reference pictures (8-bit RGBA, filter 0 when
// writing; filters 0-4 when reading). The (de)compressor is passed in: node's zlib in the
// tests and the export command, CompressionStream in the page later.

const TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

function crc(bytes) {
  let c = 0xffffffff;
  for (const b of bytes) c = TABLE[(c ^ b) & 255] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const out = new Uint8Array(12 + data.length), dv = new DataView(out.buffer);
  dv.setUint32(0, data.length);
  for (let i = 0; i < 4; i++) out[4 + i] = type.charCodeAt(i);
  out.set(data, 8);
  dv.setUint32(8 + data.length, crc(out.subarray(4, 8 + data.length)));
  return out;
}

// RGBA rows top to bottom -> PNG bytes; `deflate(Uint8Array) -> Uint8Array` (zlib stream).
export function encodePng(w, h, rgba, deflate) {
  const raw = new Uint8Array(h * (4 * w + 1));
  for (let y = 0; y < h; y++) raw.set(rgba.subarray(4 * w * y, 4 * w * (y + 1)), y * (4 * w + 1) + 1);
  const ihdr = new Uint8Array(13), dv = new DataView(ihdr.buffer);
  dv.setUint32(0, w); dv.setUint32(4, h);
  ihdr.set([8, 6, 0, 0, 0], 8);
  const parts = [new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr),
    chunk('IDAT', deflate(raw)), chunk('IEND', new Uint8Array(0))];
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let o = 0;
  for (const p of parts) { out.set(p, o); o += p.length; }
  return out;
}

// PNG bytes (8-bit RGBA, not interlaced) -> {w, h, rgba}; `inflate` the inverse of deflate.
export function decodePng(bytes, inflate) {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let o = 8, w = 0, h = 0;
  const idat = [];
  while (o < bytes.length) {
    const n = dv.getUint32(o), type = String.fromCharCode(...bytes.subarray(o + 4, o + 8));
    const data = bytes.subarray(o + 8, o + 8 + n);
    if (type === 'IHDR') {
      w = dv.getUint32(o + 8); h = dv.getUint32(o + 12);
      if (data[8] !== 8 || data[9] !== 6 || data[12] !== 0) throw new Error('only 8-bit RGBA, not interlaced');
    } else if (type === 'IDAT') idat.push(data);
    o += 12 + n;
  }
  const z = new Uint8Array(idat.reduce((n, p) => n + p.length, 0));
  let k = 0;
  for (const p of idat) { z.set(p, k); k += p.length; }
  const raw = inflate(z), rgba = new Uint8Array(4 * w * h), bpr = 4 * w;
  for (let y = 0; y < h; y++) {
    const f = raw[y * (bpr + 1)], src = raw.subarray(y * (bpr + 1) + 1, (y + 1) * (bpr + 1));
    const row = rgba.subarray(y * bpr, (y + 1) * bpr), prev = y ? rgba.subarray((y - 1) * bpr, y * bpr) : null;
    for (let i = 0; i < bpr; i++) {
      const a = i >= 4 ? row[i - 4] : 0, b = prev ? prev[i] : 0, c = prev && i >= 4 ? prev[i - 4] : 0;
      let v = src[i];
      if (f === 1) v += a;
      else if (f === 2) v += b;
      else if (f === 3) v += (a + b) >> 1;
      else if (f === 4) { const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c); v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c; }
      row[i] = v & 255;
    }
  }
  return {w, h, rgba};
}
